//! The `entries` operation (`docs/log-entries.md`) over real files.
#![cfg(unix)]
use astrolab::{
    Error,
    config::Config,
    entries::{run, run_sharing},
    limits::CancellationToken,
};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, UNIX_EPOCH},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A directory of logs, with a Laravel, an access, an error and a JSON lines source over it.
struct Logs {
    dir: PathBuf,
    config: Config,
}
impl Drop for Logs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Logs {
    fn new() -> Self {
        Self::with("")
    }
    /// `extra` is added to every source.
    fn with(extra: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "astrolab-entries-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let d = dir.display();
        let mut config = Config::from_toml(&format!(
            r#"
[sources.app]
kind = "logs"
parser = "laravel"
base_dir = "{d}"
glob = "laravel*"
{extra}
[sources.web]
kind = "logs"
parser = "nginx_combined_request_time"
base_dir = "{d}"
glob = "access.log*"
{extra}
[[sources.web.endpoint_rules]]
match = "/users/:id"
[sources.errors]
kind = "logs"
parser = "nginx_error"
base_dir = "{d}"
glob = "error.log*"
{extra}
[[sources.errors.endpoint_rules]]
match = "/users/:id"
[sources.json]
kind = "logs"
parser = "jsonl"
base_dir = "{d}"
glob = "app*.ndjson"
{extra}
[sources.events]
kind = "events"
"#
        ))
        .unwrap();
        // Tests run in parallel and share the process-wide query slots.
        config.limits.max_concurrent_queries = 1000;
        config.limits.timeout_ms = 120_000;
        Self { dir, config }
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        fs::write(self.dir.join(name), content).unwrap();
    }
    fn append(&self, name: &str, content: &str) {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(self.dir.join(name))
            .unwrap();
        file.write_all(content.as_bytes()).unwrap();
    }
    /// Sets when the file last changed, as if written then.
    fn changed(&self, name: &str, second: u64) {
        fs::OpenOptions::new()
            .write(true)
            .open(self.dir.join(name))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(second))
            .unwrap();
    }

    fn ask(&self, request: &Value) -> Result<Value, Error> {
        run(
            request.to_string().as_bytes(),
            &self.config,
            &CancellationToken::default(),
        )
        .map(|a| serde_json::to_value(a).unwrap())
    }
    fn answer(&self, request: Value) -> Value {
        self.ask(&request).unwrap()
    }
    fn entries(&self, request: Value) -> Vec<Value> {
        self.answer(request)["entries"].as_array().unwrap().clone()
    }
    fn messages(&self, request: Value) -> Vec<String> {
        texts(&self.entries(request), "message")
    }

    /// Every entry, following `next`; the pages' cursors are checked on the way.
    fn pages(&self, request: &Value, limit: usize, share: Option<u64>) -> Vec<Value> {
        let mut request = request.clone();
        request["limit"] = limit.into();
        let mut all = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10_000 {
            let answer = run_sharing(
                request.to_string().as_bytes(),
                &self.config,
                &CancellationToken::default(),
                share,
            )
            .unwrap();
            let page = answer.entries;
            assert!(page.len() <= limit);
            if answer.complete && answer.next.is_some() {
                assert_eq!(page.len(), limit, "a page short of its limit is the last");
            }
            // Stop at once: a cursor that goes back would page for ever.
            for entry in page {
                assert!(seen.insert(entry["id"].to_string()), "twice: {entry}");
                all.push(entry);
            }
            let Some(next) = answer.next else {
                assert!(answer.complete);
                return all;
            };
            assert!(next.len() <= 2000, "{}", next.len());
            assert!(
                next.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-~".contains(&b)),
                "{next}"
            );
            request["cursor"] = next.into();
        }
        panic!("paging does not end");
    }
}

fn texts(entries: &[Value], member: &str) -> Vec<String> {
    entries
        .iter()
        .map(|e| e[member].as_str().unwrap().to_owned())
        .collect()
}

/// Seconds since 1970 of 2026-03-01T00:00:00Z.
const DAY: u64 = 1_772_323_200;

/// `DAY + second` as Laravel writes it and as RFC 3339.
fn clock(second: u64) -> (String, String) {
    let (day, s) = (1 + second / 86_400, second % 86_400);
    let (month, day) = match day {
        1..=31 => (3, day),
        32..=61 => (4, day - 31),
        62..=92 => (5, day - 61),
        93..=122 => (6, day - 92),
        123..=153 => (7, day - 122),
        154..=184 => (8, day - 153),
        185..=214 => (9, day - 184),
        215..=245 => (10, day - 214),
        246..=275 => (11, day - 245),
        _ => (12, day - 275),
    };
    let time = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    (
        format!("2026-{month:02}-{day:02} {time}"),
        format!("2026-{month:02}-{day:02}T{time}Z"),
    )
}

