"""The cases of scripts/concurrency.sh. Argument: work directory."""
import atexit
import contextlib
import os
import random
import signal
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import (  # noqa: E402
    Ledger, Store, check, holds_exactly, holds_lock, run_cases, stop_children,
)

atexit.register(stop_children)
WORK = sys.argv[1]
CLI_WRITERS, DAEMON_WRITERS, BATCHES, BATCH = 25, 25, 8, 20
QUIET = ("2026-11-01", "2026-11-02")
DAYS = ["2026-11-03", "2026-11-04", "2026-11-05"]
BULK = "2026-11-06"

# One query slot: a compaction that took it would turn the daemon query away.
store = Store(WORK, "c", limits="max_concurrent_queries = 1\n")
ledger = Ledger()
guard = threading.Lock()  # the ledger and the counters
sent = acked = 0
errors = []
stop = threading.Event()


def make(count, day, city=None):
    global sent
    with guard:
        events = ledger.make(count, day, city)
        sent += count
    return events


def deliver(events, via="cli", writer="web-1"):
    global acked
    store.ingest(events, via, writer)
    with guard:
        ledger.add(events)
        acked += len(events)


def bulk():
    for _ in range(4):
        deliver(make(6000, BULK), writer="bulk")


def guarded(work):
    def run():
        try:
            work()
        except Exception as error:  # reported by the case that needs this thread
            errors.append(f"{type(error).__name__}: {error}")

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    return thread


def writer_thread(number):
    """CLI writers share ten writer ids, so processes contend for one sequence file and log."""
    rng = random.Random(number)
    via = "cli" if number < CLI_WRITERS else "daemon"
    for _ in range(BATCHES):
        time.sleep(rng.random() * 3)
        deliver(make(BATCH, rng.choice(DAYS)), via, f"w{number % 10}")


writers, loops = [], []
compactions = {"cli": 0, "daemon": 0}
answers = {"cli": 0, "daemon": 0, "while_writing": 0}
compactor_turn = threading.Lock()  # held by whoever compacts
daemon_query_turn = threading.Lock()  # the one query slot


def compactor():
    turn = 0
    while not stop.is_set():
        via = ("cli", "daemon")[turn % 2]
        turn += 1
        with compactor_turn:
            store.compact(via)
        compactions[via] += 1
        stop.wait(0.2)


def querier():
    turn, seen = 0, 0
    while not stop.is_set():
        via = ("cli", "daemon")[turn % 2]
        turn += 1
        writing = any(t.is_alive() for t in writers)
        with daemon_query_turn if via == "daemon" else contextlib.nullcontext():
            with guard:
                lowest = acked
            rows, meta = store.totals(via)
            with guard:
                highest = sent
        n = sum(r[0] for r in rows.values())
        total = sum(r[1] for r in rows.values())
        users = sum(r[2] for r in rows.values())
        check(lowest <= n <= highest, f"{via}: {n} rows; {lowest} acknowledged, {highest} sent")
        check(n >= seen, f"{via}: {n} rows after {seen}")
        check(users == n, f"{via}: {n} rows of {users} users: an event is counted twice")
        check(n <= total <= 7 * n, f"{via}: total {total} for {n} rows")
        check(meta["skipped_lines"] <= 40, f"{via}: {meta['skipped_lines']} lines skipped")
        seen = n
        answers[via] += 1
        answers["while_writing"] += writing


def start_everything():
    store.start_daemon()
    deliver(make(5, QUIET[0], city="quiet"), writer="quiet")
    bulk()
    writers.extend(guarded(lambda n=n: writer_thread(n)) for n in range(CLI_WRITERS + DAEMON_WRITERS))
    loops.extend([guarded(compactor), guarded(querier)])


def locked_out(second):
    """The first compaction is stopped while it holds the lock; the second must be refused."""
    with compactor_turn:
        for _ in range(3):
            deliver(make(6000, BULK), writer="bulk")
            first = store.start("compact")
            while first.poll() is None and not holds_lock(store, first.pid):
                time.sleep(0.001)
            if first.poll() is None:
                first.send_signal(signal.SIGSTOP)
                if holds_lock(store, first.pid):
                    break
                first.send_signal(signal.SIGCONT)
            first.communicate()
        else:
            check(False, "a compaction was never caught holding the lock")
        try:
            reply = store.request(second, "compact")
        finally:
            first.send_signal(signal.SIGCONT)
        out, err = first.communicate(timeout=60)
    check(
        reply.get("error", {}).get("code") == "compaction_locked",
        f"the second compaction ({second}) was not refused: {reply}",
    )
    check(first.returncode == 0, f"the first compaction failed: {err[:300]!r}")


