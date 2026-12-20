use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
    pub(crate) fn update_dump_parts(&mut self, msg: DumpPartsMsg) -> Task<Message> {
        match msg {
            DumpPartsMsg::DumpPartsSelectLoader => {
                let origin = self.picker_origin();
                self.pick_loader(move |__v| {
                    Message::DumpParts(DumpPartsMsg::DumpPartsLoaderChosen(origin.clone(), __v))
                })
            }
            DumpPartsMsg::DumpPartsLoaderChosen(origin, path) => {
                // The picker is non-modal: only this wizard's loader step may
                // take the reply, and only for the screen that opened it.
                if !self.advanced_wizard_open.is_dump_parts()
                    || self.dump_parts.step != DumpPartsStep::Loader
                    || !self.picker_origin_is_current(&origin)
                {
                    return Task::none();
                }
                self.apply_loader_pick(path, |app, loader, err| {
                    app.dump_parts.loader_path = loader;
                    app.dump_parts.loader_error = err;
                });
                Task::none()
            }
            DumpPartsMsg::DumpPartsToggleRow(idx) => {
                if let Some(row) = self.dump_parts.rows.get_mut(idx) {
                    row.selected = !row.selected;
                }
                Task::none()
            }
            DumpPartsMsg::DumpPartsNext => {
                match self.dump_parts.step {
                    DumpPartsStep::Loader => {
                        return self.update(Message::DumpParts(DumpPartsMsg::DumpPartsScanStart));
                    }
                    DumpPartsStep::Select => {
                        return self
                            .update(Message::DumpParts(DumpPartsMsg::DumpPartsSelectFolder));
                    }
                    DumpPartsStep::Exec => {}
                };
                Task::none()
            }
            DumpPartsMsg::DumpPartsBack => {
                if self.dump_parts.step == DumpPartsStep::Select
                    && partition_table_leading_action(self.dump_parts.entry_connection)
                        == WizardLeadingAction::Cancel
                {
                    let loader =
                        match self.validate_loader_path(&self.dump_parts.loader_path.clone()) {
                            Ok(loader) => loader,
                            Err(()) => return Task::none(),
                        };
                    self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                    self.dump_parts.reset();
                    return self.start_edl_reboot_with_loader(
                        RebootTarget::System,
                        std::path::PathBuf::from(loader),
                    );
                }
                self.dump_parts.back();
                Task::none()
            }
            DumpPartsMsg::DumpPartsClose => {
                // Leaving the wizard drops its error banner, as Start over does.
                self.error_msg = None;
                self.operation_error = None;
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.dump_parts.reset();
                Task::none()
            }
            DumpPartsMsg::DumpPartsScanStart => {
                let loader = match self.validate_loader_path(&self.dump_parts.loader_path.clone()) {
                    Ok(p) => p,
                    Err(()) => return Task::none(),
                };
                self.dump_parts.entry_connection = Some(self.device.connection);
                self.dump_parts.scanning = true;
                self.dump_parts.scan_error = None;
                self.dump_parts.rows.clear();
                self.dump_parts.search.clear();
                self.begin_op(View::Advanced);
                self.error_msg = None;
                let conn = self.device.connection;
                self.log_push(format!(
                    "[DumpParts] {}",
                    ltbox_core::i18n::tr("live_dumpparts_scan_start")
                ));
                task_heavy(
                    move || dump_parts_scan(conn, loader),
                    |__v| Message::DumpParts(DumpPartsMsg::DumpPartsScanDone(__v)),
                    |e| DumpPartsScanResult {
                        rows: Vec::new(),
                        error: Some(e),
                    },
                )
            }
            DumpPartsMsg::DumpPartsScanDone(result) => {
                self.flush_exec_done_log();
                self.end_op();
                self.dump_parts.scanning = false;
                self.bump_picker_epoch();
                self.dump_parts.rows = result.rows;
                self.dump_parts.apply_sort();
                self.dump_parts.scan_error =
                    self.parts_scan_outcome(result.error, self.dump_parts.rows.is_empty());
                if self.dump_parts.scan_error.is_none() {
                    self.dump_parts.step = DumpPartsStep::Select;
                    // A successful GPT scan proves the device is in EDL; reflect it
                    // now (the poll may still show ADB/Fastboot) so a sidebar bounce
                    // keeps the loaded table via `advanced_in_progress`.
                    // It enumerated no USB devices, so the tablet choice is left alone.
                    self.apply_observed_connection(DevicePollResult {
                        status: ConnectionStatus::Edl,
                        ..DevicePollResult::default()
                    });
                }
                Task::none()
            }
            DumpPartsMsg::DumpPartsSortBy(col) => {
                self.dump_parts.toggle_sort(col);
                Task::none()
            }
            DumpPartsMsg::DumpPartsToggleAll => {
                self.dump_parts.toggle_visible();
                Task::none()
            }
            DumpPartsMsg::DumpPartsSearchInput(query) => {
                self.dump_parts.search = query;
                Task::none()
            }
            DumpPartsMsg::DumpPartsSelectFolder => {
                // Dump destination, not a firmware source: the `OutputFolder`
                // bucket keeps the MRU list from mixing input and output dirs.
                let origin = self.picker_origin();
                pickers::pick_folder_for(
                    pickers::PickerKind::OutputFolder,
                    &self.recent_paths,
                    move |__v| {
                        Message::DumpParts(DumpPartsMsg::DumpPartsFolderChosen(origin.clone(), __v))
                    },
                )
            }
            DumpPartsMsg::DumpPartsFolderChosen(origin, path) => {
                if let Some(folder) = path {
                    // Same guards as DumpPhys: the picker is non-modal.
                    if !self.advanced_wizard_open.is_dump_parts()
                        || self.dump_parts.step != DumpPartsStep::Select
                        || self.dump_parts.selected_rows().is_empty()
                        || !self.picker_origin_is_current(&origin)
                    {
                        return Task::none();
                    }
                    let loader =
                        match self.validate_loader_path(&self.dump_parts.loader_path.clone()) {
                            Ok(p) => p,
                            Err(()) => return Task::none(),
                        };
                    self.remember_recent(pickers::PickerKind::OutputFolder, &folder);
                    self.dump_parts.output_dir = Some(folder.clone());
                    self.dump_parts.step = DumpPartsStep::Exec;
                    let phases =
                        self.begin_phased_op(View::Advanced, OperationPhaseKind::DumpPartitions);
                    self.error_msg = None;
                    let rows = self.dump_parts.selected_rows();
                    self.log_push(format!(
                        "[DumpParts] {}",
                        tr_args!(
                            "live_dumpparts_batch_start",
                            count = rows.len().to_string(),
                            path = folder
                        )
                    ));
                    return task_operation(
                        move || dump_parts_execute(loader, folder, rows, phases),
                        |e| Err(format!("[DumpParts] {e}")),
                    );
                }
                Task::none()
            }
        }
    }

    pub(crate) fn update_flash_parts(&mut self, msg: FlashPartsMsg) -> Task<Message> {
        match msg {
            FlashPartsMsg::FlashPartsSelectLoader => {
                let origin = self.picker_origin();
                self.pick_loader(move |__v| {
                    Message::FlashParts(FlashPartsMsg::FlashPartsLoaderChosen(origin.clone(), __v))
                })
            }
            FlashPartsMsg::FlashPartsLoaderChosen(origin, path) => {
                // The picker is non-modal: only this wizard's loader step may
                // take the reply, and only for the screen that opened it.
                if !self.advanced_wizard_open.is_flash_parts()
                    || self.flash_parts.step != FlashPartsStep::Loader
                    || !self.picker_origin_is_current(&origin)
                {
                    return Task::none();
                }
                self.apply_loader_pick(path, |app, loader, err| {
                    app.flash_parts.loader_path = loader;
                    app.flash_parts.loader_error = err;
                });
                Task::none()
            }
            FlashPartsMsg::FlashPartsToggleRow(key) => {
                if let Some(row) = self.flash_parts.row_by_key_mut(&key) {
                    row.advance_action();
                    self.flash_parts.plan_changed();
                }
                Task::none()
            }
            FlashPartsMsg::FlashPartsPickRowFile(key) => {
                let spec = pickers::FilePickSpec::single().with_filter(
                    "Partition image",
                    &["img", "bin", "mbn", "melf", "elf", "efi"],
                );
                let origin = self.picker_origin();
                pickers::pick_file_for(spec, &self.recent_paths, move |path| {
                    Message::FlashParts(FlashPartsMsg::FlashPartsRowFileChosen(
                        origin.clone(),
                        key.clone(),
                        path,
                    ))
                })
            }
            FlashPartsMsg::FlashPartsRowFileChosen(origin, key, path) => {
                // Sorting reorders `rows` while the dialog is open, so the row
                // is found by its stable key, never by position.
                if let Some(p) = path
                    && self.advanced_wizard_open.is_flash_parts()
                    && self.flash_parts.step == FlashPartsStep::Select
                    && self.picker_origin_is_current(&origin)
                    && self.flash_parts.row_by_key_mut(&key).is_some()
                {
                    self.remember_recent(pickers::PickerKind::File, &p);
                    if let Some(row) = self.flash_parts.row_by_key_mut(&key) {
                        row.assign_file(p);
                    }
                    self.flash_parts.plan_changed();
                }
                Task::none()
            }
            FlashPartsMsg::FlashPartsClearRowFile(key) => {
                if let Some(row) = self.flash_parts.row_by_key_mut(&key) {
                    row.clear_file();
                    self.flash_parts.plan_changed();
                }
                Task::none()
            }
            FlashPartsMsg::FlashPartsNext => {
                match self.flash_parts.step {
                    FlashPartsStep::Loader => {
                        return self
                            .update(Message::FlashParts(FlashPartsMsg::FlashPartsScanStart));
                    }
                    FlashPartsStep::Select => self.flash_parts.next(), // → Confirm
                    FlashPartsStep::Confirm => {
                        return self
                            .update(Message::FlashParts(FlashPartsMsg::FlashPartsExecStart));
                    }
                    FlashPartsStep::Exec => {}
                };
                Task::none()
            }
            FlashPartsMsg::FlashPartsBack => {
                if self.flash_parts.step == FlashPartsStep::Select
                    && partition_table_leading_action(self.flash_parts.entry_connection)
                        == WizardLeadingAction::Cancel
                {
                    return self.update(Message::FlashParts(FlashPartsMsg::FlashPartsClose));
                }
                self.flash_parts.back();
                Task::none()
            }
            FlashPartsMsg::FlashPartsClose => {
                // Leaving the wizard drops its error banner, as Start over does.
                self.error_msg = None;
                self.operation_error = None;
                if matches!(
                    self.flash_parts.step,
                    FlashPartsStep::Select | FlashPartsStep::Confirm
                ) && partition_table_leading_action(self.flash_parts.entry_connection)
                    == WizardLeadingAction::Cancel
                {
                    let loader =
                        match self.validate_loader_path(&self.flash_parts.loader_path.clone()) {
                            Ok(loader) => loader,
                            Err(()) => return Task::none(),
                        };
                    self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                    self.flash_parts.reset();
                    return self.start_edl_reboot_with_loader(RebootTarget::System, loader.into());
                }
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.flash_parts.reset();
                Task::none()
            }
            FlashPartsMsg::FlashPartsScanStart => {
                let loader = match self.validate_loader_path(&self.flash_parts.loader_path.clone())
                {
                    Ok(p) => p,
                    Err(()) => return Task::none(),
                };
                self.flash_parts.entry_connection = Some(self.device.connection);
                // Loader upload + GPT read: a read, not a flash. The Advanced
                // busy view shows `busy_partition_scan`, not "Flash Firmware".
                self.begin_op(View::Advanced);
                self.error_msg = None;
                self.flash_parts.scanning = true;
                self.flash_parts.scan_error = None;
                self.flash_parts.rows.clear();
                self.flash_parts.plan_changed();
                self.flash_parts.search.clear();
                self.flash_parts.set_selected_only(false);
                let conn = self.device.connection;
                self.log_push(format!(
                    "[FlashParts] {}",
                    ltbox_core::i18n::tr("live_flashparts_scan_start")
                ));
                task_heavy(
                    move || flash_parts_scan(conn, loader),
                    |__v| Message::FlashParts(FlashPartsMsg::FlashPartsScanDone(__v)),
                    |e| FlashPartsScanResult {
                        rows: Vec::new(),
                        error: Some(e),
                    },
                )
            }
            FlashPartsMsg::FlashPartsScanDone(result) => {
                self.flush_exec_done_log();
                self.flash_parts.scanning = false;
                self.bump_picker_epoch();
                self.flash_parts.rows = result.rows;
                self.flash_parts.plan_changed();
                self.flash_parts.apply_sort();
                self.flash_parts.scan_error =
                    self.parts_scan_outcome(result.error, self.flash_parts.rows.is_empty());
                self.end_op();
                if self.flash_parts.scan_error.is_none() {
                    self.flash_parts.next(); // → Select
                    // A successful GPT scan proves the device is in EDL; reflect it
                    // now (the poll may still show ADB/Fastboot) so a sidebar bounce
                    // keeps the loaded table via `advanced_in_progress`.
                    // It enumerated no USB devices, so the tablet choice is left alone.
                    self.apply_observed_connection(DevicePollResult {
                        status: ConnectionStatus::Edl,
                        ..DevicePollResult::default()
                    });
                }
                Task::none()
            }
            FlashPartsMsg::FlashPartsSortBy(col) => {
                self.flash_parts.toggle_sort(col);
                Task::none()
            }
            FlashPartsMsg::FlashPartsSearchInput(query) => {
                self.flash_parts.search = query;
                Task::none()
            }
            FlashPartsMsg::FlashPartsSelectedOnlyToggled(on) => {
                self.flash_parts.set_selected_only(on);
                Task::none()
            }
            FlashPartsMsg::FlashPartsEraseAckToggled(on) => {
                // A reply that lands after the user left Confirm must not
                // carry a tick into the next visit.
                if self.advanced_wizard_open.is_flash_parts()
                    && self.flash_parts.step == FlashPartsStep::Confirm
                {
                    self.flash_parts.erase_ack = on;
                }
                Task::none()
            }
            FlashPartsMsg::FlashPartsExecStart => {
                if self.flash_parts.step != FlashPartsStep::Confirm || !self.flash_parts.can_next()
                {
                    return Task::none();
                }
                self.flash_parts.next(); // advance to Exec screen
                // Advanced busy view so the dialog shows the partition-write
                // message via `busy_body_override`, not "Flash Firmware".
                let phases =
                    self.begin_phased_op(View::Advanced, OperationPhaseKind::FlashPartitions);
                self.error_msg = None;
                let loader = self.flash_parts.loader_path.clone().unwrap_or_default();
                let rows = self.flash_parts.active_rows();
                let flash_cnt = rows
                    .iter()
                    .filter(|r| r.state == FlashRowState::Write)
                    .count();
                let erase_cnt = rows
                    .iter()
                    .filter(|r| r.state == FlashRowState::Erase)
                    .count();
                self.log_push(format!(
                    "[FlashParts] {}",
                    tr_args!(
                        "live_flashparts_batch_start",
                        flash_count = flash_cnt.to_string(),
                        erase_count = erase_cnt.to_string()
                    )
                ));
                task_operation(
                    move || flash_parts_execute(loader, rows, phases),
                    |e| Err(format!("[FlashParts] {e}")),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_parts_scan_start_clears_the_selected_only_filter_and_its_pins() {
        let dir = tempfile::tempdir().unwrap();
        let loader = dir.path().join("prog_firehose.mbn");
        std::fs::write(&loader, b"loader").unwrap();

        let mut app = App::default();
        app.flash_parts.loader_path = Some(loader.to_string_lossy().into_owned());
        app.flash_parts.rows.push(FlashPartRow {
            lun: 0,
            label: "boot_a".to_string(),
            start_sector: 0,
            num_sectors: 1,
            size_bytes: 512,
            file_path: None,
            state: FlashRowState::Erase,
        });
        drop(app.update(Message::FlashParts(
            FlashPartsMsg::FlashPartsSelectedOnlyToggled(true),
        )));
        assert!(app.flash_parts.selected_only);
        assert_eq!(app.flash_parts.selected_only_pinned.len(), 1);

        // Dropping the returned task does not run the GPT scan worker.
        drop(app.update(Message::FlashParts(FlashPartsMsg::FlashPartsScanStart)));
        assert!(app.flash_parts.scanning, "scan start must have run");
        assert!(!app.flash_parts.selected_only);
        assert!(app.flash_parts.selected_only_pinned.is_empty());
    }

    fn flash_row(label: &str, state: FlashRowState, file: Option<&str>) -> FlashPartRow {
        FlashPartRow {
            lun: 0,
            label: label.to_string(),
            start_sector: 0,
            num_sectors: 1,
            size_bytes: 512,
            file_path: file.map(str::to_string),
            state,
        }
    }

    /// Flash Partitions open on Confirm, device in EDL, with `rows` as plan.
    fn flash_parts_confirm_app(rows: Vec<FlashPartRow>) -> App {
        let mut app = App {
            advanced_wizard_open: AdvancedWizardOpen::FlashParts,
            ..App::default()
        };
        app.device.connection = ConnectionStatus::Edl;
        app.flash_parts.loader_path = Some("/tmp/prog.melf".to_string());
        app.flash_parts.rows = rows;
        app.flash_parts.step = FlashPartsStep::Confirm;
        app
    }

    fn tick(app: &mut App, on: bool) {
        drop(app.update(Message::FlashParts(
            FlashPartsMsg::FlashPartsEraseAckToggled(on),
        )));
    }

    #[test]
    fn flash_parts_erase_plan_starts_only_after_the_acknowledgement() {
        let mut app = flash_parts_confirm_app(vec![
            flash_row("boot_a", FlashRowState::Write, Some("/tmp/boot.img")),
            flash_row("userdata", FlashRowState::Erase, None),
        ]);
        assert!(app.flash_parts.input_ready());
        assert!(app.flash_parts.erase_ack_missing());
        assert!(!app.flash_parts.can_next());
        assert!(!app.flash_parts_nav_can());

        tick(&mut app, true);
        assert!(app.flash_parts.erase_ack);
        assert!(app.flash_parts.can_next());
        assert!(app.flash_parts_nav_can());
        assert_eq!(app.flash_parts_nav_block_reason(), None);

        tick(&mut app, false);
        assert!(!app.flash_parts.can_next());
    }

    #[test]
    fn flash_parts_erase_gate_still_names_the_device_first() {
        let mut app =
            flash_parts_confirm_app(vec![flash_row("userdata", FlashRowState::Erase, None)]);
        app.device.connection = ConnectionStatus::None;
        assert!(!app.flash_parts_nav_can());
        assert_eq!(
            app.flash_parts_nav_block_reason(),
            app.device_block_reason()
        );
        assert!(app.flash_parts_nav_block_reason().is_some());
    }

    #[test]
    fn flash_parts_plan_without_erase_rows_needs_no_acknowledgement() {
        let app = flash_parts_confirm_app(vec![flash_row(
            "boot_a",
            FlashRowState::Write,
            Some("/tmp/boot.img"),
        )]);
        assert!(!app.flash_parts.erases_any());
        assert!(!app.flash_parts.erase_ack_missing());
        assert!(app.flash_parts.can_next());
        assert!(app.flash_parts_nav_can());
        assert_eq!(app.flash_parts_nav_block_reason(), None);
    }

    #[test]
    fn flash_parts_erase_acknowledgement_resets_on_back_plan_change_and_reopen() {
        let rows = || {
            vec![
                flash_row("boot_a", FlashRowState::Write, Some("/tmp/boot.img")),
                flash_row("userdata", FlashRowState::Erase, None),
            ]
        };

        // Back to Select and Next again: the tick is gone.
        let mut app = flash_parts_confirm_app(rows());
        tick(&mut app, true);
        drop(app.update(Message::FlashParts(FlashPartsMsg::FlashPartsBack)));
        assert_eq!(app.flash_parts.step, FlashPartsStep::Select);
        assert!(!app.flash_parts.erase_ack);
        // A tick that arrives off Confirm is dropped.
        tick(&mut app, true);
        assert!(!app.flash_parts.erase_ack);
        drop(app.update(Message::FlashParts(FlashPartsMsg::FlashPartsNext)));
        assert_eq!(app.flash_parts.step, FlashPartsStep::Confirm);
        assert!(!app.flash_parts.erase_ack);
        assert!(!app.flash_parts.can_next());

        // Any change to the plan drops it.
        let mut app = flash_parts_confirm_app(rows());
        tick(&mut app, true);
        let key = flash_row_key(&app.flash_parts.rows[0]);
        drop(
            app.update(Message::FlashParts(FlashPartsMsg::FlashPartsClearRowFile(
                key,
            ))),
        );
        assert!(!app.flash_parts.erase_ack);
        assert!(!app.flash_parts.can_next());

        // Closing and reopening starts unticked.
        let mut app = flash_parts_confirm_app(rows());
        tick(&mut app, true);
        drop(app.update(Message::FlashParts(FlashPartsMsg::FlashPartsClose)));
        assert!(!app.flash_parts.erase_ack);
        assert_eq!(app.flash_parts.step, FlashPartsStep::Loader);
    }
}
