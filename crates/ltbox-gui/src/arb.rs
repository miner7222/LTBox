//! ARB (anti-rollback) detection worker and its UTC timestamp helpers.

use crate::workers::edl_transition::{AbortGuard, preflight_loader};
use crate::*;

/// Format a unix timestamp (seconds) as `YYYY-MM-DD HH:MM:SS UTC`.
/// Independent of the local-time backup naming. A value outside chrono's
/// representable range falls back to the bare decimal seconds.
pub(crate) fn format_unix_timestamp_utc(ts: u64) -> String {
    match unix_to_datetime(ts) {
        Some(datetime) => datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        None => ts.to_string(),
    }
}

/// Date-only rendering of a rollback index (`YYYY-MM-DD`, UTC); the
/// time of day carries no meaning for a rollback floor.
pub(crate) fn format_unix_date_utc(ts: u64) -> String {
    match unix_to_datetime(ts) {
        Some(datetime) => datetime.format("%Y-%m-%d").to_string(),
        None => ts.to_string(),
    }
}

fn unix_to_datetime(ts: u64) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp(i64::try_from(ts).ok()?, 0)
}

/// Whether the rollback floors can be read over fastboot instead of needing
/// an EDL programmer (`ModelCapabilities::rollback_floor_via_fastboot`).
pub(crate) fn rollback_query_uses_fastboot(conn: ConnectionStatus, model: &str) -> bool {
    matches!(
        conn,
        ConnectionStatus::Adb | ConnectionStatus::AdbRecovery | ConnectionStatus::Fastboot
    ) && ltbox_core::model::capabilities(model).rollback_floor_via_fastboot
}

impl App {
    pub(crate) fn rollback_query_needs_loader(&self) -> bool {
        !rollback_query_uses_fastboot(self.device.connection, &self.device.model)
    }

    pub(crate) fn can_query_rollback(&self) -> bool {
        crate::model::device::is_rollback_protected_model(&self.device.model)
            && self.device_reachable()
            && (!self.rollback_query_needs_loader()
                || self.adv_wizard.file_path.as_deref().is_some_and(|path| {
                    std::path::Path::new(path).is_file()
                        && self.loader_fits_model(std::path::Path::new(path))
                }))
    }
}

/// Report stored fastboot floors on supported models, otherwise inspect AVB
/// metadata over EDL. An EDL image index is not a hardware rollback floor.
#[allow(clippy::too_many_arguments)]
pub(crate) fn detect_arb_run(
    conn: ConnectionStatus,
    device_model: String,
    loader_path: Option<String>,
    _i_anti: &str,
    i_not: &str,
    i_reboot_fastboot: &str,
    i_reboot_system: &str,
    i_edl_dump: &str,
    phases: PhaseReporter,
) -> Result<(), String> {
    use ltbox_device::adb::AdbManager;
    use ltbox_device::fastboot::FastbootDevice;
    if !crate::model::device::is_rollback_protected_model(&device_model) {
        return Err(i_not.to_string());
    }
    ltbox_core::live!("[ARB] {}", phases.marker(1));
    if rollback_query_uses_fastboot(conn, &device_model) {
        let mut bridge = AbortGuard::new(None::<FastbootDevice>, |device| {
            if conn != ConnectionStatus::Fastboot {
                let rebooted = device.as_mut().is_some_and(|dev| {
                    ltbox_core::live!("[ARB] {i_reboot_system}");
                    dev.reboot()
                        .inspect_err(|e| {
                            live_tr!("ARB", "live_fastboot_reboot_failed", error = e.to_string());
                        })
                        .is_ok()
                });
                if !rebooted {
                    // No handle, or a poisoned one: reboot through a fresh handle.
                    drop(device.take());
                    crate::workers::flash::reboot_fastboot_to_system_after_pre_edl_abort(false);
                }
            }
        });
        if conn != ConnectionStatus::Fastboot {
            ltbox_core::live!("[ARB] {i_reboot_fastboot}");
            // The reboot call often reports a dropped transport although the
            // device did reboot, so its error only counts if Fastboot never appears.
            let reboot = AdbManager::new().reboot("bootloader");
            FastbootDevice::wait_for_device_within(std::time::Duration::from_secs(60)).map_err(
                |wait| match reboot {
                    Err(reboot) => reboot.to_string(),
                    Ok(()) => wait.to_string(),
                },
            )?;
        }
        ltbox_core::live!("[ARB] {}", phases.marker(2));
        let dev = bridge
            .transport
            .insert(FastbootDevice::open().map_err(|e| e.to_string())?);
        let vars = dev.get_all_vars().map_err(|e| e.to_string())?;
        let mut indices: Vec<_> = vars.rollback_indices.into_iter().collect();
        indices.sort_by_key(|(index, _)| *index);
        ltbox_core::live!("[ARB] {}", phases.marker(4));
        for (index, value) in &indices {
            ltbox_core::live!("[ARB] stored_rollback_index:{index} = {value}");
        }
        ltbox_core::live!("[ARB] {}", phases.marker(5));
        ltbox_core::live!("[ARB] {i_reboot_system}");
        let reboot = dev.reboot();
        bridge.disarm();
        reboot.map_err(|e| e.to_string())?;
        if indices.is_empty() {
            return Err("fastboot did not report rollback indices".into());
        }
        return Ok(());
    }

    let loader = loader_path
        .filter(|p| std::path::Path::new(p).is_file())
        .ok_or_else(|| "An EDL loader is required for rollback inspection".to_string())?;
    preflight_loader(std::path::Path::new(&loader))?;
    let temporary = tempfile::tempdir().map_err(|e| e.to_string())?;
    // Capture the slot before leaving a readable transport. When starting in
    // EDL no active-slot claim can be made, so report both slots explicitly.
    let slots = if matches!(
        conn,
        ConnectionStatus::Adb | ConnectionStatus::AdbRecovery | ConnectionStatus::Fastboot
    ) {
        vec![
            ltbox_device::controller::poll_active_slot(std::time::Duration::from_secs(30))
                .map_err(|e| e.to_string())?,
        ]
    } else {
        vec!["_a".to_string(), "_b".to_string()]
    };
    ltbox_core::live!("[ARB] {}", phases.marker(3));
    ensure_edl(conn, "ARB").map_err(|()| "Failed to enter EDL".to_string())?;
    let mut guard = AbortGuard::new(
        open_edl_session(std::path::Path::new(&loader))?,
        |session| {
            // EDL starts stay in EDL via EdlSession::drop.
            if slots.len() == 1 {
                session.reset_tolerant();
            }
        },
    );
    ltbox_core::live!("[ARB] {i_edl_dump}");
    dump_slot_rollback_indices(&mut guard.transport, &slots, temporary.path())?;
    ltbox_core::live!("[ARB] {}", phases.marker(4));
    live_tr!("ARB", "arb_edl_index_trust_warning");
    ltbox_core::live!("[ARB] {}", phases.marker(5));
    ltbox_core::live!("[ARB] {i_reboot_system}");
    guard.transport.reset_tolerant();
    guard.disarm();
    Ok(())
}

