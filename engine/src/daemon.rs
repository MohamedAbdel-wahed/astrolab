//! The Unix-socket daemon.
//!
//! Security properties, each with a test in `engine/tests/`:
//!
//! * The socket exists **mode 0600 from the instant `bind(2)` creates it**: the process `umask` is
//!   set to `0177` around the `bind` call (the engine is a dedicated process, so unlike the library
//!   -- decision A14 -- a scoped `umask` is acceptable here) and there is no later `chmod`.
//! * A leftover socket is replaced **only** when a connect attempt is *refused*, which is what a
//!   dead listener produces. A live listener, a non-socket, or any other probe outcome leaves the
//!   path alone and refuses to start.
//! * A request frame that declares more than 256 KiB closes the connection without its body read.
//! * `query`/`export` take a semaphore slot before planning, with a bounded wait, else `too_busy`.
//! * Each request runs on its own worker thread under `catch_unwind`; a watchdog on the connection
//!   thread cancels it at `timeout_ms` and gives up on it after a short grace. A panic becomes
//!   `internal_error` with no payload; its message goes to the operator log only.
//! * `compact` and `prune` are maintenance, not queries: they take no query slot and `timeout_ms`
//!   does not apply, because a first compaction may rightly take minutes. Only shutdown cancels
//!   them, and they stop at their next safe point. One of them runs at a time
//!   (`compaction_locked`). A caller that gives up waiting does not stop it.
use crate::{
    error::{EngineError, StartupIssue},
    log::{Sink, sanitize},
    protocol::{
        Frame, FrameError, MAX_REQUEST_FRAME, Op, Parsed, error_body, ok_body, parse_request,
        read_frame, write_frame,
    },
    semaphore::Semaphore,
    service::Service,
};
use astrolab_core::{Error as CoreError, config::Config, limits::CancellationToken};
use rustix::fs::Mode;
use serde_json::Value;
use std::{
    any::Any,
    fs,
    io::ErrorKind,
    os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

/// `sockaddr_un.sun_path` is 108 bytes on Linux including the terminator.
const SUN_PATH_MAX: usize = 107;
/// How often a connection waiting for a compaction looks for a shutdown.
const SHUTDOWN_POLL: Duration = Duration::from_millis(50);
/// How long a stopping daemon waits for in-flight connections before it exits anyway.
const DRAIN: Duration = Duration::from_secs(5);

/// What the daemon does with a request. [`Service`] is the real one; tests substitute their own to
/// make a request slow or make it panic.
pub trait Backend: Send + Sync + 'static {
    /// Executes one op. May be cancelled cooperatively through `token`.
    fn execute(
        &self,
        op: Op,
        payload: &[u8],
        token: &CancellationToken,
    ) -> Result<Value, EngineError>;
}
impl Backend for Service {
    fn execute(
        &self,
        op: Op,
        payload: &[u8],
        token: &CancellationToken,
    ) -> Result<Value, EngineError> {
        Service::execute(self, op, payload, token)
    }
}

/// Daemon tunables.
#[derive(Clone)]
pub struct Options {
    /// `limits.max_concurrent_queries`: slots in the query semaphore.
    pub max_concurrent_queries: u64,
    /// How long a `query`/`export` waits for a slot before `too_busy`.
    pub acquire_timeout: Duration,
    /// The watchdog deadline: `limits.timeout_ms`.
    pub request_timeout: Duration,
    /// Extra time after the watchdog cancels a request before the caller is answered `timeout`.
    pub grace: Duration,
    /// `limits.max_response_bytes`: a larger reply becomes `result_too_large`.
    pub max_response_bytes: u64,
    /// Simultaneous connections; one more is answered `too_busy` and closed.
    pub max_connections: usize,
    /// Per-read and per-write socket timeout, so a stalled peer cannot hold a thread.
    pub io_timeout: Duration,
    /// Operator log destination.
    pub log: Sink,
}
impl Options {
    /// Defaults derived from the configured limits.
    pub fn from_config(config: &Config, log: Sink) -> Self {
        Self {
            max_concurrent_queries: config.limits.max_concurrent_queries,
            acquire_timeout: Duration::from_millis(250),
            request_timeout: Duration::from_millis(config.limits.timeout_ms),
            grace: Duration::from_millis(500),
            max_response_bytes: config.limits.max_response_bytes,
            max_connections: 256,
            io_timeout: Duration::from_secs(10),
            log,
        }
    }
}

/// Stops a running [`Server`] from another thread.
#[derive(Clone)]
pub struct ShutdownHandle {
    flag: Arc<AtomicBool>,
    path: PathBuf,
}
impl ShutdownHandle {
    /// Asks the server to stop accepting and drain. Safe to call more than once.
    pub fn trigger(&self) {
        self.flag.store(true, Ordering::SeqCst);
        // `accept` blocks; one connection wakes it so it can observe the flag.
        let _ = UnixStream::connect(&self.path);
    }
}

