//! The `Astrolab` service: entry points, execution and the fake.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use astrolab::{
    clock::{Clock, SystemClock},
    config::Config,
    exec,
    limits::{CancellationToken, clamp},
    plan,
    result::{Meta, TZDATA_VERSION, Value},
    spec::{Ident, Output, Spec},
};
use serde::de::DeserializeOwned;

use crate::{Error, Query, Security};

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
}

/// The engine handle held by the container, and the facade for starting queries.
pub struct Astrolab {
    config: Arc<Config>,
    clock: Arc<dyn Clock>,
    fake: Option<Fake>,
}

impl Astrolab {
    /// An engine over `config`, reading the system clock.
    pub fn new(config: Config) -> Self {
        Self {
            config: Arc::new(config),
            clock: Arc::new(SystemClock),
            fake: None,
        }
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
        if !matches!(spec.output, None | Some(Output::Rows {})) {
            return Err(Error::ExportUnsupported);
        }
        if spec.cache.is_some() {
            return Err(Error::CacheUnsupported);
        }
        if let Some(fake) = &self.fake {
            return self.record(fake, spec);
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

    /// A double that records specs and reads nothing: `app.swap(Astrolab::fake())`.
    pub fn fake() -> Self {
        Self {
            fake: Some(Fake::default()),
            ..Self::new(Config::default())
        }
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

    fn record(&self, fake: &Fake, spec: Spec) -> Result<QueryResult, Error> {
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

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
