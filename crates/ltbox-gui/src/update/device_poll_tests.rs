use crate::{
    App, ConnectionStatus, DevicePollResult, DumpPartsStep, DumpPhysStep, FlashPartsStep,
    FlashPhysStep, Message, SimpleFlashStep,
};

fn rollback_floors() -> ltbox_patch::rollback::FastbootRollbackFloors {
    ltbox_patch::rollback::FastbootRollbackFloors {
        vbmeta_system_location: 2,
        vbmeta_system_index: 0x100,
        boot_location: 3,
        boot_index: 0x200,
    }
}

fn full_poll(serial: &str, status: ConnectionStatus) -> DevicePollResult {
    DevicePollResult {
        status,
        model: format!("model-{serial}"),
        slot: "_a".to_string(),
        firmware: format!("firmware-{serial}"),
        firmware_full: format!("full-firmware-{serial}"),
        arb: format!("arb-{serial}"),
        rollback_floors: Some(rollback_floors()),
        ram: format!("ram-{serial}"),
        storage: format!("storage-{serial}"),
        market_name: format!("market-{serial}"),
        serial: serial.to_string(),
        platform_supported: Some(true),
        ..DevicePollResult::default()
    }
}

fn serial_only_poll(serial: &str, status: ConnectionStatus) -> DevicePollResult {
    DevicePollResult {
        status,
        serial: serial.to_string(),
        ..DevicePollResult::default()
    }
}

#[test]
fn serial_swap_drops_snapshot_and_invalidates_transient_ui() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        "A",
        ConnectionStatus::Fastboot,
    )));

    app.device_info_popup = Some(("A".to_string(), crate::DeviceInfoState::Loading));
    app.ota_popup = Some((
        "A".to_string(),
        "full-firmware-A".to_string(),
        crate::OtaPopupState::Loading,
    ));
    app.qfil_popup = Some(("A".to_string(), crate::QfilPopupState::Loading));
    app.rollback_popup_open = true;
    app.queries.region_pending = Some(41);

    // A serial identifies B, but the rest of this poll is blank. B must not
    // inherit any identity or rollback data from A while the fields merge.
    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "B",
        ConnectionStatus::Fastboot,
    )));

    assert_eq!(app.device.connection, ConnectionStatus::Fastboot);
    assert_eq!(app.device.serial, "B");
    assert!(app.device.model.is_empty());
    assert!(app.device.slot.is_empty());
    assert!(app.device.firmware.is_empty());
    assert!(app.device.firmware_full.is_empty());
    assert!(app.device.arb.is_empty());
    assert!(app.device.ram.is_empty());
    assert!(app.device.storage.is_empty());
    assert!(app.device.market_name.is_empty());
    assert!(app.device.rollback_floors.is_none());
    assert!(app.device_info_popup.is_none());
    assert!(app.ota_popup.is_none());
    assert!(app.qfil_popup.is_none());
    assert!(!app.rollback_popup_open);
    assert!(app.queries.region_pending.is_none());
    // Results already in flight for A may finish after the swap.
    let _ = app.update(Message::DeviceInfoFetched(
        "A".into(),
        Err("old result".into()),
    ));
    let _ = app.update(Message::OtaFetched(
        "A".into(),
        "full-firmware-A".into(),
        Err("old result".into()),
    ));
    let _ = app.update(Message::QfilFetched("A".into(), Err("old result".into())));
    assert!(app.device_info_popup.is_none());
    assert!(app.ota_popup.is_none());
    assert!(app.qfil_popup.is_none());
}

#[test]
fn same_serial_blank_poll_retains_identity_snapshot() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        "A",
        ConnectionStatus::Fastboot,
    )));
    let expected_floors = app.device.rollback_floors;

    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "A",
        ConnectionStatus::Fastboot,
    )));

    assert_eq!(app.device.serial, "A");
    assert_eq!(app.device.model, "model-A");
    assert_eq!(app.device.slot, "_a");
    assert_eq!(app.device.firmware, "firmware-A");
    assert_eq!(app.device.firmware_full, "full-firmware-A");
    assert_eq!(app.device.arb, "arb-A");
    assert_eq!(app.device.ram, "ram-A");
    assert_eq!(app.device.storage, "storage-A");
    assert_eq!(app.device.market_name, "market-A");
    assert_eq!(app.device.rollback_floors, expected_floors);
}

