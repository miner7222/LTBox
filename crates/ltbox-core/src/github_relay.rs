//! Opt-in GitHub relays (`gh-proxy.com`, `gh-proxy.org`, `ghproxy.io`) for
//! networks that block GitHub itself.
//!
//! The relays are closed third-party services. When GitHub is unreachable
//! the metadata (including artifact digests) and the payload both arrive
//! through one, so nothing it serves can be verified against GitHub. They
//! are therefore off unless the user turns them on, are used only after the
//! direct request failed to reach GitHub, are tried in [`RELAYS`] order,
//! and every use is logged.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{LtboxError, Result};

const API: &str = "https://api.github.com/";
const WEB: &str = "https://github.com/";

/// Relays in the order they are tried, each with the GitHub origins it
/// serves. A relay takes the full GitHub URL appended to its prefix; any
/// other host is never rewritten.
const RELAYS: [(&str, &[&str]); 3] = [
    ("https://gh-proxy.com/", &[API, WEB]),
    ("https://gh-proxy.org/", &[API, WEB]),
    // Serves release assets; answers the API and artifacts with 403.
    ("https://ghproxy.io/", &[WEB]),
];

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Record the user's consent. Off at process start.
pub fn set_allowed(allowed: bool) {
    ALLOWED.store(allowed, Ordering::Relaxed);
}

pub fn allowed() -> bool {
    ALLOWED.load(Ordering::Relaxed)
}

/// The relay URLs for a GitHub URL in the order they are tried, or none for
/// any other host.
pub fn relay_urls(url: &str) -> Vec<String> {
    RELAYS
        .iter()
        .filter(|(_, origins)| origins.iter().any(|origin| url.starts_with(origin)))
        .map(|(prefix, _)| format!("{prefix}{url}"))
        .collect()
}

pub(crate) fn is_relay_url(url: &str) -> bool {
    RELAYS.iter().any(|(prefix, _)| url.starts_with(prefix))
}

/// The relay host a relay URL goes through, for log lines.
pub fn relay_host(relay_url: &str) -> &str {
    let rest = relay_url.strip_prefix("https://").unwrap_or(relay_url);
    rest.split('/').next().unwrap_or(rest)
}

/// Run `attempt` on each of `relays` in order and return the first success.
/// Every switch to the next relay is logged with the error that caused it;
/// when all fail, the last relay's error is returned.
pub fn first_relay<T>(relays: &[String], mut attempt: impl FnMut(&str) -> Result<T>) -> Result<T> {
    let mut failed: Option<(&str, LtboxError)> = None;
    for relay in relays {
        if let Some((previous, error)) = &failed {
            crate::live_tr!(
                "GitHub",
                "log_github_relay_next",
                failed = relay_host(previous),
                error = error,
                relay = relay_host(relay)
            );
        }
        match attempt(relay) {
            Ok(value) => return Ok(value),
            Err(error) => failed = Some((relay, error)),
        }
    }
    Err(failed.map_or_else(
        || LtboxError::Download("no GitHub relay configured".into()),
        |(_, error)| error,
    ))
}

/// The relay URLs to retry `url` through after `error`, if the user allowed
/// the relay, the URL is GitHub's, and the request never got a response.
/// Logs the switch to the first relay; [`first_relay`] logs the rest.
///
/// Any answer from GitHub, a failed body read, bad JSON or a local I/O error
/// stays an error: none of them means GitHub is blocked, and the relay must
/// not be handed trust it was not asked to carry.
pub(crate) fn retry_urls(url: &str, error: &LtboxError) -> Vec<String> {
    if !allowed() || !matches!(error, LtboxError::Unreachable(_)) {
        return Vec::new();
    }
    let relays = relay_urls(url);
    if let Some(first) = relays.first() {
        crate::live_tr!(
            "GitHub",
            "log_github_relay_in_use",
            error = error,
            relay = relay_host(first)
        );
    }
    relays
}

/// [`crate::downloader::download_to_file`] for a GitHub URL, retried through
/// the relays under the rules of [`retry_urls`].
pub fn download_to_file(url: &str, out_path: &Path) -> Result<()> {
    download_with(url, out_path, crate::downloader::download_to_file)
}

