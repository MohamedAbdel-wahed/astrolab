//! The `astrolab` binary. All logic lives in the library so it can be tested in-process.
#![forbid(unsafe_code)]

use std::ffi::OsString;

fn main() {
    // A panic message can carry anything that was in memory; no caller may ever see it. The CLI
    // catches panics at its boundary and reports `internal_error` with no payload, and the daemon
    // logs a worker panic's text to the operator log itself, so the default hook is silenced.
    std::panic::set_hook(Box::new(|_| {}));
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Never hold a stream lock for the process lifetime: the daemon's worker threads log to
    // stderr, and a lock held here would block every one of them.
    let mut input = std::io::stdin();
    let code = astrolab_engine::cli::run(
        &args,
        &mut input,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        &|name| std::env::var_os(name),
    );
    std::process::exit(code);
}
