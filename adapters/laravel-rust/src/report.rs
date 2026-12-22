//! Named reports, registered explicitly on the service provider.
use std::{collections::BTreeMap, sync::Arc};

use astrolab::error::SafeName;

use crate::{Error, Query};

/// A named, reusable query.
pub trait Report: Send + Sync + 'static {
    /// The kebab-case name `Astrolab::report` looks up.
    fn name(&self) -> &'static str;

    /// The query, built on an empty events query. The caller's chain is applied after it.
    fn query(&self, query: Query) -> Query;

    /// The Rust type name, used to name both sides of a collision.
    fn type_name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }
}

/// Builds the report list for [`crate::AstrolabServiceProvider::with_reports`].
#[macro_export]
macro_rules! reports {
    ($($report:expr),* $(,)?) => {
        ::std::vec![$(::std::sync::Arc::new($report) as ::std::sync::Arc<dyn $crate::Report>),*]
    };
}

/// The registered reports, by name. Held by the container, apart from [`crate::Astrolab`], so
/// swapping in a fake keeps the application's reports.
pub struct Reports(BTreeMap<&'static str, Arc<dyn Report>>);

impl Reports {
    /// Indexes the reports; two with one name are an error naming both types.
    pub fn new(reports: impl IntoIterator<Item = Arc<dyn Report>>) -> Result<Self, Error> {
        let mut by_name = BTreeMap::<&'static str, Arc<dyn Report>>::new();
        for report in reports {
            let name = report.name();
            if let Some(first) = by_name.get(name) {
                return Err(Error::DuplicateReport {
                    name: SafeName::from_bytes(name.as_bytes()),
                    first: first.type_name(),
                    second: report.type_name(),
                });
            }
            by_name.insert(name, report);
        }
        Ok(Self(by_name))
    }

    pub(crate) fn get(&self, name: &str) -> Result<&dyn Report, Error> {
        self.0
            .get(name)
            .map(AsRef::as_ref)
            .ok_or_else(|| Error::UnknownReport {
                name: SafeName::from_bytes(name.as_bytes()),
            })
    }
}
