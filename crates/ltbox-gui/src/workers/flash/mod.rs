//! Firmware flash worker: validate the firmware folder, route to EDL, apply region /
//! rollback / country / wipe modifications, and flash every image (incl. the GBL ARB-overlay
//! path).

use crate::{
    ConnectionStatus, CountryPatchProgress, FirmwareIdentity, LiveLabels, PhaseReporter,
    WorkflowConfig, build_testkey_arb_overlays_for_floors, efisp_suffix_for_vendor_boot,
    fetch_efisp_asset, find_firmware_loader, fingerprint_token_match, flash_target_partition,
    is_rollback_protected_model, open_edl_session, transition_to_edl,
};
use ltbox_core::{live, live_debug_tr, live_tr, tr_args};
use ltbox_device::controller::Slot;

fn require_firmware_loader(
    loader: Option<std::path::PathBuf>,
) -> std::result::Result<std::path::PathBuf, String> {
    loader.ok_or_else(|| ltbox_core::i18n::tr("live_edl_loader_missing"))
}

fn should_reboot_fastboot_to_system_after_pre_edl_abort(started_in_fastboot: bool) -> bool {
    !started_in_fastboot
}

pub(crate) fn reboot_fastboot_to_system_after_pre_edl_abort(started_in_fastboot: bool) {
    if !should_reboot_fastboot_to_system_after_pre_edl_abort(started_in_fastboot) {
        return;
    }
    if !ltbox_device::fastboot::FastbootDevice::check_device() {
        return;
    }
    live_tr!("Fastboot", "live_fastboot_rebooting_system");
    match ltbox_device::fastboot::FastbootDevice::open() {
        Ok(mut dev) => {
            if let Err(e) = dev.reboot() {
                live_tr!(
                    "Fastboot",
                    "live_fastboot_reboot_failed",
                    error = e.to_string()
                );
            }
        }
        Err(e) => {
            live_tr!(
                "Fastboot",
                "err_fastboot_open_failed",
                error = e.to_string()
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LenovoFirmwareDevicePolicy {
    AbortUnknown,
    KeepLenovo,
    ResignTestkey,
}

/// Decide how a Lenovo-key firmware is handled from the device's active-slot vbmeta_system key
/// class. vbmeta_system may use either bundled testkey size while the root vbmeta uses
/// testkey_rsa4096, so its exact spec must not gate the testkey re-sign path. A user-supplied
/// testkey ABL selects that path regardless of the class.
fn lenovo_firmware_device_policy(
    device_vbs_class: ltbox_patch::key_map::KeyClass,
    user_abl_supplied: bool,
) -> LenovoFirmwareDevicePolicy {
    if user_abl_supplied {
        return LenovoFirmwareDevicePolicy::ResignTestkey;
    }
    match device_vbs_class {
        ltbox_patch::key_map::KeyClass::Unknown => LenovoFirmwareDevicePolicy::AbortUnknown,
        ltbox_patch::key_map::KeyClass::Lenovo => LenovoFirmwareDevicePolicy::KeepLenovo,
        ltbox_patch::key_map::KeyClass::Testkey => LenovoFirmwareDevicePolicy::ResignTestkey,
    }
}

fn effective_flash_rollback_mode(
    mode: ltbox_patch::rollback::RollbackMode,
    target_is_canoe: bool,
    xiaoxin_pro13_flash: bool,
) -> ltbox_patch::rollback::RollbackMode {
    use ltbox_patch::rollback::RollbackMode;
    if xiaoxin_pro13_flash || (target_is_canoe && mode == RollbackMode::On) {
        RollbackMode::Auto
    } else {
        mode
    }
}

/// The one device rollback floor rule, shared by every flash path.
///
/// A classified Fastboot stored floor, when present, is the floor for both locations; image
/// indices read from the device are not combined with it. Otherwise the floor is the device-image
/// floor (`edl`: the per-location maximum over both slots). With neither, `None`: the caller reads
/// the device images itself, or has no floor on an unprotected model.
fn device_rollback_floors(
    edl: Option<(u64, u64)>,
    fastboot: Option<ltbox_patch::rollback::FastbootRollbackFloors>,
) -> Option<ltbox_patch::rollback::RollbackIndices> {
    let (boot, vbmeta_system) = match (fastboot, edl) {
        (Some(f), _) => (f.boot_index, f.vbmeta_system_index),
        (None, Some(floors)) => floors,
        (None, None) => return None,
    };
    Some(ltbox_patch::rollback::RollbackIndices {
        boot,
        vbmeta_system,
    })
}

use ltbox_core::model::{RollbackPolicy, SUPPORTED_MODELS, capabilities, fingerprint_capabilities};

fn xiaoxin_pro13_token(text: &str) -> Option<&'static str> {
    ltbox_core::model::XIAOXIN_PRO13_MODELS
        .into_iter()
        .find(|model| {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|token| token.eq_ignore_ascii_case(model))
        })
}

fn xiaoxin_pro13_cross_model(device_model: &str, firmware_fingerprint: Option<&str>) -> bool {
    matches!(
        (
            xiaoxin_pro13_token(device_model),
            firmware_fingerprint.and_then(xiaoxin_pro13_token),
        ),
        (Some(device), Some(firmware)) if !device.eq_ignore_ascii_case(firmware)
    )
}

fn supported_model_identity_match(fingerprint: &str, model: &str) -> bool {
    if ltbox_core::model::is_xiaoxin_pro13_model(model) {
        xiaoxin_pro13_token(fingerprint).is_some_and(|token| token.eq_ignore_ascii_case(model))
    } else {
        fingerprint_token_match(fingerprint, model)
    }
}

/// The model an EDL-start flash runs as, from the device's vbmeta_system
/// fingerprints (both slots) and the target firmware's.
///
/// The device's model wins, preferring a slot the firmware also names. `Err`
/// carries the device model that was found, if any, and means abort: no model
/// was identified, or the firmware does not name it.
///
/// `skip_model_check` drops the comparison: a device model is accepted whatever
/// the firmware names, and a device naming no model (a custom ROM) runs as the
/// firmware's. With no model on either side it returns `""`, which resolves to
/// the generic profile (rollback-protected, so the floors are still read).
/// Slots naming different models are not compared either: the first one read
/// wins. User decision: the setting never aborts on model identity.
fn edl_start_model(
    device_fps: &[String],
    firmware_fp: Option<&str>,
    skip_model_check: bool,
) -> Result<&'static str, Option<&'static str>> {
    let names_firmware =
        |model: &str| firmware_fp.is_some_and(|fw| fingerprint_token_match(fw, model));
    let mut device_model = None;
    'find: for fp in device_fps {
        for model in SUPPORTED_MODELS {
            if supported_model_identity_match(fp, model) {
                if names_firmware(model) {
                    device_model = Some(model);
                    break 'find;
                }
                device_model.get_or_insert(model);
            }
        }
    }
    match device_model {
        Some(model) if skip_model_check || names_firmware(model) => Ok(model),
        None if skip_model_check => Ok(firmware_fp
            .and_then(|fw| {
                SUPPORTED_MODELS
                    .into_iter()
                    .find(|model| supported_model_identity_match(fw, model))
            })
            .unwrap_or("")),
        other => Err(other),
    }
}

/// EDL-start device identity + rollback floor, read over the open EDL session.
struct EdlStartProbe {
    /// Device model token recovered from the vbmeta_system fingerprint, or empty
    /// when no supported SKU token matched.
    model_token: String,
    /// Component-wise device rollback floors `(boot, vbmeta_system)` (the MAX of each location
    /// across both slots), or `None` for a model without rollback protection (TB322FC, TB324ZC).
    rollback_floors: Option<(u64, u64)>,
}

/// How the caller leaves the session after a failed EDL-start probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EdlProbeExit {
    /// Stay in EDL so the user can retry without a power-cycle.
    ResetToEdl,
    /// Xiaoxin Pro 13 without readable rollback floors: release the session
    /// with `reset_tolerant`.
    Tolerant,
}

/// A failed EDL-start probe. The exit is decided where the failure is known,
/// never by comparing the translated message afterwards.
#[derive(Debug)]
struct EdlProbeError {
    message: String,
    exit: EdlProbeExit,
}

impl From<String> for EdlProbeError {
    fn from(message: String) -> Self {
        Self {
            message,
            exit: EdlProbeExit::ResetToEdl,
        }
    }
}