/// Dump `boot` + `vbmeta_system` per slot and log each image's rollback index.
///
/// With both slots (an EDL start, where the active slot is unknown), a slot
/// whose images carry no parseable AVB metadata is reported and skipped:
/// stock rawprograms leave the `_b` images unwritten, so a factory or freshly
/// flashed device has nothing to parse there. A failed dump is a transport
/// error and still aborts, and at least one slot must be readable.
fn dump_slot_rollback_indices(
    session: &mut ltbox_device::edl::EdlSession,
    slots: &[String],
    temporary: &std::path::Path,
) -> Result<(), String> {
    let tolerate_unreadable_slot = slots.len() > 1;
    let mut readable_slots = 0usize;
    for slot in slots {
        let mut slot_readable = true;
        for (name, lun) in [("boot", 4), ("vbmeta_system", 0)] {
            let partition = format!("{name}{slot}");
            let output = temporary.join(format!("{partition}.img"));
            session
                .dump_partition(&partition, &output, 0, lun)
                .map_err(|e| format!("dump {partition}: {e}"))?;
            match ltbox_patch::avb::extract_image_avb_info(&output) {
                Ok(info) => {
                    ltbox_core::live!("[ARB] {partition} = {}", info.rollback_index);
                }
                Err(e) if tolerate_unreadable_slot => {
                    ltbox_core::live!("[ARB] {partition}: {e}");
                    slot_readable = false;
                }
                Err(e) => return Err(format!("{partition} AVB: {e}")),
            }
        }
        if slot_readable {
            readable_slots += 1;
        }
    }
    if readable_slots == 0 {
        return Err("no slot has readable AVB metadata".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod query_tests {
    use super::*;
    use crate::poll_state::civil_from_days_ordinal;

    #[test]
    fn unix_timestamps_format_as_utc_and_dates_round_trip() {
        assert_eq!(format_unix_timestamp_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            format_unix_timestamp_utc(951_782_400 + 86_399),
            "2000-02-29 23:59:59 UTC"
        );
        assert_eq!(
            format_unix_timestamp_utc(4_102_444_800),
            "2100-01-01 00:00:00 UTC"
        );
        assert_eq!(format_unix_date_utc(1_700_000_000), "2023-11-14");
        assert_eq!(format_unix_timestamp_utc(u64::MAX), u64::MAX.to_string());
        assert_eq!(civil_from_days_ordinal(2000, 2, 29), Some(11_016));
        assert_eq!(civil_from_days_ordinal(1969, 12, 31), Some(-1));
        assert_eq!(civil_from_days_ordinal(2100, 2, 29), None);
        assert_eq!(civil_from_days_ordinal(2023, 13, 1), None);
        assert_eq!(civil_from_days_ordinal(2023, 0, 1), None);
    }

    #[test]
    fn only_known_fastboot_models_use_stored_floors() {
        for model in ["TB321FU", "TB520FU"] {
            assert!(rollback_query_uses_fastboot(ConnectionStatus::Adb, model));
            assert!(rollback_query_uses_fastboot(
                ConnectionStatus::Fastboot,
                model
            ));
            assert!(!rollback_query_uses_fastboot(ConnectionStatus::Edl, model));
        }
        for model in ["", "unknown", "TB322FC", "TB320FC", "TB324ZC"] {
            assert!(!rollback_query_uses_fastboot(ConnectionStatus::Adb, model));
        }
    }

    #[test]
    fn exempt_device_is_gated_and_unknown_edl_requires_a_loader() {
        let mut app = App::default();
        app.device.connection = ConnectionStatus::Adb;
        app.device.model = "TB322FC".into();
        assert!(!app.can_query_rollback());
        assert_eq!(
            app.update(Message::Adv(AdvMsg::AdvDetectArbExecStart))
                .units(),
            0
        );
        assert!(!app.operation.is_running());
        app.device.model.clear();
        app.device.connection = ConnectionStatus::Edl;
        assert!(app.rollback_query_needs_loader());
        assert!(!app.can_query_rollback());
        let loader = tempfile::Builder::new().suffix(".melf").tempfile().unwrap();
        app.adv_wizard.file_path = Some(loader.path().to_string_lossy().into_owned());
        assert!(app.can_query_rollback());
    }
}