fn line(second: u64, level: &str, message: &str) -> String {
    format!("[{}] production.{level}: {message} \n", clock(second).0)
}
fn hit(second: u64, path: &str, status: u16, seconds: &str) -> String {
    let t = second % 86_400;
    format!(
        "192.0.2.1 - - [01/Mar/2026:{:02}:{:02}:{:02} +0000] \"GET {path} HTTP/1.1\" {status} 10 \"-\" \"agent\" {seconds}\n",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}

fn exception_record(second: u64) -> String {
    format!(
        "[{}] production.ERROR: Charge failed {{\"order\":7,\"exception\":\"[object] (App\\\\PaymentException(code: 402): card refused\n(try another) at /app/Billing.php:42)\n[stacktrace]\n#0 /app/Orders.php(18): App\\\\Billing->charge()\n#1 {{main}}\n\n[previous exception] [object] (RuntimeException(code: 0): timeout at /app/Http.php:9)\n[stacktrace]\n#0 {{main}}\n\"}} \n",
        clock(second).0
    )
}

#[test]
fn a_laravel_exception_is_read_whole() {
    let logs = Logs::new();
    logs.write(
        "laravel.log",
        format!(
            "{}{}{}",
            line(1, "INFO", "before"),
            exception_record(2),
            line(3, "INFO", "after")
        ),
    );
    let list = logs.answer(json!({"source":"app"}));
    assert_eq!(list["parser"], "laravel");
    assert_eq!(list["unreadable_lines"], 0);
    assert_eq!(list["next"], Value::Null);
    assert_eq!(list["complete"], true);
    assert_eq!(list["reached"], clock(1).1);
    let e = &list["entries"][1];
    assert_eq!(
        *e,
        json!({"id": e["id"], "ts": clock(2).1, "level": "ERROR", "channel": "production",
            "message": "Charge failed", "truncated": true})
    );
    assert_eq!(list["entries"][0]["truncated"], false);
    let whole = logs.entries(json!({"source":"app","mode":"entry","id":e["id"]}));
    assert_eq!(whole.len(), 1);
    let e = &whole[0];
    assert_eq!(e["message"], "Charge failed");
    // Shown by `exception` and `trace`, so not a second time.
    assert_eq!(e["context"], json!({"order":7}));
    assert_eq!(
        e["exception"],
        json!({"class": "App\\PaymentException", "message": "card refused\n(try another)",
            "file": "/app/Billing.php", "line": 42, "code": 402})
    );
    let trace = e["trace"].as_array().unwrap();
    assert_eq!(trace.len(), 4, "{trace:?}");
    assert_eq!(trace[0], "#0 /app/Orders.php(18): App\\Billing->charge()");
    assert!(
        trace[2]
            .as_str()
            .unwrap()
            .starts_with("[previous exception] [object] (RuntimeException")
    );
}

#[test]
fn an_exception_leaves_the_context_only_when_nothing_is_lost() {
    let logs = Logs::new();
    let record = |second, exception: &str| {
        line(second, "ERROR", &format!("x {{\"exception\":{exception}}}"))
    };
    logs.write(
        "laravel.log",
        [
            record(
                1,
                "\"[object] (PDOException(code: 42S02): no table at /a.php:3)\"",
            ),
            record(2, "\"[object] (RuntimeException(code: 0): m at /a.php:3)\""),
            record(3, "\"[object] (something else)\""),
            record(
                4,
                "{\"class\":\"E\",\"message\":\"m\",\"code\":0,\"file\":\"/a.php:3\"}",
            ),
            record(5, "{\"class\":\"E\",\"previous\":{\"class\":\"F\"}}"),
        ]
        .concat(),
    );
    let entries: Vec<Value> = logs
        .entries(json!({"source":"app"}))
        .iter()
        .rev()
        .map(|e| logs.entries(json!({"source":"app","mode":"entry","id":e["id"]}))[0].clone())
        .collect();
    assert_eq!(entries[0]["context"], json!({}));
    assert_eq!(entries[0]["exception"]["code"], "42S02");
    assert_eq!(entries[1]["context"], json!({}));
    assert!(entries[1]["exception"].get("code").is_none());
    assert_eq!(
        entries[2]["context"],
        json!({"exception":"[object] (something else)"})
    );
    assert_eq!(entries[2]["exception"], Value::Null);
    assert_eq!(entries[3]["context"], json!({}));
    assert_eq!(
        entries[3]["exception"],
        json!({"class":"E","message":"m","file":"/a.php","line":3})
    );
    assert!(entries[4]["context"]["exception"]["previous"].is_object());

    // A record that was cut keeps what it has.
    let mut logs = logs;
    logs.config.limits.max_record_bytes = 120;
    logs.write(
        "laravel.log",
        format!(
            "{}{}",
            record(1, "\"[object] (E(code: 0): m at /a.php:3)\""),
            "#0 more\n".repeat(30)
        ),
    );
    let id = logs.entries(json!({"source":"app"}))[0]["id"].clone();
    let cut = logs.entries(json!({"source":"app","mode":"entry","id":id}))[0].clone();
    assert_eq!(cut["truncated"], true);
    assert!(cut.to_string().contains("[object] (E(code: 0)"), "{cut}");
}

#[test]
fn a_number_with_a_point_is_one_number() {
    let logs = Logs::new();
    let messages = [
        "slow: 3.1 seconds",
        "slow: 5 seconds",
        "paid 1,250.00 then left",
        "paid 3 then left",
        "v1.2.3 of 10.0.0.1 up.",
        "v2 of 9 up.",
        "v2 of 9, 8 up.",
    ];
    logs.write(
        "laravel.log",
        messages
            .iter()
            .zip(1..)
            .map(|(m, at)| line(at, "INFO", m))
            .collect::<String>(),
    );
    let groups = logs.answer(json!({"source":"app","mode":"groups"}));
    let counts: Vec<u64> = groups["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["count"].as_u64().unwrap())
        .collect();
    // The last has two numbers, apart.
    assert_eq!(counts, [1, 2, 2, 2], "{groups}");
}

#[test]
fn an_older_trace_of_plain_lines_is_a_trace() {
    let logs = Logs::new();
    logs.write(
        "laravel.log",
        format!(
            "{}#0 /app/a.php(1): a()\n#1 {{main}}\n{}lines of one message {{\"a\":1}} []\n",
            line(1, "ERROR", "boom {\"user\":3}"),
            line(2, "INFO", "two")
        ),
    );
    let ids = texts(&logs.entries(json!({"source":"app"})), "id");
    let entry = |id: &str| logs.entries(json!({"source":"app","mode":"entry","id":id}))[0].clone();
    let old = entry(&ids[1]);
    assert_eq!(old["message"], "boom");
    assert_eq!(old["context"], json!({"user":3}));
    assert_eq!(old["trace"], json!(["#0 /app/a.php(1): a()", "#1 {main}"]));
    assert_eq!(old["exception"], Value::Null);
    let lines = entry(&ids[0]);
    assert_eq!(lines["message"], "two \nlines of one message");
    assert_eq!(lines["context"], json!({"a":1}));
    assert_eq!(lines["trace"], json!([]));
}

#[test]
fn crlf_bad_bytes_nul_and_no_last_newline() {
    let logs = Logs::new();
    let mut data = Vec::new();
    data.extend_from_slice(b"[2026-03-01 00:00:01] a.INFO: crlf {\"k\":\"x\r\ny\"} []\r\n");
    data.extend_from_slice(b"[2026-03-01 00:00:02] a.INFO: bad \xff\xfe byte\n");
    data.extend_from_slice(b"[2026-03-01 00:00:03] a.INFO: nul \0 byte\n");
    data.extend_from_slice(b"[2026-03-01 00:00:04] a.INFO: unfinished");
    logs.write("laravel.log", &data);
    let entries = logs.entries(json!({"source":"app"}));
    assert_eq!(
        texts(&entries, "message"),
        [
            "unfinished",
            "nul \0 byte",
            "bad \u{fffd}\u{fffd} byte",
            "crlf"
        ]
    );
    let first = logs.entries(json!({"source":"app","mode":"entry","id":entries[3]["id"]}));
    assert_eq!(first[0]["context"], json!({"k":"x\ny"}));

    let mut web = hit(1, "/a", 200, "0.1").replace('\n', "\r\n").into_bytes();
    web.extend_from_slice(b"\n\xff\n");
    web.extend_from_slice(hit(2, "/b", 200, "0.1").trim_end().as_bytes());
    logs.write("access.log", web);
    let answer = logs.answer(json!({"source":"web"}));
    assert_eq!(
        texts(answer["entries"].as_array().unwrap(), "path"),
        ["/b", "/a"]
    );
    assert_eq!(answer["unreadable_lines"], 2);
}

#[test]
fn lines_of_no_entry_and_empty_files() {
    let logs = Logs::new();
    logs.write("laravel-a.log", "#0 lost\n#1 lost\n\n");
    logs.write("laravel-b.log", "");
    let answer = logs.answer(json!({"source":"app"}));
    assert_eq!(answer["entries"], json!([]));
    assert_eq!(answer["unreadable_lines"], 3);
    assert_eq!(answer["next"], Value::Null);
    assert_eq!(answer["complete"], true);
    assert_eq!(answer["reached"], Value::Null);
}

#[test]
fn a_record_over_the_limit_is_cut_and_its_neighbours_are_not() {
    let mut logs = Logs::new();
    logs.config.limits.max_record_bytes = 300;
    let long = format!(
        "{}{}",
        line(2, "ERROR", "huge"),
        "#9 more of it\n".repeat(20_000)
    );
    logs.write(
        "laravel.log",
        format!("{}{long}{}", line(1, "INFO", "old"), line(3, "INFO", "new")),
    );
    let entries = logs.entries(json!({"source":"app"}));
    assert_eq!(texts(&entries, "message")[..1], ["new"]);
    assert_eq!(texts(&entries, "message")[2], "old");
    assert_eq!(entries[1]["truncated"], true);
    // Only the first 300 bytes of the record, its header among them.
    let header = "[2026-03-01 00:00:02] production.ERROR: ".len();
    let shown = logs.entries(json!({"source":"app","mode":"entry","id":entries[1]["id"]}));
    assert!(shown[0]["message"].as_str().unwrap().len() <= 300 - header);
    let whole = logs.entries(json!({"source":"app","mode":"entry","id":entries[1]["id"]}));
    assert_eq!(whole[0]["truncated"], true);
    assert!(whole[0].to_string().len() < 1000);
    // A line cut short is not an nginx line.
    logs.write(
        "access.log",
        format!(
            "{}{}",
            hit(1, "/a", 200, "0.1"),
            hit(2, &"/x".repeat(400), 200, "0.1")
        ),
    );
    let web = logs.answer(json!({"source":"web"}));
    assert_eq!(web["entries"].as_array().unwrap().len(), 1);
    assert_eq!(web["unreadable_lines"], 1);
}

#[test]
fn a_record_is_found_wherever_a_block_ends() {
    let logs = Logs::new();
    // The blocks are counted from the end: move the header of `b` across the first boundary.
    let b = line(2, "ERROR", "b");
    for over in -3_i64..=(b.len() as i64 + 3) {
        let c = line(3, "INFO", "");
        let pad = usize::try_from(65_536 - b.len() as i64 + over).unwrap() - c.len();
        let c = line(3, "INFO", &"c".repeat(pad));
        logs.write("laravel.log", format!("{}{b}{c}", line(1, "INFO", "a")));
        let entries = logs.entries(json!({"source":"app"}));
        let got: Vec<&str> = entries
            .iter()
            .map(|e| &e["message"].as_str().unwrap()[..1])
            .collect();
        assert_eq!(got, ["c", "b", "a"], "{over}");
        let entry = logs.entries(json!({"source":"app","mode":"entry","id":entries[1]["id"]}));
        assert_eq!(entry[0]["message"], "b", "{over}");
    }
}

#[test]
fn several_files_are_merged_by_time() {
    let logs = Logs::new();
    for (file, start) in [
        ("laravel-a.log", 0),
        ("laravel-b.log", 1),
        ("laravel-c.log", 2),
    ] {
        let text: String = (0..5)
            .map(|i| line(start + 3 * i, "INFO", &format!("m{}", start + 3 * i)))
            .collect();
        logs.write(file, text);
        logs.changed(file, DAY + start + 12);
    }
    let expected: Vec<String> = (0..15).rev().map(|i| format!("m{i}")).collect();
    assert_eq!(logs.messages(json!({"source":"app"})), expected);
    // Compressed files are not read.
    logs.write("laravel-d.log.gz", line(100, "INFO", "packed"));
    assert_eq!(logs.messages(json!({"source":"app"})), expected);
}

/// A few files with equal times, records of several lines, long ones and lines of no entry.
fn mixed(logs: &Logs) {
    for file in 0..3_u64 {
        let mut text = String::from("lost line\n");
        for i in 0..14_u64 {
            // Files overlap in time, and some times are equal across files.
            let second = 10 + i * (file + 2);
            let level = ["INFO", "ERROR", "WARNING"][(i % 3) as usize];
            let _ = write!(text, "{}", line(second, level, &format!("f{file} n{i}")));
            if i % 4 == 0 {
                text.push_str("#0 /app/x.php(1): x()\n");
            }
            if i == 7 {
                let _ = write!(text, "{}", line(second, "INFO", &"long ".repeat(30_000)));
            }
        }
        let name = format!("laravel-{file}.log");
        logs.write(&name, text);
        logs.changed(&name, DAY + 10 + 13 * (file + 2));
    }
}

#[test]
fn pages_of_every_size_make_one_read() {
    let logs = Logs::new();
    mixed(&logs);
    for request in [
        json!({"source":"app"}),
        json!({"source":"app","levels":["error"]}),
        json!({"source":"app","from":clock(20).1,"to":clock(41).1}),
        json!({"source":"app","search":"f1 "}),
    ] {
        let mut one = request.clone();
        one["limit"] = 200.into();
        let all = logs.entries(one);
        assert!(all.len() > 8, "{request} {}", all.len());
        for limit in 1..=all.len() + 1 {
            assert_eq!(logs.pages(&request, limit, None), all, "{request} {limit}");
        }
        // And when every request stops after a little reading.
        for share in [1, 70_000, 200_000] {
            assert_eq!(
                logs.pages(&request, 4, Some(share)),
                all,
                "{request} {share}"
            );
        }
    }
}

#[test]
fn appending_and_rotating_between_pages() {
    let logs = Logs::new();
    let hits = |from: u64, to: u64| -> String {
        (from..to)
            .map(|i| hit(i, &format!("/p{i}"), 200, "0.1"))
            .collect()
    };
    logs.write("access.log.1", hits(0, 5));
    logs.changed("access.log.1", DAY + 5);
    logs.write("access.log", hits(5, 10));
    logs.changed("access.log", DAY + 10);
    let first = logs.answer(json!({"source":"web","limit":3}));
    let mut seen = texts(first["entries"].as_array().unwrap(), "path");
    // More is written, the file is renamed and a new one takes its name.
    logs.append("access.log", &hits(20, 23));
    fs::rename(logs.dir.join("access.log.1"), logs.dir.join("access.log.2")).unwrap();
    fs::rename(logs.dir.join("access.log"), logs.dir.join("access.log.1")).unwrap();
    logs.write("access.log", hits(30, 33));
    let mut cursor = first["next"].clone();
    while !cursor.is_null() {
        // A cursor that goes back would page for ever.
        assert!(seen.len() <= 10, "{seen:?}");
        let page = logs.answer(json!({"source":"web","limit":3,"cursor":cursor}));
        seen.extend(texts(page["entries"].as_array().unwrap(), "path"));
        cursor = page["next"].clone();
    }
    let expected: Vec<String> = (0..10).rev().map(|i| format!("/p{i}")).collect();
    assert_eq!(seen, expected);
}

#[test]
fn many_daily_files_make_a_short_cursor() {
    let logs = Logs::new();
    let mut expected = Vec::new();
    for day in 0..400_u64 {
        let name = format!("laravel-{day:03}.log");
        // The last record of a day and the first of the next are close in time.
        let times = [day * 600, day * 600 + 300, day * 600 + 599];
        let text: String = times
            .iter()
            .map(|&t| line(t, "INFO", &format!("t{t}")))
            .collect();
        logs.write(&name, text);
        logs.changed(&name, DAY + times[2]);
        expected.extend(times.map(|t| format!("t{t}")));
    }
    expected.reverse();
    let request = json!({"source":"app"});
    assert_eq!(
        logs.messages(json!({"source":"app","limit":200})),
        expected[..200]
    );
    for limit in [7, 200] {
        let got = logs.pages(&request, limit, None);
        assert_eq!(texts(&got, "message"), expected, "{limit}");
    }
    assert_eq!(
        texts(&logs.pages(&request, 50, Some(100_000)), "message"),
        expected
    );
    // A window in the middle, found without reading the days above it.
    let window = json!({"source":"app","from":clock(600).1,"to":clock(1500).1});
    assert_eq!(logs.messages(window), ["t1200", "t1199", "t900", "t600"]);
}

#[test]
fn many_files_written_at_once() {
    let logs = Logs::new();
    // Every file is being written in the same minute.
    let write = |files: u64| {
        for file in 0..files {
            let text: String = (0..4)
                .map(|i| line(1000 + i * 10 + file % 7, "INFO", &format!("f{file} n{i}")))
                .collect();
            let name = format!("laravel-{file:03}.log");
            logs.write(&name, text);
            logs.changed(&name, DAY + 1040);
        }
    };
    write(60);
    let request = json!({"source":"app"});
    let got = logs.pages(&request, 33, None);
    let mut times = texts(&got, "ts");
    let mut names = texts(&got, "message");
    assert!(times.windows(2).all(|w| w[0] >= w[1]));
    times.dedup();
    names.sort();
    names.dedup();
    assert_eq!((got.len(), names.len(), times.len()), (240, 240, 28));
    assert_eq!(
        logs.entries(json!({"source":"app","limit":200})),
        got[..200]
    );
    write(300);
    let refused = logs.ask(&json!({"source":"app","limit":5})).unwrap_err();
    assert_eq!(refused.code(), "limit_exceeded", "{refused}");
    assert!(refused.to_string().contains("max_partitions_scanned"));
    // Without a cursor to give, they are read.
    assert_eq!(
        logs.answer(json!({"source":"app","mode":"groups"}))["complete"],
        true
    );
}

#[test]
fn a_cursor_that_is_not_one_is_refused() {
    let logs = Logs::new();
    logs.write("laravel.log", line(1, "INFO", "x"));
    for bad in ["x", "2_?", &format!("2__{}.1", "1".repeat(3000))] {
        let error = logs.ask(&json!({"source":"app","cursor":bad})).unwrap_err();
        assert_eq!(error.code(), "spec_invalid", "{bad}");
    }
}

#[test]
fn an_id_stays_and_a_gone_one_finds_nothing() {
    let logs = Logs::new();
    logs.write(
        "laravel.log",
        format!("{}{}", line(1, "INFO", "one"), line(2, "INFO", "two")),
    );
    let id = logs.entries(json!({"source":"app"}))[1]["id"].clone();
    logs.append("laravel.log", &line(3, "INFO", "three"));
    fs::rename(
        logs.dir.join("laravel.log"),
        logs.dir.join("laravel-old.log"),
    )
    .unwrap();
    let got = logs.entries(json!({"source":"app","mode":"entry","id":id}));
    assert_eq!(texts(&got, "message"), ["one"]);
    let (ino, _) = id.as_str().unwrap().split_once('-').unwrap();
    for gone in [
        "1-0".to_owned(),
        "nonsense".to_owned(),
        format!("{ino}-3"),
        format!("{ino}-999999"),
    ] {
        let got = logs.answer(json!({"source":"app","mode":"entry","id":gone}));
        assert_eq!(got["entries"], json!([]), "{gone}");
    }
}

#[test]
fn filters_and_their_edges() {
    let logs = Logs::new();
    logs.write(
        "laravel.log",
        format!(
            "{}{}{}",
            line(10, "info", "Alpha"),
            line(20, "ERROR", "beta {\"Note\":\"Caf\u{e9} 50%\"}"),
            exception_record(30)
        ),
    );
    let ask = |mut r: Value| {
        r["source"] = "app".into();
        logs.messages(r)
    };
    let all = ["Charge failed", "beta", "Alpha"];
    assert_eq!(ask(json!({"from":clock(10).1})), all);
    assert_eq!(ask(json!({"from":clock(11).1})), all[..2]);
    assert_eq!(ask(json!({"to":clock(30).1})), all[1..]);
    assert_eq!(ask(json!({"to":clock(31).1})), all);
    assert_eq!(ask(json!({"levels":["Info","error"]})), all);
    assert_eq!(ask(json!({"levels":["info"]})), ["Alpha"]);
    assert_eq!(ask(json!({"search":"ALPHA"})), ["Alpha"]);
    // Part of the context, of the exception and of the trace.
    assert_eq!(ask(json!({"search":"note"})), ["beta"]);
    assert_eq!(ask(json!({"search":"Caf\u{e9} 50%"})), ["beta"]);
    assert_eq!(ask(json!({"search":"paymentexception"})), ["Charge failed"]);
    assert_eq!(ask(json!({"search":"Orders.php(18)"})), ["Charge failed"]);
    assert_eq!(ask(json!({"search":"charge()"})), ["Charge failed"]);
    // The names of the answer's own parts are not in the log.
    assert!(ask(json!({"search":"class"})).is_empty());

    logs.write(
        "access.log",
        format!(
            "{}{}{}",
            hit(1, "/users/7", 200, "0.5"),
            hit(2, "/cart?x=1", 404, "-"),
            hit(3, "/users/8", 500, "2.0")
        ),
    );
    let web = |mut r: Value| {
        r["source"] = "web".into();
        texts(&logs.entries(r), "path")
    };
    assert_eq!(
        web(json!({"status_min":404,"status_max":500})),
        ["/users/8", "/cart"]
    );
    assert_eq!(web(json!({"status_max":200})), ["/users/7"]);
    assert_eq!(web(json!({"status_min":501})), Vec::<String>::new());
    assert_eq!(web(json!({"path":"users"})), ["/users/8", "/users/7"]);
    assert_eq!(web(json!({"min_seconds":0.5})), ["/users/8", "/users/7"]);
    assert_eq!(web(json!({"min_seconds":0.6})), ["/users/8"]);
    // Text the engine writes itself is found although the line does not have it.
    assert_eq!(web(json!({"search":"other"})), ["/cart"]);
    assert_eq!(
        web(json!({"search":"/users/:id"})),
        ["/users/8", "/users/7"]
    );
    let id = logs.entries(json!({"source":"web"}))[1]["id"].clone();
    let whole = logs.entries(json!({"source":"web","mode":"entry","id":id}))[0].clone();
    assert_eq!(whole["target"], "/cart?x=1");
    assert_eq!(whole["protocol"], "HTTP/1.1");
    assert_eq!(whole["user_agent"], "agent");
    assert_eq!(whole["endpoint"], "(other)");
    assert_eq!(whole["seconds"], Value::Null);
}

#[test]
fn a_request_is_a_closed_object_with_values_in_range() {
    let logs = Logs::new();
    for bad in [
        json!({"source":"app","extra":1}),
        json!({"source":"app","limit":0}),
        json!({"source":"app","limit":201}),
        json!({"source":"app","limit":"5"}),
        json!({"source":"app","mode":"all"}),
        json!({"source":"app","mode":"entry"}),
        json!({"source":"app","id":"1-1"}),
        json!({"source":"app","mode":"groups","cursor":"2_"}),
        json!({"source":"app","levels":[]}),
        json!({"source":"app","from":"yesterday"}),
        json!({"source":"app","from":clock(2).1,"to":clock(1).1}),
        json!({"source":"app","search":""}),
        json!({"source":"app","search":"x".repeat(201)}),
        json!({"source":"app","status_min":200}),
        json!({"source":"app","path":"/"}),
        json!({"source":"app","min_seconds":1}),
        json!({"source":"web","levels":["info"]}),
        json!({"source":"web","status_min":99}),
        json!({"source":"web","status_max":600}),
        json!({"source":"web","min_seconds":-1}),
        json!({"source":"web","path":"x".repeat(513)}),
        json!(["app"]),
        json!({}),
    ] {
        let error = logs.ask(&bad).expect_err(&bad.to_string());
        assert_eq!(error.code(), "spec_invalid", "{bad}");
    }
    for unknown in ["events", "nothing"] {
        let error = logs.ask(&json!({"source":unknown})).unwrap_err();
        assert_eq!(error.code(), "source_unknown", "{unknown}");
    }
}

#[test]
fn groups_are_of_a_kind_and_the_latest_first() {
    let logs = Logs::new();
    logs.write(
        "laravel.log",
        [
            line(1, "ERROR", "Order 17 of 'ann' failed"),
            line(2, "ERROR", "Job 3f2a9c1b-0000-4a4a-8b8b-000000000001 died"),
            line(3, "ERROR", "Order 9 of 'bob' failed"),
            line(4, "WARNING", "Order 9 of 'bob' failed"),
            line(5, "ERROR", "Job 3f2a9c1b-1111-4a4a-8b8b-00000000000f died"),
            line(6, "ERROR", "Order 123456 of \"eve\" failed {\"a\":1}"),
        ]
        .concat(),
    );
    let answer = logs.answer(json!({"source":"app","mode":"groups"}));
    assert_eq!(answer["entries"], json!([]));
    assert_eq!(answer["next"], Value::Null);
    let groups = answer["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 3, "{groups:#?}");
    // A quoted name in single or double quotes is the same kind of quoted text.
    assert_eq!(
        groups[0],
        json!({"id": groups[0]["id"], "level": "ERROR", "channel": "production",
            "message": "Order 123456 of \"eve\" failed", "count": 3,
            "first": clock(1).1, "last": clock(6).1})
    );
    assert_eq!(
        (groups[1]["count"].as_u64(), groups[2]["level"].as_str()),
        (Some(2), Some("WARNING"))
    );
    let limited = logs.answer(json!({"source":"app","mode":"groups","limit":1}));
    assert_eq!(limited["groups"].as_array().unwrap().len(), 1);
    assert_eq!(limited["groups"][0]["count"], 3);

    logs.write(
        "access.log",
        [
            hit(1, "/users/1", 200, "0.1"),
            hit(2, "/users/2", 200, "0.1"),
            hit(3, "/users/2", 500, "0.1"),
        ]
        .concat(),
    );
    let web = logs.answer(json!({"source":"web","mode":"groups"}));
    assert_eq!(
        web["groups"][1],
        json!({"id": web["groups"][1]["id"], "status": 200, "method": "GET",
            "endpoint": "/users/:id", "count": 2, "first": clock(1).1, "last": clock(2).1})
    );
}

#[test]
fn jsonl_members_without_a_name_are_context() {
    let mut logs = Logs::new();
    logs.config.limits.max_record_bytes = 10_000;
    logs.write(
        "app.ndjson",
        concat!(
            "{\"ts\":\"2026-03-01T00:00:01Z\",\"level\":\"INFO\",\"message\":\"a\",\"context\":{\"k\":1},\"user\":5}\n",
            "not json\n",
            "{\"ts\":\"2026-03-01T00:00:02Z\",\"message\":\"b\",\"attempt\":2}\n",
        ),
    );
    let answer = logs.answer(json!({"source":"json"}));
    assert_eq!(answer["parser"], "jsonl");
    assert_eq!(answer["unreadable_lines"], 1);
    let b = &answer["entries"][0];
    assert_eq!(b["level"], Value::Null);
    let whole =
        |e: &Value| logs.entries(json!({"source":"json","mode":"entry","id":e["id"]}))[0].clone();
    assert_eq!(whole(b)["context"], json!({"attempt":2}));
    assert_eq!(
        whole(&answer["entries"][1])["context"],
        json!({"k":1,"user":5})
    );
}

/// A file of about 3 MiB, with records of several lines, and its entries' seconds.
fn big(logs: &Logs) -> Vec<u64> {
    let mut text = String::new();
    let mut times = Vec::new();
    for i in 0..12_000_u64 {
        let second = i * 7 / 3;
        times.push(second);
        let _ = write!(
            text,
            "{}",
            line(second, "INFO", &format!("n{i} {}", "x".repeat(150)))
        );
        if i % 50 == 0 {
            text.push_str(&"#1 /app/long/trace.php(1): y()\n".repeat(40));
        }
        if i == 6000 {
            text.push_str(&"#2 a record far longer than a block\n".repeat(10_000));
        }
    }
    logs.write("laravel.log", text);
    times
}

#[test]
fn halving_finds_what_a_plain_scan_finds() {
    let logs = Logs::new();
    let times = big(&logs);
    let last = *times.last().unwrap();
    for to in [
        0,
        1,
        7,
        500,
        13_990,
        14_000,
        14_001,
        20_000,
        last,
        last + 100,
    ] {
        let expected: Vec<String> = times
            .iter()
            .enumerate()
            .rev()
            .filter(|&(_, &t)| t < to)
            .take(3)
            .map(|(i, _)| format!("n{i}"))
            .collect();
        let got: Vec<String> = logs
            .messages(json!({"source":"app","to":clock(to).1,"limit":3}))
            .iter()
            .map(|m| m.split(' ').next().unwrap().to_owned())
            .collect();
        assert_eq!(got, expected, "{to}");
    }
    // Halving reads little: the top of the file is not looked at.
    let answer = run_sharing(
        json!({"source":"app","to":clock(100).1,"limit":3})
            .to_string()
            .as_bytes(),
        &logs.config,
        &CancellationToken::default(),
        Some(1_000_000),
    )
    .unwrap();
    assert_eq!((answer.entries.len(), answer.complete), (3, true));
}

#[test]
fn a_request_stops_at_its_share_and_goes_on() {
    let logs = Logs::new();
    let times = big(&logs);
    let ask = |r: Value, share: u64| {
        run_sharing(
            r.to_string().as_bytes(),
            &logs.config,
            &CancellationToken::default(),
            Some(share),
        )
        .unwrap()
    };
    let none = ask(json!({"source":"app","search":"absent"}), 200_000);
    assert!(!none.complete && none.entries.is_empty() && none.next.is_some());
    assert!(none.reached.is_some());
    let groups = ask(json!({"source":"app","mode":"groups"}), 200_000);
    assert!(!groups.complete && groups.next.is_none());
    assert_eq!(groups.groups.len(), 1);
    // Following `next` gets to the end, also through a record longer than a share.
    let found = logs.pages(&json!({"source":"app","search":"n1 "}), 10, Some(100_000));
    assert_eq!(found.len(), 1);
    assert_eq!(
        logs.pages(&json!({"source":"app"}), 200, Some(100_000))
            .len(),
        times.len()
    );
}

#[test]
fn secrets_are_hidden_and_cannot_be_searched_for() {
    let logs = Logs::new();
    // Every value here is made up; each must be gone.
    let secrets = [
        ("login password=hunter2pass ok", "hunter2pass"),
        ("{'db_passwd' => 'pw-one two'}", "pw-one two"),
        ("PWD: pwdvalue1", "pwdvalue1"),
        ("client_secret=\"sec ret value\"", "sec ret value"),
        ("?access_token=tok123456&x=1", "tok123456"),
        ("x-api-key: keyvalue99", "keyvalue99"),
        ("the api key: keyvalue98", "keyvalue98"),
        ("aws_access_key_id = accesskeyvalue", "accesskeyvalue"),
        ("private_key: pkvalue55", "pkvalue55"),
        ("Cookie: session=abc; other=cookievalue2", "cookievalue2"),
        ("cvv=987123", "987123"),
        ("Authorization: Custom authvalue77", "authvalue77"),
        ("sent Bearer abcdef1234567890", "abcdef1234567890"),
        ("sent Basic dXNlcjpwYXNz=", "dXNlcjpwYXNz"),
        ("mysql://app:urlpass123@db.local/x", "urlpass123"),
        ("key AKIAIOSFODNN7EXAMPLE used", "AKIAIOSFODNN7EXAMPLE"),
        (
            "gh ghp_0123456789abcdefghijABCDEFGHIJ012345",
            "ghp_0123456789",
        ),
        ("slack xoxb-1234567890-abcdef", "1234567890-abcdef"),
        ("stripe sk_live_0123456789abcdef", "0123456789abcdef"),
        ("jwt eyJhbGciOi.eyJzdWIiOiIx.c2lnbmF0dXJl", "c2lnbmF0dXJl"),
        (
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEpemsecretbody\n-----END RSA PRIVATE KEY-----",
            "MIIEpemsecretbody",
        ),
        ("json \\\"token\\\":\\\"escapedtok1\\\"", "escapedtok1"),
    ];
    let mut text = String::new();
    for (i, (message, _)) in secrets.iter().enumerate() {
        let _ = write!(text, "{}", line(i as u64, "INFO", message));
    }
    let _ = write!(
        text,
        "{}",
        line(
            100,
            "INFO",
            "nested {\"a\":[{\"Password\":\"deepsecret1\",\"API_KEY\":424242,\"tokens\":{\"x\":\"deepsecret2\"}}],\"note\":\"secret=deepsecret3\"}"
        )
    );
    text.push_str(&line(101, "ERROR", "trace"));
    text.push_str("#0 /app/a.php(1): connect('redis://u:tracesecret@h')\n");
    logs.write("laravel.log", text);
    let hidden: Vec<&str> = secrets
        .iter()
        .map(|&(_, s)| s)
        .chain([
            "deepsecret1",
            "424242",
            "deepsecret2",
            "deepsecret3",
            "tracesecret",
        ])
        .collect();
    let list = logs.entries(json!({"source":"app","limit":200}));
    let mut everything = json!(list).to_string();
    for e in &list {
        let whole = logs.entries(json!({"source":"app","mode":"entry","id":e["id"]}));
        everything.push_str(&json!(whole).to_string());
    }
    everything.push_str(
        &logs
            .answer(json!({"source":"app","mode":"groups","limit":200}))
            .to_string(),
    );
    for secret in hidden {
        assert!(!everything.contains(secret), "{secret}");
        let found = logs.entries(json!({"source":"app","search":secret}));
        assert!(found.is_empty(), "search finds {secret}");
    }
    assert!(everything.contains("[hidden]"));
    assert!(
        !logs
            .entries(json!({"source":"app","search":"[hidden]"}))
            .is_empty()
    );
    assert!(
        !logs
            .entries(json!({"source":"app","search":"hidden"}))
            .is_empty()
    );

    // What only talks about a secret stays.
    let plain = [
        "The password field is required",
        "Basic configuration loaded",
        "at /app/PasswordController.php:12",
        "InvalidTokenException: expired",
        "PasswordController::class",
        "mail to https://example.com/a@b",
    ];
    logs.write(
        "laravel.log",
        plain.iter().map(|m| line(1, "INFO", m)).collect::<String>(),
    );
    let mut got = logs.messages(json!({"source":"app"}));
    got.reverse();
    assert_eq!(got, plain);

    logs.write(
        "access.log",
        hit(1, "/reset?token=webtoken123&a=1", 200, "0.1").replace(
            "\"-\"",
            "\"https://u:refpass@shop.example/?secret=refsecret\"",
        ),
    );
    let id = logs.entries(json!({"source":"web"}))[0]["id"].clone();
    let whole = logs.entries(json!({"source":"web","mode":"entry","id":id}))[0].clone();
    assert_eq!(whole["target"], "/reset?token=[hidden]&a=1");
    assert_eq!(
        whole["referer"],
        "https://u:[hidden]@shop.example/?secret=[hidden]"
    );
    assert!(
        logs.entries(json!({"source":"web","search":"webtoken123"}))
            .is_empty()
    );
    assert!(
        logs.entries(json!({"source":"web","search":"refpass"}))
            .is_empty()
    );
}

#[test]
fn a_field_left_out_is_neither_shown_searched_nor_filtered_on() {
    let logs =
        Logs::with("queryable = [\"ts\", \"message\", \"status\", \"time_local\", \"path\"]");
    logs.write(
        "laravel.log",
        line(1, "ERROR", "hello {\"who\":\"inside\"}"),
    );
    let e = logs.entries(json!({"source":"app"}))[0].clone();
    assert_eq!(
        e,
        json!({"id": e["id"], "ts": clock(1).1, "message": "hello", "truncated": false})
    );
    let whole = logs.entries(json!({"source":"app","mode":"entry","id":e["id"]}))[0].clone();
    assert!(whole.get("context").is_none() && whole.get("trace").is_none());
    assert!(
        logs.entries(json!({"source":"app","search":"inside"}))
            .is_empty()
    );
    assert!(
        logs.entries(json!({"source":"app","search":"production"}))
            .is_empty()
    );
    let refused = logs
        .ask(&json!({"source":"app","levels":["error"]}))
        .unwrap_err();
    assert_eq!(refused.code(), "field_not_allowed");
    logs.write("access.log", hit(1, "/a", 200, "3.0"));
    let e = logs.entries(json!({"source":"web"}))[0].clone();
    assert_eq!(
        e,
        json!({"id": e["id"], "ts": clock(1).1, "path": "/a", "status": 200})
    );
    let refused = logs
        .ask(&json!({"source":"web","min_seconds":1}))
        .unwrap_err();
    assert_eq!(refused.code(), "field_not_allowed");
}

#[test]
fn a_symlink_is_refused() {
    let logs = Logs::new();
    logs.write("real", line(1, "INFO", "x"));
    std::os::unix::fs::symlink(logs.dir.join("real"), logs.dir.join("laravel.log")).unwrap();
    let error = logs.ask(&json!({"source":"app"})).unwrap_err();
    assert_eq!(error.code(), "path_refused");
    assert!(!error.to_string().contains(logs.dir.to_str().unwrap()));
}

#[test]
fn time_and_rows_are_bounded() {
    let mut logs = Logs::new();
    big(&logs);
    let token = CancellationToken::default();
    token.cancel();
    let cancelled = run(br#"{"source":"app"}"#, &logs.config, &token).unwrap_err();
    assert_eq!(cancelled, Error::Timeout);
    logs.config.limits.timeout_ms = 0;
    assert_eq!(
        logs.ask(&json!({"source":"app"})).unwrap_err(),
        Error::Timeout
    );
    logs.config.limits.timeout_ms = 120_000;
    logs.config.limits.max_rows_scanned = 100;
    // A record that the search rules out is still one that was seen.
    let rows = logs
        .ask(&json!({"source":"app","search":"absent-word"}))
        .unwrap_err();
    assert_eq!(rows.code(), "limit_exceeded");
}

/// A line of nginx's error log, `second` seconds into March 2026.
fn fault(second: u64, level: &str, text: &str) -> String {
    let date = clock(second).0.replace('-', "/");
    format!("{date} [{level}] 1234#1234: *56 {text}\n")
}

const CLIENT: &str = "client: 203.0.113.20, server: shop.test";

/// The sample of the contract, as nginx writes it.
const REFUSED: &str = r#"connect() failed (111: Connection refused) while connecting to upstream, client: 203.0.113.20, server: shop.test, request: "POST /checkout HTTP/1.1", upstream: "fastcgi://127.0.0.1:9000", host: "shop.test", referrer: "https://shop.test/cart""#;

fn samples() -> String {
    let timed_out = format!(
        "upstream timed out (110: Connection timed out) while reading response header from upstream, {CLIENT}, request: \"GET /users/42?x=1 HTTP/1.1\", upstream: \"http://127.0.0.1:8000/users/42?x=1\", host: \"shop.test\""
    );
    let no_upstreams = format!(
        "no live upstreams while connecting to upstream, {CLIENT}, request: \"GET /users/7 HTTP/1.1\", upstream: \"http://app/users/7\", host: \"shop.test\""
    );
    let body = "a client request body is buffered to a temporary file /var/lib/nginx/body/0000000001, client: 198.51.100.4, server: shop.test, request: \"POST /upload HTTP/1.1\", host: \"shop.test\"";
    let handshake = "SSL_do_handshake() failed (SSL: error:0A00006C:SSL routines::bad key share) while SSL handshaking, client: 198.51.100.9, server: 0.0.0.0:443";
    let stderr = format!(
        "FastCGI sent in stderr: \"PHP message: PHP Fatal error:  Uncaught Exception: boom in /var/www/a.php:3\nStack trace:\n#0 {{main}}\n  thrown in /var/www/a.php on line 3\" while reading response header from upstream, {CLIENT}, request: \"GET /a HTTP/1.1\", upstream: \"fastcgi://unix:/run/php/php-fpm.sock:\", host: \"shop.test\""
    );
    [
        "2026/03/01 00:00:00 [notice] 1#1: using the \"epoll\" event method\n".to_owned(),
        fault(1, "error", REFUSED),
        fault(2, "error", &timed_out),
        fault(3, "error", &no_upstreams),
        fault(4, "warn", body),
        fault(5, "info", handshake),
        fault(6, "error", &stderr),
        "2026/03/01 00:00:07 [emerg] 1#1: bind() to 0.0.0.0:80 failed (98: Address already in use)\n"
            .to_owned(),
    ]
    .concat()
}

#[test]
fn the_error_log_lists_and_shows_an_entry() {
    let logs = Logs::new();
    logs.write("error.log", fault(1, "error", REFUSED));
    let answer = logs.answer(json!({"source":"errors"}));
    assert_eq!(answer["parser"], "nginx_error");
    let brief = answer["entries"][0].clone();
    assert_eq!(
        brief,
        json!({
            "id": brief["id"], "ts": clock(1).1, "level": "error", "channel": "nginx",
            "message": "connect() failed (111: Connection refused) while connecting to upstream",
            "truncated": true, "method": "POST", "path": "/checkout", "ip": "203.0.113.20",
        })
    );
    let whole = logs.entries(json!({"source":"errors","mode":"entry","id":brief["id"]}))[0].clone();
    assert_eq!(
        whole,
        json!({
            "id": brief["id"], "ts": clock(1).1, "level": "error", "channel": "nginx",
            "message": "connect() failed (111: Connection refused) while connecting to upstream",
            "truncated": false, "method": "POST", "path": "/checkout", "endpoint": "(other)",
            "ip": "203.0.113.20", "server": "shop.test", "target": "/checkout",
            "protocol": "HTTP/1.1", "upstream": "fastcgi://127.0.0.1:9000",
            "host": "shop.test", "referer": "https://shop.test/cart",
        })
    );
    println!("LIST {answer}");
    println!(
        "ENTRY {}",
        logs.answer(json!({"source":"errors","mode":"entry","id":brief["id"]}))
    );
}

#[test]
fn every_kind_of_line_is_one_entry() {
    let logs = Logs::new();
    logs.write("error.log", samples());
    let answer = logs.answer(json!({"source":"errors"}));
    assert_eq!(answer["unreadable_lines"], 0);
    let entries = answer["entries"].as_array().unwrap();
    assert_eq!(
        texts(entries, "level"),
        [
            "emergency",
            "error",
            "info",
            "warning",
            "error",
            "error",
            "error",
            "notice"
        ]
    );
    // PHP's lines stay with theirs, and the members at their end are read.
    let stderr = &entries[1];
    assert_eq!(stderr["path"], "/a");
    let whole =
        logs.entries(json!({"source":"errors","mode":"entry","id":stderr["id"]}))[0].clone();
    let message = whole["message"].as_str().unwrap();
    assert!(message.starts_with("FastCGI sent in stderr: \"PHP message: PHP Fatal"));
    assert!(message.contains("\n#0 {main}\n"));
    assert!(message.ends_with("while reading response header from upstream"));
    assert_eq!(whole["upstream"], "fastcgi://unix:/run/php/php-fpm.sock:");
    // A startup line has no members at all, a handshake no request.
    let notice = entries[7].as_object().unwrap();
    assert!(!notice.contains_key("ip") && !notice.contains_key("path"));
    assert_eq!(entries[2]["ip"], "198.51.100.9");
    assert!(entries[2].get("method").is_none());
    let one = logs.entries(json!({"source":"errors","mode":"entry","id":entries[5]["id"]}));
    assert_eq!(one[0]["endpoint"], "/users/:id");
    // Pages give the same entries, and so does reading from a time.
    assert_eq!(logs.pages(&json!({"source":"errors"}), 3, None), *entries);
    let before = logs.entries(json!({"source":"errors","to":clock(7).1}));
    assert_eq!(before, entries[1..]);
}

#[test]
fn the_error_log_is_filtered_and_searched() {
    let logs = Logs::new();
    logs.write("error.log", samples());
    let count = |filter: Value| {
        let mut request = json!({"source":"errors"});
        for (name, value) in filter.as_object().unwrap() {
            request[name] = value.clone();
        }
        logs.entries(request).len()
    };
    assert_eq!(count(json!({"ip":"203.0.113.20"})), 4);
    // Exact: not a part of an address.
    assert_eq!(count(json!({"ip":"203.0.113.2"})), 0);
    assert_eq!(count(json!({"path":"/users/"})), 2);
    assert_eq!(count(json!({"path":"/users/","ip":"203.0.113.20"})), 2);
    assert_eq!(count(json!({"path":"x=1"})), 0, "no query string in a path");
    assert_eq!(count(json!({"levels":["WARNING","emergency"]})), 2);
    assert_eq!(count(json!({"levels":["warn"]})), 0);
    assert_eq!(count(json!({"from":clock(2).1,"to":clock(4).1})), 2);
    assert_eq!(count(json!({"search":"Connection refused"})), 1);
    assert_eq!(count(json!({"search":"fastcgi://127"})), 1);
    // Words of the engine's own, which the file does not have.
    assert_eq!(count(json!({"search":"warning"})), 1);
    assert_eq!(count(json!({"search":"emergency"})), 1);
    assert_eq!(count(json!({"search":"nginx"})), 8);
    assert_eq!(count(json!({"search":"users/:id"})), 2);
    for (source, bad) in [
        ("errors", json!({"status_min":500})),
        ("errors", json!({"min_seconds":1})),
        ("errors", json!({"ip":""})),
        ("errors", json!({"ip":"1".repeat(65)})),
        ("app", json!({"ip":"203.0.113.20"})),
        ("json", json!({"ip":"203.0.113.20"})),
    ] {
        let mut request = json!({"source":source});
        for (name, value) in bad.as_object().unwrap() {
            request[name] = value.clone();
        }
        let error = logs.ask(&request).unwrap_err();
        assert_eq!(error.code(), "spec_invalid", "{request}");
    }
}

#[test]
fn the_access_log_is_filtered_by_address() {
    let logs = Logs::new();
    let other = hit(2, "/b", 200, "0.1").replace("192.0.2.1 ", "192.0.2.10 ");
    logs.write("access.log", hit(1, "/a", 502, "0.1") + &other);
    let paths = |ip: &str| texts(&logs.entries(json!({"source":"web","ip":ip})), "path");
    assert_eq!(paths("192.0.2.1"), ["/a"]);
    assert_eq!(paths("192.0.2.10"), ["/b"]);
    assert!(paths("192.0.2").is_empty());
}

#[test]
fn an_address_left_out_cannot_be_filtered_on() {
    let logs = Logs::with("queryable = [\"ts\", \"message\", \"time_local\", \"path\"]");
    logs.write("error.log", fault(1, "error", REFUSED));
    logs.write("access.log", hit(1, "/a", 200, "0.1"));
    for source in ["errors", "web"] {
        let e = logs.entries(json!({"source":source}))[0].clone();
        assert!(e.get("ip").is_none(), "{e}");
        let refused = logs
            .ask(&json!({"source":source,"ip":"203.0.113.20"}))
            .unwrap_err();
        assert_eq!(refused.code(), "field_not_allowed");
    }
    let e = logs.entries(json!({"source":"errors"}))[0].clone();
    assert!(e.get("level").is_none() && e.get("method").is_none());
    assert_eq!(e["path"], "/checkout");
    assert!(
        logs.entries(json!({"source":"errors","search":"shop.test"}))
            .is_empty()
    );
}

#[test]
fn errors_are_grouped_by_level_and_message() {
    let logs = Logs::new();
    let refused = |n| format!("connect() failed ({n}: Connection refused), {CLIENT}");
    logs.write(
        "error.log",
        fault(1, "error", &refused(111))
            + &fault(2, "error", &refused(110))
            + &fault(3, "crit", &refused(111)),
    );
    let groups = logs.answer(json!({"source":"errors","mode":"groups"}))["groups"].clone();
    assert_eq!(groups.as_array().unwrap().len(), 2);
    assert_eq!(
        groups[1],
        json!({"id": groups[1]["id"], "level": "error", "channel": "nginx",
            "message": "connect() failed (110: Connection refused)", "count": 2,
            "first": clock(1).1, "last": clock(2).1})
    );
    assert_eq!(groups[0]["level"], "critical");
}

#[test]
fn the_sources_zone_is_the_error_logs() {
    let mut logs = Logs::new();
    let source = logs
        .config
        .sources
        .get_mut(&astrolab::spec::Ident::new("errors").unwrap())
        .unwrap();
    if let astrolab::config::SourceConfig::Logs { timezone, .. } = source {
        *timezone = "Africa/Cairo".into();
    }
    logs.write("error.log", fault(36_000, "error", "boom"));
    let e = logs.entries(json!({"source":"errors"}))[0].clone();
    assert_eq!(e["ts"], "2026-03-01T08:00:00Z");
}

#[test]
fn secrets_in_the_error_log_are_hidden() {
    let logs = Logs::new();
    logs.write(
        "error.log",
        fault(
            1,
            "error",
            &format!(
                "token=msgsecret1 rejected, {CLIENT}, request: \"GET /a?password=urlsecret2 HTTP/1.1\", upstream: \"http://u:upsecret3@app/a\", host: \"shop.test\", referrer: \"https://shop.test/?secret=refsecret4\""
            ),
        ),
    );
    let brief = logs.entries(json!({"source":"errors"}))[0].clone();
    let whole = logs.entries(json!({"source":"errors","mode":"entry","id":brief["id"]}))[0].clone();
    let groups = logs.answer(json!({"source":"errors","mode":"groups"}));
    for secret in ["msgsecret1", "urlsecret2", "upsecret3", "refsecret4"] {
        for shown in [&brief, &whole, &groups] {
            assert!(!shown.to_string().contains(secret), "{shown}");
        }
        assert!(
            logs.entries(json!({"source":"errors","search":secret}))
                .is_empty()
        );
    }
    assert_eq!(whole["message"], "token=[hidden] rejected");
    assert_eq!(whole["target"], "/a?password=[hidden]");
    assert_eq!(whole["upstream"], "http://u:[hidden]@app/a");
    assert_eq!(whole["referer"], "https://shop.test/?secret=[hidden]");
}

#[test]
fn a_query_counts_errors_by_level() {
    use astrolab::{clock::FixedClock, exec, plan, spec};
    let logs = Logs::new();
    logs.write("error.log", samples());
    // Compressed files are not read, here as in the list: this one's text would count.
    logs.write("error.log.2.gz", samples());
    let ask = |query: Value| {
        let wire = json!({"spec_version":"1.0","source":{"kind":"logs","name":"errors"},
            "time":{"from":"2026-03-01T00:00:00Z","to":"2026-03-02T00:00:00Z","bucket":"hour"},
            "query":query});
        let spec = spec::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
        let clock = FixedClock::parse("2026-03-05T00:00:00Z").unwrap();
        let plan = plan::build(&spec, &logs.config, &clock)?;
        exec::execute(&plan, CancellationToken::default(), None)
            .map(|r| serde_json::to_value(r).unwrap())
    };
    let out = ask(
        json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}],
        "group_by":[{"field":"level"}]}),
    )
    .unwrap();
    let mut rows: Vec<(String, u64)> = out["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["level"].as_str().unwrap().to_owned(),
                r["n"].as_u64().unwrap(),
            )
        })
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            ("emergency".to_owned(), 1),
            ("error".to_owned(), 4),
            ("info".to_owned(), 1),
            ("notice".to_owned(), 1),
            ("warning".to_owned(), 1),
        ]
    );
    // A query reads lines: the three that only continue a record are not rows.
    assert_eq!(out["meta"]["skipped_lines"], 3);
    let error =
        ask(json!({"kind":"aggregate","select":[{"fn":"sum","field":"ip","as":"n"}]})).unwrap_err();
    assert_eq!(error.code(), "numeric_field_required");
}