/// The unreadable-floor error for a Xiaoxin target, the generic AVB error
/// otherwise.
fn edl_probe_floor_error(xiaoxin: bool) -> EdlProbeError {
    if xiaoxin {
        EdlProbeError {
            message: ltbox_core::i18n::tr("err_flash_xiaoxin_arb_floor_unreadable"),
            exit: EdlProbeExit::Tolerant,
        }
    } else {
        ltbox_core::i18n::tr("err_flash_edl_avb_invalid").into()
    }
}

/// Read the device model and committed rollback floors on an EDL-start flash by dumping both
/// slots (the active slot is unknown and the inactive slot's images may not parse). Returns `Err`
/// (the caller resets back into EDL and aborts) when neither slot yields a valid vbmeta_system,
/// the recovered model does not match the target firmware, or, for a rollback-protected model,
/// no valid boot + vbmeta_system pair is found.
fn read_edl_start_device(
    session: &mut ltbox_device::edl::EdlSession,
    firmware_fp: Option<&str>,
) -> std::result::Result<EdlStartProbe, EdlProbeError> {
    let work_dir = ltbox_core::app_paths::work_dir_for("flash_edl_probe");
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| tr_args!("err_edl_probe_work_dir_failed", error = e))?;

    // Model + vbmeta_system floor: dump vbmeta_system from both slots; it carries the build
    // fingerprint and the per-location rollback index. A device left mid-cross-flash can have one
    // slot on a different SKU, so keep every fingerprint that parses.
    let mut device_fps: Vec<String> = Vec::new();
    let mut vbs_idx: [Option<u64>; 2] = [None, None];
    for (i, slot) in ["_a", "_b"].into_iter().enumerate() {
        let part = format!("vbmeta_system{slot}");
        let Some(lun) = ltbox_core::partition_lun::lun_for_partition(&part) else {
            continue;
        };
        // As in `read_device_vbmeta`, a failed dump is not evidence that the
        // slot is absent — the model and the ARB floor are both derived from
        // whichever slots answer here.
        if let Some(info) = dump_avb_info(session, &part, lun, &work_dir)? {
            if let Some(fp) = ltbox_patch::avb::build_fingerprint(&info) {
                device_fps.push(fp);
            }
            vbs_idx[i] = Some(info.rollback_index);
        }
    }
    // "Skip model check": a device that names no model still runs, as the
    // firmware's model or the generic profile (`edl_start_model`). A
    // rollback-protected profile still needs readable floors below.
    let skip_model_check = ltbox_core::model::skip_model_check();
    if device_fps.is_empty() && !skip_model_check {
        return Err(edl_probe_floor_error(
            firmware_fp.and_then(xiaoxin_pro13_token).is_some(),
        ));
    }

    // Recover the model token, preferring a slot whose SKU the target firmware also names (a
    // mid-cross-flash device can carry a stale slot). EDL-start has no other model source, so an
    // unrecognized device, a firmware without a fingerprint, or a mismatch aborts (the caller resets
    // to EDL) rather than flash blind: ARB/region gates key off the model and would silently stay
    // off for an unidentified device.
    let model_token = match edl_start_model(&device_fps, firmware_fp, skip_model_check) {
        Ok(model) => model.to_string(),
        Err(device_model) => {
            live_tr!(
                "Flash",
                "live_rescue_model_mismatch_abort",
                device = device_model
                    .map(str::to_string)
                    .unwrap_or_else(|| device_fps.join(", ")),
                fingerprint = firmware_fp.unwrap_or("").to_string()
            );
            return Err(ltbox_core::i18n::tr("err_flash_model_mismatch_pre_edl").into());
        }
    };
    if skip_model_check {
        live_tr!("Flash", "live_model_check_skipped_setting");
    } else {
        live_tr!("Flash", "live_rescue_model_check_ok");
    }

    // Models without rollback protection (TB322FC, TB324ZC) have no index to read.
    if !capabilities(&model_token).rollback.is_protected() {
        return Ok(EdlStartProbe {
            model_token,
            rollback_floors: None,
        });
    }

    // Rollback floor: vbmeta_system was read above; dump boot from both slots and take the
    // per-location MAX across slots. Indices are per-location and the slots can hold different
    // images, so one slot can underestimate a location (GBL models re-sign each location to its
    // own floor). Each location must parse on at least one slot.
    live_tr!("ARB", "live_arb_edl_dump");
    let mut boot_idx: [Option<u64>; 2] = [None, None];
    for (i, slot) in ["_a", "_b"].into_iter().enumerate() {
        let boot = format!("boot{slot}");
        let Some(boot_lun) = ltbox_core::partition_lun::lun_for_partition(&boot) else {
            continue;
        };
        boot_idx[i] =
            dump_avb_info(session, &boot, boot_lun, &work_dir)?.map(|info| info.rollback_index);
    }
    let Some(floors) = rollback_floors(boot_idx, vbs_idx) else {
        return Err(edl_probe_floor_error(
            capabilities(&model_token).rollback == RollbackPolicy::ReadOnly,
        ));
    };
    Ok(EdlStartProbe {
        model_token,
        rollback_floors: Some(floors),
    })
}

/// Component-wise device rollback floors from per-slot boot / vbmeta_system
/// indices (`None` = that slot's image did not parse). Each location's floor is
/// the MAX across both slots, because AVB rollback indices are per-location and
/// the two slots can hold different images. Returns `None` (the caller aborts)
/// when a location parsed on neither slot.
fn rollback_floors(boot: [Option<u64>; 2], vbs: [Option<u64>; 2]) -> Option<(u64, u64)> {
    let boot_floor = boot.into_iter().flatten().max()?;
    let vbs_floor = vbs.into_iter().flatten().max()?;
    Some((boot_floor, vbs_floor))
}

/// Decide whether a `dump_partition` outcome means "the partition is not
/// there" or "the read failed".
///
/// Only [`EdlError::PartitionNotFound`] is an answer about the device. Every
/// other error — a timed-out transfer, a USB stall, a Firehose fault — leaves
/// the partition's existence unknown and must surface as an error.
///
/// [`EdlError::PartitionNotFound`]: ltbox_device::edl::EdlError::PartitionNotFound
fn dump_presence(
    part: &str,
    outcome: std::result::Result<(), ltbox_device::edl::EdlError>,
) -> std::result::Result<bool, String> {
    match outcome {
        Ok(()) => Ok(true),
        Err(ltbox_device::edl::EdlError::PartitionNotFound(_)) => Ok(false),
        Err(error) => Err(format!("{part}: {error}")),
    }
}

/// Dump a partition over EDL and parse its AVB info, cleaning up the temp file.
/// Shared with `workers::unroot`, which compares the device image against the
/// backup folder before writing.
///
/// The two failure modes must not be conflated:
///
/// * `Ok(None)` — the partition is genuinely absent, or it dumped but carries
///   no usable AVB metadata. "That slot is not there" is a real answer.
/// * `Err` — the dump itself failed, so the device state is unknown. A caller
///   that reads this as "not there" would infer the active slot from the
///   surviving slot and drop this one from the rollback floor, which picks the
///   wrong signing-key class and lowers the floor below what the device
///   actually committed.
pub(super) fn dump_avb_info(
    session: &mut ltbox_device::edl::EdlSession,
    part: &str,
    lun: u8,
    work_dir: &std::path::Path,
) -> std::result::Result<Option<ltbox_patch::avb::AvbImageInfo>, String> {
    let out = work_dir.join(format!("dev_{part}.img"));
    let dumped = dump_presence(part, session.dump_partition(part, &out, 0, lun));
    let result = dumped.map(|present| {
        present
            .then(|| ltbox_patch::avb::extract_image_avb_info(&out).ok())
            .flatten()
    });
    let _ = std::fs::remove_file(&out);
    result
}

/// Signing policy and rollback evidence never identify a booted slot.
struct DeviceVbmeta {
    class: ltbox_patch::key_map::KeyClass,
    /// Device-committed per-location rollback floors — the MAX of each location
    /// across BOTH slots (AVB indices are per-location; the slots can differ).
    boot_floor: u64,
    vbs_floor: u64,
}

