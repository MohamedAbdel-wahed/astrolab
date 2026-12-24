//! What the pages share: the frame, the heading, a panel, bars and the drawing of a result.
use super::{
    html::Html,
    panel::Panel,
    presenter::{Bar, Body, Chart, Data},
    range::{OPTIONS, Range},
    site::{self, CSS, JS, Site},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Overview,
    Reports,
    Logs,
    Health,
}

/// The whole document. `live`: the page asks for itself again every ten seconds.
pub(crate) fn page(
    site: &Site,
    current: Page,
    title: &str,
    live: bool,
    main: impl FnOnce(&mut Html),
) -> String {
    let mut h = Html::default();
    h.raw("<!DOCTYPE html>");
    h.el("html", &[("lang", "en")], |h| {
        h.el("head", &[], |h| {
            h.void("meta", &[("charset", "utf-8")]);
            for (name, content) in [
                ("viewport", "width=device-width, initial-scale=1"),
                ("robots", "noindex, nofollow"),
                ("color-scheme", "light dark"),
            ] {
                h.void("meta", &[("name", name), ("content", content)]);
            }
            h.leaf("title", &[], &format!("{title} - Astrolab"));
            let css = site.asset("astrolab.css", CSS);
            h.void("link", &[("rel", "stylesheet"), ("href", &css)]);
            let js = site.asset("astrolab.js", JS);
            h.el("script", &[("src", &js), ("defer", "")], |_| {});
        });
        h.el("body", &[], |h| {
            h.leaf(
                "a",
                &[("class", "skip"), ("href", "#main")],
                "Skip to content",
            );
            h.el("header", &[("class", "top")], |h| top(h, site, current));
            let mut attributes = vec![("id", "main"), ("class", "wrap")];
            if live {
                attributes.push(("data-live", "10"));
            }
            h.el("main", &attributes, main);
        });
    });
    h.finish()
}

fn top(h: &mut Html, site: &Site, current: Page) {
    h.el("div", &[("class", "wrap")], |h| {
        h.el("a", &[("class", "brand"), ("href", &site.home())], |h| {
            h.raw(concat!(
                r#"<svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">"#,
                r#"<circle cx="12" cy="12" r="9.5"/><circle cx="12" cy="12" r="3.5"/>"#,
                r#"<path d="M12 2.5v6M12 15.5v6M5.3 5.3l4.2 4.2M14.5 14.5l4.2 4.2"/></svg>"#,
            ));
            h.raw("Astrolab");
        });
        h.el("nav", &[("aria-label", "Astrolab")], |h| {
            let links = [
                (Page::Overview, "Overview", site.home()),
                (Page::Reports, "Reports", site.to("reports")),
                (Page::Logs, "Logs", site.to("logs")),
                (Page::Health, "Health", site.to("health")),
            ];
            for (page, label, href) in links {
                if page == Page::Logs && !site.logs {
                    continue;
                }
                let mut attributes = vec![("href", href.as_str())];
                if page == current {
                    attributes.push(("aria-current", "page"));
                }
                h.leaf("a", &attributes, label);
            }
        });
        h.leaf("span", &[("class", "app")], &site.name);
    });
}

/// The title, anything beside it, and the ranges; `keep` is what a change of range keeps.
pub(crate) fn head(
    h: &mut Html,
    title: &str,
    range: Option<Range>,
    keep: &[(String, String)],
    extra: impl FnOnce(&mut Html),
) {
    h.el("div", &[("class", "head")], |h| {
        h.leaf("h1", &[], title);
        extra(h);
        let Some(range) = range else {
            return;
        };
        h.el(
            "nav",
            &[("class", "ranges"), ("aria-label", "Time range")],
            |h| {
                for (key, label) in OPTIONS {
                    let pairs = std::iter::once(("range", key))
                        .chain(keep.iter().map(|(k, v)| (k.as_str(), v.as_str())));
                    let href = format!("?{}", site::query(pairs));
                    let mut attributes = vec![("href", href.as_str())];
                    if key == range.key {
                        attributes.push(("aria-current", "true"));
                    }
                    h.el("a", &attributes, |h| {
                        h.leaf("span", &[("class", "long")], label);
                        h.leaf("span", &[("class", "short"), ("aria-hidden", "true")], key);
                    });
                }
            },
        );
    });
}