#[test]
fn serialless_edl_preserves_identity_but_different_serial_resets_it() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        "A",
        ConnectionStatus::Fastboot,
    )));

    let _ = app.update(Message::DevicePolled(DevicePollResult {
        status: ConnectionStatus::Edl,
        ..DevicePollResult::default()
    }));

    assert_eq!(app.device.serial, "A");
    assert_eq!(app.device.model, "model-A");
    assert_eq!(app.device.firmware, "firmware-A");
    assert_eq!(app.device.ram, "ram-A");
    assert_eq!(app.device.storage, "storage-A");
    assert_eq!(app.device.market_name, "market-A");
    assert!(app.device.rollback_floors.is_none());

    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "B",
        ConnectionStatus::Adb,
    )));

    assert_eq!(app.device.serial, "B");
    assert!(app.device.model.is_empty());
    assert!(app.device.firmware.is_empty());
    assert!(app.device.ram.is_empty());
    assert!(app.device.storage.is_empty());
    assert!(app.device.market_name.is_empty());
    assert!(app.device.rollback_floors.is_none());
}

#[test]
fn disconnect_clears_snapshot_and_closes_transient_ui() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll("A", ConnectionStatus::Adb)));
    app.device_info_popup = Some(("A".to_string(), crate::DeviceInfoState::Loading));
    app.ota_popup = Some((
        "A".to_string(),
        "full-firmware-A".to_string(),
        crate::OtaPopupState::Loading,
    ));
    app.qfil_popup = Some(("A".to_string(), crate::QfilPopupState::Loading));
    app.rollback_popup_open = true;
    app.queries.region_pending = Some(42);

    let _ = app.update(Message::DevicePolled(DevicePollResult::default()));

    assert_eq!(app.device.connection, ConnectionStatus::None);
    assert!(app.device.serial.is_empty());
    assert!(app.device.model.is_empty());
    assert!(app.device.slot.is_empty());
    assert!(app.device.firmware.is_empty());
    assert!(app.device.firmware_full.is_empty());
    assert!(app.device.arb.is_empty());
    assert!(app.device.ram.is_empty());
    assert!(app.device.storage.is_empty());
    assert!(app.device.market_name.is_empty());
    assert!(app.device.rollback_floors.is_none());
    assert!(app.device_info_popup.is_none());
    assert!(app.ota_popup.is_none());
    assert!(app.qfil_popup.is_none());
    assert!(!app.rollback_popup_open);
    assert!(app.queries.region_pending.is_none());
}

#[test]
fn unknown_snapshot_is_cleared_when_first_known_serial_arrives() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        "",
        ConnectionStatus::Fastboot,
    )));

    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "A",
        ConnectionStatus::Adb,
    )));

    assert_eq!(app.device.serial, "A");
    assert!(app.device.model.is_empty());
    assert!(app.device.slot.is_empty());
    assert!(app.device.firmware.is_empty());
    assert!(app.device.firmware_full.is_empty());
    assert!(app.device.arb.is_empty());
    assert!(app.device.ram.is_empty());
    assert!(app.device.storage.is_empty());
    assert!(app.device.market_name.is_empty());
    assert!(app.device.rollback_floors.is_none());
}

#[test]
fn new_serial_applies_its_available_fields_after_reset() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        "A",
        ConnectionStatus::Fastboot,
    )));
    let _ = app.update(Message::DevicePolled(DevicePollResult {
        status: ConnectionStatus::Fastboot,
        serial: "B".into(),
        model: "model-B".into(),
        slot: "_b".into(),
        ..DevicePollResult::default()
    }));
    assert_eq!(app.device.serial, "B");
    assert_eq!(app.device.model, "model-B");
    assert_eq!(app.device.slot, "_b");
    assert!(app.device.firmware.is_empty());
    assert!(app.device.rollback_floors.is_none());
}

