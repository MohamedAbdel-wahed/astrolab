//! The log pages: a chart of the whole range, the list or what repeats, and one entry.
use astrolab::config::{Config, LogParser, SourceConfig};
use chrono::{TimeDelta, Utc};
use laravel::{
    container::Inject,
    http::{Request, Response, StatusCode},
    routing::Params,
};
use serde_json::{Value, json};

use super::{
    ask::present,
    entries::{self, Failed},
    format,
    html::Html,
    layout::{self, NOTHING, Page},
    log_filter::{LEVELS, LogFilter, STATUSES},
    log_rows::{self, Body, Entry, Row},
    panel::Panel,
    presenter::{self, Data, Slots},
    respond,
    site::{self, Site},
    timeline,
};
use crate::{Astrolab, Error, Query};

const PAGE: u64 = 50;

/// The longest id worth asking the core about.
const MAX_ID: usize = 1024;

/// The colour of each level in the chart, the most severe first. Other spellings share one.
const LEVEL_SLOTS: Slots = &[
    ("emergency", "severe"),
    ("panic", "severe"),
    ("fatal", "severe"),
    ("alert", "severe"),
    ("critical", "severe"),
    ("error", "error"),
    ("err", "error"),
    ("warning", "warning"),
    ("warn", "warning"),
    ("notice", "notice"),
    ("info", "info"),
    ("debug", "debug"),
    ("trace", "debug"),
];

/// The lines of one page of the list.
struct List {
    rows: Vec<Row>,
    older: Option<String>,
    complete: bool,
    reached: String,
    unreadable: Option<String>,
}

/// One configured log source.
struct Source<'a> {
    name: &'a str,
    nginx: bool,
    /// Whether a question may name a time: a `queryable` list can leave the time out.
    timed: bool,
}

fn sources(config: &Config) -> Vec<Source<'_>> {
    config
        .sources
        .iter()
        .filter_map(|(name, source)| {
            let SourceConfig::Logs {
                parser, queryable, ..
            } = source
            else {
                return None;
            };
            let nginx = matches!(parser, LogParser::NginxCombinedRequestTime);
            let time = if nginx { "time_local" } else { "ts" };
            Some(Source {
                name: name.as_str(),
                nginx,
                timed: queryable.is_empty() || queryable.iter().any(|f| f.as_str() == time),
            })
        })
        .collect()
}

fn to_logs(site: &Site, source: &str, params: &[(&str, String)]) -> String {
    let query = site::query(params.iter().map(|(k, v)| (*k, v.as_str())));
    let path = site.to(&format!("logs/{}", site::segment(source)));
    match query.is_empty() {
        true => path,
        false => format!("{path}?{query}"),
    }
}

/// Makes each column of a chart over time, and each of its rows in the table, a way to that time.
fn linked(site: &Site, source: &str, filter: &LogFilter, data: &mut Data) {
    let hourly = filter.range.hourly();
    let url = |start: chrono::DateTime<Utc>| {
        let zoned = start.with_timezone(&site.zone);
        let end = if hourly {
            start + TimeDelta::hours(1)
        } else {
            // The next day in this time zone, which is not always 24 hours later.
            zoned
                .date_naive()
                .succ_opt()
                .and_then(|day| {
                    day.and_time(zoned.time())
                        .and_local_timezone(site.zone)
                        .earliest()
                })
                .map_or(start + TimeDelta::days(1), |end| end.with_timezone(&Utc))
        };
        let write = |at: chrono::DateTime<Utc>| timeline::utc(&at.with_timezone(&site.zone));
        let mut params = vec![("from", write(start)), ("to", write(end))];
        let kept = filter.params().into_iter();
        params.extend(kept.filter(|(name, _)| *name != "from" && *name != "to"));
        to_logs(site, source, &params)
    };
    for chart in &mut data.charts {
        // Bars are not columns of time.
        if let presenter::Body::Time { data, starts } = &mut chart.body {
            let links = starts.iter().map(|at| url(at.with_timezone(&Utc)));
            data.links = Some(links.collect());
            data.height = Some(160);
        }
    }
    let starts = data.table.starts.iter();
    data.table.links = starts
        .map(|start| start.map(|at| url(format::instant(at))))
        .collect();
}