/// Pages by number give what following `next` gives, and the count is what is left.
#[test]
fn a_page_is_reached_by_its_number_and_the_rest_is_counted() {
    let logs = Logs::new();
    mixed(&logs);
    for filter in [
        json!({}),
        json!({"levels":["error"]}),
        json!({"search":"n1"}),
        json!({"from":clock(20).1,"to":clock(50).1}),
    ] {
        let mut request = filter;
        request["source"] = "app".into();
        let all = logs.pages(&request, 200, None);
        assert!(all.len() > 5, "{request}");
        for limit in [1, 4, 7] {
            request["limit"] = limit.into();
            request["count"] = 10_000.into();
            let first = logs.answer(request.clone());
            let rest = all.len().saturating_sub(limit);
            assert_eq!(first["entries"], json!(all[..limit]), "{request}");
            assert_eq!(first["remaining"], rest, "{request}");
            assert_eq!(first["remaining_exact"], true);
            // Counting changes nothing else of the answer.
            let mut plain = request.clone();
            plain.as_object_mut().unwrap().remove("count");
            let mut uncounted = first.clone();
            for member in ["remaining", "remaining_exact"] {
                uncounted.as_object_mut().unwrap().remove(member);
            }
            assert_eq!(logs.answer(plain), uncounted, "{request}");

            for offset in 0..=rest {
                let mut page = request.clone();
                page["cursor"] = first["next"].clone();
                page["offset"] = offset.into();
                let got = logs.answer(page);
                let start = limit + offset;
                let end = (start + limit).min(all.len());
                assert_eq!(got["entries"], json!(all[start..end]), "{request} {offset}");
                assert_eq!(got["remaining"], all.len() - end, "{request} {offset}");
                assert_eq!(got["remaining_exact"], true);
            }
            request.as_object_mut().unwrap().remove("count");
        }
    }
}

