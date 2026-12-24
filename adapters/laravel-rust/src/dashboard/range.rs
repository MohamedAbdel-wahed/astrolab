//! The time ranges the dashboard offers.
use crate::Query;

pub(crate) const OPTIONS: [(&str, &str); 4] = [
    ("24h", "Last 24 hours"),
    ("7d", "Last 7 days"),
    ("30d", "Last 30 days"),
    ("90d", "Last 90 days"),
];

#[derive(Debug, Clone, Copy)]
pub(crate) struct Range {
    pub key: &'static str,
    pub label: &'static str,
}

impl Range {
    /// Anything that is not one of the options is the default: a range is not worth an error page.
    pub(crate) fn from(key: Option<&str>) -> Self {
        let (key, label) = *OPTIONS
            .iter()
            .find(|(option, _)| Some(*option) == key)
            .unwrap_or(&OPTIONS[1]);
        Self { key, label }
    }

    pub(crate) fn hours(self) -> u32 {
        match self.key {
            "24h" => 24,
            "7d" => 7 * 24,
            "30d" => 30 * 24,
            _ => 90 * 24,
        }
    }

    pub(crate) fn apply(self, query: Query) -> Query {
        match self.key {
            "24h" => query.last_hours(24),
            _ => query.last_days(self.hours() / 24),
        }
    }

    /// The step that gives a readable number of columns.
    pub(crate) fn hourly(self) -> bool {
        self.key == "24h"
    }

    pub(crate) fn bucket(self, query: Query) -> Query {
        match self.hourly() {
            true => query.hourly(),
            false => query.daily(),
        }
    }
}