struct Asking<'a> {
    astrolab: &'a Astrolab,
    site: &'a Site,
    source: &'a Source<'a>,
    filter: &'a LogFilter,
}

impl Asking<'_> {
    async fn drawn(&self, query: Query, slots: Slots) -> Result<Option<Data>, Error> {
        let query = self.filter.range.apply(query.timezone(&self.site.timezone));
        present(self.astrolab, query, slots).await
    }

    /// The chart over the whole range: of the filters only time applies, and a column sets it.
    async fn chart(&self) -> Result<Option<Data>, Error> {
        let logs = Astrolab::logs(self.source.name);
        let (query, slots): (Query, Slots) = match self.source.nginx {
            true => (logs.count_as("requests"), &[]),
            false => (logs.count_as("entries").group_by("level"), LEVEL_SLOTS),
        };
        let mut data = self.drawn(self.filter.range.bucket(query), slots).await?;
        if let Some(data) = &mut data {
            linked(self.site, self.source.name, self.filter, data);
        }
        Ok(data)
    }

    async fn slowest(&self) -> Result<Option<Data>, Error> {
        let query = Astrolab::logs(self.source.name).slowest_endpoints(10);
        self.drawn(query, &[]).await
    }

    async fn ask(&self, filter: &LogFilter) -> Result<Value, Failed> {
        let now = self.astrolab.shared_clock().now_micros();
        let mut request = filter.request(self.source.name, self.source.timed, now);
        request.insert("limit".to_owned(), json!(PAGE));
        if filter.grouped {
            request.insert("mode".to_owned(), json!("groups"));
        }
        entries::read(self.astrolab, Value::Object(request)).await
    }

    /// The list, or the groups of what repeats.
    async fn list(&self) -> Panel<List> {
        let mut filter = self.filter.clone();
        let mut answer = self.ask(&filter).await;
        // A cursor from an old or edited address: the newest page instead.
        let refused = matches!(&answer, Err(failed) if failed.code == "spec_invalid");
        if refused && filter.cursor.is_some() && !filter.grouped {
            filter = filter.without_cursor();
            answer = self.ask(&filter).await;
        }
        let answer = match answer {
            Ok(answer) => answer,
            Err(failed) => return problem(self.site, failed),
        };
        let member = if filter.grouped { "groups" } else { "entries" };
        let draw = if filter.grouped {
            log_rows::group
        } else {
            log_rows::row
        };
        let lines = answer[member].as_array().into_iter().flatten();
        let now = self.astrolab.shared_clock().now_micros();
        let older = answer["next"]
            .as_str()
            .filter(|_| !filter.grouped)
            .map(|next| to_logs(self.site, self.source.name, &filter.older(next, now)));
        Panel::Ok(List {
            rows: lines.map(|line| draw(line, self.site.zone)).collect(),
            older,
            complete: answer["complete"] != Value::Bool(false),
            reached: log_rows::time(&answer["reached"], self.site.zone, "%-d %b, %H:%M:%S"),
            unreadable: answer["unreadable_lines"]
                .as_i64()
                .filter(|lines| *lines > 0)
                .map(format::integer),
        })
    }
}

fn problem<T>(site: &Site, failed: Failed) -> Panel<T> {
    Panel::problem(failed.code, site.debug.then_some(failed.message))
}

