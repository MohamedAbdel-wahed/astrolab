#!/usr/bin/env python3
"""Independent generated-data oracle. Run: uv run --with duckdb python -I scripts/oracle_duckdb.py.

The Rust example only calls the core. Every expected value is computed independently by
DuckDB SQL over the generated source values. Money is BIGINT, summed as HUGEINT then text.
"""
import datetime as dt
import json
import math
import os
from pathlib import Path
import random
import subprocess
import tempfile

import duckdb

ROOT = Path(__file__).resolve().parents[1]
RELATIVE = 1e-9
ABSOLUTE = 1e-12


def same(actual, expected):
    if isinstance(expected, float):
        return type(actual) in (float, int) and math.isfinite(actual) and math.isclose(
            actual, expected, rel_tol=RELATIVE, abs_tol=ABSOLUTE
        )
    if isinstance(expected, list):
        return isinstance(actual, list) and len(actual) == len(expected) and all(
            same(a, b) for a, b in zip(actual, expected)
        )
    if isinstance(expected, dict):
        return isinstance(actual, dict) and actual.keys() == expected.keys() and all(same(actual[k], v) for k, v in expected.items())
    return type(actual) is type(expected) and actual == expected


def large_cases(binary, env, directory):
    """The verification-sized oracle: one million events and at least 1 GB of nginx.

    DuckDB generates the event values, then exports the *input*, not any answers, as JSON.
    Nginx expectations use a relational cross join of 512 independently described samples;
    the Rust engine must parse the repeated log bytes and compute its own answers.
    """
    db = duckdb.connect()
    db.execute("SET TimeZone='UTC'")
    db.execute("SET memory_limit='1GB'")
    db.execute("""CREATE TABLE events AS SELECT
        TIMESTAMPTZ '2026-10-27T00:00:00Z' + (i * 17 % 604800) * INTERVAL '1 second' AS ts,
        CASE WHEN i % 7 = 0 THEN 'other' ELSE 'hit' END AS event,
        CASE WHEN i % 13 = 0 THEN NULL ELSE 'u' || (i % 37)::VARCHAR END AS user_id,
        CASE i % 3 WHEN 0 THEN 'Cairo' WHEN 1 THEN 'Alex' ELSE NULL END AS city,
        CASE WHEN i % 11 = 0 THEN NULL WHEN i = 1 THEN 9007199254740993
             ELSE i * 7919 % 35000 - 10000 END::BIGINT AS amount,
        CASE WHEN i % 17 = 0 THEN NULL ELSE (i * 997 % 1000000) / 1000.0 END::DOUBLE AS latency,
        CASE WHEN i % 5 = 0 THEN 503 ELSE 200 END::BIGINT AS status
        FROM range(1000000) AS generated(i)""")
    event_path = str(Path(directory) / "events.ndjson").replace("'", "''")
    db.execute(f"""COPY (SELECT strftime(ts, '%Y-%m-%dT%H:%M:%S.%fZ') AS ts,
        event, user_id, city, amount, latency, status FROM events)
        TO '{event_path}' (FORMAT JSON)""")
    start = dt.datetime(2026, 10, 27, tzinfo=dt.timezone.utc)
    samples, lines = [], []
    for i in range(512):
        stamp = start + dt.timedelta(minutes=19 * i)
        endpoint, path = [('/users/:id', f'/users/{i}'),
            ('/orders/:id/items/:item_id', f'/orders/{i}/items/{i+1}'),
            ('(other)', '/health')][i % 3]
        address = f'10.0.0.{i % 31 + 1}'
        status = 503 if i % 5 == 0 else 200
        latency = (i % 97 + 1) / 1000
        size = i * 13 + 17
        lines.append(f'{address} - - [{stamp.strftime("%d/%b/%Y:%H:%M:%S +0000")}] '
            f'"GET {path} HTTP/1.1" {status} {size} "-" "oracle-{"x" * 1024}" {latency:.3f}\n')
        samples.append((stamp, endpoint, address, size, latency, status))
    block = ''.join(lines).encode()
    copies = math.ceil(1_000_000_000 / len(block))
    log_path = Path(directory) / 'nginx.log'
    with log_path.open('wb') as output:
        for _ in range(copies):
            output.write(block)
    db.execute('CREATE TABLE nginx_samples(ts TIMESTAMPTZ, endpoint VARCHAR, remote_addr VARCHAR, size BIGINT, latency DOUBLE, status BIGINT)')
    db.executemany('INSERT INTO nginx_samples VALUES (?, ?, ?, ?, ?, ?)', samples)
    db.execute(f'CREATE VIEW nginx AS SELECT nginx_samples.* FROM nginx_samples CROSS JOIN range({copies})')
    print(f'Large inputs: 1000000 events; nginx {log_path.stat().st_size} bytes, {copies * 512} lines')
    matched = mismatches = 0
    for source, total in [('events', 1000000), ('nginx', copies * 512)]:
        for zone in ['Africa/Cairo', 'America/New_York']:
            db.execute(f"SET TimeZone='{zone}'")
            for grain in ['day', 'hour']:
                bucket = "date_trunc('day', ts)" if grain == 'day' else "time_bucket(INTERVAL '1 hour', ts)"
                if source == 'events':
                    dimensions, condition = 'city', "event='hit'"
                    select = [
                        {'fn':'count','as':'n'}, {'fn':'sum','field':'amount','as':'revenue'},
                        {'fn':'count_distinct','field':'user_id','as':'users'},
                        {'fn':'quantile','field':'latency','q':0.95,'as':'p95'},
                    ]
                    measures = 'count(*) AS n, sum(amount)::VARCHAR AS revenue, count(DISTINCT user_id) AS users, quantile_cont(latency, 0.95) AS p95'
                else:
                    dimensions, condition = 'endpoint', 'true'
                    select = [
                        {'fn':'count','as':'n'}, {'fn':'sum','field':'body_bytes_sent','as':'bytes'},
                        {'fn':'count_distinct','field':'remote_addr','as':'clients'},
                        {'fn':'quantile','field':'request_time','q':0.95,'as':'p95'},
                    ]
                    measures = 'count(*) AS n, sum(size)::BIGINT AS bytes, count(DISTINCT remote_addr) AS clients, quantile_cont(latency, 0.95) AS p95'
                spec = {'spec_version':'1.0',
                    'source': {'kind':'events'} if source == 'events' else {'kind':'logs','name':'nginx'},
                    'time': {'from':'2026-10-27T00:00:00Z','to':'2026-11-03T00:00:00Z','timezone':zone,'bucket':grain},
                    'query': {'kind':'aggregate','group_by':[{'field':dimensions}], 'select':select}}
                if source == 'events':
                    spec['query']['events'] = ['hit']
                result = db.execute(f'SELECT {bucket} AS bucket, {dimensions}, {measures} FROM {source} WHERE {condition} GROUP BY bucket, {dimensions} ORDER BY bucket, {dimensions} NULLS LAST')
                names = [column[0] for column in result.description]
                expected = [dict(zip(names, row)) for row in result.fetchall()]
                for row in expected:
                    row['bucket'] = row['bucket'].isoformat(timespec='seconds')
                response = subprocess.run([str(binary)], text=True, capture_output=True, env=env,
                    input=json.dumps({'spec':spec, 'input_dir':directory, 'now':'2027-01-01T00:00:00Z'}))
                label = f'large {source} {zone} {grain}'
                if response.returncode:
                    print(f'FAIL {label}: {response.stderr}')
                    mismatches += 1
                    continue
                output = json.loads(response.stdout)
                actual = output['rows']
                if not same(actual, expected) or output['meta']['rows_scanned'] != total or output['meta']['skipped_lines'] != 0:
                    print(f'MISMATCH {label}; counts={output["meta"]["rows_scanned"]}/{output["meta"]["skipped_lines"]}, expected {total}/0')
                    for i in range(max(len(actual), len(expected))):
                        a = actual[i] if i < len(actual) else None
                        e = expected[i] if i < len(expected) else None
                        if not same(a, e):
                            print(f'  row {i}: Astrolab={a!r}; DuckDB={e!r}')
                    mismatches += 1
                else:
                    print(f'PASS {label}: {len(actual)} rows')
                    matched += 1
    db.close()
    return matched, mismatches


