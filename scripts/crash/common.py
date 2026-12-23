"""Shared by scripts/crash_recovery.sh and scripts/concurrency.sh: one throwaway store, the real
engine through its CLI and its daemon socket, and the checks on what is stored.

Environment: ENGINE is the real binary; ENGINE_WRAPPER, if set, is run in its place (the
can-fail tests break a guarantee with it, and it finds the real one in REAL_ENGINE).
"""
import json
import os
import socket
import struct
import subprocess
import time
from pathlib import Path

REAL = os.environ["ENGINE"]
ENGINE = os.environ.get("ENGINE_WRAPPER") or REAL
os.environ["REAL_ENGINE"] = REAL

CHILDREN = []


class Failed(Exception):
    """A guarantee did not hold."""


def check(holds, what):
    if not holds:
        raise Failed(what)


def spawn(args, **kwargs):
    child = subprocess.Popen(args, **kwargs)
    CHILDREN.append(child)
    return child


def stop_children():
    for child in CHILDREN:
        if child.poll() is None:
            child.kill()
            child.wait()


class Store:
    def __init__(self, work, name, limits=""):
        self.dir = Path(work) / name
        self.root = self.dir / "storage"
        self.root.mkdir(parents=True)
        self.socket = str(self.dir / "d.sock")
        self.limits = limits
        self.daemon = None

    def config(self, writer="web-1"):
        path = self.dir / f"{writer}.toml"
        if not path.exists():
            temp = self.dir / f".{writer}.{time.monotonic_ns()}"
            temp.write_text(
                f'[engine]\nsocket = "{self.socket}"\n'
                f'[storage]\nroot = "{self.root}"\nexport_dir = "{self.root}/exports"\n'
                f"[ingest]\nwriter_id = \"{writer}\"\n"
                f"[limits]\ntimeout_ms = 60000\n{self.limits}"
                '[sources.events]\nkind = "events"\nqueryable = []\n'
                '[sources.events.money.amount]\ncurrency = "EGP"\nscale = 2\n'
            )
            temp.replace(path)
        return str(path)

    # --- the engine --------------------------------------------------------------------------

    def start(self, op, writer="web-1", stdin=subprocess.DEVNULL, **kwargs):
        return spawn(
            [ENGINE, op, "--config", self.config(writer)],
            stdin=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            **kwargs,
        )

    def cli(self, op, data=b"", writer="web-1"):
        child = self.start(op, writer, stdin=subprocess.PIPE)
        out, err = child.communicate(data, timeout=60)
        if child.returncode != 0:
            try:
                return {"error": json.loads(err)["error"]}
            except (ValueError, KeyError):
                raise Failed(f"{op} exited {child.returncode}: {err[:300]!r}") from None
        return {"result": json.loads(out)}

    def start_daemon(self):
        log = open(self.dir / "daemon.log", "wb")
        self.daemon = spawn(
            [ENGINE, "daemon", "--config", self.config()],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=log,
        )
        log.close()
        for _ in range(300):
            if b"listening" in (self.dir / "daemon.log").read_bytes():
                return
            check(self.daemon.poll() is None, "the daemon exited at startup")
            time.sleep(0.05)
        raise Failed("the daemon did not start")

    def stop_daemon(self):
        if self.daemon:
            self.daemon.terminate()
            try:
                self.daemon.wait(timeout=10)
            except subprocess.TimeoutExpired:
                raise Failed("the daemon did not stop on SIGTERM") from None
            finally:
                self.daemon = None

    def call(self, op, payload=None):
        body = json.dumps(
            {"protocol_version": 1, "id": "t", "op": op, "payload": payload or {}}
        ).encode()
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(60)
            stream.connect(self.socket)
            stream.sendall(struct.pack(">I", len(body)) + body)
            reply = stream.makefile("rb")
            header = reply.read(4)
            check(len(header) == 4, f"{op}: the daemon closed without a reply")
            return json.loads(reply.read(struct.unpack(">I", header)[0]))

    def request(self, via, op, payload=None, writer="web-1"):
        """{"result": ...} or {"error": ...}, over "cli" or "daemon"."""
        if via == "daemon":
            return self.call(op, payload)
        data = b""
        if op == "query":
            data = json.dumps(payload).encode()
        return self.cli(op, data, writer)

    def ingest(self, events, via="cli", writer="web-1"):
        """Returns only when every event was acknowledged."""
        if via == "daemon":
            reply = self.call("ingest", {"events": events})
        else:
            reply = self.cli("ingest", ndjson(events), writer)
        result = reply.get("result")
        check(
            result is not None and result["accepted"] == len(events),
            f"ingest via {via} was not acknowledged: {reply}",
        )

    def compact(self, via="cli"):
        reply = self.request(via, "compact")
        check("result" in reply, f"compact via {via}: {reply}")
        return reply["result"]

    def totals(self, via="cli", days=("2026-11-01", "2026-11-11")):
        """(rows by city as {city: (n, total, users)}, meta) for the window `days`."""
        spec = {
            "spec_version": "1.0",
            "source": {"kind": "events"},
            "time": {"from": f"{days[0]}T00:00:00Z", "to": f"{days[1]}T00:00:00Z"},
            "query": {
                "kind": "aggregate",
                "group_by": [{"field": "city"}],
                "select": [
                    {"fn": "count", "as": "n"},
                    {"fn": "sum", "field": "amount", "as": "total"},
                    {"fn": "count_distinct", "field": "user_id", "as": "u"},
                ],
                "order_by": [{"key": "city"}],
            },
        }
        reply = self.request(via, "query", spec)
        check("result" in reply, f"query via {via} failed: {reply}")
        result = reply["result"]
        rows = {r["city"]: (r["n"], int(r["total"]), r["u"]) for r in result["rows"]}
        return rows, result["meta"]

    # --- what is on disk ---------------------------------------------------------------------

    def manifest(self):
        try:
            return json.loads((self.root / "checkpoints/compact.json").read_bytes())
        except FileNotFoundError:
            return {"parts": [], "raw": []}

    def listed(self):
        parts = self.manifest()["parts"]
        return {self.root / f"events/parquet/dt={p['dt']}/{p['name']}" for p in parts}

    def part_files(self):
        return {p for p in self.root.glob("events/parquet/**/*") if p.is_file()}

    def raw_files(self):
        return sorted(self.root.glob("events/raw/dt=*/*.ndjson"))

    def stored(self):
        """(events in the raw files in file order as (path, event), lines that are not one)."""
        events, torn = [], 0
        for path in self.raw_files():
            for line in path.read_bytes().splitlines():
                try:
                    events.append((path, json.loads(line)))
                except ValueError:
                    torn += 1
        return events, torn


