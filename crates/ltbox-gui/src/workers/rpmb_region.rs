//! RPMB region worker: change the region code stored in RPMB on TB323FU with
//! `fastboot oem unlock-region <ROW|PRC>`, then send the device back to the
//! mode it started in. Pure decisions live apart from the USB I/O.

use crate::{ConnectionStatus, DeviceRegion, PhaseReporter};
use ltbox_core::i18n::tr;
use ltbox_core::{live_tr, tr_args};
use ltbox_device::fastboot::FastbootError;
use std::time::Duration;

/// Region code `fastboot oem unlock-region` accepts.
pub(crate) fn rpmb_region_arg(region: DeviceRegion) -> &'static str {
    match region {
        DeviceRegion::Prc => "PRC",
        DeviceRegion::Row => "ROW",
    }
}

/// Where the device is sent once the command has been answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RpmbRegionRestore {
    RebootSystem,
    StayInBootloader,
    RebootFastbootd,
}

/// `None` when the tool may not start from this transport.
pub(crate) fn rpmb_region_restore(
    start: ConnectionStatus,
    started_in_fastbootd: bool,
) -> Option<RpmbRegionRestore> {
    match (start, started_in_fastbootd) {
        (ConnectionStatus::Adb, _) => Some(RpmbRegionRestore::RebootSystem),
        (ConnectionStatus::Fastboot, false) => Some(RpmbRegionRestore::StayInBootloader),
        (ConnectionStatus::Fastboot, true) => Some(RpmbRegionRestore::RebootFastbootd),
        _ => None,
    }
}

/// Error shown when the bootloader refused the change. The bootloader's FAIL
/// text is the response; any other error falls back to its own description.
/// A failed restore is appended, never substituted for the oem error.
fn rejection_message(error: &FastbootError, restore_error: Option<String>) -> String {
    let response = match error {
        FastbootError::CommandFailed(payload) if !payload.trim().is_empty() => payload.clone(),
        other => other.to_string(),
    };
    let mut message = tr_args!("err_rpmb_region_rejected", response = response);
    if let Some(restore) = restore_error {
        message.push(' ');
        message.push_str(&restore);
    }
    message
}

/// Send the device back to where it started. `Err` carries the error text.
fn restore_device(
    dev: &mut ltbox_device::fastboot::FastbootDevice,
    restore: RpmbRegionRestore,
) -> Result<(), String> {
    match restore {
        RpmbRegionRestore::RebootSystem => dev.reboot().map_err(|e| e.to_string()),
        RpmbRegionRestore::RebootFastbootd => dev.reboot_fastboot().map_err(|e| e.to_string()),
        RpmbRegionRestore::StayInBootloader => Ok(()),
    }
}

/// The fastboot device must be the one the tool was started on: the model
/// gate was decided for that device, and another one may have taken its place
/// while it rebooted. An unknown start serial cannot be compared.
fn verify_same_device(expected_serial: &str, reported: &str) -> Result<(), String> {
    let (expected, reported) = (expected_serial.trim(), reported.trim());
    if expected.is_empty() || expected == reported {
        Ok(())
    } else {
        Err(FastbootError::TargetMismatch {
            expected: expected.to_string(),
            found: reported.to_string(),
        }
        .to_string())
    }
}

fn check_device_identity(
    dev: &mut ltbox_device::fastboot::FastbootDevice,
    expected_serial: &str,
) -> Result<(), String> {
    if expected_serial.trim().is_empty() {
        return Ok(());
    }
    let reported = dev.getvar("serialno").map_err(|e| e.to_string())?;
    verify_same_device(expected_serial, &reported)
}

