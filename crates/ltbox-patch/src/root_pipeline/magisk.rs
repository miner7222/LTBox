//! Magisk-specific download helpers (Stable + Nightly).
//!
//! Also hosts `fetch_nightly_apk_outer_zip`, shared with the APatch and KSU
//! nightly flows.

use std::path::{Path, PathBuf};

use fs_err as fs;

use ltbox_core::github::{GitHubClient, WorkflowArtifact};
use ltbox_core::github_relay::download_to_file;
use ltbox_core::{LtboxError, Result, live_tr, tr_args};

use super::apk::{apk_preference_score, collect_apks_recursive, pick_preferred_apk_path};
use super::{
    RootProvider, download_nightly_artifact, nightly_artifact, provider_repo, resolve_nightly_run,
};

/// Download latest Magisk APK into `dst_path`; returns the tag name.
pub fn download_latest_magisk_apk(provider: RootProvider, dst_path: &Path) -> Result<String> {
    download_magisk_release_apk(provider, None, dst_path)
}

pub(super) fn download_magisk_release_apk(
    provider: RootProvider,
    release_tag: Option<&str>,
    dst_path: &Path,
) -> Result<String> {
    let repo = provider_repo(provider)
        .ok_or_else(|| LtboxError::Patch("Magisk forks need a local APK for patching".into()))?;
    let client = GitHubClient::new(repo)?.with_relay();
    let (tag, assets) = client.selected_release_assets(release_tag)?;
    let (name, url) = assets
        .into_iter()
        .find(|(n, _)| {
            let lower = n.to_lowercase();
            lower.ends_with(".apk") && !lower.contains("debug")
        })
        .ok_or_else(|| LtboxError::Download(format!("No release APK on latest {repo}")))?;
    live_tr!(
        "Magisk",
        "log_release_latest_asset",
        repo = repo,
        tag = tag,
        name = name
    );
    download_to_file(&url, dst_path)?;
    Ok(tag)
}

/// Download a nightly artifact and stage its manager APK onto `dst_apk`.
pub(super) fn fetch_nightly_apk_outer_zip(
    log_tag: &str,
    repo: &str,
    artifact: &WorkflowArtifact,
    staging_name: &str,
    work_dir: &Path,
    dst_apk: &Path,
) -> Result<()> {
    let outer_zip_path = work_dir.join(format!("{staging_name}.zip"));
    download_nightly_artifact(repo, artifact, &outer_zip_path)?;
    stage_nightly_apk(
        repo,
        &artifact.name,
        &outer_zip_path,
        &work_dir.join(staging_name),
        dst_apk,
    )?;
    ltbox_core::live!(
        "[{log_tag}] {}",
        tr_args!("log_staged_nightly_apk", path = dst_apk.display())
    );
    Ok(())
}

/// Move the manager APK of a downloaded artifact onto `dst_apk`: the inner
/// `.apk` of a ZIP bundle, or the artifact itself when the workflow uploaded
/// the APK unwrapped (`archive: false`, Magisk since December 2026).
/// `rename` falls back to `copy` for cross-volume moves under WSL.
fn stage_nightly_apk(
    repo: &str,
    artifact_name: &str,
    outer_zip_path: &Path,
    staging: &Path,
    dst_apk: &Path,
) -> Result<()> {
    let raw_apk;
    if staging.exists() {
        fs::remove_dir_all(staging).map_err(|e| {
            LtboxError::Patch(tr_args!(
                "err_root_work_dir_failed",
                error = format!("{}: {e}", staging.display())
            ))
        })?;
    }
    fs::create_dir_all(staging)?;
    {
        let f = fs::File::open(outer_zip_path)?;
        let mut archive = zip::ZipArchive::new(f)
            .map_err(|e| LtboxError::Patch(format!("{repo}: nightly artifact not a zip: {e}")))?;
        // An APK is a ZIP with its manifest at the root; a bundle never has one.
        raw_apk = archive.index_for_name("AndroidManifest.xml").is_some();
        // Rank enclosed paths from the central directory before opening any
        // payload. Keep directory names in the score for nested ABI builds.
        let mut best = None;
        for i in 0..archive.len() {
            let entry = archive
                .by_index_data(i)
                .map_err(|e| LtboxError::Patch(format!("{repo}: read nightly entry {i}: {e}")))?;
            if !entry.is_file() {
                continue;
            }
            let Some(rel) = entry.enclosed_name() else {
                continue;
            };
            if rel
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("apk"))
                && (repo != "topjohnwu/Magisk" || magisk_bundle_apk(&rel))
            {
                let score = apk_preference_score(&rel.to_string_lossy().to_lowercase());
                // Equal scores go to the greatest ZIP path, so the pick does
                // not depend on the archive's entry order.
                if best.as_ref().is_none_or(|(previous, _, previous_rel)| {
                    (score, &rel) > (*previous, previous_rel)
                }) {
                    best = Some((score, i, rel));
                }
            }
        }
        if let Some((_, i, rel)) = best {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| LtboxError::Patch(format!("{repo}: read nightly entry {i}: {e}")))?;
            // Archive directory depth and names need never reach the filesystem.
            crate::zip_util::copy_capped(
                &mut entry,
                &staging.join("manager.apk"),
                crate::zip_util::MAX_ENTRY_BYTES,
                rel.display(),
            )?;
        }
    }

    let mut apk_candidates: Vec<PathBuf> = Vec::new();
    collect_apks_recursive(staging, &mut apk_candidates);
    let apk_src = match pick_preferred_apk_path(&apk_candidates) {
        Some(inner) => inner.clone(),
        None if raw_apk => outer_zip_path.to_path_buf(),
        None => {
            return Err(LtboxError::Patch(format!(
                "{repo} nightly artifact {artifact_name}: no .apk found after extract"
            )));
        }
    };

    if dst_apk.exists() {
        fs::remove_file(dst_apk).ok();
    }
    fs::rename(&apk_src, dst_apk).or_else(|_| fs::copy(&apk_src, dst_apk).map(|_| ()))?;
    Ok(())
}