#[test]
fn numbered_pages_do_not_move_when_something_is_logged() {
    let logs = Logs::new();
    let text: String = (0..10).map(|i| line(i, "INFO", &format!("m{i}"))).collect();
    logs.write("laravel.log", text);
    let first = logs.answer(json!({"source":"app","limit":2,"count":100}));
    assert_eq!(first["remaining"], 8);
    logs.append("laravel.log", &line(60, "INFO", "later"));
    logs.write("laravel-new.log", line(61, "INFO", "later still"));
    let third = json!({"source":"app","limit":2,"count":100,"offset":2,"cursor":first["next"]});
    let answer = logs.answer(third);
    assert_eq!(answer["remaining"], 4);
    assert_eq!(
        texts(answer["entries"].as_array().unwrap(), "message"),
        ["m5", "m4"]
    );
}

#[test]
fn a_count_stops_where_it_is_told_to_and_says_so() {
    let logs = Logs::new();
    let text: String = (0..10).map(|i| line(i, "INFO", &format!("m{i}"))).collect();
    logs.write("laravel.log", text);
    let ask = |count: u64| {
        let answer = logs.answer(json!({"source":"app","limit":2,"count":count}));
        (
            answer["remaining"].as_u64().unwrap(),
            answer["remaining_exact"].as_bool().unwrap(),
        )
    };
    assert_eq!(ask(3), (3, false));
    assert_eq!(ask(9), (8, true));
    // A page that is not full has nothing after it.
    let last = logs.answer(json!({"source":"app","limit":20,"count":5}));
    assert_eq!(
        (&last["remaining"], &last["remaining_exact"]),
        (&json!(0), &json!(true))
    );
    // Past the end: nothing, and it is the end.
    let past = logs.answer(json!({"source":"app","limit":2,"offset":50,"count":5}));
    assert_eq!(past["entries"], json!([]));
    assert_eq!(past["next"], Value::Null);
    assert_eq!(past["complete"], true);
}

