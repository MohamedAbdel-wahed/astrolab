#!/usr/bin/env python3
"""The work of scripts/baseline.sh: data, the engine's answer, MySQL under one shared limit, the
runs and the table."""

import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import time

# The same data as scripts/perf.py: same generator, seed, end and days.
END = "2026-12-20T00:00:00Z"
FROM = "2026-11-20T00:00:00Z"
SEED = 7
DAYS = 30
MYSQL = "mysql:8.4@sha256:40cbe63f35f4ebcf8261d4bf3eceabce8a7d0043fef38b36315206a0c91a60ea"
SLICE = "astbaseline.slice"
SERVER, DATA_VOLUME, SOCKET_VOLUME, PHP = ("astbl-mysql", "astbl-data", "astbl-sock",
                                           "astbl-php:local")
SETTINGS = [
    "--innodb-buffer-pool-size=1G",
    "--innodb-redo-log-capacity=1G",
    "--skip-log-bin",
    "--performance-schema=OFF",
    "--innodb-buffer-pool-dump-at-shutdown=OFF",
    "--innodb-buffer-pool-load-at-startup=OFF",
    # Empty, so the image's entrypoint does not try to take ownership of the load directory.
    "--secure-file-priv=",
]
INDEXES = [("primary key only", None),
           ("index (event, ts, amount)", "(event, ts, amount)"),
           ("covering (event, ts, city, amount)", "(event, ts, city, amount)")]
SCHEMA = """CREATE TABLE events (
  id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  ts DATETIME(3) NOT NULL,
  event VARCHAR(32) NOT NULL,
  user_id VARCHAR(16) NOT NULL,
  product_id VARCHAR(16) NULL,
  city VARCHAR(32) NOT NULL,
  amount BIGINT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"""
QUERY = ("SELECT DATE(ts) d, city, SUM(amount) FROM events WHERE event = 'order_paid' AND "
         "ts >= '2026-11-20' AND ts < '2026-12-20' GROUP BY d, city ORDER BY d, city")


def say(text):
    print(text, flush=True)


def fail(text, code=2):
    print(f"baseline: {text}", file=sys.stderr, flush=True)
    sys.exit(code)


def sh(*command, input=None, check=True):
    done = subprocess.run(command, capture_output=True, text=True, input=input)
    if check and done.returncode:
        fail(f"{' '.join(command[:4])} failed: {done.stderr.strip()[-800:]}")
    return done.stdout.strip()


def drop_caches():
    os.sync()
    sh("sudo", "-n", "sh", "-c", "echo 3 > /proc/sys/vm/drop_caches")