def ndjson(events):
    return "".join(json.dumps(e, separators=(",", ":")) + "\n" for e in events).encode()


class Ledger:
    """Makes events with unique users, and adds up the ones a query must count."""

    def __init__(self):
        self.next = 0
        self.rows = {}

    def make(self, count, day, city=None):
        events = []
        for _ in range(count):
            self.next += 1
            events.append(
                {
                    "event": "order_paid",
                    "ts": f"{day}T{self.next % 24:02d}:{self.next % 60:02d}:00Z",
                    "user_id": f"u{self.next}",
                    "properties": {
                        "city": city or f"C{self.next % 4}",
                        "amount": self.next % 7 + 1,
                    },
                }
            )
        return events

    def add(self, events):
        for event in events:
            city, amount = event["properties"]["city"], event["properties"]["amount"]
            n, total, users = self.rows.get(city, (0, 0, 0))
            self.rows[city] = (n + 1, total + amount, users + 1)


def holds_exactly(store, ledger, via="cli", skipped=0):
    rows, meta = store.totals(via)
    check(rows == ledger.rows, f"query via {via} gives {rows}, expected {ledger.rows}")
    check(
        meta["skipped_lines"] == skipped,
        f"skipped_lines is {meta['skipped_lines']}, expected {skipped}",
    )


def holds_lock(store, pid):
    """Whether process `pid` holds the compaction lock."""
    try:
        inode = (store.root / "checkpoints/compact.lock").stat().st_ino
    except FileNotFoundError:
        return False
    for line in Path("/proc/locks").read_text().splitlines():
        fields = line.split()
        if fields[1] == "FLOCK" and fields[4] == str(pid) and fields[5].endswith(f":{inode}"):
            return True
    return False


def run_cases(cases, expected, success):
    """Runs each case, prints PASS or FAIL for it, and returns the exit code."""
    ran = failed = 0
    for name, case in cases:
        ran += 1
        started = time.monotonic()
        try:
            note = case() or ""
            print(f"PASS {name}{' (' + note + ')' if note else ''}")
        except Exception as error:  # a crashed case is a failed case
            failed += 1
            print(f"FAIL {name}")
            print(f"    {type(error).__name__}: {str(error)[:800]}")
        print(f"    {time.monotonic() - started:.1f} s", flush=True)
    stop_children()
    print(f"\ncases {ran}/{expected}, failures {failed}")
    if ran != expected:
        print("FAIL: fewer or more cases ran than expected")
        return 1
    if failed:
        print(f"FAIL: {failed} case(s) failed")
        return 1
    print(success)
    return 0
