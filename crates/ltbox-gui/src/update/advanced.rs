//! Advanced-menu handlers: physical/partition dump+flash, wizard nav.

use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
    /// Device a picker opened now is bound to.
    pub(crate) fn picker_origin(&self) -> PickerOrigin {
        PickerOrigin {
            connection: self.device.connection,
            serial: self.device.serial.clone(),
            epoch: self.picker_epoch,
        }
    }

    /// Invalidate every picker reply still in flight.
    pub(crate) fn bump_picker_epoch(&mut self) {
        self.picker_epoch = self.picker_epoch.wrapping_add(1);
    }

    /// Open or close an Advanced wizard; replies from pickers opened before the
    /// change are stale, even when the same wizard is reopened. Staying closed
    /// (`None` → `None`, e.g. visiting Advanced) changes nothing, so a picker
    /// opened elsewhere (the EDL reboot loader) stays valid.
    pub(crate) fn set_advanced_wizard_open(&mut self, open: AdvancedWizardOpen) {
        let stays_closed = open == AdvancedWizardOpen::None
            && self.advanced_wizard_open == AdvancedWizardOpen::None;
        self.advanced_wizard_open = open;
        if !stays_closed {
            self.bump_picker_epoch();
        }
    }

    /// Whether a picker reply still belongs to the device in front of us.
    pub(crate) fn picker_origin_is_current(&self, origin: &PickerOrigin) -> bool {
        *origin == self.picker_origin()
    }

    pub(crate) fn update_dump_phys(&mut self, msg: DumpPhysMsg) -> Task<Message> {
        match msg {
            DumpPhysMsg::DumpPhysSelectLoader => {
                let origin = self.picker_origin();
                self.pick_loader(move |__v| {
                    Message::DumpPhys(DumpPhysMsg::DumpPhysLoaderChosen(origin.clone(), __v))
                })
            }
            DumpPhysMsg::DumpPhysLoaderChosen(origin, path) => {
                // The picker is non-modal: only this wizard's loader step may
                // take the reply, and only for the screen that opened it.
                if !self.advanced_wizard_open.is_dump_phys()
                    || self.dump_phys.step != DumpPhysStep::Loader
                    || !self.picker_origin_is_current(&origin)
                {
                    return Task::none();
                }
                self.apply_loader_pick(path, |app, loader, err| {
                    app.dump_phys.loader_path = loader;
                    app.dump_phys.loader_error = err;
                });
                Task::none()
            }
            DumpPhysMsg::DumpPhysToggleRow(idx) => {
                if let Some(slot) = self.dump_phys.selected.get_mut(idx) {
                    *slot = !*slot;
                }
                Task::none()
            }
            DumpPhysMsg::DumpPhysNext => {
                match self.dump_phys.step {
                    DumpPhysStep::Loader => self.dump_phys.step = DumpPhysStep::Select, // loader → select
                    DumpPhysStep::Select => {
                        return self.update(Message::DumpPhys(DumpPhysMsg::DumpPhysSelectFolder));
                    }
                    DumpPhysStep::Exec => {}
                };
                Task::none()
            }
            DumpPhysMsg::DumpPhysBack => {
                self.dump_phys.back();
                Task::none()
            }
            DumpPhysMsg::DumpPhysClose => {
                // Leaving the wizard drops its error banner, as Start over does.
                self.error_msg = None;
                self.operation_error = None;
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.dump_phys.reset();
                Task::none()
            }
            DumpPhysMsg::DumpPhysSelectFolder => {
                // Dump destination — see DumpPartsSelectFolder.
                let origin = self.picker_origin();
                pickers::pick_folder_for(
                    pickers::PickerKind::OutputFolder,
                    &self.recent_paths,
                    move |__v| {
                        Message::DumpPhys(DumpPhysMsg::DumpPhysFolderChosen(origin.clone(), __v))
                    },
                )
            }
            DumpPhysMsg::DumpPhysFolderChosen(origin, path) => {
                if let Some(folder) = path {
                    // The picker is non-modal: drop a reply whose wizard, step,
                    // selection or device changed while it was open.
                    if !self.advanced_wizard_open.is_dump_phys()
                        || self.dump_phys.step != DumpPhysStep::Select
                        || self.dump_phys.selected_luns().is_empty()
                        || !self.picker_origin_is_current(&origin)
                    {
                        return Task::none();
                    }
                    let loader =
                        match self.validate_loader_path(&self.dump_phys.loader_path.clone()) {
                            Ok(p) => p,
                            Err(()) => return Task::none(),
                        };
                    self.remember_recent(pickers::PickerKind::OutputFolder, &folder);
                    self.dump_phys.output_dir = Some(folder.clone());
                    self.dump_phys.step = DumpPhysStep::Exec;
                    let phases =
                        self.begin_phased_op(View::Advanced, OperationPhaseKind::DumpPhysical);
                    self.error_msg = None;
                    let conn = self.device.connection;
                    let luns = self.dump_phys.selected_luns();
                    self.log_push(format!(
                        "[DumpPhys] {}",
                        tr_args!(
                            "live_dump_phys_batch_start",
                            count = luns.len().to_string(),
                            path = folder
                        )
                    ));
                    return task_operation(
                        move || dump_physical_execute(conn, loader, folder, luns, phases),
                        |e| Err(format!("[DumpPhys] {e}")),
                    );
                }
                Task::none()
            }
        }
    }

    pub(crate) fn update_flash_phys(&mut self, msg: FlashPhysMsg) -> Task<Message> {
        match msg {
            FlashPhysMsg::FlashPhysSelectLoader => {
                let origin = self.picker_origin();
                self.pick_loader(move |__v| {
                    Message::FlashPhys(FlashPhysMsg::FlashPhysLoaderChosen(origin.clone(), __v))
                })
            }
            FlashPhysMsg::FlashPhysLoaderChosen(origin, path) => {
                // The picker is non-modal: only this wizard's loader step may
                // take the reply, and only for the screen that opened it.
                if !self.advanced_wizard_open.is_flash_phys()
                    || self.flash_phys.step != FlashPhysStep::Loader
                    || !self.picker_origin_is_current(&origin)
                {
                    return Task::none();
                }
                self.apply_loader_pick(path, |app, loader, err| {
                    app.flash_phys.loader_path = loader;
                    app.flash_phys.loader_error = err;
                });
                Task::none()
            }
            FlashPhysMsg::FlashPhysToggleRow(idx) => {
                if let Some(slot) = self.flash_phys.selected.get_mut(idx) {
                    *slot = !*slot;
                }
                Task::none()
            }
            FlashPhysMsg::FlashPhysPickRowFile(idx) => {
                let spec = pickers::FilePickSpec::single()
                    .with_filter("Storage image", &["img", "bin", "mbn", "melf", "elf"]);
                let origin = self.picker_origin();
                pickers::pick_file_for(spec, &self.recent_paths, move |path| {
                    Message::FlashPhys(FlashPhysMsg::FlashPhysRowFileChosen(
                        origin.clone(),
                        idx,
                        path,
                    ))
                })
            }
            FlashPhysMsg::FlashPhysRowFileChosen(origin, idx, path) => {
                // Only the Select step may change the write set; a late reply
                // must not tick a LUN the user reviewed as unchecked.
                if idx < PHYS_LUN_COUNT
                    && self.advanced_wizard_open.is_flash_phys()
                    && self.flash_phys.step == FlashPhysStep::Select
                    && self.picker_origin_is_current(&origin)
                    && let Some(p) = path
                {
                    self.remember_recent(pickers::PickerKind::File, &p);
                    self.flash_phys.file_paths[idx] = Some(p);
                    // Picking a file implicitly selects the row.
                    self.flash_phys.selected[idx] = true;
                }
                Task::none()
            }
            FlashPhysMsg::FlashPhysNext => {
                match self.flash_phys.step {
                    FlashPhysStep::Loader => self.flash_phys.step = FlashPhysStep::Select,
                    FlashPhysStep::Select => self.flash_phys.next(), // → Confirm
                    FlashPhysStep::Confirm => {
                        return self.update(Message::FlashPhys(FlashPhysMsg::FlashPhysExecStart));
                    }
                    FlashPhysStep::Exec => {}
                };
                Task::none()
            }
            FlashPhysMsg::FlashPhysBack => {
                self.flash_phys.back();
                Task::none()
            }
            FlashPhysMsg::FlashPhysClose => {
                // Leaving the wizard drops its error banner, as Start over does.
                self.error_msg = None;
                self.operation_error = None;
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.flash_phys.reset();
                Task::none()
            }
            FlashPhysMsg::FlashPhysExecStart => {
                let loader = match self.validate_loader_path(&self.flash_phys.loader_path.clone()) {
                    Ok(p) => p,
                    Err(()) => return Task::none(),
                };
                self.flash_phys.next(); // advance to Exec screen
                let phases =
                    self.begin_phased_op(View::Advanced, OperationPhaseKind::FlashPhysical);
                self.error_msg = None;
                let conn = self.device.connection;
                let pairs = self.flash_phys.active_pairs();
                self.log_push(format!(
                    "[FlashPhys] {}",
                    tr_args!("log_flashphys_starting", count = pairs.len())
                ));
                task_operation(
                    move || flash_physical_execute(conn, loader, pairs, phases),
                    |e| Err(format!("[FlashPhys] {e}")),
                )
            }
        }
    }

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
                }
                Task::none()
            }
            FlashPartsMsg::FlashPartsClearRowFile(key) => {
                if let Some(row) = self.flash_parts.row_by_key_mut(&key) {
                    row.clear_file();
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

    pub(crate) fn update_simple_flash(&mut self, msg: SimpleFlashMsg) -> Task<Message> {
        match msg {
            SimpleFlashMsg::SimpleFlashNext => {
                match self.simple_flash.step {
                    // Source → Confirm once a firmware folder is selected.
                    SimpleFlashStep::Source if self.simple_flash.firmware_folder.is_some() => {
                        self.simple_flash.next();
                    }
                    // Confirm → start the flash.
                    SimpleFlashStep::Confirm => {
                        return self
                            .update(Message::SimpleFlash(SimpleFlashMsg::SimpleFlashExecStart));
                    }
                    _ => {}
                };
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashBack => {
                self.simple_flash.back();
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashClose => {
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.simple_flash.reset();
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashSelectFolder => pickers::pick_folder_for(
                pickers::PickerKind::QfilFirmwareFolder,
                &self.recent_paths,
                |__v| Message::SimpleFlash(SimpleFlashMsg::SimpleFlashFolderChosen(__v)),
            ),
            SimpleFlashMsg::SimpleFlashFolderChosen(path) => {
                if let Some(folder) = path {
                    self.remember_recent(pickers::PickerKind::QfilFirmwareFolder, &folder);
                    // Mirror the Flash wizard: retarget an extracted-root pick
                    // to its flashable `image/` child.
                    let folder = crate::loader::redirect_str(folder);
                    self.simple_flash.firmware_folder = Some(folder);
                }
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashExecStart => {
                self.simple_flash.next(); // → Exec screen
                let phases = self.begin_phased_op(View::Advanced, OperationPhaseKind::SimpleFlash);
                self.error_msg = None;
                let conn = self.device.connection;
                let fw_folder = self
                    .simple_flash
                    .firmware_folder
                    .clone()
                    .unwrap_or_default();
                self.log_push(format!(
                    "[SimpleFlash] {}",
                    tr_args!("live_flash_firmware_folder", path = fw_folder.clone())
                ));
                task_operation(move || simple_flash_worker(conn, fw_folder, phases), Err)
            }
        }
    }

    pub(crate) fn update_adv(&mut self, msg: AdvMsg) -> Task<Message> {
        match msg {
            AdvMsg::AdvConfirm(a) => {
                if !a.model_supports(self.model_capabilities()) {
                    self.error_msg = Some(self.t("adv_rpmb_region_unavailable").to_string());
                    return Task::none();
                }
                // Dedicated EDL wizards skip their loader step when the model has
                // a remembered loader.
                if matches!(a, AdvAction::FlashPartitions) {
                    self.flash_parts.reset();
                    self.set_advanced_wizard_open(AdvancedWizardOpen::FlashParts);
                    self.apply_remembered_loader_to_advanced_wizard()
                } else if matches!(a, AdvAction::DumpPartitions) {
                    self.dump_parts.reset();
                    self.set_advanced_wizard_open(AdvancedWizardOpen::DumpParts);
                    self.apply_remembered_loader_to_advanced_wizard()
                } else if matches!(a, AdvAction::DumpPhysical) {
                    self.dump_phys.reset();
                    self.set_advanced_wizard_open(AdvancedWizardOpen::DumpPhys);
                    self.apply_remembered_loader_to_advanced_wizard()
                } else if matches!(a, AdvAction::FlashPhysical) {
                    self.flash_phys.reset();
                    self.set_advanced_wizard_open(AdvancedWizardOpen::FlashPhys);
                    self.apply_remembered_loader_to_advanced_wizard()
                } else if matches!(a, AdvAction::SimpleFlash) {
                    // Intro → folder picker → confirm → flash. No loader step (the
                    // loader comes from the firmware folder).
                    self.simple_flash.reset();
                    self.set_advanced_wizard_open(AdvancedWizardOpen::SimpleFlash);
                    Task::none()
                } else {
                    self.update(Message::Adv(AdvMsg::AdvWizOpen(a)))
                }
            }
            AdvMsg::AdvWizOpen(a) => {
                if !a.model_supports(self.model_capabilities()) {
                    self.error_msg = Some(self.t("adv_rpmb_region_unavailable").to_string());
                    return Task::none();
                }
                self.region_target_popup_open = false;
                self.adv_wizard.open(a);
                // Pre-fill the remembered loader for EDL-based index queries and for
                // Change Country Code, whose Loader step is the first step: the
                // pick stays visible there and Next still lands on Confirm.
                let prefill_loader = match a {
                    AdvAction::DetectArb => self.rollback_query_needs_loader(),
                    AdvAction::PatchDevinfo => true,
                    _ => false,
                };
                if prefill_loader
                    && let Some(path) = self.remembered_loader_for_model()
                    && let Ok(resolved) = self.resolve_loader_input(&path)
                {
                    self.adv_wizard.file_path = Some(resolved);
                }
                self.adv_confirm_path = None;
                if self.adv_wizard.needs_country() {
                    self.adv_needs_country = true;
                    self.open_country_popup();
                }
                Task::none()
            }
            AdvMsg::AdvWizBack => {
                if self.adv_wizard.is_first_step() {
                    // Back on step 0 closes the wizard.
                    self.region_target_popup_open = false;
                    self.adv_wizard.reset();
                    self.adv_confirm_path = None;
                } else {
                    self.adv_wizard.back();
                }
                Task::none()
            }
            AdvMsg::AdvWizNext => {
                if self.adv_wizard.action != Some(AdvAction::DetectArb)
                    && !self.adv_wizard.can_next()
                {
                    return Task::none();
                }
                if self.adv_wizard.is_image_info() && self.adv_wizard.step == AdvStep::Source {
                    self.adv_wizard.next();
                    return self.update(Message::Adv(AdvMsg::AdvImageInfoExecStart));
                }
                // DetectArb source step jumps straight to exec.
                if matches!(self.adv_wizard.action, Some(AdvAction::DetectArb))
                    && self.adv_wizard.step == AdvStep::Source
                {
                    if !self.can_query_rollback() {
                        return Task::none();
                    }
                    self.adv_wizard.set_step(AdvStep::Execute);
                    return self.update(Message::Adv(AdvMsg::AdvDetectArbExecStart));
                }
                // PatchArb source step inspects rollback indices.
                if matches!(self.adv_wizard.action, Some(AdvAction::PatchArb))
                    && self.adv_wizard.step == AdvStep::Source
                {
                    let Some(folder) = self.adv_wizard.file_path.clone() else {
                        return Task::none();
                    };
                    let dir = std::path::PathBuf::from(&folder);
                    let boot = dir.join("boot.img");
                    let vbmeta = dir.join("vbmeta_system.img");
                    if !boot.is_file() {
                        self.error_msg = Some(tr_args!(
                            "err_patch_arb_missing_image",
                            image = "boot.img",
                            path = dir.display().to_string()
                        ));
                        return Task::none();
                    }
                    if !vbmeta.is_file() {
                        self.error_msg = Some(tr_args!(
                            "err_patch_arb_missing_image",
                            image = "vbmeta_system.img",
                            path = dir.display().to_string()
                        ));
                        return Task::none();
                    }
                    let boot_info = match ltbox_patch::avb::extract_image_avb_info(&boot) {
                        Ok(i) => i,
                        Err(e) => {
                            self.error_msg = Some(tr_args!(
                                "err_patch_arb_inspect_failed",
                                image = "boot.img",
                                error = e.to_string()
                            ));
                            return Task::none();
                        }
                    };
                    let vbmeta_info = match ltbox_patch::avb::extract_image_avb_info(&vbmeta) {
                        Ok(i) => i,
                        Err(e) => {
                            self.error_msg = Some(tr_args!(
                                "err_patch_arb_inspect_failed",
                                image = "vbmeta_system.img",
                                error = e.to_string()
                            ));
                            return Task::none();
                        }
                    };
                    self.adv_wizard.arb_inspect =
                        Some((boot_info.rollback_index, vbmeta_info.rollback_index));
                    self.error_msg = None;
                    return self.open_manual_rollback_editor();
                }
                // Change Country Code: Loader → Confirm is the plain next step; the
                // remembered loader was pre-filled when the wizard opened.
                if self.adv_wizard.is_confirm_step() {
                    let Some(action) = self.adv_wizard.action else {
                        return Task::none();
                    };
                    // Change RPMB Region needs a live ADB/Fastboot session on a model
                    // that offers the switch; the worker re-checks both.
                    if matches!(action, AdvAction::RpmbRegion) {
                        if !self.adv_nav_can() {
                            return Task::none();
                        }
                        let Some(region) = self.adv_wizard.region_target else {
                            return Task::none();
                        };
                        self.adv_wizard.next(); // → exec screen
                        let phases =
                            self.begin_phased_op(View::Advanced, OperationPhaseKind::RpmbRegion);
                        self.error_msg = None;
                        let conn = self.device.connection;
                        let device_model = self.device.model.clone();
                        let device_serial = self.device.serial.clone();
                        let label = self.t(action.label_key()).to_string();
                        self.log_push(format!("[Advanced] {label}"));
                        return task_operation(
                            move || {
                                rpmb_region_worker(
                                    conn,
                                    device_model,
                                    device_serial,
                                    region,
                                    phases,
                                )
                            },
                            Err,
                        );
                    }
                    // Change Country Code runs the EDL country-change worker (dump →
                    // patch → flash the model's country partitions → reset to
                    // system), not the local-file advanced_file_worker.
                    if matches!(action, AdvAction::PatchDevinfo) {
                        let Some(target_code) = self.adv_wizard.country.clone() else {
                            return Task::none();
                        };
                        // Re-resolve against the connected model: the pick may predate
                        // this device (a `.melf` needs its Sahara manifest only on
                        // `requires_sahara_manifest` models). The pick-time resolve
                        // (AdvWizBrowseDone) keeps Confirm accurate; this covers a
                        // model change since.
                        let Some(picked) = self.adv_wizard.file_path.clone() else {
                            return Task::none();
                        };
                        let loader = match self.resolve_loader_input(&picked) {
                            Ok(l) => l,
                            Err(msg) => {
                                self.error_msg = Some(msg);
                                return Task::none();
                            }
                        };
                        self.adv_wizard.next(); // → exec screen
                        let phases =
                            self.begin_phased_op(View::Advanced, OperationPhaseKind::ChangeCountry);
                        self.error_msg = None;
                        let conn = self.device.connection;
                        let device_model = self.device.model.clone();
                        let ll = self.live_labels();
                        let label = self.t(action.label_key()).to_string();
                        self.log_push(format!("[Advanced] {label}"));
                        return task_operation(
                            move || {
                                change_country_worker(
                                    conn,
                                    device_model,
                                    target_code,
                                    std::path::PathBuf::from(loader),
                                    ll,
                                    phases,
                                )
                            },
                            Err,
                        );
                    }
                    self.adv_confirm_path = self.adv_wizard.file_path.clone();
                    if let Some(code) = self.adv_wizard.country.clone() {
                        self.wf_config.country_action = CountryAction::Set(code);
                    }
                    // Pre-create output folder so the Done card's
                    // "Open Folder" pill always points somewhere real.
                    if action == AdvAction::PatchArb {
                        self.adv_wizard.output_dir = self
                            .adv_wizard
                            .file_path
                            .as_ref()
                            .map(std::path::PathBuf::from);
                    } else if action.produces_output() {
                        let dir = adv_output_dir(action);
                        let _ = std::fs::create_dir_all(&dir);
                        self.adv_wizard.output_dir = Some(dir);
                    } else {
                        self.adv_wizard.output_dir = None;
                    }
                    self.adv_wizard.next();
                    return self.update(Message::Adv(AdvMsg::AdvExec(action)));
                }
                self.adv_wizard.next();
                Task::none()
            }
            AdvMsg::AdvWizBrowse => {
                if self.adv_wizard.is_image_info() {
                    let spec = pickers::FilePickSpec::multi()
                        .with_filter("Android image (*.img)", &["img"]);
                    return pickers::pick_files_for(spec, &self.recent_paths, |__v| {
                        Message::Adv(AdvMsg::AdvWizBrowseManyDone(__v))
                    });
                }
                let kind = self.adv_wizard.picker_kind();
                if kind.is_folder() {
                    return pickers::pick_folder_for(kind, &self.recent_paths, |__v| {
                        Message::Adv(AdvMsg::AdvWizBrowseDone(__v))
                    });
                }
                let (filter_label, filter_exts) = self.advanced_picker_exts();
                let mut spec = pickers::FilePickSpec::single();
                if !filter_exts.is_empty() {
                    spec = spec.with_filter(filter_label, filter_exts);
                }
                pickers::pick_file_for(spec, &self.recent_paths, |__v| {
                    Message::Adv(AdvMsg::AdvWizBrowseDone(__v))
                })
            }
            AdvMsg::AdvWizBrowseDone(path) => {
                if let Some(p) = path {
                    if std::path::Path::new(&p).exists() {
                        // Kind comes from the action (folder ops → folder bucket,
                        // file ops → File), not an is_dir() check, so buckets stay
                        // consistent if rfd returns an unexpected path type.
                        self.remember_recent(self.adv_wizard.picker_kind(), &p);
                    }
                    // These actions pick an EDL loader: resolve it now (e.g. swap a
                    // `.melf` for its sibling Sahara manifest on manifest-route
                    // models) so Confirm shows the loader actually used.
                    if matches!(
                        self.adv_wizard.action,
                        Some(AdvAction::PatchDevinfo | AdvAction::DetectArb)
                    ) {
                        match self.resolve_loader_input(&p) {
                            Ok(resolved) => {
                                self.adv_wizard.file_path = Some(resolved);
                                self.error_msg = None;
                            }
                            Err(msg) => {
                                self.adv_wizard.file_path = None;
                                self.error_msg = Some(msg);
                            }
                        }
                        return Task::none();
                    }
                    self.adv_wizard.arb_targets = None;
                    self.adv_wizard.arb_inspect = None;
                    self.adv_wizard.file_path = Some(p);
                }
                Task::none()
            }
            AdvMsg::AdvWizBrowseManyDone(paths) => {
                if let Some(paths) = paths {
                    let paths: Vec<String> = paths
                        .into_iter()
                        .filter(|p| {
                            std::path::Path::new(p)
                                .extension()
                                .and_then(|s| s.to_str())
                                .map(|s| s.eq_ignore_ascii_case("img"))
                                .unwrap_or(false)
                        })
                        .collect();
                    for p in &paths {
                        if std::path::Path::new(p).exists() {
                            self.remember_recent(pickers::PickerKind::File, p);
                        }
                    }
                    self.adv_wizard.file_paths = paths;
                    self.adv_wizard.file_path = None;
                }
                Task::none()
            }
            AdvMsg::AdvWizOpenRegionTarget => {
                // Start from the committed value, or nothing.
                self.adv_wizard.region_target_pending = self.adv_wizard.region_target;
                self.region_target_popup_open = true;
                Task::none()
            }
            AdvMsg::AdvWizOpenOutputFolder => {
                if let Some(dir) = self.adv_wizard.output_dir.clone()
                    && let Err(err) = open_in_file_manager(&dir)
                {
                    // Log the failed command and path; a silent no-op would hide a
                    // missing `xdg-open` on Linux.
                    self.log_push(format!(
                        "[GUI] {}",
                        tr_args!("log_gui_open_folder_failed", error = err)
                    ));
                }
                Task::none()
            }
            AdvMsg::AdvExec(action) => {
                // Picker ran in AdvConfirm; replay the saved path.
                let Some(path) = self.adv_confirm_path.clone() else {
                    return Task::none();
                };
                self.update(Message::Adv(AdvMsg::AdvFileSelected(action, Some(path))))
            }
            AdvMsg::AdvFileSelected(action, path) => {
                if let Some(input_path) = path {
                    let Some(phase_kind) = OperationPhaseKind::for_advanced_file(action) else {
                        self.error_msg = Some(ltbox_core::i18n::tr("live_advanced_use_dedicated"));
                        return Task::none();
                    };
                    // Kind from the action, as in AdvWizBrowseDone.
                    self.remember_recent(self.adv_wizard.picker_kind(), &input_path);
                    let phases = self.begin_phased_op(View::Advanced, phase_kind);
                    self.error_msg = None;
                    let action_label = self.t(action.label_key()).to_string();
                    self.log_push(format!("[Advanced] {}: {}", action_label, input_path));
                    // PatchDevinfo only — unused otherwise.
                    let adv_country: Option<String> =
                        self.wf_config.country_action.target().map(str::to_string);
                    // RegionConvert only — user-picked target.
                    let adv_region_target: Option<DeviceRegion> = self.adv_wizard.region_target;
                    // PatchArb only — committed unix-timestamp index.
                    let adv_arb_index = self.adv_wizard.arb_targets;
                    let output_dir: std::path::PathBuf = self
                        .adv_wizard
                        .output_dir
                        .clone()
                        .unwrap_or_else(|| adv_output_dir(action));
                    return task_worker(
                        move || {
                            advanced_file_worker(
                                input_path,
                                action,
                                adv_country,
                                adv_region_target,
                                adv_arb_index,
                                output_dir,
                                action_label,
                                phases,
                            )
                        },
                        |result| match result {
                            Ok(_) => Message::OperationDone,
                            Err(e) => Message::OperationError(e),
                        },
                    );
                }
                Task::none()
            }
            AdvMsg::AdvImageInfoExecStart => {
                let paths: Vec<std::path::PathBuf> = self
                    .adv_wizard
                    .file_paths
                    .iter()
                    .map(std::path::PathBuf::from)
                    .collect();
                let scanning = tr_args!("adv_image_info_scanning", count = paths.len().to_string());
                self.set_image_info_log(scanning);
                self.begin_silent_op(View::Advanced);
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            ltbox_core::runtime::run_heavy(move || image_info_report(&paths))
                                .and_then(|r| r)
                        })
                        .await
                        .unwrap_or_else(|e| Err(tr_args!("err_task_failed_with_error", error = e)))
                    },
                    |__v| Message::Adv(AdvMsg::AdvImageInfoExecDone(__v)),
                )
            }
            AdvMsg::AdvImageInfoExecDone(result) => {
                self.end_silent_op();
                match result {
                    Ok(report) => {
                        self.error_msg = None;
                        self.set_image_info_log(report);
                    }
                    Err(e) => {
                        self.error_msg = Some(e.clone());
                        self.set_image_info_log(tr_args!(
                            "log_operation_error",
                            error = e.to_string()
                        ));
                    }
                }
                Task::none()
            }
            AdvMsg::AdvDetectArbExecStart => {
                if !self.can_query_rollback() {
                    return Task::none();
                }
                let phases = self.begin_phased_op(View::Advanced, OperationPhaseKind::DetectArb);
                self.error_msg = None;
                let conn = self.device.connection;
                let device_model = self.device.model.clone();
                let loader_path = self.adv_wizard.file_path.clone();
                let i_anti = self.t("arb_detect_is_anti_rollback").to_string();
                let i_not = self.t("arb_detect_no_anti_rollback").to_string();
                let i_reboot_fastboot = self.t("live_arb_reboot_to_fastboot").to_string();
                let i_reboot_system = self.t("live_arb_reboot_to_system").to_string();
                let i_edl_dump = self.t("live_arb_edl_dump").to_string();
                task_heavy(
                    move || match detect_arb_run(
                        conn,
                        device_model,
                        loader_path,
                        &i_anti,
                        &i_not,
                        &i_reboot_fastboot,
                        &i_reboot_system,
                        &i_edl_dump,
                        phases,
                    ) {
                        Ok(()) => Ok(()),
                        Err(e) => Err(e),
                    },
                    |__v| Message::Adv(AdvMsg::AdvDetectArbExecDone(__v)),
                    Err,
                )
            }
            AdvMsg::AdvDetectArbExecDone(result) => {
                match result {
                    Ok(_) => {
                        self.flush_exec_done_log();
                        self.end_op();
                    }
                    Err(e) => {
                        return self.update(Message::OperationError(e));
                    }
                }
                Task::none()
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
}
