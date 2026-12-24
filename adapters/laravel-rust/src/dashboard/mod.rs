//! The dashboard: the same pages as the PHP package's, asked of the core in this process.
mod access;
mod ask;
mod entries;
mod format;
mod health;
mod html;
mod layout;
mod log_filter;
mod log_rows;
mod logs;
mod overview;
mod panel;
mod presenter;
mod range;
mod reports;
mod site;
mod timeline;

pub(crate) use access::{Gate, gate};

use std::sync::Arc;

use laravel::{
    container::Registrar,
    http::{Response, StatusCode},
    routing::{Params, Router},
};

use crate::AstrolabSwitches;

/// Registers the routes, unless the dashboard is switched off.
pub(crate) fn routes(app: &mut Registrar, gate: Option<Arc<dyn Gate>>) {
    let switches = app.config().section::<AstrolabSwitches>();
    if !(switches.enabled && switches.dashboard) {
        return;
    }
    let site = site::Site::new(switches, "", false);
    let domain = switches.domain.clone().filter(|domain| !domain.is_empty());
    let home = site.home();
    let switches_logs = switches.logs;
    app.routing().web(move |route| {
        let mut group = route.prefix(&home).middleware(access::Access::new(gate));
        if let Some(domain) = &domain {
            group = group.domain(domain);
        }
        let logs = switches_logs;
        group.group(move |route| pages(route, logs));
    });
}

fn pages(route: &mut Router, logs: bool) {
    route.get("/", overview::show);
    route.get("/reports", reports::index);
    route.get("/reports/{report}", reports::show);
    if logs {
        route.get("/logs/{source?}", logs::index);
        route.get("/logs/{source}/{*id}", logs::show);
    }
    route.get("/health", health::show);
    route.get("/assets/{file}", asset);
}

/// A page of the dashboard. It holds the application's data, so no shared cache keeps it.
pub(crate) fn respond(status: StatusCode, body: String) -> Response {
    Response::new(laravel::view::Html::raw(body))
        .with_status(status)
        .with_header("cache-control", "no-cache, private")
}

/// The stylesheet and the script, held in the program: nothing to publish or build.
async fn asset(Params(file): Params<String>) -> laravel::Result<Response> {
    let (contents, kind) = match file.as_str() {
        "astrolab.css" => (site::CSS, "text/css; charset=utf-8"),
        "astrolab.js" => (site::JS, "text/javascript; charset=utf-8"),
        _ => laravel::abort!(404),
    };
    Ok(Response::new(contents)
        .with_header("content-type", kind)
        .with_header("cache-control", "private, max-age=31536000, immutable")
        .with_header("x-content-type-options", "nosniff"))
}

/// The pairs of a query string, in order.
pub(crate) fn pairs(query: Option<&str>) -> Vec<(String, String)> {
    form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

/// The last value of a name, as PHP reads a query string.
pub(crate) fn last<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

#[cfg(test)]
mod tests;
