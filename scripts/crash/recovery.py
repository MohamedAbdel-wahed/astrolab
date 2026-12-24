"""The cases of scripts/crash_recovery.sh. Arguments: work directory, then the PHP and Go helpers."""
import atexit
import json
import os
import random
import resource
import signal
import subprocess
import sys
import time
from datetime import date, datetime, timedelta, timezone

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import (  # noqa: E402
    REAL, Failed, Ledger, Store, check, holds_exactly, ndjson, run_cases, spawn, stop_children,
)

atexit.register(stop_children)
WORK, PHP_HELPER, GO_HELPER = sys.argv[1:4]
RANDOM = random.Random(20261223)
DAYS = ["2026-11-02", "2026-11-03", "2026-11-04"]
WRITERS = ["w1", "w2", "w3"]
MIN_KILLS, KILLS = 40, 44
PRUNE_KILLS, MIN_PER_POINT = 30, 4


compacted = Store(WORK, "compact")
ledger = Ledger()


def feed(count):
    """One acknowledged batch from a random writer on a random day."""
    events = ledger.make(count, RANDOM.choice(DAYS))
    compacted.ingest(events, writer=RANDOM.choice(WRITERS))
    ledger.add(events)


def orphans():
    return compacted.part_files() - compacted.listed()


def compact_kill9():
    for writer in WRITERS:
        for day in DAYS:
            events = ledger.make(700, day)
            compacted.ingest(events, writer=writer)
            ledger.add(events)
    compacted.start_daemon()
    hits = left_orphan = after_commit = misses = 0
    estimate = 0.15  # seconds a compaction takes; follows what is observed
    manifest = compacted.root / "checkpoints/compact.json"

    def version():
        return manifest.stat().st_ino if manifest.exists() else None

    attempts = 0
    while hits < KILLS:
        check(misses < 100, f"only {hits} kills hit a running compaction ({misses} misses)")
        attempts += 1
        # New lines for every file in turn, so each run has several parts to write and commit.
        for _ in range(3):
            feed(60)
        before_manifest, before_orphans = compacted.manifest(), orphans()
        before_version = version()
        started = time.monotonic()
        child = compacted.start("compact")
        if attempts % 3 == 0:
            # Kill just after the commit, which a run makes once, near its end: the index it
            # replaced may still be there, and nothing was reported yet.
            wait = 0
            while child.poll() is None and version() == before_version:
                time.sleep(0.0001)
        elif attempts % 3 == 1:
            # Kill just after a part (or its temp file) appears: written, not yet committed.
            known = compacted.part_files()
            wait = RANDOM.random() * 0.004
            while child.poll() is None and not (compacted.part_files() - known):
                time.sleep(0.0005)
        else:
            wait = RANDOM.random() * estimate
        time.sleep(wait)
        child.send_signal(signal.SIGKILL)
        _, err = child.communicate()
        if child.returncode != -signal.SIGKILL:
            check(child.returncode == 0, f"compact failed: {child.returncode} {err[:300]!r}")
            misses += 1
            estimate = max(0.02, (time.monotonic() - started) * 0.8)
            continue
        hits += 1
        estimate *= 1.05
        left_orphan += bool(orphans() - before_orphans)
        after_commit += compacted.manifest() != before_manifest
        holds_exactly(compacted, ledger, via="daemon" if hits % 4 < 2 else "cli")
    check(hits >= MIN_KILLS, f"only {hits} kills hit")
    check(left_orphan >= 3, f"only {left_orphan} kills left a part written and not committed")
    check(after_commit >= 3, f"only {after_commit} kills came after a commit")
    return (
        f"{hits} kills of a running compaction, {left_orphan} between a part and its commit, "
        f"{after_commit} after a commit, {misses} runs finished first"
    )


def final_state():
    feed(50)
    compacted.compact()
    holds_exactly(compacted, ledger)
    holds_exactly(compacted, ledger, via="daemon")
    stray = orphans()
    check(not stray, f"orphans left: {sorted(p.name for p in stray)[:5]}")
    check(compacted.listed() <= compacted.part_files(), "a listed part is missing")
    before = (compacted.root / "checkpoints/compact.json").read_bytes()
    for via in ["cli", "daemon"]:
        report = compacted.compact(via)
        check(not any(report.values()), f"a second compact did something: {report}")
    check((compacted.root / "checkpoints/compact.json").read_bytes() == before, "manifest rewritten")
    holds_exactly(compacted, ledger)
    compacted.stop_daemon()
    events, torn = compacted.stored()
    check((len(events), torn) == (ledger.next, 0), f"{len(events)} stored of {ledger.next}")