pub(crate) async fn index(
    Params(asked_source): Params<Option<String>>,
    astrolab: Inject<Astrolab>,
    request: Request,
) -> laravel::Result<Response> {
    let config = astrolab.shared_config();
    let sources = sources(&config);
    let source = match &asked_source {
        Some(name) => match sources.iter().find(|source| source.name == name) {
            Some(source) => Some(source),
            None => laravel::abort!(404),
        },
        None => sources.first(),
    };
    let site = Site::current();
    let pairs = super::pairs(request.uri().query());
    let now = astrolab.shared_clock().now_micros();
    let nginx = source.is_some_and(|source| source.nginx);
    let filter = LogFilter::from(&pairs, nginx, now);
    let Some(source) = source else {
        return Ok(respond(StatusCode::OK, nothing(&site)));
    };
    let asking = Asking {
        astrolab: &astrolab,
        site: &site,
        source,
        filter: &filter,
    };
    let chart = Panel::of(asking.chart().await, site.debug);
    let list = asking.list().await;
    let slowest = match source.nginx {
        true => Some(Panel::of(asking.slowest().await, site.debug)),
        false => None,
    };
    let view = View {
        site: &site,
        names: sources.iter().map(|source| source.name).collect(),
        source,
        filter: &filter,
        now,
        chart,
        list,
        slowest,
    };
    Ok(respond(StatusCode::OK, view.render()))
}

fn nothing(site: &Site) -> String {
    layout::page(site, Page::Logs, "Logs", false, |h| {
        layout::head(h, "Logs", None, &[], |_| {});
        h.el("section", &[("class", "panel start")], |h| {
            h.leaf("h2", &[], "No log sources");
            h.leaf("p", &[], "Add one in with_config, in src/app.rs, then build the application again:");
            h.leaf(
                "pre",
                &[],
                "let name = Ident::new(\"app_log\")?;\nlet source = astrolab::config::Config::default().sources[&name].clone();\nconfig.section_mut::<AstrolabConfig>().core.sources.insert(name, source);",
            );
        });
    })
}

struct View<'a> {
    site: &'a Site,
    names: Vec<&'a str>,
    source: &'a Source<'a>,
    filter: &'a LogFilter,
    now: i64,
    chart: Panel<Data>,
    list: Panel<List>,
    slowest: Option<Panel<Data>>,
}

