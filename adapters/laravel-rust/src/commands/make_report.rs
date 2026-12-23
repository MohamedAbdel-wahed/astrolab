//! `astrolab:make-report`.
use std::{fs, io::ErrorKind, io::Write};

use laravel::{console::Console, console::clap};

use crate::Query;

/// Create a report type
#[derive(clap::Parser)]
#[command(name = "astrolab:make-report")]
pub(crate) struct MakeReport {
    /// The report type's name, such as DailyRevenue
    name: String,
}

#[laravel::console::command]
impl MakeReport {
    async fn handle(self, console: &mut Console) -> u8 {
        let name = self.name;
        let report = kebab(&name);
        // A type name, not a path: no separators, no traversal, StudlyCase.
        let type_name = name.len() <= 64
            && name.starts_with(|first: char| first.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric())
            && Query::report_ident(&report).is_ok();
        if !type_name {
            console.error("The report name must be a StudlyCase type name such as DailyRevenue.");
            return 1;
        }
        let module = report.replace('-', "_");
        let file = format!("src/reports/{module}.rs");
        let directory = laravel::config().app.base_path.join("src/reports");
        let written = fs::create_dir_all(&directory).and_then(|()| {
            fs::File::create_new(directory.join(format!("{module}.rs")))?
                .write_all(stub(&name, &report).as_bytes())
        });
        match written {
            Ok(()) => {
                console.info(format!("Created {file}."));
                console.line(format!(
                    "Add `pub mod {module};` to src/reports/mod.rs and pass \
                     reports::{module}::{name} to with_reports."
                ));
                0
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                console.error(format!("{file} already exists. It was not changed."));
                1
            }
            Err(error) => {
                console.error(format!("Could not write {file}: {}.", error.kind()));
                1
            }
        }
    }
}

fn stub(type_name: &str, report: &str) -> String {
    format!(
        r#"//! The "{report}" report.
use astrolab_laravel::{{Query, Report, report}};

/// The caller chooses the window: `Astrolab::report("{report}").last_days(30)`.
#[report("{report}")]
pub struct {type_name};

impl Report for {type_name} {{
    fn query(&self, q: Query) -> Query {{
        q.events("your_event").count()
    }}
}}
"#
    )
}

/// Names a report as the other adapters do: `HTTPErrors` is `http-errors`.
fn kebab(name: &str) -> String {
    let characters: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, &c) in characters.iter().enumerate() {
        if i > 0 && c.is_uppercase() {
            let previous = characters[i - 1];
            let ends_acronym = previous.is_uppercase()
                && characters
                    .get(i + 1)
                    .is_some_and(|next| next.is_lowercase());
            if previous.is_lowercase() || previous.is_ascii_digit() || ends_acronym {
                out.push('-');
            }
        }
        out.extend(c.to_lowercase());
    }
    out
}