class Baseline:
    def __init__(self, options):
        self.o = options
        self.quick = options.quick
        self.data = os.path.abspath(options.data) + ("/quick" if self.quick else "/full")
        self.events = 200_000 if self.quick else 10_000_000
        self.sample = 20_000 if self.quick else 1_000_000
        self.cold_runs = 1 if self.quick else 3
        self.warm_runs = 1 if self.quick else 5
        self.here = os.path.dirname(os.path.abspath(__file__))
        self.load = self.data + "/load"

    # -- data and the engine's answers --------------------------------------------------------

    def generate(self):
        os.makedirs(self.load, exist_ok=True)
        os.chmod(self.load, 0o755)
        whole = f"{self.data}/events-{self.events}.ndjson"
        if not os.path.exists(whole):
            say("data: " + sh(self.o.generate, "events", "--count", str(self.events), "--days",
                              str(DAYS), "--seed", str(SEED), "--end", END, "--out", whole + ".part"))
            os.rename(whole + ".part", whole)
        return whole

    def engine(self, work, spec, config):
        with open(work + "/astrolab.toml", "w") as f:
            f.write(config)
        start = time.monotonic()
        done = subprocess.run([self.o.engine, "query"], cwd=work, capture_output=True, text=True,
                              input=json.dumps(spec))
        if done.returncode:
            fail(f"the engine failed: {done.stderr.strip()[-600:]}")
        return json.loads(done.stdout)["rows"], time.monotonic() - start

    def reference(self, whole):
        work = self.data + "/reference"
        shutil.rmtree(work, ignore_errors=True)
        raw = work + "/storage/astrolab/events/raw"
        day, out = None, None
        with open(whole, "rb") as f:
            for line in f:
                at = line.index(b'"ts":"') + 6
                if line[at:at + 10] != day:
                    if out:
                        out.close()
                    day = line[at:at + 10]
                    os.makedirs(f"{raw}/dt={day.decode()}")
                    out = open(f"{raw}/dt={day.decode()}/events-gen.ndjson", "wb")
                out.write(line)
        out.close()
        spec = {"spec_version": "1.0", "source": {"kind": "events"},
                "time": {"from": FROM, "to": END, "bucket": "day", "timezone": "UTC"},
                "query": {"kind": "aggregate", "events": ["order_paid"],
                          "select": [{"as": "amount_sum", "fn": "sum", "field": "amount"}],
                          "group_by": [{"field": "city"}]}}
        rows, _ = self.engine(work, spec, "[limits]\ntimeout_ms = 1800000\n")
        shutil.rmtree(work)
        answer = sorted([r["bucket"][:10], r["city"], str(r["amount_sum"])] for r in rows)
        if not answer:
            fail("the engine returned no rows")
        return answer

    # -- containers -----------------------------------------------------------------------------

    def cleanup(self):
        sh("docker", "rm", "-f", SERVER, check=False)
        sh("docker", "volume", "rm", "-f", DATA_VOLUME, SOCKET_VOLUME, check=False)
        sh("docker", "image", "rm", "-f", PHP, check=False)
        sh("sudo", "-n", "systemctl", "stop", SLICE, check=False)
        sh("sudo", "-n", "systemctl", "revert", SLICE, check=False)

    def limits(self):
        """One cgroup for MySQL and PHP together: their sum is capped, not each of them."""
        sh("sudo", "-n", "systemctl", "set-property", "--runtime", SLICE, "CPUQuota=200%",
           "MemoryMax=2G", "MemorySwapMax=0")
        sh("sudo", "-n", "systemctl", "start", SLICE)

    def check_limits(self):
        path = f"/sys/fs/cgroup/{SLICE}"
        with open(path + "/memory.max") as f, open(path + "/cpu.max") as c:
            memory, cpu = f.read().strip(), c.read().strip()
        inside = sh("docker", "inspect", "-f", "{{.State.Pid}}", SERVER)
        with open(f"/proc/{inside}/cgroup") as f:
            where = f.read().strip()
        if memory != str(2 * 1024 ** 3) or cpu != "200000 100000" or SLICE not in where:
            fail(f"the shared limit is not in force: memory {memory}, cpu {cpu}, mysqld in {where}")
        say(f"limit in force: {SLICE} memory.max={memory} cpu.max={cpu}; mysqld in {where}")

    def server(self):
        sh("docker", "run", "-d", "--name", SERVER, f"--cgroup-parent={SLICE}", "--network=none",
           "-e", "MYSQL_ALLOW_EMPTY_PASSWORD=yes", "-e", "MYSQL_DATABASE=bench",
           "-v", f"{DATA_VOLUME}:/var/lib/mysql", "-v", f"{SOCKET_VOLUME}:/var/run/mysqld",
           "-v", f"{self.load}:/load:ro", MYSQL, *SETTINGS)
        deadline = time.monotonic() + 600
        while True:
            logs = subprocess.run(["docker", "logs", SERVER], capture_output=True, text=True)
            if "MySQL init process done" in logs.stdout + logs.stderr:
                break
            running = sh("docker", "inspect", "-f", "{{.State.Running}}", SERVER)
            if running != "true" or time.monotonic() > deadline:
                fail("MySQL did not initialise: " + (logs.stderr or logs.stdout)[-800:])
            time.sleep(2)
        self.ready()

    def ready(self):
        deadline = time.monotonic() + 300
        while subprocess.run(["docker", "exec", SERVER, "mysql", "-uroot", "bench", "-e",
                              "SELECT 1"], capture_output=True).returncode:
            if time.monotonic() > deadline:
                fail("MySQL did not answer")
            time.sleep(0.5)

    def sql(self, text):
        return sh("docker", "exec", "-i", SERVER, "mysql", "-uroot", "-N", "-B", "bench",
                  input=text)

    def timed_sql(self, text):
        start = time.monotonic()
        self.sql(text)
        return time.monotonic() - start

    def php(self, script, args, mounts=()):
        command = ["docker", "run", "--rm", f"--cgroup-parent={SLICE}", "--network=none",
                   "-v", f"{self.here}:/app:ro", "-v", f"{SOCKET_VOLUME}:/var/run/mysqld"]
        for mount in mounts:
            command += ["-v", mount]
        return sh(*command, PHP, "php", "-d", "memory_limit=1G", f"/app/{script}", *args)

    def measure(self, mode, answer):
        def once():
            result = json.loads(self.php("bench.php", [mode, FROM[:10], END[:10]]))
            got = sorted([d, c, s] for d, c, s in result["rows"])
            if got != answer:
                differ = [r for r in got if r not in answer][:3]
                fail(f"{mode}: answers differ from the engine's ({len(got)} rows against "
                     f"{len(answer)}), e.g. {differ}", 1)
            return result

        cold = []
        for _ in range(self.cold_runs):
            sh("docker", "stop", "-t", "120", SERVER)
            drop_caches()
            sh("docker", "start", SERVER)
            self.ready()
            cold.append(once())
        warm = [once() for _ in range(self.warm_runs)]
        return cold, warm

    # -- the run ----------------------------------------------------------------------------------

    def wait_for_idle(self):
        deadline = time.monotonic() + 420
        while os.getloadavg()[0] >= 0.5:
            if time.monotonic() > deadline:
                fail(f"the machine is not idle (load {os.getloadavg()[0]:.2f})")
            time.sleep(10)

    def run(self):
        whole = self.generate()
        say("engine: computing the reference answer")
        answer = self.reference(whole)
        total = sum(int(r[2]) for r in answer)
        say(f"engine: {len(answer)} rows, total {total} minor units")

        self.limits()
        sh("docker", "build", "-q", "-t", PHP, "-f", self.here + "/Dockerfile", self.here)
        sh("docker", "pull", "-q", MYSQL)
        tsv = f"{self.load}/events.tsv"
        self.wait_for_idle()
        start = time.monotonic()
        rows = self.php("tsv.php", ["/in", "/out/events.tsv"],
                        [f"{whole}:/in:ro", f"{self.load}:/out"])
        convert = time.monotonic() - start
        if int(rows) != self.events:
            fail(f"converted {rows} of {self.events} events")
        self.server()
        self.check_limits()
        self.sql(SCHEMA)
        load = self.timed_sql("LOAD DATA INFILE '/load/events.tsv' INTO TABLE events "
                              "(ts, event, user_id, product_id, city, amount)")
        os.remove(tsv)
        if int(self.sql("SELECT COUNT(*) FROM events")) != self.events:
            fail("the table does not hold every event")
        say(f"version {self.sql('SELECT VERSION()')}; convert {convert:.0f} s, load {load:.0f} s")

        table, built, sizes, plans = [], {}, {}, {}
        for label, columns in INDEXES:
            if columns:
                built[label] = self.timed_sql(f"ALTER TABLE events ADD INDEX bench {columns}")
            self.sql("ANALYZE TABLE events")
            sizes[label] = self.sql(
                "SET SESSION information_schema_stats_expiry = 0; SELECT data_length, index_length "
                "FROM information_schema.tables WHERE table_schema='bench' AND table_name='events'"
            ).split()
            sizes[label].append(sh("docker", "exec", SERVER, "stat", "-c", "%s",
                                   "/var/lib/mysql/bench/events.ibd"))
            plans[label] = self.sql("EXPLAIN FORMAT=TREE " + QUERY).replace("\\n", "\n")
            self.wait_for_idle()
            for mode, name in (("group", "GROUP BY"), ("stream", "rows to PHP")):
                cold, warm = self.measure(mode, answer)
                for cache, results in (("cold", cold), ("warm", warm)):
                    seconds = [r["seconds"] for r in results]
                    table.append((label, name, cache, seconds, max(r["php_peak_mb"]
                                                                   for r in results)))
                    say(f"  {label}, {name}, {cache}: " +
                        " ".join(f"{s:.2f}" for s in seconds) + " s")
            if columns:
                self.sql("ALTER TABLE events DROP INDEX bench")
        with open(f"/sys/fs/cgroup/{SLICE}/memory.peak") as f:
            peak = int(f.read())

        say("")
        if self.quick:
            say("QUICK RUN on small data: NOT a measurement.")
        say(f"{self.events} events; MySQL {MYSQL}; settings {' '.join(SETTINGS)}")
        say(f"NDJSON {os.path.getsize(whole)} bytes; convert to TSV (PHP) {convert:.0f} s; "
            f"LOAD DATA {load:.0f} s; shared cgroup peak {peak / 1e6:.0f} MB (with page cache)")
        say("| table | method | cache | runs | median s | worst s | PHP peak MB |")
        say("|---|---|---|---|---|---|---|")
        for label, name, cache, seconds, php in table:
            say(f"| {label} | {name} | {cache} | {len(seconds)} | "
                f"{statistics.median(seconds):.2f} | {max(seconds):.2f} | {php:.0f} |")
        say("| table | data MB | index MB | events.ibd MB | index build s |")
        say("|---|---|---|---|---|")
        for label, (data, index, ibd) in sizes.items():
            say(f"| {label} | {int(data) / 1e6:.0f} | {int(index) / 1e6:.0f} | "
                f"{int(ibd) / 1e6:.0f} | {built.get(label, 0):.0f} |")
        for label, plan in plans.items():
            say(f"EXPLAIN, {label}:\n{plan}")
        sh("docker", "stop", "-t", "120", SERVER)
        self.nginx()
        say("answers: every run equal to the engine's, to the minor unit")

    def nginx(self):
        """A sample of the access log in plain PHP, against the engine on the same lines."""
        work = self.data + "/nginx"
        shutil.rmtree(work, ignore_errors=True)
        os.makedirs(work + "/logs")
        sh(self.o.generate, "nginx", "--bytes", str(self.sample * 170), "--seed", str(SEED),
           "--end", END, "--out", work + "/whole.log")
        with open(work + "/whole.log", "rb") as source, open(work + "/logs/access.log", "wb") as out:
            for _ in range(self.sample):
                line = source.readline()
                if not line:
                    fail("the log sample is short")
                out.write(line)
        os.remove(work + "/whole.log")
        with open(os.path.join(self.here, "../../core/src/default_sources.toml")) as f:
            defaults = f.read()
        nginx = defaults[defaults.index("[sources.nginx]"):defaults.index("[sources.app_log]")]
        config = "[limits]\ntimeout_ms = 1800000\n" + nginx.replace('"/var/log/nginx"',
                                                                    f'"{work}/logs"')
        spec = {"spec_version": "1.0", "source": {"kind": "logs", "name": "nginx"},
                "time": {"from": "2026-12-13T00:00:00Z", "to": END},
                "query": {"kind": "aggregate",
                          "select": [{"as": "p95", "fn": "quantile", "field": "request_time",
                                      "q": 0.95}, {"as": "requests", "fn": "count"}],
                          "group_by": [{"field": "endpoint"}],
                          "order_by": [{"key": "p95", "dir": "desc"}]}}
        engine = [self.engine(work, spec, config) for _ in range(self.warm_runs + 1)][1:]
        expected = {r["endpoint"]: (float(r["p95"]), r["requests"]) for r in engine[0][0]}
        runs = []
        for _ in range(self.warm_runs + 1):
            result = json.loads(self.php("nginx.php", ["/logs/access.log"],
                                         [f"{work}/logs:/logs:ro"]))
            got = {e: (p, n) for e, p, n in result["rows"]}
            same = got.keys() == expected.keys() and all(
                got[e][1] == expected[e][1] and abs(got[e][0] - expected[e][0]) < 1e-9 for e in got)
            if not same:
                fail(f"nginx: PHP {got} differs from the engine {expected}", 1)
            runs.append(result)
        runs = runs[1:]
        php = statistics.median(r["seconds"] for r in runs)
        ours = statistics.median(seconds for _, seconds in engine)
        say("")
        say(f"nginx SAMPLE of {self.sample} lines, warm, {len(runs)} runs, median; not scaled up. "
            f"{runs[0]['skipped']} lines skipped.")
        say("| reader | s | ns/line | limit |")
        say("|---|---|---|---|")
        say(f"| plain PHP, fgets + preg_match + sort | {php:.2f} | {php / self.sample * 1e9:.0f} | "
            f"the shared 2 CPU / 2 GB cgroup, one thread; PHP peak {runs[0]['php_peak_mb']:.0f} MB |")
        say(f"| Astrolab engine, raw log, process start included | {ours:.2f} | "
            f"{ours / self.sample * 1e9:.0f} | the whole 2 vCPU machine |")
        shutil.rmtree(work)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--engine", required=True)
    parser.add_argument("--generate", required=True)
    parser.add_argument("--data", required=True)
    parser.add_argument("--quick", action="store_true")
    options = parser.parse_args()
    bench = Baseline(options)
    bench.cleanup()
    try:
        bench.run()
    finally:
        bench.cleanup()


if __name__ == "__main__":
    main()
