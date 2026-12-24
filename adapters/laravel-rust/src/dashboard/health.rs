//! The checks of `astrolab:doctor`, the ones that need attention first.
use std::path::PathBuf;

use laravel::{
    container::Inject,
    http::{Response, StatusCode},
};

use super::{
    format,
    layout::{self, Page},
    respond,
    site::Site,
};
use crate::{
    Astrolab, Reports,
    commands::{Check, checks},
};

pub(crate) async fn show(astrolab: Inject<Astrolab>, reports: Inject<Reports>) -> Response {
    let config = astrolab.shared_config();
    let public: PathBuf = laravel::config().app.public_path("");
    let names = reports.names();
    // The checks read the disk.
    let found = laravel::task::spawn_blocking(move || checks(&config, &public, &names))
        .await
        .unwrap_or_else(|_| vec![Check::Fail("checks: did not finish".to_owned())]);
    respond(StatusCode::OK, render(&Site::current(), &found))
}

/// `name: what was found`.
fn split(line: &str) -> (String, &str) {
    let (name, message) = line.split_once(": ").unwrap_or(("engine", line));
    let mut chars = name.chars();
    let name = chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    });
    (name, message)
}

fn render(site: &Site, found: &[Check]) -> String {
    let (mut failed, mut noted, mut passed) = (Vec::new(), Vec::new(), Vec::new());
    for check in found {
        match check {
            Check::Fail(line) => failed.push(line),
            // A check that was left out is good to know.
            Check::Warn(line) | Check::Skip(line) => noted.push(line),
            Check::Pass(line) => passed.push(line),
        }
    }
    layout::page(site, Page::Health, "Health", false, |h| {
        layout::head(h, "Health", None, &[], |_| {});
        let count = |n: usize, one: &str, more: &str| {
            format!("{} {}", format::integer(n), if n == 1 { one } else { more })
        };
        let verdict = match (failed.len(), noted.len()) {
            (0, 0) => "Everything works.".to_owned(),
            (0, n) => format!(
                "Everything works. {} to read when you have time.",
                count(n, "note", "notes")
            ),
            (n, _) => format!("{} fixing.", count(n, "thing needs", "things need")),
        };
        let class = if failed.is_empty() {
            "verdict"
        } else {
            "verdict bad"
        };
        h.leaf("p", &[("class", class)], &verdict);
        for (title, class, mark, lines) in [
            ("Needs fixing", "mark bad", "×", &failed),
            ("Good to know", "mark warn", "!", &noted),
            ("Working", "mark good", "✓", &passed),
        ] {
            if lines.is_empty() {
                continue;
            }
            h.el("section", &[("class", "panel")], |h| {
                h.leaf("h2", &[], title);
                h.el("ul", &[("class", "checks")], |h| {
                    for line in lines {
                        let (name, message) = split(line);
                        h.el("li", &[], |h| {
                            h.leaf("span", &[("class", class), ("aria-hidden", "true")], mark);
                            h.leaf("span", &[("class", "what")], &name);
                            h.leaf("span", &[("class", "message")], message);
                        });
                    }
                });
            });
        }
        h.leaf(
            "p",
            &[("class", "note")],
            "The same checks as laravel astrolab:doctor.",
        );
    })
}