#[test]
fn a_count_or_an_offset_that_runs_out_of_its_share_says_so() {
    let logs = Logs::new();
    let text: String = (0..3000)
        .map(|i| line(i, "INFO", &format!("m{i} {}", "x".repeat(200))))
        .collect();
    logs.write("laravel.log", text);
    let ask = |request: Value| {
        let answer = run_sharing(
            request.to_string().as_bytes(),
            &logs.config,
            &CancellationToken::default(),
            Some(200_000),
        );
        serde_json::to_value(answer.unwrap()).unwrap()
    };
    let counted = ask(json!({"source":"app","limit":2,"count":10000}));
    assert_eq!(counted["entries"].as_array().unwrap().len(), 2);
    assert_eq!(counted["complete"], true);
    assert_eq!(counted["remaining_exact"], false);
    let least = counted["remaining"].as_u64().unwrap();
    assert!((100..2998).contains(&least), "{least}");
    // The next page starts where this one ends, not where counting stopped.
    let next = ask(json!({"source":"app","limit":1,"cursor":counted["next"]}));
    assert!(
        next["entries"][0]["message"]
            .as_str()
            .unwrap()
            .starts_with("m2997 ")
    );

    let far = ask(json!({"source":"app","limit":2,"offset":2900}));
    assert_eq!(far["entries"], json!([]));
    assert_eq!(far["complete"], false);
    assert!(far["next"].is_string());
}

