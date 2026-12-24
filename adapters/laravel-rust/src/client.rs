//! The `Astrolab` service: entry points, execution and the fake.
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use astrolab::{
    clock::{Clock, SystemClock},
    config::Config,
    exec,
    export::{self, Export},
    limits::{CancellationToken, clamp},
    plan,
    result::{Meta, TZDATA_VERSION, Value},
    spec::{Ident, Spec},
};
use serde::de::DeserializeOwned;

use crate::{
    Entries, EntryQuery, Error, Props, Query, Security,
    track::{Buffer, warn_dropped},
};

/// What [`Query::export`] wrote.
#[derive(Debug, Clone)]
pub struct ExportResult {
    /// `csv` or `ndjson`.
    pub format: &'static str,
    /// The file's name under `storage.export_dir`.
    pub filename: String,
    /// Data rows written.
    pub rows_written: usize,
    /// Size of the file.
    pub bytes_written: usize,
    /// The query's metadata.
    pub meta: Meta,
}

/// One result row, keyed by column name.
pub type Row = BTreeMap<Ident, Value>;

/// Builds a row for [`Astrolab::fake_report`].
///
/// # Panics
///
/// Panics when a column name is not a valid identifier, which is a mistake in the test.
pub fn row<'a>(cells: impl IntoIterator<Item = (&'a str, Value)>) -> Row {
    cells
        .into_iter()
        .map(|(name, value)| (Ident::new(name).expect("column name"), value))
        .collect()
}

/// Rows and metadata, as the core returned them.
#[derive(Debug, Clone)]
pub struct QueryResult {
    /// Ordered rows.
    pub rows: Vec<Row>,
    /// Execution and column metadata.
    pub meta: Meta,
}

impl QueryResult {
    /// The rows as a serde struct. Money arrives as a string of minor units.
    pub fn typed<T: DeserializeOwned>(&self) -> Result<Vec<T>, Error> {
        // serde's message can quote row values, so it is dropped.
        serde_json::to_value(&self.rows)
            .and_then(serde_json::from_value)
            .map_err(|_| Error::ResultTypeMismatch)
    }
}

#[derive(Default)]
struct Fake {
    queries: Mutex<Vec<Spec>>,
    stubs: Mutex<BTreeMap<Ident, Vec<Row>>>,
    tracked: Mutex<Vec<(String, Props)>>,
}

/// The engine handle held by the container, and the facade for starting queries.
pub struct Astrolab {
    config: Arc<Config>,
    clock: Arc<dyn Clock>,
    fake: Option<Fake>,
    buffer: Buffer,
    /// `ASTROLAB_ENABLED`; off, `record` does nothing.
    enabled: bool,
}

/// What no flush has written yet is written when the service is dropped with the application,
/// which covers processes that run no ticks.
impl Drop for Astrolab {
    fn drop(&mut self) {
        if let Some(batch) = self.buffer.take() {
            warn_dropped(&batch.write(&self.config, self.clock.as_ref()));
        }
    }
}

impl Astrolab {
    /// An engine over `config`, reading the system clock.
    pub fn new(config: Config) -> Self {
        Self {
            config: Arc::new(config),
            clock: Arc::new(SystemClock),
            fake: None,
            buffer: Buffer::default(),
            enabled: true,
        }
    }

    pub(crate) fn switched(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Replaces the clock that relative windows resolve against.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The core configuration queries run under.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// An ad-hoc query over the default event store.
    pub fn events() -> Query {
        Query::new()
    }

    /// A query over a configured log source.
    pub fn logs(source: &str) -> Query {
        Query::new().logs(source)
    }

    /// Single entries of a configured log source, newest first.
    pub fn entries(source: &str) -> EntryQuery {
        EntryQuery::new(source)
    }

    /// A named report; it is looked up when the query runs.
    pub fn report(name: &str) -> Query {
        Query::for_report(name)
    }

    /// Ordered step completion per identity.
    pub fn funnel<'a>(steps: impl IntoIterator<Item = &'a str>) -> Query {
        Query::funnel(steps)
    }

    /// Cohort return behaviour.
    pub fn retention(cohort_event: &str) -> Query {
        Query::retention(cohort_event)
    }

    /// Security presets.
    pub fn security() -> Security {
        Security
    }