#[test]
fn blank_serial_fastboot_poll_does_not_prove_a_device_swap() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        "A",
        ConnectionStatus::Fastboot,
    )));
    app.rollback_popup_open = true;
    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "",
        ConnectionStatus::Fastboot,
    )));
    assert_eq!(app.device.serial, "A");
    assert_eq!(app.device.model, "model-A");
    assert_eq!(app.device.rollback_floors, Some(rollback_floors()));
    assert!(app.rollback_popup_open);
}

#[test]
fn disconnect_invalidates_partition_selection() {
    let mut app = App::default();
    app.device.connection = ConnectionStatus::Edl;
    app.flash_parts.step = FlashPartsStep::Confirm;
    app.dump_parts.step = DumpPartsStep::Select;
    app.apply_device_snapshot(DevicePollResult::default());
    assert_eq!(app.flash_parts.step, FlashPartsStep::Loader);
    assert_eq!(app.dump_parts.step, DumpPartsStep::Loader);
}

#[test]
fn advanced_results_survive_device_changes_until_start_over() {
    use crate::{AdvancedWizardOpen, View};
    for wizard in [
        AdvancedWizardOpen::FlashParts,
        AdvancedWizardOpen::DumpParts,
        AdvancedWizardOpen::DumpPhys,
        AdvancedWizardOpen::FlashPhys,
        AdvancedWizardOpen::SimpleFlash,
    ] {
        for success in [true, false] {
            let mut app = App::default();
            app.apply_device_snapshot(full_poll("A", ConnectionStatus::Edl));
            app.current_view = View::Advanced;
            app.advanced_wizard_open = wizard;
            app.flash_parts.step = FlashPartsStep::Exec;
            app.dump_parts.step = DumpPartsStep::Exec;
            app.dump_phys.step = DumpPhysStep::Exec;
            app.flash_phys.step = FlashPhysStep::Exec;
            app.simple_flash.step = SimpleFlashStep::Exec;
            if success {
                app.end_op();
            } else {
                app.fail_op();
            }
            app.apply_device_snapshot(DevicePollResult::default());
            app.apply_device_snapshot(full_poll("B", ConnectionStatus::Fastboot));
            assert_eq!(app.advanced_wizard_open, wizard);
            assert_eq!(app.flash_parts.step, FlashPartsStep::Exec);
            assert_eq!(app.dump_parts.step, DumpPartsStep::Exec);
            assert_eq!(app.dump_phys.step, DumpPhysStep::Exec);
            assert_eq!(app.flash_phys.step, FlashPhysStep::Exec);
            assert_eq!(app.simple_flash.step, SimpleFlashStep::Exec);
            let _ = app.update(Message::StartOver);
            assert_eq!(app.current_view, View::Advanced);
            assert_eq!(app.advanced_wizard_open, AdvancedWizardOpen::None);
            assert_eq!(app.flash_parts.step, FlashPartsStep::Loader);
            assert_eq!(app.dump_parts.step, DumpPartsStep::Loader);
            assert_eq!(app.dump_phys.step, DumpPhysStep::Loader);
            assert_eq!(app.flash_phys.step, FlashPhysStep::Loader);
            assert_eq!(app.simple_flash.step, SimpleFlashStep::Source);
        }
    }
}

#[test]
fn device_change_still_invalidates_partition_scans_before_execution() {
    let mut app = App::default();
    app.apply_device_snapshot(full_poll("A", ConnectionStatus::Edl));
    app.flash_parts.step = FlashPartsStep::Confirm;
    app.dump_parts.step = DumpPartsStep::Select;
    app.apply_device_snapshot(full_poll("B", ConnectionStatus::Fastboot));
    assert_eq!(app.flash_parts.step, FlashPartsStep::Loader);
    assert_eq!(app.dump_parts.step, DumpPartsStep::Loader);
}

