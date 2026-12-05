//! Support code for the engine's integration tests: a throwaway directory with a config, the
//! real `astrolab` binary driven as a subprocess, and a minimal socket client.
//!
//! It lives in the library, not in a `tests/common` module, so that each integration-test target
//! can use the part it needs without a `dead_code` suppression. Nothing in the binary uses it.
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

pub const SENTINEL: &str = "SENTINEL_SECRET_9f3a";
static NEXT: AtomicU32 = AtomicU32::new(0);

/// What a subprocess printed.
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}
impl Out {
    pub fn stdout_json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?}", self.stdout))
    }
    pub fn stderr_json(&self) -> Value {
        serde_json::from_str(&self.stderr)
            .unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {:?}", self.stderr))
    }
    /// The `error.code` on stderr.
    pub fn error_code(&self) -> String {
        self.stderr_json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
    pub fn all_text(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

pub struct Sandbox {
    pub dir: PathBuf,
    bin: PathBuf,
}
impl Sandbox {
    /// `/tmp/ast-<pid>-<n>` (short, because a Unix socket path is limited to 107 bytes) holding
    /// `storage/` (0750), `storage/exports/` (0750) and `logs/` (0750).
    pub fn new(bin: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("ast-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["", "storage", "storage/exports", "logs"] {
            let path = dir.join(sub);
            fs::create_dir_all(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        }
        Self {
            dir,
            bin: PathBuf::from(bin),
        }
    }
    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
    pub fn socket(&self) -> PathBuf {
        self.path("s.sock")
    }

    /// The baseline configuration. `engine_extra` is spliced under `[engine]`; `tail` is appended
    /// (so it may open any table the baseline does not).
    pub fn config_text(&self, engine_extra: &str, tail: &str) -> String {
        let d = self.dir.display();
        format!(
            r#"[engine]
socket = "{d}/s.sock"
{engine_extra}

[storage]
root = "{d}/storage"
export_dir = "{d}/storage/exports"

[sources.events]
kind = "events"

[sources.events.money.amount]
currency = "EGP"
scale = 2

[sources.nginx]
kind = "logs"
parser = "nginx_combined_request_time"
base_dir = "{d}/logs"
glob = "access.log*"

{tail}
"#
        )
    }
    pub fn write_config(&self, engine_extra: &str, tail: &str) -> PathBuf {
        let path = self.path("astrolab.toml");
        fs::write(&path, self.config_text(engine_extra, tail)).unwrap();
        path
    }
    pub fn default_config(&self) -> PathBuf {
        self.write_config("", "")
    }

    pub fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.args(args)
            .env_clear()
            .envs(env.iter().copied())
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// Runs the CLI with `--config` pointing at the baseline config.
    pub fn cli(&self, args: &[&str], stdin: &[u8]) -> Out {
        self.cli_with(args, stdin, &[], Some(&self.path("astrolab.toml")))
    }
    pub fn cli_with(
        &self,
        args: &[&str],
        stdin: &[u8],
        env: &[(&str, &str)],
        config: Option<&Path>,
    ) -> Out {
        let mut all: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        if let Some(c) = config {
            all.push("--config".into());
            all.push(c.display().to_string());
        }
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        run(self.command(&refs, env), stdin)
    }

    /// Ingests events through the real `ingest` subcommand.
    pub fn ingest(&self, events: &[Value]) -> Out {
        let text: String = events.iter().map(|e| format!("{e}\n")).collect();
        self.cli(&["ingest"], text.as_bytes())
    }

    pub fn spawn_daemon(&self, extra: &[&str]) -> Daemon {
        let config = self.path("astrolab.toml");
        self.spawn_daemon_full(extra, &config, &[])
    }

    /// As `spawn_daemon`, with an explicit config path and environment.
    ///
    /// The secret-leak suite needs both: it points the daemon at a config carrying a
    /// sentinel credential and supplies sentinel env vars, then asserts neither reaches
    /// stdout, stderr or the daemon log.
    pub fn spawn_daemon_with(&self, config: &Path, env: &[(&str, &str)]) -> Daemon {
        self.spawn_daemon_full(&[], config, env)
    }

    fn spawn_daemon_full(&self, extra: &[&str], config: &Path, env: &[(&str, &str)]) -> Daemon {
        // The socket to watch must come from the config we are actually launching with, not
        // from the sandbox default. The secret-leak suite deliberately points the daemon at a
        // socket whose PATH contains the sentinel, to prove the path never appears in output;
        // assuming the default here made wait_ready poll the wrong path and report the much
        // more confusing "daemon did not start".
        let socket = Self::socket_in(config).unwrap_or_else(|| self.socket());
        let mut args = vec!["daemon"];
        args.extend_from_slice(extra);
        args.push("--config");
        let config = config.display().to_string();
        args.push(&config);
        let log = fs::File::create(self.path("daemon.log")).unwrap();
        let mut cmd = self.command(&args, env);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log));
        let child = cmd.spawn().unwrap();
        let daemon = Daemon {
            child,
            socket,
            log: self.path("daemon.log"),
        };
        daemon.wait_ready();
        daemon
    }

    /// Reads `socket = "..."` out of a config file, so a spawned daemon is watched on the
    /// socket it will actually bind.
    fn socket_in(config: &Path) -> Option<PathBuf> {
        let text = fs::read_to_string(config).ok()?;
        text.lines()
            .map(str::trim)
            .filter_map(|l| l.strip_prefix("socket"))
            .filter_map(|r| r.trim_start().strip_prefix('='))
            .filter_map(|r| {
                let r = r.trim();
                r.strip_prefix('"')?.strip_suffix('"').map(PathBuf::from)
            })
            .next()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub fn run(mut cmd: Command, stdin: &[u8]) -> Out {
    let mut child = cmd.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    let input = stdin.to_vec();
    // A separate writer thread: the child may exit (or refuse) before reading all of a large input.
    let writer = std::thread::spawn(move || {
        let _ = pipe.write_all(&input);
    });
    let out = child.wait_with_output().unwrap();
    let _ = writer.join();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

pub struct Daemon {
    pub child: Child,
    pub socket: PathBuf,
    pub log: PathBuf,
}
impl Daemon {
    pub fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if UnixStream::connect(&self.socket).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "daemon did not start: {}",
            fs::read_to_string(&self.log).unwrap_or_default()
        );
    }
    pub fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ------------------------------------------------------------------------------ socket client

pub fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(body);
    out
}
pub fn envelope(op: &str, payload: &Value) -> Vec<u8> {
    json!({"protocol_version": 1, "id": "t1", "op": op, "payload": payload})
        .to_string()
        .into_bytes()
}
/// Reads one reply frame, or `None` if the server closed first.
pub fn read_reply(stream: &mut UnixStream) -> Option<Value> {
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .ok()?;
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).ok()?;
    let mut body = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}
pub fn connect(socket: &Path) -> UnixStream {
    UnixStream::connect(socket).unwrap()
}
/// One request on a fresh connection.
pub fn call(socket: &Path, op: &str, payload: &Value) -> Value {
    let mut stream = connect(socket);
    stream.write_all(&frame(&envelope(op, payload))).unwrap();
    read_reply(&mut stream).expect("a reply frame")
}
/// Sends raw bytes (already framed or not) and returns the reply, if any.
pub fn raw(socket: &Path, bytes: &[u8]) -> Option<Value> {
    let mut stream = connect(socket);
    stream.write_all(bytes).ok()?;
    read_reply(&mut stream)
}
/// True when the peer has closed: the next read yields EOF or a reset, not data and not a timeout.
pub fn is_closed(stream: &mut UnixStream) -> bool {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(n) => n == 0,
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
        ),
    }
}