struct Shared {
    backend: Arc<dyn Backend>,
    opts: Options,
    semaphore: Arc<Semaphore>,
    shutdown: Arc<AtomicBool>,
    active: AtomicUsize,
}

/// A bound, listening daemon.
pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
    shared: Arc<Shared>,
}

impl Server {
    /// Binds the socket privately (see the module docs) and prepares to serve.
    pub fn bind(
        path: &Path,
        backend: Arc<dyn Backend>,
        opts: Options,
    ) -> Result<Self, EngineError> {
        if opts.max_concurrent_queries == 0 {
            return Err(EngineError::Startup(StartupIssue::ConcurrencyZero));
        }
        let (listener, identity) = bind_private(path)?;
        let semaphore = Semaphore::new(opts.max_concurrent_queries);
        Ok(Self {
            listener,
            path: path.to_path_buf(),
            identity,
            shared: Arc::new(Shared {
                backend,
                opts,
                semaphore,
                shutdown: Arc::new(AtomicBool::new(false)),
                active: AtomicUsize::new(0),
            }),
        })
    }

    /// A handle that stops [`Server::serve`].
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle {
            flag: Arc::clone(&self.shared.shutdown),
            path: self.path.clone(),
        }
    }

    /// Accepts connections until shut down, then drains in-flight ones (bounded) and unlinks the
    /// socket -- but only if the path still holds the socket this server created.
    pub fn serve(self) {
        let shared = &self.shared;
        for incoming in self.listener.incoming() {
            if shared.shutdown.load(Ordering::SeqCst) {
                break;
            }
            match incoming {
                Ok(stream) => accept(shared, stream),
                Err(_) => {
                    (shared.opts.log)("accept failed; retrying");
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        let deadline = Instant::now() + DRAIN;
        while shared.active.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if let Ok(md) = fs::symlink_metadata(&self.path)
            && (md.dev(), md.ino()) == self.identity
        {
            let _ = fs::remove_file(&self.path);
        }
        (shared.opts.log)("stopped");
    }
}

/// Counts a connection for the duration of its thread.
struct ConnectionGuard(Arc<Shared>);
impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept(shared: &Arc<Shared>, mut stream: UnixStream) {
    if shared.active.fetch_add(1, Ordering::SeqCst) >= shared.opts.max_connections {
        shared.active.fetch_sub(1, Ordering::SeqCst);
        let _ = stream.set_write_timeout(Some(shared.opts.io_timeout));
        let body = error_body(None, &EngineError::Core(CoreError::TooBusy));
        let _ = write_frame(&mut stream, &body);
        return;
    }
    let guard = ConnectionGuard(Arc::clone(shared));
    let for_thread = Arc::clone(shared);
    let spawned = thread::Builder::new()
        .name("astrolab-conn".into())
        .spawn(move || {
            let _guard = guard;
            // A panic here must not vanish silently (the process panic hook is muted).
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| {
                handle_connection(&for_thread, stream);
            })) {
                (for_thread.opts.log)(&format!("panic in connection: {}", panic_text(&*panic)));
            }
        });
    if spawned.is_err() {
        (shared.opts.log)("could not start a connection thread");
    }
}