/// A failed OTA can leave newer, readable images on an unbootable slot.
/// Even a single valid vbmeta does not prove which ABL the device used.
fn confirmed_abl_slot(slot: Option<Slot>) -> Result<Slot, String> {
    slot.ok_or_else(|| ltbox_core::i18n::tr("err_flash_abl_slot_unknown"))
}

fn device_key_class(
    known_active: Option<Slot>,
    classes: [Option<ltbox_patch::key_map::KeyClass>; 2],
) -> Result<ltbox_patch::key_map::KeyClass, String> {
    if let Some(slot) = known_active {
        return classes[usize::from(slot == Slot::B)]
            .ok_or_else(|| format!("device vbmeta_system{} AVB unreadable", slot.suffix()));
    }
    match classes {
        [Some(a), Some(b)] if a != b => Ok(ltbox_patch::key_map::KeyClass::Unknown),
        [Some(class), _] | [_, Some(class)] => Ok(class),
        [None, None] => Err("no device vbmeta_system parsed on either slot".into()),
    }
}

/// Read per-location floors from both slots. Only use the signer for key
/// policy when the active slot is known or all readable signers agree.
fn read_device_vbmeta(
    session: &mut ltbox_device::edl::EdlSession,
    known_active: Option<Slot>,
    work_dir: &std::path::Path,
) -> std::result::Result<DeviceVbmeta, String> {
    let vbs_lun = ltbox_core::partition_lun::lun_for_partition("vbmeta_system")
        .ok_or_else(|| "no LUN for vbmeta_system".to_string())?;
    let boot_lun = ltbox_core::partition_lun::lun_for_partition("boot")
        .ok_or_else(|| "no LUN for boot".to_string())?;

    // Per slot: full vbmeta_system AVB info (validity + pubkey + rollback index)
    // and the boot rollback index.
    let mut vbs_info: [Option<ltbox_patch::avb::AvbImageInfo>; 2] = [None, None];
    let mut boot_idx: [Option<u64>; 2] = [None, None];
    for (i, slot) in ["_a", "_b"].into_iter().enumerate() {
        // A dump failure aborts instead of falling through as "absent": the
        // key policy and the rollback floor below both read a
        // missing slot as a fact about the device.
        vbs_info[i] = dump_avb_info(session, &format!("vbmeta_system{slot}"), vbs_lun, work_dir)?;
        boot_idx[i] = dump_avb_info(session, &format!("boot{slot}"), boot_lun, work_dir)?
            .map(|info| info.rollback_index);
    }

    let classes = vbs_info.each_ref().map(|info| {
        info.as_ref()
            .map(|image| ltbox_patch::key_map::classify_pubkey(image.public_key_sha1.as_deref()))
    });
    let class = device_key_class(known_active, classes)?;

    let vbs_idx = [
        vbs_info[0].as_ref().map(|i| i.rollback_index),
        vbs_info[1].as_ref().map(|i| i.rollback_index),
    ];
    let (boot_floor, vbs_floor) = rollback_floors(boot_idx, vbs_idx)
        .ok_or_else(|| "device boot/vbmeta_system AVB unreadable on both slots".to_string())?;

    Ok(DeviceVbmeta {
        class,
        boot_floor,
        vbs_floor,
    })
}

/// Back up the device's active-slot `abl` (the bootloader) for later restore.
/// Returns `(lun, backup_path)` — the LUN holds both `abl_a`/`abl_b`, and the
/// restore later targets `abl_a` (firmware always lands on `_a`).
fn backup_device_abl(
    session: &mut ltbox_device::edl::EdlSession,
    active_slot: Option<Slot>,
    work_dir: &std::path::Path,
) -> std::result::Result<(u8, std::path::PathBuf), String> {
    let slot = confirmed_abl_slot(active_slot)?;
    let abl_part = format!("abl{}", slot.suffix());
    // Static LUN map (abl is mapped to LUN 4) with a GPT-scan fallback.
    let lun = session
        .lun_for(&abl_part)
        .map_err(|e| format!("resolve LUN for {abl_part}: {e}"))?;
    let out = work_dir.join("dev_abl_backup.img");
    session
        .dump_partition(&abl_part, &out, 0, lun)
        .map_err(|e| format!("dump device {abl_part}: {e}"))?;
    Ok((lun, out))
}

/// Best-effort restore of the backed-up device `abl` onto `abl_a` on flash error paths: once the
/// firmware's own (Lenovo-key) abl may have been written, the original testkey abl must go back,
/// or the device keeps a Lenovo-key bootloader under a testkey-resigned chain. Failures are
/// logged and swallowed; the caller is already returning an error and leaves the device in EDL
/// for retry.
fn restore_abl_best_effort(
    session: &mut ltbox_device::edl::EdlSession,
    abl_restore: &Option<(u8, std::path::PathBuf)>,
) {
    if let Some((lun, abl_img)) = abl_restore {
        live_tr!("ARB", "live_flash_abl_restore");
        if let Err(error) =
            session.flash_partition(&flash_target_partition("abl"), abl_img, 0, *lun)
        {
            live_tr!("ARB", "err_flash_abl_restore_failed", error = error);
        }
    }
}

/// Validate the entire batch before decrypting, including on case-insensitive volumes.
pub(super) fn xml_outputs(
    sources: &[std::path::PathBuf],
    dir: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, String> {
    let mut seen = std::collections::HashSet::new();
    sources
        .iter()
        .map(|src| {
            let name = src.file_name().ok_or_else(|| {
                tr_args!(
                    "err_decrypt_file_failed",
                    path = src.display(),
                    error = std::io::ErrorKind::InvalidInput
                )
            })?;
            let output = dir.join(name).with_extension("xml");
            if !seen.insert(output.to_string_lossy().to_lowercase()) {
                return Err(tr_args!(
                    "err_decrypt_file_failed",
                    path = output.display(),
                    error = std::io::ErrorKind::AlreadyExists
                ));
            }
            Ok(output)
        })
        .collect()
}

/// Decrypt every shipped rawprogram `.x` in `fw_dir` in place to a sibling `<stem>.xml` so the
/// catalog scan can resolve image paths. The encrypted Sahara manifest
/// (`qsahara_device_programmer.x`) is a loader, not a flash image; `EdlSession::open` decrypts it.
/// Returns the decrypted count. Unpacking is not a content modification.
fn decrypt_rawprogram_x_files(fw_dir: &std::path::Path) -> std::result::Result<usize, String> {
    let x_entries: Vec<std::path::PathBuf> = std::fs::read_dir(fw_dir)
        .map_err(|e| {
            tr_args!(
                "err_read_dir_failed",
                path = fw_dir.display().to_string(),
                error = e.to_string()
            )
        })?
        .filter_map(|r| r.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("x"))
                    .unwrap_or(false)
                && !ltbox_core::sahara_xml::is_encrypted_manifest_filename(p)
        })
        .collect();
    if x_entries.is_empty() {
        return Ok(0);
    }
    let mut decrypted = 0usize;
    let outputs = xml_outputs(&x_entries, fw_dir)?;
    for (src, output) in x_entries.iter().zip(outputs) {
        ltbox_core::crypto::decrypt_file(src, &output).map_err(|e| {
            tr_args!(
                "err_decrypt_file_failed",
                path = src.display().to_string(),
                error = e.to_string()
            )
        })?;
        decrypted += 1;
    }
    live_tr!(
        "XML",
        "live_xml_decrypt_done",
        count = decrypted.to_string()
    );
    Ok(decrypted)
}

