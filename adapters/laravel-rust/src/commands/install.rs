//! `astrolab:install`.
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::{Component, Path},
};

use laravel::{console::Console, console::clap, container::Inject};

use super::{parse_mode, resolves_under};
use crate::Astrolab;

const ENV_BLOCK: &str = "\
# Astrolab. Every key is optional: uncomment what you change.
# ASTROLAB_STORAGE_ROOT=storage/astrolab
# ASTROLAB_WRITER_ID=web-1
# ASTROLAB_HASH_KEY=
# ASTROLAB_TIMEOUT_MS=
# ASTROLAB_MAX_MEMORY_MB=
# ASTROLAB_MAX_ROWS_SCANNED=
# ASTROLAB_MAX_RESULT_ROWS=
# ASTROLAB_SCHEDULE=false";

const SNIPPET: &str = r#"use astrolab_laravel::AstrolabConfig;

Application::configure().with_config(|config, _| {
    let astrolab = config.section_mut::<AstrolabConfig>();
    astrolab.core.storage.root = "storage/astrolab".to_owned();
})"#;

/// Create Astrolab's storage directories and print how to configure it
#[derive(clap::Parser)]
#[command(name = "astrolab:install")]
pub(crate) struct Install;

#[laravel::console::command]
impl Install {
    async fn handle(self, console: &mut Console, astrolab: Inject<Astrolab>) -> u8 {
        let app = laravel::config();
        let storage = &astrolab.config().storage;
        let Some(mode) = parse_mode(&storage.dir_mode) else {
            console.error("storage.dir_mode is not an octal mode");
            return 1;
        };
        let (root, export) = (Path::new(&storage.root), Path::new(&storage.export_dir));
        let public = app.app.public_path("");

        // A directory that was already there keeps its permissions unless it is plainly
        // Astrolab's: not a link, and not one the application itself lives in or serves.
        let shared = [&app.app.base_path, &public, &app.app.storage_path("")];
        let ours = |directory: &Path| {
            !directory.is_symlink() && !shared.iter().any(|used| resolves_under(directory, used))
        };
        let inside_root = export.starts_with(root)
            && !export.components().any(|part| part == Component::ParentDir);

        for (key, directory, owned) in [
            ("storage.root", root, ours(root)),
            ("storage.export_dir", export, inside_root && ours(export)),
        ] {
            let done = match directory.is_dir() {
                false => create(directory, mode),
                true if owned => set_mode(directory, mode),
                true => {
                    let why = "is not a directory only Astrolab uses";
                    console.warn(format!(
                        "{key} {why}: its permissions were left as they are."
                    ));
                    Ok(())
                }
            };
            if let Err(error) = done {
                console.error(format!("Could not create {key}: {}.", error.kind()));
                return 1;
            }
        }
        if resolves_under(&public, root) {
            console.error(
                "storage.root resolves under the public directory. Move it: it holds raw event data.",
            );
            return 1;
        }
        console.info("Storage directories ready.");

        console.line("");
        console.line("Add to .env:");
        console.line(ENV_BLOCK);
        console.line("");
        console.line("Or change the settings in src/app.rs:");
        console.line(SNIPPET);
        0
    }
}

fn set_mode(directory: &Path, mode: u32) -> std::io::Result<()> {
    fs::set_permissions(directory, fs::Permissions::from_mode(mode))
}

/// Creates `directory` and any missing parents, each with `mode` whatever the umask is.
fn create(directory: &Path, mode: u32) -> std::io::Result<()> {
    let missing: Vec<&Path> = directory
        .ancestors()
        .take_while(|path| !path.as_os_str().is_empty() && !path.exists())
        .collect();
    for path in missing.into_iter().rev() {
        match fs::create_dir(path) {
            Ok(()) => set_mode(path, mode)?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    match directory.is_dir() {
        true => Ok(()),
        false => Err(ErrorKind::NotADirectory.into()),
    }
}