    /// Runs an already-built spec. The core validates it, plans it and executes it on a blocking
    /// thread, since that work is synchronous and CPU-bound.
    pub async fn execute(&self, spec: Spec) -> Result<QueryResult, Error> {
        if export::file_output(&spec).is_some() {
            return Err(Error::NotApplicable { method: "get" });
        }
        if spec.cache.is_some() {
            return Err(Error::CacheUnsupported);
        }
        if let Some(fake) = &self.fake {
            return self.record_query(fake, spec);
        }
        let config = Arc::clone(&self.config);
        let clock = Arc::clone(&self.clock);
        let run = move || {
            let plan = plan::build(&spec, &config, clock.as_ref())?;
            exec::execute(&plan, CancellationToken::default(), None)
        };
        let result = laravel::task::spawn_blocking(run)
            .await
            .map_err(|_| Error::Internal)??;
        Ok(QueryResult {
            rows: result.rows,
            meta: result.meta,
        })
    }

    /// One `entries` request of `docs/log-entries.md`, on a blocking thread like a query. The
    /// fake reads nothing and answers that there is nothing.
    pub(crate) async fn read_entries(&self, request: serde_json::Value) -> Result<Entries, Error> {
        if self.fake.is_some() {
            return Ok(Entries {
                source: request["source"].as_str().unwrap_or_default().to_owned(),
                parser: "laravel",
                entries: Vec::new(),
                groups: Vec::new(),
                next: None,
                complete: true,
                reached: None,
                unreadable_lines: 0,
            });
        }
        let config = Arc::clone(&self.config);
        let run = move || {
            let bytes = request.to_string().into_bytes();
            astrolab::entries::run(&bytes, &config, &CancellationToken::default())
        };
        Ok(laravel::task::spawn_blocking(run)
            .await
            .map_err(|_| Error::Internal)??)
    }

    /// Runs a spec whose `output` names a file and writes it under `storage.export_dir`, by the
    /// same rules as the engine: a plain file name, an atomic publish, no overwrite unless asked.
    pub async fn export(&self, spec: Spec) -> Result<ExportResult, Error> {
        let Some(output) = export::file_output(&spec) else {
            return Err(Error::NotApplicable { method: "export" });
        };
        output.supported()?;
        if spec.cache.is_some() {
            return Err(Error::CacheUnsupported);
        }
        if let Some(fake) = &self.fake {
            let export = Export {
                format: output.format.name(),
                filename: output.filename.to_owned(),
                rows_written: 0,
                bytes_written: 0,
            };
            let meta = self.record_query(fake, spec)?.meta;
            return Ok(exported(export, meta));
        }
        let config = Arc::clone(&self.config);
        let clock = Arc::clone(&self.clock);
        let run = move || -> Result<ExportResult, Error> {
            let plan = plan::build(&spec, &config, clock.as_ref())?;
            let result = exec::execute(&plan, CancellationToken::default(), None)?;
            let output =
                export::file_output(&spec).ok_or(Error::NotApplicable { method: "export" })?;
            let written = output.write(&result, Path::new(&config.storage.export_dir))?;
            Ok(exported(written, result.meta))
        };
        laravel::task::spawn_blocking(run)
            .await
            .map_err(|_| Error::Internal)?
    }

    /// The configuration, for work done on a blocking thread.
    pub(crate) fn shared_config(&self) -> Arc<Config> {
        Arc::clone(&self.config)
    }

    /// The clock, for work done on a blocking thread.
    pub(crate) fn shared_clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Records an event; see [`crate::track`]. It only buffers.
    pub async fn track(name: &str, props: Props) {
        crate::track(name, props).await;
    }

    /// Buffers one event on this service: no I/O, no error.
    pub fn record(&self, name: &str, props: Props) {
        if !self.enabled {
            return;
        }
        match &self.fake {
            Some(fake) => lock(&fake.tracked).push((name.to_owned(), props)),
            None => self.buffer.push(name, props, self.clock.as_ref()),
        }
    }

    /// Writes the buffered events now, on a blocking thread. The `astrolab:flush` tick calls this
    /// in servers and queue workers; call it yourself at the end of a command that tracks a lot.
    pub async fn flush(&self) {
        let Some(batch) = self.buffer.take() else {
            return;
        };
        let events = batch.len();
        let config = Arc::clone(&self.config);
        let clock = Arc::clone(&self.clock);
        let write = move || batch.write(&config, clock.as_ref());
        match laravel::task::spawn_blocking(write).await {
            Ok(dropped) => warn_dropped(&dropped),
            Err(_) => warn_dropped(&BTreeMap::from([("internal", events)])),
        }
    }

