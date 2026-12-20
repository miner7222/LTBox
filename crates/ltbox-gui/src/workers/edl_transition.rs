//! EDL-entry helpers: route the device into EDL/9008 from ADB,
//! Fastboot, or a manual trigger.

use crate::{ConnectionStatus, EdlEntryAction, edl_entry_action};
use ltbox_core::tr_args;
use ltbox_device::adb::AdbError;
use ltbox_device::controller::{Slot, SlotObservation};
use ltbox_device::fastboot::FastbootError;
use ltbox_device::selection::{DeviceMode, UsbSelectionError};

/// Own the transport until the next phase takes responsibility for it.
/// Dropping on any early return runs the recovery while the handle is live.
pub(crate) struct AbortGuard<T, F: FnOnce(&mut T)> {
    pub(crate) transport: T,
    recover: Option<F>,
}

impl<T, F: FnOnce(&mut T)> AbortGuard<T, F> {
    pub(crate) fn new(transport: T, recover: F) -> Self {
        Self {
            transport,
            recover: Some(recover),
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.recover = None;
    }
}

impl<T, F: FnOnce(&mut T)> Drop for AbortGuard<T, F> {
    fn drop(&mut self) {
        if let Some(recover) = self.recover.take() {
            recover(&mut self.transport);
        }
    }
}

/// Check the same input as EdlSession::open before leaving a usable transport.
/// Still pass the original pick to open so upload tracking remembers the .x.
pub(crate) fn preflight_loader(path: &std::path::Path) -> Result<(), String> {
    use ltbox_core::sahara_xml;
    let failed = |detail| {
        tr_args!(
            "err_edl_session_open_failed",
            error = ltbox_device::edl::EdlError::Session(detail).to_string()
        )
    };
    let manifest;
    let path = if sahara_xml::is_encrypted_manifest_filename(path) {
        manifest = path.with_file_name(sahara_xml::MANIFEST_FILENAME);
        ltbox_core::crypto::decrypt_file(path, &manifest)
            .map_err(|e| failed(format!("Decrypt loader manifest {}: {e}", path.display())))?;
        &manifest
    } else {
        path
    };
    if sahara_xml::is_manifest_filename(path) {
        sahara_xml::load_image_slots(path).map_err(|e| failed(format!("Sahara manifest: {e}")))?;
    } else {
        std::fs::read(path).map_err(|e| failed(format!("Failed to read loader: {e}")))?;
    }
    Ok(())
}

/// Which device to talk to is unsettled: abort, never wait for a manual EDL
/// reboot of some device.
fn is_adb_selection_error(error: &AdbError) -> bool {
    matches!(
        error,
        AdbError::MultipleDevices
            | AdbError::AmbiguousTarget
            | AdbError::TargetMismatch { .. }
            | AdbError::Selection(_)
    )
}

pub(crate) fn is_fastboot_selection_error(error: &FastbootError) -> bool {
    matches!(
        error,
        FastbootError::MultipleDevices
            | FastbootError::AmbiguousTarget
            | FastbootError::TargetMismatch { .. }
            | FastbootError::Selection(_)
    )
}

/// Whether the target has entered EDL, for the ADB wait after a Fastboot reboot.
/// Without a target this is `edl::check_device()` as before. With one it is the
/// EDL resolve; a refused proof is stored in `refused` and ends the wait at once
/// instead of reading as "not yet".
fn target_reached_edl(targeted: bool, refused: &mut Option<String>) -> bool {
    if !targeted {
        return ltbox_device::edl::check_device();
    }
    match ltbox_device::selection::resolve(DeviceMode::Edl) {
        Ok(found) => found.is_some(),
        Err(UsbSelectionError::Enumeration(error)) => {
            tracing::debug!("USB enumeration failed while waiting for EDL: {error}");
            false
        }
        Err(error) => {
            *refused = Some(error.to_string());
            true
        }
    }
}

pub(super) fn edl_error_detail(error: &ltbox_device::edl::EdlError) -> String {
    use ltbox_device::edl::EdlError;
    match error {
        EdlError::PortNotSeen(d) => tr_args!("live_edl_not_seen_timeout", seconds = d.as_secs()),
        EdlError::PortTimeout(d) => tr_args!("live_edl_wait_timeout", seconds = d.as_secs()),
        EdlError::PortNotFound => ltbox_core::i18n::tr("live_edl_port_not_found"),
        other => other.to_string(),
    }
}

/// Require a stable, unambiguous port before opening a transport.
pub(crate) fn wait_for_edl_ready(tag: &str) -> Result<(), ()> {
    ltbox_core::live!("[{tag}] {}", ltbox_core::i18n::tr("live_wait_edl_port"));
    match ltbox_device::edl::wait_for_device() {
        Ok(_) => {
            ltbox_core::live!("[{tag}] {}", ltbox_core::i18n::tr("live_edl_ready"));
            Ok(())
        }
        Err(e) => {
            ltbox_core::live!("[{tag}] {}", edl_error_detail(&e));
            ltbox_core::live!(
                "{}",
                ltbox_core::i18n::tr("live_edl_open_failed_reboot_notice")
            );
            Err(())
        }
    }
}

/// The first open can fail during loader checks, port selection, or handshake.
pub(crate) fn open_edl_session(
    loader: &std::path::Path,
) -> Result<ltbox_device::edl::EdlSession, String> {
    match ltbox_device::edl::EdlSession::open(loader) {
        Ok(session) => Ok(session),
        Err(e) => {
            ltbox_core::live!(
                "{}",
                ltbox_core::i18n::tr("live_edl_open_failed_reboot_notice")
            );
            Err(tr_args!(
                "err_edl_session_open_failed",
                error = edl_error_detail(&e)
            ))
        }
    }
}

pub(crate) fn wait_for_manual_edl(tag: &str) -> Result<(), ()> {
    ltbox_core::live!(
        "[{tag}] {}",
        ltbox_core::i18n::tr("live_manual_reboot_edl_wait")
    );
    wait_for_edl_ready(tag)
}

fn verify_slot(expected: Slot, observed: Option<&str>) -> Result<(), String> {
    let Some(raw) = observed else {
        return Err(ltbox_core::i18n::tr("slot_err_adb_empty"));
    };
    match Slot::from_suffix(raw) {
        Some(slot) if slot == expected => Ok(()),
        // A failed pending slot fell back while Android booted.
        Some(slot) => Err(tr_args!(
            "err_edl_slot_mismatch",
            expected = expected.suffix(),
            actual = slot.suffix()
        )),
        None => Err(tr_args!("slot_err_adb_unexpected", slot = raw)),
    }
}

// Keep the existing manual route even for a Fastboot start. Its slot
// evidence travels with the transition until the GPT can be checked.
fn slot_entry(
    conn: ConnectionStatus,
    live: ConnectionStatus,
    slot: Slot,
) -> (EdlEntryAction, Option<Slot>) {
    let expected =
        (conn == ConnectionStatus::Fastboot || live == ConnectionStatus::Fastboot).then_some(slot);
    (edl_entry_action(live), expected)
}

pub(crate) fn verify_edl_slot(
    expected: Option<Slot>,
    read: impl FnOnce() -> Result<Option<&'static str>, ltbox_device::edl::EdlError>,
) -> Result<(), String> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let error = match read() {
        Ok(Some(actual)) if Slot::from_suffix(actual) == Some(expected) => return Ok(()),
        Ok(Some(actual)) => tr_args!(
            "err_edl_slot_mismatch",
            expected = expected.suffix(),
            actual = actual
        ),
        Ok(None) => tr_args!(
            "err_edl_slot_unconfirmed",
            expected = expected.suffix(),
            error = "boot_a/boot_b ACTIVE"
        ),
        Err(error) => tr_args!(
            "err_edl_slot_unconfirmed",
            expected = expected.suffix(),
            error = edl_error_detail(&error)
        ),
    };
    ltbox_core::live!("[EDL] {error}");
    Err(error)
}

