use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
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
}