impl View<'_> {
    /// The range, and the view the list is in.
    fn start(&self) -> Vec<(&'static str, String)> {
        let params = self.filter.params().into_iter();
        params
            .filter(|(name, _)| *name == "range" || *name == "view")
            .collect()
    }

    fn render(&self) -> String {
        let filter = self.filter;
        // Only the newest page changes by itself.
        let live = filter.cursor.is_none() && !filter.grouped;
        let keep: Vec<(String, String)> = filter
            .params()
            .into_iter()
            .filter(|(name, _)| !["range", "from", "to"].contains(name))
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        layout::page(self.site, Page::Logs, "Logs", live, |h| {
            layout::head(h, "Logs", Some(filter.range), &keep, |h| {
                if live {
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
                }
            });
            self.sources(h);
            self.filters(h);
            self.chip(h);
            h.el("div", &[("data-live-part", "")], |h| self.parts(h));
            h.leaf("p", &[("class", "note")], &note(self.site));
        })
    }

    fn sources(&self, h: &mut Html) {
        if self.names.len() < 2 {
            return;
        }
        let params = self.start();
        h.el(
            "nav",
            &[("class", "tabs"), ("aria-label", "Log sources")],
            |h| {
                for name in &self.names {
                    let href = to_logs(self.site, name, &params);
                    let mut attributes = vec![("href", href.as_str())];
                    if *name == self.source.name {
                        attributes.push(("aria-current", "page"));
                    }
                    h.leaf("a", &attributes, &format::label(name));
                }
            },
        );
    }

    fn filters(&self, h: &mut Html) {
        let filter = self.filter;
        let action = to_logs(self.site, self.source.name, &[]);
        let attributes = [
            ("class", "filters"),
            ("method", "get"),
            ("action", action.as_str()),
            ("role", "search"),
            ("aria-label", "Filter entries"),
        ];
        h.el("form", &attributes, |h| {
            let hidden = filter.params().into_iter();
            for (name, value) in
                hidden.filter(|(name, _)| ["range", "from", "to", "view"].contains(name))
            {
                h.void(
                    "input",
                    &[("type", "hidden"), ("name", name), ("value", &value)],
                );
            }
            match self.source.nginx {
                true => request_filters(h, filter),
                false => level_filter(h, filter),
            }
            h.el("label", &[("class", "grow")], |h| {
                h.raw("Search ");
                h.void(
                    "input",
                    &[
                        ("type", "search"),
                        ("name", "q"),
                        ("value", filter.search.as_deref().unwrap_or_default()),
                        ("maxlength", "200"),
                    ],
                );
            });
            h.leaf("button", &[("type", "submit")], "Show entries");
            if filter.narrows() {
                let href = to_logs(self.site, self.source.name, &self.start());
                h.leaf("a", &[("href", &href)], "Clear filters");
            }
        });
    }

    fn chip(&self, h: &mut Html) {
        let Some((from, to)) = &self.filter.window else {
            return;
        };
        let params = self.filter.params().into_iter();
        let whole: Vec<_> = params
            .filter(|(name, _)| *name != "from" && *name != "to")
            .collect();
        let href = to_logs(self.site, self.source.name, &whole);
        let at = |text: &str| log_rows::time(&json!(text), self.site.zone, "%-d %b, %H:%M");
        h.el("p", &[], |h| {
            h.el("a", &[("class", "chip"), ("href", &href)], |h| {
                h.text(&format!("{} to {}", at(from), at(to)));
                h.leaf("span", &[("aria-hidden", "true")], "×");
                h.leaf("span", &[("class", "hidden")], "Show the whole range");
            });
        });
    }

    fn parts(&self, h: &mut Html) {
        let title = if self.source.nginx {
            "Requests"
        } else {
            "Entries by level"
        };
        layout::panel(h, &self.chart, "panel", Some(title), NOTHING, |h, data| {
            layout::result(h, data, false);
        });
        self.views(h);
        layout::panel(h, &self.list, "panel log", None, NOTHING, |h, list| {
            self.lines(h, list);
        });
        if let Some(slowest) = &self.slowest {
            layout::panel(
                h,
                slowest,
                "panel",
                Some("Slowest pages"),
                NOTHING,
                |h, data| layout::result(h, data, false),
            );
        }
    }

    /// Entries, or what repeats.
    fn views(&self, h: &mut Html) {
        let mut entries = self.filter.params();
        entries.retain(|(name, _)| *name != "view");
        let mut groups = entries.clone();
        groups.insert(0, ("view", "groups".to_owned()));
        let attributes = [("class", "tabs"), ("aria-label", "How to show the entries")];
        h.el("nav", &attributes, |h| {
            for (label, params, grouped) in
                [("Entries", &entries, false), ("Repeated", &groups, true)]
            {
                let href = to_logs(self.site, self.source.name, params);
                let mut attributes = vec![("href", href.as_str())];
                if grouped == self.filter.grouped {
                    attributes.push(("aria-current", "page"));
                }
                h.leaf("a", &attributes, label);
            }
        });
    }

    fn lines(&self, h: &mut Html, list: &List) {
        let filter = self.filter;
        if !list.rows.is_empty() {
            let here = site::query(filter.here(self.now).iter().map(|(k, v)| (*k, v.as_str())));
            h.el("ul", &[("class", "entries")], |h| {
                for row in &list.rows {
                    let href = (!row.id.is_empty()).then(|| {
                        let source = site::segment(self.source.name);
                        let path = format!("logs/{source}/{}", site::segment(&row.id));
                        format!("{}?{here}", self.site.to(&path))
                    });
                    h.el("li", &[], |h| line(h, row, href.as_deref()));
                }
            });
        }
        if !list.complete && list.rows.is_empty() {
            let reached = match list.reached.as_str() {
                "" => "here",
                reached => reached,
            };
            h.el("p", &[("class", "empty")], |h| {
                h.text(&format!("Nothing found back to {reached}."));
                if let Some(older) = &list.older {
                    h.raw(" ");
                    h.leaf("a", &[("href", older)], "Keep looking");
                }
            });
        } else if let Some(older) = &list.older {
            h.el("p", &[("class", "older")], |h| {
                h.leaf("a", &[("href", older)], "Older entries");
            });
        } else if list.rows.is_empty() {
            let why = if filter.narrows() {
                "match these filters"
            } else {
                "in this time range"
            };
            h.leaf("p", &[("class", "empty")], &format!("No entries {why}."));
        }
        if filter.grouped && !list.complete && !list.rows.is_empty() {
            let text = format!(
                "Counted back to {} only. Choose a shorter range to count all of it.",
                list.reached
            );
            h.leaf("p", &[("class", "note")], &text);
        }
        if let Some(lines) = &list.unreadable {
            let text = format!("{lines} lines belong to no entry and are not shown.");
            h.leaf("p", &[("class", "note")], &text);
        }
    }
}

