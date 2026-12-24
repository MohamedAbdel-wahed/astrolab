//! What a funnel and a retention need of an event, without a record for each.
//!
//! Nearly all the time of these two went into copying the name, the identity and the writer of
//! every event into a [`Record`](super::Record). Where nothing else of the event is looked at, the
//! scan hands on this instead.
use super::Plan;
use crate::spec::{Ident, Query};

/// An event of a [`Steps`].
pub(crate) struct Step {
    pub timestamp: i64,
    pub ingest_seq: u64,
    /// Bit `j` is set if the event is the `j`th asked for.
    pub steps: u32,
    /// An index of [`Steps::writers`].
    pub writer: u32,
    /// Where its identity ends in the text; it starts where the one before ends.
    end: u32,
    /// It has no `ingest_seq`: that is its number in the chunk, from 1.
    unnumbered: bool,
}

/// Some events, in scan order.
#[derive(Default)]
pub(crate) struct Steps {
    rows: Vec<Step>,
    text: String,
    pub writers: Vec<String>,
    /// Events without an identity.
    pub skipped: u64,
}

impl Steps {
    pub fn push(
        &mut self,
        (timestamp, steps): (i64, u32),
        identity: &str,
        writer: &str,
        (ingest_seq, number): (Option<u64>, u64),
    ) {
        self.text.push_str(identity);
        // A part has one writer, so this looks at one name.
        let at = self.writers.iter().rposition(|w| w == writer);
        let writer = at.unwrap_or_else(|| {
            self.writers.push(writer.to_owned());
            self.writers.len() - 1
        });
        self.rows.push(Step {
            timestamp,
            ingest_seq: ingest_seq.unwrap_or(number),
            steps,
            // A chunk is far from four billion bytes long.
            writer: writer as u32,
            end: self.text.len() as u32,
            unnumbered: ingest_seq.is_none(),
        });
    }

    /// Gives the events without an `ingest_seq` their row number, after `before` rows.
    pub fn number(&mut self, before: u64) {
        for row in self.rows.iter_mut().filter(|r| r.unnumbered) {
            row.ingest_seq += before;
        }
    }

    /// Every event with its identity.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Step)> {
        let mut start = 0;
        self.rows.iter().map(move |row| {
            let end = row.end as usize;
            let identity = self.text.get(start..end).unwrap_or("");
            start = end;
            (identity, row)
        })
    }

    /// The bytes it holds.
    pub fn bytes(&self) -> u64 {
        let writers: usize = self.writers.iter().map(|w| w.capacity() + 24).sum();
        (self.rows.capacity() * size_of::<Step>() + self.text.capacity() + writers) as u64
    }
}

/// The columns that hold an identity.
#[derive(Clone, Copy)]
pub(super) enum Identity {
    User,
    Session,
    Anon,
}

/// Which events a query asks for, where it asks for nothing else of them.
pub(super) struct Asked<'a> {
    pub identity: Identity,
    /// The position of the identity, and of the event, among the plan's fields.
    pub at: (usize, usize),
    pub events: Vec<&'a str>,
    /// Whether an event that is none of these still counts, by its identity.
    pub others: bool,
}

impl<'a> Asked<'a> {
    /// `None` when a filter or a group needs the event itself.
    pub fn of(plan: &'a Plan) -> Option<Self> {
        let (identity, events, others): (&Ident, Vec<&str>, bool) = match &plan.spec.query {
            Query::Funnel(q)
                if q.filter.is_none()
                    && q.group_by.as_ref().is_none_or(Vec::is_empty)
                    && q.steps.iter().all(|s| s.filter.is_none()) =>
            {
                let events = q.steps.iter().map(|s| s.event.as_str()).collect();
                (&q.identity, events, true)
            }
            Query::Retention(q) if q.filter.is_none() => {
                let back = q.return_event.as_ref().unwrap_or(&q.cohort_event);
                (
                    &q.identity,
                    vec![q.cohort_event.as_str(), back.as_str()],
                    false,
                )
            }
            _ => return None,
        };
        let at = |name: &str| plan.fields.iter().position(|f| f.as_str() == name);
        let only = |f: &Ident| f == identity || matches!(f.as_str(), "ts" | "event");
        if plan.time_field.as_str() != "ts" || events.len() > 32 || !plan.fields.iter().all(only) {
            return None;
        }
        Some(Self {
            at: (at(identity.as_str())?, at("event")?),
            identity: match identity.as_str() {
                "user_id" => Identity::User,
                "session_id" => Identity::Session,
                "anon_id" => Identity::Anon,
                _ => return None,
            },
            events,
            others,
        })
    }
}