    /// Asserts that a tracked event named `name` satisfies `matches`.
    ///
    /// # Panics
    ///
    /// Panics when none does, or on a real engine.
    #[track_caller]
    pub fn assert_tracked(&self, name: &str, matches: impl Fn(&Props) -> bool) {
        let fake = self.fake.as_ref().expect("not a fake");
        assert!(
            lock(&fake.tracked)
                .iter()
                .any(|(event, props)| event == name && matches(props)),
            "no tracked {name} event matched"
        );
    }

    /// Asserts that nothing was tracked.
    ///
    /// # Panics
    ///
    /// Panics when something was, or on a real engine.
    #[track_caller]
    pub fn assert_nothing_tracked(&self) {
        let fake = self.fake.as_ref().expect("not a fake");
        let count = lock(&fake.tracked).len();
        assert!(count == 0, "expected nothing tracked, found {count} events");
    }

    /// A double that records specs and reads nothing: `app.swap(Astrolab::fake())`.
    pub fn fake() -> Self {
        // Not struct update syntax: `Astrolab` implements `Drop`.
        let mut astrolab = Self::new(Config::default());
        astrolab.fake = Some(Fake::default());
        astrolab
    }

    /// Stubs the rows of a registered report. Does nothing on a real engine.
    pub fn fake_report(&self, name: &str, rows: Vec<Row>) {
        let ident = Query::report_ident(name);
        if let (Some(fake), Ok(ident)) = (&self.fake, ident) {
            lock(&fake.stubs).insert(ident, rows);
        }
    }

    /// The specs a fake has received, oldest first.
    pub fn queries(&self) -> Vec<Spec> {
        self.fake
            .as_ref()
            .map(|fake| lock(&fake.queries).clone())
            .unwrap_or_default()
    }

    /// Asserts that some recorded query satisfies `matches`.
    ///
    /// # Panics
    ///
    /// Panics when none does, or on a real engine.
    #[track_caller]
    pub fn assert_queried(&self, matches: impl Fn(&Spec) -> bool) {
        assert!(self.fake.is_some(), "not a fake");
        assert!(
            self.queries().iter().any(matches),
            "no recorded query matched"
        );
    }

    /// Asserts how many queries ran.
    ///
    /// # Panics
    ///
    /// Panics on any other count, or on a real engine.
    #[track_caller]
    pub fn assert_queried_count(&self, count: usize) {
        assert!(self.fake.is_some(), "not a fake");
        assert_eq!(self.queries().len(), count, "recorded query count");
    }

    /// Asserts that nothing ran.
    ///
    /// # Panics
    ///
    /// Panics when a query ran, or on a real engine.
    #[track_caller]
    pub fn assert_nothing_queried(&self) {
        self.assert_queried_count(0);
    }

    fn record_query(&self, fake: &Fake, spec: Spec) -> Result<QueryResult, Error> {
        spec.validate()?;
        let meta = Meta {
            spec_version: spec.spec_version,
            columns: Vec::new(),
            engine_version: "fake".into(),
            rows_scanned: 0,
            skipped_lines: 0,
            duration_ms: 0,
            cache_hit: false,
            partitions_scanned: 0,
            rollup_used: None,
            truncated: false,
            effective_limits: clamp(spec.limits.clone(), &self.config.limits),
            effective_window: self
                .config
                .resolve_window(&spec.time, self.clock.as_ref())?,
            tzdata_version: TZDATA_VERSION.into(),
            skipped_null_identity: 0,
            warnings: Vec::new(),
        };
        let rows = spec
            .report
            .as_ref()
            .and_then(|name| lock(&fake.stubs).get(name).cloned())
            .unwrap_or_default();
        lock(&fake.queries).push(spec);
        Ok(QueryResult { rows, meta })
    }
}

fn exported(export: Export, meta: Meta) -> ExportResult {
    ExportResult {
        format: export.format,
        filename: export.filename,
        rows_written: export.rows_written,
        bytes_written: export.bytes_written,
        meta,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
