//! KernelSU-family (KernelSU / KSU-Next / BakaSU) manager APK,
//! kernel `.ko`, and `ksuinit` payload acquisition.
//!
//! Also hosts [`stage_root_manager_apk`], the manager-APK entry point for
//! every root family.

use std::path::{Path, PathBuf};

use fs_err as fs;

use ltbox_core::github::{GitHubClient, WorkflowArtifact};
use ltbox_core::github_relay::download_to_file;
use ltbox_core::{LtboxError, Result, live_tr, tr_args};

use super::apatch::{download_apatch_payload_nightly, download_apatch_release_payload};
use super::apk::{
    copy_apk_to, extract_first_apk_from_zip, ksu_manager_nightly_preferences,
    ksu_manager_stable_preferences, select_manager_asset, stage_manager_from_downloaded_asset,
};
use super::magisk::{
    download_magisk_apk_nightly, download_magisk_release_apk, fetch_nightly_apk_outer_zip,
};
use super::{
    RootFamily, RootPipelineConfig, RootProvider, RootVersion, download_nightly_artifact,
    nightly_artifact, provider_repo, resolve_nightly_run,
};

fn download_ksu_manager_apk_release(
    provider: RootProvider,
    release_tag: Option<&str>,
    work_dir: &Path,
    manager_apk: &Path,
) -> Result<String> {
    let repo = provider_repo(provider).ok_or_else(|| {
        LtboxError::Patch(format!(
            "download_ksu_manager_apk: unsupported provider {provider:?}"
        ))
    })?;
    let client = GitHubClient::new(repo)?.with_relay();
    let (tag, assets) = client.selected_release_assets(release_tag)?;
    let (name, url) = select_manager_asset(&assets, ksu_manager_stable_preferences(provider))
        .ok_or_else(|| LtboxError::Download(format!("No manager APK artifact on latest {repo}")))?;
    live_tr!(
        "KSU",
        "log_release_latest_asset",
        repo = repo,
        tag = tag,
        name = name
    );
    // The name is remote metadata: keep it inside `work_dir`.
    let asset_path = ltbox_core::safe_path::safe_join(work_dir, &name)?;
    download_to_file(&url, &asset_path)?;
    stage_manager_from_downloaded_asset(&asset_path, manager_apk, "KSU")?;
    Ok(tag)
}

fn download_ksu_manager_apk_nightly(
    provider: RootProvider,
    manual_run_id: Option<u64>,
    work_dir: &Path,
    manager_apk: &Path,
) -> Result<u64> {
    let (repo, run_id) = resolve_nightly_run(provider, manual_run_id)?;
    let client = GitHubClient::new(repo)?.with_relay();
    let artifacts = client.workflow_artifact_details(run_id)?;
    let artifact_names: Vec<String> = artifacts
        .iter()
        .map(|artifact| artifact.name.clone())
        .collect();
    let pairs: Vec<(String, String)> = artifact_names
        .iter()
        .map(|name| (name.clone(), String::new()))
        .collect();
    let (artifact_name, _) =
        select_manager_asset(&pairs, ksu_manager_nightly_preferences(provider)).ok_or_else(
            || {
                LtboxError::Patch(format!(
                    "{repo} run {run_id}: no manager APK artifact (got {artifact_names:?})"
                ))
            },
        )?;
    live_tr!(
        "KSU",
        "log_nightly_artifact",
        repo = repo,
        artifact = artifact_name
    );
    fetch_nightly_apk_outer_zip(
        "KSU",
        repo,
        nightly_artifact(&artifacts, repo, run_id, &artifact_name)?,
        "ksu_manager_nightly",
        work_dir,
        manager_apk,
    )?;
    Ok(run_id)
}

fn select_skroot_manager_asset(assets: &[(String, String)]) -> Option<(String, String)> {
    let is_lite_apk = |name: &str| {
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".apk") && lower.contains("lite") && !lower.contains("pro")
    };

    select_manager_asset(assets, &["skroot_lite", "skroot-lite", "lite"])
        .filter(|(name, _)| is_lite_apk(name))
        .or_else(|| assets.iter().find(|(name, _)| is_lite_apk(name)).cloned())
}

fn download_skroot_manager_apk(work_dir: &Path, manager_apk: &Path) -> Result<String> {
    let repo = provider_repo(RootProvider::Skroot)
        .ok_or_else(|| LtboxError::Patch("SKRoot provider repo missing".into()))?;
    let client = GitHubClient::new(repo)?.with_relay();
    let (tag, assets) = client.latest_release_assets()?;
    let (name, url) = select_skroot_manager_asset(&assets)
        .ok_or_else(|| LtboxError::Download(format!("No SKRoot Lite APK on latest {repo}")))?;
    live_tr!(
        "SKRoot",
        "log_release_latest_asset",
        repo = repo,
        tag = tag,
        name = name
    );
    let asset_path = ltbox_core::safe_path::safe_join(work_dir, &name)?;
    download_to_file(&url, &asset_path)?;
    stage_manager_from_downloaded_asset(&asset_path, manager_apk, "SKRoot")?;
    Ok(tag)
}

/// Stage the manager APK used for post-root control into `work_dir/manager.apk`.
pub fn stage_root_manager_apk(cfg: &RootPipelineConfig) -> Result<Option<PathBuf>> {
    fs::create_dir_all(&cfg.work_dir)?;
    let manager_apk = cfg.work_dir.join("manager.apk");
    if manager_apk.exists() {
        fs::remove_file(&manager_apk).ok();
    }

    if cfg.gki_mode {
        let Some(kernel_zip) = cfg.gki_kernel_zip.as_ref() else {
            return Ok(None);
        };
        return if extract_first_apk_from_zip(kernel_zip, &manager_apk, "GKI")? {
            Ok(Some(manager_apk))
        } else {
            live_tr!("GKI", "log_gki_no_manager_apk");
            Ok(None)
        };
    }

    if cfg.provider == RootProvider::KernelSULocal {
        let local = cfg
            .local_ksu
            .as_ref()
            .ok_or_else(|| LtboxError::Patch("Missing local KernelSU files".into()))?;
        local.validate()?;
        copy_apk_to(&local.manager_apk, &manager_apk)?;
        return Ok(Some(manager_apk));
    }

    match cfg.family {
        RootFamily::Magisk => match (cfg.provider, cfg.version) {
            (RootProvider::MagiskFork, _) => {
                let src = cfg.magisk_forks_apk.as_ref().ok_or_else(|| {
                    LtboxError::Patch("Magisk forks require a local APK — none supplied".into())
                })?;
                copy_apk_to(src, &manager_apk)?;
                live_tr!(
                    "Magisk",
                    "log_magisk_staged_fork_apk",
                    path = manager_apk.display()
                );
            }
            (_, RootVersion::Stable) => {
                download_magisk_release_apk(
                    cfg.provider,
                    cfg.release_tag.as_deref(),
                    &manager_apk,
                )?;
            }
            (_, RootVersion::Nightly) => {
                download_magisk_apk_nightly(
                    cfg.provider,
                    cfg.nightly_run_id,
                    &cfg.work_dir,
                    &manager_apk,
                )?;
            }
        },
        RootFamily::KernelSU => match cfg.version {
            RootVersion::Stable => {
                download_ksu_manager_apk_release(
                    cfg.provider,
                    cfg.release_tag.as_deref(),
                    &cfg.work_dir,
                    &manager_apk,
                )?;
            }
            RootVersion::Nightly => {
                download_ksu_manager_apk_nightly(
                    cfg.provider,
                    cfg.nightly_run_id,
                    &cfg.work_dir,
                    &manager_apk,
                )?;
            }
        },
        RootFamily::APatch => {
            let apk_path = cfg.work_dir.join("apatch.apk");
            match cfg.version {
                RootVersion::Stable => {
                    download_apatch_release_payload(
                        cfg.provider,
                        cfg.release_tag.as_deref(),
                        &cfg.work_dir,
                    )?;
                }
                RootVersion::Nightly => {
                    download_apatch_payload_nightly(
                        cfg.provider,
                        cfg.nightly_run_id,
                        &cfg.work_dir,
                    )?;
                }
            }
            copy_apk_to(&apk_path, &manager_apk)?;
            live_tr!(
                "APatch",
                "log_staged_manager_apk",
                path = manager_apk.display()
            );
        }
        RootFamily::Skroot => {
            download_skroot_manager_apk(&cfg.work_dir, &manager_apk)?;
        }
    }

    Ok(Some(manager_apk))
}

// KSU payload: the `.ko` is a per-kernel release asset; `ksuinit` is a workflow
// artifact fetched via `nightly.link` (artifact zips need auth on the GitHub API).

/// Reduce kernel version to `major.minor` for KSU asset matching
/// (e.g. `6.6.118` → `6.6`). Already-short strings pass through.
pub fn normalize_ksu_kernel_version(kver: &str) -> Option<String> {
    let trimmed = kver.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major.is_empty() || !major.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let minor_digits: String = minor.chars().take_while(|c| c.is_ascii_digit()).collect();
    if minor_digits.is_empty() {
        return None;
    }
    Some(format!("{major}.{minor_digits}"))
}

/// What the GUI keeps of a probed or typed kernel release: `major.minor`, plus
/// the GKI branch when the release names one (`6.18-android17-5`). Both
/// [`normalize_ksu_kernel_version`] and [`ksu_gki_branch`] read it back.
pub fn ksu_kernel_summary(kernel_release: &str) -> Option<String> {
    let version = normalize_ksu_kernel_version(kernel_release)?;
    Some(match ksu_gki_branch(kernel_release) {
        Some(branch) => format!("{version}-{branch}"),
        None => version,
    })
}

