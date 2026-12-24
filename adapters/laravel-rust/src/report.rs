//! Named reports, listed on the service provider or, with `auto-discover`, found at link time.
use std::{collections::BTreeMap, sync::Arc};

use astrolab::error::SafeName;

use crate::{Error, Query};

/// What a report is called. `#[report("daily-revenue")]` implements it.
pub trait ReportName: Send + Sync + 'static {
    /// The kebab-case name `Astrolab::report` looks up.
    fn name(&self) -> &'static str;
}

/// A named, reusable query.
pub trait Report: ReportName {
    /// The query, built on an empty events query. The caller's chain is applied after it.
    fn query(&self, query: Query) -> Query;

    /// The Rust type name, used in boot errors.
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

/// Every `#[report]` type linked into the program.
#[cfg(feature = "auto-discover")]
#[doc(hidden)]
#[linkme::distributed_slice]
pub static __REPORTS: [fn() -> Arc<dyn Report>];

/// The discovered reports, in a stable order.
#[cfg(feature = "auto-discover")]
pub(crate) fn discovered() -> Vec<Arc<dyn Report>> {
    let mut reports: Vec<_> = __REPORTS.iter().map(|make| make()).collect();
    reports.sort_by_key(|report| report.type_name());
    reports
}

/// What `#[report]` expands to beyond the name: the registration, only with `auto-discover`.
#[cfg(feature = "auto-discover")]
#[doc(hidden)]
#[macro_export]
macro_rules! __discover_report {
    ($report:ident) => {
        const _: () = {
            #[$crate::__linkme::distributed_slice($crate::__REPORTS)]
            #[linkme(crate = $crate::__linkme)]
            static REPORT: fn() -> ::std::sync::Arc<dyn $crate::Report> =
                || ::std::sync::Arc::new($report);
        };
    };
}

/// Without `auto-discover` the provider's list is the only registry.
#[cfg(not(feature = "auto-discover"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __discover_report {
    ($report:ident) => {};
}

/// The registered reports, by name. Held by the container, apart from [`crate::Astrolab`], so
/// swapping in a fake keeps the application's reports.
pub struct Reports(BTreeMap<String, (&'static str, Arc<dyn Report>)>);

impl Reports {
    /// Indexes the reports. A name the core would not accept is an error, and so are two types
    /// with one name; one type listed twice is kept once.
    pub fn new(reports: impl IntoIterator<Item = Arc<dyn Report>>) -> Result<Self, Error> {
        let mut by_ident = BTreeMap::<String, (&'static str, Arc<dyn Report>)>::new();
        for report in reports {
            let name = report.name();
            let ident = Query::report_ident(name).map_err(|_| Error::InvalidReportName {
                name: SafeName::from_bytes(name.as_bytes()),
                report: report.type_name(),
            })?;
            let ident = ident.as_str().to_owned();
            if let Some((_, first)) = by_ident.get(&ident) {
                if first.type_name() == report.type_name() {
                    continue;
                }
                return Err(Error::DuplicateReport {
                    name: SafeName::from_bytes(name.as_bytes()),
                    first: first.type_name(),
                    second: report.type_name(),
                });
            }
            by_ident.insert(ident, (name, report));
        }
        Ok(Self(by_ident))
    }

    pub(crate) fn get(&self, name: &str) -> Result<&dyn Report, Error> {
        self.0
            .values()
            .find(|(registered, _)| *registered == name)
            .map(|(_, report)| report.as_ref())
            .ok_or_else(|| Error::UnknownReport {
                name: SafeName::from_bytes(name.as_bytes()),
            })
    }

    /// Each name with its report's type, sorted by name.
    pub(crate) fn listed(&self) -> Vec<(&'static str, &'static str)> {
        let mut listed: Vec<_> = self
            .0
            .values()
            .map(|(name, report)| (*name, report.type_name()))
            .collect();
        listed.sort_unstable();
        listed
    }

    /// The registered names, sorted.
    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.0.values().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names
    }
}