def sorted_rows(*ledgers):
    """The expected rows of a query that sees the events of all `ledgers`."""
    rows = {}
    for one in ledgers:
        for city, figures in one.rows.items():
            rows[city] = tuple(map(sum, zip(rows.get(city, (0, 0, 0)), figures)))
    return rows


def prune_kill9():
    """Kills of a running `prune`, under the default retention: raw files 14 days, parts 400.

    Each round stores and compacts events in new days of every age, then adds events that stay
    uncompacted, then kills a prune. A prune reads the system clock, so days are counted back
    from today, none near a boundary.
    """
    store, made = Store(WORK, "prune"), Ledger()
    store.start_daemon()
    today = datetime.now(timezone.utc).date()

    def ago(days):
        return (today - timedelta(days=days)).isoformat()

    # Never expired: whatever happens, a query over these days counts every event.
    inside, inside_days = Ledger(), (ago(390), ago(0))
    cohorts = {}  # day -> identities first seen there
    pending = {}  # day past the parquet retention, all compacted -> its events: there or gone
    gone_days = set()
    asked = 0
    past_days = (ago(800), ago(440))

    def fill(events, day, count):
        batch = made.make(count, day)
        events.extend(batch)
        return batch

    def count_inside(batch, day):
        inside.add(batch)
        cohorts[day] = cohorts.get(day, 0) + len(batch)

    def retention(via):
        spec = {
            "spec_version": "1.0",
            "source": {"kind": "events"},
            "time": {"from": f"{inside_days[0]}T00:00:00Z", "to": f"{inside_days[1]}T00:00:00Z"},
            "query": {"kind": "retention", "cohort_event": "order_paid",
                      "return_event": "order_paid", "identity": "user_id",
                      "cohort_bucket": "day", "offsets": [1]},
        }
        reply = store.request(via, "query", spec)
        check("result" in reply, f"retention via {via} failed: {reply}")
        rows = reply["result"]["rows"]
        sizes = {r["cohort"][:10]: r["cohort_size"] for r in rows if r["cohort_size"]}
        check(sizes == cohorts, f"retention via {via}: cohorts {sizes}, expected {cohorts}")
        check(not any(r["returned"] for r in rows), f"retention via {via}: someone returned")

    def answers(via, held):
        """Every answer is right: exact inside the retention, all or nothing past it."""
        nonlocal asked
        asked += 1
        rows, meta = store.totals(via, days=inside_days)
        check(rows == inside.rows, f"inside the retention, {via}: {rows}, expected {inside.rows}")
        check(meta["skipped_lines"] == 0, f"skipped lines: {meta['skipped_lines']}")
        for day, expected in list(pending.items()):
            next_day = (date.fromisoformat(day) + timedelta(days=1)).isoformat()
            rows, _ = store.totals(via, days=(day, next_day))
            check(rows in ({}, expected.rows), f"{day}, {via}: {rows}, neither all nor nothing")
            if not rows:
                gone_days.add(day)
                del pending[day]
        # Also sees a pruned day that came back.
        rows, _ = store.totals(via, days=past_days)
        expected = sorted_rows(*pending.values(), *held.values())
        check(rows == expected, f"past the retention, {via}: {rows}, expected {expected}")
        if asked % 3 == 0:
            retention(via)

    def still_there(tail):
        stored = {e["user_id"] for _, e in store.stored()[0]}
        lost = [e["user_id"] for e in tail if e["user_id"] not in stored]
        check(not lost, f"never-compacted events are gone: {len(lost)}, e.g. {lost[:5]}")

    def version():
        try:
            stat = (store.root / "checkpoints/compact.json").stat()
        except FileNotFoundError:
            return None
        return stat.st_ino, stat.st_mtime_ns

    def raw_path(entry):
        return store.root / f"events/raw/dt={entry['dt']}/events-{entry['writer_id']}.ndjson"

    fresh = [ago(3), ago(2)]
    held, tail = {}, []  # the day past the parquet retention that has uncompacted events
    hits = misses = rounds = 0
    landed = dict.fromkeys(
        ("after the raw commit", "between raw unlinks",
         "after the parts commit", "between part unlinks"), 0)
    estimate = 0.1  # seconds a prune takes; follows what is observed
    while hits < PRUNE_KILLS or min(landed.values()) < MIN_PER_POINT:
        check(rounds < 100, f"after {rounds} rounds: {hits} kills, {misses} misses, {landed}")
        older = [ago(20 + 2 * rounds), ago(21 + 2 * rounds)]
        gone_day, held_day = ago(450 + rounds), ago(600 + rounds)
        day_ledgers = {gone_day: Ledger(), held_day: Ledger()}
        for writer in WRITERS:
            events = []
            for day in older + fresh:
                count_inside(fill(events, day, 20), day)
            for day, one in day_ledgers.items():
                one.add(fill(events, day, 20))
            # Seen first in a day that will be pruned, then again inside the retention: only the
            # first-seen index will know it is not new.
            seen = next(e for e in events if e["ts"].startswith(gone_day))
            again = dict(seen, ts=f"{fresh[1]}T12:00:00Z")
            inside.add([again])
            store.ingest(events + [again], writer=writer)
        store.compact()
        # The last round's held day is all compacted now.
        pending.update(held)
        pending[gone_day] = day_ledgers[gone_day]
        held = {held_day: day_ledgers[held_day]}

        # Never compacted before the kill: into a new file of an old day, a compacted day past
        # the parquet retention, and a day inside it.
        tail = []
        for day in (older[0], fresh[0]):
            count_inside(fill(tail, day, 5), day)
        held[held_day].add(fill(tail, held_day, 5))
        if rounds:
            # Late events into a day whose raw file an earlier prune was removing.
            day = ago(20 + 2 * (rounds - 1))
            count_inside(fill(tail, day, 5), day)
        store.ingest(tail, writer=WRITERS[rounds % 3])

        manifest = store.manifest()
        doomed_parts = [
            store.root / f"events/parquet/dt={p['dt']}/{p['name']}"
            for p in manifest["parts"] if p["dt"] in pending
        ]
        old_raw = [p for p in store.raw_files() if p.parent.name[3:] < ago(14)]
        parts_before, raw_before = store.part_files(), set(store.raw_files())
        deletions, before_version = manifest.get("deletions", 0), version()

        aim = rounds % 5
        rounds += 1
        started = time.monotonic()
        child = store.start("prune")

        def wait_for(happened):
            while child.poll() is None and not happened():
                time.sleep(0.00005)

        delay = RANDOM.random() * 0.001
        if aim == 0:  # the first commit, which names the raw files
            wait_for(lambda: version() != before_version)
        elif aim == 1:  # among the raw unlinks
            count = RANDOM.randrange(1, 8)
            wait_for(lambda: sum(not p.exists() for p in old_raw) >= count)
        elif aim == 2:  # the commit that drops the parts
            last = [before_version]

            def parts_dropped():
                now = version()
                if now == last[0]:
                    return False
                last[0] = now
                return len(store.manifest()["parts"]) < len(manifest["parts"])

            wait_for(parts_dropped)
        elif aim == 3:  # among the part unlinks
            count = RANDOM.randrange(1, 4)
            wait_for(lambda: sum(not p.exists() for p in doomed_parts) >= count)
        else:
            delay = RANDOM.random() * estimate
        time.sleep(delay)
        child.send_signal(signal.SIGKILL)
        _, err = child.communicate()
        if child.returncode != -signal.SIGKILL:
            check(child.returncode == 0, f"prune failed: {child.returncode} {err[:300]!r}")
            misses += 1
            estimate = max(0.01, (time.monotonic() - started) * 0.8)
        else:
            hits += 1
            estimate *= 1.05
            after = store.manifest()
            raw_removed = raw_before - set(store.raw_files())
            part_removed = parts_before - store.part_files()
            committed = after.get("deletions", 0) > deletions
            dropped = len(after["parts"]) < len(manifest["parts"])
            if committed and not raw_removed and not part_removed and not dropped:
                landed["after the raw commit"] += 1
            if raw_removed and any(raw_path(e).exists() for e in after.get("deleted", [])):
                landed["between raw unlinks"] += 1
            if dropped and not part_removed:
                landed["after the parts commit"] += 1
            if part_removed and store.part_files() - store.listed():
                landed["between part unlinks"] += 1
        still_there(tail)
        answers("daemon" if rounds % 4 < 2 else "cli", held)

    def prune_to_the_end(via):
        reply = store.request(via, "prune")
        check("result" in reply, f"prune via {via}: {reply}")
        still_there(tail)
        answers(via, held)
        return reply["result"]

    # Left alone. The held day still has uncompacted events, so it stays.
    prune_to_the_end("cli")
    check(not pending, f"past retention and not pruned: {sorted(pending)}")
    store.compact()
    pending.update(held)
    held, tail = {}, []
    prune_to_the_end("daemon")
    check(not pending, f"past retention and not pruned: {sorted(pending)}")
    left = [p.parent.name for p in store.raw_files() if p.parent.name[3:] < ago(14)]
    check(not left, f"raw files past retention are left: {left[:5]}")
    left = [p.parent.name for p in store.part_files() if p.parent.name[3:] < ago(400)]
    check(not left, f"parts past retention are left: {left[:5]}")
    stray = store.part_files() - store.listed()
    check(not stray, f"orphans left: {sorted(p.name for p in stray)[:5]}")
    for via in ["cli", "daemon"]:
        retention(via)
        report = prune_to_the_end(via)
        check(not any(report.values()), f"a second prune did something: {report}")
    store.stop_daemon()
    points = ", ".join(f"{n} {point}" for point, n in landed.items())
    return (
        f"{hits} kills of a running prune, {misses} runs finished first; {points}; "
        f"{len(gone_days)} days expired"
    )