/// Fetch a nightly Magisk APK via `nightly.link`. Prefers `app-release` /
/// `apk-ng-release` artifacts over debug. `manual_run_id = None` →
/// latest successful `build.yml` run on `master`.
pub fn download_magisk_apk_nightly(
    provider: RootProvider,
    manual_run_id: Option<u64>,
    work_dir: &Path,
    dst_path: &Path,
) -> Result<u64> {
    let (repo, run_id) = resolve_nightly_run(provider, manual_run_id)?;
    let client = GitHubClient::new(repo)?.with_relay();
    let artifacts = client.workflow_artifact_details(run_id)?;
    let artifact_names: Vec<String> = artifacts
        .iter()
        .map(|artifact| artifact.name.clone())
        .collect();
    if artifact_names.is_empty() {
        return Err(LtboxError::Patch(format!(
            "{repo} run {run_id} has no artifacts"
        )));
    }
    let artifact_name = select_magisk_artifact(&artifact_names).ok_or_else(|| {
        LtboxError::Patch(format!(
            "{repo} run {run_id}: no release APK artifact (got {artifact_names:?})"
        ))
    })?;
    live_tr!(
        "Magisk",
        "log_nightly_artifact",
        repo = repo,
        artifact = artifact_name
    );
    fetch_nightly_apk_outer_zip(
        "Magisk",
        repo,
        nightly_artifact(&artifacts, repo, run_id, &artifact_name)?,
        "magisk_nightly",
        work_dir,
        dst_path,
    )?;
    Ok(run_id)
}

fn magisk_bundle_apk(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name.starts_with("app-") || name.starts_with("magisk")
        })
}

/// Current builds use the full commit SHA; never mistake `SHA-symbols` or
/// test logs for the APK bundle. Retain explicit legacy release names.
fn select_magisk_artifact(names: &[String]) -> Option<String> {
    for prefix in ["app-release", "apk-ng-release"] {
        if let Some(name) = names
            .iter()
            .find(|name| name.to_ascii_lowercase().starts_with(prefix))
        {
            return Some(name.clone());
        }
    }
    names
        .iter()
        .find(|name| name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nightly_bundle_prefers_release_and_excludes_symbols_and_logs() {
        assert!(magisk_bundle_apk(Path::new("out/app-release.apk")));
        assert!(!magisk_bundle_apk(Path::new("out/stub-release.apk")));
        assert!(!magisk_bundle_apk(Path::new("out/test.apk")));
        let sha = "37063225d4f344a8f41de8201f679e57098cb7e6";
        let mut names = vec![format!("{sha}-symbols"), "avd-logs-35".into()];
        assert!(select_magisk_artifact(&names).is_none());
        names.push(sha.into());
        assert_eq!(select_magisk_artifact(&names).as_deref(), Some(sha));
        names.push("app-release".into());
        assert_eq!(
            select_magisk_artifact(&names).as_deref(),
            Some("app-release")
        );
        // Unwrapped uploads are named after the file; debug and test never win.
        let raw = ["test.apk", "app-debug.apk", "app-release.apk"].map(String::from);
        assert_eq!(
            select_magisk_artifact(&raw).as_deref(),
            Some("app-release.apk")
        );
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn nightly_extracts_only_the_preferred_member() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact = tmp.path().join("bundle.zip");
        let staging = tmp.path().join("arm64-debug-stage");
        let dst = tmp.path().join("manager.apk");
        write_zip(
            &artifact,
            &[
                ("debug/app-debug.apk", b"debug"),
                ("arm64-v8a/app-manager.APK", b"winner"),
                ("release/app-release.apk", b"release"),
                ("arm64/stub.apk", b"stub"),
            ],
        );
        stage_nightly_apk("topjohnwu/Magisk", "sha", &artifact, &staging, &dst).unwrap();
        assert_eq!(fs::read(dst).unwrap(), b"winner");
        assert_eq!(fs::read_dir(staging).unwrap().count(), 0);
    }

    #[test]
    fn nightly_artifact_is_staged_from_a_bundle_or_an_unwrapped_apk() {
        let tmp = tempfile::tempdir().unwrap();
        let (artifact, staging, dst) = (
            tmp.path().join("a.zip"),
            tmp.path().join("staging"),
            tmp.path().join("magisk.apk"),
        );
        let repo = "topjohnwu/Magisk";

        // Bundle: the inner release APK is staged, never the stub.
        write_zip(
            &artifact,
            &[
                ("out/app-release.apk", b"inner"),
                ("out/stub-release.apk", b"stub"),
            ],
        );
        stage_nightly_apk(repo, "sha", &artifact, &staging, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"inner");

        // Unwrapped upload: the artifact is the APK, byte for byte.
        write_zip(
            &artifact,
            &[("AndroidManifest.xml", b"m"), ("classes.dex", b"d")],
        );
        let raw = fs::read(&artifact).unwrap();
        stage_nightly_apk(repo, "app-release.apk", &artifact, &staging, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), raw);

        // Neither: still a hard error, never a silently staged archive.
        write_zip(&artifact, &[("mapping.txt", b"x")]);
        let error = stage_nightly_apk(repo, "mappings", &artifact, &staging, &dst).unwrap_err();
        assert!(error.to_string().contains("no .apk found"));
    }
}
