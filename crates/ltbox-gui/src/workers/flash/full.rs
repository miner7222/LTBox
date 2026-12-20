use super::*;
use crate::workers::edl_transition::{AbortGuard, preflight_loader};
use crate::{ManualRollbackIndices, PhaseReporter};
use ltbox_device::edl::EdlSession;
use ltbox_device::edl::{RawprogramMode, RawprogramXml};
use ltbox_patch::rollback::RollbackIndices;
use std::cell::Cell;
use std::path::{Path, PathBuf};

/// The write latch transfers responsibility to the ABL recovery paths.
/// A failed model probe or Xiaoxin safety check can override the normal exit.
fn pre_write_exit(
    phases: &PhaseReporter,
    edl_start: bool,
    policy: Option<EdlProbeExit>,
) -> Option<EdlProbeExit> {
    if phases.writes_started() {
        return None;
    }
    Some(policy.unwrap_or(if edl_start {
        EdlProbeExit::ResetToEdl
    } else {
        EdlProbeExit::Tolerant
    }))
}

/// Leave Firehose after an abort that wrote nothing: return to EDL for
/// recovery starts, otherwise boot to system.
pub(super) fn abort_before_writes(session: &mut ltbox_device::edl::EdlSession, edl_start: bool) {
    if edl_start {
        let _ = session.reset_to_edl();
    } else {
        session.reset_tolerant();
    }
}

fn firmware_unchecked() -> String {
    ltbox_core::i18n::tr("start_blocked_firmware_unchecked")
}

struct VerifiedFirmware {
    identity: FirmwareIdentity,
    /// `None` when the package has no `abl.elf`, as the GUI inspection allows.
    abl: Option<Vec<u8>>,
    vbmeta_hash: String,
    // On Windows deny writes and replacement through planning and transfer.
    #[cfg(windows)]
    _guard: std::fs::File,
}

impl VerifiedFirmware {
    fn check_vbmeta(&self, folder: &std::path::Path) -> Result<(), String> {
        let actual = ltbox_core::crypto::sha256_file_hex(&folder.join("vbmeta_system.img"))
            .map_err(|error| {
                tracing::warn!(%error, "vbmeta_system.img could not be re-read");
                firmware_unchecked()
            })?;
        if actual != self.vbmeta_hash {
            tracing::warn!("vbmeta_system.img changed after it was verified");
            return Err(firmware_unchecked());
        }
        Ok(())
    }
}

fn verify_firmware(
    folder: &std::path::Path,
    approved: &FirmwareIdentity,
) -> Result<VerifiedFirmware, String> {
    let image = folder.join("vbmeta_system.img");
    #[cfg(windows)]
    let guard = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(&image)
            .map_err(|error| {
                // Also a sharing violation while another program holds it open for writing.
                tracing::warn!(%error, "vbmeta_system.img could not be locked for the flash");
                firmware_unchecked()
            })?
    };
    let vbmeta_hash = ltbox_core::crypto::sha256_file_hex(&image).map_err(|error| {
        tracing::warn!(%error, "vbmeta_system.img could not be read");
        firmware_unchecked()
    })?;
    // Same inputs as the GUI inspection: a missing ABL reads as undetermined
    // there too, and the identity comparison below covers that field.
    let abl = std::fs::read(folder.join("abl.elf")).ok();
    let identity = FirmwareIdentity::inspect(folder, abl.as_deref()).map_err(|error| {
        tracing::warn!(%error, "vbmeta_system.img AVB metadata could not be read");
        firmware_unchecked()
    })?;
    if &identity != approved {
        tracing::warn!(
            approved = ?approved,
            found = ?identity,
            "firmware folder changed after it was inspected"
        );
        return Err(firmware_unchecked());
    }
    let verified = VerifiedFirmware {
        identity,
        abl,
        vbmeta_hash,
        #[cfg(windows)]
        _guard: guard,
    };
    verified.check_vbmeta(folder)?;
    Ok(verified)
}

fn copy_user_abl(
    source: &std::path::Path,
    invalid: impl Fn() -> String,
) -> Result<tempfile::TempPath, String> {
    use std::io::{Read, Write};
    // Match the input limit in ltbox_patch::abl_key before allocating or staging a large image.
    const LIMIT: u64 = 256 * 1024 * 1024;
    // Reading the user's file and writing the private copy fail differently:
    // a moved or removed ABL is reported as missing, not as a key problem.
    let read_error = |error: std::io::Error| {
        tracing::warn!(%error, path = %source.display(), "selected bootloader could not be read");
        if error.kind() == std::io::ErrorKind::NotFound {
            tr_args!(
                "err_patch_arb_missing_image",
                image = source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path = source
                    .parent()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default()
            )
        } else {
            invalid()
        }
    };
    let mut bytes = Vec::new();
    std::fs::File::open(source)
        .map_err(read_error)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid());
    }
    let mut staged = tempfile::NamedTempFile::new()
        .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
    staged
        .write_all(&bytes)
        .and_then(|()| staged.flush())
        .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
    Ok(staged.into_temp_path())
}

fn stage_user_abl(
    source: &std::path::Path,
    gbl: bool,
) -> Result<(tempfile::TempPath, ltbox_patch::efisp_load::EfispLoad), String> {
    let invalid = || {
        ltbox_core::i18n::tr(if gbl {
            "err_abl_efisp_undetermined"
        } else {
            "flash_bootloader_hint_testkey_only"
        })
    };
    let path = copy_user_abl(source, invalid)?;
    let load = if gbl {
        ltbox_patch::efisp_load::detect(&std::fs::read(&path).map_err(|_| invalid())?)
    } else {
        let sha1 =
            ltbox_patch::abl_key::extract_abl_avb_pubkey_sha1(&path).map_err(|_| invalid())?;
        if ltbox_patch::key_map::classify_pubkey(Some(&sha1))
            != ltbox_patch::key_map::KeyClass::Testkey
        {
            return Err(invalid());
        }
        Default::default()
    };
    Ok((path, load))
}

struct FlashRun<'a> {
    cfg: WorkflowConfig,
    conn: ConnectionStatus,
    device_model: String,
    fw_folder: &'a str,
    fw_dir: &'a Path,
    edl_start: bool,
    no_efisp_load: bool,
    device_abl: bool,
    rb_mode: ltbox_patch::rollback::RollbackMode,
    manual_rollback_indices: Option<ManualRollbackIndices>,
    ll: LiveLabels,
    phases: &'a PhaseReporter,
}

// Keep the staged ABL and the Windows verification handle through abort recovery.
struct PreparedFirmware {
    user_abl: Option<(tempfile::TempPath, ltbox_patch::efisp_load::EfispLoad)>,
    firmware_fingerprint: Option<String>,
    fw_key_class: ltbox_patch::key_map::KeyClass,
    target_is_canoe: bool,
    canoe_abl_snapshot: Option<Vec<u8>>,
    verified: Option<VerifiedFirmware>,
}

struct FirmwareImages {
    vendor_boot: PathBuf,
    boot: PathBuf,
    has_vendor_boot: bool,
    has_vbmeta: bool,
    has_boot: bool,
}

struct FlashPlan {
    xiaoxin_pro13_flash: bool,
    region_pair: Option<ltbox_patch::region::RegionAvbOutput>,
    raw_xmls: Vec<RawprogramXml>,
    patch_xmls: Vec<PathBuf>,
    loader: PathBuf,
    xiaoxin_dir: Option<PathBuf>,
    device_abl_dir: Option<PathBuf>,
    key_class_dir: Option<PathBuf>,
    fastboot_rollback_floors: Option<ltbox_patch::rollback::FastbootRollbackFloors>,
    active_slot: Option<Slot>,
    getvar_raw: String,
}

struct Overlays {
    arb_patched: Vec<(String, u8, PathBuf)>,
    abl_restore: Option<(u8, PathBuf)>,
    efisp_efi: Option<PathBuf>,
    efisp_arb_need: bool,
    package_supplies_efisp: bool,
}

/// Recovery stage at failure. The guards still perform cleanup: only an armed
/// Fastboot bridge reboots to system, and only an open EDL session can reset
/// according to the start mode or probe override. After the first attempted
/// mutation the write latch suppresses that reset, leaving ABL recovery to
/// the transfer paths. Deferred efisp errors surface after the explicit reboot.
enum FlashError {
    BeforeEdl(String),
    EdlBeforeWrite(String),
    AfterWrite(String),
}

impl FlashError {
    fn in_edl(phases: &PhaseReporter, message: String) -> Self {
        if phases.writes_started() {
            Self::AfterWrite(message)
        } else {
            Self::EdlBeforeWrite(message)
        }
    }

