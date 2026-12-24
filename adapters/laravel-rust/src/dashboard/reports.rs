//! The named reports: the list, and one drawn by the kind of its query.
use laravel::{
    container::Inject,
    http::{Request, Response, StatusCode},
    routing::Params,
};

use super::{
    ask::present,
    format,
    layout::{self, Page},
    panel::Panel,
    presenter::Data,
    range::Range,
    respond,
    site::{self, Site},
};
use crate::{Astrolab, Query, Reports};

pub(crate) async fn index(reports: Inject<Reports>) -> Response {
    let site = Site::current();
    respond(StatusCode::OK, list(&site, &reports.listed()))
}

fn list(site: &Site, reports: &[(&str, &str)]) -> String {
    layout::page(site, Page::Reports, "Reports", false, |h| {
        layout::head(h, "Reports", None, &[], |_| {});
        if reports.is_empty() {
            h.el("section", &[("class", "panel start")], |h| {
                h.leaf("h2", &[], "No reports yet");
                h.leaf(
                    "p",
                    &[],
                    "A report is a question you want answered often, such as revenue per day. Create one:",
                );
                h.leaf("pre", &[], "laravel astrolab:make-report DailyRevenue");
                h.leaf(
                    "p",
                    &[],
                    "Then open the new file in src/reports, choose what it counts and list it on the service provider.",
                );
            });
            return;
        }
        h.el("section", &[("class", "panel")], |h| {
            h.el("ul", &[("class", "list")], |h| {
                for (name, class) in reports {
                    let href = site.to(&format!("reports/{}", site::segment(name)));
                    h.el("li", &[], |h| {
                        h.el("a", &[("href", &href)], |h| {
                            h.leaf("strong", &[], &format::label(name));
                            h.leaf("span", &[("title", class)], short(class));
                        });
                    });
                }
            });
        });
    })
}

/// A type's name without its path: `shop::reports::DailyRevenue` is `DailyRevenue`.
fn short(path: &str) -> &str {
    let name = path.split('<').next().unwrap_or(path);
    name.rsplit("::").next().unwrap_or(name)
}

pub(crate) async fn show(
    Params(name): Params<String>,
    astrolab: Inject<Astrolab>,
    reports: Inject<Reports>,
    request: Request,
) -> laravel::Result<Response> {
    let asked = super::pairs(request.uri().query());
    let range = Range::from(super::last(&asked, "range"));
    // Looked up first: an unknown name is no page at all.
    if reports.get(&name).is_err() {
        laravel::abort!(404);
    }
    let site = Site::current();
    // The range comes after the report's own steps, so it is the window that counts.
    let query = range.apply(Query::for_report(&name)).resolved(&reports);
    let built = match query {
        Ok(query) => present(&astrolab, query, &[]).await,
        Err(error) => Err(error),
    };
    let panel = Panel::of(built, site.debug);
    Ok(respond(StatusCode::OK, one(&site, &name, range, &panel)))
}

fn one(site: &Site, name: &str, range: Range, panel: &Panel<Data>) -> String {
    let title = format::label(name);
    layout::page(site, Page::Reports, &title, false, |h| {
        h.el("p", &[("class", "back")], |h| {
            h.leaf("a", &[("href", &site.to("reports"))], "All reports");
        });
        layout::head(h, &title, Some(range), &[], |_| {});
        layout::panel(
            h,
            panel,
            "panel",
            None,
            "This report found nothing in this time range. Check that the event names in it match the ones you track.",
            |h, data| layout::result(h, data, true),
        );
        if let Some(data) = panel.data() {
            h.leaf(
                "p",
                &[("class", "note")],
                &format!("Times are in {}.", data.timezone),
            );
        }
    })
}