/// Recursively collect `*.zst` files under `dir` into `out`. The depth is bounded so a symlink
/// loop can't spin; a firmware tree is shallow.
fn collect_zst_files(
    dir: &std::path::Path,
    depth: u32,
    out: &mut Vec<std::path::PathBuf>,
) -> std::result::Result<(), String> {
    const MAX_DEPTH: u32 = 8;
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir).map_err(|e| {
        tr_args!(
            "err_read_dir_failed",
            path = dir.display().to_string(),
            error = e.to_string()
        )
    })?;
    for path in entries.filter_map(|r| r.ok().map(|e| e.path())) {
        if path.is_dir() {
            collect_zst_files(&path, depth + 1, out)?;
        } else if path.is_file()
            && path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("zst"))
                .unwrap_or(false)
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Decompress `*.zst` partition images in place so rawprogram references resolve (a ported ROM
/// ships `super.img.zst` while the XML names `super.img`). Recurses into subdirectories, since
/// rawprogram can reference `images/super.img`. A `*.zst` whose target already exists is skipped;
/// the source `.zst` is kept (LTBox never deletes user files). Streamed with periodic live-log
/// progress, since the output can be tens of GB. Returns the number of files decompressed.
fn decompress_zst_images(fw_dir: &std::path::Path) -> std::result::Result<usize, String> {
    let mut zst_entries: Vec<std::path::PathBuf> = Vec::new();
    collect_zst_files(fw_dir, 0, &mut zst_entries)?;
    if zst_entries.is_empty() {
        return Ok(0);
    }
    let mut count = 0usize;
    for src in &zst_entries {
        let target = src.with_extension("");
        if target.exists() {
            continue;
        }
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        live_tr!("Flash", "live_flash_zst_decompress", name = &name);
        decompress_zst_file(src, &target, &name).map_err(|e| {
            tr_args!(
                "err_flash_zst_decompress_failed",
                path = src.display().to_string(),
                error = e
            )
        })?;
        live_tr!("Flash", "live_flash_zst_done", name = name);
        count += 1;
    }
    Ok(count)
}

const ZSTD_FREE_SPACE_RESERVE_BYTES: u64 = 1024 * 1024 * 1024;
const ZSTD_PROGRESS_INTERVAL_BYTES: u64 = 1 << 30;

fn zstd_output_limit(available_space: u64) -> std::result::Result<u64, String> {
    available_space
        .checked_sub(ZSTD_FREE_SPACE_RESERVE_BYTES)
        .filter(|limit| *limit > 0)
        .ok_or_else(|| {
            format!(
                "need more than {} GiB free before decompressing a zstd image",
                ZSTD_FREE_SPACE_RESERVE_BYTES / (1024 * 1024 * 1024)
            )
        })
}

fn stream_zstd_decoder<R: std::io::Read, W: std::io::Write>(
    mut decoder: R,
    mut out: W,
    name: &str,
    output_limit: u64,
) -> std::result::Result<W, String> {
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut total = 0u64;
    let progress_key = ltbox_core::live_sink::progress_key("decompress");
    let mut next_mark = ZSTD_PROGRESS_INTERVAL_BYTES;
    loop {
        let n = decoder.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let next_total = total
            .checked_add(u64::try_from(n).map_err(|e| e.to_string())?)
            .ok_or_else(|| "zstd output size overflowed u64".to_string())?;
        if next_total > output_limit {
            return Err(format!(
                "zstd output limit of {} GiB reached while decompressing {name}",
                output_limit / (1024 * 1024 * 1024)
            ));
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        total = next_total;
        if total >= next_mark {
            ltbox_core::live_sink::progress(
                &progress_key,
                format!(
                    "[Flash] {}",
                    tr_args!(
                        "live_flash_zst_progress",
                        name = name,
                        size = ltbox_core::log_format::bytes(total)
                    )
                ),
            );
            next_mark = next_mark.saturating_add(ZSTD_PROGRESS_INTERVAL_BYTES);
        }
    }
    Ok(out)
}

/// Stream-decompress one zstd file, logging progress every ~1 GiB written.
///
/// Writes to a temporary sibling and renames onto `dst` only after a clean
/// flush, so an interrupted run (kill / power loss) never leaves a
/// complete-looking but truncated `*.img` that a later run would skip
/// (`target.exists()`) and then flash.
fn decompress_zst_file(
    src: &std::path::Path,
    dst: &std::path::Path,
    name: &str,
) -> std::result::Result<(), String> {
    // The temporary is a sibling of `dst` (created in its directory) so the
    // persist/rename stays on one filesystem; it is removed on any early
    // return when the guard drops.
    (|| -> std::result::Result<(), String> {
        let dst_parent = dst.parent().ok_or_else(|| {
            format!(
                "cannot determine destination directory for {}",
                dst.display()
            )
        })?;
        // Reserve room for LTBox, logs and recovery files. The limit is per output, not a fixed
        // image-size cap: firmware images legitimately span many tens of GiB.
        let output_limit =
            zstd_output_limit(fs4::available_space(dst_parent).map_err(|e| e.to_string())?)?;
        let input = std::fs::File::open(src).map_err(|e| e.to_string())?;
        // `Decoder::new` wraps the reader in its own `BufReader`.
        let decoder = zstd::stream::Decoder::new(input).map_err(|e| e.to_string())?;
        let dst_name = dst
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("destination {} has no file name", dst.display()))?;
        let tmp = tempfile::Builder::new()
            .prefix(&format!("{dst_name}.ltbox-zst-tmp-"))
            .tempfile_in(dst_parent)
            .map_err(|e| e.to_string())?;
        let out = std::io::BufWriter::new(tmp);
        let out = stream_zstd_decoder(decoder, out, name, output_limit)?;
        // Drain the buffer and fsync BEFORE publishing the name: `flush` only reaches the OS cache, so
        // a crash after the rename could leave `dst` pointing at truncated bytes that a later run would
        // skip (`target.exists()`) and then flash.
        let file = out.into_inner().map_err(|e| e.to_string())?;
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        // Atomic publish: the final name only ever appears fully written.
        ltbox_core::downloader::persist_replacing(file, dst).map_err(|e| e.to_string())
    })()
}

/// Country-code partitions to dump/patch/flash for a model, from
/// [`ModelCapabilities::country_partitions`]. The probe-reported model wins; the target
/// firmware's fingerprint covers an EDL-start flash with no probed model.
///
/// [`ModelCapabilities::country_partitions`]: ltbox_core::model::ModelCapabilities::country_partitions
fn country_partitions_for(
    device_model: &str,
    firmware_fingerprint: Option<&str>,
) -> &'static [&'static str] {
    use ltbox_core::model::{capabilities, capabilities_from_fingerprint};
    capabilities_from_fingerprint(device_model)
        .or_else(|| firmware_fingerprint.and_then(capabilities_from_fingerprint))
        .unwrap_or_else(|| capabilities(device_model))
        .country_partitions
}

/// Every partition any model keeps its country code in. The Advanced country
/// patcher has no model to consult, so it accepts the union.
pub(crate) const COUNTRY_PARTITION_BASES: &[&str] =
    &["devinfo", "oemowninfo", "proinfo", "persist"];

/// Whether two files hold the same bytes, compared in chunks so a large
/// partition image is never read whole.
fn files_identical(a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
    use std::io::Read;
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut buf_a, mut buf_b) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = a.read(&mut buf_a)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut buf_b[..n])?;
        if buf_a[..n] != buf_b[..n] {
            return Ok(false);
        }
    }
}