fn note(site: &Site) -> String {
    format!(
        "Times are in {}. Secrets are hidden by pattern matching; some may remain.",
        site.timezone
    )
}

fn request_filters(h: &mut Html, filter: &LogFilter) {
    h.el("label", &[], |h| {
        h.raw("Status ");
        h.el("select", &[("name", "status")], |h| {
            h.leaf("option", &[("value", "")], "Any");
            for status in STATUSES {
                let mut attributes = Vec::new();
                if filter.status == Some(status) {
                    attributes.push(("selected", ""));
                }
                h.leaf("option", &attributes, status);
            }
        });
    });
    h.el("label", &[("class", "grow")], |h| {
        h.raw("Path contains ");
        h.void(
            "input",
            &[
                ("type", "text"),
                ("name", "path"),
                ("value", filter.path.as_deref().unwrap_or_default()),
                ("maxlength", "512"),
            ],
        );
    });
    h.el("label", &[], |h| {
        h.raw("Slower than, seconds ");
        h.void(
            "input",
            &[
                ("type", "number"),
                ("name", "slow"),
                ("value", filter.slow.as_deref().unwrap_or_default()),
                ("min", "0"),
                ("step", "0.001"),
            ],
        );
    });
}

fn level_filter(h: &mut Html, filter: &LogFilter) {
    h.el("fieldset", &[], |h| {
        h.leaf("legend", &[], "Level");
        let others = filter.levels.iter().map(String::as_str);
        let others = others.filter(|level| !LEVELS.contains(level));
        for level in LEVELS.into_iter().chain(others) {
            h.el("label", &[], |h| {
                let mut attributes = vec![("type", "checkbox"), ("name", "level[]")];
                attributes.push(("value", level));
                if filter.levels.iter().any(|chosen| chosen == level) {
                    attributes.push(("checked", ""));
                }
                h.void("input", &attributes);
                h.raw(" ");
                h.text(level);
            });
        }
    });
}

/// One line of the list: the whole line is the link.
fn line(h: &mut Html, row: &Row, href: Option<&str>) {
    let mut attributes = vec![("class", "entry")];
    let tag = match href {
        Some(href) => {
            attributes.push(("href", href));
            "a"
        }
        None => "div",
    };
    h.el(tag, &attributes, |h| {
        h.leaf("time", &[("title", &row.full)], &row.time);
        let level = format!("level {}", row.tone);
        h.leaf("span", &[("class", &level)], &row.level);
        h.el("span", &[("class", "text")], |h| {
            h.text(&row.text);
            if row.more {
                let attributes = [("class", "more"), ("title", "There is more in the entry")];
                h.leaf("span", &attributes, " …");
            }
        });
        match &row.repeated {
            Some((times, first)) => h.el("span", &[("class", "side")], |h| {
                h.text(times);
                h.leaf("span", &[("class", "since")], &format!(", first {first}"));
            }),
            None if !row.details.is_empty() => {
                h.leaf("span", &[("class", "side")], &row.details);
            }
            None => {}
        }
    });
}

pub(crate) async fn show(
    Params((name, id)): Params<(String, String)>,
    astrolab: Inject<Astrolab>,
    request: Request,
) -> laravel::Result<Response> {
    let config = astrolab.shared_config();
    let sources = sources(&config);
    let Some(source) = sources.iter().find(|source| source.name == name) else {
        laravel::abort!(404);
    };
    let site = Site::current();
    let panel = one(&astrolab, &site, source, &id).await;
    let status = match panel {
        Panel::Empty => StatusCode::NOT_FOUND,
        _ => StatusCode::OK,
    };
    let pairs = super::pairs(request.uri().query());
    let pairs: Vec<_> = pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let back = to_logs(&site, source.name, &pairs);
    Ok(respond(
        status,
        entry_page(&site, source.name, &back, &panel),
    ))
}