fn download_with(
    url: &str,
    out_path: &Path,
    fetch: impl Fn(&str, &Path) -> Result<()>,
) -> Result<()> {
    let error = match fetch(url, out_path) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    let relays = retry_urls(url, &error);
    if relays.is_empty() {
        return Err(error);
    }
    first_relay(&relays, |relayed| fetch(relayed, out_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSET: &str = "https://github.com/o/r/releases/download/v1/a.apk";

    /// Serialises tests that flip the process-wide consent flag.
    static FLAG: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Holds the consent flag at `allowed` and always restores "off", also
    /// when the test panics.
    struct Consent(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl Consent {
        fn set(allowed: bool) -> Self {
            let guard = FLAG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            set_allowed(allowed);
            Self(guard)
        }
    }

    impl Drop for Consent {
        fn drop(&mut self) {
            set_allowed(false);
        }
    }

    fn unreachable(url: &str) -> LtboxError {
        LtboxError::Unreachable(format!("GET {url}: io: Connection refused"))
    }

    fn attempts(allowed: bool, url: &str, error: fn(&str) -> LtboxError) -> Vec<String> {
        let _consent = Consent::set(allowed);
        let seen = std::cell::RefCell::new(Vec::new());
        let _ = download_with(url, Path::new("unused"), |url, _| {
            seen.borrow_mut().push(url.to_string());
            Err(error(url))
        });
        seen.into_inner()
    }

    /// Live contract for the relay leg: with GitHub and every other relay
    /// forced unreachable, each relay on its own must serve the release
    /// metadata and a release asset.
    #[test]
    #[ignore = "hits every relay; run manually"]
    fn each_relay_serves_release_metadata_and_assets() {
        let _consent = Consent::set(true);
        let temp = tempfile::tempdir().unwrap();
        let metadata = temp.path().join("latest.json");
        let apk = temp.path().join("manager.apk");
        for (prefix, origins) in RELAYS {
            // The first relay serves the API, so later asset-only relays
            // reuse the metadata it fetched.
            if origins.contains(&API) {
                fetch_only_through(
                    prefix,
                    "https://api.github.com/repos/tiann/KernelSU/releases/latest",
                    &metadata,
                );
            }
            let release: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&metadata).unwrap()).unwrap();
            let asset = release["assets"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|asset| asset["browser_download_url"].as_str())
                .find(|url| url.ends_with(".apk"))
                .unwrap()
                .to_string();
            fetch_only_through(prefix, &asset, &apk);
            // An APK is a ZIP.
            assert_eq!(&std::fs::read(&apk).unwrap()[..2], b"PK", "{prefix}");
        }
    }

    /// Download `url` with GitHub and every relay but `prefix` unreachable.
    fn fetch_only_through(prefix: &str, url: &str, out: &Path) {
        download_with(url, out, |url, path| match url.starts_with(prefix) {
            true => crate::downloader::download_to_file(url, path),
            false => Err(unreachable(url)),
        })
        .unwrap_or_else(|error| panic!("{prefix}: {error}"));
    }

    #[test]
    fn the_first_relay_that_serves_ends_the_chain() {
        let _consent = Consent::set(true);
        for (serving, expected) in [
            ("https://gh-proxy.com/", 2),
            ("https://gh-proxy.org/", 3),
            ("https://ghproxy.io/", 4),
        ] {
            let seen = std::cell::RefCell::new(Vec::new());
            download_with(ASSET, Path::new("unused"), |url, _| {
                seen.borrow_mut().push(url.to_string());
                match url.starts_with(serving) {
                    true => Ok(()),
                    false => Err(unreachable(url)),
                }
            })
            .unwrap();
            assert_eq!(seen.into_inner().len(), expected, "{serving}");
        }
    }

    #[test]
    fn only_github_origins_are_relayed() {
        assert_eq!(
            relay_urls("https://api.github.com/repos/o/r/releases/latest"),
            [
                "https://gh-proxy.com/https://api.github.com/repos/o/r/releases/latest",
                "https://gh-proxy.org/https://api.github.com/repos/o/r/releases/latest",
            ]
        );
        // `ghproxy.io` serves release assets only.
        assert_eq!(
            relay_urls(ASSET),
            [
                format!("https://gh-proxy.com/{ASSET}"),
                format!("https://gh-proxy.org/{ASSET}"),
                format!("https://ghproxy.io/{ASSET}"),
            ]
        );
        assert!(relay_urls(ASSET).iter().all(|url| is_relay_url(url)));
        for other in [
            "https://nightly.link/o/r/actions/artifacts/1.zip",
            "https://github.com.evil.example/o/r",
            "http://github.com/o/r",
        ] {
            assert!(relay_urls(other).is_empty(), "{other}");
        }
    }

    #[test]
    fn relay_host_names_the_relay() {
        let hosts: Vec<_> = relay_urls(ASSET)
            .iter()
            .map(|url| relay_host(url).to_string())
            .collect();
        assert_eq!(hosts, ["gh-proxy.com", "gh-proxy.org", "ghproxy.io"]);
    }

    #[test]
    fn relay_needs_consent_and_an_unreachable_github() {
        let all_relays = [
            ASSET.to_string(),
            format!("https://gh-proxy.com/{ASSET}"),
            format!("https://gh-proxy.org/{ASSET}"),
            format!("https://ghproxy.io/{ASSET}"),
        ];
        // Without consent the relay is never contacted.
        assert_eq!(attempts(false, ASSET, unreachable), [ASSET]);
        // With consent, only a request that got no response is retried,
        // through every relay in order while each fails.
        assert_eq!(attempts(true, ASSET, unreachable), all_relays);
        // A relay that answers with an error still hands over to the next.
        let relay_answered = |url: &str| match is_relay_url(url) {
            true => LtboxError::Download(format!("GET {url}: http status: 502")),
            false => unreachable(url),
        };
        assert_eq!(attempts(true, ASSET, relay_answered), all_relays);
        // GitHub answered, the body broke, or the disk failed: no relay.
        let answered: [fn(&str) -> LtboxError; 3] = [
            |url| LtboxError::Download(format!("GET {url}: http status: 404")),
            |_| LtboxError::Download("read: connection reset".into()),
            |_| LtboxError::Io(std::io::Error::other("disk full")),
        ];
        for error in answered {
            assert_eq!(attempts(true, ASSET, error), [ASSET]);
        }
        // A non-GitHub host is never relayed.
        let mirror = "https://nightly.link/o/r/actions/artifacts/1.zip";
        assert_eq!(attempts(true, mirror, unreachable), [mirror]);
    }
}
