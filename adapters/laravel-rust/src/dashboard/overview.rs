//! The first page: how much happened, what, when, and the newest of it.
use astrolab::{result::Value, timestamp::Timestamp};
use laravel::{
    container::Inject,
    http::{Request, Response, StatusCode},
};

use super::{
    ask::{ask, present},
    format,
    html::Html,
    layout::{self, NOTHING, Page},
    panel::Panel,
    presenter::{self, Bar, Data},
    range::Range,
    respond,
    site::{self, Site},
};
use crate::{Astrolab, Error, Query, Row};

const NEWEST: usize = 10;

pub(crate) struct Newest {
    event: String,
    count: i64,
    ago: String,
    at: String,
}

pub(crate) struct Overview {
    /// Events and users.
    totals: Panel<(String, String)>,
    activity: Panel<Data>,
    common: Panel<Vec<Bar>>,
    newest: Panel<Vec<Newest>>,
}

/// The names `track()` accepts. Anything else cannot be an event.
fn is_event(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
}

pub(crate) async fn show(
    astrolab: Inject<Astrolab>,
    request: Request,
) -> laravel::Result<Response> {
    let asked = super::pairs(request.uri().query());
    let event = super::last(&asked, "event");
    let listed = asked.iter().any(|(name, _)| name.starts_with("event["));
    if listed || event.is_some_and(|name| !is_event(name)) {
        laravel::abort!(404);
    }
    let range = Range::from(super::last(&asked, "range"));
    let site = Site::current();
    let overview = build(&astrolab, &site, range, event).await;
    Ok(respond(
        StatusCode::OK,
        render(&site, range, event, &overview),
    ))
}

fn value<'a>(row: &'a Row, name: &str) -> &'a Value {
    row.iter()
        .find(|(column, _)| column.as_str() == name)
        .map_or(&Value::Null, |(_, value)| value)
}

fn whole(row: &Row, name: &str) -> i64 {
    match value(row, name) {
        Value::I64(v) => *v,
        _ => 0,
    }
}

fn name_of(row: &Row) -> String {
    match value(row, "event") {
        Value::Str(name) => name.clone(),
        _ => String::new(),
    }
}

fn instant(row: &Row, name: &str) -> Option<Timestamp> {
    match value(row, name) {
        Value::Timestamp(at) => Some(*at),
        Value::Str(text) => Timestamp::parse(text).ok(),
        _ => None,
    }
}

struct Asking<'a> {
    astrolab: &'a Astrolab,
    site: &'a Site,
    range: Range,
    event: Option<&'a str>,
}

impl Asking<'_> {
    fn events(&self) -> Query {
        let query = Query::new().timezone(&self.site.timezone);
        match self.event {
            Some(name) => query.events(name),
            None => query,
        }
    }

    async fn totals(&self) -> Result<Option<(String, String)>, Error> {
        let query = self
            .events()
            .count_as("events")
            .count_distinct_as("user_id", "users");
        let (_, result) = ask(self.astrolab, self.range.apply(query)).await?;
        Ok(result
            .rows
            .first()
            .filter(|row| whole(row, "events") > 0)
            .map(|row| {
                (
                    format::integer(whole(row, "events")),
                    format::integer(whole(row, "users")),
                )
            }))
    }

    async fn activity(&self) -> Result<Option<Data>, Error> {
        let query = self.range.bucket(self.events().count_as("events"));
        present(self.astrolab, self.range.apply(query), &[]).await
    }

    async fn common(&self) -> Result<Option<Vec<Bar>>, Error> {
        let query = self
            .events()
            .count_as("events")
            .max_as("ts", "last")
            .group_by("event")
            .order_by_desc("events")
            .order_by("event")
            .limit(10);
        let (_, result) = ask(self.astrolab, self.range.apply(query)).await?;
        let now = self.now();
        let mut bars: Vec<Bar> = result
            .rows
            .iter()
            .map(|row| {
                let count = whole(row, "events");
                Bar {
                    name: name_of(row),
                    #[allow(clippy::cast_precision_loss)]
                    value: count as f64,
                    text: format::integer(count),
                    width: 0.0,
                    last: instant(row, "last").map(|at| format::ago(at, now)),
                }
            })
            .collect();
        presenter::widths(&mut bars);
        Ok((!bars.is_empty()).then_some(bars))
    }

    fn now(&self) -> i64 {
        self.astrolab.shared_clock().now_micros()
    }

    /// A `last` window ends at the last whole minute; this one ends now, so an event shows at
    /// once. The shortest window that fills the list is used: a long one over a busy store is
    /// slow.
    async fn newest(&self) -> Result<Option<Vec<Newest>>, Error> {
        const SECOND: i64 = 1_000_000;
        let now = self.now();
        let written = |micros: i64| {
            Timestamp::from_micros(micros)
                .map(|at| at.to_string())
                .map_err(Error::from)
        };
        let mut rows: Vec<Row> = Vec::new();
        for seconds in [600, 86_400, i64::from(self.range.hours()) * 3_600] {
            let query = self
                .events()
                .count_as("n")
                .group_by("ts")
                .group_by("event")
                .order_by_desc("ts")
                .order_by("event")
                .limit(NEWEST as u64)
                .between(written(now - seconds * SECOND)?, written(now + SECOND)?);
            match ask(self.astrolab, query).await {
                Ok((_, result)) => rows = result.rows,
                // Too many events in the longer window: the shorter one's answer is the newest
                // anyway.
                Err(Error::LimitExceeded { .. } | Error::Timeout) if !rows.is_empty() => break,
                Err(error) => return Err(error),
            }
            if rows.iter().map(|row| whole(row, "n")).sum::<i64>() >= NEWEST as i64 {
                break;
            }
        }
        let events: Vec<Newest> = rows
            .iter()
            .filter_map(|row| {
                let at = instant(row, "ts")?;
                Some(Newest {
                    event: name_of(row),
                    count: whole(row, "n"),
                    ago: format::ago(at, now),
                    at: format::time(at, self.site.zone, "%-d %b %Y, %H:%M:%S"),
                })
            })
            .collect();
        Ok((!events.is_empty()).then_some(events))
    }
}