/// True iff `lower_filename` embeds `kver` between `-{kver}_` delimiters.
/// The delimiters stop `"6.1"` matching 6.10 / 6.11.
fn ksu_ko_kver_matches(lower_filename: &str, kver: &str) -> bool {
    let needle = format!("-{kver}_");
    lower_filename.contains(&needle)
}

/// The GKI branch and KMI generation embedded in a kernel release string —
/// `android12-9` out of `5.10.198-android12-9-gabc1234`, or the bare branch
/// when no generation follows it.
///
/// The version alone is ambiguous (5.10 ships as `android12-5.10` and
/// `android13-5.10`) and an LKM for the wrong branch loads silently but gives
/// no root after reboot, so the branch is read from `/proc/version`. The
/// generation picks the module where one KMI broke its ABI (`android17-6.18`
/// ships as `-kg5` and `-kg6`).
pub fn ksu_gki_branch(kernel_release: &str) -> Option<String> {
    let lower = kernel_release.to_ascii_lowercase();
    let start = lower.find("android")?;
    let rest = &lower[start + "android".len()..];
    let digits = leading_digits(rest);
    if digits.is_empty() {
        return None;
    }
    let generation = rest[digits.len()..]
        .strip_prefix('-')
        .map(leading_digits)
        .filter(|generation| !generation.is_empty());
    Some(match generation {
        Some(generation) => format!("android{digits}-{generation}"),
        None => format!("android{digits}"),
    })
}

fn leading_digits(text: &str) -> &str {
    let len = text.bytes().take_while(u8::is_ascii_digit).count();
    &text[..len]
}

/// Split a [`ksu_gki_branch`] value into the branch and its KMI generation.
fn split_gki_branch(device_branch: &str) -> (&str, Option<u32>) {
    match device_branch.split_once('-') {
        Some((branch, generation)) => (branch, generation.parse().ok()),
        None => (device_branch, None),
    }
}

/// Split the `-kg<N>` KMI generation segment out of a lowercased module name:
/// `android17-6.18-kg5-lkm` gives `android17-6.18-lkm` and `5`.
fn split_kmi_generation(lower_filename: &str) -> (String, Option<u32>) {
    let found = lower_filename
        .match_indices("-kg")
        .find_map(|(start, marker)| {
            let digits = leading_digits(&lower_filename[start + marker.len()..]);
            let generation = digits.parse().ok()?;
            Some((start, start + marker.len() + digits.len(), generation))
        });
    match found {
        Some((start, end, generation)) => (
            format!("{}{}", &lower_filename[..start], &lower_filename[end..]),
            Some(generation),
        ),
        None => (lower_filename.to_string(), None),
    }
}

/// Whether an asset's GKI branch disqualifies it for this device.
///
/// With a known device branch the asset must name it. Without one (manual
/// kernel-version entry, or no branch in `/proc/version`) only the pairing
/// assumed wrong for every supported tablet is rejected: an android13 module on
/// 5.10, which is taken to be the Android 12 GKI.
fn branch_rejected(lower_filename: &str, kver: &str, device_branch: Option<&str>) -> bool {
    match device_branch {
        Some(branch) => !lower_filename.contains(split_gki_branch(branch).0),
        None => kver == "5.10" && lower_filename.contains("android13"),
    }
}

/// Pick the release `*_kernelsu.ko` asset for this kernel. Architecture is
/// honoured independently of listing order: aarch64 first, then unmarked,
/// never an x86/32-bit ARM/RISC-V build.
fn select_ksu_release_ko_asset(
    assets: &[(String, String)],
    kver: &str,
    device_branch: Option<&str>,
) -> Option<(String, String)> {
    let want = kver.to_lowercase();
    let names: Vec<String> = assets.iter().map(|(n, _)| n.clone()).collect();
    let picked = select_ksu_module(&names, device_branch, |lower| {
        lower.ends_with("_kernelsu.ko")
            && ksu_ko_kver_matches(lower, &want)
            && !branch_rejected(lower, &want, device_branch)
    })?;
    assets.iter().find(|(n, _)| n == &picked).cloned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArtifactArchitecture {
    Aarch64,
    Unmarked,
    Rejected,
}

fn artifact_architecture(name: &str) -> ArtifactArchitecture {
    let lower = name.to_ascii_lowercase();
    if lower.contains("aarch64") || lower.contains("arm64") {
        return ArtifactArchitecture::Aarch64;
    }
    // A bare `arm` token (`ksuinit-arm`, `lkm_arm_x`) is 32-bit ARM; `arm64`
    // was handled above and `armv7`/`armeabi`/`armhf` are matched explicitly.
    let bare_arm = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == "arm");
    if lower.contains("x86")
        || lower.contains("amd64")
        || lower.contains("armv7")
        || lower.contains("armeabi")
        || lower.contains("armhf")
        || lower.contains("riscv")
        || bare_arm
    {
        ArtifactArchitecture::Rejected
    } else {
        ArtifactArchitecture::Unmarked
    }
}

/// Require an arm64 little-endian ELF64 of the right kind: `module` means a
/// relocatable `kernelsu.ko` (ET_REL), otherwise an executable `ksuinit`
/// (ET_EXEC/ET_DYN). Hard error otherwise; never a silent fallback.
pub(crate) fn validate_arm64_elf(path: &Path, module: bool) -> Result<()> {
    use std::io::Read;
    let mut header = [0u8; 64];
    let read_ok = fs::File::open(path)?.read_exact(&mut header).is_ok();
    let kind = u16::from_le_bytes([header[16], header[17]]);
    if !read_ok
        || &header[..4] != b"\x7fELF"
        || header[4] != 2
        || header[5] != 1
        || u16::from_le_bytes([header[18], header[19]]) != 183
        || (module && kind != 1)
        || (!module && !matches!(kind, 2 | 3))
    {
        return Err(LtboxError::Patch(format!(
            "Expected an arm64 {}: {}",
            if module {
                "ELF module"
            } else {
                "ELF executable"
            },
            path.display()
        )));
    }
    Ok(())
}

/// Pick an arm64-safe artifact independently of the order returned by GitHub.
/// Current aarch64 names win over legacy names with no architecture marker;
/// explicitly x86-family names are never eligible.
fn select_arch_safe_artifact(
    artifact_names: &[String],
    matches_payload: impl Fn(&str) -> bool,
) -> Option<String> {
    artifact_names
        .iter()
        .find(|name| {
            matches_payload(name) && artifact_architecture(name) == ArtifactArchitecture::Aarch64
        })
        .or_else(|| {
            artifact_names.iter().find(|name| {
                matches_payload(name)
                    && artifact_architecture(name) == ArtifactArchitecture::Unmarked
            })
        })
        .cloned()
}

/// Pick the module among names that `matches_module` accepts once the `-kg<N>`
/// segment is stripped. Where the candidates are split by KMI generation, take
/// the newest one not above the device's (the oldest if all are above), as
/// ksud's `format_kmi` does. Unlike ksud, an unknown device generation selects
/// nothing: a module for the wrong generation is built against a different ABI.
fn select_ksu_module(
    artifact_names: &[String],
    device_branch: Option<&str>,
    matches_module: impl Fn(&str) -> bool,
) -> Option<String> {
    // `None` is not a module; `Some(generation)` is one.
    let candidate = |name: &str| {
        let (stripped, generation) = split_kmi_generation(&name.to_lowercase());
        (artifact_architecture(name) != ArtifactArchitecture::Rejected && matches_module(&stripped))
            .then_some(generation)
    };
    let generations: Vec<u32> = artifact_names
        .iter()
        .filter_map(|name| candidate(name).flatten())
        .collect();
    let wanted = if generations.is_empty() {
        None
    } else {
        let current = device_branch.and_then(|branch| split_gki_branch(branch).1)?;
        let not_newer = generations.iter().filter(|g| **g <= current).max();
        Some(*not_newer.or(generations.iter().min())?)
    };
    select_arch_safe_artifact(artifact_names, |name| candidate(name) == Some(wanted))
}

/// Appended to a "no matching module" error when the modules it lists for
/// this kernel are split by KMI generation and the device's is unknown.
fn kmi_generation_hint(listing: &str, kver: &str, device_branch: Option<&str>) -> String {
    let split = listing.to_lowercase().contains(&format!("-{kver}-kg"));
    if split
        && device_branch
            .and_then(|branch| split_gki_branch(branch).1)
            .is_none()
    {
        format!(
            "; modules for {kver} differ by KMI generation, which needs the full kernel release such as `{kver}.32-android17-5`"
        )
    } else {
        String::new()
    }
}

fn select_ksu_nightly_ko_artifact(
    artifact_names: &[String],
    kver: &str,
    device_branch: Option<&str>,
) -> Option<String> {
    // Accepts `_kernelsu.ko`, `-{kver}-lkm` and `-{kver}-ksu-lkm` names; the `-`
    // after kver keeps `6.1` from matching `6.10`.
    let want = kver.to_lowercase();
    let lkm_marker = format!("-{want}-lkm");
    let ksu_lkm_marker = format!("-{want}-ksu-lkm");
    select_ksu_module(artifact_names, device_branch, |lower| {
        // Susfs modules require a susfs-patched kernel and are never safe here.
        if lower.contains("-susfs-lkm") || branch_rejected(lower, &want, device_branch) {
            return false;
        }
        // Legacy: "*-{kver}_kernelsu.ko"
        if lower.contains("_kernelsu.ko") && ksu_ko_kver_matches(lower, &want) {
            return true;
        }
        // Artifact is a ZIP wrapper around the .ko, optionally arch-prefixed.
        lower.contains(&lkm_marker) || lower.contains(&ksu_lkm_marker)
    })
}

