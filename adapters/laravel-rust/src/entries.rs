//! Single entries of a log source: [`Astrolab::entries`]. The core reads, filters, masks and
//! pages; what is asked and answered is in the repository's `docs/log-entries.md`.
use serde_json::{Map, Value, json};

use crate::{Astrolab, Error};

/// The answer to an [`EntryQuery`]: entries or groups, and how to go on.
pub use astrolab::entries::Answer as Entries;

/// A question about the entries of one log source, newest first. Nothing is read until
/// [`get`](Self::get), [`groups`](Self::groups) or [`find`](Self::find). The core refuses a
/// filter that the source's parser has no field for.
#[derive(Debug, Clone)]
#[must_use]
pub struct EntryQuery(Map<String, Value>);

impl EntryQuery {
    pub(crate) fn new(source: &str) -> Self {
        Self(Map::from_iter([("source".to_owned(), json!(source))]))
    }

    fn with(mut self, member: &str, value: Value) -> Self {
        self.0.insert(member.to_owned(), value);
        self
    }

    /// Entries from this RFC 3339 instant on.
    pub fn since(self, from: impl ToString) -> Self {
        self.with("from", json!(from.to_string()))
    }

    /// Entries before this RFC 3339 instant.
    pub fn until(self, to: impl ToString) -> Self {
        self.with("to", json!(to.to_string()))
    }

    /// Any of these levels, whatever their case. Not for an access log.
    pub fn levels<'a>(self, levels: impl IntoIterator<Item = &'a str>) -> Self {
        let levels: Vec<_> = levels.into_iter().collect();
        self.with("levels", json!(levels))
    }

    /// An access log: statuses from `min` to `max`, both included.
    pub fn status(self, min: u16, max: u16) -> Self {
        self.with("status_min", json!(min))
            .with("status_max", json!(max))
    }

    /// An access log: paths that contain `part`.
    pub fn path(self, part: &str) -> Self {
        self.with("path", json!(part))
    }

    /// An access log: requests that took at least this many seconds.
    pub fn slower_than(self, seconds: f64) -> Self {
        self.with("min_seconds", json!(seconds))
    }

    /// Entries that show this text, ASCII letters in either case.
    pub fn search(self, text: &str) -> Self {
        self.with("search", json!(text))
    }

    /// At most this many entries or groups: 1 to 200, by default 50.
    pub fn limit(self, entries: u64) -> Self {
        self.with("limit", json!(entries))
    }

    /// Older entries: the `next` of an earlier answer to the same question.
    pub fn after(self, cursor: &str) -> Self {
        self.with("cursor", json!(cursor))
    }

    async fn ask(self) -> Result<Entries, Error> {
        let astrolab = laravel::resolve::<Astrolab>()
            .await
            .map_err(|_| Error::NotRegistered)?;
        astrolab.read_entries(Value::Object(self.0)).await
    }

    /// The entries.
    ///
    /// # Panics
    ///
    /// Panics outside an application context, as `laravel::resolve` does.
    pub async fn get(self) -> Result<Entries, Error> {
        self.ask().await
    }

    /// What repeats: alike entries counted, the most recent first.
    ///
    /// # Panics
    ///
    /// Panics outside an application context, as `laravel::resolve` does.
    pub async fn groups(self) -> Result<Entries, Error> {
        self.with("mode", json!("groups")).ask().await
    }

    /// One entry in full, by the `id` it was listed with; `None` when it is no longer in the
    /// log. Only the source is asked about: other filters are refused.
    ///
    /// # Panics
    ///
    /// Panics outside an application context, as `laravel::resolve` does.
    pub async fn find(self, id: &str) -> Result<Option<Value>, Error> {
        let asked = self.with("mode", json!("entry")).with("id", json!(id));
        Ok(asked.ask().await?.entries.into_iter().next())
    }
}
