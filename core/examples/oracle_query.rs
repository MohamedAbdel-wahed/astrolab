//! Test driver for the independent DuckDB oracle; not an engine or adapter.
use astrolab::{
    clock::FixedClock,
    config::Config,
    exec,
    limits::CancellationToken,
    paths::SourceDir,
    plan::{self, Input},
    spec::{self, Ident},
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
    let input = SourceDir::open_dir(
        Ident::new("events")?,
        Path::new(&request.input_dir),
        "events.ndjson",
    )?;
    let plan = plan::build_with_input(
        &spec,
        &Config::default(),
        &FixedClock::parse(&request.now)?,
        Input::Flat(input),
    )?;
    println!(
        "{}",
        serde_json::to_string(&exec::execute(&plan, CancellationToken::default(), None)?)?
    );
    Ok(())
}
