//! Test driver for the independent DuckDB oracle; not an engine or adapter.
use astrolab::{
    clock::FixedClock,
    config::Config,
    exec,
    limits::CancellationToken,
    paths::SourceDir,
    plan::{self, Input},
    spec::{self, Ident, Source},
};
use serde::Deserialize;
use std::{
    io::{self, Read},
    path::Path,
};
#[derive(Deserialize)]
struct Request {
    spec: serde_json::Value,
    input_dir: String,
    now: String,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = vec![];
    io::stdin().read_to_end(&mut bytes)?;
    let request: Request = serde_json::from_slice(&bytes)?;
    let spec = spec::from_slice(&serde_json::to_vec(&request.spec)?)?;
    let (source, file) = match &spec.source {
        Source::Events { name } => (
            name.clone().unwrap_or(Ident::new("events")?),
            "events.ndjson".to_owned(),
        ),
        Source::Logs { name } => (name.clone(), format!("{}.log", name.as_str())),
        Source::Database { .. } => return Err("database sources are outside this driver".into()),
    };
    let input = SourceDir::open_dir(source, Path::new(&request.input_dir), &file)?;
    // Large oracle inputs get an explicit operator timeout; production defaults stay unchanged.
    let mut config = Config::default();
    config.limits.timeout_ms = 300_000;
    let plan = plan::build_with_input(
        &spec,
        &config,
        &FixedClock::parse(&request.now)?,
        Input::Flat(input),
    )?;
    println!(
        "{}",
        serde_json::to_string(&exec::execute(&plan, CancellationToken::default(), None)?)?
    );
    Ok(())
}