def main():
    env = os.environ.copy()
    # Honour an existing build directory; the example is intentionally outside engine/.
    build = subprocess.run(
        ["cargo", "build", "--example", "oracle_query"], cwd=ROOT, env=env,
        text=True, capture_output=True,
    )
    if build.returncode:
        print(build.stdout, build.stderr)
        return 1
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT, env=env,
    ))
    binary = Path(metadata["target_directory"]) / "debug/examples/oracle_query"
    print(f"DuckDB {duckdb.__version__}")
    matched = mismatches = 0
    scenarios = [
        ("Africa/Cairo", "2026-04-22T00:00:00Z", "2026-04-28T00:00:00Z"),
        ("Africa/Cairo", "2026-10-27T00:00:00Z", "2026-11-02T00:00:00Z"),
        ("America/New_York", "2026-03-06T00:00:00Z", "2026-03-12T00:00:00Z"),
        ("America/New_York", "2026-10-30T00:00:00Z", "2026-11-05T00:00:00Z"),
    ]
    rng = random.Random(0xA5720)
    with tempfile.TemporaryDirectory(prefix="astrolab-oracle-") as directory:
        for zone, start, stop in scenarios:
            start_time = dt.datetime.fromisoformat(start.replace("Z", "+00:00"))
            records = []
            # Quarter-hour samples cover both sides of every DST transition; duplicate times
            # and exact boundaries expose half-open interval and bucket mistakes.
            for i in range(576):
                stamp = start_time + dt.timedelta(minutes=15 * i, microseconds=i % 3 * 123456)
                records.append({
                    "ts": stamp.isoformat().replace("+00:00", "Z"), "event": "hit" if i % 7 else "other",
                    "user_id": None if i % 13 == 0 else f"u{i % 37}",
                    "city": ["Cairo", "Alex", None][i % 3],
                    "amount": None if i % 11 == 0 else (9007199254740993 if i == 1 else rng.randrange(-10000, 25000)),
                    "latency": None if i % 17 == 0 else rng.random() * 1000,
                    "status": 503 if i % 5 == 0 else 200,
                    "writer_id": "oracle", "ingest_seq": i + 1,
                })
            records.extend([
                dict(records[1], ts=stop, ingest_seq=1000),
                dict(records[2], ts=(start_time-dt.timedelta(microseconds=1)).isoformat(), ingest_seq=1001),
            ])
            path = Path(directory) / "events.ndjson"
            path.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in records))
            db = duckdb.connect()
            db.execute("CREATE TABLE events(ts TIMESTAMPTZ, event VARCHAR, user_id VARCHAR, city VARCHAR, amount BIGINT, latency DOUBLE, status BIGINT)")
            db.executemany("INSERT INTO events VALUES (?, ?, ?, ?, ?, ?, ?)", [
                tuple(r[k] for k in ("ts", "event", "user_id", "city", "amount", "latency", "status")) for r in records
            ])
            db.execute(f"SET TimeZone = '{zone}'")
            for grain in ("none", "day", "hour"):
                spec = {
                    "spec_version": "1.0", "source": {"kind": "events"},
                    "time": {"from": start, "to": stop, "timezone": zone, "bucket": grain},
                    "query": {"kind": "aggregate", "events": ["hit"], "group_by": [{"field": "city"}],
                        "select": [
                            {"fn": "count", "as": "n"},
                            {"fn": "sum", "field": "amount", "as": "revenue"},
                            {"fn": "count_distinct", "field": "user_id", "as": "users"},
                            {"fn": "quantile", "field": "latency", "q": 0.95, "as": "p95"},
                            {"fn": "count", "as": "errors", "filter": {"field": "status", "op": "gte", "value": 400}},
                        ]},
                }
                # UTC hour alignment is equivalent to local top-of-hour in these modern zones
                # and preserves the two distinct fall-back hours. Day truncation is calendar-local.
                bucket = "date_trunc('day', ts)" if grain == "day" else "time_bucket(INTERVAL '1 hour', ts)"
                projection = "" if grain == "none" else f"{bucket} AS bucket, "
                grouping = "city" if grain == "none" else "bucket, city"
                sql = f"""SELECT {projection}city, count(*) AS n, CAST(sum(amount) AS VARCHAR) AS revenue,
                    count(DISTINCT user_id) AS users, quantile_cont(latency, 0.95) AS p95,
                    count(*) FILTER (WHERE status >= 400) AS errors
                    FROM events WHERE event = 'hit' AND ts >= ?::TIMESTAMPTZ AND ts < ?::TIMESTAMPTZ
                    GROUP BY {grouping} ORDER BY {grouping} NULLS LAST"""
                result = db.execute(sql, [start, stop])
                names = [description[0] for description in result.description]
                expected = []
                for values in result.fetchall():
                    row = dict(zip(names, values))
                    if "bucket" in row:
                        row["bucket"] = row["bucket"].isoformat(timespec="seconds")
                    expected.append(row)
                request = {"spec": spec, "input_dir": directory, "now": "2027-01-01T00:00:00Z"}
                run = subprocess.run([str(binary)], input=json.dumps(request), text=True, capture_output=True, env=env)
                if run.returncode:
                    print(f"FAIL {zone} {start} {grain}: {run.stderr}")
                    mismatches += 1
                    continue
                actual = json.loads(run.stdout)["rows"]
                if not same(actual, expected):
                    mismatches += 1
                    print(f"MISMATCH {zone} {start} {grain}")
                    for i in range(max(len(actual), len(expected))):
                        a = actual[i] if i < len(actual) else None
                        e = expected[i] if i < len(expected) else None
                        if not same(a, e):
                            print(f"  row {i}: Astrolab={a!r}; DuckDB={e!r}")
                else:
                    matched += 1
                    print(f"PASS {zone} {start} {grain}: {len(actual)} rows; count, exact money, distinct, p95, filtered count")
            db.close()
        large_matched, large_mismatches = large_cases(binary, env, directory)
        matched += large_matched
        mismatches += large_mismatches
    print(f"DuckDB oracle: {matched} matched, {mismatches} mismatched; relative={RELATIVE:g}, absolute={ABSOLUTE:g}; money exact strings")
    return int(mismatches != 0)


if __name__ == "__main__":
    raise SystemExit(main())