pub(crate) const NOTHING: &str = "Nothing in this time range.";

pub(crate) fn panel<T>(
    h: &mut Html,
    panel: &Panel<T>,
    class: &str,
    title: Option<&str>,
    empty: &str,
    ok: impl FnOnce(&mut Html, &T),
) {
    h.el("section", &[("class", class)], |h| {
        if let Some(title) = title {
            h.leaf("h2", &[], title);
        }
        match panel {
            Panel::Ok(data) => ok(h, data),
            Panel::Empty => h.leaf("p", &[("class", "empty")], empty),
            Panel::Problem(problem) => {
                h.el("div", &[("class", "problem"), ("role", "alert")], |h| {
                    h.leaf("strong", &[], problem.title);
                    h.leaf("p", &[], problem.hint);
                    h.leaf("code", &[], problem.code);
                    if let Some(detail) = &problem.detail {
                        h.leaf("pre", &[], detail);
                    }
                });
            }
        }
    });
}

pub(crate) fn bar(h: &mut Html, width: f64, rx: &str) {
    h.el("svg", &[("class", "bar"), ("aria-hidden", "true")], |h| {
        let width = format!("{width}%");
        h.el(
            "rect",
            &[("width", &width), ("height", "100%"), ("rx", rx)],
            |_| {},
        );
    });
}

pub(crate) fn bars(h: &mut Html, bars: &[Bar], link: Option<&dyn Fn(&str) -> String>) {
    h.el("ul", &[("class", "bars")], |h| {
        for one in bars {
            h.el("li", &[], |h| {
                h.el(
                    "span",
                    &[("class", "name"), ("title", &one.name)],
                    |h| match link {
                        Some(link) => h.leaf("a", &[("href", &link(&one.name))], &one.name),
                        None => h.text(&one.name),
                    },
                );
                h.leaf("span", &[("class", "value")], &one.text);
                bar(h, one.width, "3");
                if let Some(last) = &one.last {
                    h.leaf("span", &[("class", "aside")], &format!("last one {last}"));
                }
            });
        }
    });
}

pub(crate) fn figures(h: &mut Html, figures: &[(&str, &str)]) {
    h.el("dl", &[("class", "figures")], |h| {
        for (label, value) in figures {
            h.el("div", &[], |h| {
                h.leaf("dt", &[], label);
                h.leaf("dd", &[], value);
            });
        }
    });
}

/// Charts for the shape of the query, then every number.
pub(crate) fn result(h: &mut Html, data: &Data, open: bool) {
    if !data.figures.is_empty() {
        let pairs: Vec<_> = data
            .figures
            .iter()
            .map(|(label, value)| (label.as_str(), value.as_str()))
            .collect();
        figures(h, &pairs);
    }
    for one in &data.charts {
        chart(h, one, data.charts.len() > 1);
    }
    for (name, steps) in &data.funnels {
        h.el("figure", &[], |h| {
            if !name.is_empty() {
                h.leaf("figcaption", &[], name);
            }
            h.el("ol", &[("class", "funnel")], |h| {
                for (i, step) in steps.iter().enumerate() {
                    h.el("li", &[], |h| {
                        h.leaf("span", &[("class", "name")], &step.name);
                        h.leaf("span", &[("class", "value")], &step.text);
                        bar(h, step.width, "4");
                        let aside = match i {
                            0 => "started here".to_owned(),
                            _ => format!(
                                "{} of the step before, {} of the start",
                                step.from_previous, step.from_start
                            ),
                        };
                        h.leaf("span", &[("class", "aside")], &aside);
                    });
                }
            });
        });
    }
    cohorts(h, data);
    for note in &data.notes {
        h.leaf("p", &[("class", "note")], note);
    }
    table(h, data, open);
}