/// Rewrite the device's country code over an open EDL session, in the
/// partitions [`country_partitions_for`] selects. Shared by `flash_worker`'s
/// post-flash country phase and the standalone `change_country_worker`.
///
/// With a target, every partition is staged (dumped, backed up, detected) and
/// patched to a file before the first write; the 4-letter target is derived
/// from the primary (first) partition and applied to all of them. A failed
/// stage, patch or write stops the run: later partitions are never written and
/// are reported as missing.
#[allow(clippy::too_many_arguments)]
fn run_country_change<S: country_verify::CountrySession>(
    session: &mut S,
    work_dir: &std::path::Path,
    critical_backup: &std::path::Path,
    backup_operation: &str,
    backup_fingerprint: Option<&str>,
    device_model: &str,
    firmware_fingerprint: Option<&str>,
    target_code: Option<&str>,
    flip_proinfo_channel: bool,
    only_partitions: Option<&'static [&'static str]>,
    ll: &LiveLabels,
    phases: Option<&PhaseReporter>,
) -> Result<(), String> {
    use ltbox_patch::country::{CountryLayout, Detection, detect_file, patch_file, retarget};

    struct CountryPartitionWork {
        label: &'static str,
        lun: u8,
        dump_path: std::path::PathBuf,
        detected: Option<(Detection, CountryLayout)>,
    }

    /// A partition whose patched image is ready; written only once every one is.
    struct PlannedWrite {
        label: &'static str,
        lun: u8,
        patched_path: std::path::PathBuf,
        /// False: nothing to write, the partition is confirmed as it is.
        changed: bool,
    }

    let country_partitions = only_partitions
        .unwrap_or_else(|| country_partitions_for(device_model, firmware_fingerprint));
    let mut country_progress = CountryPatchProgress::new(country_partitions);
    if let Some(phases) = phases {
        live!("[Country] {}", phases.marker(3));
    }
    let mut staged = Vec::with_capacity(country_partitions.len());
    for label in country_partitions.iter().copied() {
        let Some(lun) = ltbox_core::partition_lun::lun_for_partition(label) else {
            let reason = ltbox_core::i18n::tr("country_reason_no_lun");
            live_tr!(
                "Country",
                "live_country_partition_status",
                label = label,
                reason = reason
            );
            country_progress.mark_failed(label, reason);
            continue;
        };
        let dump_path = work_dir.join(format!("{label}.img"));
        live_tr!(
            "Country",
            "live_country_dump_partition",
            label = label,
            lun = lun.to_string()
        );
        if let Err(e) = session.dump_partition(label, &dump_path, 0, lun) {
            let reason = tr_args!("country_reason_dump_failed", error = e);
            live_tr!(
                "Country",
                "live_country_partition_status",
                label = label,
                reason = reason
            );
            country_progress.mark_failed(label, reason);
            continue;
        }
        // Backup before any patch touches it.
        if let Err(e) = std::fs::copy(&dump_path, critical_backup.join(format!("{label}.img"))) {
            let reason = tr_args!("country_reason_backup_failed", error = e);
            live_tr!(
                "Country",
                "live_country_partition_status",
                label = label,
                reason = reason
            );
            country_progress.mark_failed(label, reason);
            continue;
        }
        let detected = if target_code.is_some() {
            let Some(layout) = CountryLayout::for_partition(label) else {
                let reason = ltbox_core::i18n::tr("country_reason_no_known_code");
                live_tr!(
                    "Country",
                    "live_country_partition_status",
                    label = label,
                    reason = reason
                );
                country_progress.mark_failed(label, reason);
                continue;
            };
            match detect_file(&dump_path, layout) {
                Ok(found) => found.map(|detection| (detection, layout)),
                Err(e) => {
                    let reason = tr_args!("country_reason_detect_failed", error = e);
                    live_tr!(
                        "Country",
                        "live_country_partition_status",
                        label = label,
                        reason = reason
                    );
                    country_progress.mark_failed(label, reason);
                    continue;
                }
            }
        } else {
            None
        };

        staged.push(CountryPartitionWork {
            label,
            lun,
            dump_path,
            detected,
        });
    }

    if let Err(error) = crate::backup::write_backup_manifest(
        critical_backup,
        backup_operation,
        device_model,
        backup_fingerprint,
        None,
    ) {
        live_tr!("Backup", "log_backup_manifest_failed", error = error);
    }

    if let Some(phases) = phases {
        live!("[Country] {}", phases.marker(4));
    }
    // Every `break 'run` below leaves the rest unwritten; whatever was not confirmed stays
    // unmarked and `finish` reports it as missing.
    'run: {
        // A partition that failed staging has logged and marked its failure; writing the others
        // would leave the device's country partitions disagreeing, so nothing is written.
        if staged.len() != country_partitions.len() {
            break 'run;
        }
        // One target for the whole run, from the primary partition. Without it nothing is patched.
        let mut target = None;
        if let Some(target_code) = target_code {
            let Some(primary) = country_partitions.first().copied() else {
                break 'run;
            };
            let Some(work) = staged.iter().find(|work| work.label == primary) else {
                break 'run;
            };
            let Some((detection, _)) = &work.detected else {
                let reason = ltbox_core::i18n::tr("country_reason_no_known_code");
                live_tr!(
                    "Country",
                    "live_country_partition_status",
                    label = primary,
                    reason = reason
                );
                country_progress.mark_failed(primary, reason);
                break 'run;
            };
            match retarget(detection.code, target_code) {
                Ok(code) => target = Some(code),
                Err(e) => {
                    let reason = tr_args!("country_reason_patch_failed", error = e);
                    live_tr!(
                        "Country",
                        "live_country_partition_status",
                        label = primary,
                        reason = reason
                    );
                    country_progress.mark_failed(primary, reason);
                    break 'run;
                }
            }
        }

        // Patch every partition to a file first; nothing is written until all of them succeeded.
        let mut planned = Vec::with_capacity(staged.len());
        for work in staged {
            let CountryPartitionWork {
                label,
                lun,
                dump_path,
                detected,
            } = work;
            let patched_path = work_dir.join(format!("{label}.patched.img"));
            let mut changed = false;
            // Whether `patched_path` already holds a country-patched copy of the dump.
            let mut country_patched = false;
            if let Some(target) = target {
                match &detected {
                    Some((detection, _)) if detection.code == target => {
                        live_tr!(
                            "Country",
                            "live_country_partition_already",
                            label = label,
                            target = target.to_string()
                        );
                    }
                    Some((detection, layout)) => {
                        live_tr!(
                            "Country",
                            "live_country_patch_transition",
                            label = label,
                            from = detection.code.to_string(),
                            to = target.to_string()
                        );
                        match patch_file(&dump_path, &patched_path, detection, target, *layout) {
                            Ok(c) => {
                                changed |= c;
                                country_patched = true;
                            }
                            Err(e) => {
                                let reason = tr_args!("country_reason_patch_failed", error = e);
                                live_tr!(
                                    "Country",
                                    "live_country_partition_status",
                                    label = label,
                                    reason = reason
                                );
                                country_progress.mark_failed(label, reason);
                                break 'run;
                            }
                        }
                    }
                    None if label == "persist" => {
                        // A factory persist carries no `/ccf`: nothing to patch, a normal
                        // pass-through (dump + backup already happened).
                    }
                    None => {
                        let reason = ltbox_core::i18n::tr("country_reason_no_known_code");
                        live_tr!(
                            "Country",
                            "live_country_partition_status",
                            label = label,
                            reason = reason
                        );
                        country_progress.mark_failed(label, reason);
                        break 'run;
                    }
                }
            }

            if flip_proinfo_channel && label == "proinfo" {
                let channel_input = if country_patched {
                    patched_path.as_path()
                } else {
                    dump_path.as_path()
                };
                match ltbox_patch::region::patch_proinfo_channel(channel_input, &patched_path) {
                    Ok(channel_changed) => {
                        changed |= channel_changed;
                        ltbox_core::live!(
                            "[Country] {}",
                            ltbox_core::i18n::tr(if channel_changed {
                                "live_proinfo_channel_transition"
                            } else {
                                "live_proinfo_channel_already"
                            })
                        );
                    }
                    Err(e) => {
                        let reason = tr_args!("country_reason_channel_patch_failed", error = e);
                        live_tr!(
                            "Country",
                            "live_country_partition_status",
                            label = label,
                            reason = reason
                        );
                        country_progress.mark_failed(label, reason);
                        break 'run;
                    }
                }
            }

            // Unchanged is fine when the partition already holds the target, passes through
            // (persist), or only had the channel flip checked. Anything else did nothing at all.
            let confirmed = target.is_some() || label == "persist" || label == "proinfo";
            if !changed && !confirmed {
                let reason = "no replacements";
                live_tr!(
                    "Country",
                    "live_country_partition_status",
                    label = label,
                    reason = reason
                );
                country_progress.mark_failed(label, reason);
                break 'run;
            }
            planned.push(PlannedWrite {
                label,
                lun,
                patched_path,
                changed,
            });
        }

        // Write phase, in partition order. A failed write or read-back stops the later ones.
        for write in planned {
            if !write.changed {
                country_progress.mark_flashed(write.label);
                continue;
            }
            if let Some(phases) = phases {
                phases.mark_writes_started();
            }
            if !country_verify::flash_and_verify_country(
                session,
                write.label,
                write.lun,
                &write.patched_path,
                &work_dir.join(format!("{}.verify.img", write.label)),
                &mut country_progress,
            ) {
                break 'run;
            }
        }
    }
    // Aggregate per-partition outcome; the caller decides severity (post-flash: warn and still
    // reset; standalone change-country: propagate it as the result).
    let outcome = country_progress.finish();
    // Surface the backup location once per run. Empty dir = every label skipped.
    if std::fs::read_dir(critical_backup)
        .map(|mut it| it.next().is_some())
        .unwrap_or(false)
    {
        live!("[Country] {}", ll.backup_saved(critical_backup));
    }
    outcome
}

