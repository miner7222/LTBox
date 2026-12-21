//! Root worker: build patched root artifacts (Magisk / KernelSU
//! / APatch / SKRoot Lite / GKI), flash them over EDL, and stage the manager APK.

use crate::backup::{create_backup_dir, write_backup_manifest};
use crate::{
    ConnectionStatus, Family, LiveLabels, PhaseReporter, Provider, RootMode, VerChoice,
    fingerprint_token_match, install_root_manager_apk, open_edl_session, prepare_canoe_efisp,
    stage_manager_apk_for_manual_install, transition_to_edl_for_slot,
    wait_and_install_root_manager_apk,
};
use ltbox_core::{i18n::tr, live, live_tr, tr_args};

/// Completion data kept off the operation log. Do not derive `Debug`: this can
/// carry the SKRoot key shown only in the dedicated result area.
#[derive(Clone)]
pub(crate) struct RootWorkerResult {
    pub(crate) skroot_root_key: Option<String>,
    /// The run logged `log_root_manager_app_flash_warning`; the result screen
    /// repeats it as a banner.
    pub(crate) manager_flash_warning: bool,
}

impl std::fmt::Debug for RootWorkerResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootWorkerResult")
            .field(
                "skroot_root_key",
                &self.skroot_root_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("manager_flash_warning", &self.manager_flash_warning)
            .finish()
    }
}

fn save_skroot_key(path: &std::path::Path, key: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(key.as_bytes())?;
    file.sync_all()
}

fn resolve_root_model<'a>(
    detected: &'a str,
    fingerprint: Option<&str>,
    skip: bool,
) -> Result<&'a str, String> {
    use ltbox_core::model::{fingerprint_models, known_model};
    if skip {
        return Ok(detected);
    }
    if let Some(model) =
        known_model(detected).or_else(|| fingerprint.and_then(|fp| fingerprint_models(fp).next()))
    {
        return Ok(model);
    }
    match fingerprint {
        Some(fp) => Err(tr_args!(
            "live_rescue_model_mismatch_abort",
            device = detected,
            fingerprint = fp
        )),
        None => Err(tr_args!(
            "err_root_image_fingerprint_missing",
            image = "boot.img"
        )),
    }
}

fn fingerprint_matches_detected_model(fingerprint: &str, device_model: &str) -> bool {
    fingerprint_token_match(fingerprint, device_model)
}

/// What the dumped root image's fingerprint settles for the rest of the run.
#[derive(Debug, PartialEq, Eq)]
struct DumpedRootImage {
    /// Rooting takes the GBL route.
    uses_gbl: bool,
    /// The fingerprint named no known model, so the run continues as this
    /// detected model. `None` when the fingerprint identified the image.
    unidentified_as: Option<&'static str>,
}

/// Decide whether the image dumped from the device may be rooted, and by which
/// route. A fingerprint naming a known model is checked against the support
/// table and the detected model as always. One naming no known model cannot
/// contradict the device, so a known detected model's profile decides instead;
/// with no known detected model it is rejected as a mismatch.
fn check_dumped_root_image(
    fingerprint: &str,
    device_model: &str,
    is_gki_route: bool,
    skip_model_check: bool,
) -> Result<DumpedRootImage, String> {
    use ltbox_core::model::{
        capabilities, fingerprint_capabilities, fingerprint_model_lacking,
        fingerprint_names_known_model, known_model,
    };
    if !fingerprint_names_known_model(fingerprint) {
        let Some(model) = known_model(device_model) else {
            if skip_model_check {
                // Nothing names a model: the generic profile, not an abort.
                return Ok(DumpedRootImage {
                    uses_gbl: capabilities(device_model).root_uses_gbl,
                    unidentified_as: None,
                });
            }
            return Err(tr_args!(
                "live_rescue_model_mismatch_abort",
                device = device_model,
                fingerprint = fingerprint
            ));
        };
        let profile = capabilities(model);
        if !profile.root || (is_gki_route && !profile.gki_root) {
            return Err(tr_args!("model_unsupported", model = device_model));
        }
        return Ok(DumpedRootImage {
            uses_gbl: profile.root_uses_gbl,
            unidentified_as: Some(model),
        });
    }
    if let Some(model) = fingerprint_model_lacking(fingerprint, |capabilities| capabilities.root) {
        return Err(tr_args!("model_unsupported", model = model));
    }
    if is_gki_route && fingerprint_capabilities(fingerprint).any(|c| !c.gki_root) {
        return Err(tr_args!("model_unsupported", model = device_model));
    }
    if !skip_model_check && !fingerprint_matches_detected_model(fingerprint, device_model) {
        return Err(tr_args!(
            "live_rescue_model_mismatch_abort",
            device = device_model,
            fingerprint = fingerprint
        ));
    }
    Ok(DumpedRootImage {
        uses_gbl: fingerprint_capabilities(fingerprint).any(|c| c.root_uses_gbl),
        unidentified_as: None,
    })
}

