//! Where the dashboard is and what it shows: the settings, and the addresses made of them.
use chrono_tz::Tz;

use super::format;
use crate::AstrolabSwitches;

pub(crate) const CSS: &[u8] = include_bytes!("../../resources/dist/astrolab.css");
pub(crate) const JS: &[u8] = include_bytes!("../../resources/dist/astrolab.js");

/// What a page needs to know about the application.
pub(crate) struct Site {
    /// The path the dashboard is under, without a closing slash; empty at the root.
    pub base: String,
    pub name: String,
    /// `ASTROLAB_LOGS_ENABLED`.
    pub logs: bool,
    /// The time zone of the pages, as asked for and as understood.
    pub timezone: String,
    pub zone: Tz,
    /// `APP_DEBUG`: whether a problem's own message is shown.
    pub debug: bool,
}

impl Site {
    pub(crate) fn new(switches: &AstrolabSwitches, name: &str, debug: bool) -> Self {
        let path = switches.path.trim_matches('/');
        let timezone = switches
            .timezone
            .clone()
            .filter(|zone| !zone.is_empty())
            .unwrap_or_else(|| "UTC".to_owned());
        Self {
            base: if path.is_empty() {
                String::new()
            } else {
                format!("/{path}")
            },
            name: name.to_owned(),
            logs: switches.logs,
            zone: format::zone(&timezone),
            timezone,
            debug,
        }
    }

    pub(crate) fn current() -> Self {
        let config = laravel::config();
        Self::new(
            config.section::<AstrolabSwitches>(),
            &config.app.name,
            config.app.debug,
        )
    }

    pub(crate) fn home(&self) -> String {
        match self.base.is_empty() {
            true => "/".to_owned(),
            false => self.base.clone(),
        }
    }

    pub(crate) fn to(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    /// The address of a file of this package. It changes with the file, so a browser never keeps
    /// an old one.
    pub(crate) fn asset(&self, file: &'static str, contents: &[u8]) -> String {
        self.to(&format!("assets/{file}?v={:016x}", fingerprint(contents)))
    }
}

/// FNV-1a: it only has to differ when the file does.
fn fingerprint(contents: &[u8]) -> u64 {
    contents.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// `a=1&b=2`.
pub(crate) fn query<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// One segment of a path.
pub(crate) fn segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files are the PHP package's, copied: a published crate cannot reach outside itself.
    #[test]
    fn the_stylesheet_and_the_script_are_those_of_the_php_package() {
        let php =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../laravel-php/resources/dist");
        // A packaged crate has no PHP folder beside it.
        if !php.is_dir() {
            return;
        }
        for (file, ours) in [("astrolab.css", CSS), ("astrolab.js", JS)] {
            let theirs = std::fs::read(php.join(file)).unwrap();
            assert!(
                ours == theirs,
                "{file} differs from adapters/laravel-php/resources/dist: copy it again"
            );
        }
    }

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(segment("a/b?c#d é"), "a%2Fb%3Fc%23d%20%C3%A9");
        assert_eq!(query([("q", "a&b=c <d>")]), "q=a%26b%3Dc+%3Cd%3E");
    }
}