pub(crate) fn rpmb_region_worker(
    conn: ConnectionStatus,
    device_model: String,
    device_serial: String,
    region: DeviceRegion,
    phases: PhaseReporter,
) -> Result<(), String> {
    use ltbox_device::adb::AdbManager;
    use ltbox_device::fastboot::FastbootDevice;

    if !ltbox_core::model::capabilities(&device_model).rpmb_region_switch {
        return Err(tr("adv_rpmb_region_unavailable"));
    }
    if rpmb_region_restore(conn, false).is_none() {
        return Err(tr("adv_rpmb_region_needs_adb_or_fastboot"));
    }

    ltbox_core::live!("[Region] {}", phases.marker(1));
    let mut dev = if conn == ConnectionStatus::Adb {
        // The reboot call often reports a dropped transport although the
        // device did reboot, so its error only counts if Fastboot never appears.
        let reboot = AdbManager::new().reboot("bootloader");
        FastbootDevice::wait_for_device_within(Duration::from_secs(60)).map_err(
            |wait| match reboot {
                Err(reboot) => reboot.to_string(),
                Ok(()) => wait.to_string(),
            },
        )?
    } else {
        FastbootDevice::open().map_err(|e| e.to_string())?
    };
    check_device_identity(&mut dev, &device_serial)?;
    let in_userspace = dev.is_userspace();
    let started_in_fastbootd = conn == ConnectionStatus::Fastboot && in_userspace;
    let restore = rpmb_region_restore(conn, started_in_fastbootd)
        .ok_or_else(|| tr("adv_rpmb_region_needs_adb_or_fastboot"))?;

    if in_userspace {
        // fastbootd does not carry the oem handler: go back to the bootloader.
        dev.reboot_bootloader().map_err(|e| e.to_string())?;
        drop(dev);
        // Let the old endpoint disappear so it is not reopened.
        std::thread::sleep(Duration::from_secs(3));
        dev = FastbootDevice::wait_for_device_within(Duration::from_secs(60))
            .map_err(|e| e.to_string())?;
        check_device_identity(&mut dev, &device_serial)?;
        if dev.is_userspace() {
            return Err("The device is still in fastbootd; the region code was not sent".into());
        }
    }

    ltbox_core::live!("[Region] {}", phases.marker(2));
    let arg = rpmb_region_arg(region);
    live_tr!("Region", "live_rpmb_region_sending", region = arg);
    phases.mark_writes_started();
    let outcome = dev.oem(&format!("unlock-region {arg}"));

    // A refused command stays the failed phase; only a success moves on.
    if outcome.is_ok() {
        ltbox_core::live!("[Region] {}", phases.marker(3));
    }
    live_tr!("Region", "live_rpmb_region_restore");
    let restored = restore_device(&mut dev, restore);

    match (outcome, restored) {
        (Err(error), restored) => Err(rejection_message(&error, restored.err())),
        (Ok(_), Err(restore_error)) => Err(restore_error),
        (Ok(_), Ok(())) => {
            live_tr!("Region", "live_rpmb_region_changed", region = arg);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> PhaseReporter {
        // Same translator the other tests install, so `tr` is stable under
        // parallel test threads.
        crate::translations::install_core_translator(crate::Language::En);
        PhaseReporter::from_labels(vec!["a".into(), "b".into(), "c".into()])
    }

    #[test]
    fn rpmb_region_arg_maps_each_region() {
        assert_eq!(rpmb_region_arg(DeviceRegion::Prc), "PRC");
        assert_eq!(rpmb_region_arg(DeviceRegion::Row), "ROW");
    }

    #[test]
    fn rpmb_region_restore_truth_table() {
        use RpmbRegionRestore::*;
        assert_eq!(
            rpmb_region_restore(ConnectionStatus::Adb, false),
            Some(RebootSystem)
        );
        assert_eq!(
            rpmb_region_restore(ConnectionStatus::Fastboot, false),
            Some(StayInBootloader)
        );
        assert_eq!(
            rpmb_region_restore(ConnectionStatus::Fastboot, true),
            Some(RebootFastbootd)
        );
        for started_in_fastbootd in [false, true] {
            for conn in [
                ConnectionStatus::Edl,
                ConnectionStatus::AdbRecovery,
                ConnectionStatus::AdbSideload,
                ConnectionStatus::AdbUnauthorized,
                ConnectionStatus::AdbServerBlocking,
                ConnectionStatus::None,
            ] {
                assert_eq!(rpmb_region_restore(conn, started_in_fastbootd), None);
            }
        }
    }

    #[test]
    fn rpmb_region_worker_refuses_non_capable_model_before_io() {
        for model in ["TB324ZC", ""] {
            let phases = plan();
            let err = rpmb_region_worker(
                ConnectionStatus::Fastboot,
                model.to_string(),
                String::new(),
                DeviceRegion::Row,
                phases.clone(),
            )
            .unwrap_err();
            assert_eq!(err, tr("adv_rpmb_region_unavailable"));
            assert_eq!(phases.current_step(), 0);
            assert!(!phases.writes_started());
        }
    }

    #[test]
    fn rpmb_region_worker_refuses_other_transports_before_io() {
        for conn in [ConnectionStatus::Edl, ConnectionStatus::None] {
            let phases = plan();
            let err = rpmb_region_worker(
                conn,
                "TB323FU".to_string(),
                String::new(),
                DeviceRegion::Prc,
                phases.clone(),
            )
            .unwrap_err();
            assert_eq!(err, tr("adv_rpmb_region_needs_adb_or_fastboot"));
            assert_eq!(phases.current_step(), 0);
            assert!(!phases.writes_started());
        }
    }

    #[test]
    fn rpmb_region_refuses_a_different_fastboot_device() {
        assert!(verify_same_device("HA1ABC", " HA1ABC\n").is_ok());
        // An unknown start serial cannot be compared.
        assert!(verify_same_device("", "HA1ABC").is_ok());
        let err = verify_same_device("HA1ABC", "HA2XYZ").unwrap_err();
        assert!(err.contains("HA1ABC") && err.contains("HA2XYZ"), "{err}");
    }

    #[test]
    fn rejection_message_carries_payload_and_restore_error() {
        crate::translations::install_core_translator(crate::Language::En);
        let rejected = FastbootError::CommandFailed("unknown command".into());
        let message = rejection_message(&rejected, None);
        assert!(message.contains("unknown command"), "{message}");

        let message = rejection_message(&rejected, Some("restore broke".into()));
        assert!(message.contains("unknown command"), "{message}");
        assert!(message.ends_with(" restore broke"), "{message}");

        let empty = FastbootError::CommandFailed(String::new());
        let message = rejection_message(&empty, None);
        assert!(message.contains(&empty.to_string()), "{message}");

        let other = FastbootError::DeviceNotFound;
        let message = rejection_message(&other, Some("restore broke".into()));
        assert!(message.contains(&other.to_string()), "{message}");
        assert!(message.contains("restore broke"), "{message}");
    }
}