// ------------------------------------------------------------------------------------- data

pub fn event(ts: &str, name: &str, user: &str, city: &str, amount: i64) -> Value {
    json!({"event": name, "ts": ts, "user_id": user, "properties": {"city": city, "amount": amount}})
}
/// Six `hit` events on 2026-12-01: Cairo x4 (user u1..u4), Alex x2.
pub fn sample_events() -> Vec<Value> {
    vec![
        event("2026-12-01T09:00:00Z", "hit", "u1", "Cairo", 1000),
        event("2026-12-01T09:05:00Z", "hit", "u2", "Cairo", 2500),
        event("2026-12-01T10:00:00Z", "hit", "u3", "Cairo", 500),
        event("2026-12-01T11:00:00Z", "hit", "u4", "Cairo", 4075),
        event("2026-12-01T12:00:00Z", "hit", "u5", "Alex", 300),
        event("2026-12-01T13:00:00Z", "hit", "u6", "Alex", 700),
    ]
}
pub fn count_by_city() -> Value {
    json!({
        "spec_version": "1.0",
        "source": {"kind": "events"},
        "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
        "query": {"kind": "aggregate", "group_by": [{"field": "city"}],
                  "select": [{"fn": "count", "as": "n"}, {"fn": "sum", "field": "amount", "as": "revenue"}],
                  "order_by": [{"key": "city"}]}
    })
}