mod country;
mod country_verify;
mod full;
pub(crate) mod manual;
mod simple;

pub(crate) use country::change_country_worker;
pub(crate) use full::flash_worker;
pub(crate) use simple::simple_flash_worker;

#[cfg(test)]
mod tests {
    #[test]
    fn xml_outputs_replace_only_the_last_extension() {
        use std::path::Path;
        let dir = Path::new("out");
        let inputs = ["rawprogram0.one.x", "rawprogram0.two.x", "rawprogram0.x"].map(Into::into);
        assert_eq!(
            super::xml_outputs(&inputs, dir).unwrap(),
            [
                "rawprogram0.one.xml",
                "rawprogram0.two.xml",
                "rawprogram0.xml"
            ]
            .map(|name| dir.join(name))
        );
    }

    #[test]
    fn xml_outputs_reject_collisions() {
        for second in ["rawprogram0.X", "RAWPROGRAM0.x"] {
            let inputs = ["rawprogram0.x", second].map(Into::into);
            assert!(super::xml_outputs(&inputs, std::path::Path::new("out")).is_err());
        }
    }

    /// The session exit travels with the error, so rewording the message cannot change whether the
    /// device stays in EDL.
    #[test]
    fn edl_probe_errors_carry_their_session_exit() {
        let xiaoxin = super::edl_probe_floor_error(true);
        assert_eq!(xiaoxin.exit, super::EdlProbeExit::Tolerant);
        assert_eq!(
            xiaoxin.message,
            ltbox_core::i18n::tr("err_flash_xiaoxin_arb_floor_unreadable")
        );
        let generic = super::edl_probe_floor_error(false);
        assert_eq!(generic.exit, super::EdlProbeExit::ResetToEdl);
        assert_eq!(
            generic.message,
            ltbox_core::i18n::tr("err_flash_edl_avb_invalid")
        );
        let other: super::EdlProbeError = String::from("dump failed").into();
        assert_eq!(other.exit, super::EdlProbeExit::ResetToEdl);
    }

    #[test]
    fn edl_start_model_compares_unless_the_check_is_skipped() {
        let fp = |model: &str| format!("Lenovo/{model}/{model}:15/build:user/release-keys");
        let custom = "Lenovo/lineage_foo/foo:17/CP2A/eng:userdebug/test-keys".to_string();
        let model = super::edl_start_model;

        // Same model; a stale slot does not win over the one the firmware names.
        let slots = [fp("TB320FC"), fp("TB323FU")];
        assert_eq!(model(&slots, Some(&fp("TB323FU")), false), Ok("TB323FU"));
        // Another model, no firmware fingerprint, or an unidentified device.
        let device = [fp("TB320FC")];
        assert_eq!(
            model(&device, Some(&fp("TB323FU")), false),
            Err(Some("TB320FC"))
        );
        assert_eq!(model(&device, None, false), Err(Some("TB320FC")));
        let unknown = [custom.clone()];
        assert_eq!(model(&unknown, Some(&fp("TB323FU")), false), Err(None));

        // Skipped: the device's model stands; an unidentified device runs as
        // the firmware's model.
        assert_eq!(model(&device, Some(&fp("TB323FU")), true), Ok("TB320FC"));
        assert_eq!(model(&device, None, true), Ok("TB320FC"));
        assert_eq!(model(&slots, Some(&fp("TB323FU")), true), Ok("TB323FU"));
        assert_eq!(model(&unknown, Some(&fp("TB323FU")), true), Ok("TB323FU"));
        assert_eq!(model(&[], Some(&fp("TB323FU")), true), Ok("TB323FU"));
        // Slots naming different models are not compared: the first wins.
        assert_eq!(model(&slots, Some(&fp("TB520FU")), true), Ok("TB320FC"));
        assert_eq!(model(&slots, None, true), Ok("TB320FC"));
        // No model on either side: the generic profile, never an abort.
        assert_eq!(model(&unknown, Some(&custom), true), Ok(""));
        assert_eq!(model(&unknown, None, true), Ok(""));
        assert_eq!(model(&[], None, true), Ok(""));
        assert!(super::capabilities("").rollback.is_protected());
    }

    /// A device whose partitions are in-memory images: a dump hands out the current bytes, a flash
    /// replaces them (unless that label is scripted to fail) and is recorded.
    struct CountryDevice {
        images: std::collections::HashMap<&'static str, Vec<u8>>,
        failing_flash: Option<&'static str>,
        failing_dump: Option<&'static str>,
        flashed: Vec<(String, Vec<u8>)>,
    }

    impl super::country_verify::CountrySession for CountryDevice {
        fn flash_partition(
            &mut self,
            label: &str,
            path: &std::path::Path,
            _slot: u8,
            _lun: u8,
        ) -> Result<(), String> {
            if self.failing_flash == Some(label) {
                return Err("write rejected".into());
            }
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            let key = *self.images.keys().find(|k| **k == label).unwrap();
            self.images.insert(key, bytes.clone());
            self.flashed.push((label.to_string(), bytes));
            Ok(())
        }

        fn dump_partition(
            &mut self,
            label: &str,
            path: &std::path::Path,
            _slot: u8,
            _lun: u8,
        ) -> Result<(), String> {
            if self.failing_dump == Some(label) {
                return Err("read rejected".into());
            }
            let image = self.images.get(label).ok_or("no such partition")?;
            std::fs::write(path, image).map_err(|e| e.to_string())
        }
    }

    const OEMOWNINFO_FIELD: usize = 0xE4;

    fn oemowninfo_with(code: Option<&[u8; 4]>) -> Vec<u8> {
        let mut image = vec![0u8; 1 << 20];
        if let Some(code) = code {
            image[OEMOWNINFO_FIELD..OEMOWNINFO_FIELD + 4].copy_from_slice(code);
        }
        image
    }

    fn persist_image(gz: &[u8]) -> Vec<u8> {
        use std::io::Read;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .read_to_end(&mut out)
            .unwrap();
        out
    }

    fn persist_with_ccf() -> Vec<u8> {
        persist_image(include_bytes!(
            "../../../../ltbox-patch/tests/data/ext4_ccf_cnix_32bit.img.gz"
        ))
    }

    fn persist_without_ccf() -> Vec<u8> {
        persist_image(include_bytes!(
            "../../../../ltbox-patch/tests/data/ext4_no_ccf.img.gz"
        ))
    }

    /// Run the country step for `oemowninfo` + `persist` against a scripted device.
    fn run_country(
        target: &str,
        oemowninfo: Vec<u8>,
        persist: Vec<u8>,
        failing_flash: Option<&'static str>,
    ) -> (CountryDevice, Result<(), String>) {
        run_country_failing(target, oemowninfo, persist, failing_flash, None)
    }

    fn run_country_failing(
        target: &str,
        oemowninfo: Vec<u8>,
        persist: Vec<u8>,
        failing_flash: Option<&'static str>,
        failing_dump: Option<&'static str>,
    ) -> (CountryDevice, Result<(), String>) {
        // The assertions read partition names out of the translated error.
        crate::translations::install_core_translator(crate::Language::En);
        let work = tempfile::tempdir().unwrap();
        let backup = tempfile::tempdir().unwrap();
        let mut device = CountryDevice {
            images: [("oemowninfo", oemowninfo), ("persist", persist)].into(),
            failing_flash,
            failing_dump,
            flashed: Vec::new(),
        };
        let ll = super::LiveLabels::new(|key| key.to_owned());
        let (outcome, _log) = ltbox_core::live_sink::capture(|| {
            super::run_country_change(
                &mut device,
                work.path(),
                backup.path(),
                "test",
                None,
                "TB323FU",
                None,
                Some(target),
                false,
                Some(&["oemowninfo", "persist"]),
                &ll,
                None,
            )
        });
        (device, outcome)
    }