def no_query_slot():
    """A daemon query is answered, with the only slot, while the daemon compacts."""
    # The turn is taken first: waiting for the querier could outlast the compaction.
    with compactor_turn, daemon_query_turn:
        for _ in range(4):
            for _ in range(2):
                deliver(make(6000, BULK), writer="bulk")
            replies = []
            running = guarded(lambda: replies.append(store.call("compact")))
            while running.is_alive() and not holds_lock(store, store.daemon.pid):
                time.sleep(0.001)
            started = time.monotonic()
            rows, _ = store.totals("daemon", QUIET)
            took = time.monotonic() - started
            still = holds_lock(store, store.daemon.pid)
            running.join(timeout=60)
            check(replies and "result" in replies[0], f"the daemon compaction: {replies} {errors}")
            check(rows == {"quiet": ledger.rows["quiet"]}, f"the quiet day gives {rows}")
            if still:
                return f"query answered in {took:.2f} s during a compaction"
        check(False, "no query was answered while a compaction was still running")


def queries_valid():
    for thread in writers:
        thread.join(timeout=120)
    stop.set()
    for thread in loops:
        thread.join(timeout=60)
    check(not errors, "; ".join(errors[:3]))
    check(answers["cli"] >= 2 and answers["daemon"] >= 2, f"too few queries: {answers}")
    check(answers["while_writing"] >= 3, f"too few queries while writing: {answers}")
    check(min(compactions.values()) >= 2, f"too few compactions: {compactions}")
    return (
        f"{answers['cli'] + answers['daemon']} queries, {answers['while_writing']} while writing, "
        f"{sum(compactions.values())} compactions"
    )


def no_loss_no_duplicate():
    for thread in writers:
        thread.join(timeout=120)
    check(not errors, "; ".join(errors[:3]))
    wanted = CLI_WRITERS + DAEMON_WRITERS
    check(len(writers) == wanted, f"{len(writers)} writers")
    events, torn = store.stored()
    check(torn == 0, f"{torn} corrupted lines")
    users = [e["user_id"] for _, e in events]
    check(len(users) == len(set(users)), f"{len(users) - len(set(users))} events stored twice")
    check(len(users) == ledger.next == acked, f"{len(users)} stored, {ledger.next} sent, {acked} acked")


def seq_unique_increasing():
    events, _ = store.stored()
    by_file, by_writer = {}, {}
    for path, event in events:
        by_file.setdefault(path, []).append(event["ingest_seq"])
        by_writer.setdefault(event["writer_id"], []).append(event["ingest_seq"])
    check(len(by_writer) >= 10, f"writers: {sorted(by_writer)}")
    for writer, seqs in by_writer.items():
        check(len(seqs) == len(set(seqs)), f"{writer}: an ingest_seq repeats")
    for path, seqs in by_file.items():
        check(all(a < b for a, b in zip(seqs, seqs[1:])), f"{path.name}: ingest_seq goes back")


def final_totals():
    store.compact()
    holds_exactly(store, ledger)
    holds_exactly(store, ledger, via="daemon")
    check(store.part_files() == store.listed(), "orphaned or missing parts")
    report = store.compact("daemon")
    check(not any(report.values()), f"a second compact did something: {report}")
    store.stop_daemon()
    return f"{ledger.next} events"


start_everything()
# Writers, the querier and the compactor run behind the first cases.
sys.exit(
    run_cases(
        [
            ("compaction_locked_cli", lambda: locked_out("cli")),
            ("compaction_locked_daemon", lambda: locked_out("daemon")),
            ("compaction_takes_no_query_slot", no_query_slot),
            ("queries_valid", queries_valid),
            ("writers_no_loss_no_duplicate", no_loss_no_duplicate),
            ("seq_unique_increasing", seq_unique_increasing),
            ("final_totals", final_totals),
        ],
        7,
        "OK: concurrent writers, queries and compactions lose and repeat nothing",
    )
)