/// The provider/version pair the pipeline runs with.
///
/// Three routes reach the confirm step without the user ever seeing a version
/// card, so none of them may demand one:
///
/// * **GKI** — the AnyKernel3 zip is the whole input.
/// * **SKRoot** — always the latest Lite release.
/// * **Magisk forks** — the wizard puts an APK picker where the version step
///   would be, and the pipeline ignores the channel for this provider anyway
///   (`provider_repo` has no slug for it and nightly resolution returns early).
///
/// The first two substitute `Magisk` to pick magiskboot as the unpack/repack
/// backend. Forks keep their own provider, and keep whatever channel happened
/// to be selected before the user switched to them.
fn resolve_provider_version(
    is_gki_route: bool,
    is_skroot_route: bool,
    provider: Option<Provider>,
    version: Option<VerChoice>,
) -> Result<(Provider, VerChoice), String> {
    if is_gki_route || is_skroot_route {
        return Ok((Provider::Magisk, VerChoice::Stable));
    }
    let provider = provider.ok_or_else(|| tr("err_root_provider_missing"))?;
    let version = if matches!(provider, Provider::MagiskForks | Provider::KernelSULocal) {
        version.unwrap_or(VerChoice::Stable)
    } else {
        version.ok_or_else(|| tr("err_root_version_missing"))?
    };
    Ok((provider, version))
}

/// What the wizard collected for one root run. Everything the worker needs
/// from the UI thread, captured before the device leaves ADB.
#[derive(Default)]
pub(crate) struct RootRequest {
    pub(crate) family: Option<Family>,
    pub(crate) mode: Option<RootMode>,
    pub(crate) provider: Option<Provider>,
    pub(crate) version: Option<VerChoice>,
    pub(crate) file_path: Option<String>,
    pub(crate) local_ksu: Option<ltbox_patch::root_pipeline::LocalKsuFiles>,
    pub(crate) gui_kernel_version: Option<String>,
    pub(crate) device_model: String,
    pub(crate) conn: ConnectionStatus,
    /// The picked EDL loader file.
    pub(crate) fw_folder: Option<String>,
    /// APatch-only; empty elsewhere.
    pub(crate) kpm_paths: Vec<std::path::PathBuf>,
    pub(crate) nightly_run_id: Option<u64>,
    pub(crate) release_tag: Option<String>,
}

fn magisk_preflight(
    mounts: &str,
    state: &str,
    kind: &str,
    metadata: &str,
) -> Option<(&'static str, Option<String>)> {
    if mounts.is_empty() {
        return None;
    }
    let encryption = ltbox_patch::magisk::derive_encrypt_type(state, kind, metadata);
    let device = ltbox_patch::magisk::resolve_preinit_device(mounts, encryption);
    Some((encryption, device))
}

fn probe_magisk_preinit() -> String {
    let result = ltbox_device::adb::AdbManager::new_if_connected().and_then(|mut adb| {
        magisk_preflight(
            &adb.shell("cat /proc/self/mountinfo").unwrap_or_default(),
            &adb.shell("getprop ro.crypto.state").unwrap_or_default(),
            &adb.shell("getprop ro.crypto.type").unwrap_or_default(),
            &adb.shell("getprop ro.crypto.metadata.enabled")
                .unwrap_or_default(),
        )
    });
    let Some((encrypt_type, device)) = result else {
        live_tr!("Magisk", "log_magisk_preinit_adb_unavailable");
        return String::new();
    };
    live_tr!(
        "Magisk",
        "log_magisk_crypto_state",
        encrypt_type = encrypt_type
    );
    if let Some(name) = device {
        live_tr!("Magisk", "log_magisk_preinit_resolved", name = name);
        name
    } else {
        live_tr!("Magisk", "log_magisk_preinit_none");
        String::new()
    }
}