def ingest_kill9():
    store, made = Store(WORK, "ingest"), Ledger()
    day = DAYS[0]
    raw = store.root / f"events/raw/dt={day}/events-web-1.ndjson"
    acked, unacked = [], []
    hits = attempts = 0
    estimate = 0.3
    while hits < 14:
        attempts += 1
        check(attempts <= 60, f"only {hits} kills hit a running ingest")
        events = made.make(3000, day)
        batch = store.dir / "batch.ndjson"
        batch.write_bytes(ndjson(events))
        size = raw.stat().st_size if raw.exists() else 0
        with open(batch, "rb") as stdin:
            started = time.monotonic()
            child = store.start("ingest", stdin=stdin)
        if hits % 2:
            # Kill as soon as the raw file grows: during or just after the write.
            while child.poll() is None and (not raw.exists() or raw.stat().st_size == size):
                time.sleep(0.0002)
        else:
            time.sleep(RANDOM.random() * estimate)
        child.send_signal(signal.SIGKILL)
        out, err = child.communicate()
        if child.returncode == -signal.SIGKILL and not out:
            hits += 1
            estimate *= 1.05
            unacked.append(events)
        else:
            check(child.returncode in (0, -signal.SIGKILL), f"ingest failed: {err[:300]!r}")
            check(json.loads(out)["accepted"] == len(events), "not acknowledged")
            estimate = max(0.05, (time.monotonic() - started) * 0.8)
            acked.append(events)
    # One more, acknowledged, after the last kill.
    events = made.make(100, day)
    store.ingest(events)
    acked.append(events)

    stored, torn = store.stored()
    times = {}
    for _, event in stored:
        times[event["user_id"]] = times.get(event["user_id"], 0) + 1
    twice = [u for u, n in times.items() if n > 1]
    check(not twice, f"stored twice: {twice[:5]}")
    lost = [e["user_id"] for batch in acked for e in batch if e["user_id"] not in times]
    check(not lost, f"acknowledged and lost: {len(lost)}, e.g. {lost[:5]}")
    check(torn <= hits, f"{torn} unreadable lines after {hits} kills")
    seqs = [e["ingest_seq"] for _, e in stored]
    check(len(seqs) == len(set(seqs)), "an ingest_seq was used twice")
    expected = Ledger()
    by_user = {e["user_id"]: e for batch in acked + unacked for e in batch}
    expected.add([by_user[u] for u in times])
    holds_exactly(store, expected, skipped=torn)
    store.compact()
    holds_exactly(store, expected, skipped=torn)
    whole = sum(all(e["user_id"] in times for e in batch) for batch in unacked)
    return f"{hits} kills, {whole} unacknowledged batches stored whole, {torn} torn lines"