fn chart(h: &mut Html, chart: &Chart, captioned: bool) {
    h.el("figure", &[], |h| {
        let cut = chart.shown < chart.total;
        if captioned || cut {
            h.el("figcaption", &[], |h| {
                h.text(&chart.title);
                if cut {
                    let note = format!(
                        "largest {} of {}, all are in the table",
                        chart.shown, chart.total
                    );
                    h.raw(" ");
                    h.leaf("small", &[], &note);
                }
            });
        }
        match &chart.body {
            Body::Bars(all) => bars(h, all, None),
            Body::Time { data, .. } => {
                // Only strings and finite numbers: it cannot fail.
                let json = serde_json::to_string(data).unwrap_or_default();
                let label = format!("{} over time. The table has every number.", chart.title);
                h.el(
                    "div",
                    &[
                        ("class", "chart"),
                        ("data-chart", &json),
                        ("role", "img"),
                        ("tabindex", "0"),
                        ("aria-label", &label),
                    ],
                    |_| {},
                );
            }
        }
    });
}

fn cohorts(h: &mut Html, data: &Data) {
    let Some(cohorts) = &data.cohorts else {
        return;
    };
    let column = |h: &mut Html, class: &str, label: &str| {
        let mut attributes = vec![("scope", "col")];
        if !class.is_empty() {
            attributes.push(("class", class));
        }
        h.leaf("th", &attributes, label);
    };
    h.el("div", &[("class", "scroll")], |h| {
        h.el("table", &[("class", "cohorts")], |h| {
            h.el("thead", &[], |h| {
                h.el("tr", &[], |h| {
                    column(h, "", "Started");
                    column(h, "number", "People");
                    for offset in &cohorts.offsets {
                        column(h, "cell", &format!("Day {offset}"));
                    }
                });
            });
            h.el("tbody", &[], |h| {
                for cohort in &cohorts.rows {
                    h.el("tr", &[], |h| {
                        h.leaf("th", &[("scope", "row")], &cohort.name);
                        h.leaf("td", &[("class", "number")], &cohort.size);
                        for offset in &cohorts.offsets {
                            let cell = cohort.cells.get(offset);
                            let class = format!("cell level-{}", cell.map_or(0, |cell| cell.level));
                            let title = cell.map_or("", |cell| cell.title.as_str());
                            h.el("td", &[("class", &class), ("title", title)], |h| {
                                let Some(cell) = cell else {
                                    return;
                                };
                                h.text(&cell.text);
                                if cell.open {
                                    h.leaf("span", &[("aria-label", "not complete yet")], "*");
                                }
                            });
                        }
                    });
                }
            });
        });
    });
    h.leaf(
        "p",
        &[("class", "note")],
        "* not everyone has reached this day yet.",
    );
}

fn table(h: &mut Html, data: &Data, open: bool) {
    let table = &data.table;
    let class = |number: bool| if number { "number" } else { "" };
    let mut attributes = vec![("class", "data")];
    if open {
        attributes.push(("open", ""));
    }
    h.el("details", &attributes, |h| {
        h.leaf("summary", &[], "Table");
        h.el("div", &[("class", "scroll"), ("tabindex", "0")], |h| {
            h.el("table", &[], |h| {
                h.el("thead", &[], |h| {
                    h.el("tr", &[], |h| {
                        for (label, number) in &table.columns {
                            h.leaf("th", &[("scope", "col"), ("class", class(*number))], label);
                        }
                    });
                });
                h.el("tbody", &[], |h| {
                    for (i, row) in table.rows.iter().enumerate() {
                        h.el("tr", &[], |h| {
                            for (j, (cell, (_, number))) in
                                row.iter().zip(&table.columns).enumerate()
                            {
                                let link = table.links.get(i).filter(|_| j == 0);
                                h.el("td", &[("class", class(*number))], |h| match link {
                                    Some(Some(href)) => h.leaf("a", &[("href", href)], cell),
                                    _ => h.text(cell),
                                });
                            }
                        });
                    }
                });
            });
        });
    });
}
