//! `track()`: events are buffered in memory and handed to the core's ingest in batches.
//!
//! Redaction, allowlists, size limits and money checks all happen in the core. A failure here is
//! logged as a count plus error codes, never as event contents, and never reaches the caller.
use std::{
    collections::BTreeMap,
    ops::Index,
    sync::{Mutex, PoisonError},
};

use astrolab::{
    clock::Clock,
    config::Config,
    ingest::{Ingestor, WriterId},
    redact::{IncomingEvent, Redactor},
    timestamp::Timestamp,
};
use laravel::container::Inject;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::Astrolab;

/// Events held between two flushes. Further events are counted and dropped.
pub const MAX_BUFFERED_EVENTS: usize = 5000;

/// The default event source, the one `track()` writes to.
const SOURCE: &str = "events";

/// An event's properties, usually written with [`crate::props!`].
///
/// `user_id`, `session_id` and `anon_id` (a string or an integer) and `ts` (an RFC 3339 string or
/// a `laravel::time::Timestamp`) are the event's own columns.
#[derive(Clone, Default)]
pub struct Props {
    values: Map<String, Value>,
    unencodable: bool,
}

impl Props {
    /// Sets one property. A value that cannot be encoded as JSON makes the whole event a drop.
    pub fn insert(&mut self, key: &str, value: impl Serialize) {
        match serde_json::to_value(value) {
            Ok(value) => {
                self.values.insert(key.to_owned(), value);
            }
            Err(_) => self.unencodable = true,
        }
    }
}

/// A property by name; null when absent.
impl Index<&str> for Props {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        self.values.get(key).unwrap_or(&Value::Null)
    }
}

/// Builds [`Props`]: `props! { amount: 45075, city: "Cairo", "cart.size": 2 }`.
#[macro_export]
macro_rules! props {
    ($($key:tt : $value:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut props = $crate::Props::default();
        $(props.insert(::core::stringify!($key).trim_matches('"'), $value);)*
        props
    }};
}

/// Records an event through the application's [`Astrolab`] service. It only buffers: it does no
/// I/O and cannot fail.
///
/// # Panics
///
/// Panics outside an application context, as `laravel::resolve` does.
pub async fn track(name: &str, props: Props) {
    match laravel::resolve::<Astrolab>().await {
        Ok(astrolab) => astrolab.record(name, props),
        Err(_) => warn_dropped(&BTreeMap::from([("not_registered", 1)])),
    }
}

/// The flush tick, `astrolab:flush`.
pub(crate) async fn flush_tracked(astrolab: Inject<Astrolab>) {
    astrolab.flush().await;
}

#[derive(Default)]
struct Pending {
    events: Vec<IncomingEvent>,
    overflow: u64,
    unencodable: u64,
}

/// The bounded buffer of one [`Astrolab`].
#[derive(Default)]
pub(crate) struct Buffer(Mutex<Pending>);

impl Buffer {
    pub(crate) fn push(&self, name: &str, props: Props, clock: &dyn Clock) {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if props.unencodable {
            pending.unencodable += 1;
        } else if pending.events.len() >= MAX_BUFFERED_EVENTS {
            pending.overflow += 1;
        } else {
            pending.events.push(event(name, props.values, clock));
        }
    }

    /// Empties the buffer; `None` when there is nothing to write or report.
    pub(crate) fn take(&self) -> Option<Batch> {
        let pending = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        (!pending.events.is_empty() || pending.overflow + pending.unencodable > 0)
            .then_some(Batch(pending))
    }
}

fn event(name: &str, values: Map<String, Value>, clock: &dyn Clock) -> IncomingEvent {
    let mut event = IncomingEvent {
        event: name.to_owned(),
        ..IncomingEvent::default()
    };
    for (key, value) in values {
        let column = match key.as_str() {
            "user_id" => &mut event.user_id,
            "session_id" => &mut event.session_id,
            "anon_id" => &mut event.anon_id,
            "ts" => &mut event.ts,
            _ => {
                event.properties.insert(key, value);
                continue;
            }
        };
        match value {
            Value::Null => {}
            Value::String(text) => *column = Some(text),
            Value::Number(number) if key != "ts" && (number.is_i64() || number.is_u64()) => {
                *column = Some(number.to_string());
            }
            // Left as a property, the reserved name makes the core reject the event.
            other => {
                event.properties.insert(key, other);
            }
        }
    }
    // Stamped now: the flush may be later, and the core would otherwise use its own time.
    event.ts = event.ts.or_else(|| {
        Timestamp::from_micros(clock.now_micros())
            .ok()
            .map(|at| at.to_string())
    });
    event
}

/// Events taken from the buffer, ready to be written.
pub(crate) struct Batch(Pending);

impl Batch {
    /// How many events the batch stands for.
    pub(crate) fn len(&self) -> u64 {
        self.0.events.len() as u64 + self.0.overflow + self.0.unencodable
    }

    /// Writes through the core's ingest and returns what was dropped, by code. Blocking. The
    /// caller logs it, on its own thread and so under its own subscriber.
    pub(crate) fn write(self, config: &Config, clock: &dyn Clock) -> Dropped {
        let Pending {
            events,
            overflow,
            unencodable,
        } = self.0;
        let mut dropped = BTreeMap::new();
        add(&mut dropped, "buffer_full", overflow);
        add(&mut dropped, "unencodable", unencodable);
        let count = events.len() as u64;
        if count > 0 {
            match ingest(config, events, clock) {
                Ok(report) => {
                    for rejection in &report.rejected {
                        add(&mut dropped, rejection.error.code(), 1);
                    }
                    add(&mut dropped, "money_skipped", report.money_skipped);
                }
                Err(error) => add(&mut dropped, error.code(), count),
            }
        }
        dropped
    }
}

/// Events dropped, by code.
pub(crate) type Dropped = BTreeMap<&'static str, u64>;

fn ingest(
    config: &Config,
    events: Vec<IncomingEvent>,
    clock: &dyn Clock,
) -> Result<astrolab::ingest::IngestReport, astrolab::Error> {
    let mut redactor = Redactor::from_config(config, SOURCE)?;
    for (event, properties) in &config.ingest.allowlist {
        redactor = redactor.with_property_allowlist(event.clone(), properties);
    }
    let writer = WriterId::new(&config.ingest.writer_id)?;
    Ingestor::open(config, SOURCE, writer, redactor)?.ingest(events, clock)
}

fn add(counts: &mut Dropped, code: &'static str, events: u64) {
    if events > 0 {
        *counts.entry(code).or_default() += events;
    }
}

/// Counts and codes only: names and values can be private.
pub(crate) fn warn_dropped(dropped: &BTreeMap<&'static str, u64>) {
    if dropped.is_empty() {
        return;
    }
    let events: u64 = dropped.values().sum();
    let codes: Vec<String> = dropped
        .iter()
        .map(|(code, n)| format!("{code}={n}"))
        .collect();
    tracing::warn!(
        target: "astrolab",
        "astrolab dropped tracked events: events={events} codes: {}",
        codes.join(" ")
    );
}