    fn into_message(self) -> String {
        match self {
            Self::BeforeEdl(message)
            | Self::EdlBeforeWrite(message)
            | Self::AfterWrite(message) => message,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn flash_worker(
    cfg: WorkflowConfig,
    conn: ConnectionStatus,
    device_model: String,
    fw_folder: String,
    loader_override: Option<String>,
    firmware_identity: Option<FirmwareIdentity>,
    user_abl_path: Option<String>,
    no_efisp_load: bool,
    device_abl: bool,
    rb_mode: ltbox_patch::rollback::RollbackMode,
    manual_rollback_indices: Option<ManualRollbackIndices>,
    ll: LiveLabels,
    phases: PhaseReporter,
) -> Result<(), String> {
    let edl_start = matches!(conn, ConnectionStatus::Edl);
    let started_in_fastboot = matches!(conn, ConnectionStatus::Fastboot);
    let fw_dir = std::path::Path::new(&fw_folder);

    let mut run = FlashRun {
        cfg,
        conn,
        device_model,
        fw_folder: &fw_folder,
        fw_dir,
        edl_start,
        no_efisp_load,
        device_abl,
        rb_mode,
        manual_rollback_indices,
        ll,
        phases: &phases,
    };
    run_phases(
        &mut run,
        firmware_identity.as_ref(),
        user_abl_path.as_deref(),
        loader_override,
        started_in_fastboot,
    )
    .map_err(FlashError::into_message)
}

fn run_phases(
    run: &mut FlashRun<'_>,
    firmware_identity: Option<&FirmwareIdentity>,
    user_abl_path: Option<&str>,
    loader_override: Option<String>,
    started_in_fastboot: bool,
) -> Result<(), FlashError> {
    let phases = run.phases;
    let edl_start = run.edl_start;
    phase_1_validate(run)?;
    let firmware = phase_2_prepare(run, firmware_identity, user_abl_path)?;
    let images = phase_3_inspect(run, &firmware)?;
    let (plan, mut bridge) = phase_4_plan(
        run,
        &firmware,
        &images,
        loader_override,
        started_in_fastboot,
    )?;

    // Both guards stay in this frame. Only a successful transition disarms
    // the bridge, and the first write transfers recovery to the ABL paths.
    let exit = Cell::new(None);
    let mut guard = phase_5_open(run, &plan, &mut bridge, |session| {
        if let Some(action) = pre_write_exit(phases, edl_start, exit.get()) {
            abort_before_writes(session, action == EdlProbeExit::ResetToEdl);
        }
    })?;
    let session = &mut guard.transport;
    let overlays = phase_6_stage(run, &firmware, &images, &plan, session, &exit)?;
    phase_7_transfer(run, &firmware, &plan, &overlays, session)?;
    let efisp_failure = phase_8_apply(run, &firmware, &plan, &overlays, session)?;
    phase_9_reboot(run, session, efisp_failure)
}

fn phase_1_validate(run: &FlashRun<'_>) -> Result<(), FlashError> {
    let FlashRun {
        phases,
        fw_dir,
        fw_folder,
        ..
    } = *run;
    // Phase 1/9 — Validate firmware inputs.
    live!("[Flash] {}", phases.marker(1));
    if !fw_dir.exists() {
        return Err(FlashError::BeforeEdl(tr_args!(
            "err_flash_firmware_folder_missing",
            path = fw_folder
        )));
    }
    live_tr!("Flash", "live_flash_firmware_folder", path = fw_folder);
    Ok(())
}

fn phase_2_prepare(
    run: &FlashRun<'_>,
    firmware_identity: Option<&FirmwareIdentity>,
    user_abl_path: Option<&str>,
) -> Result<PreparedFirmware, FlashError> {
    let FlashRun {
        phases,
        fw_dir,
        no_efisp_load,
        device_abl,
        rb_mode,
        manual_rollback_indices,
        ref cfg,
        ..
    } = *run;
    // Decompress `*.zst` images (e.g. a ported ROM's `super.img.zst`) before any device probe:
    // the output can be tens of GB, so keep the device untouched meanwhile. The scan and
    // region/AVB/ARB planning below need the decompressed images. Nothing has moved yet on failure.
    // Phase 2/9 — Decompress packaged images.
    live!("[Flash] {}", phases.marker(2));
    decompress_zst_images(fw_dir).map_err(FlashError::BeforeEdl)?;

    let mut verified = firmware_identity
        .map(|approved| verify_firmware(fw_dir, approved))
        .transpose()
        .map_err(FlashError::BeforeEdl)?;
    let firmware_identity = verified.as_ref().map(|fw| &fw.identity);
    let target_is_canoe = firmware_identity.is_some_and(FirmwareIdentity::uses_gbl);
    let (fw_key_class, firmware_fingerprint) = firmware_identity
        .map(|identity| (identity.key_class, identity.fingerprint.clone()))
        .unwrap_or((
            ltbox_patch::key_map::KeyClass::Unknown,
            Option::<String>::None,
        ));

    // Only the private copy may reach either restore or failure recovery.
    let user_abl = user_abl_path
        .map(|path| stage_user_abl(std::path::Path::new(path), target_is_canoe))
        .transpose()
        .map_err(FlashError::BeforeEdl)?;
    let mut canoe_abl_snapshot = None;
    if target_is_canoe {
        let firmware_load = verified
            .as_ref()
            .map(|fw| fw.identity.efisp_load)
            .unwrap_or_default();
        let selected_load = user_abl.as_ref().map(|(_, load)| *load);
        validate_canoe_efisp_choice(
            firmware_load,
            selected_load,
            no_efisp_load,
            device_abl,
            cfg.modify_region,
            cfg.wipe,
        )
        .map_err(FlashError::BeforeEdl)?;
        if user_abl.is_none() && !device_abl {
            canoe_abl_snapshot = verified.as_mut().and_then(|fw| fw.abl.take());
        }
        if no_efisp_load {
            // Manual targets can be rejected using only firmware input.
            if rb_mode == ltbox_patch::rollback::RollbackMode::Manual {
                let firmware = firmware_rollback_indices(fw_dir).map_err(FlashError::BeforeEdl)?;
                if manual_rollback_indices != Some(firmware) {
                    return Err(FlashError::BeforeEdl(ltbox_core::i18n::tr(
                        "err_flash_no_efisp_rollback",
                    )));
                }
            }
        }
    } else if no_efisp_load || device_abl {
        return Err(FlashError::BeforeEdl(ltbox_core::i18n::tr(
            "err_abl_efisp_undetermined",
        )));
    }

    Ok(PreparedFirmware {
        verified,
        target_is_canoe,
        fw_key_class,
        firmware_fingerprint,
        user_abl,
        canoe_abl_snapshot,
    })
}

fn phase_3_inspect(
    run: &FlashRun<'_>,
    firmware: &PreparedFirmware,
) -> Result<FirmwareImages, FlashError> {
    let FlashRun {
        phases,
        conn,
        fw_dir,
        edl_start,
        ref device_model,
        ..
    } = *run;
    let firmware_fingerprint = &firmware.firmware_fingerprint;
    // Phase 3/9 — Inspect device and firmware compatibility.
    live!("[Flash] {}", phases.marker(3));

    // Probe ADB before the Fastboot bridge below reboots the device off ADB; afterwards this
    // would always log "no ADB device info".
    let skip_adb = conn.skip_adb();
    if skip_adb {
        live_tr!("Flash", "live_flash_skip_adb");
    } else {
        live_tr!("ADB", "live_adb_checking_device");
        if ltbox_device::adb::AdbManager::new_if_connected().is_some() {
            live_tr!("ADB", "live_adb_device_connected");
            // The Fastboot probe below captures the active slot before EDL.
        } else {
            live_tr!("ADB", "live_adb_no_device_info");
        }
    }

    let vendor_boot = fw_dir.join("vendor_boot.img");
    let vbmeta = fw_dir.join("vbmeta.img");
    let boot = fw_dir.join("boot.img");
    let has_vendor_boot = vendor_boot.exists();
    let has_vbmeta = vbmeta.exists();
    let has_boot = boot.exists();
    let found = ltbox_core::i18n::tr("live_status_found");
    let not_found = ltbox_core::i18n::tr("live_status_not_found");
    live_tr!(
        "Flash",
        "live_flash_vendor_boot_status",
        status = if has_vendor_boot { &found } else { &not_found }
    );
    live_tr!(
        "Flash",
        "live_flash_vbmeta_status",
        status = if has_vbmeta { &found } else { &not_found }
    );
    live_tr!(
        "Flash",
        "live_flash_boot_status",
        status = if has_boot { &found } else { &not_found }
    );
    // No rawprogram pack (`.x` or `.xml`) means the wrong folder, not a firmware set. Say so,
    // so the later AVB key abort is not mistaken for a firmware-key problem.
    let has_rawprogram_pack = std::fs::read_dir(fw_dir)
        .map(|rd| {
            rd.flatten().any(|e| {
                e.path()
                    .extension()
                    .and_then(|x| x.to_str())
                    .map(|x| x.eq_ignore_ascii_case("x") || x.eq_ignore_ascii_case("xml"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    if !has_rawprogram_pack {
        live_tr!("Flash", "live_flash_no_rawprogram_pack");
    }

    // Compare the verified firmware fingerprint with the probed model before EDL.
    if !edl_start {
        match firmware_fingerprint.as_deref() {
            _ if ltbox_core::model::skip_model_check() => {
                live_tr!("Flash", "live_model_check_skipped_setting");
            }
            None => {
                live_tr!("Flash", "live_rescue_no_fingerprint_skip");
            }
            Some(fingerprint) => {
                let normalized_model = device_model.replace(' ', "");
                if normalized_model.is_empty() {
                    live_tr!("Flash", "live_flash_model_check_skipped_unknown");
                } else if ltbox_core::model::fingerprint_model_match(fingerprint, &normalized_model)
                {
                    live_tr!("Flash", "live_rescue_model_check_ok");
                } else {
                    live_tr!(
                        "Flash",
                        "live_rescue_model_mismatch_abort",
                        device = normalized_model,
                        fingerprint = fingerprint
                    );
                    let err = ltbox_core::i18n::tr("err_flash_model_mismatch_pre_edl");
                    return Err(FlashError::BeforeEdl(err));
                }
            }
        }
    }

    Ok(FirmwareImages {
        vendor_boot,
        boot,
        has_vendor_boot,
        has_vbmeta,
        has_boot,
    })
}

type Bridge<F> = Option<AbortGuard<(), F>>;

fn phase_4_plan(
    run: &mut FlashRun<'_>,
    firmware: &PreparedFirmware,
    images: &FirmwareImages,
    loader_override: Option<String>,
    started_in_fastboot: bool,
) -> Result<(FlashPlan, Bridge<impl FnOnce(&mut ()) + use<>>), FlashError> {
    build_flash_plan(run, firmware, images, loader_override, started_in_fastboot)
        .map_err(FlashError::BeforeEdl)
}

fn build_flash_plan(
    run: &mut FlashRun<'_>,
    firmware: &PreparedFirmware,
    images: &FirmwareImages,
    loader_override: Option<String>,
    started_in_fastboot: bool,
) -> Result<(FlashPlan, Bridge<impl FnOnce(&mut ()) + use<>>), String> {
    let FlashRun {
        phases,
        conn,
        fw_dir,
        fw_folder,
        edl_start,
        no_efisp_load,
        device_abl,
        ref cfg,
        ref device_model,
        mut rb_mode,
        ..
    } = *run;
    let PreparedFirmware {
        target_is_canoe,
        fw_key_class,
        ref firmware_fingerprint,
        ..
    } = *firmware;
    let FirmwareImages {
        has_vendor_boot,
        has_vbmeta,
        has_boot,
        ref boot,
        ..
    } = *images;
    // Phase 4/9 — Prepare the flash and safety plan.
    live!("[Flash] {}", phases.marker(4));

    // Models without `region_avb_conversion` (TB323FU provisions a GBL on efisp instead) skip
    // region AVB conversion but still take ARB overlays. Capabilities come from the device
    // model and the firmware fingerprint.
    let device_caps = capabilities(device_model);
    let firmware_caps = || {
        firmware_fingerprint
            .as_deref()
            .into_iter()
            .flat_map(fingerprint_capabilities)
    };
    // The efisp GBL route, not rollback policy: TB324ZC takes the same route
    // as TB323FU without enforcing rollback protection.
    let canoe_skip_region =
        device_caps.root_uses_gbl || firmware_caps().any(|caps| caps.root_uses_gbl);

    // `target_is_canoe` (GBL provisioning) follows only the target firmware, never device
    // identity; it was resolved before device access for ABL validation.
    let xiaoxin_skip_region = xiaoxin_pro13_token(device_model).is_some()
        || firmware_fingerprint
            .as_deref()
            .and_then(xiaoxin_pro13_token)
            .is_some()
        || device_caps.rollback == RollbackPolicy::ReadOnly
        || firmware_caps().any(|caps| caps.rollback == RollbackPolicy::ReadOnly);
    let skip_region_conversion = xiaoxin_skip_region
        || !device_caps.region_avb_conversion
        || firmware_caps().any(|caps| !caps.region_avb_conversion);
    let xiaoxin_pro13_flash = xiaoxin_skip_region;
    if (device_caps.prc_only || firmware_caps().any(|caps| caps.prc_only))
        && (cfg.modify_region
            || cfg
                .country_action
                .target()
                .is_some_and(|country| !country.eq_ignore_ascii_case("CN")))
    {
        return Err(tr_args!(
            "err_flash_prc_only",
            model = device_model.as_str()
        ));
    }

    // On EDL-start the model and committed rollback floors are read over the open session (the
    // `edl_start` block after `EdlSession::open`), so rollback and region modes are not forced off.

    // `On` is demoted to Auto for GBL targets (explicit Manual targets are kept). TB376FC/TB390FU
    // never modify rollback indices, whatever the UI requested.
    let effective_mode =
        effective_flash_rollback_mode(rb_mode, target_is_canoe, xiaoxin_pro13_flash);
    if effective_mode != rb_mode {
        rb_mode = effective_mode;
        ltbox_core::live!(
            "[ARB] {}",
            ltbox_core::i18n::tr(if xiaoxin_pro13_flash {
                "live_flash_xiaoxin_force_auto"
            } else {
                "live_flash_efisp_force_auto"
            })
        );
    }
    if canoe_skip_region && !no_efisp_load {
        live_tr!("Flash", "live_flash_region_efisp");
    }
    if xiaoxin_skip_region {
        live_tr!("Flash", "live_flash_xiaoxin_region_proinfo");
    }

    // Count flashable `.x` rawprogram files. The encrypted Sahara manifest
    // (`qsahara_device_programmer.x`) is a loader, not a flash image; `EdlSession::open` decrypts it.
    let x_count = std::fs::read_dir(fw_dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.extension()
                        .map(|ext| ext.eq_ignore_ascii_case("x"))
                        .unwrap_or(false)
                        && !ltbox_core::sahara_xml::is_encrypted_manifest_filename(p)
                })
                .count()
        })
        .unwrap_or(0);
    let xml_count = std::fs::read_dir(fw_dir)
        .map(|rd| {
            rd.filter(|e| {
                e.as_ref()
                    .ok()
                    .map(|e| {
                        let p = e.path();
                        p.extension().map(|ext| ext == "xml").unwrap_or(false)
                            && p.file_name()
                                .map(|n| n.to_string_lossy().starts_with("rawprogram"))
                                .unwrap_or(false)
                    })
                    .unwrap_or(false)
            })
            .count()
        })
        .unwrap_or(0);
    live_tr!(
        "Flash",
        "live_flash_files_count",
        x_count = x_count.to_string(),
        xml_count = xml_count.to_string()
    );

    // AVB root-of-trust pre-check before region conversion (which only re-signs with KEY_MAP
    // testkeys), using the rechecked vbmeta_system key class: an `Unknown` key aborts.
    // Lenovo-key firmware is checked against the device key class after EDL opens.
    if fw_key_class == ltbox_patch::key_map::KeyClass::Unknown {
        live_tr!("AVB", "live_flash_vbmeta_key_unknown");

        return Err(ltbox_core::i18n::tr("err_flash_vbmeta_key_unknown"));
    }
    // Region conversion is skipped for Lenovo-key firmware: its vbmeta is not in KEY_MAP, so the
    // testkey converter cannot re-sign it. Cross-region Lenovo-key is handled after EDL opens: a
    // testkey device converts + re-signs, a Lenovo-key device aborts.
    let mut region_pair: Option<ltbox_patch::region::RegionAvbOutput> = None;
    if cfg.modify_region
        && !skip_region_conversion
        && fw_key_class != ltbox_patch::key_map::KeyClass::Lenovo
    {
        if has_vendor_boot && has_vbmeta {
            live_tr!("Region", "live_region_on");
            live_tr!("Region", "live_region_ready");
            let Some(device_region) = cfg.device_region else {
                let err = ltbox_core::i18n::tr("err_region_missing_device_region");
                return Err(err);
            };
            let target = device_region.to_region_target();
            let output_dir = ltbox_core::app_paths::auto_output_dir_for("region_convert");
            live_tr!(
                "Region",
                "live_region_building_pair",
                region = format!("{:?}", device_region)
            );
            match ltbox_patch::region::build_region_converted_avb_images(
                fw_dir,
                &output_dir,
                target,
                None,
            ) {
                Ok(ltbox_patch::region::RegionAvbBuild::Built(output)) => {
                    live_tr!(
                        "Region",
                        "live_region_source_target",
                        source = format!("{:?}", output.source_region),
                        target = format!("{:?}", output.target)
                    );
                    live_tr!(
                        "Region",
                        "live_region_patched",
                        count = output.replacement_count.to_string(),
                        path = output.vendor_boot.display().to_string()
                    );
                    live_tr!(
                        "Region",
                        "live_region_avb_images_rebuilt",
                        path = output.vbmeta.display().to_string()
                    );
                    region_pair = Some(output);
                }
                Ok(ltbox_patch::region::RegionAvbBuild::Skipped {
                    source_region,
                    target,
                }) => {
                    live_tr!(
                        "Region",
                        "live_region_source_target",
                        source = format!("{:?}", source_region),
                        target = format!("{:?}", target)
                    );
                    live_tr!("Region", "live_region_source_matches_target");
                }
                Err(e) => {
                    let err = tr_args!("err_region_conversion_failed", error = e.to_string());
                    return Err(err);
                }
            }
        } else {
            live_tr!("Region", "live_region_missing_skip");
        }
    }

    // Decrypt every shipped `.x` rawprogram in place so the catalog scan below picks up the
    // `<stem>.xml` output (see `decrypt_rawprogram_x_files`).
    if x_count > 0 {
        decrypt_rawprogram_x_files(fw_dir)?;
    }
    let (raw_xmls, patch_xmls) =
        match ltbox_device::edl::collect_firmware_sources_for_flash(fw_dir, false) {
            Ok(xmls) => xmls,
            Err(e) => {
                return Err(tr_args!(
                    "err_flash_xml_selection_failed",
                    error = e.to_string()
                ));
            }
        };
    if raw_xmls.is_empty() {
        return Err(tr_args!("err_flash_no_rawprogram_xml", path = fw_folder));
    }
    if !cfg.wipe && xml_count > 0 {
        live_tr!("XML", "live_xml_keep_excludes");
    }

    if cfg.wipe {
        live_tr!("Flash", "live_flash_data_mode_wipe");
    }
    if let Some(cc) = cfg.country_action.target() {
        live_tr!("Flash", "live_flash_country_devinfo", code = cc);
    } else if cfg.wipe && cfg.country_action.is_skipped() {
        live_tr!("Flash", "live_flash_country_skip");
    }

    // A user-picked loader (the firmware folder shipped none) wins over the in-folder lookup.
    let loader = match loader_override {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let loader = find_firmware_loader(fw_dir);
            if loader.is_none() {
                live_tr!("EDL", "live_edl_loader_missing");
            }
            require_firmware_loader(loader)?
        }
    };

    preflight_loader(&loader)?;

    let xiaoxin_dir = if !edl_start && xiaoxin_pro13_flash {
        let floor_dir = ltbox_core::app_paths::work_dir_for("flash_xiaoxin_arb");
        let _ = std::fs::remove_dir_all(&floor_dir);
        if let Err(error) = std::fs::create_dir_all(&floor_dir) {
            live_tr!("ARB", "err_arb_work_dir_failed", error = error);
            return Err(ltbox_core::i18n::tr(
                "err_flash_xiaoxin_arb_floor_unreadable",
            ));
        }
        Some(floor_dir)
    } else {
        None
    };

    let device_abl_dir = if device_abl {
        let dir = ltbox_core::app_paths::work_dir_for("flash_device_abl");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
        Some(dir)
    } else {
        None
    };

    let key_class_dir =
        if fw_key_class == ltbox_patch::key_map::KeyClass::Lenovo && !target_is_canoe {
            let kc_dir = ltbox_core::app_paths::work_dir_for("flash_keyclass");
            let _ = std::fs::remove_dir_all(&kc_dir);
            std::fs::create_dir_all(&kc_dir)
                .map_err(|e| tr_args!("err_keyclass_work_dir_failed", error = e))?;
            Some(kc_dir)
        } else {
            None
        };

    // Snapshot the rollback floor before EDL: `stored_rollback_index` is not readable past
    // Fastboot. Probe Fastboot vars first; from ADB, bridge through `adb reboot bootloader` and
    // retry, so PRC<->ROW flashes started from ADB do not abort on ARB=ON.
    struct FastbootProbe {
        rollback_floors: Option<ltbox_patch::rollback::FastbootRollbackFloors>,
        reachable: bool,
        active_slot: Option<Slot>,
        raw_getvar_all: String,
    }
    let probe_fastboot = || -> Result<FastbootProbe, String> {
        let unreachable = || FastbootProbe {
            rollback_floors: None,
            reachable: false,
            active_slot: None,
            raw_getvar_all: String::new(),
        };
        let Some(mut dev) = fastboot_probe_step(ltbox_device::fastboot::FastbootDevice::open())?
        else {
            return Ok(unreachable());
        };
        Ok(match fastboot_probe_step(dev.get_all_vars())? {
            // A failed `getvar:all` leaves empty vars; that is not an answer, so keep polling and
            // keep the `RollbackMode::On` gate closed.
            Some(v) if v.getvar_all_ok => FastbootProbe {
                rollback_floors: ltbox_patch::rollback::classify_fastboot_rollback_floors(
                    &v.rollback_indices,
                ),
                reachable: true,
                active_slot: v.current_slot.as_deref().and_then(Slot::from_suffix),
                raw_getvar_all: v.raw_getvar_all,
            },
            // `current-slot` is read by its own getvar and stays valid without `getvar:all`.
            Some(v) => FastbootProbe {
                active_slot: v.current_slot.as_deref().and_then(Slot::from_suffix),
                ..unreachable()
            },
            None => unreachable(),
        })
    };
    let mut probe = probe_fastboot()?;
    let adb_connected = matches!(conn, ConnectionStatus::Adb | ConnectionStatus::AdbRecovery);
    let mut bridge = None;
    if !probe.reachable && adb_connected {
        live_tr!("Flash", "live_flash_adb_to_bootloader");
        if let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
            // `adb reboot bootloader` often reports a disconnect/transport error although the reboot
            // succeeded. Treat the observed Fastboot state as authoritative: always poll, and surface the
            // reboot error only if Fastboot never appears.
            // A disconnect can mean the reboot succeeded. Arm before polling,
            // including selection errors and a failed getvar:all.
            bridge = Some(AbortGuard::new((), move |_| {
                reboot_fastboot_to_system_after_pre_edl_abort(started_in_fastboot);
            }));
            let reboot_err = match adb.reboot("bootloader") {
                Ok(()) => None,
                Err(e) => Some(e.to_string()),
            };
            // Poll for Fastboot up to 60s (ADB->bootloader usually takes under 8s; cold boots are
            // slower), reusing one probe result per attempt.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while std::time::Instant::now() < deadline {
                probe = probe_fastboot()?;
                if probe.reachable {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            // Final probe after the loop so the full 60s deadline is covered.
            if !probe.reachable {
                probe = probe_fastboot()?;
            }
            if !probe.reachable {
                if let Some(error) = reboot_err {
                    live_tr!("ADB", "live_adb_reboot_failed", error = error);
                } else {
                    // reboot() returned Ok but Fastboot never appeared. Auto/Off continue (the EDL path
                    // still works); log the timeout so the run is not silent.
                    live_tr!("ADB", "live_flash_fastboot_timeout", seconds = "60");
                }
            }
        }
    }
    let FastbootProbe {
        rollback_floors: fastboot_rollback_floors,
        reachable: fastboot_reachable,
        active_slot,
        raw_getvar_all: getvar_raw,
    } = probe;
    // Rollback ON without Fastboot vars has no safe index source: abort before EDL. An EDL start
    // is exempt: the index is read over the open session (`edl_start` block below). A bootloader/ADB
    // start with unreachable Fastboot still aborts.
    if matches!(rb_mode, ltbox_patch::rollback::RollbackMode::On)
        && !fastboot_reachable
        && !edl_start
    {
        live_tr!("ARB", "live_arb_on_fastboot_unreachable");
        // Best-effort reboot; failures stay in the log and the wizard still gets the Err. A device
        // that reached Fastboot but failed `getvar:all` is rebooted from there (ADB-bridged runs
        // only, as every other pre-EDL abort does); otherwise try ADB.
        if !ltbox_device::fastboot::FastbootDevice::check_device() {
            if let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
                if let Err(e) = adb.shell("reboot") {
                    live_tr!("ADB", "live_adb_reboot_failed", error = e.to_string());
                } else {
                    live_tr!("ADB", "live_adb_reboot_sent");
                }
            } else {
                live_tr!("ADB", "live_adb_no_reboot_route");
            }
        }
        return Err(ltbox_core::i18n::tr("err_rollback_on_fastboot_unreachable"));
    }

    // The effective rollback mode is already shown by the `[Flash] Bypass rollback protection`
    // summary line; this block reports the measured indices and the final bypass decision.
    let device_idx_str = fastboot_rollback_floors
        .map(|floors| floors.boot_index)
        .map(|v| v.to_string())
        .unwrap_or_else(|| ltbox_core::i18n::tr("live_arb_device_index_none"));
    live_tr!("ARB", "live_arb_device_index", index = device_idx_str);
    if has_boot && !edl_start && rb_mode != ltbox_patch::rollback::RollbackMode::Manual {
        // Skipped on EDL-start: the device index is unknown until the post-open both-slot dump, so a
        // pre-EDL summary would print a misleading "bypass: no".
        match ltbox_patch::rollback::analyze_rollback_with_mode(
            boot,
            fastboot_rollback_floors.map(|floors| floors.boot_index),
            rb_mode,
        ) {
            Ok(info) => {
                live_tr!(
                    "ARB",
                    "live_arb_boot_index_result",
                    index = info.image_index.to_string()
                );
                if fastboot_rollback_floors.is_some() {
                    live_tr!(
                        "ARB",
                        "live_arb_rollback_bypass",
                        value = ltbox_core::i18n::tr(if info.needs_patch {
                            "common_yes"
                        } else {
                            "common_no"
                        })
                    );
                }
            }
            Err(e) => live_tr!(
                "ARB",
                "live_arb_boot_analysis_failed",
                error = e.to_string()
            ),
        }
    }
    // ARB analysis above is diagnostic only — flash plan unchanged.

    run.rb_mode = rb_mode;
    Ok((
        FlashPlan {
            xiaoxin_pro13_flash,
            region_pair,
            raw_xmls,
            patch_xmls,
            loader,
            xiaoxin_dir,
            device_abl_dir,
            key_class_dir,
            fastboot_rollback_floors,
            active_slot,
            getvar_raw,
        },
        bridge,
    ))
}

fn phase_5_open<F: FnOnce(&mut EdlSession)>(
    run: &FlashRun<'_>,
    plan: &FlashPlan,
    bridge: &mut Bridge<impl FnOnce(&mut ())>,
    recover: F,
) -> Result<AbortGuard<EdlSession, F>, FlashError> {
    let FlashRun { phases, conn, .. } = *run;
    // Phase 5/9 — Enter EDL and open the Firehose transport.
    live!("[Flash] {}", phases.marker(5));
    transition_to_edl(conn).map_err(FlashError::BeforeEdl)?;

    if let Some(guard) = bridge {
        guard.disarm();
    }
    Ok(AbortGuard::new(
        open_edl_session(&plan.loader).map_err(FlashError::EdlBeforeWrite)?,
        recover,
    ))
}

fn phase_6_stage(
    run: &mut FlashRun<'_>,
    firmware: &PreparedFirmware,
    images: &FirmwareImages,
    plan: &FlashPlan,
    session: &mut EdlSession,
    exit: &Cell<Option<EdlProbeExit>>,
) -> Result<Overlays, FlashError> {
    stage_overlays(run, firmware, images, plan, session, exit).map_err(FlashError::EdlBeforeWrite)
}

fn stage_overlays(
    run: &mut FlashRun<'_>,
    firmware: &PreparedFirmware,
    images: &FirmwareImages,
    plan: &FlashPlan,
    session: &mut EdlSession,
    exit: &Cell<Option<EdlProbeExit>>,
) -> Result<Overlays, String> {
    // `rb_mode` and `xiaoxin_pro13_flash` are copied out and may be changed
    // here; the copies are final for this phase only and are not written
    // back, so later phases must not read `run.rb_mode` or
    // `plan.xiaoxin_pro13_flash`.
    let FlashRun {
        phases,
        fw_dir,
        edl_start,
        no_efisp_load,
        manual_rollback_indices,
        ref cfg,
        mut rb_mode,
        ..
    } = *run;
    let PreparedFirmware {
        target_is_canoe,
        fw_key_class,
        ref firmware_fingerprint,
        ref user_abl,
        ..
    } = *firmware;
    let FirmwareImages {
        ref vendor_boot,
        ref boot,
        ..
    } = *images;
    let FlashPlan {
        mut xiaoxin_pro13_flash,
        fastboot_rollback_floors,
        active_slot,
        ref raw_xmls,
        ref xiaoxin_dir,
        ref device_abl_dir,
        ref key_class_dir,
        ..
    } = *plan;
    // The efisp GBL download waits for the EDL ARB dump, which decides `_arb` (testkey-root)
    // vs stock (see the post-rawprogram staging block).
    let mut efisp_efi: Option<std::path::PathBuf> = None;
    let mut canoe_arb_need = false;

    // Phase 6/9 — Read live device state and stage safeguards.
    live!("[Flash] {}", phases.marker(6));

    // EDL-start: Fastboot/ADB never ran, so read the model and rollback floors over the open
    // session by dumping both slots (the active slot is unknown). The vbmeta_system fingerprint is
    // checked against the target firmware; boot + vbmeta_system give the floors. If no slot yields
    // a valid image, reset back into EDL and abort rather than flash blind. A model without rollback
    // protection (e.g. TB322FC) forces bypass Off. The per-location floors feed the generic overlay
    // loop and the GBL overlay builder.
    let mut edl_floors: Option<(u64, u64)> = None;
    if edl_start {
        match read_edl_start_device(session, firmware_fingerprint.as_deref()) {
            Ok(probe) => {
                run.device_model = probe.model_token;
                if !xiaoxin_pro13_flash
                    && capabilities(&run.device_model).rollback == RollbackPolicy::ReadOnly
                {
                    xiaoxin_pro13_flash = true;
                    if rb_mode != ltbox_patch::rollback::RollbackMode::Auto {
                        rb_mode = crate::effective_rollback_mode(RollbackPolicy::ReadOnly, rb_mode);
                        live_tr!("ARB", "live_flash_xiaoxin_force_auto");
                    }
                }
                match probe.rollback_floors {
                    None => {
                        // Rollback-unprotected models (TB322FC, TB324ZC) are PRC-only. The pre-EDL UI gates on
                        // cross-region / non-CN country never fired (the model was unknown), so enforce them here,
                        // before any region or country write.
                        let non_cn_country = cfg
                            .country_action
                            .target()
                            .map(|c| !c.eq_ignore_ascii_case("CN"))
                            .unwrap_or(false);
                        if rb_mode != ltbox_patch::rollback::RollbackMode::Manual {
                            if cfg.modify_region || non_cn_country {
                                return Err(tr_args!(
                                    "err_flash_prc_only",
                                    model = run.device_model.as_str()
                                ));
                            }
                            rb_mode = ltbox_patch::rollback::RollbackMode::Off;
                            live_tr!("ARB", "live_arb_device_index_none");
                        } else if cfg.modify_region || non_cn_country {
                            return Err(tr_args!(
                                "err_flash_prc_only",
                                model = run.device_model.as_str()
                            ));
                        }
                    }
                    Some(floors) => {
                        // Floors stay per location in the generic overlay loop and the GBL builder; collapsing to one
                        // max would inflate the lower location and block future stock firmware.
                        edl_floors = Some(floors);
                    }
                }
            }
            Err(e) => {
                exit.set(Some(e.exit));
                return Err(e.message);
            }
        }
    }

    // TB376FC/TB390FU bootloaders expose no rollback variables: even on an ADB/Fastboot start,
    // read both floors from EDL dumps and fail closed before rawprogram writes anything.
    if let Some(floor_dir) = xiaoxin_dir {
        match read_device_vbmeta(session, active_slot, floor_dir) {
            Ok(device) => edl_floors = Some((device.boot_floor, device.vbs_floor)),
            Err(error) => {
                ltbox_core::live!("[ARB] {error}");
                return Err(ltbox_core::i18n::tr(
                    "err_flash_xiaoxin_arb_floor_unreadable",
                ));
            }
        }
    }

    // TB376FC/TB390FU require a dedicated fail-closed comparison before the
    // Lenovo-key device gate so every unsafe or unreadable case reboots to system.
    if xiaoxin_pro13_flash {
        let firmware_indices = match (
            ltbox_patch::avb::extract_image_avb_info(&fw_dir.join("boot.img")),
            ltbox_patch::avb::extract_image_avb_info(&fw_dir.join("vbmeta_system.img")),
        ) {
            (Ok(boot), Ok(vbs)) => Some((boot.rollback_index, vbs.rollback_index)),
            _ => None,
        };
        match xiaoxin_rollback_decision(edl_floors, firmware_indices) {
            XiaoxinRollbackDecision::Proceed => {}
            XiaoxinRollbackDecision::Downgrade => {
                exit.set(Some(EdlProbeExit::Tolerant));
                return Err(ltbox_core::i18n::tr("err_flash_xiaoxin_arb_downgrade"));
            }
            XiaoxinRollbackDecision::Unreadable => {
                exit.set(Some(EdlProbeExit::Tolerant));
                return Err(ltbox_core::i18n::tr(
                    "err_flash_xiaoxin_arb_floor_unreadable",
                ));
            }
        }
    }

    // Every rollback check below reads `boot.img` / `vbmeta_system.img` by name, while rawprogram
    // writes whatever file the XML names. Require the two to agree before any write.
    let rollback_programmed = if is_rollback_protected_model(&run.device_model) {
        match rollback_image_mapping(raw_xmls) {
            Ok(programmed) => programmed,
            Err((image, error)) => {
                let err = tr_args!("err_patch_arb_inspect_failed", image = image, error = error);
                ltbox_core::live!("[ARB] {err}");
                if xiaoxin_pro13_flash {
                    exit.set(Some(EdlProbeExit::Tolerant));
                }
                return Err(err);
            }
        }
    } else {
        // No rollback checks on unprotected models: keep the missing-image skip below.
        [false, false]
    };

    // Manual is a checked request, not an automatic clamp. Resolve its floor
    // before entering any signing branch or issuing a partition write. Keeping
    // this outside the Lenovo-key gate also protects unchanged stock images.
    let mut manual_device = None;
    let mut checked_manual_floors = None;
    let manual_plan = if rb_mode == ltbox_patch::rollback::RollbackMode::Manual {
        let planned = (|| {
            if manual_rollback_indices.is_none() {
                return Err(ltbox_core::i18n::tr("rollback_manual_error_missing"));
            }
            let floors = if !is_rollback_protected_model(&run.device_model) {
                // Unprotected models have no committed floor.
                RollbackIndices {
                    boot: 0,
                    vbmeta_system: 0,
                }
            } else if let Some(floors) =
                device_rollback_floors(edl_floors, fastboot_rollback_floors)
            {
                floors
            } else {
                let floor_dir = ltbox_core::app_paths::work_dir_for("flash_manual_arb");
                std::fs::create_dir_all(&floor_dir)
                    .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
                let device =
                    read_device_vbmeta(session, active_slot, &floor_dir).map_err(|error| {
                        live!("[ARB] {error}");
                        ltbox_core::i18n::tr("err_flash_manual_rollback_floor_unreadable")
                    })?;
                let floors = RollbackIndices {
                    boot: device.boot_floor,
                    vbmeta_system: device.vbs_floor,
                };
                manual_device = Some(device);
                floors
            };
            checked_manual_floors = Some(floors);
            manual::prepare_manual_rollback_plan(fw_dir, floors, manual_rollback_indices)
        })();
        match planned {
            Ok(plan) => Some(plan),
            Err(error) => {
                live!("[ARB] {error}");
                return Err(error);
            }
        }
    } else {
        None
    };

    // Stage ARB copies; flash them after rawprogram.
    let mut arb_patched: Vec<(String, u8, std::path::PathBuf)> = Vec::new();
    // Bootloader to overlay onto abl_a after the flash: either the device backup
    // or the user-supplied testkey ABL selected by the wizard.
    let mut abl_restore: Option<(u8, std::path::PathBuf)> = None;
    if target_is_canoe && let Some((path, _)) = user_abl {
        let label = flash_target_partition("abl");
        let lun = ltbox_core::partition_lun::lun_for_partition(&label)
            .ok_or_else(|| tr_args!("err_no_hardcoded_lun", partition = label))?;
        abl_restore = Some((lun, path.to_path_buf()));
    }
    if let Some(dir) = device_abl_dir {
        // Cross-region keep-data run with a firmware ABL that does not load
        // efisp: the region is applied by the efisp GBL, so the ABL already
        // on the device must load it. Only reads precede this check; the
        // dump is overlaid onto abl_a after rawprogram like a user-picked ABL.
        let (lun, path) = backup_device_abl(session, active_slot, dir)?;
        let load = std::fs::read(&path)
            .map(|data| ltbox_patch::efisp_load::detect(&data))
            .unwrap_or_default();
        if load != ltbox_patch::efisp_load::EfispLoad::Yes {
            return Err(ltbox_core::i18n::tr("err_flash_device_abl_no_efisp"));
        }
        abl_restore = Some((lun, path));
    }

    // AVB root-of-trust gate (device side) for Lenovo-key firmware on non-GBL models (`Unknown`
    // aborted earlier; Testkey and GBL firmware take their own paths). Classify the device's
    // active-slot vbmeta, then: proceed as-is (Lenovo-key device, same region, no downgrade);
    // re-sign to the testkey and keep the device bootloader (testkey device, including
    // cross-region convert-then-resign); or abort (Lenovo-key device cross-region/downgrade, or
    // unknown device key).
    if let Some(kc_dir) = key_class_dir {
        let dev = match manual_device.take() {
            Some(device) => device,
            None => read_device_vbmeta(session, active_slot, kc_dir)?,
        };
        // The device images decide the key class only. The floor follows the single rollback floor
        // rule: a Fastboot stored floor wins, else the device image floor read above.
        // A model without rollback protection has no floor to check.
        let floors = if !is_rollback_protected_model(&run.device_model) {
            RollbackIndices {
                boot: 0,
                vbmeta_system: 0,
            }
        } else {
            device_rollback_floors(
                Some((dev.boot_floor, dev.vbs_floor)),
                fastboot_rollback_floors,
            )
            .unwrap_or(RollbackIndices {
                boot: dev.boot_floor,
                vbmeta_system: dev.vbs_floor,
            })
        };
        let policy = lenovo_firmware_device_policy(dev.class, user_abl.is_some());
        match policy {
            LenovoFirmwareDevicePolicy::AbortUnknown => {
                return Err(ltbox_core::i18n::tr("err_flash_device_key_unknown"));
            }
            LenovoFirmwareDevicePolicy::KeepLenovo => {
                // Lenovo-key device + Lenovo-key firmware: the bootloader enforces rollback. Region conversion
                // is rejected, except TB376FC/TB390FU, which flash the selected package as-is and store
                // identity in proinfo.
                let fw_boot_idx = ltbox_patch::avb::extract_image_avb_info(boot)
                    .map(|i| i.rollback_index)
                    .unwrap_or(0);
                let fw_vbs_idx =
                    ltbox_patch::avb::extract_image_avb_info(&fw_dir.join("vbmeta_system.img"))
                        .map(|i| i.rollback_index)
                        .unwrap_or(0);
                let downgrade = fw_boot_idx < floors.boot || fw_vbs_idx < floors.vbmeta_system;
                if (!xiaoxin_pro13_flash && cfg.modify_region) || downgrade {
                    // Same cause as an unresolvable signing key: this device
                    // is on firmware that closed the test-key hole.
                    return Err(ltbox_core::i18n::tr("err_device_key_lenovo"));
                }
                // Only changed targets invalidate the LenovoRSA signature.
                // Unchanged Manual targets already passed the device floor gate
                // and can retain the original signed firmware byte for byte.
                if manual_plan.is_some_and(|plan| plan.changes_indices()) {
                    return Err(ltbox_core::i18n::tr(
                        "err_flash_rollback_manual_device_key_lenovo",
                    ));
                }
                live_tr!("AVB", "live_flash_lenovo_key_proceed");
                rb_mode = ltbox_patch::rollback::RollbackMode::Off;
            }
            LenovoFirmwareDevicePolicy::ResignTestkey => {
                // Testkey device (or user-supplied testkey ABL) + Lenovo-key firmware: re-sign to the RSA-4096
                // testkey root. An RSA-2048 vbmeta_system signer still means a testkey-class device. The
                // firmware's abl would re-root the chain to the Lenovo key and reject the re-signed images.
                live_tr!("AVB", "live_flash_lenovo_key_resign");
                let arb_work_dir = ltbox_core::app_paths::work_dir_for("flash_arb");
                let _ = std::fs::remove_dir_all(&arb_work_dir);
                std::fs::create_dir_all(&arb_work_dir)
                    .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;

                // Cross-region: convert vendor_boot and rebuild a testkey vbmeta first, then re-sign the chain
                // on top so the merged vbmeta carries the converted vendor_boot hash and the testkey chain. The
                // converted vendor_boot is flashed as an overlay just before the merged vbmeta_a.
                let mut resign_base: Option<std::path::PathBuf> = None;
                let mut region_vendor_boot: Option<std::path::PathBuf> = None;
                if cfg.modify_region {
                    let Some(device_region) = cfg.device_region else {
                        return Err(ltbox_core::i18n::tr("err_region_missing_device_region"));
                    };
                    let region_dir = ltbox_core::app_paths::auto_output_dir_for("region_convert");
                    match ltbox_patch::region::build_region_converted_avb_images(
                        fw_dir,
                        &region_dir,
                        device_region.to_region_target(),
                        Some("testkey_rsa4096"),
                    ) {
                        Ok(ltbox_patch::region::RegionAvbBuild::Built(output)) => {
                            live_tr!(
                                "Region",
                                "live_region_patched",
                                count = output.replacement_count.to_string(),
                                path = output.vendor_boot.display().to_string()
                            );
                            resign_base = Some(output.vbmeta.clone());
                            region_vendor_boot = Some(output.vendor_boot.clone());
                        }
                        Ok(ltbox_patch::region::RegionAvbBuild::Skipped { .. }) => {
                            // Source already matches target: nothing to convert;
                            // re-sign the firmware vbmeta as in the same-region case.
                        }
                        Err(e) => {
                            return Err(tr_args!(
                                "err_region_conversion_failed",
                                error = e.to_string()
                            ));
                        }
                    }
                }

                let built = build_testkey_arb_overlays_for_floors(
                    fw_dir,
                    &arb_work_dir,
                    (floors.boot, floors.vbmeta_system),
                    manual_plan.map(|plan| plan.targets),
                    true,
                    resign_base.as_deref(),
                );
                let (mut overlays, _need) = built?;
                if let Some(vb) = region_vendor_boot {
                    let label = flash_target_partition("vendor_boot");
                    let lun = ltbox_core::partition_lun::lun_for_partition(&label)
                        .ok_or_else(|| format!("no LUN for {label}"))?;
                    let at = overlays.len().saturating_sub(1);
                    overlays.insert(at, (label, lun, vb));
                }
                arb_patched = overlays;
                if let Some((path, _)) = user_abl {
                    abl_restore = Some((4, path.to_path_buf()));
                } else {
                    abl_restore = Some(backup_device_abl(session, active_slot, &arb_work_dir)?);
                }
                rb_mode = ltbox_patch::rollback::RollbackMode::Off;
            }
        }
    }
    if no_efisp_load {
        // ABL without efisp cannot run the testkey/_arb GBL chain. Read-only
        // device probes are necessary to discover a downgrade, but no program
        // or erase command may precede this check, including with mode Off.
        let firmware = firmware_rollback_indices(fw_dir)?;
        let floors = if !is_rollback_protected_model(&run.device_model) {
            // Unprotected model: no floor; only Manual targets still need the testkey/_arb chain this
            // path cannot run.
            RollbackIndices {
                boot: 0,
                vbmeta_system: 0,
            }
        } else if let Some(floors) = device_rollback_floors(edl_floors, fastboot_rollback_floors) {
            floors
        } else {
            let stage =
                tempfile::tempdir().map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
            let device = read_device_vbmeta(session, active_slot, stage.path())?;
            RollbackIndices {
                boot: device.boot_floor,
                vbmeta_system: device.vbs_floor,
            }
        };
        validate_no_efisp_rollback(firmware, floors, manual_plan.map(|p| p.targets))?;
    } else if rb_mode == ltbox_patch::rollback::RollbackMode::Manual {
        let staged = (|| {
            let plan =
                manual_plan.ok_or_else(|| ltbox_core::i18n::tr("rollback_manual_error_missing"))?;
            let arb_work_dir = ltbox_core::app_paths::work_dir_for("flash_arb");
            if target_is_canoe {
                if !plan.changes_indices() {
                    return Ok((Vec::new(), false));
                }
                let floors = checked_manual_floors.ok_or_else(|| {
                    ltbox_core::i18n::tr("err_flash_manual_rollback_floor_unreadable")
                })?;
                let _ = std::fs::remove_dir_all(&arb_work_dir);
                std::fs::create_dir_all(&arb_work_dir)
                    .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
                build_testkey_arb_overlays_for_floors(
                    fw_dir,
                    &arb_work_dir,
                    (floors.boot, floors.vbmeta_system),
                    Some(plan.targets),
                    false,
                    None,
                )
            } else {
                manual::build_manual_rollback_overlays(fw_dir, &arb_work_dir, plan)
                    .map(|overlays| (overlays, false))
            }
        })();
        (arb_patched, canoe_arb_need) = staged?;
    } else if rb_mode != ltbox_patch::rollback::RollbackMode::Off
        && target_is_canoe
        && !is_rollback_protected_model(&run.device_model)
    {
        // GBL route without rollback protection (TB324ZC): no device index read, no testkey re-sign,
        // no `_arb` GBL. Manual targets were handled above.
        live_tr!("ARB", "arb_detect_no_anti_rollback");
    } else if rb_mode != ltbox_patch::rollback::RollbackMode::Off && target_is_canoe {
        // Protected GBL models (TB323FU) stage the testkey chain whenever the install is a downgrade,
        // independent of region/wipe: the matching `_arb` GBL is flashed to efisp in the same `need`
        // cases, keeping the chain and its root of trust paired. Fastboot normally does not expose the
        // index, so the floor follows the single rollback floor rule: a Fastboot stored floor, else the
        // EDL-start floor, else the both-slot device image dump. Testkey re-sign the four AVB
        // partitions and stage overlays (or flash stock when not a downgrade).
        let arb_work_dir = ltbox_core::app_paths::work_dir_for("flash_arb");
        let _ = std::fs::remove_dir_all(&arb_work_dir);
        std::fs::create_dir_all(&arb_work_dir)
            .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;
        let device_floors = match device_rollback_floors(edl_floors, fastboot_rollback_floors) {
            Some(floors) => (floors.boot, floors.vbmeta_system),
            None => {
                // Both slots: the active slot alone can miss a higher index committed on the other.
                // The key class is not needed here, so no active slot is passed.
                let device = read_device_vbmeta(session, None, &arb_work_dir)?;
                (device.boot_floor, device.vbs_floor)
            }
        };
        let (overlays, need) = build_testkey_arb_overlays_for_floors(
            fw_dir,
            &arb_work_dir,
            device_floors,
            None,
            false,
            None,
        )?;
        canoe_arb_need = need;
        arb_patched = overlays;
    } else if rb_mode != ltbox_patch::rollback::RollbackMode::Off {
        let arb_work_dir = ltbox_core::app_paths::work_dir_for("flash_arb");
        let _ = std::fs::remove_dir_all(&arb_work_dir);
        std::fs::create_dir_all(&arb_work_dir)
            .map_err(|e| tr_args!("err_arb_work_dir_failed", error = e))?;

        // Per-location device rollback floors by the single floor rule: a classified Fastboot stored
        // floor (after excluding recovery location 1 the lower location is vbmeta_system and the
        // higher is boot) is the floor for both locations; otherwise the component-wise EDL floors.
        // Unclassified layouts require both-slot EDL reads on protected models; unprotected models
        // have no rollback floor.
        let (boot_floor, vbs_floor) =
            match device_rollback_floors(edl_floors, fastboot_rollback_floors) {
                // A model without rollback protection has no floor to check.
                _ if !is_rollback_protected_model(&run.device_model) => (None, None),
                Some(floors) => (Some(floors.boot), Some(floors.vbmeta_system)),
                None => {
                    live_tr!("ARB", "live_arb_edl_dump");
                    // Both slots are read: a device running `_b` can hold a higher
                    // index than the `_a` this flash is about to boot.
                    let device = read_device_vbmeta(session, active_slot, &arb_work_dir)?;
                    (Some(device.boot_floor), Some(device.vbs_floor))
                }
            };

        // (base, on-disk filename, slot label, device floor for this location, XML programs it)
        let label_pairs: [(&str, &str, Option<u64>, bool); 2] = [
            ("boot", "boot.img", boot_floor, rollback_programmed[0]),
            (
                "vbmeta_system",
                "vbmeta_system.img",
                vbs_floor,
                rollback_programmed[1],
            ),
        ];
        for (log_name, filename, loc_floor, xml_programs) in label_pairs {
            let Some(lun) = ltbox_core::partition_lun::lun_for_partition(log_name) else {
                live_tr!("ARB", "live_arb_skip_no_lun", name = log_name);
                if xiaoxin_pro13_flash {
                    let err = tr_args!("err_no_hardcoded_lun", partition = log_name);
                    exit.set(Some(EdlProbeExit::Tolerant));
                    return Err(err);
                }
                continue;
            };
            let source = fw_dir.join(filename);
            if !source.exists() {
                if xml_programs {
                    // A missing input for an image rawprogram will write, not a skip.
                    let err = tr_args!(
                        "err_patch_arb_inspect_failed",
                        image = log_name,
                        error =
                            format!("{} is missing but the rawprogram XML programs it", filename)
                    );
                    ltbox_core::live!("[ARB] {err}");
                    return Err(err);
                }
                live_tr!(
                    "ARB",
                    "live_arb_skip_image_missing",
                    name = log_name,
                    file = source.display().to_string()
                );
                continue;
            }

            // `Off` is already bypassed; On or Auto here.
            let analysis = match ltbox_patch::rollback::analyze_rollback_with_mode(
                &source, loc_floor, rb_mode,
            ) {
                Ok(a) => a,
                Err(e) => {
                    // On/Auto require a reliable rollback decision. Failing open
                    // here would rawprogram stock images that may sit below the
                    // device floor and brick on first boot.
                    let err = tr_args!(
                        "err_patch_arb_inspect_failed",
                        image = log_name,
                        error = e.to_string()
                    );
                    ltbox_core::live!("[ARB] {err}");
                    return Err(err);
                }
            };
            live_tr!(
                "ARB",
                "live_arb_image_status",
                name = log_name,
                image = analysis.image_index.to_string(),
                needs = analysis.needs_patch.to_string()
            );
            if !analysis.needs_patch {
                continue;
            }
            if xiaoxin_pro13_flash {
                exit.set(Some(EdlProbeExit::Tolerant));
                return Err(ltbox_core::i18n::tr("err_flash_xiaoxin_arb_downgrade"));
            }
            let Some(target) = loc_floor else {
                // needs_patch implies a committed device floor under On/Auto;
                // missing one is an internal inconsistency — abort rather than
                // flash an unpatched image that still needs a raised index.
                let err = ltbox_core::i18n::tr("err_patch_arb_target_missing");
                live_tr!("ARB", "live_arb_skip_unknown_device", name = log_name);
                return Err(err);
            };

            // Non-GBL rollback bypass only supports stock keys in KEY_MAP; GBL targets are handled above.
            let key_from_map = match ltbox_patch::key_map::key_spec_for_signed_pubkey(
                analysis.image_info.public_key_sha1.as_deref(),
            ) {
                Ok(spec) => spec,
                Err(sha) => {
                    let err = ltbox_patch::key_map::unresolved_signing_key_error(log_name, &sha);
                    ltbox_core::live!("[ARB] {err}");
                    return Err(err);
                }
            };

            let patched = arb_work_dir.join(format!("{log_name}.arb.img"));
            let is_vbmeta = log_name.starts_with("vbmeta");
            let patch_result = if is_vbmeta {
                // vbmeta always resigns (no add_hash_footer).
                match key_from_map {
                    Some(spec) => {
                        std::fs::copy(&source, &patched)
                            .map_err(|e| format!("copy vbmeta: {e}"))?;
                        ltbox_patch::avb::resign_image(
                            &patched,
                            spec,
                            &analysis.image_info.algorithm,
                            Some(target),
                        )
                        .map_err(|e| format!("resign {log_name}: {e}"))
                    }
                    None => Err(tr_args!(
                        "err_patch_arb_resign_failed",
                        image = log_name,
                        error = "unsigned image; cannot stage required ARB overlay"
                    )),
                }
            } else if analysis.image_info.algorithm == "NONE" {
                std::fs::copy(&source, &patched).map_err(|e| format!("copy chained: {e}"))?;
                ltbox_patch::avb::add_hash_footer(
                    &patched,
                    &analysis.image_info,
                    key_from_map,
                    Some(target),
                )
                .map_err(|e| format!("patch {log_name}: {e}"))
            } else if let Some(spec) = key_from_map {
                std::fs::copy(&source, &patched).map_err(|e| format!("copy chained: {e}"))?;
                ltbox_patch::avb::resign_image(
                    &patched,
                    spec,
                    &analysis.image_info.algorithm,
                    Some(target),
                )
                .map_err(|e| format!("resign {log_name}: {e}"))
            } else {
                Err(tr_args!(
                    "err_patch_arb_resign_failed",
                    image = log_name,
                    error = "unsigned image; cannot stage required ARB overlay"
                ))
            };
            if let Err(e) = patch_result {
                // needs_patch is true: a required overlay must be staged before
                // rawprogram. Log-and-continue would flash the stock image and
                // leave the device exposed to an ARB brick on reboot.
                let err = tr_args!(
                    "live_arb_patch_failed",
                    name = log_name,
                    error = e.to_string()
                );
                ltbox_core::live!("[ARB] {err}");
                return Err(err);
            }

            live_tr!(
                "ARB",
                "live_arb_prepared_patch",
                name = log_name,
                path = patched.display().to_string(),
                target = target.to_string()
            );
            arb_patched.push((flash_target_partition(log_name), lun, patched));
        }
    }

    // A testkey firmware needs the `_arb` root of trust even when its
    // rollback indices remain unchanged. ABL loading was verified above,
    // including a user-supplied replacement. Combine both reasons into one
    // download/write without changing the rollback plan or requiring a wipe.
    let efisp_arb_need = requires_arb_efisp(
        firmware_fingerprint.as_deref(),
        fw_key_class,
        no_efisp_load,
        canoe_arb_need,
    );
    // When LTBox itself re-signs the chain (`canoe_arb_need`), only the pinned
    // `_arb` GBL is known to trust it, so that GBL is still downloaded and
    // written after rawprogram, overriding any packaged efisp image.
    let package_supplies_efisp = package_supplies_efisp(
        target_is_canoe,
        no_efisp_load,
        canoe_arb_need,
        package_ships_efisp(raw_xmls),
    );
    if package_supplies_efisp {
        // Say so only where LTBox would otherwise have written or erased efisp.
        if efisp_arb_need || cfg.modify_region || cfg.wipe {
            live_tr!("Flash", "live_flash_efisp_from_package");
        }
    } else if target_is_canoe && !no_efisp_load && (efisp_arb_need || cfg.modify_region) {
        // A GBL firmware's AVB fingerprint carries no region token; read the region from the firmware
        // vendor_boot's `product_region` DTB marker instead.
        let staged = efisp_suffix_for_vendor_boot(vendor_boot, efisp_arb_need).and_then(|suffix| {
            fetch_efisp_asset(
                suffix,
                &ltbox_core::app_paths::work_dir_for("flash_efisp"),
                "[Flash]",
            )
        });
        let efi_path = match staged {
            Ok(path) => path,
            Err(error) => {
                // No partition writes have started. Release Firehose while
                // preserving EDL for devices that started there for recovery.
                live!("[Flash] {error}");
                return Err(error);
            }
        };
        efisp_efi = Some(efi_path);
    }

    Ok(Overlays {
        arb_patched,
        abl_restore,
        efisp_efi,
        efisp_arb_need,
        package_supplies_efisp,
    })
}

fn abort_transfer(run: &FlashRun<'_>, overlays: &Overlays, session: &mut EdlSession) {
    if run.phases.writes_started() {
        restore_abl_best_effort(session, &overlays.abl_restore);
    }
}

fn phase_7_transfer(
    run: &FlashRun<'_>,
    firmware: &PreparedFirmware,
    plan: &FlashPlan,
    overlays: &Overlays,
    session: &mut EdlSession,
) -> Result<(), FlashError> {
    let FlashRun {
        phases,
        fw_dir,
        no_efisp_load,
        ref cfg,
        ..
    } = *run;
    let PreparedFirmware {
        target_is_canoe,
        verified,
        canoe_abl_snapshot,
        ..
    } = firmware;
    let canoe_abl_snapshot = canoe_abl_snapshot.as_deref();
    let FlashPlan {
        raw_xmls,
        patch_xmls,
        ..
    } = plan;
    live!(
        "[Flash] {} ({})",
        phases.marker(7),
        tr_args!(
            "live_flash_phase3_xml_counts",
            raw = raw_xmls.len().to_string(),
            patch = patch_xmls.len().to_string()
        )
    );
    // The final ABL overlay is brick-critical: if rawprogram or an ARB overlay fails after the
    // firmware's own (Lenovo-key) abl may have landed, the selected testkey abl must still go back,
    // or the device keeps a Lenovo-key bootloader under a testkey-resigned chain. Restore
    // best-effort on those error paths (device stays in EDL for retry); the success-path restore
    // below is fatal.
    // Rollback and overlay planning reopen vbmeta_system by name. Recheck
    // that input and the firmware ABL before rawprogram can start writing.
    if let Some(fw) = verified {
        fw.check_vbmeta(fw_dir)
            .map_err(FlashError::EdlBeforeWrite)?;
    }
    if let Some(expected) = canoe_abl_snapshot
        && std::fs::read(fw_dir.join("abl.elf")).ok().as_deref() != Some(expected)
    {
        return Err(FlashError::EdlBeforeWrite(ltbox_core::i18n::tr(
            "err_abl_efisp_undetermined",
        )));
    }
    if *target_is_canoe {
        validate_canoe_rawprogram(raw_xmls, canoe_abl_snapshot, no_efisp_load)
            .map_err(FlashError::EdlBeforeWrite)?;
    }
    let mode = if cfg.wipe {
        RawprogramMode::Wipe
    } else {
        RawprogramMode::KeepData
    };
    if let Err(e) =
        session.flash_rawprogram_sources(raw_xmls, patch_xmls, mode, canoe_abl_snapshot, || {
            phases.mark_writes_started()
        })
    {
        let err = tr_args!("err_flash_firmware_failed", error = e.to_string());
        abort_transfer(run, overlays, session);
        return Err(FlashError::in_edl(phases, err));
    }
    Ok(())
}

fn phase_8_apply(
    run: &FlashRun<'_>,
    firmware: &PreparedFirmware,
    plan: &FlashPlan,
    overlays: &Overlays,
    session: &mut EdlSession,
) -> Result<Option<String>, FlashError> {
    let FlashRun {
        phases,
        no_efisp_load,
        ref cfg,
        ref device_model,
        ref ll,
        ..
    } = *run;
    let PreparedFirmware {
        target_is_canoe,
        ref firmware_fingerprint,
        ..
    } = *firmware;
    let FlashPlan {
        region_pair,
        getvar_raw,
        ..
    } = plan;
    let Overlays {
        ref arb_patched,
        ref abl_restore,
        ref efisp_efi,
        efisp_arb_need,
        package_supplies_efisp,
    } = *overlays;
    // Phase 8/9 — Apply overlays and activate the target slot.
    live!("[Flash] {}", phases.marker(8));

    // Check the entire final AVB overlay set against the post-rawprogram GPT
    // before writing any member, including the converted vendor_boot and
    // merged vbmeta in the Lenovo/testkey cross-region path.
    let arb_images: Vec<_> = arb_patched
        .iter()
        .map(|(label, lun, image)| ltbox_device::edl::PartitionFlash {
            label,
            image,
            slot: 0,
            lun: *lun,
        })
        .collect();
    if let Err(e) = session.flash_partition_batch(
        &arb_images,
        |label, _| {
            live_tr!("ARB", "live_arb_flash_patched", label = label);
        },
        || phases.mark_writes_started(),
    ) {
        let err = tr_args!(
            "err_flash_arb_partition_failed",
            label = e.partition,
            error = e.source.to_string()
        );
        abort_transfer(run, overlays, session);
        return Err(FlashError::in_edl(phases, err));
    }

    // Write the selected testkey bootloader on abl_a (the device backup in the
    // normal path, or the user's ABL override). The firmware's own abl would
    // re-root the chain to the Lenovo key and reject the re-signed images; a failed restore
    // leaves the device in EDL rather than resetting into that mismatch.
    if let Some((lun, abl_img)) = abl_restore {
        live_tr!("ARB", "live_flash_abl_restore");
        phases.mark_writes_started();
        if let Err(e) = session.flash_partition(&flash_target_partition("abl"), abl_img, 0, *lun) {
            return Err(FlashError::AfterWrite(tr_args!(
                "err_flash_abl_restore_failed",
                error = e.to_string()
            )));
        }
    }

    // efisp GBL, flashed right after the ARB overlays so the testkey chain and its `_arb` root of
    // trust are provisioned together, before best-effort region/country work that can abort in
    // between. A fetched EFI is flashed: the `_arb` variant for a testkey firmware or a re-signed
    // chain, or the normal variant on a cross-region install. A failed write of either fails the
    // run after the remaining steps and the reset: the installed chain cannot boot without it. With no EFI fetched, a same-region wipe strips efisp;
    // other modes leave it untouched.
    let mut efisp_failure = None;
    if target_is_canoe && !no_efisp_load && !package_supplies_efisp {
        let efisp_lun = ltbox_core::partition_lun::lun_for_partition("efisp").unwrap_or(4);
        match efisp_efi {
            Some(efi) => {
                live_tr!("Flash", "live_flash_efisp_flash");
                phases.mark_writes_started();
                if let Err(e) = session.flash_partition("efisp", efi, 0, efisp_lun) {
                    // Every staged GBL is one the installed chain needs to
                    // boot: the `_arb` variant for a testkey or re-signed
                    // chain, the regional one for a cross-region install.
                    // Nothing can be undone here and a retry has to re-enter
                    // EDL anyway, so finish the run and report it as failed.
                    efisp_failure = Some(tr_args!("err_flash_efisp_failed", error = e.to_string()));
                } else {
                    live_debug_tr!("Flash", "live_flash_efisp_flashed");
                }
            }
            None => {
                // A testkey or re-signed chain always fetches the `_arb` GBL,
                // so reaching here with `need` set is an
                // internal inconsistency — fail safe.
                if efisp_arb_need {
                    return Err(FlashError::in_edl(
                        phases,
                        ltbox_core::i18n::tr("err_flash_efisp_arb_missing"),
                    ));
                }
                // Same-region wipe with no re-signing strips
                // the GBL; other modes leave efisp as-is.
                if cfg.wipe && !cfg.modify_region {
                    live_tr!("Flash", "live_flash_efisp_erase");
                    phases.mark_writes_started();
                    if let Err(e) = session.erase_partition_by_name("efisp", 0, efisp_lun) {
                        live_tr!(
                            "Flash",
                            "live_flash_efisp_erase_failed",
                            error = e.to_string()
                        );
                    } else {
                        live_tr!("Flash", "live_flash_efisp_erased");
                    }
                }
            }
        }
    }

    // Overwrite rawprogram's stock vendor_boot/vbmeta with the final region-converted pair. Must
    // run after rawprogram and any ARB overlays, so stock XML entries cannot put the unconverted
    // ROW pair back.
    if let Some(output) = region_pair {
        let vendor_boot_label = flash_target_partition("vendor_boot");
        let vbmeta_label = flash_target_partition("vbmeta");
        let overlays: [(&str, &std::path::Path); 2] = [
            (&vendor_boot_label, output.vendor_boot.as_path()),
            (&vbmeta_label, output.vbmeta.as_path()),
        ];
        let images = overlays
            .into_iter()
            .map(|(label, image)| {
                let lun = ltbox_core::partition_lun::lun_for_partition(label)
                    .ok_or_else(|| tr_args!("err_region_flash_no_lun", label = label))?;
                Ok(ltbox_device::edl::PartitionFlash {
                    label,
                    image,
                    slot: 0,
                    lun,
                })
            })
            .collect::<Result<Vec<_>, String>>()
            .map_err(|message| FlashError::in_edl(phases, message))?;
        session
            .flash_partition_batch(
                &images,
                |label, image| {
                    live_tr!(
                        "Region",
                        "live_region_flashing_final",
                        label = label,
                        path = image.display().to_string()
                    );
                },
                || phases.mark_writes_started(),
            )
            .map_err(|e| {
                tr_args!(
                    "err_region_flash_failed",
                    label = e.partition,
                    error = e.source.to_string()
                )
            })
            .map_err(|message| FlashError::in_edl(phases, message))?;
    }

    // Country-code/channel patch is best-effort after firmware flash. A
    // TB376FC↔TB390FU cross-flash must flip proinfo even when no country target
    // was requested; in that case only proinfo is dumped and flashed.
    let target_code = cfg.country_action.target();
    let flip_proinfo_channel =
        xiaoxin_pro13_cross_model(device_model, firmware_fingerprint.as_deref());
    if target_code.is_some() || flip_proinfo_channel {
        if let Some(target_code) = target_code {
            live_tr!(
                "Flash",
                "live_flash_country_patch_target",
                target = target_code
            );
        }
        let work_dir = ltbox_core::app_paths::work_dir_for("flash_country");
        let _ = std::fs::remove_dir_all(&work_dir);
        let preparation = std::fs::create_dir_all(&work_dir)
            .map_err(|e| tr_args!("err_country_work_dir_failed", error = e.to_string()))
            .and_then(|()| {
                crate::backup::create_backup_dir("flash_firmware", device_model)
                    .map_err(|e| tr_args!("err_country_backup_dir_failed", error = e.to_string()))
            });
        if let Ok(critical_backup) = &preparation {
            // Stash the bootloader's `getvar all` (incl. serialno) next to the
            // backed-up partitions. Empty on an EDL-start flash (no fastboot
            // probe); best-effort, never fatal.
            if !getvar_raw.is_empty() {
                let _ = std::fs::write(critical_backup.join("getvar.txt"), getvar_raw);
            }
            // Country partitions resolve through the static LUN map; start/num come from the device GPT via
            // `dump_partition_by_name`, so no `rawprogram*.x` re-decrypt is needed once the catalog scratch
            // dir is cleaned. Best-effort after a successful flash: a partial country failure warns but still
            // resets (don't strand the device in EDL).
            if let Err(e) = run_country_change(
                session,
                &work_dir,
                critical_backup,
                "flash_firmware",
                firmware_fingerprint.as_deref(),
                device_model,
                firmware_fingerprint.as_deref(),
                target_code,
                flip_proinfo_channel,
                target_code.is_none().then_some(&["proinfo"][..]),
                ll,
                None,
            ) {
                live_tr!("Country", "live_country_warning", error = e);
            }
        } else if let Err(e) = preparation {
            live_tr!("Country", "live_country_warning", error = e);
        }
    }

    // Mark `_a` active before reset. Lenovo rawprograms only target `_a`; without this the SoC may
    // keep booting a previously active `_b` and never run the new firmware.
    phases.mark_writes_started();
    if let Err(e) = session.set_active_slot_a() {
        return Err(FlashError::AfterWrite(tr_args!(
            "err_flash_set_bootable_lun_failed",
            error = e.to_string()
        )));
    }
    Ok(efisp_failure)
}

fn phase_9_reboot(
    run: &FlashRun<'_>,
    session: &mut EdlSession,
    efisp_failure: Option<String>,
) -> Result<(), FlashError> {
    let FlashRun { phases, ref ll, .. } = *run;
    // Phase 9/9 — Reboot to the system.
    live!("[Flash] {}", phases.marker(9));
    session.reset_tolerant();
    if let Some(error) = efisp_failure {
        return Err(FlashError::AfterWrite(error));
    }
    live!("[Flash] {}", ll.flash_completed);
    // Flash succeeded — drop the `work_*` scratch (a mid-flow abort keeps it).
    ltbox_core::app_paths::clean_work_dirs();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XiaoxinRollbackDecision {
    Proceed,
    Downgrade,
    Unreadable,
}

fn xiaoxin_rollback_decision(
    device_floors: Option<(u64, u64)>,
    firmware_indices: Option<(u64, u64)>,
) -> XiaoxinRollbackDecision {
    let (Some((device_boot, device_vbs)), Some((firmware_boot, firmware_vbs))) =
        (device_floors, firmware_indices)
    else {
        return XiaoxinRollbackDecision::Unreadable;
    };
    if device_boot > firmware_boot || device_vbs > firmware_vbs {
        XiaoxinRollbackDecision::Downgrade
    } else {
        XiaoxinRollbackDecision::Proceed
    }
}

/// Select the GBL trust root independently of rollback-index modification.
/// `no_efisp_load` is accepted only after validating the installed ABL bytes.
fn requires_arb_efisp(
    firmware_fingerprint: Option<&str>,
    key_class: ltbox_patch::key_map::KeyClass,
    no_efisp_load: bool,
    rollback_requires_arb: bool,
) -> bool {
    let testkey_firmware = key_class == ltbox_patch::key_map::KeyClass::Testkey
        && firmware_fingerprint.is_some_and(|fp| {
            ltbox_core::model::fingerprint_capabilities(fp).any(|caps| caps.root_uses_gbl)
        });
    !no_efisp_load && (rollback_requires_arb || testkey_firmware)
}

/// `device_abl` defers the choice to the ABL read from the device, which is
/// only offered on a cross-region keep-data run. A no-load run cannot cross
/// regions at all: the efisp GBL it leaves out is what applies the region.
fn validate_canoe_efisp_choice(
    firmware: ltbox_patch::efisp_load::EfispLoad,
    replacement: Option<ltbox_patch::efisp_load::EfispLoad>,
    accepted_no_load: bool,
    device_abl: bool,
    cross_region: bool,
    wipe: bool,
) -> Result<(), String> {
    use ltbox_patch::efisp_load::EfispLoad;
    let effective = replacement.unwrap_or(firmware);
    if effective == EfispLoad::Yes && !accepted_no_load && !device_abl {
        return Ok(());
    }
    if replacement.is_none() && effective == EfispLoad::No {
        let no_load = accepted_no_load && !device_abl && !cross_region;
        let from_device = device_abl && !accepted_no_load && cross_region && !wipe;
        if no_load || from_device {
            return Ok(());
        }
    }
    Err(ltbox_core::i18n::tr(if effective == EfispLoad::No {
        "err_abl_efisp_not_loaded"
    } else {
        "err_abl_efisp_undetermined"
    }))
}

/// Bind the accepted policy to the ABL bytes rawprogram will install. A
/// replacement is independently staged and restored after rawprogram; without
/// one, require a complete ABL input. A no-load run must never program efisp,
/// including through an image entry supplied by the firmware package itself.
fn validate_canoe_rawprogram(
    xmls: &[RawprogramXml],
    expected_abl: Option<&[u8]>,
    no_efisp_load: bool,
) -> Result<(), String> {
    let invalid = || ltbox_core::i18n::tr("err_abl_efisp_undetermined");
    let abl_label = flash_target_partition("abl");
    let mut found_abl = false;
    for xml in xmls {
        let doc = xml.document().map_err(|_| invalid())?;
        for node in doc.descendants() {
            let label = node.attribute("label").unwrap_or("").trim();
            if label != abl_label && label != "efisp" {
                continue;
            }
            let kind = node.tag_name().name();
            if label == abl_label && kind.eq_ignore_ascii_case("erase") && expected_abl.is_some() {
                return Err(invalid());
            }
            if !kind.eq_ignore_ascii_case("program") {
                continue;
            }
            let file = node.attribute("filename").unwrap_or("").trim();
            let sectors = node
                .attribute("num_partition_sectors")
                .unwrap_or("0")
                .parse::<u64>()
                .map_err(|_| invalid())?;
            if file.is_empty() || sectors == 0 {
                continue;
            }
            if label == "efisp" && no_efisp_load {
                return Err(ltbox_core::i18n::tr("err_abl_efisp_not_loaded"));
            }
            if label == abl_label
                && let Some(expected) = expected_abl
            {
                let offset = node
                    .attribute("file_sector_offset")
                    .unwrap_or("0")
                    .parse::<u64>()
                    .map_err(|_| invalid())?;
                // Canoe stock images use 4096-byte UFS sectors. Reject an
                // offset or a truncated program that would change the ABL.
                if offset != 0 || sectors.saturating_mul(4096) < expected.len() as u64 {
                    return Err(invalid());
                }
                let path = ltbox_core::safe_path::safe_join(
                    xml.path().parent().ok_or_else(invalid)?,
                    file,
                )
                .map_err(|_| invalid())?;
                if std::fs::read(path).map_err(|_| invalid())? != expected {
                    return Err(invalid());
                }
                found_abl = true;
            }
        }
    }
    if expected_abl.is_some() && !found_abl {
        return Err(invalid());
    }
    Ok(())
}

/// Rollback checks read `boot.img` / `vbmeta_system.img` by name, but rawprogram writes the file a
/// `program` node names. Require every non-empty `boot` / `vbmeta_system` program entry (label with
/// or without an `_a`/`_b` suffix) to name exactly those files, no directory part.
///
/// Returns whether `[boot, vbmeta_system]` are programmed at all. `Err` is `(label, detail)`.
fn rollback_image_mapping(xmls: &[RawprogramXml]) -> Result<[bool; 2], (String, String)> {
    const CHECKED: [(&str, &str); 2] =
        [("boot", "boot.img"), ("vbmeta_system", "vbmeta_system.img")];
    let mut programmed = [false; 2];
    for xml in xmls {
        let doc = xml
            .document()
            .map_err(|e| ("rawprogram".to_string(), e.to_string()))?;
        for node in doc
            .descendants()
            .filter(|node| node.tag_name().name().eq_ignore_ascii_case("program"))
        {
            let label = node.attribute("label").unwrap_or("").trim();
            let lower = label.to_ascii_lowercase();
            let base = lower
                .strip_suffix("_a")
                .or_else(|| lower.strip_suffix("_b"))
                .unwrap_or(&lower);
            let Some(index) = CHECKED.iter().position(|(name, _)| *name == base) else {
                continue;
            };
            let filename = node.attribute("filename").unwrap_or("").trim();
            // rawprogram skips an empty filename and a missing or zero `num_partition_sectors`
            // (`plan_program_node`); an unparsable count is left for rawprogram to reject.
            let zero_sectors = node
                .attribute("num_partition_sectors")
                .is_none_or(|n| n.trim().parse::<u64>() == Ok(0));
            if filename.is_empty() || zero_sectors {
                continue;
            }
            let expected = CHECKED[index].1;
            if filename != expected {
                return Err((
                    label.to_string(),
                    format!(
                        "{} programs `{filename}`, rollback checks read `{expected}`",
                        xml.path().display()
                    ),
                ));
            }
            programmed[index] = true;
        }
    }
    Ok(programmed)
}

/// True when a rawprogram XML programs a non-empty, existing image into
/// `efisp`, so rawprogram itself provisions the partition. Any read/parse
/// failure or unsafe path for an entry counts as not shipped, and so does any
/// `<erase label="efisp">`: rawprogram runs entries in order, so an erase can
/// leave the partition empty after the program.
fn package_ships_efisp(xmls: &[RawprogramXml]) -> bool {
    let mut programs = false;
    for xml in xmls {
        let Some(dir) = xml.path().parent() else {
            continue;
        };
        let Ok(doc) = xml.document() else {
            return false;
        };
        for node in doc.descendants() {
            if node.attribute("label").unwrap_or("").trim() != "efisp" {
                continue;
            }
            let kind = node.tag_name().name();
            if kind.eq_ignore_ascii_case("erase") {
                return false;
            }
            if kind.eq_ignore_ascii_case("program") && efisp_program_ships_image(dir, node) {
                programs = true;
            }
        }
    }
    programs
}

/// Whether one `<program label="efisp">` entry writes a real image.
fn efisp_program_ships_image(dir: &std::path::Path, node: roxmltree::Node<'_, '_>) -> bool {
    let file = node.attribute("filename").unwrap_or("").trim();
    let sectors = node
        .attribute("num_partition_sectors")
        .unwrap_or("0")
        .trim()
        .parse::<u64>()
        .unwrap_or(0);
    if file.is_empty() || sectors == 0 {
        return false;
    }
    ltbox_core::safe_path::safe_join(dir, file).is_ok_and(|path| path.is_file())
}

/// Skip the separate GBL download/write and the efisp erase when the firmware
/// package already provisions efisp through rawprogram. Not applicable when
/// LTBox re-signs the chain itself: only the pinned `_arb` GBL is known to
/// trust that chain.
fn package_supplies_efisp(
    target_is_canoe: bool,
    no_efisp_load: bool,
    ltbox_resigns_chain: bool,
    package_ships_efisp: bool,
) -> bool {
    target_is_canoe && !no_efisp_load && !ltbox_resigns_chain && package_ships_efisp
}

fn firmware_rollback_indices(fw_dir: &std::path::Path) -> Result<RollbackIndices, String> {
    let index = |name: &str| {
        ltbox_patch::avb::extract_image_avb_info(&fw_dir.join(format!("{name}.img")))
            .map(|info| info.rollback_index)
            .map_err(|e| tr_args!("err_patch_arb_inspect_failed", image = name, error = e))
    };
    Ok(RollbackIndices {
        boot: index("boot")?,
        vbmeta_system: index("vbmeta_system")?,
    })
}

fn validate_no_efisp_rollback(
    firmware: RollbackIndices,
    floors: RollbackIndices,
    manual: Option<RollbackIndices>,
) -> Result<(), String> {
    if firmware.boot < floors.boot
        || firmware.vbmeta_system < floors.vbmeta_system
        || manual.is_some_and(|targets| targets != firmware)
    {
        Err(ltbox_core::i18n::tr("err_flash_no_efisp_rollback"))
    } else {
        Ok(())
    }
}

/// One Fastboot probe step. A selection error (several devices, or not the
/// chosen one) aborts the flash with the error; any other failure only means
/// Fastboot is not reachable yet.
fn fastboot_probe_step<T>(
    result: Result<T, ltbox_device::fastboot::FastbootError>,
) -> Result<Option<T>, String> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if crate::workers::edl_transition::is_fastboot_selection_error(&error) => Err(
            tr_args!("err_fastboot_open_failed", error = error.to_string()),
        ),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::fastboot_probe_step;
    use super::{XiaoxinRollbackDecision, xiaoxin_rollback_decision};
    use ltbox_device::fastboot::FastbootError;

    #[test]
    fn early_fastboot_error_recovers_only_an_active_bridge() {
        for (started_in_fastboot, handed_off, expected) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut reboot = false;
            let result: Result<(), ()> = (|| {
                let mut guard = super::AbortGuard::new((), |_| {
                    reboot = super::should_reboot_fastboot_to_system_after_pre_edl_abort(
                        started_in_fastboot,
                    );
                });
                if handed_off {
                    guard.disarm();
                }
                Err(())?;
                Ok(())
            })();
            assert!(result.is_err());
            assert_eq!(reboot, expected);
        }
    }

    #[test]
    fn edl_error_respects_start_policy_and_first_write() {
        use super::EdlProbeExit::{ResetToEdl, Tolerant};
        for (edl_start, policy, write, expected) in [
            (false, None, false, Some(Tolerant)),
            (true, None, false, Some(ResetToEdl)),
            (true, Some(Tolerant), false, Some(Tolerant)),
            (false, None, true, None),
            (true, Some(Tolerant), true, None),
        ] {
            let phases = super::PhaseReporter::from_labels(vec!["flash".into()]);
            let mut action = None;
            let result: Result<(), ()> = (|| {
                let _guard = super::AbortGuard::new((), |_| {
                    action = super::pre_write_exit(&phases, edl_start, policy);
                });
                if write {
                    phases.mark_writes_started();
                }
                Err(())?;
                Ok(())
            })();
            assert!(result.is_err());
            assert_eq!(action, expected);
        }
    }

    #[test]
    fn firmware_recheck_binds_identity_and_vbmeta_bytes() {
        use avbtool_rs::builder::{PropertySpec, VbmetaImageArgs, make_vbmeta_image};
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let image = folder.join("vbmeta_system.img");
        let write_image = |build: &str| {
            make_vbmeta_image(
                &image,
                &VbmetaImageArgs {
                    algorithm_name: "NONE".into(),
                    key_spec: None,
                    public_key_metadata: None,
                    rollback_index: 1,
                    flags: 0,
                    rollback_index_location: 3,
                    properties: vec![PropertySpec {
                        key: "com.android.build.system.fingerprint".into(),
                        value: build.as_bytes().to_vec(),
                    }],
                    kernel_cmdlines: vec![],
                    extra_descriptors: vec![],
                    include_descriptors_from_images: vec![],
                    chain_partitions: vec![],
                    release_string: None,
                    append_to_release_string: None,
                    padding_size: 4096,
                },
            )
            .unwrap()
        };
        write_image("brand/product/device:14/first/1:user/release-keys");
        std::fs::write(folder.join("abl.elf"), b"unknown").unwrap();
        let approved = super::FirmwareIdentity::inspect(folder, Some(b"unknown")).unwrap();
        let verified = super::verify_firmware(folder, &approved).unwrap();
        verified.check_vbmeta(folder).unwrap();
        // While verified, the image cannot be rewritten in place.
        #[cfg(windows)]
        assert!(std::fs::write(&image, b"changed").is_err());
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("vbmeta_system.img"), b"changed").unwrap();
        assert!(verified.check_vbmeta(other.path()).is_err());
        drop(verified);
        let mut stale = approved.clone();
        stale.efisp_load = ltbox_patch::efisp_load::EfispLoad::Yes;
        assert!(super::verify_firmware(folder, &stale).is_err());
        write_image("brand/product/device:14/second/2:user/release-keys");
        assert!(super::verify_firmware(folder, &approved).is_err());
    }

    #[test]
    fn user_abl_stage_survives_source_replacement_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("abl.elf");
        std::fs::write(&source, b"original").unwrap();
        let staged = super::copy_user_abl(&source, String::new).unwrap();
        std::fs::write(&source, b"replacement").unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"original");
        std::fs::remove_file(&source).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"original");
    }

    #[test]
    fn non_gbl_user_abl_rejects_invalid_or_missing_input() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("abl.elf");
        assert!(super::stage_user_abl(&source, false).is_err());
        std::fs::write(&source, b"invalid").unwrap();
        assert!(super::stage_user_abl(&source, false).is_err());
    }

    #[test]
    fn fastboot_probe_selection_errors_abort_and_others_read_unreachable() {
        for error in [
            FastbootError::MultipleDevices,
            FastbootError::AmbiguousTarget,
            FastbootError::TargetMismatch {
                expected: "A".into(),
                found: "B".into(),
            },
            FastbootError::Selection("refused".into()),
        ] {
            // The text goes through the locale table, so only the abort is pinned.
            let outcome = fastboot_probe_step::<()>(Err(error));
            assert!(outcome.is_err(), "{outcome:?}");
        }
        for error in [
            FastbootError::DeviceNotFound,
            FastbootError::Usb("gone".into()),
            FastbootError::CommandFailed("getvar".into()),
        ] {
            assert_eq!(fastboot_probe_step::<()>(Err(error)), Ok(None));
        }
        assert_eq!(fastboot_probe_step(Ok(7)), Ok(Some(7)));
    }

    use crate::arb_overlay::{
        EFISP_EXPECTED_ASSETS, EFISP_GBL_RELEASE_TAG, efisp_expected_asset, efisp_expected_sha256,
        verify_efisp_asset,
    };

    #[test]
    fn testkey_gbl_firmware_requires_arb_efisp_without_index_changes() {
        use ltbox_patch::efisp_load::EfispLoad::{No, Yes};
        use ltbox_patch::key_map::KeyClass::{Lenovo, Testkey, Unknown};

        for model in ["TB323FU", "TB324ZC"] {
            let fp = format!("Lenovo/{model}/{model}:15/build:user/release-keys");
            for (firmware, replacement, no_load) in
                [(Yes, None, false), (No, Some(Yes), false), (No, None, true)]
            {
                super::validate_canoe_efisp_choice(
                    firmware,
                    replacement,
                    no_load,
                    false,
                    false,
                    false,
                )
                .unwrap();
                for rollback_need in [false, true] {
                    assert_eq!(
                        super::requires_arb_efisp(Some(&fp), Testkey, no_load, rollback_need),
                        !no_load,
                        "{model}, {firmware:?}, {replacement:?}, rollback={rollback_need}"
                    );
                }
            }
            for key in [Lenovo, Unknown] {
                assert!(!super::requires_arb_efisp(Some(&fp), key, false, false));
                assert!(super::requires_arb_efisp(Some(&fp), key, false, true));
            }
        }
        for fp in [
            None,
            Some("Lenovo/TB320FC/TB320FC:15/build:user/test-keys"),
            Some("Lenovo/TB324ZCextra/device:15/build:user/test-keys"),
        ] {
            assert!(!super::requires_arb_efisp(fp, Testkey, false, false));
        }
    }

    #[test]
    fn cross_region_never_runs_without_an_efisp_loading_abl() {
        use ltbox_patch::efisp_load::EfispLoad::{No, Undetermined, Yes};
        let check = super::validate_canoe_efisp_choice;

        // A no-load run leaves out the efisp GBL that applies the region.
        for wipe in [false, true] {
            assert!(check(No, None, true, false, true, wipe).is_err());
        }
        // Deferring to the device ABL is a cross-region keep-data route only,
        // and only in place of a firmware ABL known not to load efisp.
        check(No, None, false, true, true, false).unwrap();
        assert!(check(No, None, false, true, true, true).is_err());
        assert!(check(No, None, false, true, false, false).is_err());
        assert!(check(No, None, true, true, true, false).is_err());
        for firmware in [Yes, Undetermined] {
            assert!(check(firmware, None, false, true, true, false).is_err());
        }
        assert!(check(No, Some(Yes), false, true, true, false).is_err());
        // An efisp-loading ABL crosses regions with or without a wipe.
        for wipe in [false, true] {
            check(Yes, None, false, false, true, wipe).unwrap();
            check(No, Some(Yes), false, false, true, wipe).unwrap();
        }
    }

    #[test]
    fn rollback_image_mapping_requires_the_names_the_checks_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut n = 0;
        let mut xml = |body: &str| {
            n += 1;
            let path = dir.path().join(format!("rawprogram{n}.xml"));
            std::fs::write(&path, format!("<data>{body}</data>")).unwrap();
            super::RawprogramXml::read(&path).unwrap()
        };
        let map = |p: &super::RawprogramXml| super::rollback_image_mapping(std::slice::from_ref(p));

        let good = xml(
            r#"<program num_partition_sectors="8" label="boot_a" filename="boot.img"/>
            <program num_partition_sectors="8" label="boot_b" filename="boot.img"/>
            <program num_partition_sectors="8" label="vbmeta_system" filename="vbmeta_system.img"/>
            <program num_partition_sectors="8" label="init_boot_a" filename="init_boot.img"/>
            <program num_partition_sectors="8" label="vbmeta_a" filename="vbmeta.img"/>"#,
        );
        assert_eq!(map(&good), Ok([true, true]));
        assert_eq!(
            map(&xml(
                r#"<program num_partition_sectors="8" label="boot_a" filename=""/><erase label="vbmeta_system_a"/>"#
            )),
            Ok([false, false])
        );
        assert_eq!(
            map(&xml(
                r#"<program num_partition_sectors="8" label="boot_a" filename="boot.img"/>"#
            )),
            Ok([true, false])
        );
        // rawprogram skips zero-sector and count-less nodes, so the check does too.
        assert_eq!(
            map(&xml(
                r#"<program num_partition_sectors="0" label="boot_b" filename="boot_other.img"/>
                <program label="vbmeta_system_a" filename="other.img"/>"#
            )),
            Ok([false, false])
        );
        for bad in [
            r#"<program num_partition_sectors="8" label="boot_a" filename="boot_signed.img"/>"#,
            r#"<program num_partition_sectors="8" label="boot_b" filename="img/boot.img"/>"#,
            r#"<program num_partition_sectors="8" label="vbmeta_system_a" filename="vbmeta_system_x.img"/>"#,
            r#"<program num_partition_sectors="8" label="Boot_A" filename="BOOT.IMG"/>"#,
        ] {
            assert!(map(&xml(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn package_ships_efisp_requires_a_real_program_entry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("efisp.img"), b"gbl").unwrap();
        let mut n = 0;
        let mut xml = |body: &str| {
            n += 1;
            let path = dir.path().join(format!("rawprogram{n}.xml"));
            std::fs::write(&path, format!("<data>{body}</data>")).unwrap();
            super::RawprogramXml::read(&path).unwrap()
        };
        let ships = |p: &super::RawprogramXml| super::package_ships_efisp(std::slice::from_ref(p));

        let good =
            xml(r#"<program label="efisp" filename="efisp.img" num_partition_sectors="768"/>"#);
        assert!(ships(&good));
        assert!(!ships(&xml(
            r#"<program label="efisp" filename="" num_partition_sectors="768"/>"#
        )));
        assert!(!ships(&xml(
            r#"<program label="efisp" filename="efisp.img" num_partition_sectors="0"/>"#
        )));
        assert!(!ships(&xml(
            r#"<program label="efisp" filename="missing.img" num_partition_sectors="768"/>"#
        )));
        assert!(!ships(&xml(
            r#"<program label="efisp_b" filename="efisp.img" num_partition_sectors="768"/>"#
        )));
        assert!(!ships(&xml(
            r#"<program label="xefisp" filename="efisp.img" num_partition_sectors="768"/>"#
        )));
        assert!(!ships(&xml(
            r#"<erase label="efisp" filename="efisp.img" num_partition_sectors="768"/>"#
        )));
        let other =
            xml(r#"<program label="abl_a" filename="efisp.img" num_partition_sectors="1"/>"#);
        assert!(!ships(&other));
        assert!(!ships(&xml(
            r#"<program label="efisp" filename="../efisp.img" num_partition_sectors="768"/>"#
        )));
        assert!(super::RawprogramXml::read(&dir.path().join("absent.xml")).is_err());
        assert!(super::package_ships_efisp(&[other.clone(), good.clone()]));
        // An efisp erase anywhere can leave the partition empty after the program.
        assert!(!ships(&xml(
            r#"<program label="efisp" filename="efisp.img" num_partition_sectors="768"/><erase label="efisp" num_partition_sectors="768"/>"#
        )));
        let erase = xml(r#"<erase label="efisp" num_partition_sectors="768"/>"#);
        assert!(!super::package_ships_efisp(&[good, erase]));
    }

    #[test]
    fn package_supplies_efisp_only_without_ltbox_resigning() {
        assert!(super::package_supplies_efisp(true, false, false, true));
        assert!(!super::package_supplies_efisp(false, false, false, true));
        assert!(!super::package_supplies_efisp(true, true, false, true));
        assert!(!super::package_supplies_efisp(true, false, true, true));
        assert!(!super::package_supplies_efisp(true, false, false, false));
    }

    #[test]
    fn rawprogram_must_install_the_verified_abl_and_not_program_no_load_efisp() {
        let dir = tempfile::tempdir().unwrap();
        let xml = dir.path().join("rawprogram4.xml");
        let expected = b"verified ABL";
        std::fs::write(dir.path().join("abl.elf"), expected).unwrap();
        std::fs::write(dir.path().join("other.elf"), b"different ABL").unwrap();
        let check = |file: &str, offset: u64, extra: &str| {
            std::fs::write(&xml, format!(
                r#"<data><program label="abl_a" filename="{file}" num_partition_sectors="256" file_sector_offset="{offset}"/>{extra}</data>"#
            )).unwrap();
            super::validate_canoe_rawprogram(
                &[super::RawprogramXml::read(&xml).unwrap()],
                Some(expected),
                true,
            )
        };
        assert!(check("abl.elf", 0, "").is_ok());
        assert!(check("other.elf", 0, "").is_err());
        assert!(check("abl.elf", 1, "").is_err());
        assert!(check("", 0, "").is_err());
        assert!(
            check(
                "abl.elf",
                0,
                r#"<program label="efisp" filename="gbl.efi" num_partition_sectors="1"/>"#
            )
            .is_err()
        );
        assert!(
            check(
                "abl.elf",
                0,
                r#"<program label="efisp" filename="" num_partition_sectors="768"/>"#
            )
            .is_ok()
        );
    }

    #[test]
    fn canoe_requires_verified_override_or_explicit_no_load_decision() {
        use ltbox_patch::efisp_load::EfispLoad::{No, Undetermined, Yes};
        // Same-region runs: the device ABL and the wipe flag play no part.
        let check = |firmware, replacement, no_load| {
            super::validate_canoe_efisp_choice(firmware, replacement, no_load, false, false, false)
        };
        for firmware in [Yes, No, Undetermined] {
            assert!(check(firmware, Some(Yes), false).is_ok());
            for replacement in [No, Undetermined] {
                assert!(check(firmware, Some(replacement), false).is_err());
                assert!(check(firmware, Some(replacement), true).is_err());
            }
        }
        assert!(check(Yes, None, false).is_ok());
        assert!(check(No, None, true).is_ok());
        assert!(check(No, None, false).is_err());
        assert!(check(Undetermined, None, true).is_err());
        assert!(check(Yes, None, true).is_err());
    }

    #[test]
    fn no_load_route_rejects_either_downgrade_and_any_manual_change() {
        use ltbox_patch::rollback::RollbackIndices;
        let firmware = RollbackIndices {
            boot: 10,
            vbmeta_system: 7,
        };
        for floors in [
            RollbackIndices {
                boot: 11,
                vbmeta_system: 7,
            },
            RollbackIndices {
                boot: 10,
                vbmeta_system: 8,
            },
        ] {
            assert!(super::validate_no_efisp_rollback(firmware, floors, None).is_err());
        }
        assert!(super::validate_no_efisp_rollback(firmware, firmware, None).is_ok());
        assert!(super::validate_no_efisp_rollback(firmware, firmware, Some(firmware)).is_ok());
        assert!(
            super::validate_no_efisp_rollback(
                firmware,
                firmware,
                Some(RollbackIndices {
                    boot: 12,
                    vbmeta_system: 7
                })
            )
            .is_err()
        );
    }

    #[test]
    fn xiaoxin_rollback_decision_fails_closed_and_rejects_either_downgrade() {
        assert_eq!(
            xiaoxin_rollback_decision(Some((11, 7)), Some((10, 7))),
            XiaoxinRollbackDecision::Downgrade
        );
        assert_eq!(
            xiaoxin_rollback_decision(Some((10, 8)), Some((10, 7))),
            XiaoxinRollbackDecision::Downgrade
        );
        assert_eq!(
            xiaoxin_rollback_decision(Some((10, 7)), Some((10, 8))),
            XiaoxinRollbackDecision::Proceed
        );
        assert_eq!(
            xiaoxin_rollback_decision(None, Some((10, 8))),
            XiaoxinRollbackDecision::Unreadable
        );
        assert_eq!(
            xiaoxin_rollback_decision(Some((10, 7)), None),
            XiaoxinRollbackDecision::Unreadable
        );
    }

    #[test]
    fn maps_suffix_to_exact_asset_name() {
        assert_eq!(
            efisp_expected_asset("_prc.efi"),
            Some("generic_superfastboot_prc.efi")
        );
        assert_eq!(
            efisp_expected_asset("_prc_arb.efi"),
            Some("generic_superfastboot_prc_arb.efi")
        );
        assert_eq!(
            efisp_expected_asset("_row.efi"),
            Some("generic_superfastboot_row.efi")
        );
        assert_eq!(
            efisp_expected_asset("_row_arb.efi"),
            Some("generic_superfastboot_row_arb.efi")
        );
        assert_eq!(efisp_expected_asset("_prc.elf"), None);
        assert_eq!(efisp_expected_asset("generic_superfastboot_prc.efi"), None);
    }

    #[test]
    fn expected_hashes_cover_all_accepted_assets() {
        assert_eq!(EFISP_GBL_RELEASE_TAG, "6.2.192-mod2");
        assert_eq!(EFISP_EXPECTED_ASSETS.len(), 4);
        for (name, hash) in EFISP_EXPECTED_ASSETS {
            assert_eq!(hash.len(), 64, "{name} hash length");
            assert!(
                hash.chars().all(|c| c.is_ascii_hexdigit()),
                "{name} hash is not hex"
            );
            assert_eq!(efisp_expected_sha256(name), Some(*hash));
        }
        assert_eq!(efisp_expected_sha256("unknown.efi"), None);
    }

    #[test]
    fn verify_rejects_unknown_name_and_hash_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("generic_superfastboot_prc.efi");
        std::fs::write(&path, b"ltbox-efisp-hash-fixture").expect("write");
        // Body is not the pinned release asset, so the pinned hash must refuse.
        assert!(verify_efisp_asset(&path, "generic_superfastboot_prc.efi").is_err());
        assert!(efisp_expected_sha256("not-a-real-asset.efi").is_none());
        assert!(verify_efisp_asset(&path, "not-a-real-asset.efi").is_err());
    }
}