fn select_ksuinit_artifact(artifact_names: &[String]) -> Option<String> {
    select_arch_safe_artifact(artifact_names, |name| {
        name.to_ascii_lowercase().starts_with("ksuinit")
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ArtifactDigestStatus {
    Verified,
    Skipped,
}

#[derive(Debug, PartialEq, Eq)]
struct ArtifactDigestMismatch {
    expected: String,
    actual: String,
}

fn compare_artifact_digest(
    reported_digest: Option<&str>,
    actual_sha256: &str,
) -> std::result::Result<ArtifactDigestStatus, ArtifactDigestMismatch> {
    let Some(reported) = reported_digest.filter(|digest| !digest.is_empty()) else {
        return Ok(ArtifactDigestStatus::Skipped);
    };
    // A present but malformed digest cannot vouch for the download: reject it,
    // do not treat it as absent.
    let Some(expected) = reported
        .strip_prefix("sha256:")
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
    else {
        return Err(ArtifactDigestMismatch {
            expected: reported.to_string(),
            actual: actual_sha256.to_string(),
        });
    };
    if expected.eq_ignore_ascii_case(actual_sha256) {
        Ok(ArtifactDigestStatus::Verified)
    } else {
        Err(ArtifactDigestMismatch {
            expected: expected.to_string(),
            actual: actual_sha256.to_string(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArtifactDigestPolicy {
    Optional,
    Required,
}

fn verify_nightly_artifact_zip(
    path: &Path,
    artifact_name: &str,
    reported_digest: Option<&str>,
    digest_policy: ArtifactDigestPolicy,
) -> Result<()> {
    let actual = ltbox_core::crypto::sha256_file_hex(path)?;
    match compare_artifact_digest(reported_digest, &actual) {
        Ok(ArtifactDigestStatus::Verified) => Ok(()),
        Ok(ArtifactDigestStatus::Skipped) if digest_policy == ArtifactDigestPolicy::Required => {
            let _ = fs::remove_file(path);
            Err(LtboxError::Download(tr_args!(
                "err_ksu_artifact_hash_required",
                artifact = artifact_name,
            )))
        }
        Ok(ArtifactDigestStatus::Skipped) => {
            live_tr!(
                "KSU",
                "log_ksu_artifact_hash_skipped",
                artifact = artifact_name
            );
            Ok(())
        }
        Err(mismatch) => {
            let _ = fs::remove_file(path);
            Err(LtboxError::Download(tr_args!(
                "err_ksu_artifact_hash_mismatch",
                artifact = artifact_name,
                expected = mismatch.expected,
                actual = mismatch.actual,
            )))
        }
    }
}

fn download_ksu_ko_artifact(
    repo: &str,
    artifact: &WorkflowArtifact,
    digest_policy: ArtifactDigestPolicy,
    staging_dir: &Path,
) -> Result<()> {
    let ko_artifact = artifact.name.as_str();
    let ko_zip_path = staging_dir.join("ksu_lkm_artifact.zip");
    download_nightly_artifact(repo, artifact, &ko_zip_path)?;
    verify_nightly_artifact_zip(
        &ko_zip_path,
        ko_artifact,
        artifact.digest.as_deref(),
        digest_policy,
    )?;
    {
        let f = fs::File::open(&ko_zip_path)?;
        let mut archive = zip::ZipArchive::new(f)
            .map_err(|e| LtboxError::Patch(format!("{repo}: LKM artifact not a zip: {e}")))?;
        let member_name: String = archive
            .file_names()
            .collect::<zip::result::ZipResult<Vec<_>>>()
            .map_err(|e| LtboxError::Patch(format!("{repo}: LKM artifact not a zip: {e}")))?
            .into_iter()
            .find(|n| n.to_lowercase().ends_with(".ko"))
            .map(|s| s.into_owned())
            .ok_or_else(|| {
                LtboxError::Patch(format!("{repo} {ko_artifact}: no .ko entry in zip"))
            })?;
        let mut entry = archive
            .by_name(&member_name)
            .map_err(|e| LtboxError::Patch(format!("{repo} {ko_artifact}: {e}")))?;
        let ko_path = staging_dir.join("kernelsu.ko");
        crate::zip_util::copy_capped(
            &mut entry,
            &ko_path,
            crate::zip_util::MAX_ENTRY_BYTES,
            &member_name,
        )?;
    }
    let _ = fs::remove_file(&ko_zip_path);
    validate_arm64_elf(&staging_dir.join("kernelsu.ko"), true)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TagRunConclusion {
    Success,
    Failure,
}

impl TagRunConclusion {
    fn digest_policy(self) -> ArtifactDigestPolicy {
        match self {
            Self::Success => ArtifactDigestPolicy::Optional,
            Self::Failure => ArtifactDigestPolicy::Required,
        }
    }
}

#[derive(Debug)]
struct TagPayloadRun {
    run_id: u64,
    workflow: String,
    artifacts: Vec<WorkflowArtifact>,
    conclusion: TagRunConclusion,
}

/// The first tag run whose artifacts supply what the release assets lack.
/// Successful runs across all workflows take precedence over failed ones.
///
/// One tag push starts several runs (release, build, lint), so runs are chosen
/// by the artifacts they carry, not by position.
fn resolve_tag_payload_run(
    client: &GitHubClient,
    provider: RootProvider,
    tag: &str,
    kver: &str,
    device_branch: Option<&str>,
    need_module: bool,
    need_init: bool,
) -> std::result::Result<TagPayloadRun, String> {
    let workflows = super::provider_release_workflows(provider);
    if workflows.is_empty() {
        return Err(format!("no release workflow is known for {provider:?}"));
    }
    select_tag_payload_run(
        workflows,
        |workflow, conclusion| match conclusion {
            TagRunConclusion::Success => client.workflow_runs_for_tag(workflow, tag),
            TagRunConclusion::Failure => client.failed_workflow_runs_for_tag(workflow, tag),
        },
        |run_id| client.workflow_artifact_details(run_id),
        |names| tag_run_supplies(names, kver, device_branch, need_module, need_init),
    )
}

/// Injectable metadata loaders keep fallback ordering testable without GitHub.
fn select_tag_payload_run(
    workflows: &[&str],
    mut runs_for_workflow: impl FnMut(&str, TagRunConclusion) -> Result<Vec<u64>>,
    mut artifacts_for_run: impl FnMut(u64) -> Result<Vec<WorkflowArtifact>>,
    supplies_payload: impl Fn(&[String]) -> bool,
) -> std::result::Result<TagPayloadRun, String> {
    let mut tried = Vec::new();
    for conclusion in [TagRunConclusion::Success, TagRunConclusion::Failure] {
        let (qualifier, description) = match conclusion {
            TagRunConclusion::Success => ("", "successful"),
            TagRunConclusion::Failure => (" failed", "failed"),
        };
        for workflow in workflows {
            let runs = match runs_for_workflow(workflow, conclusion) {
                Ok(runs) => runs,
                Err(e) => {
                    tried.push(format!("{workflow}{qualifier}: {e}"));
                    continue;
                }
            };
            if runs.is_empty() {
                tried.push(format!("{workflow}: no {description} run"));
            }
            for run_id in runs {
                let artifacts = match artifacts_for_run(run_id) {
                    Ok(artifacts) => artifacts,
                    Err(e) => {
                        tried.push(format!("{workflow}{qualifier} run {run_id}: {e}"));
                        continue;
                    }
                };
                let names: Vec<String> = artifacts.iter().map(|a| a.name.clone()).collect();
                if supplies_payload(&names) {
                    return Ok(TagPayloadRun {
                        run_id,
                        workflow: (*workflow).to_string(),
                        artifacts,
                        conclusion,
                    });
                }
                tried.push(format!("{workflow}{qualifier} run {run_id}: {names:?}"));
            }
        }
    }
    Err(tried.join("; "))
}

/// Whether a tag run's artifacts cover the payload pieces still missing.
fn tag_run_supplies(
    artifact_names: &[String],
    kver: &str,
    device_branch: Option<&str>,
    need_module: bool,
    need_init: bool,
) -> bool {
    (!need_module || select_ksu_nightly_ko_artifact(artifact_names, kver, device_branch).is_some())
        && (!need_init || select_ksuinit_artifact(artifact_names).is_some())
}

fn stable_lkm_sources_exhausted(
    tag: &str,
    kver: &str,
    details: impl std::fmt::Display,
) -> LtboxError {
    let details = details.to_string();
    let translated = tr_args!(
        "err_ksu_stable_lkm_sources_exhausted",
        tag = tag,
        kver = kver,
        details = details,
    );
    let message = if translated == "err_ksu_stable_lkm_sources_exhausted" {
        format!(
            "No KernelSU LKM was found after trying both release assets and workflow artifacts for release {tag} and kernel {kver}. Workflow artifacts may have expired (typically after about 90 days). Details: {details}"
        )
    } else {
        translated
    };
    LtboxError::Download(message)
}

pub fn download_ksu_payload(
    provider: RootProvider,
    kernel_version: Option<&str>,
    device_branch: Option<&str>,
    staging_dir: &Path,
) -> Result<()> {
    download_ksu_release_payload(provider, None, kernel_version, device_branch, staging_dir)
}

fn download_release_payload_zip(
    url: &str,
    staging_dir: &Path,
    suffix: &str,
    destination: &Path,
) -> Result<()> {
    let archive_path = staging_dir.join("release_payload.zip");
    download_to_file(url, &archive_path)?;
    let mut archive = zip::ZipArchive::new(fs::File::open(&archive_path)?)
        .map_err(|e| LtboxError::Patch(format!("Release payload ZIP: {e}")))?;
    let names: Vec<String> = archive
        .file_names()
        .collect::<zip::result::ZipResult<Vec<_>>>()
        .map_err(|e| LtboxError::Patch(format!("Release payload ZIP: {e}")))?
        .into_iter()
        .filter(|name| !name.ends_with('/') && name.ends_with(suffix))
        .map(|name| name.into_owned())
        .collect();
    if names.len() != 1 {
        return Err(LtboxError::Patch(format!(
            "Expected one {suffix} payload, found {}",
            names.len()
        )));
    }
    let mut entry = archive
        .by_name(&names[0])
        .map_err(|e| LtboxError::Patch(e.to_string()))?;
    crate::zip_util::copy_capped(
        &mut entry,
        destination,
        crate::zip_util::MAX_ENTRY_BYTES,
        &names[0],
    )?;
    drop(entry);
    drop(archive);
    fs::remove_file(archive_path)?;
    Ok(())
}

pub(super) fn download_ksu_release_payload(
    provider: RootProvider,
    release_tag: Option<&str>,
    kernel_version: Option<&str>,
    device_branch: Option<&str>,
    staging_dir: &Path,
) -> Result<()> {
    let repo = provider_repo(provider)
        .ok_or_else(|| LtboxError::Patch(format!("Unknown KSU provider: {provider:?}")))?;
    let client = GitHubClient::new(repo)?.with_relay();
    let (tag, assets) = client.selected_release_assets(release_tag)?;
    live_tr!("KSU", "log_ksu_latest_release", tag = tag);

    // Release assets are named by GKI branch and `major.minor`
    // (`android15-6.6_kernelsu.ko`), so drop the patch level from kver.
    let kver = kernel_version
        .and_then(normalize_ksu_kernel_version)
        .ok_or_else(|| {
            LtboxError::Download(
                "KernelSU LKM requires a kernel version such as `6.1`; no safe module fallback is allowed."
                    .into(),
            )
        })?;
    fs::create_dir_all(staging_dir)?;
    let names: Vec<String> = assets.iter().map(|(name, _)| name.clone()).collect();
    let release_ko = select_ksu_release_ko_asset(&assets, &kver, device_branch).or_else(|| {
        select_ksu_nightly_ko_artifact(&names, &kver, device_branch)
            .and_then(|name| assets.iter().find(|(n, _)| n == &name).cloned())
    });
    if let Some((ko_name, ko_url)) = release_ko.as_ref() {
        live_tr!(
            "KSU",
            "log_ksu_downloading_lkm_release_asset",
            name = ko_name
        );
        let ko_path = staging_dir.join("kernelsu.ko");
        if ko_name.ends_with(".zip") {
            download_release_payload_zip(ko_url, staging_dir, ".ko", &ko_path)?;
        } else {
            download_to_file(ko_url, &ko_path)?;
        }
        validate_arm64_elf(&ko_path, true)?;
    }

    let release_init =
        select_ksuinit_artifact(&names).and_then(|name| assets.iter().find(|(n, _)| n == &name));
    if let Some((name, url)) = release_init {
        let init = staging_dir.join("init");
        if name.ends_with(".zip") {
            download_release_payload_zip(url, staging_dir, "ksuinit", &init)?;
        } else {
            download_to_file(url, &init)?;
        }
        validate_arm64_elf(&init, false)?;
    }
    if release_ko.is_some() && release_init.is_some() {
        return Ok(());
    }

    // One tag run supplies what the release omitted: ksuinit, and the LKM if
    // there is no release module asset.
    let TagPayloadRun {
        run_id,
        workflow,
        artifacts,
        conclusion,
    } = resolve_tag_payload_run(
        &client,
        provider,
        &tag,
        &kver,
        device_branch,
        release_ko.is_none(),
        release_init.is_none(),
    )
    .map_err(|e| {
        if release_ko.is_none() {
            let hint = kmi_generation_hint(&e, &kver, device_branch);
            stable_lkm_sources_exhausted(&tag, &kver, format!("{e}{hint}"))
        } else {
            LtboxError::Download(format!(
                "No workflow run for tag {tag} on {repo} supplies ksuinit: {e}"
            ))
        }
    })?;
    if conclusion == TagRunConclusion::Failure {
        ltbox_core::live!(
            "[KSU] WARNING: {}",
            tr_args!(
                "log_ksu_tag_run_failed_fallback",
                workflow = workflow,
                tag = tag,
                run = run_id,
            )
        );
    }
    let digest_policy = conclusion.digest_policy();
    let artifact_names: Vec<String> = artifacts
        .iter()
        .map(|artifact| artifact.name.clone())
        .collect();

    if release_ko.is_none() {
        let ko_artifact = select_ksu_nightly_ko_artifact(&artifact_names, &kver, device_branch)
            .ok_or_else(|| {
                stable_lkm_sources_exhausted(
                    &tag,
                    &kver,
                    format!("run {run_id} artifacts: {artifact_names:?}"),
                )
            })?;
        live_tr!(
            "KSU",
            "log_ksu_downloading_lkm_workflow_artifact",
            name = ko_artifact
        );
        nightly_artifact(&artifacts, repo, run_id, &ko_artifact)
            .and_then(|artifact| {
                download_ksu_ko_artifact(repo, artifact, digest_policy, staging_dir)
            })
            .map_err(|e| stable_lkm_sources_exhausted(&tag, &kver, e))?;
    }

    if release_init.is_some() {
        return Ok(());
    }
    let ksuinit_artifact = select_ksuinit_artifact(&artifact_names).ok_or_else(|| {
        LtboxError::Download(format!(
            "No arm64-safe `ksuinit*` workflow artifact on run {run_id} of {repo}"
        ))
    })?;
    let ksuinit = nightly_artifact(&artifacts, repo, run_id, &ksuinit_artifact)?;
    live_tr!(
        "KSU",
        "log_ksu_downloading_ksuinit",
        name = ksuinit_artifact
    );
    let tmp_zip =
        ltbox_core::safe_path::safe_join(staging_dir, &format!("{ksuinit_artifact}.zip"))?;
    download_nightly_artifact(repo, ksuinit, &tmp_zip)?;
    verify_nightly_artifact_zip(
        &tmp_zip,
        &ksuinit_artifact,
        ksuinit.digest.as_deref(),
        digest_policy,
    )?;

    let file = fs::File::open(&tmp_zip)
        .map_err(|e| LtboxError::Patch(format!("open ksuinit zip: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| LtboxError::Patch(format!("ksuinit zip read: {e}")))?;
    let member_name: Option<String> = archive
        .file_names()
        .collect::<zip::result::ZipResult<Vec<_>>>()
        .map_err(|e| LtboxError::Patch(format!("ksuinit zip read: {e}")))?
        .into_iter()
        .find(|n| n.ends_with("ksuinit") && !n.ends_with('/'))
        .map(|s| s.into_owned());
    let member_name = member_name.ok_or_else(|| {
        LtboxError::Patch(format!(
            "`ksuinit` entry missing from {ksuinit_artifact}.zip"
        ))
    })?;
    let mut entry = archive
        .by_name(&member_name)
        .map_err(|e| LtboxError::Patch(format!("ksuinit zip entry: {e}")))?;
    // The ramdisk entry magiskboot adds is named `init`.
    let init_path = staging_dir.join("init");
    let copied = crate::zip_util::copy_capped(
        &mut entry,
        &init_path,
        crate::zip_util::MAX_ENTRY_BYTES,
        &member_name,
    )?;
    drop(entry);
    let _ = fs::remove_file(&tmp_zip);
    validate_arm64_elf(&init_path, false)?;
    live_tr!("KSU", "log_ksu_staged_init_lkm", bytes = copied);
    Ok(())
}

/// Download `.ko` + `init` from a KSU nightly run into `staging_dir`.
/// The LKM must match the kernel `major.minor` exactly.
/// `manual_run_id = None` uses the latest successful run on the provider's workflow.
pub fn download_ksu_payload_nightly(
    provider: RootProvider,
    kernel_version: Option<&str>,
    device_branch: Option<&str>,
    manual_run_id: Option<u64>,
    staging_dir: &Path,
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

    fs::create_dir_all(staging_dir)?;
    let kver = kernel_version
        .and_then(normalize_ksu_kernel_version)
        .ok_or_else(|| {
            LtboxError::Patch(
                "KernelSU Nightly LKM requires a kernel version such as `6.1`; no safe module fallback is allowed."
                    .into(),
            )
        })?;

    let ko_artifact = select_ksu_nightly_ko_artifact(&artifact_names, &kver, device_branch)
        .ok_or_else(|| {
            LtboxError::Patch(format!(
            "{repo} run {run_id}: no *_kernelsu.ko artifact matching kernel {kver}{} (artifacts={artifact_names:?})",
            kmi_generation_hint(&format!("{artifact_names:?}"), &kver, device_branch)
        ))
    })?;
    live_tr!(
        "KSU",
        "log_ksu_nightly_lkm_artifact",
        artifact = ko_artifact
    );
    download_ksu_ko_artifact(
        repo,
        nightly_artifact(&artifacts, repo, run_id, &ko_artifact)?,
        ArtifactDigestPolicy::Optional,
        staging_dir,
    )?;

    let init_artifact = select_ksuinit_artifact(&artifact_names).ok_or_else(|| {
        LtboxError::Patch(format!(
            "{repo} run {run_id}: no arm64-safe ksuinit artifact (got {artifact_names:?})"
        ))
    })?;
    live_tr!(
        "KSU",
        "log_ksu_nightly_ksuinit_artifact",
        artifact = init_artifact
    );
    let init_zip_path = staging_dir.join("ksu_nightly_init.zip");
    let init = nightly_artifact(&artifacts, repo, run_id, &init_artifact)?;
    download_nightly_artifact(repo, init, &init_zip_path)?;
    verify_nightly_artifact_zip(
        &init_zip_path,
        &init_artifact,
        init.digest.as_deref(),
        ArtifactDigestPolicy::Optional,
    )?;
    {
        let f = fs::File::open(&init_zip_path)?;
        let mut archive = zip::ZipArchive::new(f)
            .map_err(|e| LtboxError::Patch(format!("{repo}: ksuinit artifact not a zip: {e}")))?;
        let member_name: String = archive
            .file_names()
            .collect::<zip::result::ZipResult<Vec<_>>>()
            .map_err(|e| LtboxError::Patch(format!("{repo}: ksuinit artifact not a zip: {e}")))?
            .into_iter()
            .find(|n| n.ends_with("ksuinit") && !n.ends_with('/'))
            .map(|s| s.into_owned())
            .ok_or_else(|| {
                LtboxError::Patch(format!("{repo} {init_artifact}: no ksuinit entry in zip"))
            })?;
        let mut entry = archive
            .by_name(&member_name)
            .map_err(|e| LtboxError::Patch(format!("{repo} {init_artifact}: {e}")))?;
        let init_path = staging_dir.join("init");
        crate::zip_util::copy_capped(
            &mut entry,
            &init_path,
            crate::zip_util::MAX_ENTRY_BYTES,
            &member_name,
        )?;
    }
    let _ = fs::remove_file(&init_zip_path);
    validate_arm64_elf(&staging_dir.join("init"), false)?;
    live_tr!("KSU", "log_ksu_staged_nightly_init");
    Ok(run_id)
}

#[cfg(test)]
mod tests {
    use super::{
        ArtifactDigestMismatch, ArtifactDigestStatus, RootProvider, TagRunConclusion,
        compare_artifact_digest, download_ksu_manager_apk_nightly,
        download_ksu_manager_apk_release, download_ksu_payload, download_ksu_payload_nightly,
        kmi_generation_hint, ksu_gki_branch, ksu_kernel_summary, ksu_ko_kver_matches,
        normalize_ksu_kernel_version, select_ksu_nightly_ko_artifact, select_ksu_release_ko_asset,
        select_ksuinit_artifact, select_skroot_manager_asset, select_tag_payload_run,
        stable_lkm_sources_exhausted, tag_run_supplies, verify_nightly_artifact_zip,
    };
    use ltbox_core::github::WorkflowArtifact;

    const SHA256_LOWER: &str = "df471282e461086739bebb088aa07c7226158ffc7a8f5495c86d2e10dba37e83";

    #[test]
    fn artifact_digest_match_passes() {
        let reported = format!("sha256:{SHA256_LOWER}");
        assert_eq!(
            compare_artifact_digest(Some(&reported), SHA256_LOWER),
            Ok(ArtifactDigestStatus::Verified)
        );
    }

    #[test]
    fn artifact_digest_mismatch_fails() {
        let reported = format!("sha256:{SHA256_LOWER}");
        let actual = "0000000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(
            compare_artifact_digest(Some(&reported), actual),
            Err(ArtifactDigestMismatch {
                expected: SHA256_LOWER.to_string(),
                actual: actual.to_string(),
            })
        );
    }

    #[test]
    fn artifact_digest_absent_skips() {
        for reported in [None, Some("")] {
            assert_eq!(
                compare_artifact_digest(reported, SHA256_LOWER),
                Ok(ArtifactDigestStatus::Skipped)
            );
        }
    }

    #[test]
    fn artifact_digest_malformed_fails() {
        let short = format!("sha256:{}", &SHA256_LOWER[..63]);
        let other_algorithm = format!("sha512:{SHA256_LOWER}");
        for reported in [
            SHA256_LOWER,
            "sha256:not-a-hex-digest",
            "sha256:",
            short.as_str(),
            other_algorithm.as_str(),
        ] {
            assert_eq!(
                compare_artifact_digest(Some(reported), SHA256_LOWER),
                Err(ArtifactDigestMismatch {
                    expected: reported.to_string(),
                    actual: SHA256_LOWER.to_string(),
                }),
                "{reported}"
            );
        }
    }

    #[test]
    fn artifact_digest_hex_comparison_is_case_insensitive() {
        let reported = format!("sha256:{}", SHA256_LOWER.to_ascii_uppercase());
        assert_eq!(
            compare_artifact_digest(Some(&reported), SHA256_LOWER),
            Ok(ArtifactDigestStatus::Verified)
        );
    }

    #[test]
    fn failed_tag_artifacts_require_a_matching_reported_digest() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("artifact.zip");
        let bytes = b"downloaded artifact bytes";
        std::fs::write(&path, bytes).unwrap();
        let actual = ltbox_core::crypto::sha256_file_hex(&path).unwrap();
        let matching = format!("sha256:{actual}");
        let mismatching = format!("sha256:{}", "0".repeat(64));
        for artifact in ["aarch64-android14-6.1-lkm", "ksuinit-aarch64"] {
            for (reported, should_pass) in [
                (None, false),
                (Some(""), false),
                (Some(mismatching.as_str()), false),
                (Some(matching.as_str()), true),
            ] {
                std::fs::write(&path, bytes).unwrap();
                let (result, log) = ltbox_core::live_sink::capture(|| {
                    verify_nightly_artifact_zip(
                        &path,
                        artifact,
                        reported,
                        TagRunConclusion::Failure.digest_policy(),
                    )
                });
                assert_eq!(result.is_ok(), should_pass, "{artifact}: {reported:?}");
                assert_eq!(path.exists(), should_pass);
                assert!(
                    log.is_empty(),
                    "failed-run verification must never be skipped"
                );
            }
        }
        // A successful tag run tolerates a missing digest.
        std::fs::write(&path, bytes).unwrap();
        let (result, log) = ltbox_core::live_sink::capture(|| {
            verify_nightly_artifact_zip(
                &path,
                "ksuinit-aarch64",
                None,
                TagRunConclusion::Success.digest_policy(),
            )
        });
        result.unwrap();
        assert!(path.exists());
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn exact_major_minor_matches() {
        assert!(ksu_ko_kver_matches("android15-6.1_kernelsu.ko", "6.1"));
        assert!(ksu_ko_kver_matches("android14-5.15_kernelsu.ko", "5.15"));
    }

    #[test]
    fn longer_minor_does_not_match_shorter_prefix() {
        // A bare `contains("6.1")` would also match 6.10/6.11.
        assert!(!ksu_ko_kver_matches("android15-6.10_kernelsu.ko", "6.1"));
        assert!(!ksu_ko_kver_matches("android15-6.11_kernelsu.ko", "6.1"));
        assert!(!ksu_ko_kver_matches("android15-6.12_kernelsu.ko", "6.1"));
        assert!(!ksu_ko_kver_matches("android15-6.13_kernelsu.ko", "6.1"));
    }

    #[test]
    fn different_major_does_not_match() {
        assert!(!ksu_ko_kver_matches("android15-5.15_kernelsu.ko", "6.1"));
        assert!(!ksu_ko_kver_matches("android14-6.1_kernelsu.ko", "5.15"));
    }

    #[test]
    fn missing_leading_dash_does_not_match() {
        // `-{kver}_` boundary is required; bare `6.1_kernelsu.ko` is not a stock layout.
        assert!(!ksu_ko_kver_matches("6.1_kernelsu.ko", "6.1"));
    }

    #[test]
    fn ksu_kernel_version_normalizes_to_major_minor() {
        assert_eq!(normalize_ksu_kernel_version("6.1"), Some("6.1".to_string()));
        assert_eq!(
            normalize_ksu_kernel_version("6.1.75"),
            Some("6.1".to_string())
        );
        assert_eq!(
            normalize_ksu_kernel_version("  5.15.149-android14  "),
            Some("5.15".to_string())
        );
    }

    #[test]
    fn ksu_kernel_version_rejects_missing_or_malformed_input() {
        assert_eq!(normalize_ksu_kernel_version(""), None);
        assert_eq!(normalize_ksu_kernel_version("6"), None);
        assert_eq!(normalize_ksu_kernel_version("six.one"), None);
    }

    #[test]
    fn ksu_release_asset_selection_requires_matching_kernel() {
        let assets = vec![
            (
                "android14-5.15_kernelsu.ko".to_string(),
                "https://example.invalid/5.15.ko".to_string(),
            ),
            (
                "android15-6.6_kernelsu.ko".to_string(),
                "https://example.invalid/6.6.ko".to_string(),
            ),
        ];

        let picked = select_ksu_release_ko_asset(&assets, "6.6", None).expect("6.6 asset");
        assert_eq!(picked.0, "android15-6.6_kernelsu.ko");
        assert!(select_ksu_release_ko_asset(&assets, "6.1", None).is_none());
    }

    #[test]
    fn ksu_nightly_artifact_selection_does_not_fallback_to_any_module() {
        let artifacts = vec![
            "android14-5.15_kernelsu.ko".to_string(),
            "ksuinit-arm64.zip".to_string(),
        ];

        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.15", None),
            Some("android14-5.15_kernelsu.ko".to_string())
        );
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.1", None),
            None
        );
    }

    #[test]
    fn ksu_nightly_artifact_selection_picks_new_lkm_naming() {
        // Real artifact list emitted by KernelSU / KSU-Next /
        // BakaSU nightlies — bare `<branch>-<kver>-lkm` wrapper, distinct
        // from the legacy `*_kernelsu.ko` filename this matcher also accepts.
        let artifacts = vec![
            "manager".to_string(),
            "ksud-aarch64-linux-android".to_string(),
            "android16-6.12-lkm".to_string(),
            "android15-6.6-lkm".to_string(),
            "android14-5.15-lkm".to_string(),
            "android14-6.1-lkm".to_string(),
            "android13-5.10-lkm".to_string(),
            "ksuinit".to_string(),
        ];

        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.6", None),
            Some("android15-6.6-lkm".to_string())
        );
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.15", None),
            Some("android14-5.15-lkm".to_string())
        );
        // 6.1 must not match 6.10 / 6.11 / 6.12: the surrounding `-` markers anchor kver.
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.1", None),
            Some("android14-6.1-lkm".to_string())
        );
        // No 4.x in this artifact set.
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "4.14", None),
            None
        );
    }

    #[test]
    fn ksu_next_nightly_artifact_selection_picks_plain_arm64_modules_in_any_order() {
        for (branch, kver) in [
            ("android12", "5.10"),
            ("android13", "5.15"),
            ("android14", "6.1"),
            ("android15", "6.6"),
        ] {
            let expected = format!("aarch64-{branch}-{kver}-ksu-lkm");
            let mut artifacts = vec![
                format!("aarch64-{branch}-{kver}-susfs-lkm"),
                format!("x86_64-{branch}-{kver}-ksu-lkm"),
                format!("x86_64-{branch}-{kver}-susfs-lkm"),
                expected.clone(),
            ];
            // Exercise every permutation of the four siblings.
            for a in 0..4 {
                artifacts.swap(0, a);
                for b in 1..4 {
                    artifacts.swap(1, b);
                    for c in 2..4 {
                        artifacts.swap(2, c);
                        for device_branch in [None, Some(branch)] {
                            assert_eq!(
                                select_ksu_nightly_ko_artifact(&artifacts, kver, device_branch),
                                Some(expected.clone()),
                                "{artifacts:?}"
                            );
                        }
                        artifacts.swap(2, c);
                    }
                    artifacts.swap(1, b);
                }
                artifacts.swap(0, a);
            }
        }
    }

    #[test]
    fn ksu_next_nightly_artifact_selection_requires_exact_kernel_version() {
        let artifacts = vec![
            "aarch64-android16-6.12-ksu-lkm".to_string(),
            "aarch64-android16-6.10-ksu-lkm".to_string(),
        ];
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.1", None),
            None
        );
    }

    #[test]
    fn ksu_next_nightly_artifact_selection_rejects_susfs_and_x86_only_modules() {
        for artifact in [
            "aarch64-android14-6.1-susfs-lkm",
            "x86_64-android14-6.1-ksu-lkm",
            // Even a legacy-looking name must not bypass the susfs exclusion.
            "aarch64-android14-6.1_kernelsu.ko-susfs-lkm",
        ] {
            assert_eq!(
                select_ksu_nightly_ko_artifact(&[artifact.to_string()], "6.1", None),
                None
            );
        }
    }

    #[test]
    fn a_kmi_split_by_generation_picks_the_devices_generation() {
        // tiann/KernelSU run 49436539275.
        let artifacts: Vec<String> = [
            "x86_64-android17-6.18-kg5-lkm",
            "aarch64-android16-6.12-lkm",
            "aarch64-android17-6.18-kg6-lkm",
            "aarch64-android17-6.18-kg5-lkm",
            "x86_64-android17-6.18-kg6-lkm",
            "ksuinit-aarch64",
        ]
        .map(String::from)
        .to_vec();
        let pick = |release: &str| {
            let branch = ksu_gki_branch(release);
            select_ksu_nightly_ko_artifact(&artifacts, "6.18", branch.as_deref())
        };
        let kg5 = Some("aarch64-android17-6.18-kg5-lkm".to_string());
        let kg6 = Some("aarch64-android17-6.18-kg6-lkm".to_string());
        assert_eq!(pick("6.18.32-android17-5-g0123456789ab-4k"), kg5);
        assert_eq!(pick("6.18.65-android17-6-gabcdef012345"), kg6);
        // Newest generation not above the device's, else the oldest.
        assert_eq!(pick("6.18.65-android17-7-gabcdef012345"), kg6);
        assert_eq!(pick("6.18.1-android17-0-gabcdef012345"), kg5);
        // Unknown generation, wrong branch: nothing rather than a guess.
        assert_eq!(pick("6.18.65-android17-gabcdef012345"), None);
        assert_eq!(pick("6.18"), None);
        assert_eq!(pick("6.18.65-android16-6-gabcdef012345"), None);
        let listing = format!("{artifacts:?}");
        assert!(kmi_generation_hint(&listing, "6.18", None).contains("KMI generation"));
        assert!(kmi_generation_hint(&listing, "6.18", Some("android17-5")).is_empty());
        assert!(kmi_generation_hint(&listing, "6.12", None).is_empty());
        // The form the GUI keeps yields the same pick.
        let kept = ksu_kernel_summary("6.18.32-android17-5-g0123456789ab-4k").unwrap();
        assert_eq!(kept, "6.18-android17-5");
        assert_eq!(normalize_ksu_kernel_version(&kept).as_deref(), Some("6.18"));
        assert_eq!(pick(&kept), kg5);
        assert_eq!(ksu_kernel_summary("6.18").as_deref(), Some("6.18"));
        // An unsplit KMI ignores the device generation.
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.12", Some("android16-3")),
            Some("aarch64-android16-6.12-lkm".to_string())
        );

        let assets: Vec<(String, String)> = ["kg6", "kg5"]
            .iter()
            .map(|g| (format!("android17-6.18-{g}_kernelsu.ko"), g.to_string()))
            .collect();
        assert_eq!(
            select_ksu_release_ko_asset(&assets, "6.18", Some("android17-5")).map(|a| a.1),
            Some("kg5".to_string())
        );
        assert_eq!(select_ksu_release_ko_asset(&assets, "6.18", None), None);
    }

    #[test]
    fn the_gki_branch_is_read_out_of_the_kernel_release() {
        assert_eq!(
            ksu_gki_branch("5.10.198-android12-9-gabc1234"),
            Some("android12-9".to_string())
        );
        assert_eq!(
            ksu_gki_branch("6.6.30-android15-8-g0123456-ab12345678"),
            Some("android15-8".to_string())
        );
        // No generation after the branch: the branch alone.
        assert_eq!(
            ksu_gki_branch("6.1.0-android14-gabc1234"),
            Some("android14".to_string())
        );
        // Old kernels predate the GKI branch entirely.
        assert_eq!(ksu_gki_branch("4.14.180"), None);
        // A manually typed version carries nothing to read.
        assert_eq!(ksu_gki_branch("5.10"), None);
    }

    #[test]
    fn a_known_branch_picks_its_own_module_at_the_same_kernel_version() {
        // One kernel version, two branches published.
        let artifacts = vec![
            "android13-5.10-lkm".to_string(),
            "android12-5.10-lkm".to_string(),
        ];
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.10", Some("android12")),
            Some("android12-5.10-lkm".to_string())
        );
        // And the other way round, so this is a match rather than a blocklist.
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.10", Some("android13")),
            Some("android13-5.10-lkm".to_string())
        );

        let assets = vec![
            (
                "android13-5.10_kernelsu.ko".to_string(),
                "https://example.invalid/13".to_string(),
            ),
            (
                "android12-5.10_kernelsu.ko".to_string(),
                "https://example.invalid/12".to_string(),
            ),
        ];
        assert_eq!(
            select_ksu_release_ko_asset(&assets, "5.10", Some("android12")).map(|(name, _)| name),
            Some("android12-5.10_kernelsu.ko".to_string())
        );
    }

    #[test]
    fn a_repo_without_the_devices_branch_finds_nothing() {
        // Fail loudly rather than load a module that drops root on the next boot.
        let artifacts = vec!["android13-5.10-lkm".to_string()];
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.10", Some("android12")),
            None
        );
    }

    #[test]
    fn an_unknown_branch_still_refuses_android13_on_5_10() {
        // Manual entry has no branch; android13 on 5.10 stays rejected (the
        // supported 5.10 tablets are the Android 12 GKI).
        let artifacts = vec![
            "android13-5.10-lkm".to_string(),
            "android12-5.10-lkm".to_string(),
        ];
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.10", None),
            Some("android12-5.10-lkm".to_string())
        );
        // The fallback is scoped to 5.10; android13 ships a 5.15 GKI too.
        let artifacts = vec!["android13-5.15-lkm".to_string()];
        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "5.15", None),
            Some("android13-5.15-lkm".to_string())
        );
    }

    #[test]
    fn ksu_artifact_selection_prefers_aarch64_in_live_upstream_order() {
        // Regression fixture from tiann/KernelSU run 33170552380: GitHub listed
        // the matching x86_64 LKM before aarch64 and ksuinit-x86_64 before
        // ksuinit-aarch64.
        let artifacts = vec![
            "x86_64-android14-6.1-lkm".to_string(),
            "aarch64-android14-6.1-lkm".to_string(),
            "ksuinit-x86_64".to_string(),
            "ksuinit-aarch64".to_string(),
        ];

        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.1", None),
            Some("aarch64-android14-6.1-lkm".to_string())
        );
        assert_eq!(
            select_ksuinit_artifact(&artifacts),
            Some("ksuinit-aarch64".to_string())
        );
    }

    #[test]
    fn ksu_artifact_selection_rejects_x86_only_matches() {
        let artifacts = vec![
            "x86_64-android14-6.1-lkm".to_string(),
            "ksuinit-amd64".to_string(),
        ];

        assert_eq!(
            select_ksu_nightly_ko_artifact(&artifacts, "6.1", None),
            None
        );
        assert_eq!(select_ksuinit_artifact(&artifacts), None);
    }

    #[test]
    fn artifact_architecture_classifies_real_release_names() {
        use super::{ArtifactArchitecture as A, artifact_architecture};
        for name in [
            "ksuinit-aarch64",
            "ksuinit-arm64.zip",
            "lkm-aarch64-android12-5.10_kernelsu.ko",
            "lkm-aarch64-android13-5.10_kernelsu.ko",
            "lkm-arm64-android14-6.1_kernelsu.ko",
        ] {
            assert!(artifact_architecture(name) == A::Aarch64, "{name}");
        }
        for name in [
            "ksuinit-arm",
            "ksuinit-riscv64",
            "ksuinit-x86_64",
            "ksuinit-armv7",
            "ksuinit-armeabi-v7a",
            "ksuinit-armhf",
            "lkm-arm-android14-6.1_kernelsu.ko",
            "lkm_arm_android14-6.1_kernelsu.ko",
            "lkm-x86_64-android14-6.1_kernelsu.ko",
        ] {
            assert!(artifact_architecture(name) == A::Rejected, "{name}");
        }
        assert!(artifact_architecture("android14-5.15_kernelsu.ko") == A::Unmarked);
        assert!(artifact_architecture("ksuinit") == A::Unmarked);
    }

    #[test]
    fn ksuinit_selection_skips_32bit_and_riscv() {
        let artifacts = vec![
            "ksuinit-arm".to_string(),
            "ksuinit-riscv64".to_string(),
            "ksuinit-x86_64".to_string(),
            "ksuinit-aarch64".to_string(),
        ];
        assert_eq!(
            select_ksuinit_artifact(&artifacts),
            Some("ksuinit-aarch64".to_string())
        );
        assert_eq!(
            select_ksuinit_artifact(&artifacts[..3]),
            None,
            "no arm64 ksuinit must be a hard miss"
        );
    }

    #[test]
    fn ksu_release_asset_selection_is_arch_safe_in_any_order() {
        let asset = |name: &str| (name.to_string(), format!("https://example.invalid/{name}"));
        let x86_first = vec![
            asset("lkm-x86_64-android12-5.10_kernelsu.ko"),
            asset("lkm-aarch64-android12-5.10_kernelsu.ko"),
        ];
        assert_eq!(
            select_ksu_release_ko_asset(&x86_first, "5.10", Some("android12"))
                .map(|(name, _)| name),
            Some("lkm-aarch64-android12-5.10_kernelsu.ko".to_string())
        );
        let x86_only = vec![asset("lkm-x86_64-android12-5.10_kernelsu.ko")];
        assert!(select_ksu_release_ko_asset(&x86_only, "5.10", Some("android12")).is_none());
    }

    fn elf_header(machine: u16, kind: u16) -> [u8; 64] {
        let mut h = [0u8; 64];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = 1;
        h[16..18].copy_from_slice(&kind.to_le_bytes());
        h[18..20].copy_from_slice(&machine.to_le_bytes());
        h
    }

    #[test]
    fn validate_arm64_elf_checks_machine_and_kind() {
        use super::validate_arm64_elf;
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let arm_ko = write("arm.ko", &elf_header(183, 1));
        let x86_ko = write("x86.ko", &elf_header(62, 1));
        let arm_exec = write("init", &elf_header(183, 3));
        let short = write("short", b"\x7fELF");
        assert!(validate_arm64_elf(&arm_ko, true).is_ok());
        assert!(validate_arm64_elf(&x86_ko, true).is_err());
        assert!(validate_arm64_elf(&arm_ko, false).is_err());
        assert!(validate_arm64_elf(&arm_exec, false).is_ok());
        assert!(validate_arm64_elf(&arm_exec, true).is_err());
        let err = validate_arm64_elf(&short, true).unwrap_err().to_string();
        assert!(err.contains("Expected an arm64 ELF module"), "{err}");
    }

    #[test]
    fn stable_lkm_exhausted_error_names_both_sources_and_match() {
        let error =
            stable_lkm_sources_exhausted("v3.3.0", "6.1", "no matching artifact").to_string();

        assert!(error.contains("both release assets and workflow artifacts"));
        assert!(error.contains("v3.3.0"));
        assert!(error.contains("6.1"));
        assert!(error.contains("90 days"));
    }

    fn tag_artifacts(names: &[&str]) -> Vec<WorkflowArtifact> {
        names
            .iter()
            .map(|name| WorkflowArtifact {
                id: 1,
                name: (*name).to_string(),
                digest: None,
                expired: false,
                created_at: String::new(),
                expires_at: String::new(),
            })
            .collect()
    }

    #[test]
    fn successful_tag_payload_in_later_workflow_wins_before_any_failed_run() {
        let mut requests = Vec::new();
        let selected = select_tag_payload_run(
            &["release.yml", "build-manager.yml"],
            |workflow, conclusion| {
                requests.push((workflow.to_string(), conclusion));
                assert_eq!(conclusion, TagRunConclusion::Success);
                Ok(if workflow == "release.yml" {
                    vec![1]
                } else {
                    vec![2]
                })
            },
            |run_id| {
                Ok(if run_id == 1 {
                    tag_artifacts(&["ksuinit-aarch64"])
                } else {
                    tag_artifacts(&["aarch64-android14-6.1-lkm", "ksuinit-aarch64"])
                })
            },
            |names| tag_run_supplies(names, "6.1", Some("android14"), true, true),
        )
        .unwrap();
        assert_eq!(selected.run_id, 2);
        assert_eq!(selected.workflow, "build-manager.yml");
        assert_eq!(selected.conclusion, TagRunConclusion::Success);
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn failed_tag_payload_is_used_only_after_all_successful_workflows_are_exhausted() {
        let mut requests = Vec::new();
        let selected = select_tag_payload_run(
            &["release.yml", "build-manager.yml"],
            |workflow, conclusion| {
                requests.push((workflow.to_string(), conclusion));
                Ok(match conclusion {
                    TagRunConclusion::Success => vec![1],
                    TagRunConclusion::Failure => vec![3],
                })
            },
            |run_id| {
                Ok(if run_id == 1 {
                    tag_artifacts(&["ksuinit-aarch64"])
                } else {
                    tag_artifacts(&["aarch64-android14-6.1-lkm", "ksuinit-aarch64"])
                })
            },
            |names| tag_run_supplies(names, "6.1", Some("android14"), true, true),
        )
        .unwrap();
        assert_eq!(selected.run_id, 3);
        assert_eq!(selected.workflow, "release.yml");
        assert_eq!(selected.conclusion, TagRunConclusion::Failure);
        assert_eq!(
            requests,
            [
                ("release.yml".to_string(), TagRunConclusion::Success),
                ("build-manager.yml".to_string(), TagRunConclusion::Success),
                ("release.yml".to_string(), TagRunConclusion::Failure),
            ]
        );
    }

    #[test]
    fn failed_tag_run_without_required_lkm_is_skipped() {
        let mut loaded_runs = Vec::new();
        let selected = select_tag_payload_run(
            &["release.yml", "build-manager.yml"],
            |workflow, conclusion| match conclusion {
                TagRunConclusion::Success => Ok(Vec::new()),
                TagRunConclusion::Failure => {
                    assert_eq!(workflow, "release.yml");
                    Ok(vec![10, 9])
                }
            },
            |run_id| {
                loaded_runs.push(run_id);
                Ok(if run_id == 10 {
                    tag_artifacts(&["ksuinit-aarch64"])
                } else {
                    tag_artifacts(&["aarch64-android14-6.1-lkm", "ksuinit-aarch64"])
                })
            },
            |names| tag_run_supplies(names, "6.1", Some("android14"), true, true),
        )
        .unwrap();
        assert_eq!(selected.run_id, 9);
        assert_eq!(selected.conclusion, TagRunConclusion::Failure);
        assert_eq!(loaded_runs, [10, 9]);
    }

    #[test]
    fn exhausted_tag_payload_details_include_successful_and_failed_attempts() {
        let error = select_tag_payload_run(
            &["release.yml"],
            |_, conclusion| {
                Ok(match conclusion {
                    TagRunConclusion::Success => Vec::new(),
                    TagRunConclusion::Failure => vec![38704356559],
                })
            },
            |_| Ok(tag_artifacts(&["ksuinit-aarch64"])),
            |names| tag_run_supplies(names, "6.1", Some("android14"), true, true),
        )
        .unwrap_err();
        assert!(error.contains("release.yml: no successful run"));
        assert!(error.contains("release.yml failed run 38704356559:"));
    }

    #[test]
    fn tag_runs_are_chosen_by_the_payload_they_carry() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // BakaSU v4.2.0-rc3 (released as ReSukiSU): the Lints Check run for the
        // tag has no artifacts; the build run carries the module and ksuinit.
        let lint = names(&[]);
        let build = names(&[
            "ksud-aarch64-linux-android",
            "x86_64-android14-6.1-lkm",
            "ksuinit-x86_64",
            "aarch64-android14-6.1-lkm",
            "Manager-release",
            "ksuinit-aarch64",
        ]);
        assert!(!tag_run_supplies(
            &lint,
            "6.1",
            Some("android14"),
            true,
            true
        ));
        assert!(!tag_run_supplies(
            &lint,
            "6.1",
            Some("android14"),
            false,
            true
        ));
        assert!(tag_run_supplies(
            &build,
            "6.1",
            Some("android14"),
            true,
            true
        ));
        // A run with the module but no arm64 ksuinit cannot finish the stage.
        let module_only = names(&["aarch64-android14-6.1-lkm", "ksuinit-x86_64"]);
        assert!(!tag_run_supplies(
            &module_only,
            "6.1",
            Some("android14"),
            true,
            true
        ));
        assert!(tag_run_supplies(
            &module_only,
            "6.1",
            Some("android14"),
            true,
            false
        ));
        // Only ksuinit is missing when the release ships the module itself.
        let init_only = names(&["ksuinit-aarch64"]);
        assert!(tag_run_supplies(
            &init_only,
            "6.1",
            Some("android14"),
            false,
            true
        ));
        assert!(!tag_run_supplies(
            &init_only,
            "6.1",
            Some("android14"),
            true,
            true
        ));
    }

    #[test]
    fn every_ksu_provider_resolves_tags_from_its_release_workflow_first() {
        for provider in [
            RootProvider::KernelSU,
            RootProvider::KernelSUNext,
            RootProvider::BakaSU,
        ] {
            let workflows = crate::root_pipeline::provider_release_workflows(provider);
            assert_eq!(workflows.first(), Some(&"release.yml"), "{provider:?}");
            // The nightly workflow stays a fallback, never the only source.
            let (nightly, _) = crate::root_pipeline::provider_workflow(provider).unwrap();
            assert!(workflows.contains(&nightly), "{provider:?}");
        }
        for provider in [
            RootProvider::Magisk,
            RootProvider::APatch,
            RootProvider::Skroot,
        ] {
            assert!(crate::root_pipeline::provider_release_workflows(provider).is_empty());
        }
    }

    #[test]
    fn skroot_manager_asset_selection_picks_lite_not_pro() {
        let assets = vec![
            (
                "SKRoot_Pro.2026-6-1.apk".to_string(),
                "https://example.invalid/pro.apk".to_string(),
            ),
            (
                "notes.txt".to_string(),
                "https://example.invalid/notes.txt".to_string(),
            ),
            (
                "SKRoot_Lite.2026-6-1.apk".to_string(),
                "https://example.invalid/lite.apk".to_string(),
            ),
        ];

        let picked = select_skroot_manager_asset(&assets).expect("lite asset");
        assert_eq!(picked.0, "SKRoot_Lite.2026-6-1.apk");

        let pro_only = vec![(
            "SKRoot_Pro.2026-6-1.apk".to_string(),
            "https://example.invalid/pro.apk".to_string(),
        )];
        assert!(select_skroot_manager_asset(&pro_only).is_none());
    }

    /// Network probe of every KSU-family provider's manager-APK fetch (Stable and
    /// Nightly auto), each in its own tempdir. Passes when the fetch returns
    /// `Ok` and `manager.apk` exists and is non-empty. Run manually:
    ///
    ///     cargo test -p ltbox-patch --lib -- --ignored --nocapture lkm_manager_download_smoke
    #[test]
    #[ignore = "hits GitHub releases + nightly.link; run manually"]
    fn lkm_manager_download_smoke() {
        let providers: &[(RootProvider, &str)] = &[
            (RootProvider::KernelSU, "tiann/KernelSU"),
            (RootProvider::KernelSUNext, "KernelSU-Next/KernelSU-Next"),
            (RootProvider::BakaSU, "Baka-SU/BakaSU"),
        ];

        let mut report: Vec<(String, String)> = Vec::new();

        for (provider, repo) in providers.iter().copied() {
            let stable_label = format!("{repo} stable");
            {
                let tmp = tempfile::tempdir().expect("tempdir");
                let manager_apk = tmp.path().join("manager.apk");
                let result =
                    download_ksu_manager_apk_release(provider, None, tmp.path(), &manager_apk);
                let outcome = match result {
                    Ok(tag) => match (
                        manager_apk.exists(),
                        std::fs::metadata(&manager_apk)
                            .map(|m| m.len())
                            .unwrap_or(0),
                    ) {
                        (true, n) if n > 0 => format!("OK tag={tag} size={n}"),
                        (true, _) => "FAIL: manager.apk empty".to_string(),
                        (false, _) => "FAIL: manager.apk missing".to_string(),
                    },
                    Err(e) => format!("FAIL: {e}"),
                };
                eprintln!("[{stable_label}] {outcome}");
                report.push((stable_label, outcome));
            }

            let nightly_label = format!("{repo} nightly");
            let tmp = tempfile::tempdir().expect("tempdir");
            let manager_apk = tmp.path().join("manager.apk");
            let result = download_ksu_manager_apk_nightly(provider, None, tmp.path(), &manager_apk);
            let outcome = match result {
                Ok(run_id) => match (
                    manager_apk.exists(),
                    std::fs::metadata(&manager_apk)
                        .map(|m| m.len())
                        .unwrap_or(0),
                ) {
                    (true, n) if n > 0 => format!("OK run={run_id} size={n}"),
                    (true, _) => "FAIL: manager.apk empty".to_string(),
                    (false, _) => "FAIL: manager.apk missing".to_string(),
                },
                Err(e) => format!("FAIL: {e}"),
            };
            eprintln!("[{nightly_label}] {outcome}");
            report.push((nightly_label, outcome));
        }

        eprintln!("\n=== LKM manager-APK download report ===");
        for (label, outcome) in &report {
            eprintln!("  {label}: {outcome}");
        }
        eprintln!();

        let failures: Vec<&(String, String)> = report
            .iter()
            .filter(|(_, o)| o.starts_with("FAIL"))
            .collect();
        assert!(
            failures.is_empty(),
            "{} provider/channel combinations failed: {:#?}",
            failures.len(),
            failures
        );
    }

    /// Network probe of `download_ksu_payload` (`.ko` + `ksuinit`) against kernel
    /// `6.6` for every KSU-family provider that ships release artifacts.
    ///
    ///     cargo test -p ltbox-patch --lib -- --ignored --nocapture lkm_payload_download_smoke
    #[test]
    #[ignore = "hits GitHub releases + nightly.link; run manually"]
    fn lkm_payload_download_smoke() {
        const KVER: &str = "6.6";
        let providers: &[(RootProvider, &str)] = &[
            (RootProvider::KernelSU, "tiann/KernelSU"),
            (RootProvider::KernelSUNext, "KernelSU-Next/KernelSU-Next"),
        ];

        let mut report: Vec<(String, String)> = Vec::new();

        for (provider, repo) in providers.iter().copied() {
            let label = format!("{repo} payload k{KVER}");
            let tmp = tempfile::tempdir().expect("tempdir");
            let result = download_ksu_payload(provider, Some(KVER), None, tmp.path());
            let outcome = match result {
                Ok(()) => {
                    let ko = tmp.path().join("kernelsu.ko");
                    let init = tmp.path().join("init");
                    let ko_n = std::fs::metadata(&ko).map(|m| m.len()).unwrap_or(0);
                    let init_n = std::fs::metadata(&init).map(|m| m.len()).unwrap_or(0);
                    if ko.exists() && ko_n > 0 && init.exists() && init_n > 0 {
                        format!("OK ko={ko_n} init={init_n}")
                    } else {
                        format!(
                            "FAIL: ko_exists={} ko_size={} init_exists={} init_size={}",
                            ko.exists(),
                            ko_n,
                            init.exists(),
                            init_n
                        )
                    }
                }
                Err(e) => format!("FAIL: {e}"),
            };
            eprintln!("[{label}] {outcome}");
            report.push((label, outcome));
        }

        eprintln!("\n=== LKM payload download report ===");
        for (label, outcome) in &report {
            eprintln!("  {label}: {outcome}");
        }
        eprintln!();

        let failures: Vec<&(String, String)> = report
            .iter()
            .filter(|(_, o)| o.starts_with("FAIL"))
            .collect();
        assert!(
            failures.is_empty(),
            "{} provider payloads failed: {:#?}",
            failures.len(),
            failures
        );
    }

    /// Nightly counterpart of `lkm_payload_download_smoke`, using
    /// `download_ksu_payload_nightly`.
    ///
    ///     cargo test -p ltbox-patch --lib -- --ignored --nocapture lkm_payload_nightly_download_smoke
    #[test]
    #[ignore = "hits GitHub releases + nightly.link; run manually"]
    fn lkm_payload_nightly_download_smoke() {
        const KVER: &str = "6.6";
        let providers: &[(RootProvider, &str)] = &[
            (RootProvider::KernelSU, "tiann/KernelSU"),
            (RootProvider::KernelSUNext, "KernelSU-Next/KernelSU-Next"),
            (RootProvider::BakaSU, "Baka-SU/BakaSU"),
        ];

        let mut report: Vec<(String, String)> = Vec::new();

        for (provider, repo) in providers.iter().copied() {
            let label = format!("{repo} nightly payload k{KVER}");
            let tmp = tempfile::tempdir().expect("tempdir");
            let result = download_ksu_payload_nightly(provider, Some(KVER), None, None, tmp.path());
            let outcome = match result {
                Ok(run_id) => {
                    let ko = tmp.path().join("kernelsu.ko");
                    let init = tmp.path().join("init");
                    let ko_n = std::fs::metadata(&ko).map(|m| m.len()).unwrap_or(0);
                    let init_n = std::fs::metadata(&init).map(|m| m.len()).unwrap_or(0);
                    if ko.exists() && ko_n > 0 && init.exists() && init_n > 0 {
                        format!("OK run={run_id} ko={ko_n} init={init_n}")
                    } else {
                        format!(
                            "FAIL: ko_exists={} ko_size={} init_exists={} init_size={}",
                            ko.exists(),
                            ko_n,
                            init.exists(),
                            init_n
                        )
                    }
                }
                Err(e) => format!("FAIL: {e}"),
            };
            eprintln!("[{label}] {outcome}");
            report.push((label, outcome));
        }

        eprintln!("\n=== LKM nightly payload download report ===");
        for (label, outcome) in &report {
            eprintln!("  {label}: {outcome}");
        }
        eprintln!();

        let failures: Vec<&(String, String)> = report
            .iter()
            .filter(|(_, o)| o.starts_with("FAIL"))
            .collect();
        assert!(
            failures.is_empty(),
            "{} nightly payloads failed: {:#?}",
            failures.len(),
            failures
        );
    }
}