pub(crate) fn root_worker(
    request: RootRequest,
    ll: LiveLabels,
    phases: PhaseReporter,
) -> Result<RootWorkerResult, String> {
    let RootRequest {
        family,
        mode,
        provider,
        version,
        file_path,
        local_ksu,
        gui_kernel_version,
        device_model,
        conn,
        fw_folder,
        kpm_paths,
        nightly_run_id,
        release_tag,
    } = request;
    if !ltbox_core::model::capabilities(&device_model).root {
        return Err(tr_args!("model_unsupported", model = device_model.as_str()));
    }
    if provider == Some(Provider::KernelSULocal) {
        local_ksu
            .as_ref()
            .ok_or_else(|| tr("err_root_provider_missing"))?
            .validate()
            .map_err(|e| tr_args!("err_root_payload_failed", error = e))?;
    }
    let skip_adb = conn.skip_adb();

    // GKI route: the AnyKernel3 zip is the full input; no provider / version / GitHub fetch.
    let is_gki_route = mode == Some(RootMode::Gki);
    if is_gki_route && !ltbox_core::model::capabilities(&device_model).gki_root {
        return Err(tr_args!("model_unsupported", model = device_model.as_str()));
    }
    let family = family.ok_or_else(|| tr("err_root_family_missing"))?;
    let is_skroot_route = family == Family::Skroot;
    let (provider, version) =
        resolve_provider_version(is_gki_route, is_skroot_route, provider, version)?;

    use ltbox_patch::root_pipeline::{
        RootFamily, RootImageTarget, RootPipelineConfig, RootProvider, RootVersion,
        build_patched_artifacts, resolve_root_image_target, root_run_rebuilds_vbmeta,
        stage_root_manager_apk, stage_root_payload,
    };

    let pipe_family = match family {
        Family::Magisk => RootFamily::Magisk,
        Family::KernelSU => RootFamily::KernelSU,
        Family::APatch => RootFamily::APatch,
        Family::Skroot => RootFamily::Skroot,
    };
    let pipe_provider = if is_skroot_route {
        RootProvider::Skroot
    } else {
        match provider {
            Provider::Magisk => RootProvider::Magisk,
            Provider::MagiskForks => RootProvider::MagiskFork,
            Provider::KernelSULocal => RootProvider::KernelSULocal,
            Provider::KernelSU => RootProvider::KernelSU,
            Provider::KernelSUNext => RootProvider::KernelSUNext,
            Provider::BakaSU => RootProvider::BakaSU,
            Provider::APatch => RootProvider::APatch,
        }
    };
    let pipe_version = match version {
        VerChoice::Stable => RootVersion::Stable,
        VerChoice::Nightly => RootVersion::Nightly,
    };
    let file_path_buf: Option<std::path::PathBuf> =
        file_path.as_ref().map(std::path::PathBuf::from);
    let skip_model_check = ltbox_core::model::skip_model_check();
    let detected = if skip_model_check {
        Some(device_model.as_str())
    } else {
        ltbox_core::model::known_model(&device_model)
    };
    // Staging is target-independent. For an unidentified device, boot is
    // the identity probe: init_boot may not exist on a boot-ramdisk device.
    let first_image = detected.map_or(RootImageTarget::Boot, |model| {
        resolve_root_image_target(pipe_family, is_gki_route, model)
    });

    let loader_path = fw_folder.ok_or_else(|| tr("err_root_loader_not_selected"))?;
    let loader = std::path::PathBuf::from(&loader_path);
    if !loader.is_file() {
        return Err(tr_args!("err_root_loader_missing", path = loader.display()));
    }
    // Accept single-blob loaders (`.melf` / `.mbn` / `.elf`), the `.xml` multi-image manifest, or its
    // encrypted `.x` form (decrypted in `EdlSession::open`). The filename is free-form.
    let loader_ok = loader
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            let l = e.to_ascii_lowercase();
            l == "melf" || l == "mbn" || l == "elf" || l == "xml"
        })
        || ltbox_core::sahara_xml::is_encrypted_manifest_filename(&loader);
    if !loader_ok {
        return Err(tr_args!(
            "err_root_loader_invalid_ext",
            path = loader.display()
        ));
    }
    // Signing key: the pipeline resolves it via KEY_MAP + `public_key_sha1` (PEMs are
    // `include_str!`'d in avbtool-rs); no on-disk key is consulted here.
    live_tr!(
        "Root",
        "log_root_loader",
        path = loader.display().to_string()
    );

    let base = ltbox_core::app_paths::work_dir_for("root");
    let work_dir = base.join("work");
    let output_dir = base.join("out");
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| tr_args!("err_root_work_dir_failed", error = e))?;
    std::fs::create_dir_all(&output_dir)
        .map_err(|e| tr_args!("err_root_output_dir_failed", error = e))?;

    // Phase 1/8 — Inspect the device, slot, and kernel. Front-loaded so the user sees progress
    // before the long manager-APK / payload download.
    live!("[Root] {}", phases.marker(1));
    // After every input check, before the EDL transition takes ADB offline.
    let preinit_device = if family == Family::Magisk
        && matches!(conn, ConnectionStatus::Adb | ConnectionStatus::AdbRecovery)
    {
        probe_magisk_preinit()
    } else {
        String::new()
    };
    // Slot detection must succeed: root flashes the resolved target + vbmeta_<slot>, and defaulting
    // to `_a` would write the wrong slot on a `_b` device. Poll ADB + Fastboot up to 30 s; on failure
    // the helper's diagnostic names the transport that last failed and what to do.
    let observation =
        ltbox_device::controller::poll_active_slot_observed(std::time::Duration::from_secs(30))
            .map_err(|e| e.to_string())?;
    // The kernel version probe (KSU LKM) needs an ADB shell and runs only when ADB is usable, so
    // the Fastboot-resolved-slot path doesn't wait 30 s for a shell that won't come.
    let mut kernel_version: Option<String> = gui_kernel_version.clone();
    // ADB supplies this; a manually typed version carries it only when it is the full release
    // (`6.18.32-android17-5`), which a KMI split by generation requires.
    let mut kernel_gki_branch: Option<String> = gui_kernel_version
        .as_deref()
        .and_then(ltbox_patch::root_pipeline::ksu_gki_branch);
    let mut adb_ready_at_start = false;
    if !skip_adb && let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
        adb_ready_at_start = true;
        if mode == Some(RootMode::Lkm) && local_ksu.is_none() {
            if let Ok(Some(kv)) = adb.get_kernel_version() {
                let normalized = ltbox_patch::root_pipeline::normalize_ksu_kernel_version(&kv);
                live_tr!(
                    "ADB",
                    "live_adb_kernel_version",
                    version = normalized.as_deref().unwrap_or(&kv)
                );
                if let Some(kv) = normalized {
                    kernel_version = Some(kv);
                }
                kernel_gki_branch = ltbox_patch::root_pipeline::ksu_gki_branch(&kv);
                if let Some(branch) = &kernel_gki_branch {
                    live_tr!("ADB", "live_adb_kernel_branch", branch = branch);
                }
            } else {
                live!("[ADB] {}", ll.adb_no_kver);
            }
        }
    }
    if mode == Some(RootMode::Lkm) && local_ksu.is_none() && kernel_version.is_none() {
        return Err(tr("err_ksu_lkm_kernel_version_required"));
    }

    let slot_suffix = observation.slot.suffix();
    let mut manager_cfg = RootPipelineConfig {
        local_ksu,
        family: pipe_family,
        provider: pipe_provider,
        version: pipe_version,
        root_image_target: first_image,
        rebuild_vbmeta: false,
        vbmeta_owner: None,
        work_dir: work_dir.clone(),
        output_dir: output_dir.clone(),
        loader: loader.clone(),
        slot_suffix: slot_suffix.to_owned(),
        preinit_device,
        kernel_version: kernel_version.clone(),
        kernel_gki_branch: kernel_gki_branch.clone(),
        gki_kernel_zip: if is_gki_route {
            file_path_buf.clone()
        } else {
            None
        },
        gki_mode: is_gki_route,
        kpm_paths: kpm_paths.clone(),
        // APatch defaults to signature/UID authorization without a preset key.
        superkey: String::new(),
        magisk_forks_apk: if matches!(pipe_provider, RootProvider::MagiskFork) {
            file_path_buf.clone()
        } else {
            None
        },
        nightly_run_id,
        release_tag,
    };
    // Phase 2/8 — Resolve and download root files before EDL.
    live!("[Root] {}", phases.marker(2));
    if pipe_version == RootVersion::Nightly
        && nightly_run_id.is_none()
        && !is_gki_route
        && !matches!(
            pipe_provider,
            RootProvider::MagiskFork | RootProvider::KernelSULocal
        )
    {
        return Err(tr_args!(
            "err_root_nightly_run_failed",
            error = tr("nightly_manual_invalid")
        ));
    }
    let mut manager_apk = stage_root_manager_apk(&manager_cfg)
        .map_err(|e| tr_args!("err_root_manager_apk_failed", error = e))?;
    stage_root_payload(&manager_cfg).map_err(|e| tr_args!("err_root_payload_failed", error = e))?;
    // Manager install is non-fatal; keep the path for the post-run manual-install reminder (the
    // on-device /sdcard copy if the push fallback worked, else the local staged file).
    // `keep_staging` keeps the work dir only in the latter case, the user's last resort.
    let mut manager_install_failed_path: Option<std::path::PathBuf> = None;
    let mut skroot_root_key = None;
    let mut manager_flash_warning = false;
    let mut keep_staging = false;
    let manager_installed_pre_edl = if adb_ready_at_start && detected.is_some() {
        if let Some(path) = manager_apk.as_ref() {
            phases.mark_writes_started();
            match install_root_manager_apk(path) {
                Ok(()) => true,
                Err(e) => {
                    live_tr!(
                        "Root",
                        "log_root_manager_apk_install_failed_manual",
                        error = e
                    );
                    let (reminder, keep) = stage_manager_apk_for_manual_install(path);
                    manager_install_failed_path = Some(reminder);
                    keep_staging |= keep;
                    false
                }
            }
        } else {
            false
        }
    } else {
        false
    };

    // Track whether Phase 6 has started any partition write. A pre-write failure still attempts an
    // EDL -> system reset; once a write began, stay in EDL rather than reboot into a half-written
    // AVB image set.
    let mut writes_started = false;
    // A failed slot check leaves Android running. Only attempt EDL
    // recovery once the transition has succeeded.
    live!("[Root] {}", phases.marker(3));
    let expected = transition_to_edl_for_slot(conn, observation)
        .inspect_err(|_| crate::reset_if_in_edl(&loader))?;
    let device_phase_result: std::result::Result<(), String> =
        (|| -> std::result::Result<(), String> {
            live!("[Root] {}", phases.marker(4));
            let mut session = open_edl_session(&loader)?;
            crate::verify_edl_slot(expected, || session.active_slot_suffix())?;
            let mut dump_image = |target: RootImageTarget| -> Result<_, String> {
                let base_name = target.partition_base();
                let label = format!("{base_name}{slot_suffix}");
                let lun = ltbox_core::partition_lun::lun_for_partition(base_name)
                    .ok_or_else(|| tr_args!("err_no_hardcoded_lun", partition = base_name))?;
                let path = work_dir.join(target.filename());
                live!("[Root] {}", ll.root_resolved(&label, lun));
                session.dump_partition(&label, &path, 0, lun).map_err(|e| {
                    tr_args!(
                        "err_root_dump_partition_failed",
                        partition = label,
                        error = e
                    )
                })?;
                let info = ltbox_patch::avb::extract_image_avb_info(&path).map_err(|error| {
                    tr_args!(
                        "err_root_image_inspect_failed",
                        image = target.filename(),
                        error = error.to_string()
                    )
                })?;
                Ok((lun, ltbox_patch::avb::build_fingerprint(&info)))
            };
            let first_dump = dump_image(first_image)?;
            let device_model =
                resolve_root_model(&device_model, first_dump.1.as_deref(), skip_model_check)?;
            // Skip-model-check permits identity mismatches, never an unsupported route.
            if detected.is_none() {
                check_dumped_root_image(
                    first_dump.1.as_deref().unwrap_or_default(),
                    device_model,
                    is_gki_route,
                    skip_model_check,
                )?;
            }
            let target = resolve_root_image_target(pipe_family, is_gki_route, device_model);
            manager_cfg.root_image_target = target;
            manager_cfg.rebuild_vbmeta = root_run_rebuilds_vbmeta(target, device_model);
            let (root_lun, fingerprint) = if target == first_image {
                first_dump
            } else {
                dump_image(target)?
            };
            let base_name = target.partition_base();
            let vbmeta_primary = format!("vbmeta{slot_suffix}");
            let root_image_name = target.filename();
            let owner_unresolved = |details: String| {
                tr_args!(
                    "err_root_vbmeta_owner_unresolved",
                    image = root_image_name,
                    details = details
                )
            };
            // Hoisted so Phase 6 can echo the path. The directory is reserved
            // only after every required dump has been verified, immediately
            // before the first patch/write operation.
            let backup_dir: std::path::PathBuf;
            // Set inside the dump block from the dumped root image's
            // fingerprint; the active ABL is verified below before Phase 5
            // may skip AVB + vbmeta.
            let uses_gbl;
            // Whether the stock vbmeta ended up in the backup folder, so the
            // manifest can describe this snapshot to the user. Unroot derives
            // required images from the model, selected method and filenames.
            let vbmeta_backed_up;
            // GBL targets only: when the dumped efisp is empty (stock, GBL-unprovisioned), download the
            // region GBL here and flash it with the patched root target image at Phase 6.
            let mut root_efisp_efi: Option<std::path::PathBuf> = None;
            {
                let mut session = session;
                let dumped_root_image = work_dir.join(root_image_name);
                let dumped_vbmeta = work_dir.join("vbmeta.img");
                let root_image_fingerprint = match fingerprint {
                    Some(fingerprint) => fingerprint,
                    None if skip_model_check => String::new(),
                    None => {
                        return Err(tr_args!(
                            "err_root_image_fingerprint_missing",
                            image = root_image_name
                        ));
                    }
                };
                if skip_model_check {
                    live_tr!("Root", "live_model_check_skipped_setting");
                }
                let dumped = check_dumped_root_image(
                    &root_image_fingerprint,
                    device_model,
                    is_gki_route,
                    skip_model_check,
                )?;
                if let Some(model) = dumped.unidentified_as {
                    live_tr!(
                        "Root",
                        "live_image_fingerprint_unidentified",
                        fingerprint = root_image_fingerprint,
                        model = model
                    );
                }
                uses_gbl = dumped.uses_gbl;

                // Read parents only when the root target needs a hash rebuild.
                // GBL and chained boot routes retain their existing exclusions.
                vbmeta_backed_up = manager_cfg.rebuild_vbmeta && !uses_gbl;
                if vbmeta_backed_up {
                    let lun = ltbox_patch::avb::VbmetaOwner::Vbmeta
                        .lun()
                        .map_err(|e| owner_unresolved(e.to_string()))?;
                    live!("[Root] {}", ll.root_resolved(&vbmeta_primary, lun));
                    session
                        .dump_partition(&vbmeta_primary, &dumped_vbmeta, 0, lun)
                        .map_err(|e| {
                            tr_args!(
                                "err_root_dump_partition_failed",
                                partition = vbmeta_primary,
                                error = e
                            )
                        })?;
                }

                if vbmeta_backed_up {
                    // Inspect every chained candidate, even on old firmware,
                    // so a duplicate root hash in both parents cannot pass.
                    let chains = ltbox_patch::avb::chain_partition_descriptors(&dumped_vbmeta)
                        .map_err(|e| owner_unresolved(e.to_string()))?;
                    if chains.iter().any(|chain| chain.name == "vbmeta_system") {
                        let candidate = ltbox_patch::avb::VbmetaOwner::VbmetaSystem;
                        let label = format!("{}{slot_suffix}", candidate.partition_base());
                        let lun = candidate
                            .lun()
                            .map_err(|e| owner_unresolved(e.to_string()))?;
                        live!("[Root] {}", ll.root_resolved(&label, lun));
                        session
                            .dump_partition(&label, &work_dir.join(candidate.filename()), 0, lun)
                            .map_err(|e| {
                                tr_args!(
                                    "err_root_dump_partition_failed",
                                    partition = label,
                                    error = e
                                )
                            })?;
                    }
                    let owner = ltbox_patch::avb::detect_root_vbmeta_owner(&work_dir, base_name)
                        .map_err(|e| owner_unresolved(e.to_string()))?;
                    manager_cfg.vbmeta_owner = Some(owner);
                    live_tr!("Root", "live_root_vbmeta_owner", image = owner.filename());
                }

                // GBL root needs a provisioned efisp; once present, skip AVB footer and vbmeta writes. Keep the
                // verified fingerprint so an empty efisp can fetch the matching region GBL.
                if uses_gbl {
                    let efi_dir = ltbox_core::app_paths::work_dir_for("root_efisp");
                    root_efisp_efi =
                        prepare_canoe_efisp(&mut session, slot_suffix, None, &work_dir, &efi_dir)?;
                }
                // Stock-image safety net for Unroot, captured before the irreversible patch + flash. A copy
                // failure aborts the run. A fresh directory per root operation means no earlier backup is
                // overwritten.
                let actual_backup_dir = create_backup_dir("root", device_model).map_err(|e| {
                    tr_args!(
                        "err_root_backup_dir_failed",
                        path = "backup/root",
                        error = e
                    )
                })?;
                std::fs::copy(&dumped_root_image, actual_backup_dir.join(root_image_name))
                    .map_err(|e| {
                        tr_args!(
                            "err_root_backup_copy_failed",
                            image = root_image_name,
                            error = e
                        )
                    })?;
                if let Some(owner) = manager_cfg.vbmeta_owner {
                    std::fs::copy(
                        work_dir.join(owner.filename()),
                        actual_backup_dir.join(owner.filename()),
                    )
                    .map_err(|e| {
                        tr_args!(
                            "err_root_backup_copy_failed",
                            image = owner.filename(),
                            error = e
                        )
                    })?;
                }
                // The manifest is descriptive metadata only. A failure to
                // record it must not turn a valid stock-image backup into a
                // failed root run.
                if let Err(error) = write_backup_manifest(
                    &actual_backup_dir,
                    "root",
                    device_model,
                    Some(root_image_fingerprint.as_str()).filter(|fp| !fp.is_empty()),
                    Some(slot_suffix),
                ) {
                    live_tr!("Backup", "log_backup_manifest_failed", error = error);
                }
                if vbmeta_backed_up {
                    live!(
                        "[Root] {}",
                        ll.root_backup_copy(
                            &format!(
                                "{root_image_name} + {}",
                                manager_cfg
                                    .vbmeta_owner
                                    .ok_or_else(|| owner_unresolved(
                                        "Root hash owner missing".into()
                                    ))?
                                    .filename()
                            ),
                            &actual_backup_dir
                        )
                    );
                } else {
                    live!(
                        "[Root] {}",
                        ll.root_backup_copy(root_image_name, &actual_backup_dir)
                    );
                }
                backup_dir = actual_backup_dir;
                // Bounce to Sahara: the second session's sahara_run would time out while the device is still in
                // Firehose.
                session
                    .reset_to_edl()
                    .map_err(|e| tr_args!("err_reboot_edl_reset_failed", error = e))?;
                live!("[EDL] {}", ll.closing_dump);
                // Dropping the session closes the serial port so the post-patch open gets a fresh handle.
            }

            // Phase 5/8 — Offline root target patch + AVB metadata rebuild. Downloads happen in Phase 2, so
            // this step never touches the network.
            live!("[Root] {}", phases.marker(5));

            // Reuse the staged inputs and the owner detected from the dumps.
            let cfg = manager_cfg.clone();
            let artifacts = build_patched_artifacts(&cfg, uses_gbl)
                .map_err(|e| tr_args!("err_root_patch_failed", error = e))?;
            skroot_root_key = artifacts.skroot_root_key.clone();
            if let Some(key) = skroot_root_key.as_deref() {
                // Persist before any write, including partial-flash failures.
                // The backup survives successful staging cleanup and app exit.
                save_skroot_key(&backup_dir.join("skroot-root-key.txt"), key)
                    .map_err(|e| tr_args!("err_root_patch_failed", error = e))?;
            }
            if manager_apk.is_none() {
                manager_apk = artifacts.manager_apk.clone();
            }
            // Phase 6/8 — Write patched images.
            live!("[Root] {}", phases.marker(6));
            let mut session = open_edl_session(&loader)?;
            // Keep efisp first for GBL provisioning, but validate and retain
            // every image before any member of the boot chain is written.
            let mut requests = Vec::new();
            if let Some(efi) = &root_efisp_efi {
                requests.push(ltbox_device::edl::PartitionFlash {
                    label: "efisp",
                    image: efi,
                    slot: 0,
                    lun: ltbox_core::partition_lun::lun_for_partition("efisp").unwrap_or(4),
                });
            }
            requests.push(ltbox_device::edl::PartitionFlash {
                label: &artifacts.root_partition,
                image: &artifacts.patched_root_image,
                slot: 0,
                lun: root_lun,
            });
            if let Some(vbpath) = &artifacts.patched_vbmeta {
                requests.push(ltbox_device::edl::PartitionFlash {
                    label: artifacts.vbmeta_partition.as_deref().ok_or_else(|| {
                        owner_unresolved("Root hash owner partition missing".into())
                    })?,
                    image: vbpath,
                    slot: 0,
                    lun: artifacts
                        .vbmeta_owner
                        .ok_or_else(|| owner_unresolved("Root hash owner missing".into()))?
                        .lun()
                        .map_err(|e| owner_unresolved(e.to_string()))?,
                });
            }
            session
                .flash_partition_batch(
                    &requests,
                    |_, _| {},
                    || {
                        phases.mark_writes_started();
                        writes_started = true;
                    },
                )
                .map_err(|e| {
                    tr_args!(
                        "err_root_flash_partition_failed",
                        partition = e.partition,
                        error = e.source
                    )
                })?;
            // Surface the backup folder before the reset
            // so the user doesn't have to scroll.
            live!("[Root] {}", ll.backup_saved(&backup_dir));
            // Phase 7/8 — Reboot to Android.
            live!("[Root] {}", phases.marker(7));
            session.reset_tolerant();
            // Phase 8/8 — Finish Android setup and manager installation.
            live!("[Root] {}", phases.marker(8));
            // Skip the post-reboot retry if the pre-EDL install already failed deterministically (e.g.
            // `INSTALL_FAILED_VERSION_DOWNGRADE`): the 60 s wait + reinstall would hit the same error. The
            // end-of-run reminder still fires from the `manager_install_failed_path` stamp.
            if !manager_installed_pre_edl
                && manager_install_failed_path.is_none()
                && let Some(path) = manager_apk.as_ref()
                && let Err(e) =
                    wait_and_install_root_manager_apk(path, std::time::Duration::from_secs(60))
            {
                // Same non-fatal handling as the pre-EDL path: log the warning and record the donor path for the
                // post-run reminder, so the success summary survives a failed auto-install.
                live_tr!(
                    "Root",
                    "log_root_manager_apk_install_failed_manual",
                    error = e
                );
                let (reminder, keep) = stage_manager_apk_for_manual_install(path);
                manager_install_failed_path = Some(reminder);
                keep_staging |= keep;
            }
            if let Some(path) = manager_install_failed_path.as_ref() {
                live_tr!(
                    "Root",
                    "log_root_manager_apk_manual_reminder",
                    path = path.display().to_string()
                );
            }
            live_tr!("Root", "live_image_flash_completed");
            // Manager apps flash boot/init_boot without LTBox's AVB rebuild.
            // GBL routes (efisp) do not verify that image, so in-app flashing is
            // safe there; SKRoot has no manager that rewrites boot.
            if !uses_gbl && !is_skroot_route {
                live_tr!("Root", "log_root_manager_app_flash_warning");
                manager_flash_warning = true;
            }
            Ok(())
        })();
    match device_phase_result {
        Ok(()) => {
            // Keep staging files on error for debugging, and when both the manager auto-install and the
            // on-device push fallback failed: the local staged APK is then the user's only copy and the
            // reminder points at it.
            if !keep_staging {
                let _ = std::fs::remove_dir_all(&base);
            }
            Ok(RootWorkerResult {
                skroot_root_key,
                manager_flash_warning,
            })
        }
        Err(e) => {
            if !should_reset_after_root_device_error(writes_started) {
                // A partition write already began. Rebooting now risks
                // booting a half-written boot/vbmeta/efisp chain. Leave
                // the device in EDL and surface recovery guidance.
                let msg = tr_args!(
                    "err_root_partial_write_recovery",
                    error = ltbox_core::i18n::without_final_stop(&e.to_string())
                );
                Err(msg)
            } else {
                // Pre-write failure: best-effort open a fresh session on the same loader and ask the device to
                // boot. `reset_tolerant` swallows the post-handoff error some devices return; failures here are
                // only logged.
                live_tr!(
                    "EDL",
                    "log_edl_attempt_reset_after_error",
                    error = e.to_string()
                );
                if let Ok(mut s) = ltbox_device::edl::EdlSession::open(&loader) {
                    s.reset_tolerant();
                } else {
                    live_tr!("EDL", "log_edl_reset_reopen_skipped");
                }
                Err(e)
            }
        }
    }
}

