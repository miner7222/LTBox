//! GitHub API client — releases, workflow runs, artifacts.
//!
//! Blocking ureq, optional CI token. Process-wide 5-minute response cache keyed on URL,
//! storing raw JSON bodies so each caller reparses into its own type.

use std::sync::Arc;
use std::time::Duration;

use moka::sync::Cache;
use serde::Deserialize;

use crate::error::{LtboxError, Result};

const API_BASE: &str = "https://api.github.com";

static RESPONSE_CACHE: std::sync::LazyLock<Cache<String, Arc<String>>> =
    std::sync::LazyLock::new(|| {
        Cache::builder()
            .time_to_live(Duration::from_secs(5 * 60))
            .max_capacity(128)
            .build()
    });

/// Validate before caching and coalesce concurrent misses for the same URL.
/// Bypass requests neither read nor populate the shared cache.
fn cached_json<T: serde::de::DeserializeOwned>(
    cache: &Cache<String, Arc<String>>,
    url: &str,
    bypass: bool,
    load: impl FnOnce() -> Result<String>,
) -> Result<T> {
    let parse = |body: &str| {
        serde_json::from_str::<T>(body)
            .map_err(|error| LtboxError::Download(format!("JSON parse error: {error}")))
    };
    if bypass {
        return parse(&load()?);
    }
    let body = cache
        .try_get_with(url.to_owned(), || {
            let body = load()?;
            parse(&body)?;
            Ok::<_, LtboxError>(Arc::new(body))
        })
        .map_err(|error| {
            // A coalesced miss shares the error; keep `Unreachable` typed so
            // every waiter can still decide on the relay.
            Arc::try_unwrap(error).unwrap_or_else(|error| match &*error {
                LtboxError::Unreachable(message) => LtboxError::Unreachable(message.clone()),
                other => LtboxError::Other(other.to_string()),
            })
        })?;
    parse(&body)
}

pub struct GitHubClient {
    owner_repo: String,
    agent: ureq::Agent,
    bypass_cache: bool,
    relay: bool,
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    id: u64,
}

/// Published release shown in the root version picker, newest first.
#[derive(Debug, Clone)]
pub struct PublishedRelease {
    pub tag: String,
    pub run_id: Option<u64>,
    pub prerelease: bool,
    pub published_at: String,
}

fn recent_releases(mut releases: Vec<Release>) -> Vec<PublishedRelease> {
    releases.retain(|r| !r.draft && r.published_at.is_some());
    // GitHub timestamps are UTC ISO-8601. IDs break equal-date ties without
    // relying on API response order or assuming tags are semantic versions.
    releases.sort_by(|a, b| b.published_at.cmp(&a.published_at).then(b.id.cmp(&a.id)));
    releases
        .into_iter()
        .take(5)
        .map(|r| PublishedRelease {
            tag: r.tag_name,
            run_id: None,
            prerelease: r.prerelease,
            published_at: r.published_at.unwrap_or_default(),
        })
        .collect()
}