fn handle_connection(shared: &Arc<Shared>, mut stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(shared.opts.io_timeout));
    let _ = stream.set_write_timeout(Some(shared.opts.io_timeout));
    loop {
        let body = match read_frame(&mut stream, MAX_REQUEST_FRAME) {
            Ok(Frame::Body(body)) => body,
            Ok(Frame::Eof) => break,
            Err(FrameError::TooLarge) => {
                // Closed without reading the body: the declared length is never trusted.
                (shared.opts.log)("closed connection: request frame over the cap");
                break;
            }
            Err(FrameError::Incomplete) => break,
        };
        let started = Instant::now();
        let (reply, close) = match parse_request(&body) {
            Parsed::Reject { id, error, close } => {
                (shared.opts.log)(&format!("rejected request code={}", error.code()));
                (error_body(id.as_deref(), &error), close)
            }
            Parsed::Request(request) => {
                let outcome = run(shared, request.op, request.payload.as_bytes());
                let code = match &outcome {
                    Ok(_) => "ok",
                    Err(e) => e.code(),
                };
                (shared.opts.log)(&format!(
                    "op={} result={} duration_ms={}",
                    request.op.as_str(),
                    code,
                    started.elapsed().as_millis()
                ));
                (render(shared, &request.id, outcome), false)
            }
        };
        if write_frame(&mut stream, &reply).is_err() || close {
            break;
        }
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// Serialises an outcome, replacing an over-long reply with `result_too_large`.
fn render(shared: &Shared, id: &str, outcome: Result<Value, EngineError>) -> Vec<u8> {
    match outcome {
        Err(error) => error_body(Some(id), &error),
        Ok(result) => {
            let body = ok_body(id, &result);
            if body.len() as u64 > shared.opts.max_response_bytes {
                error_body(
                    Some(id),
                    &EngineError::Core(CoreError::ResultTooLarge {
                        value: shared.opts.max_response_bytes,
                    }),
                )
            } else {
                body
            }
        }
    }
}

/// Runs one op: semaphore first (for query-like ops), then a worker thread under `catch_unwind`
/// watched by the deadline.
fn run(shared: &Arc<Shared>, op: Op, payload: &[u8]) -> Result<Value, EngineError> {
    let permit = if op.is_query_like() {
        Some(
            shared
                .semaphore
                .acquire(shared.opts.acquire_timeout)
                .map_err(|_| EngineError::Core(CoreError::TooBusy))?,
        )
    } else {
        None
    };
    let token = CancellationToken::default();
    let (sender, receiver) = mpsc::sync_channel(1);
    let backend = Arc::clone(&shared.backend);
    let log = Arc::clone(&shared.opts.log);
    let worker_token = token.clone();
    let payload = payload.to_vec();
    let spawned = thread::Builder::new()
        .name("astrolab-worker".into())
        .spawn(move || {
            // The slot is held until the work really ends, even if the caller was already told
            // `timeout`, so a runaway query cannot be joined by an unbounded number of others.
            let _permit = permit;
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                crate::log::with_path_refusal_log(log.clone(), || {
                    backend.execute(op, &payload, &worker_token)
                })
            }));
            let result = match outcome {
                Ok(result) => result,
                Err(panic) => {
                    // The message goes to the operator log and nowhere else.
                    log(&format!("panic in worker: {}", panic_text(&*panic)));
                    Err(EngineError::Internal)
                }
            };
            let _ = sender.send(result);
        });
    if spawned.is_err() {
        return Err(EngineError::Internal);
    }
    if matches!(op, Op::Compact | Op::Prune) {
        return await_maintenance(shared, &receiver, &token);
    }
    match receiver.recv_timeout(shared.opts.request_timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => {
            token.cancel();
            match receiver.recv_timeout(shared.opts.grace) {
                Ok(result) => result,
                Err(_) => Err(EngineError::Core(CoreError::Timeout)),
            }
        }
        Err(RecvTimeoutError::Disconnected) => Err(EngineError::Internal),
    }
}

/// Waits for maintenance without a deadline, cancelling it if the daemon is stopping.
fn await_maintenance(
    shared: &Shared,
    receiver: &mpsc::Receiver<Result<Value, EngineError>>,
    token: &CancellationToken,
) -> Result<Value, EngineError> {
    loop {
        match receiver.recv_timeout(SHUTDOWN_POLL) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) => {
                if shared.shutdown.load(Ordering::SeqCst) {
                    token.cancel();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Err(EngineError::Internal),
        }
    }
}

fn panic_text(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    sanitize(&text)
}

/// Creates the socket mode 0600 **at bind**, replacing a stale one only when proven dead.
///
/// Returns the listener and the `(dev, ino)` of the socket it created.
pub fn bind_private(path: &Path) -> Result<(UnixListener, (u64, u64)), EngineError> {
    if path.as_os_str().as_bytes().len() > SUN_PATH_MAX {
        return Err(EngineError::Startup(StartupIssue::SocketPathTooLong));
    }
    remove_if_stale(path)?;
    // umask is process-global; this is the daemon's startup, before any thread exists. 0177 makes
    // the kernel create the socket as 0777 & !0177 = 0600, so there is never a wider moment.
    let previous = rustix::process::umask(Mode::from_bits_truncate(0o177));
    let bound = UnixListener::bind(path);
    rustix::process::umask(previous);
    let listener = bound.map_err(|_| EngineError::Startup(StartupIssue::SocketBindFailed))?;
    let md = fs::symlink_metadata(path)
        .map_err(|_| EngineError::Startup(StartupIssue::SocketBindFailed))?;
    // Belt and braces: confirm what was created. This only checks; it never repairs with chmod.
    let ours = md.uid() == rustix::process::getuid().as_raw();
    if md.mode() & 0o777 != 0o600 || !ours {
        let _ = fs::remove_file(path);
        return Err(EngineError::Startup(StartupIssue::SocketModeUnsafe));
    }
    Ok((listener, (md.dev(), md.ino())))
}

/// A path that already exists is removed only if it is a socket **and** connecting to it is
/// refused (nothing is listening). A live listener, a regular file, or an inconclusive probe all
/// refuse to start rather than delete something.
fn remove_if_stale(path: &Path) -> Result<(), EngineError> {
    let md = match fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(EngineError::Startup(StartupIssue::SocketProbeFailed)),
    };
    if !md.file_type().is_socket() {
        return Err(EngineError::Startup(StartupIssue::SocketPathNotSocket));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(EngineError::Startup(StartupIssue::SocketInUse)),
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
            fs::remove_file(path).map_err(|_| EngineError::Startup(StartupIssue::SocketProbeFailed))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(EngineError::Startup(StartupIssue::SocketProbeFailed)),
    }
}