async fn build(astrolab: &Astrolab, site: &Site, range: Range, event: Option<&str>) -> Overview {
    let asking = Asking {
        astrolab,
        site,
        range,
        event,
    };
    Overview {
        totals: Panel::of(asking.totals().await, site.debug),
        activity: Panel::of(asking.activity().await, site.debug),
        common: Panel::of(asking.common().await, site.debug),
        newest: Panel::of(asking.newest().await, site.debug),
    }
}

fn render(site: &Site, range: Range, event: Option<&str>, overview: &Overview) -> String {
    let keep: Vec<(String, String)> = event
        .map(|event| ("event".to_owned(), event.to_owned()))
        .into_iter()
        .collect();
    layout::page(site, Page::Overview, "Overview", true, |h| {
        layout::head(h, "Overview", Some(range), &keep, |h| {
            if let Some(event) = event {
                let href = format!("?{}", site::query([("range", range.key)]));
                h.el("a", &[("class", "chip"), ("href", &href)], |h| {
                    h.text(event);
                    h.leaf("span", &[("aria-hidden", "true")], "×");
                    h.leaf("span", &[("class", "hidden")], "Show every event");
                });
            }
            h.leaf(
                "button",
                &[
                    ("type", "button"),
                    ("class", "live"),
                    ("data-live-toggle", ""),
                    ("hidden", ""),
                ],
                "Pause updates",
            );
        });
        let nothing = matches!(overview.totals, Panel::Empty)
            && matches!(overview.newest, Panel::Empty)
            && event.is_none();
        match nothing {
            true => start(h, range),
            false => h.el("div", &[("data-live-part", "")], |h| {
                parts(h, site, range, overview);
            }),
        }
    })
}

fn start(h: &mut Html, range: Range) {
    h.el("section", &[("class", "panel start")], |h| {
        let title = format!("No events in the {}", range.label.to_lowercase());
        h.leaf("h2", &[], &title);
        h.leaf(
            "p",
            &[],
            "Record one where something happens in your application, such as a finished payment:",
        );
        h.leaf(
            "pre",
            &[],
            "use astrolab_laravel::{Astrolab, props};\n\nAstrolab::track(\"order_paid\", props! { amount: 45_075, user_id: user.id }).await;",
        );
        h.leaf(
            "p",
            &[],
            "It appears here within seconds. Money is in the smallest unit: 45075 is 450.75.",
        );
    });
}

fn parts(h: &mut Html, site: &Site, range: Range, overview: &Overview) {
    let (events, users) = overview
        .totals
        .data()
        .map_or(("", ""), |(events, users)| (events, users));
    let totals = |h: &mut Html| layout::figures(h, &[("Events", events), ("Users", users)]);
    layout::panel(h, &overview.totals, "panel bare", None, NOTHING, |h, _| {
        totals(h);
    });
    let title = match range.hourly() {
        true => "Events per hour",
        false => "Events per day",
    };
    layout::panel(
        h,
        &overview.activity,
        "panel",
        Some(title),
        NOTHING,
        |h, data| layout::result(h, data, false),
    );
    h.el("div", &[("class", "two")], |h| {
        let link =
            |event: &str| format!("?{}", site::query([("range", range.key), ("event", event)]));
        layout::panel(
            h,
            &overview.common,
            "panel",
            Some("Most common events"),
            NOTHING,
            |h, bars| layout::bars(h, bars, Some(&link)),
        );
        layout::panel(
            h,
            &overview.newest,
            "panel",
            Some("Newest events"),
            NOTHING,
            |h, newest| {
                h.el("ul", &[("class", "newest")], |h| {
                    for row in newest {
                        h.el("li", &[], |h| {
                            h.el("span", &[], |h| {
                                h.text(&row.event);
                                if row.count > 1 {
                                    h.raw(" ");
                                    h.leaf("small", &[], &format!("{} times", row.count));
                                }
                            });
                            h.leaf("time", &[("title", &row.at)], &row.ago);
                        });
                    }
                });
            },
        );
    });
    h.leaf(
        "p",
        &[("class", "note")],
        &format!("Times are in {}.", site.timezone),
    );
}