/// An empty panel: the entry is no longer in the log.
async fn one(astrolab: &Astrolab, site: &Site, source: &Source<'_>, id: &str) -> Panel<Entry> {
    if id.len() > MAX_ID {
        return Panel::Empty;
    }
    let request = json!({ "source": source.name, "mode": "entry", "id": id });
    match entries::read(astrolab, request).await {
        Ok(answer) => match answer["entries"].get(0) {
            Some(found) => Panel::Ok(log_rows::entry(found, source.nginx, site.zone)),
            None => Panel::Empty,
        },
        // The core never made this id.
        Err(failed) if failed.code == "spec_invalid" => Panel::Empty,
        Err(failed) => problem(site, failed),
    }
}

fn entry_page(site: &Site, source: &str, back: &str, panel: &Panel<Entry>) -> String {
    layout::page(site, Page::Logs, "Log entry", false, |h| {
        h.el("p", &[("class", "back")], |h| {
            h.leaf(
                "a",
                &[("href", back)],
                &format!("Back to {}", format::label(source)),
            );
        });
        layout::head(h, "Log entry", None, &[], |_| {});
        match panel {
            Panel::Empty => h.el("section", &[("class", "panel start")], |h| {
                h.leaf("h2", &[], "This entry is no longer in the log");
                h.leaf(
                    "p",
                    &[],
                    "The file may have been rotated, cleared or deleted since the list was made.",
                );
            }),
            _ => layout::panel(h, panel, "panel", None, NOTHING, full),
        }
        h.leaf("p", &[("class", "note")], &note(site));
    })
}

fn full(h: &mut Html, entry: &Entry) {
    h.el("p", &[("class", "meta")], |h| {
        let level = format!("level {}", entry.tone);
        h.leaf("span", &[("class", &level)], &entry.level);
        h.leaf("time", &[], &entry.time);
        if let Body::Record { channel, .. } = &entry.body
            && !channel.is_empty()
        {
            h.leaf("span", &[], &format!("channel {channel}"));
        }
    });
    h.leaf(
        "pre",
        &[("class", "message"), ("tabindex", "0")],
        &entry.message,
    );
    match &entry.body {
        Body::Request(fields) => h.el("dl", &[("class", "fields")], |h| {
            for (label, value) in fields {
                h.el("div", &[], |h| {
                    h.leaf("dt", &[], label);
                    h.leaf("dd", &[], value);
                });
            }
        }),
        Body::Record {
            exception,
            context,
            trace,
            ..
        } => {
            if let Some(exception) = exception {
                h.leaf("h2", &[], "Exception");
                h.el("p", &[("class", "exception")], |h| {
                    h.leaf("strong", &[], &exception.class);
                    h.raw(" ");
                    h.text(&exception.message);
                });
                if !exception.place.is_empty() {
                    h.el("p", &[("class", "exception")], |h| {
                        h.leaf("code", &[], &exception.place);
                    });
                }
            }
            if let Some(context) = context {
                h.leaf("h2", &[], "Details");
                h.leaf("pre", &[("class", "wrapped"), ("tabindex", "0")], context);
            }
            if !trace.is_empty() {
                h.leaf("h2", &[], "Stack trace");
                h.el("div", &[("class", "trace")], |h| runs(h, trace));
            }
        }
    }
}

fn runs(h: &mut Html, trace: &[(bool, Vec<String>)]) {
    for (vendor, lines) in trace {
        let attributes: &[(&'static str, &str)] = match vendor {
            true => &[("class", "vendor")],
            false => &[],
        };
        let all = |h: &mut Html| {
            for line in lines {
                h.leaf("div", attributes, line);
            }
        };
        if *vendor && lines.len() > 1 {
            h.el("details", &[], |h| {
                h.leaf("summary", &[], &format!("{} framework lines", lines.len()));
                all(h);
            });
        } else {
            all(h);
        }
    }
}
