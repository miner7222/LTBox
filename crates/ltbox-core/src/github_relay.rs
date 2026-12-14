//! Opt-in `gh-proxy.com` relay for networks that block GitHub itself.
//!
//! The relay is a closed third-party service. When GitHub is unreachable the
//! metadata (including artifact digests) and the payload both arrive through
//! it, so nothing it serves can be verified against GitHub. It is therefore
//! off unless the user turns it on, is used only after the direct request
//! failed to reach GitHub, and every use is logged.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{LtboxError, Result};

const RELAY_PREFIX: &str = "https://gh-proxy.com/";

/// Hosts the relay may stand in for. Anything else is never rewritten.
const RELAYED_ORIGINS: [&str; 2] = ["https://api.github.com/", "https://github.com/"];

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Record the user's consent. Off at process start.
pub fn set_allowed(allowed: bool) {
    ALLOWED.store(allowed, Ordering::Relaxed);
}

pub fn allowed() -> bool {
    ALLOWED.load(Ordering::Relaxed)
}

/// The relay URL for a GitHub URL, or `None` for any other host.
pub fn relay_url(url: &str) -> Option<String> {
    RELAYED_ORIGINS
        .iter()
        .any(|origin| url.starts_with(origin))
        .then(|| format!("{RELAY_PREFIX}{url}"))
}

pub(crate) fn is_relay_url(url: &str) -> bool {
    url.starts_with(RELAY_PREFIX)
}

/// The relay URL to retry `url` through after `error`, if the user allowed
/// the relay, the URL is GitHub's, and the request never got a response.
/// Logs the switch.
///
/// Any answer from GitHub, a failed body read, bad JSON or a local I/O error
/// stays an error: none of them means GitHub is blocked, and the relay must
/// not be handed trust it was not asked to carry.
pub(crate) fn retry_url(url: &str, error: &LtboxError) -> Option<String> {
    if !allowed() || !matches!(error, LtboxError::Unreachable(_)) {
        return None;
    }
    let relayed = relay_url(url)?;
    crate::live_tr!("GitHub", "log_github_relay_in_use", error = error);
    Some(relayed)
}

/// [`crate::downloader::download_to_file`] for a GitHub URL, retried through
/// the relay under the rules of [`retry_url`].
pub fn download_to_file(url: &str, out_path: &Path) -> Result<()> {
    download_with(url, out_path, crate::downloader::download_to_file)
}

fn download_with(
    url: &str,
    out_path: &Path,
    fetch: impl Fn(&str, &Path) -> Result<()>,
) -> Result<()> {
    match fetch(url, out_path) {
        Ok(()) => Ok(()),
        Err(error) => match retry_url(url, &error) {
            Some(relayed) => fetch(&relayed, out_path),
            None => Err(error),
        },
    }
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

    /// Live contract for the relay leg: with GitHub forced unreachable, the
    /// relay must serve the release metadata and a release asset.
    #[test]
    #[ignore = "hits gh-proxy.com; run manually"]
    fn relay_serves_release_metadata_and_assets() {
        let _consent = Consent::set(true);
        let blocked = |url: &str| Err(unreachable(url));
        let temp = tempfile::tempdir().unwrap();
        let metadata = temp.path().join("latest.json");
        download_with(
            "https://api.github.com/repos/tiann/KernelSU/releases/latest",
            &metadata,
            |url, path| match is_relay_url(url) {
                true => crate::downloader::download_to_file(url, path),
                false => blocked(url),
            },
        )
        .unwrap();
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
        let apk = temp.path().join("manager.apk");
        download_with(&asset, &apk, |url, path| match is_relay_url(url) {
            true => crate::downloader::download_to_file(url, path),
            false => blocked(url),
        })
        .unwrap();
        // An APK is a ZIP.
        assert_eq!(&std::fs::read(&apk).unwrap()[..2], b"PK");
    }

    #[test]
    fn only_github_origins_are_relayed() {
        assert_eq!(
            relay_url("https://api.github.com/repos/o/r/releases/latest").as_deref(),
            Some("https://gh-proxy.com/https://api.github.com/repos/o/r/releases/latest")
        );
        assert!(relay_url(ASSET).is_some());
        for other in [
            "https://nightly.link/o/r/actions/artifacts/1.zip",
            "https://github.com.evil.example/o/r",
            "http://github.com/o/r",
        ] {
            assert_eq!(relay_url(other), None, "{other}");
        }
    }

    #[test]
    fn relay_needs_consent_and_an_unreachable_github() {
        // Without consent the relay is never contacted.
        assert_eq!(attempts(false, ASSET, unreachable), [ASSET]);
        // With consent, only a request that got no response is retried.
        assert_eq!(
            attempts(true, ASSET, unreachable),
            [ASSET.to_string(), format!("https://gh-proxy.com/{ASSET}")]
        );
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