#[test]
fn groups_have_pages_too() {
    let logs = Logs::new();
    let names = ["ant", "bee", "cat", "dog", "eel"];
    let text: String = (0..10)
        .map(|i| line(i, "INFO", names[i as usize % 5]))
        .collect();
    logs.write("laravel.log", text);
    let page = |offset: u64, count: u64| {
        let answer = logs.answer(
            json!({"source":"app","mode":"groups","limit":2,"offset":offset,"count":count}),
        );
        (
            texts(answer["groups"].as_array().unwrap(), "message"),
            answer["remaining"].as_u64().unwrap(),
            answer["remaining_exact"].as_bool().unwrap(),
        )
    };
    let named = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert_eq!(page(0, 9), (named(&["eel", "dog"]), 3, true));
    assert_eq!(page(0, 2), (named(&["eel", "dog"]), 2, false));
    assert_eq!(page(4, 9), (named(&["ant"]), 0, true));
    assert_eq!(page(9, 9), (named(&[]), 0, true));
}

#[test]
fn an_offset_and_a_count_have_bounds() {
    let logs = Logs::new();
    logs.write("laravel.log", line(1, "INFO", "one"));
    for good in [
        json!({"offset":100_000}),
        json!({"count":10_000}),
        json!({"offset":0,"count":1}),
    ] {
        let mut request = good;
        request["source"] = "app".into();
        logs.answer(request);
    }
    for bad in [
        json!({"offset":100_001}),
        json!({"offset":-1}),
        json!({"count":0}),
        json!({"count":10_001}),
        json!({"mode":"entry","id":"1-0","offset":0}),
        json!({"mode":"entry","id":"1-0","count":1}),
    ] {
        let mut request = bad;
        request["source"] = "app".into();
        assert!(
            matches!(logs.ask(&request), Err(Error::SpecInvalid { .. })),
            "{request}"
        );
    }
}
