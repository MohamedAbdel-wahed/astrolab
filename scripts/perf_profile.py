#!/usr/bin/env python3
"""Splits `perf script` call stacks of an engine query into stages (scripts/perf_profile.sh)."""

import collections
import re
import sys

ALLOC = re.compile(r"^(_?_?(libc_)?(malloc|free|realloc|calloc|memalign)|_int_|cfree|unlink_chunk|"
                   r"malloc_|sysmalloc|systrim|tcache|__rdl_|__rust_(alloc|dealloc|realloc))")

# (stage, patterns): the first stage with a pattern anywhere in the stack takes the sample.
# Order matters: `Plan::scan` is called from the aggregation and names its closure in its own
# type, so "aggregation" must match a frame of the closure itself, not any mention of it.
STAGES = [
    ("SHA-256 of the part", [r"sha2::|_mm_sha256"]),
    ("props: parse JSON text", [r"(?s)serde_json::de::.*compact::parquet"]),
    ("Parquet decode (incl. zstd)", [r"polars_parquet|polars_io::parquet|ParquetReader|ZSTD_"]),
    ("part rows: build EventRecord", [r"compact::parquet"]),
    ("memory accounting of a part", [r"held_bytes|map_bytes"]),
    ("read the part file", [r"read_to_end"]),
    ("event_map", [r"record::event_map"]),
    ("admit (money policy)", [r"NdjsonParser"]),
    ("nginx: regex/format parse and classify", [r"nginx::NginxParser"]),
    ("nginx: record to JSON map", [r"to_json_map|nginx_map"]),
    ("read lines", [r"LineReader"]),
    ("record: parse ts text back", [r"record::timestamp"]),
    ("lazy_batch: values to_string", [r"(?s)(::to_string|fmt::Display|serde_json::ser).*lazy_batch"]),
    ("lazy_batch: predicates and diagnostics", [r"(?s)(eval_leaf|predicate::|Diagnostics).*lazy_batch"]),
    ("lazy_batch: Polars collect", [r"LazyFrame>?::collect|polars_lazy|polars_mem_engine|polars_plan|polars_expr|polars_stream"]),
    ("lazy_batch: build series/frame", [r"lazy_batch"]),
    ("aggregation (per-row closure)", [r"Accumulator|group_key|start_of_bucket|insert_dimensions|(?<![^\n])<?astrolab::exec::aggregate::aggregate::\{closure"]),
    ("deliver: keep rows, observe types", [r"::deliver"]),
    ("Record projection (Scan::record)", [r"Reading>::record|::flush"]),
    ("scan loop, other", [r"read_part|read_raw|::scan"]),
    ("other Polars threads", [r"polars|rayon"]),
]
STAGES = [(name, [re.compile(p) for p in patterns]) for name, patterns in STAGES]


def samples(stream):
    stack = []
    for line in stream:
        if line.startswith(("\t", " ")):
            parts = line.split(None, 1)
            if len(parts) == 2:
                stack.append(parts[1].rsplit(" (", 1)[0].strip())
        else:
            if stack:
                yield stack
                stack = []
    if stack:
        yield stack


def main():
    events, wall = int(sys.argv[1]), float(sys.argv[2])
    total = 0
    table = collections.defaultdict(lambda: [0, 0])
    unknown = collections.Counter()
    for stack in samples(sys.stdin):
        total += 1
        text = "\n".join(stack)
        stage = next((n for n, ps in STAGES if any(p.search(text) for p in ps)), "everything else")
        if stage == "everything else":
            unknown[stack[0][:120]] += 1
        row = table[stage]
        row[0] += 1
        if any(ALLOC.match(f) for f in stack[:4]):
            row[1] += 1
    print(f"samples={total} wall={wall:.2f}s events={events} ({wall / events * 1e9:.0f} ns/event)")
    print("| stage | share % | ns/event | of which alloc/free |")
    print("|---|---|---|---|")
    sums = [0, 0]
    for stage, row in sorted(table.items(), key=lambda kv: -kv[1][0]):
        sums = [a + b for a, b in zip(sums, row)]
        ns = [v / total * wall / events * 1e9 for v in row]
        print(f"| {stage} | {100 * row[0] / total:.1f} | {ns[0]:.0f} | {ns[1]:.0f} |")
    print(f"| all | 100 | {wall / events * 1e9:.0f} | {sums[1] / total * wall / events * 1e9:.0f} "
          f"|")
    for name, count in unknown.most_common(8):
        print(f"  else: {100 * count / total:.1f}% {name}")


if __name__ == "__main__":
    main()