def ingest_torn_line():
    """A real engine stopped by the kernel in the middle of its write: a file-size limit."""
    store, made = Store(WORK, "torn"), Ledger()
    day = DAYS[0]
    raw = store.root / f"events/raw/dt={day}/events-web-1.ndjson"
    first = made.make(50, day)
    store.ingest(first)
    limit = raw.stat().st_size + 1000

    def limited():
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_FSIZE, (limit, limit))

    batch = made.make(50, day)
    child = store.start("ingest", stdin=subprocess.PIPE, preexec_fn=limited)
    out, _ = child.communicate(ndjson(batch), timeout=60)
    check(child.returncode == -signal.SIGXFSZ, f"not stopped mid-write: {child.returncode}")
    check(not out, "a stopped ingest acknowledged")
    data = raw.read_bytes()
    check(len(data) == limit and not data.endswith(b"\n"), "no torn line was left")
    whole = data.count(b"\n") - len(first)
    check(0 < whole < len(batch), f"{whole} whole lines of the torn batch")

    expected = Ledger()
    expected.add(first + batch[:whole])
    holds_exactly(store, expected, skipped=1)  # the reader counts the unterminated fragment
    store.compact()
    holds_exactly(store, expected, skipped=1)  # the compactor leaves it raw

    after = made.make(50, day)
    store.ingest(after)
    expected.add(after)
    holds_exactly(store, expected, skipped=1)
    store.compact()
    holds_exactly(store, expected, skipped=1)
    stored, torn = store.stored()
    check((len(stored), torn) == (100 + whole, 1), f"stored {len(stored)}, torn {torn}")
    check(len({e["user_id"] for _, e in stored}) == len(stored), "an event is stored twice")