fn app_with_unroot_selection(serial: &str) -> App {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll(
        serial,
        ConnectionStatus::Adb,
    )));
    app.unroot.folder_path = Some("backup-of-A".into());
    app
}

#[test]
fn unroot_selection_is_reset_when_another_device_follows_a_disconnect() {
    let mut app = app_with_unroot_selection("A");
    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "",
        ConnectionStatus::None,
    )));
    // Nothing is lost by the disconnect itself.
    assert!(app.unroot.folder_path.is_some());

    let _ = app.update(Message::DevicePolled(full_poll("B", ConnectionStatus::Adb)));

    assert_eq!(app.device.serial, "B");
    assert!(app.unroot.folder_path.is_none());
}

#[test]
fn unroot_selection_is_reset_by_a_direct_swap_to_another_serial() {
    let mut app = app_with_unroot_selection("A");
    app.picker_target = crate::PickerTarget::RootFile;
    app.root.kernel_version = Some("6.1".to_string());
    app.root.kernel_version_manual = true;
    app.advanced_wizard_open = crate::AdvancedWizardOpen::SimpleFlash;
    app.country_popup_open = true;
    let _ = app.update(Message::DevicePolled(full_poll("B", ConnectionStatus::Adb)));
    assert_eq!(app.advanced_wizard_open, crate::AdvancedWizardOpen::None);
    assert!(!app.country_popup_open);
    assert!(app.unroot.folder_path.is_none());
    // A picker opened and a kernel version typed for A do not carry over.
    assert_eq!(app.picker_target, crate::PickerTarget::None);
    assert!(app.root.kernel_version.is_none());
    assert!(!app.root.kernel_version_manual);
}

#[test]
fn unroot_selection_survives_a_reconnect_of_the_same_device() {
    let mut app = app_with_unroot_selection("A");
    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "",
        ConnectionStatus::None,
    )));
    let _ = app.update(Message::DevicePolled(full_poll("A", ConnectionStatus::Adb)));
    assert_eq!(app.device.serial, "A");
    assert!(app.unroot.folder_path.is_some());
}

#[test]
fn unroot_selection_survives_mode_changes_of_one_device() {
    let mut app = app_with_unroot_selection("A");
    // EDL reports no serial; Fastboot reports the same one as ADB.
    for poll in [
        serial_only_poll("", ConnectionStatus::Edl),
        full_poll("A", ConnectionStatus::Fastboot),
        serial_only_poll("", ConnectionStatus::Edl),
        full_poll("A", ConnectionStatus::Adb),
    ] {
        let _ = app.update(Message::DevicePolled(poll));
        assert!(app.unroot.folder_path.is_some());
    }
    assert_eq!(app.last_identified_serial.as_deref(), Some("A"));
}

#[test]
fn queued_input_on_one_edl_device_replays_without_a_serial() {
    let mut app = App::default();
    let _ = app.update(Message::DevicePolled(full_poll("A", ConnectionStatus::Adb)));
    // A rebooted to EDL: the snapshot keeps A's serial, EDL polls carry none.
    let _ = app.update(Message::DevicePolled(serial_only_poll(
        "",
        ConnectionStatus::Edl,
    )));
    assert_eq!(app.device.connection, ConnectionStatus::Edl);
    assert_eq!(app.device.serial, "A");
    app.advanced_wizard_open = crate::AdvancedWizardOpen::FlashParts;
    app.flash_parts.step = crate::FlashPartsStep::Select;
    let _ = app.update(Message::PollDevice);
    let poll = app.queries.poll_in_flight.expect("poll started");
    let _ = app.update(Message::FlashParts(crate::FlashPartsMsg::FlashPartsClose));
    assert_eq!(app.queries.poll_deferred.len(), 1);
    let _ = app.update(Message::DevicePollFinished(
        poll,
        Some(serial_only_poll("", ConnectionStatus::Edl)),
    ));
    assert!(app.queries.poll_deferred.is_empty());
    // Replayed, not dropped.
    assert_eq!(app.advanced_wizard_open, crate::AdvancedWizardOpen::None);
}