/// Slim public payload for the in-app update banner — see
/// [`GitHubClient::latest_stable_release`].
#[derive(Debug, Clone)]
pub struct StableRelease {
    pub tag: String,
    pub html_url: String,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct WorkflowRunsResponse {
    workflow_runs: Vec<WorkflowRun>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WorkflowRun {
    pub id: u64,
    pub created_at: String,
    pub head_branch: Option<String>,
    pub path: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    repository: Option<RepoRef>,
    #[serde(default)]
    head_repository: Option<RepoRef>,
}

#[derive(Debug, Clone, Deserialize)]
struct RepoRef {
    full_name: String,
}

#[derive(Debug, Deserialize)]
struct ArtifactsResponse {
    artifacts: Vec<WorkflowArtifact>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WorkflowArtifact {
    /// Artifact ID; `nightly.link` resolves downloads by this, not by run + name.
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub expired: bool,
    pub created_at: String,
    pub expires_at: String,
}

impl GitHubClient {
    pub fn new(owner_repo: &str) -> Result<Self> {
        let agent = crate::downloader::build_agent();
        Ok(Self {
            owner_repo: owner_repo.to_string(),
            agent,
            bypass_cache: false,
            relay: false,
        })
    }

    /// Let this client retry through the opt-in [`crate::github_relay`] when
    /// GitHub is unreachable. Only root-payload and efisp GBL lookups use it:
    /// self-update and driver installs never trust the relay.
    pub fn with_relay(mut self) -> Self {
        self.relay = true;
        self
    }

    /// Fetch fresh metadata for an explicit version-picker query or retry.
    pub fn without_cache(mut self) -> Self {
        self.bypass_cache = true;
        self
    }

    /// Parse "github.com/owner/repo" or "owner/repo" into "owner/repo".
    pub fn from_url(url: &str) -> Result<Self> {
        let repo = url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("github.com/")
            .trim_end_matches('/')
            .to_string();
        if repo.matches('/').count() != 1 {
            return Err(LtboxError::Config(format!("Invalid repo: {url}")));
        }
        Self::new(&repo)
    }

    fn get_json<T: serde::de::DeserializeOwned>(&self, endpoint: &str) -> Result<T> {
        let url = format!("{API_BASE}/repos/{}{endpoint}", self.owner_repo);
        let direct = cached_json(&RESPONSE_CACHE, &url, self.bypass_cache, || {
            self.fetch_json(&url)
        });
        let Err(error) = &direct else {
            return direct;
        };
        if !self.relay {
            return direct;
        }
        let relays = crate::github_relay::retry_urls(&url, error);
        if relays.is_empty() {
            return direct;
        }
        // Cached under the relay URL, so a relayed body is never served to a
        // client that did not opt into the relay.
        crate::github_relay::first_relay(&relays, |relayed| {
            cached_json(&RESPONSE_CACHE, relayed, self.bypass_cache, || {
                self.fetch_json(relayed)
            })
        })
    }

    fn fetch_json(&self, url: &str) -> Result<String> {
        // Retry transport errors and 5xx; do not retry 4xx.
        let mut last_err: Option<LtboxError> = None;
        // Any status proves the host answered, even if a later retry did not.
        let mut answered = false;
        for attempt in 0..3_u32 {
            if attempt > 0 {
                let delay_ms = 100u64 * 4u64.pow(attempt - 1);
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            let mut request = self.agent.get(url);
            if self.bypass_cache {
                request = request.header("Cache-Control", "no-cache");
            }
            // Optional CI token is sent only to api.github.com, never asset hosts.
            if !crate::github_relay::is_relay_url(url)
                && let Ok(token) = std::env::var("LTBOX_GITHUB_TOKEN")
                && !token.is_empty()
            {
                request = request.header("Authorization", &format!("Bearer {token}"));
            }
            match request.call() {
                Ok(mut resp) => {
                    // `read_to_string` is bounded by ureq's default body-size
                    // limit; these payloads are far below it.
                    let body = resp
                        .body_mut()
                        .read_to_string()
                        .map_err(|e| LtboxError::Download(format!("read body: {e}")))?;
                    return Ok(body);
                }
                Err(ureq::Error::StatusCode(code)) => {
                    if (400..500).contains(&code) {
                        return Err(LtboxError::Download(format!("GitHub API {code}: {url}")));
                    }
                    answered = true;
                    last_err = Some(LtboxError::Download(format!("GitHub API {code}: {url}")));
                }
                Err(e) => {
                    let message = format!("Request failed: {e}");
                    last_err = Some(if answered {
                        LtboxError::Download(message)
                    } else {
                        LtboxError::Unreachable(message)
                    });
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            LtboxError::Download("GitHub API exhausted retries with no recorded error".into())
        }))
    }

    /// Highest-semver non-draft, non-prerelease release, or `Ok(None)` when
    /// nothing stable is published.
    ///
    /// Walks `/releases?per_page=100` because `/releases/latest` 404s when every
    /// release is a prerelease.
    pub fn latest_stable_release(&self) -> Result<Option<StableRelease>> {
        let releases: Vec<Release> = self.get_json("/releases?per_page=100")?;
        let mut best: Option<(semver::Version, StableRelease)> = None;
        for r in releases {
            if r.draft || r.prerelease {
                continue;
            }
            // Tags are `vX.Y.Z`. Skip unparseable tags rather than point the
            // update banner at one.
            let stripped = r.tag_name.trim_start_matches('v');
            let Ok(ver) = semver::Version::parse(stripped) else {
                continue;
            };
            let candidate = StableRelease {
                tag: r.tag_name.clone(),
                html_url: r.html_url.clone(),
            };
            match best.as_ref() {
                Some((cur, _)) if &ver <= cur => {}
                _ => best = Some((ver, candidate)),
            }
        }
        Ok(best.map(|(_, r)| r))
    }

    /// Latest ten release records, deserialized into the caller's release type.
    /// Includes drafts and prereleases; callers apply their own selection rules.
    pub fn releases<T: serde::de::DeserializeOwned>(&self) -> Result<Vec<T>> {
        self.get_json("/releases?per_page=10")
    }

    /// Latest release: `(tag, [(asset_name, browser_download_url)])`.
    pub fn latest_release_assets(&self) -> Result<(String, Vec<(String, String)>)> {
        let release: Release = self.get_json("/releases/latest")?;
        let tag = release.tag_name;
        let assets = release
            .assets
            .into_iter()
            .map(|a| (a.name, a.browser_download_url))
            .collect();
        Ok((tag, assets))
    }

    /// Latest five published releases, including prereleases, by publication date.
    pub fn recent_published_releases(&self) -> Result<Vec<PublishedRelease>> {
        let mut releases = Vec::new();
        for page in 1..=3 {
            let batch: Vec<Release> =
                self.get_json(&format!("/releases?per_page=100&page={page}"))?;
            let finished = batch.len() < 100;
            releases.extend(batch);
            if finished {
                break;
            }
        }
        Ok(recent_releases(releases))
    }

    /// Resolve an explicitly selected release, falling back only when unselected.
    pub fn selected_release_assets(
        &self,
        tag: Option<&str>,
    ) -> Result<(String, Vec<(String, String)>)> {
        match tag {
            Some(tag) => Ok((tag.to_owned(), self.release_by_tag(tag)?)),
            None => self.latest_release_assets(),
        }
    }

    /// First latest-release asset whose name matches `predicate` → `(name, url)`.
    pub fn latest_release_asset_where(
        &self,
        predicate: impl Fn(&str) -> bool,
    ) -> Result<(String, String)> {
        let (_tag, assets) = self.latest_release_assets()?;
        assets
            .into_iter()
            .find(|(name, _)| predicate(name))
            .ok_or_else(|| {
                LtboxError::Download(format!(
                    "No matching asset on latest release of {}",
                    self.owner_repo
                ))
            })
    }

    pub fn release_by_tag(&self, tag: &str) -> Result<Vec<(String, String)>> {
        let encoded = percent_encode(tag);
        let release: Release = self.get_json(&format!("/releases/tags/{encoded}"))?;
        Ok(release
            .assets
            .into_iter()
            .map(|a| (a.name, a.browser_download_url))
            .collect())
    }

    /// Successful runs of `workflow_file` pushed for `tag`, newest first.
    ///
    /// Scoped to one workflow: a repository-wide tag query also returns lint
    /// and other artifact-less runs, and GitHub's order among the runs a
    /// single tag push starts is not meaningful.
    pub fn workflow_runs_for_tag(&self, workflow_file: &str, tag: &str) -> Result<Vec<u64>> {
        let encoded = percent_encode(tag);
        let resp: WorkflowRunsResponse = self.get_json(&format!(
            "/actions/workflows/{workflow_file}/runs?per_page=30&status=success&branch={encoded}"
        ))?;
        // The search can also return a fork PR whose head branch reuses the tag
        // name; such a run never supplies root payloads.
        let runs = successful_tag_runs(resp.workflow_runs, tag);
        if !runs.is_empty() {
            return Ok(runs);
        }
        // GitHub's run search has returned nothing for a tag run that
        // completed a week earlier (KernelSU-Next v3.4.0); check the
        // unfiltered newest runs before concluding the tag has none.
        let resp: WorkflowRunsResponse = self.get_json(&format!(
            "/actions/workflows/{workflow_file}/runs?per_page=100"
        ))?;
        Ok(successful_tag_runs(resp.workflow_runs, tag))
    }

    /// Completed, failed same-repository push runs for `tag`, newest first.
    /// These are last-resort payload sources, never successful-run substitutes.
    pub fn failed_workflow_runs_for_tag(&self, workflow_file: &str, tag: &str) -> Result<Vec<u64>> {
        let encoded = percent_encode(tag);
        let resp: WorkflowRunsResponse = self.get_json(&format!(
            "/actions/workflows/{workflow_file}/runs?per_page=30&status=failure&branch={encoded}"
        ))?;
        let runs = failed_tag_runs(resp.workflow_runs, tag);
        if !runs.is_empty() {
            return Ok(runs);
        }
        // Run search can omit tag builds; apply the same strict filter to the
        // unfiltered listing before concluding that no failed run is available.
        let resp: WorkflowRunsResponse = self.get_json(&format!(
            "/actions/workflows/{workflow_file}/runs?per_page=100"
        ))?;
        Ok(failed_tag_runs(resp.workflow_runs, tag))
    }

    pub fn workflow_artifacts(&self, run_id: u64) -> Result<Vec<String>> {
        Ok(self
            .workflow_artifact_details(run_id)?
            .into_iter()
            .map(|a| a.name)
            .collect())
    }

    /// Workflow artifacts with the optional digest reported by GitHub.
    pub fn workflow_artifact_details(&self, run_id: u64) -> Result<Vec<WorkflowArtifact>> {
        let resp: ArtifactsResponse =
            self.get_json(&format!("/actions/runs/{run_id}/artifacts?per_page=100"))?;
        let now = chrono::Utc::now();
        Ok(resp
            .artifacts
            .into_iter()
            .filter(|a| artifact_available(a, now))
            .collect())
    }

    pub fn workflow_run_matches(
        &self,
        run_id: u64,
        workflow_file: &str,
        branch: Option<&str>,
    ) -> Result<bool> {
        let run: WorkflowRun = self.get_json(&format!("/actions/runs/{run_id}"))?;
        Ok(run_matches(&run, workflow_file, branch))
    }

    /// Successful runs less than 90 days old that still have downloadable artifacts.
    /// A shorter upstream retention period is honored as well.
    pub fn recent_available_runs(
        &self,
        workflow_file: &str,
        branch: &str,
    ) -> Result<Vec<PublishedRelease>> {
        self.recent_available_runs_matching(workflow_file, branch, |_| true)
    }

    /// Filter retained artifacts by the provider's payload requirements.
    pub fn recent_available_runs_matching(
        &self,
        workflow_file: &str,
        branch: &str,
        accepts: impl Fn(&[WorkflowArtifact]) -> bool,
    ) -> Result<Vec<PublishedRelease>> {
        let now = chrono::Utc::now();
        let mut choices = Vec::new();
        self.walk_workflow_runs(workflow_file, |mut runs| {
            runs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
            for run in runs {
                if !is_trusted_successful_run(&run, branch)
                    || !recent_timestamp(&run.created_at, now)
                {
                    continue;
                }
                let artifacts = self.workflow_artifact_details(run.id)?;
                if artifacts.is_empty() || !accepts(&artifacts) {
                    continue;
                }
                choices.push(PublishedRelease {
                    tag: run.id.to_string(),
                    run_id: Some(run.id),
                    prerelease: false,
                    published_at: run.created_at,
                });
                if choices.len() == 5 {
                    return Ok(true);
                }
            }
            Ok(false)
        })?;
        Ok(choices)
    }

    /// Newest successful run of `workflow_file` on `branch` from this repository.
    pub fn latest_successful_run(
        &self,
        workflow_file: &str,
        branch: Option<&str>,
    ) -> Result<Option<u64>> {
        let mut found = None;
        self.walk_workflow_runs(workflow_file, |runs| {
            found = runs
                .iter()
                .find(|run| match branch {
                    Some(b) => is_trusted_successful_run(run, b),
                    None => is_same_repo_success(run),
                })
                .map(|run| run.id);
            Ok(found.is_some())
        })?;
        Ok(found)
    }

    /// Walk the workflow's unfiltered run listing newest-first, a page at a time.
    /// The `status=`/`branch=` filters use a search index that lags by weeks, so
    /// callers filter client-side. `visit` returns `Ok(true)` to stop early. The
    /// walk also stops on a short page, a page ending at a run 90 days old or
    /// more, and after [`MAX_RUN_PAGES`] pages.
    fn walk_workflow_runs(
        &self,
        workflow_file: &str,
        mut visit: impl FnMut(Vec<WorkflowRun>) -> Result<bool>,
    ) -> Result<()> {
        let now = chrono::Utc::now();
        for page in 1..=MAX_RUN_PAGES {
            let resp: WorkflowRunsResponse = self.get_json(&format!(
                "/actions/workflows/{workflow_file}/runs?per_page=100&page={page}"
            ))?;
            let finished = resp.workflow_runs.len() < 100
                || resp.workflow_runs.last().is_some_and(|r| {
                    chrono::DateTime::parse_from_rfc3339(&r.created_at).is_ok_and(|date| {
                        now.signed_duration_since(date) >= chrono::Duration::days(90)
                    })
                });
            if visit(resp.workflow_runs)? || finished {
                break;
            }
        }
        Ok(())
    }
}

/// Upper bound on run-listing pages walked per lookup.
const MAX_RUN_PAGES: u32 = 10;

fn is_same_repo_success(run: &WorkflowRun) -> bool {
    run.conclusion.as_deref() == Some("success")
        && matches!(
            (&run.head_repository, &run.repository),
            (Some(head), Some(base)) if head.full_name == base.full_name
        )
}

/// A manually entered run ID passes the same provenance bar as a listed run:
/// a successful run from the workflow's own repository, on `branch` when one
/// is given, of `workflow_file` when one is given.
fn run_matches(run: &WorkflowRun, workflow_file: &str, branch: Option<&str>) -> bool {
    if !is_same_repo_success(run) {
        return false;
    }
    if let Some(b) = branch
        && run.head_branch.as_deref() != Some(b)
    {
        return false;
    }
    workflow_file.is_empty()
        || run
            .path
            .as_deref()
            .map(normalize_workflow_path)
            .unwrap_or_default()
            == normalize_workflow_path(workflow_file)
}

/// A successful run of `branch` whose head lives in the workflow's own
/// repository. Fork PRs can use a head branch with the same name (`main`), so
/// the branch name alone is not trusted.
fn is_trusted_successful_run(run: &WorkflowRun, branch: &str) -> bool {
    run.head_branch.as_deref() == Some(branch) && is_same_repo_success(run)
}

/// Percent-encode a tag for a URL path segment or query value.
fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn recent_timestamp(value: &str, now: chrono::DateTime<chrono::Utc>) -> bool {
    chrono::DateTime::parse_from_rfc3339(value).is_ok_and(|created| {
        let age = now.signed_duration_since(created);
        age >= chrono::Duration::zero() && age < chrono::Duration::days(90)
    })
}

fn artifact_available(artifact: &WorkflowArtifact, now: chrono::DateTime<chrono::Utc>) -> bool {
    !artifact.expired
        && recent_timestamp(&artifact.created_at, now)
        && chrono::DateTime::parse_from_rfc3339(&artifact.expires_at)
            .is_ok_and(|expiry| expiry > now)
}

fn normalize_workflow_path(path: &str) -> String {
    path.trim_start_matches(".github/workflows/")
        .trim_start_matches(".github/workflows\\")
        .to_lowercase()
}

/// Successful runs pushed for `tag`, keeping the listing's newest-first order.
fn successful_tag_runs(runs: Vec<WorkflowRun>, tag: &str) -> Vec<u64> {
    runs.into_iter()
        .filter(|run| is_trusted_successful_run(run, tag))
        .map(|run| run.id)
        .collect()
}

/// Failed tag builds must be completed pushes from the workflow's own repo.
fn failed_tag_runs(runs: Vec<WorkflowRun>, tag: &str) -> Vec<u64> {
    runs.into_iter()
        .filter(|run| {
            run.status.as_deref() == Some("completed")
                && run.conclusion.as_deref() == Some("failure")
                && run.event.as_deref() == Some("push")
                && run.head_branch.as_deref() == Some(tag)
                && matches!(
                    (&run.head_repository, &run.repository),
                    (Some(head), Some(base)) if head.full_name == base.full_name
                )
        })
        .map(|run| run.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(branch: &str, conclusion: Option<&str>, head: Option<&str>) -> WorkflowRun {
        WorkflowRun {
            id: 1,
            created_at: String::new(),
            head_branch: Some(branch.into()),
            path: None,
            conclusion: conclusion.map(Into::into),
            status: None,
            event: None,
            repository: Some(RepoRef {
                full_name: "o/r".into(),
            }),
            head_repository: head.map(|full_name| RepoRef {
                full_name: full_name.into(),
            }),
        }
    }

    #[test]
    fn manual_run_id_needs_same_repository_success_branch_and_workflow() {
        let mut ok = run("main", Some("success"), Some("o/r"));
        ok.path = Some(".github/workflows/build.yml".into());
        assert!(run_matches(&ok, "build.yml", Some("main")));
        assert!(run_matches(&ok, "", None));
        assert!(!run_matches(&ok, "other.yml", Some("main")));
        assert!(!run_matches(&ok, "build.yml", Some("dev")));
        let mut fork = ok.clone();
        fork.head_repository = Some(RepoRef {
            full_name: "fork/r".into(),
        });
        assert!(!run_matches(&fork, "build.yml", Some("main")));
        let mut failed = ok.clone();
        failed.conclusion = Some("failure".into());
        assert!(!run_matches(&failed, "build.yml", Some("main")));
    }

    #[test]
    fn trusted_run_needs_branch_success_and_same_repository() {
        assert!(is_trusted_successful_run(
            &run("main", Some("success"), Some("o/r")),
            "main"
        ));
        assert!(!is_trusted_successful_run(
            &run("dev", Some("success"), Some("o/r")),
            "main"
        ));
        assert!(!is_trusted_successful_run(
            &run("main", Some("failure"), Some("o/r")),
            "main"
        ));
        assert!(!is_trusted_successful_run(
            &run("main", None, Some("o/r")),
            "main"
        ));
        assert!(!is_trusted_successful_run(
            &run("main", Some("success"), Some("fork/r")),
            "main"
        ));
        assert!(!is_trusted_successful_run(
            &run("main", Some("success"), None),
            "main"
        ));
        let mut no_base = run("main", Some("success"), Some("o/r"));
        no_base.repository = None;
        assert!(!is_trusted_successful_run(&no_base, "main"));
    }

    #[test]
    fn unfiltered_tag_fallback_keeps_only_successful_runs_of_that_tag() {
        let run = |id: u32, branch: &str, conclusion: &str, head: &str| {
            format!(
                r#"{{"id": {id}, "created_at": "", "head_branch": "{branch}", "conclusion": {conclusion},
                    "repository": {{"full_name": "o/r"}}, "head_repository": {{"full_name": "{head}"}}}}"#
            )
        };
        let json = format!(
            r#"{{"workflow_runs": [{}, {}, {}, {}, {}, {}]}}"#,
            run(6, "v3.4.0", r#""success""#, "fork/r"),
            run(5, "v3.4.0", r#""failure""#, "o/r"),
            run(4, "dev", r#""success""#, "o/r"),
            run(3, "v3.4.0", r#""success""#, "o/r"),
            run(2, "v3.4.0", "null", "o/r"),
            run(1, "v3.4.0", r#""success""#, "o/r"),
        );
        let runs: WorkflowRunsResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(successful_tag_runs(runs.workflow_runs, "v3.4.0"), [3, 1]);
    }

    #[test]
    fn failed_tag_filter_requires_completed_same_repo_push_failure_of_exact_tag() {
        let failed = |id| {
            let mut run = run("v4.2.1", Some("failure"), Some("o/r"));
            run.id = id;
            run.status = Some("completed".into());
            run.event = Some("push".into());
            run
        };
        let mut rejected = Vec::new();
        let mut fork = failed(20);
        fork.head_repository.as_mut().unwrap().full_name = "fork/r".into();
        rejected.push(fork);
        for event in [None, Some("pull_request"), Some("workflow_dispatch")] {
            let mut run = failed(19);
            run.event = event.map(Into::into);
            rejected.push(run);
        }
        for conclusion in [
            None,
            Some("cancelled"),
            Some("timed_out"),
            Some("startup_failure"),
            Some("skipped"),
            Some("success"),
        ] {
            let mut run = failed(18);
            run.conclusion = conclusion.map(Into::into);
            rejected.push(run);
        }
        for status in [None, Some("queued"), Some("in_progress")] {
            let mut run = failed(17);
            run.status = status.map(Into::into);
            rejected.push(run);
        }
        let mut wrong_tag = failed(16);
        wrong_tag.head_branch = Some("v4.2.10".into());
        rejected.push(wrong_tag);
        let mut no_tag = failed(15);
        no_tag.head_branch = None;
        rejected.push(no_tag);
        let mut no_head = failed(14);
        no_head.head_repository = None;
        rejected.push(no_head);
        let mut no_base = failed(13);
        no_base.repository = None;
        rejected.push(no_base);
        assert!(failed_tag_runs(rejected.clone(), "v4.2.1").is_empty());
        rejected.insert(0, failed(30));
        rejected.push(failed(1));
        assert_eq!(failed_tag_runs(rejected, "v4.2.1"), [30, 1]);
    }

    #[test]
    fn cache_validates_json_and_keeps_bypass_requests_isolated() {
        let cache = Cache::new(4);
        assert!(cached_json::<Vec<u8>>(&cache, "a", false, || Ok("{}".into())).is_err());
        assert!(cache.get("a").is_none());
        assert!(
            cached_json::<Vec<u8>>(&cache, "a", false, || Err(LtboxError::Download(
                "offline".into()
            )))
            .is_err()
        );
        assert_eq!(
            cached_json::<Vec<u8>>(&cache, "a", false, || Ok("[1]".into())).unwrap(),
            vec![1]
        );
        assert_eq!(
            cached_json::<Vec<u8>>(&cache, "a", true, || Ok("[2]".into())).unwrap(),
            vec![2]
        );
        assert_eq!(
            cached_json::<Vec<u8>>(&cache, "a", false, || panic!("cached")).unwrap(),
            vec![1]
        );
        assert!(cached_json::<u8>(&cache, "a", false, || panic!("cached")).is_err());
    }

    #[test]
    fn concurrent_cache_misses_share_one_loader() {
        use std::sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        };
        let cache = Cache::new(4);
        let barrier = Barrier::new(8);
        let loads = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();
                    let value = cached_json::<u8>(&cache, "same", false, || {
                        loads.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        Ok("42".into())
                    })
                    .unwrap();
                    assert_eq!(value, 42);
                });
            }
        });
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_retention_metadata_is_an_api_error_not_an_empty_list() {
        assert!(
            serde_json::from_str::<WorkflowRunsResponse>(
                r#"{"workflow_runs":[{"id":34813418845,"head_branch":"main"}]}"#
            )
            .is_err()
        );
        for dates in [
            r#""created_at":"2026-09-14T06:25:31Z""#,
            r#""expires_at":"2026-12-13T06:25:31Z""#,
        ] {
            let json = format!(r#"{{"artifacts":[{{"id":1,"name":"manager",{dates}}}]}}"#);
            assert!(serde_json::from_str::<ArtifactsResponse>(&json).is_err());
        }
    }

    #[test]
    fn artifact_retention_rejects_90_day_boundary_and_early_expiry() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-09-14T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let mut artifact = WorkflowArtifact {
            id: 1,
            name: "manager".into(),
            digest: None,
            expired: false,
            created_at: (now - chrono::Duration::days(90) + chrono::Duration::seconds(1))
                .to_rfc3339(),
            expires_at: (now + chrono::Duration::days(1)).to_rfc3339(),
        };
        assert!(artifact_available(&artifact, now));
        artifact.created_at = (now - chrono::Duration::days(90)).to_rfc3339();
        assert!(!artifact_available(&artifact, now));
        artifact.created_at = (now - chrono::Duration::days(1)).to_rfc3339();
        artifact.expired = true;
        assert!(!artifact_available(&artifact, now));
        artifact.expired = false;
        artifact.expires_at = now.to_rfc3339();
        assert!(!artifact_available(&artifact, now));
        assert!(!recent_timestamp("invalid", now));
    }

    #[test]
    fn release_picker_accepts_a_prerelease_only_repository() {
        let releases: Vec<Release> = serde_json::from_str(r#"[
            {"id": 1, "tag_name": "v4.2.0-rc1", "assets": [], "prerelease": true, "published_at": "2026-09-01T00:00:00Z"},
            {"id": 2, "tag_name": "v4.2.0-rc2", "assets": [], "prerelease": true, "published_at": "2026-09-02T00:00:00Z"}
        ]"#).unwrap();
        let choices = recent_releases(releases);
        assert_eq!(choices[0].tag, "v4.2.0-rc2");
        assert!(choices.iter().all(|release| release.prerelease));
    }

    #[test]
    fn recent_release_picker_excludes_drafts_and_keeps_latest_five_by_publish_time() {
        let json = r#"[
            {"id": 1, "tag_name": "v1", "assets": [], "published_at": "2026-01-01T00:00:00Z"},
            {"id": 2, "tag_name": "v2-rc", "assets": [], "prerelease": true, "published_at": "2026-02-01T00:00:00Z"},
            {"id": 3, "tag_name": "draft", "assets": [], "draft": true, "published_at": "2026-09-01T00:00:00Z"},
            {"id": 4, "tag_name": "v4", "assets": [], "published_at": "2026-04-01T00:00:00Z"},
            {"id": 5, "tag_name": "v5", "assets": [], "published_at": "2026-05-01T00:00:00Z"},
            {"id": 6, "tag_name": "v6", "assets": [], "published_at": "2026-06-01T00:00:00Z"},
            {"id": 7, "tag_name": "v7", "assets": [], "published_at": "2026-07-01T00:00:00Z"},
            {"id": 8, "tag_name": "unpublished", "assets": []}
        ]"#;
        let releases: Vec<Release> = serde_json::from_str(json).unwrap();
        let recent = recent_releases(releases);

        assert_eq!(
            recent
                .iter()
                .map(|release| release.tag.as_str())
                .collect::<Vec<_>>(),
            ["v7", "v6", "v5", "v4", "v2-rc"]
        );
        assert!(recent.last().is_some_and(|release| release.prerelease));
    }
}