pub(crate) fn reset_if_in_edl(loader: &std::path::Path) {
    if ltbox_device::edl::check_device() {
        if let Ok(mut session) = ltbox_device::edl::EdlSession::open(loader) {
            session.reset_tolerant();
        } else {
            ltbox_core::live_tr!("EDL", "log_edl_reset_reopen_skipped");
        }
    }
}

fn reboot_adb_to_edl(
    tag: &str,
    mgr: &mut ltbox_device::adb::AdbManager,
    expected: Option<Slot>,
    verified: &mut bool,
) -> Result<(), ()> {
    // The command echo (`adb reboot edl`) is suppressed; the user only sees the outcome (waiting /
    // reached EDL / failure).
    //
    // `mgr` is caller-provided so the Fastboot->ADB->EDL path reuses the `AdbManager` it already
    // opened in `wait_for_device`. A second one would be another libusb claimer on the same endpoint
    // while the cached `ADBUSBDevice` is alive: `LIBUSB_ERROR_BUSY`, bucketed by `check_device_state`
    // as `Some("unauthorized")`, so the worker would bail to `wait_for_manual_edl` for an authorized
    // device. `check_device_state` (not `check_device`, which accepts only `Device`) lets recovery-state
    // ADB also seed the serial before `reboot edl`.
    let state = match mgr.check_device_state() {
        Ok(s) => s,
        Err(e) => {
            ltbox_core::live!(
                "[{tag}] {}",
                tr_args!("live_adb_state_probe_failed", error = e.to_string())
            );
            if is_adb_selection_error(&e) {
                return Err(());
            }
            return wait_for_manual_edl(tag);
        }
    };
    match state {
        Some("device") | Some("recovery") => {}
        Some(other) => {
            ltbox_core::live!(
                "[{tag}] {}",
                tr_args!("live_adb_state_cannot_reboot_edl", state = other)
            );
            return wait_for_manual_edl(tag);
        }
        None => {
            ltbox_core::live!(
                "[{tag}] {}",
                ltbox_core::i18n::tr("live_no_adb_device_found")
            );
            return wait_for_manual_edl(tag);
        }
    }
    if let Some(expected) = expected {
        for attempt in 1..=5 {
            let failure = match mgr.shell("getprop ro.boot.slot_suffix") {
                Ok(value) if !value.trim().is_empty() => {
                    verify_slot(expected, Some(value.trim())).map_err(|error| {
                        ltbox_core::live!("[{tag}] {error}");
                    })?;
                    // `adb reboot edl` follows directly; the slot cannot change
                    // on the way, so EDL need not confirm it again.
                    *verified = true;
                    break;
                }
                Ok(_) => ltbox_core::i18n::tr("slot_err_adb_empty"),
                Err(error) => {
                    let detail = tr_args!("slot_err_adb_shell_failed", error = error.to_string());
                    if is_adb_selection_error(&error) {
                        ltbox_core::live!("[{tag}] {detail}");
                        return Err(());
                    }
                    detail
                }
            };
            if attempt == 5 {
                ltbox_core::live!("[{tag}] {failure}");
                return wait_for_manual_edl(tag);
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    match mgr.reboot("edl") {
        Ok(_) => wait_for_edl_ready(tag),
        Err(e) => {
            ltbox_core::live!(
                "[{tag}] {}",
                tr_args!("live_adb_reboot_edl_failed", error = e.to_string())
            );
            if is_adb_selection_error(&e) {
                return Err(());
            }
            wait_for_manual_edl(tag)
        }
    }
}

fn fastboot_reboot_then_adb_edl(
    tag: &str,
    expected: Option<Slot>,
    verified: &mut bool,
) -> Result<(), ()> {
    // The device boots into the OS so ADB comes up for the following `adb reboot edl`. `oem edl` is
    // deliberately not used (it misbehaves on some devices).
    match ltbox_device::fastboot::FastbootDevice::open() {
        Ok(mut dev) => {
            if let Err(e) = dev.reboot() {
                ltbox_core::live!(
                    "[{tag}] {}",
                    tr_args!("live_fastboot_reboot_failed", error = e.to_string())
                );
                if is_fastboot_selection_error(&e) {
                    return Err(());
                }
                return wait_for_manual_edl(tag);
            }
        }
        Err(e) => {
            ltbox_core::live!(
                "[{tag}] {}",
                tr_args!("err_fastboot_open_failed", error = e.to_string())
            );
            if is_fastboot_selection_error(&e) {
                return Err(());
            }
            return wait_for_manual_edl(tag);
        }
    }

    ltbox_core::live!(
        "[{tag}] {}",
        ltbox_core::i18n::tr("live_adb_wait_after_fastboot")
    );
    let mut mgr = ltbox_device::adb::AdbManager::new();
    // Some devices reboot straight into EDL/9008 and never bring ADB up. Poll
    // the EDL port alongside the ADB wait so the moment 9008 appears we skip the
    // (otherwise full-timeout) ADB wait and go straight to EDL.
    let targeted = ltbox_device::selection::current_target().is_some();
    let mut refused = None;
    let waited = mgr.wait_for_device_or(|| target_reached_edl(targeted, &mut refused));
    if let Some(error) = refused {
        // The EDL device that appeared cannot be proven to be the chosen one.
        ltbox_core::live!("[{tag}] {error}");
        return Err(());
    }
    match waited {
        // ADB device came up — reuse the same `mgr` (it already holds the
        // cached `ADBUSBDevice`) for `reboot_adb_to_edl` instead of opening a
        // second one — see that fn's doc comment for the USB-claim race.
        Ok(true) => reboot_adb_to_edl(tag, &mut mgr, expected, verified),
        // EDL appeared before ADB — skip the ADB wait entirely.
        Ok(false) => {
            ltbox_core::live!(
                "[{tag}] {}",
                ltbox_core::i18n::tr("live_edl_detected_skip_adb")
            );
            wait_for_edl_ready(tag)
        }
        Err(e) => {
            ltbox_core::live!(
                "[{tag}] {}",
                tr_args!("live_adb_wait_after_fastboot_failed", error = e.to_string())
            );
            if is_adb_selection_error(&e) {
                return Err(());
            }
            wait_for_manual_edl(tag)
        }
    }
}

pub(crate) fn transition_to_edl_for_slot(
    conn: ConnectionStatus,
    observation: SlotObservation,
) -> Result<Option<Slot>, String> {
    ltbox_device::selection::ensure_unambiguous_target().map_err(|e| {
        let error = tr_args!("log_operation_error", error = e.to_string());
        ltbox_core::live!("[EDL] {error}");
        e.to_string()
    })?;
    let live = crate::probe_connection_for_edl().unwrap_or(conn);
    // Carry the probe source for future diagnostics. Only the starting and live
    // connections determine whether Fastboot slot confirmation is required.
    let (action, expected) = slot_entry(conn, live, observation.slot);
    let mut verified = false;
    ensure_edl_inner(action, "EDL", expected, &mut verified)
        .map_err(|()| ltbox_core::i18n::tr("err_edl_transition_failed"))?;
    Ok(slot_left_for_edl(expected, verified))
}

/// Only a slot the ADB hop did not confirm is left for the GPT check in EDL.
fn slot_left_for_edl(expected: Option<Slot>, verified_on_adb: bool) -> Option<Slot> {
    expected.filter(|_| !verified_on_adb)
}

pub(crate) fn ensure_edl(conn: ConnectionStatus, tag: &str) -> Result<(), ()> {
    ensure_edl_inner(edl_entry_action(conn), tag, None, &mut false)
}

fn ensure_edl_inner(
    action: EdlEntryAction,
    tag: &str,
    expected: Option<Slot>,
    verified: &mut bool,
) -> Result<(), ()> {
    if let Err(error) = ltbox_device::selection::ensure_unambiguous_target() {
        ltbox_core::live!("[{tag}] {error}");
        return Err(());
    }
    match action {
        EdlEntryAction::AlreadyEdl => {
            ltbox_core::live!("[{tag}] {}", ltbox_core::i18n::tr("live_edl_already"));
            Ok(())
        }
        EdlEntryAction::AdbReboot => {
            let mut mgr = ltbox_device::adb::AdbManager::new();
            reboot_adb_to_edl(tag, &mut mgr, expected, verified)
        }
        EdlEntryAction::FastbootRebootThenAdb => {
            fastboot_reboot_then_adb_edl(tag, expected, verified)
        }
        EdlEntryAction::ManualWait => wait_for_manual_edl(tag),
    }
}

#[test]
fn fastboot_slot_requires_matching_adb_evidence() {
    assert!(verify_slot(Slot::B, Some("_b")).is_ok());
    assert!(verify_slot(Slot::A, Some("_a")).is_ok());
    assert!(verify_slot(Slot::B, Some("_a")).is_err());
    assert!(verify_slot(Slot::A, Some("_b")).is_err());
    assert!(verify_slot(Slot::B, None).is_err());
}

#[test]
fn adb_confirmed_slot_skips_the_gpt_check() {
    assert_eq!(slot_left_for_edl(Some(Slot::B), true), None);
    assert_eq!(slot_left_for_edl(Some(Slot::B), false), Some(Slot::B));
    assert_eq!(slot_left_for_edl(None, false), None);
    assert!(verify_slot(Slot::B, Some("_a")).unwrap_err().contains("_a"));
}

#[test]
fn fastboot_manual_entry_retains_slot_for_gpt_check() {
    for (live, action) in [
        (
            ConnectionStatus::AdbUnauthorized,
            EdlEntryAction::ManualWait,
        ),
        (ConnectionStatus::Edl, EdlEntryAction::AlreadyEdl),
    ] {
        assert_eq!(
            slot_entry(ConnectionStatus::Fastboot, live, Slot::B),
            (action, Some(Slot::B))
        );
    }
}

#[test]
fn edl_slot_guard_stops_before_dump_without_matching_evidence() {
    for observed in [
        Ok(Some("_a")),
        Ok(None),
        Err(ltbox_device::edl::EdlError::PortNotFound),
    ] {
        let mut dumped = false;
        let result = verify_edl_slot(Some(Slot::B), || observed).map(|()| dumped = true);
        assert!(result.is_err());
        assert!(!dumped);
    }
    assert!(verify_edl_slot(Some(Slot::B), || Ok(Some("_b"))).is_ok());
    assert!(verify_edl_slot(None, || panic!("ADB start needs no GPT probe")).is_ok());
}