    fn flashed<'a>(device: &'a CountryDevice, label: &str) -> &'a [u8] {
        &device
            .flashed
            .iter()
            .find(|(l, _)| l == label)
            .unwrap_or_else(|| panic!("{label} was not flashed"))
            .1
    }

    #[test]
    fn country_change_writes_one_target_to_every_partition() {
        use ltbox_patch::country::{CountryLayout, detect};
        let (device, outcome) = run_country(
            "AU",
            oemowninfo_with(Some(b"CNIX")),
            persist_with_ccf(),
            None,
        );
        assert_eq!(outcome, Ok(()));
        assert_eq!(device.flashed.len(), 2);
        let oemowninfo = flashed(&device, "oemowninfo");
        assert_eq!(&oemowninfo[OEMOWNINFO_FIELD..OEMOWNINFO_FIELD + 4], b"AUIX");
        let persist = detect(
            flashed(&device, "persist"),
            CountryLayout::for_partition("persist").unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(persist.code.as_str(), "AUIX");
        assert_eq!(persist.offsets, vec![0x8000]);
    }

    #[test]
    fn country_change_writes_nothing_when_a_partition_cannot_be_patched() {
        let (device, outcome) = run_country("AU", oemowninfo_with(None), persist_with_ccf(), None);
        assert!(device.flashed.is_empty());
        let error = outcome.unwrap_err();
        assert!(error.contains("persist"), "{error}");
    }

    #[test]
    fn country_change_writes_nothing_when_a_later_partition_cannot_be_read() {
        let (device, outcome) = run_country_failing(
            "AU",
            oemowninfo_with(Some(b"CNIX")),
            persist_with_ccf(),
            None,
            Some("persist"),
        );
        assert!(device.flashed.is_empty());
        let error = outcome.unwrap_err();
        assert!(error.contains("persist"), "{error}");
        assert!(error.contains("oemowninfo"), "{error}");
    }

    #[test]
    fn country_change_passes_a_persist_without_ccf_through() {
        let (device, outcome) = run_country(
            "AU",
            oemowninfo_with(Some(b"CNIX")),
            persist_without_ccf(),
            None,
        );
        assert_eq!(outcome, Ok(()));
        assert_eq!(device.flashed.len(), 1);
        assert_eq!(
            &flashed(&device, "oemowninfo")[OEMOWNINFO_FIELD..OEMOWNINFO_FIELD + 4],
            b"AUIX"
        );
    }

    #[test]
    fn country_change_stops_after_a_failed_write() {
        let (device, outcome) = run_country(
            "AU",
            oemowninfo_with(Some(b"CNIX")),
            persist_with_ccf(),
            Some("oemowninfo"),
        );
        assert!(device.flashed.is_empty());
        let error = outcome.unwrap_err();
        assert!(error.contains("oemowninfo"), "{error}");
        assert!(error.contains("persist"), "{error}");
    }

    #[test]
    fn country_change_to_the_current_country_writes_nothing() {
        let (device, outcome) = run_country(
            "CN",
            oemowninfo_with(Some(b"CNIX")),
            persist_with_ccf(),
            None,
        );
        assert_eq!(outcome, Ok(()));
        assert!(device.flashed.is_empty());
    }

    #[test]
    fn read_back_comparison_catches_any_differing_byte() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c, d) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("c"),
            dir.path().join("d"),
        );
        let mut image = vec![0u8; (1 << 16) + 17];
        image[5] = b'F';
        std::fs::write(&a, &image).unwrap();
        std::fs::write(&b, &image).unwrap();
        *image.last_mut().unwrap() = 1;
        std::fs::write(&c, &image).unwrap();
        std::fs::write(&d, &image[..10]).unwrap();
        assert!(super::files_identical(&a, &b).unwrap());
        assert!(!super::files_identical(&a, &c).unwrap());
        assert!(!super::files_identical(&a, &d).unwrap());
        assert!(super::files_identical(&a, &dir.path().join("missing")).is_err());
    }

    use super::{
        LenovoFirmwareDevicePolicy, ZSTD_FREE_SPACE_RESERVE_BYTES, dump_presence,
        lenovo_firmware_device_policy, require_firmware_loader,
        should_reboot_fastboot_to_system_after_pre_edl_abort, stream_zstd_decoder,
        zstd_output_limit,
    };

    #[test]
    fn dump_presence_reports_a_missing_partition_as_absent() {
        use ltbox_device::edl::EdlError;
        assert_eq!(dump_presence("boot_b", Ok(())), Ok(true));
        assert_eq!(
            dump_presence("boot_b", Err(EdlError::PartitionNotFound("boot_b".into()))),
            Ok(false)
        );
    }

    #[test]
    fn dump_presence_surfaces_a_failed_read_instead_of_calling_it_absent() {
        use ltbox_device::edl::EdlError;
        // A transport fault says nothing about whether the slot exists. If it
        // collapsed to `Ok(false)` the caller would infer the other slot is
        // active and drop this one from the rollback floor.
        for error in [
            EdlError::Session("Firehose read failed: timed out".into()),
            EdlError::Io(std::io::Error::from(std::io::ErrorKind::TimedOut)),
            EdlError::AmbiguousPartitionLun("vbmeta_system_a".into()),
        ] {
            let outcome = dump_presence("vbmeta_system_a", Err(error));
            assert!(
                outcome.is_err(),
                "a failed read must not be reported as absent: {outcome:?}"
            );
            assert!(outcome.unwrap_err().starts_with("vbmeta_system_a: "));
        }
    }

    #[test]
    fn country_partitions_select_by_model() {
        use super::country_partitions_for;
        let oemowninfo = &["oemowninfo", "persist"][..];
        let proinfo = &["proinfo", "persist"][..];
        let devinfo = &["devinfo", "persist"][..];
        for (model, expected) in [
            ("TB320FC", oemowninfo),
            ("LAVIETab9QHD1", oemowninfo),
            ("TB323FU", oemowninfo),
            ("TB324ZC", proinfo),
            ("TB376FC", proinfo),
            ("TB390FU", proinfo),
            ("TB391FC", proinfo),
            ("TB321FU", devinfo),
            ("TB322FC", devinfo),
            ("TB520FU", devinfo),
            ("TB710FU", devinfo),
            ("TB330FU", devinfo),
            ("", devinfo),
        ] {
            assert_eq!(country_partitions_for(model, None), expected, "{model}");
        }
        // The AVB fingerprint selects it on an EDL start with no probed model.
        for (fingerprint, expected) in [
            ("Lenovo/TB323FU/TB323FU:14/build", oemowninfo),
            ("qti/LAVIETab9QHD1/LAVIETab9QHD1:15/build_NEC", oemowninfo),
            ("qti/TB324ZC/TB324ZC:16/build:user/release-keys", proinfo),
            ("Lenovo/TB390FU/TB390FU:15/build", proinfo),
        ] {
            assert_eq!(
                country_partitions_for("", Some(fingerprint)),
                expected,
                "{fingerprint}"
            );
        }
        // The probed hardware outranks the firmware being flashed onto it.
        assert_eq!(
            country_partitions_for("TB324ZC", Some("Lenovo/TB323FU/TB323FU:14/build")),
            proinfo
        );
    }

    #[test]
    fn country_partition_bases_cover_every_profile() {
        for model in ltbox_core::model::SUPPORTED_MODELS {
            for label in ltbox_core::model::capabilities(model).country_partitions {
                assert!(
                    super::COUNTRY_PARTITION_BASES.contains(label),
                    "{model}: {label}"
                );
            }
        }
    }

    #[test]
    fn abl_backup_requires_direct_slot_evidence_even_when_metadata_is_readable() {
        use super::Slot;
        use ltbox_patch::key_map::KeyClass::{Lenovo, Testkey, Unknown};
        assert!(super::confirmed_abl_slot(None).is_err());
        assert_eq!(Slot::from_suffix("?"), None);
        let classes = [Some(Lenovo), Some(Testkey)];
        assert_eq!(super::device_key_class(None, classes), Ok(Unknown));
        assert_eq!(
            super::device_key_class(None, [None, Some(Testkey)]),
            Ok(Testkey)
        );
        assert_eq!(super::device_key_class(None, [Some(Lenovo); 2]), Ok(Lenovo));
        for (slot, class) in [("_a", Lenovo), ("_b", Testkey)] {
            assert_eq!(
                super::confirmed_abl_slot(Slot::from_suffix(slot)).map(Slot::suffix),
                Ok(slot)
            );
            assert_eq!(
                super::device_key_class(Slot::from_suffix(slot), classes),
                Ok(class)
            );
        }
        assert!(super::device_key_class(Slot::from_suffix("_b"), [Some(Lenovo), None]).is_err());
    }

    #[test]
    fn manual_mode_survives_tb323fu_but_never_enables_xiaoxin_index_edits() {
        use ltbox_patch::rollback::RollbackMode::{Auto, Manual, Off, On};
        assert_eq!(
            super::effective_flash_rollback_mode(Manual, true, false),
            Manual
        );
        assert_eq!(super::effective_flash_rollback_mode(On, true, false), Auto);
        assert_eq!(super::effective_flash_rollback_mode(Off, true, false), Off);
        for mode in [On, Auto, Manual, Off] {
            for model in ltbox_core::model::XIAOXIN_PRO13_MODELS {
                let restricted = super::xiaoxin_pro13_token(model).is_some();
                assert_eq!(
                    super::effective_flash_rollback_mode(mode, false, restricted),
                    Auto
                );
            }
        }
    }

    #[test]
    fn device_floors_use_fastboot_when_present_else_image_floor() {
        use ltbox_patch::rollback::{FastbootRollbackFloors, RollbackIndices};
        let fastboot = Some(FastbootRollbackFloors {
            boot_location: 3,
            boot_index: 100,
            vbmeta_system_location: 2,
            vbmeta_system_index: 20,
        });
        let fastboot_floors = Some(RollbackIndices {
            boot: 100,
            vbmeta_system: 20,
        });
        assert_eq!(
            super::device_rollback_floors(None, fastboot),
            fastboot_floors
        );
        // Fastboot wins when the device images are lower.
        assert_eq!(
            super::device_rollback_floors(Some((90, 10)), fastboot),
            fastboot_floors
        );
        // Fastboot wins when the device images are higher: no per-location max.
        assert_eq!(
            super::device_rollback_floors(Some((130, 40)), fastboot),
            fastboot_floors
        );
        // Mixed: still no max.
        assert_eq!(
            super::device_rollback_floors(Some((90, 30)), fastboot),
            fastboot_floors
        );
        assert_eq!(
            super::device_rollback_floors(Some((90, 30)), None),
            Some(RollbackIndices {
                boot: 90,
                vbmeta_system: 30
            })
        );
        assert_eq!(super::device_rollback_floors(None, None), None);
        assert_eq!(
            super::device_rollback_floors(Some((0, 0)), None),
            Some(RollbackIndices {
                boot: 0,
                vbmeta_system: 0
            })
        );
    }

    #[test]
    fn supported_models_include_every_xiaoxin_pro13_token() {
        for token in ltbox_core::model::XIAOXIN_PRO13_MODELS {
            assert!(super::SUPPORTED_MODELS.contains(&token), "{token}");
        }
    }

    #[test]
    fn xiaoxin_channel_flip_requires_different_pair_tokens() {
        use super::{supported_model_identity_match, xiaoxin_pro13_cross_model};
        assert!(xiaoxin_pro13_cross_model(
            "TB376FC",
            Some("Lenovo/TB390FU/TB390FU:15/build")
        ));
        assert!(xiaoxin_pro13_cross_model(
            "TB390FU",
            Some("Lenovo/TB376FC_PRC/TB376FC:15/build")
        ));
        assert!(!xiaoxin_pro13_cross_model(
            "TB376FC",
            Some("Lenovo/TB376FC_PRC/TB376FC:15/build")
        ));
        assert!(!xiaoxin_pro13_cross_model(
            "TB390FU",
            Some("Lenovo/TB390FU/TB390FU:15/build")
        ));
        assert!(xiaoxin_pro13_cross_model(
            "TB391FC",
            Some("Lenovo/TB390FU/TB390FU:15/build")
        ));
        assert!(xiaoxin_pro13_cross_model(
            "TB390FU",
            Some("Lenovo/TB391FC_PRC/TB391FC:15/build")
        ));
        assert!(!xiaoxin_pro13_cross_model(
            "TB391FC",
            Some("Lenovo/TB391FC_PRC/TB391FC:15/build")
        ));
        assert!(supported_model_identity_match(
            "Lenovo/TB390FU/TB390FU:15/build",
            "TB390FU"
        ));
        assert!(!supported_model_identity_match(
            "Lenovo/TB390FU/TB390FU:15/build",
            "TB376FC"
        ));
        assert!(supported_model_identity_match(
            "Lenovo/TB391FC_PRC/TB391FC:15/build",
            "TB391FC"
        ));
        assert!(!supported_model_identity_match(
            "Lenovo/TB391FC_PRC/TB391FC:15/build",
            "TB390FU"
        ));
    }

    #[test]
    fn pre_edl_abort_reboots_when_flash_flow_entered_fastboot() {
        assert!(should_reboot_fastboot_to_system_after_pre_edl_abort(false));
    }

    #[test]
    fn pre_edl_abort_keeps_fastboot_when_flash_started_in_fastboot() {
        assert!(!should_reboot_fastboot_to_system_after_pre_edl_abort(true));
    }

    #[test]
    fn missing_firmware_loader_is_an_error() {
        assert!(require_firmware_loader(None).is_err());
    }

    #[test]
    fn zstd_output_limit_preserves_the_disk_reserve() {
        let free = ZSTD_FREE_SPACE_RESERVE_BYTES * 3;
        assert_eq!(
            zstd_output_limit(free).unwrap(),
            free - ZSTD_FREE_SPACE_RESERVE_BYTES
        );
        assert!(zstd_output_limit(ZSTD_FREE_SPACE_RESERVE_BYTES).is_err());
    }

    #[test]
    fn zstd_stream_rejects_an_output_larger_than_its_limit() {
        let original = vec![0xAB; 1024];
        let compressed = zstd::stream::encode_all(&original[..], 1).unwrap();
        let decoder = zstd::stream::Decoder::new(&compressed[..]).unwrap();

        let err = stream_zstd_decoder(decoder, Vec::new(), "test.img.zst", 1023)
            .expect_err("an over-limit decompression must fail");

        assert!(err.contains("output limit"), "got: {err}");
    }

    #[test]
    fn edl_start_rollback_floors_are_component_wise() {
        use super::rollback_floors;
        // Per-location max across slots: _a=(boot 10, vbs 1), _b=(boot 9, vbs 8)
        // -> (10, 8); a single-slot pick would have missed vbs 8.
        assert_eq!(
            rollback_floors([Some(10), Some(9)], [Some(1), Some(8)]),
            Some((10, 8))
        );
        // A location that parsed on only one slot uses that slot's value.
        assert_eq!(
            rollback_floors([Some(7), None], [None, Some(3)]),
            Some((7, 3))
        );
        // A location that parsed on neither slot -> abort.
        assert_eq!(rollback_floors([None, None], [Some(5), Some(6)]), None);
        assert_eq!(rollback_floors([Some(5), Some(6)], [None, None]), None);
        assert_eq!(rollback_floors([None, None], [None, None]), None);
    }

    #[test]
    fn lenovo_firmware_policy_uses_device_key_unless_user_abl_is_supplied() {
        let rsa2048 =
            ltbox_patch::key_map::classify_pubkey(Some("cdbb77177f731920bbe0a0f94f84d9038ae0617d"));
        let rsa4096 =
            ltbox_patch::key_map::classify_pubkey(Some("2597c218aae470a130f61162feaae70afd97f011"));
        let lenovo =
            ltbox_patch::key_map::classify_pubkey(Some("8fcb864f11f53ed11284615fb67685522085d3a2"));

        assert_eq!(
            lenovo_firmware_device_policy(rsa2048, false),
            LenovoFirmwareDevicePolicy::ResignTestkey
        );
        assert_eq!(
            lenovo_firmware_device_policy(rsa4096, false),
            LenovoFirmwareDevicePolicy::ResignTestkey
        );
        assert_eq!(
            lenovo_firmware_device_policy(lenovo, false),
            LenovoFirmwareDevicePolicy::KeepLenovo
        );
        assert_eq!(
            lenovo_firmware_device_policy(ltbox_patch::key_map::KeyClass::Unknown, false),
            LenovoFirmwareDevicePolicy::AbortUnknown
        );
        assert_eq!(
            lenovo_firmware_device_policy(ltbox_patch::key_map::KeyClass::Lenovo, true),
            LenovoFirmwareDevicePolicy::ResignTestkey
        );
        assert_eq!(
            lenovo_firmware_device_policy(ltbox_patch::key_map::KeyClass::Unknown, true),
            LenovoFirmwareDevicePolicy::ResignTestkey
        );
    }
}
