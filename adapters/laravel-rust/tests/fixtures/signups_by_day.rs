//! The "signups-by-day" report.
use astrolab_laravel::{Query, Report, report};

/// The caller chooses the window: `Astrolab::report("signups-by-day").last_days(30)`.
#[report("signups-by-day")]
pub struct SignupsByDay;

impl Report for SignupsByDay {
    fn query(&self, q: Query) -> Query {
        q.events("your_event").count()
    }
}