def daemon_unacknowledged(adapter):
    """The daemon stores the batch and is killed before it can reply.

    Its operator log is a FIFO that is full: after the work, the daemon blocks writing the log
    line that comes before the reply.
    """
    store = Store(WORK, f"daemon-{adapter}")
    fifo = store.dir / "daemon.log"
    os.mkfifo(fifo)
    keep = os.open(fifo, os.O_RDWR)  # holds the FIFO open; nothing reads it after startup
    writer = os.open(fifo, os.O_WRONLY)
    daemon = spawn([REAL, "daemon", "--config", store.config()], stderr=writer,
                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    os.close(writer)
    client = None
    try:
        seen = b""
        while b"listening\n" not in seen:
            check(daemon.poll() is None, "the daemon exited at startup")
            seen += os.read(keep, 4096)
        filler = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
        for chunk in (b"x" * 4096, b"x"):
            try:
                while True:
                    os.write(filler, chunk)
            except BlockingIOError:
                pass
        os.close(filler)

        runs = store.dir / "cli.log"
        wrapper = store.dir / "engine"
        wrapper.write_text(f'#!/bin/sh\necho "$1" >>"{runs}"\nexec "{REAL}" "$@"\n')
        wrapper.chmod(0o755)
        marker = f"unacked{adapter}"
        command = ["php", PHP_HELPER] if adapter == "php" else [GO_HELPER]
        env = dict(os.environ, CA_MODE="auto", CA_BINARY=str(wrapper), CA_SOCKET=store.socket,
                   CA_CONFIG=store.config())
        client = spawn(command + ["dk-ingest", marker], env=env, stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE)

        def copies():
            return sum(p.read_bytes().count(f'"{marker}"'.encode()) for p in store.raw_files())

        deadline = time.monotonic() + 30
        while copies() == 0:
            if client.poll() is not None:
                raise Failed(f"the client ended early: {client.communicate()}")
            check(time.monotonic() < deadline, "the daemon never stored the batch")
            time.sleep(0.01)
        time.sleep(0.5)
        check(client.poll() is None, "the client was answered: the reply was not withheld")
        daemon.kill()
        daemon.wait()
        out, err = client.communicate(timeout=60)
    finally:
        os.close(keep)
        for child in (daemon, client):
            if child and child.poll() is None:
                child.kill()
                child.wait()
    check(client.returncode == 0, f"client status {client.returncode}: {out[:300]!r} {err[:300]!r}")
    told = b"batch dropped: engine_unavailable" if adapter == "php" else b'"error":"engine_unavailable"'
    check(told in out, f"the caller was not told engine_unavailable: {out[:400]!r}")
    sent = runs.read_text().split().count("ingest") if runs.exists() else 0
    check(sent == 0, f"the batch was sent again through the engine binary {sent} time(s)")
    check(copies() == 1, f"the batch is stored {copies()} times, not once")


sys.exit(
    run_cases(
        [
            ("compact_kill9", compact_kill9),
            ("final_state", final_state),
            ("prune_kill9", prune_kill9),
            ("ingest_kill9", ingest_kill9),
            ("ingest_torn_line", ingest_torn_line),
            # An adapter that this run does not cover has no helper (AST_FOR, cross_adapter/lib.sh).
            *[
                (f"daemon_unacknowledged_{name}", lambda name=name: daemon_unacknowledged(name))
                for name, helper in (("php", PHP_HELPER), ("go", GO_HELPER))
                if helper
            ],
        ],
        5 + bool(PHP_HELPER) + bool(GO_HELPER),
        "OK: nothing is lost or stored twice, wherever the engine is killed",
    )
)