/// Whether the root device-phase error path should attempt an EDL reset.
/// Pre-write failures may reset; post-write failures must not.
fn should_reset_after_root_device_error(writes_started: bool) -> bool {
    !writes_started
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magisk_preflight_gates_userdata_and_distinguishes_missing_mounts() {
        let mounts = "1 0 8:1 / /data rw - ext4 /dev/block/by-name/userdata rw";
        assert_eq!(magisk_preflight("", "", "", ""), None);
        assert_eq!(
            magisk_preflight(mounts, "encrypted", "file", "false"),
            Some(("file", Some("userdata".into())))
        );
        assert_eq!(
            magisk_preflight(mounts, "encrypted", "file", "true"),
            Some(("metadata", None))
        );
    }

    #[test]
    fn skroot_result_debug_redacts_key_and_backup_preserves_it() {
        let key = "test-secret-key";
        let result = RootWorkerResult {
            skroot_root_key: Some(key.into()),
            manager_flash_warning: false,
        };
        assert!(!format!("{result:?}").contains(key));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("skroot-root-key.txt");
        save_skroot_key(&path, key).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), key);
        assert!(save_skroot_key(&path, "replacement").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), key);
    }

    #[test]
    fn unsupported_model_workers_reject_before_inputs_or_device_access() {
        let app = crate::App::default();
        let phases = || PhaseReporter::from_labels(vec!["prepare".into()]);
        for model in ["TB376FC", "TB390FU", "TB391FC"] {
            let result = root_worker(
                RootRequest {
                    mode: Some(RootMode::Gki),
                    device_model: model.into(),
                    ..RootRequest::default()
                },
                app.live_labels(),
                phases(),
            );
            assert_eq!(
                result.unwrap_err(),
                tr_args!("model_unsupported", model = model)
            );
        }
        for model in ["TB376FC", "TB390FU", "TB391FC"] {
            let expected = tr_args!("model_unsupported", model = model);
            let result = super::super::unroot::unroot_worker(
                String::new(),
                crate::UnrootType::MagiskLkm,
                None,
                model.into(),
                ConnectionStatus::None,
                phases(),
            );
            assert_eq!(result.unwrap_err(), expected);
            let result = super::super::konabess::konabess_inspection_worker(
                ConnectionStatus::None,
                std::path::PathBuf::new(),
                false,
                model.into(),
                app.live_labels(),
                phases(),
            );
            assert_eq!(result.unwrap_err(), expected);
        }
    }

    #[test]
    fn gbl_gki_workers_reach_loader_validation_without_provider_or_version() {
        let app = crate::App::default();
        for model in ["TB323FU", "TB324ZC"] {
            let result = root_worker(
                RootRequest {
                    family: Some(Family::KernelSU),
                    mode: Some(RootMode::Gki),
                    device_model: model.into(),
                    ..RootRequest::default()
                },
                app.live_labels(),
                PhaseReporter::from_labels(vec!["prepare".into()]),
            );
            assert_eq!(result.unwrap_err(), tr("err_root_loader_not_selected"));
        }
    }

    #[test]
    fn pre_write_failures_still_reset() {
        assert!(should_reset_after_root_device_error(false));
    }

    #[test]
    fn post_write_failures_leave_device_in_edl() {
        assert!(!should_reset_after_root_device_error(true));
    }

    #[test]
    fn unknown_root_model_uses_fingerprint_before_ramdisk_selection() {
        use ltbox_patch::root_pipeline::{
            RootFamily, RootImageTarget, resolve_root_image_target, root_run_rebuilds_vbmeta,
        };
        for detected in ["", "unknown"] {
            let model =
                resolve_root_model(detected, Some("Lenovo/TB320FC/device:15"), false).unwrap();
            assert_eq!(model, "TB320FC");
            let target = resolve_root_image_target(RootFamily::Magisk, false, model);
            assert_eq!(target, RootImageTarget::Boot);
            assert!(root_run_rebuilds_vbmeta(target, model));
            assert!(resolve_root_model(detected, None, false).is_err());
            assert!(resolve_root_model(detected, Some("unknown"), false).is_err());
            assert_eq!(
                resolve_root_model(detected, Some("Lenovo/TB320FC/device:15"), true).unwrap(),
                detected
            );
            let generic = resolve_root_model(detected, None, true).unwrap();
            assert_eq!(
                resolve_root_image_target(RootFamily::Magisk, false, generic),
                RootImageTarget::InitBoot
            );
        }
    }

    #[test]
    fn dumped_image_fingerprint_must_match_detected_model() {
        let tb320fc = "qti/TB320FC/TB320FC:15/build:user/release-keys";
        let tb323fu = "qti/TB323FU/TB323FU:15/build:user/release-keys";

        assert!(fingerprint_matches_detected_model(tb320fc, "TB320FC"));
        assert!(fingerprint_matches_detected_model(tb320fc, "LAVIETab9QHD1"));
        assert!(!fingerprint_matches_detected_model(tb323fu, "TB320FC"));
    }

    #[test]
    fn dumped_root_image_decision_handles_codename_and_unidentified_fingerprints() {
        let baldur = "Lenovo/lineage_baldur/baldur:17/CP2A/eng:userdebug/test-keys";
        let foo = "Lenovo/lineage_foo/foo:17/CP2A/eng:userdebug/test-keys";
        let tb320fc = "qti/TB320FC/TB320FC:15/build:user/release-keys";

        // A codename identifies the image; the GBL route follows its profile.
        assert_eq!(
            check_dumped_root_image(baldur, "TB323FU", false, false),
            Ok(DumpedRootImage {
                uses_gbl: true,
                unidentified_as: None
            })
        );
        // No known model in the fingerprint: continue as the detected model.
        assert_eq!(
            check_dumped_root_image(foo, "TB323FU", false, false),
            Ok(DumpedRootImage {
                uses_gbl: true,
                unidentified_as: Some("TB323FU")
            })
        );
        assert_eq!(
            check_dumped_root_image(foo, "TB321FU", true, false),
            Ok(DumpedRootImage {
                uses_gbl: false,
                unidentified_as: Some("TB321FU")
            })
        );
        // The detected model's profile still gates the route.
        assert_eq!(
            check_dumped_root_image(foo, "TB390FU", false, false),
            Err(tr_args!("model_unsupported", model = "TB390FU"))
        );
        // No known detected model: rejected.
        for device in ["", "Legion Y700"] {
            assert!(
                check_dumped_root_image(foo, device, false, false).is_err(),
                "{device:?}"
            );
        }
        // A fingerprint naming a different known model never falls back.
        assert!(check_dumped_root_image(tb320fc, "TB323FU", false, false).is_err());
        assert!(check_dumped_root_image(baldur, "TB320FC", false, false).is_err());
    }

    #[test]
    fn skip_model_check_lifts_only_the_model_comparison() {
        let baldur = "Lenovo/lineage_baldur/baldur:17/CP2A/eng:userdebug/test-keys";
        let foo = "Lenovo/lineage_foo/foo:17/CP2A/eng:userdebug/test-keys";
        let tb390fu = "Lenovo/TB390FU/TB390FU:15/build:user/release-keys";

        // Another known model: accepted, routed by the image's own profile.
        for device in ["TB320FC", "Legion Y700", ""] {
            assert_eq!(
                check_dumped_root_image(baldur, device, false, true),
                Ok(DumpedRootImage {
                    uses_gbl: true,
                    unidentified_as: None
                }),
                "{device:?}"
            );
        }
        // Capability gates stay.
        assert!(check_dumped_root_image(tb390fu, "TB323FU", false, true).is_err());
        // Nothing names a model, or no fingerprint at all: the generic profile.
        for fingerprint in [foo, ""] {
            assert_eq!(
                check_dumped_root_image(fingerprint, "Legion Y700", false, true),
                Ok(DumpedRootImage {
                    uses_gbl: false,
                    unidentified_as: None
                })
            );
        }
    }

    #[test]
    fn routes_without_a_version_card_do_not_demand_a_version() {
        // Magisk forks: the wizard shows an APK picker where the version step
        // would be, so `version` is never set and the run must still start.
        assert_eq!(
            resolve_provider_version(false, false, Some(Provider::MagiskForks), None),
            Ok((Provider::MagiskForks, VerChoice::Stable))
        );
        // A channel picked before switching to forks is kept, not discarded.
        assert_eq!(
            resolve_provider_version(
                false,
                false,
                Some(Provider::MagiskForks),
                Some(VerChoice::Nightly)
            ),
            Ok((Provider::MagiskForks, VerChoice::Nightly))
        );
        for (gki, skroot) in [(true, false), (false, true)] {
            assert_eq!(
                resolve_provider_version(gki, skroot, None, None),
                Ok((Provider::Magisk, VerChoice::Stable))
            );
        }
    }

    #[test]
    fn routes_with_a_version_card_still_require_one() {
        assert_eq!(
            resolve_provider_version(false, false, Some(Provider::Magisk), None),
            Err(tr("err_root_version_missing"))
        );
        assert_eq!(
            resolve_provider_version(false, false, None, Some(VerChoice::Stable)),
            Err(tr("err_root_provider_missing"))
        );
    }
}
