//! Firmware-flash wizard handler.

use crate::*;
use iced::Task;

impl App {
    pub(crate) fn update_flash(&mut self, msg: FlashMsg) -> Task<Message> {
        match msg {
            FlashMsg::FlashRegion(r) => {
                // `prc_only` models (TB322FC, TB324ZC): the region card grays out
                // ROW, but a stale pre-poll click could still land here. Drop it.
                if self.model_capabilities().prc_only && r == DeviceRegion::Row {
                    return Task::none();
                }
                self.queries.region_pending = None;
                self.flash_serial_prompt = None;
                self.flash.region_selection = Some(FlashRegionSelection::Manual(r));
                self.flash.device_region = Some(r);
                Task::none()
            }
            FlashMsg::FlashRegionAuto => {
                self.queries.region_pending = None;
                self.flash_serial_prompt = None;
                self.flash.region_selection = Some(FlashRegionSelection::Auto);
                self.flash.device_region = None;
                self.flash.region_auto_unknown = false;
                Task::none()
            }
            FlashMsg::FlashSerialPromptInput(s) => {
                if let Some(buf) = &mut self.flash_serial_prompt {
                    *buf = s;
                }
                Task::none()
            }
            FlashMsg::FlashSerialPromptSkip => {
                // Dismiss: keep the selected detection method and show why a
                // manual PRC/ROW choice is needed.
                self.flash_serial_prompt = None;
                self.flash.region_auto_unknown = true;
                Task::none()
            }
            FlashMsg::FlashSerialPromptSubmit => {
                let Some(buf) = self.flash_serial_prompt.take() else {
                    return Task::none();
                };
                let serial = buf.trim().to_string();
                if serial.is_empty() {
                    // Nothing entered — keep the prompt open.
                    self.flash_serial_prompt = Some(buf);
                    return Task::none();
                }
                self.flash.region_auto_unknown = false;
                self.start_region_probe(serial)
            }
            FlashMsg::FlashAutoRegionFetched(id, serial, result) => {
                // Ignore a superseded lookup (re-entry, device swap, new manual
                // serial); the active probe's progress indicator stays.
                if self.queries.region_pending != Some(id) {
                    return Task::none();
                }
                self.queries.region_pending = None;
                match result {
                    Ok(info) => {
                        let region = region_from_salearea(&info);
                        if !serial.is_empty() {
                            self.queries.info_cache.insert(serial, info);
                        }
                        // Apply only while Auto is still selected on the region
                        // step: never overwrite a manual choice or a later step.
                        if self.flash.step() != FlashStep::Region
                            || self.flash.region_selection != Some(FlashRegionSelection::Auto)
                        {
                            return Task::none();
                        }
                        // Resolved: preselect and advance to the target step. A
                        // SaleArea that is neither CN nor null stays on the manual
                        // cards with the explanation shown.
                        if let Some(r) = region {
                            self.flash.device_region = Some(r);
                            self.flash.set_step(FlashStep::Target);
                        } else {
                            self.flash.region_auto_unknown = true;
                        }
                    }
                    // Network/upstream failure → manual region cards + toast.
                    Err(e) => {
                        if self.flash.step() != FlashStep::Region {
                            return Task::none();
                        }
                        self.flash.region_auto_unknown = true;
                        return Task::done(Message::ToastShow(e));
                    }
                }
                Task::none()
            }
            FlashMsg::FlashTarget(t) => {
                // `prc_only` models cannot cross regions (the only valid region
                // is PRC); drop OtherRegion even if a stale dispatch slips past
                // the disabled card.
                if self.model_capabilities().prc_only && t == FlashTarget::OtherRegion {
                    return Task::none();
                }
                self.flash.target = Some(t);
                Task::none()
            }
            FlashMsg::FlashDataMode(m) => {
                self.flash.data_mode = Some(m);
                Task::none()
            }
            FlashMsg::FlashNext => {
                // UI model pre-check, in front of the worker's own. Before any
                // step change: Confirm advances to Flash before starting. The
                // step's inline reason states the cause and clears itself, so
                // no global error that would outlive it.
                if matches!(self.flash.step(), FlashStep::Folder | FlashStep::Confirm)
                    && self.flash_model_precheck_error().is_some()
                {
                    return Task::none();
                }
                if self.flash.step() == FlashStep::Region {
                    match self.flash.region_selection {
                        Some(FlashRegionSelection::Auto) => {
                            if self.queries.region_pending.is_some()
                                || self.flash_serial_prompt.is_some()
                            {
                                return Task::none();
                            }
                            self.flash.region_auto_unknown = false;
                            return self.begin_flash_region_auto();
                        }
                        Some(FlashRegionSelection::Manual(region))
                            if self.flash.device_region == Some(region) => {}
                        _ => return Task::none(),
                    }
                }
                if self.flash.step() == FlashStep::Bootloader {
                    if !self.flash.bootloader_can_next() {
                        return Task::none();
                    }
                    self.flash.record_bootloader_decision();
                }
                if self.flash.step() == FlashStep::Confirm
                    && !self.flash.bootloader_execution_allowed()
                {
                    return Task::none();
                }
                // Data step → build WorkflowConfig; wipe opens country popup.
                if self.flash.step() == FlashStep::Data {
                    self.wf_config = WorkflowConfig {
                        modify_region: self.flash.target == Some(FlashTarget::OtherRegion),
                        device_region: self.flash.device_region,
                        modify_rollback: if self.flash.target == Some(FlashTarget::OtherRegion) {
                            RollbackSetting::On
                        } else {
                            RollbackSetting::Auto
                        },
                        manual_rollback_indices: None,
                        wipe: self.flash.data_mode == Some(DataMode::Wipe),
                        country_action: CountryAction::Unset,
                    };
                    self.sync_bootloader_gate();
                    // A rebuilt config invalidates the confirm-step baseline; a
                    // fresh one is captured on entry below.
                    self.confirm_baseline = None;
                    if self.wf_config.wipe {
                        self.flash.next();
                        self.open_country_popup();
                        return Task::none();
                    }
                }
                if self.flash.step() == FlashStep::Folder {
                    let Some(folder) = self.flash.firmware_folder.clone() else {
                        return Task::none();
                    };
                    self.flash.firmware_identity = None;
                    self.flash.no_efisp_load = false;
                    self.flash.firmware_identity_pending = true;
                    self.flash.firmware_identity_dialog = None;
                    let inspected_folder = folder.clone();
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                let image = std::path::Path::new(&folder).join("vbmeta_system.img");
                                ltbox_patch::avb::extract_image_avb_info(&image)
                                    .map(|info| {
                                        let mut identity = FirmwareIdentity::from_avb_info(&info);
                                        identity.efisp_load = std::fs::read(
                                            std::path::Path::new(&folder).join("abl.elf"),
                                        )
                                        .map(|data| ltbox_patch::efisp_load::detect(&data))
                                        .unwrap_or(
                                            ltbox_patch::efisp_load::EfispLoad::Undetermined,
                                        );
                                        identity
                                    })
                                    .map_err(|error| error.to_string())
                            })
                            .await
                            .unwrap_or_else(|error| Err(error.to_string()))
                        },
                        move |result| {
                            Message::Flash(FlashMsg::FlashFirmwareIdentityInspected(
                                inspected_folder,
                                result,
                            ))
                        },
                    );
                }
                if self.flash.step() == FlashStep::Confirm {
                    self.flash.next();
                    return self.update(Message::Flash(FlashMsg::FlashExecStart));
                }
                self.flash.next();
                // Snapshot the baseline only on the first entry to confirm after
                // a rebuild (it is `None` then). Re-capturing on every entry
                // would fold an override into the baseline and hide a change
                // that Start still applies. The Data-step rebuild and exec/reset
                // clear it.
                if self.flash.step() == FlashStep::Confirm && self.confirm_baseline.is_none() {
                    self.confirm_baseline = Some(self.wf_config.clone());
                }
                Task::none()
            }
            FlashMsg::FlashBack => {
                if self.flash.step() == FlashStep::Confirm {
                    // Leaving confirm only closes any open editor. Baseline and
                    // overrides persist across a Back→Next bounce; going back to
                    // the data step rebuilds `wf_config` (and re-opens the country
                    // popup on wipe), which resets both.
                    self.confirm_edit_field = None;
                }
                self.flash.back();
                Task::none()
            }
            FlashMsg::FlashSelectFolder => {
                self.picker_target = PickerTarget::FlashFolder;
                pickers::pick_folder_for(
                    pickers::PickerKind::QfilFirmwareFolder,
                    &self.recent_paths,
                    Message::FolderSelected,
                )
            }
            FlashMsg::FlashClearFolder => {
                self.flash.firmware_folder = None;
                self.flash.firmware_rollback_indices = None;
                self.flash.loader_required = false;
                self.flash.loader_override = None;
                self.flash.loader_error = None;
                self.flash.reset_firmware_identity();
                Task::none()
            }
            FlashMsg::FlashFirmwareIdentityInspected(folder, result) => {
                if self.flash.firmware_folder.as_deref() != Some(folder.as_str()) {
                    return Task::none();
                }
                self.flash.firmware_identity_pending = false;
                match result {
                    Ok(identity) => {
                        self.flash.no_efisp_load = false;
                        if !identity.needs_bootloader_step() {
                            self.flash.clear_bootloader();
                        }
                        self.flash.firmware_identity = Some(identity);
                        self.flash.firmware_identity_dialog = Some(FirmwareIdentityDialog::Ready);
                    }
                    Err(error) => {
                        self.flash.reset_firmware_identity();
                        self.flash.firmware_identity_dialog = Some(FirmwareIdentityDialog::Failed(
                            tr_args!("flash_firmware_identity_error", error = error),
                        ));
                    }
                }
                Task::none()
            }
            FlashMsg::FlashFirmwareIdentityDialogAction => {
                let dialog = self.flash.firmware_identity_dialog.take();
                if self.flash_model_precheck_error().is_some() {
                    // Close without advancing; the folder step's banner and
                    // footer reason state the mismatch.
                    return Task::none();
                }
                if matches!(dialog, Some(FirmwareIdentityDialog::Ready))
                    && self.flash.step() == FlashStep::Folder
                {
                    self.flash.next();
                    if self.flash.step() == FlashStep::Confirm && self.confirm_baseline.is_none() {
                        self.confirm_baseline = Some(self.wf_config.clone());
                    }
                }
                Task::none()
            }
            FlashMsg::FlashSelectBootloader => pickers::pick_file_for(
                pickers::FilePickSpec::single().with_filter("Bootloader ELF", &["elf"]),
                &self.recent_paths,
                |path| Message::Flash(FlashMsg::FlashBootloaderChosen(path)),
            ),
            FlashMsg::FlashBootloaderChosen(path) => {
                let Some(path) = path else {
                    return Task::none();
                };
                self.remember_recent(pickers::PickerKind::File, &path);
                self.flash.clear_bootloader();
                self.flash.user_abl_path = Some(path.clone());
                self.flash.user_abl_key_class = None;
                self.flash.user_abl_analyzing = true;
                let analysed_path = path.clone();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let key_class = ltbox_patch::abl_key::extract_abl_avb_pubkey_sha1(
                                std::path::Path::new(&path),
                            )
                            .map(|sha1| ltbox_patch::key_map::classify_pubkey(Some(&sha1)))
                            .unwrap_or(ltbox_patch::key_map::KeyClass::Unknown);
                            let efisp_load = std::fs::read(&path)
                                .map(|data| ltbox_patch::efisp_load::detect(&data))
                                .unwrap_or(ltbox_patch::efisp_load::EfispLoad::Undetermined);
                            (key_class, efisp_load)
                        })
                        .await
                        .unwrap_or((
                            ltbox_patch::key_map::KeyClass::Unknown,
                            ltbox_patch::efisp_load::EfispLoad::Undetermined,
                        ))
                    },
                    move |(key_class, efisp_load)| {
                        Message::Flash(FlashMsg::FlashBootloaderAnalysed(
                            analysed_path,
                            key_class,
                            efisp_load,
                        ))
                    },
                )
            }
            FlashMsg::FlashBootloaderAnalysed(path, key_class, efisp_load) => {
                if self.flash.user_abl_path.as_deref() == Some(path.as_str()) {
                    self.flash.user_abl_key_class = Some(key_class);
                    self.flash.user_abl_efisp_load = efisp_load;
                    self.flash.user_abl_analyzing = false;
                }
                Task::none()
            }
            FlashMsg::FlashClearBootloader => {
                self.flash.clear_bootloader();
                Task::none()
            }
            FlashMsg::FlashExecStart => {
                // The worker reads `wf_config`; gate on the same flags.
                self.sync_bootloader_gate();
                if !self.flash.bootloader_execution_allowed() {
                    return Task::none();
                }
                if let Some(error) = self.flash_model_precheck_error() {
                    self.error_msg = Some(error);
                    return Task::none();
                }
                #[cfg(feature = "demo")]
                if demo::blocks_flash_execution(self) {
                    return Task::none();
                }
                let phases = self.begin_phased_op(View::Flash, OperationPhaseKind::Flash);
                self.error_msg = None;
                let effective = effective_rollback_mode(
                    self.flash_rollback_policy(),
                    self.wf_config.modify_rollback.to_mode(),
                );
                self.wf_config.modify_rollback = match effective {
                    ltbox_patch::rollback::RollbackMode::On => RollbackSetting::On,
                    ltbox_patch::rollback::RollbackMode::Auto => RollbackSetting::Auto,
                    ltbox_patch::rollback::RollbackMode::Off => RollbackSetting::Off,
                    ltbox_patch::rollback::RollbackMode::Manual => RollbackSetting::Manual,
                };
                let cfg = self.wf_config.clone();
                let conn = self.device.connection;
                let device_model = self.device.model.clone();
                let fw_folder = self.flash.firmware_folder.clone().unwrap_or_default();
                let loader_override = self.flash.loader_override.clone();
                let firmware_identity = self.flash.firmware_identity.clone();
                let user_abl_path = self.flash.user_abl_path.clone();
                // A skipped Bootloader step means "no efisp" on a same-region
                // run and "keep the device ABL" on a cross-region keep-data one.
                let device_abl = self.flash.keeps_device_abl();
                let no_efisp_load = self.flash.no_efisp_load && !device_abl;
                // `None` on every setting but Manual. The worker refuses a Manual
                // run with no targets and reports it; bailing here would leave
                // the phased op running with nothing behind it.
                let manual_indices = (cfg.modify_rollback == RollbackSetting::Manual)
                    .then_some(cfg.manual_rollback_indices)
                    .flatten();
                let rollback_label = self.t(cfg.modify_rollback.label_key()).to_string();
                // Three labelled, translated lines rather than a raw variable dump.
                let region_yn = self
                    .t(if cfg.modify_region {
                        "common_yes"
                    } else {
                        "common_no"
                    })
                    .to_string();
                let wipe_yn = self
                    .t(if cfg.wipe { "common_yes" } else { "common_no" })
                    .to_string();
                self.log_push(format!(
                    "[Flash] {}",
                    tr_args!("live_flash_region_convert", value = region_yn)
                ));
                self.log_push(format!(
                    "[Flash] {}",
                    tr_args!("live_flash_rollback_bypass", value = rollback_label)
                ));
                self.log_push(format!(
                    "[Flash] {}",
                    tr_args!("live_flash_data_wipe", value = wipe_yn)
                ));
                let rb_mode = cfg.modify_rollback.to_mode();
                // On an EDL start the worker reads the model and rollback floors
                // over the open EDL session, so the mode is not forced off here.
                let ll = self.live_labels();
                task_worker(
                    move || {
                        flash_worker(
                            cfg,
                            conn,
                            device_model,
                            fw_folder,
                            loader_override,
                            firmware_identity,
                            user_abl_path,
                            no_efisp_load,
                            device_abl,
                            rb_mode,
                            manual_indices,
                            ll,
                            phases,
                        )
                    },
                    |result| match result {
                        Ok(_) => Message::Flash(FlashMsg::FlashExecDone),
                        Err(e) => Message::OperationError(e),
                    },
                )
            }
            FlashMsg::FlashExecDone => {
                // Before end_op so the END separator follows the detail lines.
                self.flush_exec_done_log();
                self.end_op();
                self.wf_config = WorkflowConfig::default();
                self.confirm_baseline = None;
                self.confirm_edit_field = None;
                Task::none()
            }
            // Confirm-step editors. Country reuses the country popup; the rest
            // open the shared editor. Each setter writes straight to `wf_config`
            // (the worker's only input) with no cascade, so a change is an
            // explicit override highlighted against the baseline.
            FlashMsg::FlashConfirmOpen(field) => {
                match field {
                    ConfirmField::Country => self.open_country_popup(),
                    other => self.confirm_edit_field = Some(other),
                }
                Task::none()
            }
            FlashMsg::FlashConfirmClose => {
                self.confirm_edit_field = None;
                Task::none()
            }
            FlashMsg::FlashConfirmSetRegion(r) => {
                // `prc_only`: the editor grays out ROW; drop a stale dispatch
                // as the region card handler does.
                if !(self.model_capabilities().prc_only && r == DeviceRegion::Row) {
                    self.wf_config.device_region = Some(r);
                }
                self.confirm_edit_field = None;
                Task::none()
            }
            FlashMsg::FlashConfirmSetTarget(t) => {
                // Target and region edit both map onto `modify_region`; `prc_only`
                // models cannot cross regions, so block OtherRegion.
                if !(self.model_capabilities().prc_only && t == FlashTarget::OtherRegion) {
                    self.wf_config.modify_region = t == FlashTarget::OtherRegion;
                    self.sync_bootloader_gate();
                }
                self.confirm_edit_field = None;
                Task::none()
            }
            FlashMsg::FlashConfirmSetData(m) => {
                let wipe = m == DataMode::Wipe;
                self.wf_config.wipe = wipe;
                self.sync_bootloader_gate();
                self.confirm_edit_field = None;
                // Wipe needs an explicit country/skip decision. Keep-data means
                // "do not change", but a confirm-step country override must
                // survive toggling back to Keep.
                if wipe {
                    if matches!(self.wf_config.country_action, CountryAction::Unset) {
                        self.wf_config.country_action = CountryAction::Skip;
                    }
                } else if self.wf_config.country_action.is_skipped() {
                    self.wf_config.country_action = CountryAction::Unset;
                }
                Task::none()
            }
            FlashMsg::FlashConfirmSetRegionEdit(on) => {
                // Same `modify_region` flag as the Target row, so it needs the
                // `prc_only` guard too or it bypasses the disabled Target option.
                if !(self.model_capabilities().prc_only && on) {
                    self.wf_config.modify_region = on;
                    self.sync_bootloader_gate();
                }
                self.confirm_edit_field = None;
                Task::none()
            }
            FlashMsg::FlashConfirmSetRollback(s) => {
                if effective_rollback_mode(self.flash_rollback_policy(), s.to_mode()) != s.to_mode()
                {
                    return Task::none();
                }
                if s == RollbackSetting::Manual {
                    if self.flash.firmware_rollback_indices.is_some() {
                        self.open_manual_rollback_editor()
                    } else {
                        Task::none()
                    }
                } else {
                    self.wf_config.modify_rollback = s;
                    self.confirm_edit_field = None;
                    Task::none()
                }
            }
            FlashMsg::FlashManualRollbackInput(field, value) => {
                let parsed = self.manual_rollback_format.parse(&value).ok();
                if let Some(buffers) = &mut self.manual_rollback_buffers {
                    match field {
                        ManualRollbackEditor::Boot => {
                            buffers.0 = value;
                            self.manual_rollback_values.0 = parsed;
                        }
                        ManualRollbackEditor::VbmetaSystem => {
                            buffers.1 = value;
                            self.manual_rollback_values.1 = parsed;
                        }
                    }
                }
                Task::none()
            }
            FlashMsg::FlashManualRollbackCycleFormat => {
                let from = self.manual_rollback_format;
                let to = from.next();
                self.manual_rollback_format = to;
                // Re-express what is already typed in the new form. This is the
                // plain format parse, not the validating one, so a half-corrected
                // value still converts; anything unparsable is left alone.
                let values = self.manual_rollback_values;
                if let Some((boot, vbmeta)) = self.manual_rollback_buffers.as_mut() {
                    for (buffer, value) in [(boot, values.0), (vbmeta, values.1)] {
                        if let Some(index) = value {
                            *buffer = to.render(index);
                        }
                    }
                }
                Task::none()
            }
            FlashMsg::FlashManualRollbackCancel => {
                self.confirm_edit_field = None;
                self.manual_rollback_editor = None;
                self.manual_rollback_buffers = None;
                Task::none()
            }
            FlashMsg::FlashManualRollbackConfirm => {
                let Some((boot_buffer, vbmeta_buffer)) = self.manual_rollback_buffers.clone()
                else {
                    return Task::none();
                };
                let (Ok(boot_index), Ok(vbmeta_index)) = (
                    self.parse_manual_rollback(&boot_buffer),
                    self.parse_manual_rollback(&vbmeta_buffer),
                ) else {
                    return Task::none();
                };

                if self.current_view == View::Advanced
                    && self.adv_wizard.action == Some(AdvAction::PatchArb)
                {
                    self.adv_wizard.arb_targets = Some(ManualRollbackIndices {
                        boot: boot_index,
                        vbmeta_system: vbmeta_index,
                    });
                    self.adv_wizard.set_step(AdvStep::Confirm);
                    self.manual_rollback_editor = None;
                    self.manual_rollback_buffers = None;
                    return Task::none();
                }

                if effective_rollback_mode(
                    self.flash_rollback_policy(),
                    ltbox_patch::rollback::RollbackMode::Manual,
                ) != ltbox_patch::rollback::RollbackMode::Manual
                {
                    return Task::none();
                }
                self.wf_config.modify_rollback = RollbackSetting::Manual;
                self.wf_config.manual_rollback_indices = Some(ManualRollbackIndices {
                    boot: boot_index,
                    vbmeta_system: vbmeta_index,
                });
                self.confirm_edit_field = None;
                self.manual_rollback_editor = None;
                self.manual_rollback_buffers = None;
                Task::none()
            }
        }
    }

    /// Copy the flags the Bootloader gate reads from `wf_config`, after the
    /// Data step builds it and after each Confirm-step edit of either one.
    fn sync_bootloader_gate(&mut self) {
        self.flash.cross_region = self.wf_config.modify_region;
        self.flash.wipe = self.wf_config.wipe;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advanced_manual_editor_confirms_distinct_indices_without_changing_flash_config() {
        let mut app = App {
            current_view: View::Advanced,
            ..App::default()
        };
        app.adv_wizard.open(AdvAction::PatchArb);
        app.adv_wizard.arb_inspect = Some((100, 80));
        let original = app.wf_config.manual_rollback_indices;
        let _ = app.open_manual_rollback_editor();
        assert_eq!(app.adv_wizard.step, AdvStep::Source);
        assert!(app.confirm_edit_field.is_none());
        let _ = app.update(Message::Flash(FlashMsg::FlashManualRollbackInput(
            ManualRollbackEditor::Boot,
            "90".into(),
        )));
        let _ = app.update(Message::Flash(FlashMsg::FlashManualRollbackInput(
            ManualRollbackEditor::VbmetaSystem,
            "75".into(),
        )));
        let _ = app.update(Message::Flash(FlashMsg::FlashManualRollbackConfirm));
        assert!(app.adv_wizard.is_confirm_step());
        assert_eq!(
            app.adv_wizard.arb_targets,
            Some(ManualRollbackIndices {
                boot: 90,
                vbmeta_system: 75
            })
        );
        assert_eq!(app.wf_config.manual_rollback_indices, original);
        assert!(app.manual_rollback_editor.is_none());
        app.adv_wizard.set_step(AdvStep::Source);
        let _ = app.open_manual_rollback_editor();
        assert_eq!(app.manual_rollback_values, (Some(90), Some(75)));
        let _ = app.update(Message::Flash(FlashMsg::FlashManualRollbackCancel));
        assert_eq!(app.adv_wizard.step, AdvStep::Source);
        assert!(app.manual_rollback_editor.is_none());
    }

    #[test]
    fn flash_rejects_disallowed_direct_rollback_selections() {
        for (model, rejected) in [
            ("TB323FU", vec![RollbackSetting::On]),
            (
                "TB376FC",
                vec![
                    RollbackSetting::On,
                    RollbackSetting::Off,
                    RollbackSetting::Manual,
                ],
            ),
            (
                "TB390FU",
                vec![
                    RollbackSetting::On,
                    RollbackSetting::Off,
                    RollbackSetting::Manual,
                ],
            ),
            (
                "TB391FC",
                vec![
                    RollbackSetting::On,
                    RollbackSetting::Off,
                    RollbackSetting::Manual,
                ],
            ),
        ] {
            let mut app = App::default();
            app.device.model = model.to_string();
            app.wf_config.modify_rollback = RollbackSetting::Auto;
            app.flash.firmware_rollback_indices = Some((Ok(1), Ok(1)));
            for setting in rejected {
                let _task = app.update_flash(FlashMsg::FlashConfirmSetRollback(setting));
                assert_eq!(
                    app.wf_config.modify_rollback,
                    RollbackSetting::Auto,
                    "{model}: {setting:?}"
                );
                assert!(app.manual_rollback_buffers.is_none());
            }
        }
    }

    #[test]
    fn manual_confirmation_rechecks_changed_device_policy() {
        for model in ["TB376FC", "TB390FU", "TB391FC"] {
            let mut app = App::default();
            app.device.model = "TB320FC".into();
            app.flash.firmware_rollback_indices = Some((Ok(1), Ok(1)));
            let _task =
                app.update_flash(FlashMsg::FlashConfirmSetRollback(RollbackSetting::Manual));
            assert!(app.manual_rollback_buffers.is_some());
            app.device.model = model.into();
            let _task = app.update_flash(FlashMsg::FlashManualRollbackConfirm);
            assert_ne!(app.wf_config.modify_rollback, RollbackSetting::Manual);
            assert!(app.wf_config.manual_rollback_indices.is_none());
        }
    }

    #[test]
    fn flash_generic_rollback_choices_remain_available() {
        let mut app = App::default();
        app.device.model = "TB320FC".to_string();
        for setting in [
            RollbackSetting::On,
            RollbackSetting::Auto,
            RollbackSetting::Off,
        ] {
            let _task = app.update_flash(FlashMsg::FlashConfirmSetRollback(setting));
            assert_eq!(app.wf_config.modify_rollback, setting);
        }
        app.flash.firmware_rollback_indices = Some((Ok(1), Ok(1)));
        let _task = app.update_flash(FlashMsg::FlashConfirmSetRollback(RollbackSetting::Manual));
        assert!(app.manual_rollback_buffers.is_some());
    }

    #[test]
    fn flash_manual_rollback_opens_the_editor_on_tb323fu() {
        let mut app = App::default();
        app.device.model = "TB323FU".to_string();
        app.flash.firmware_rollback_indices = Some((Ok(1), Ok(1)));
        let _task = app.update_flash(FlashMsg::FlashConfirmSetRollback(RollbackSetting::Manual));
        assert!(app.manual_rollback_buffers.is_some());
    }

    fn canoe_app(efisp_load: ltbox_patch::efisp_load::EfispLoad) -> App {
        let mut app = App::default();
        app.flash.firmware_identity = Some(FirmwareIdentity {
            efisp_load,
            key_class: ltbox_patch::key_map::KeyClass::Lenovo,
            fingerprint: Some("qti/TB323FU/TB323FU:15/build:user/release-keys".into()),
            model_token: Some("TB323FU".into()),
        });
        app.flash.firmware_folder = Some("firmware".into());
        app.flash.set_step(FlashStep::Bootloader);
        app
    }

    #[test]
    fn stale_bootloader_actions_cannot_skip_required_or_invalid_abl() {
        use ltbox_patch::efisp_load::EfispLoad::{No, Undetermined};
        for state in [No, Undetermined] {
            let mut app = canoe_app(state);
            if state == No {
                app.flash.user_abl_path = Some("invalid.elf".into());
                app.flash.user_abl_key_class = Some(ltbox_patch::key_map::KeyClass::Testkey);
                app.flash.user_abl_efisp_load = No;
            }
            let _task = app.update_flash(FlashMsg::FlashNext);
            assert_eq!(app.flash.step(), FlashStep::Bootloader);
            assert!(!app.flash.no_efisp_load);
            app.flash.set_step(FlashStep::Confirm);
            let _task = app.update_flash(FlashMsg::FlashNext);
            assert_eq!(app.flash.step(), FlashStep::Confirm);
            let before = app.log_lines.clone();
            let _task = app.update_flash(FlashMsg::FlashExecStart);
            assert_eq!(app.log_lines, before);
        }
    }

    #[test]
    fn testkey_firmware_cannot_skip_the_required_efisp_bootloader() {
        use ltbox_patch::efisp_load::EfispLoad::{No, Undetermined, Yes};
        for candidate in [None, Some(No), Some(Undetermined)] {
            let mut app = canoe_app(No);
            app.flash.firmware_identity.as_mut().unwrap().key_class =
                ltbox_patch::key_map::KeyClass::Testkey;
            if let Some(state) = candidate {
                app.flash.user_abl_path = Some("candidate.elf".into());
                app.flash.user_abl_efisp_load = state;
            }
            let _task = app.update_flash(FlashMsg::FlashNext);
            assert_eq!(app.flash.step(), FlashStep::Bootloader);
            assert!(!app.flash.no_efisp_load);
            app.flash.set_step(FlashStep::Confirm);
            let _task = app.update_flash(FlashMsg::FlashNext);
            assert_eq!(app.flash.step(), FlashStep::Confirm);
            let before = app.log_lines.clone();
            let _task = app.update_flash(FlashMsg::FlashExecStart);
            assert_eq!(app.log_lines, before);
            app.flash.set_step(FlashStep::Bootloader);
            app.flash.user_abl_path = Some("valid.elf".into());
            app.flash.user_abl_efisp_load = Yes;
            let _task = app.update_flash(FlashMsg::FlashNext);
            assert_eq!(app.flash.step(), FlashStep::Confirm);
            assert!(!app.flash.no_efisp_load);
            assert!(app.flash.bootloader_execution_allowed());
        }
    }

    #[test]
    fn no_efisp_decision_is_explicit_and_cleared_on_selection_changes() {
        use ltbox_patch::efisp_load::EfispLoad::{No, Undetermined, Yes};
        let mut app = canoe_app(No);
        let before = app.log_lines.clone();
        let _task = app.update_flash(FlashMsg::FlashExecStart);
        assert_eq!(app.log_lines, before);
        let _task = app.update_flash(FlashMsg::FlashNext);
        assert_eq!(app.flash.step(), FlashStep::Confirm);
        assert!(app.flash.no_efisp_load);
        assert!(app.flash.bootloader_execution_allowed());
        let _task = app.update_flash(FlashMsg::FlashBack);
        let _task = app.update_flash(FlashMsg::FlashBootloaderChosen(Some("new.elf".into())));
        assert!(!app.flash.no_efisp_load);
        assert_eq!(app.flash.user_abl_efisp_load, Undetermined);
        let _task = app.update_flash(FlashMsg::FlashBootloaderAnalysed(
            "old.elf".into(),
            ltbox_patch::key_map::KeyClass::Testkey,
            Yes,
        ));
        assert_eq!(app.flash.user_abl_efisp_load, Undetermined);
        let _task = app.update_flash(FlashMsg::FlashBootloaderAnalysed(
            "new.elf".into(),
            ltbox_patch::key_map::KeyClass::Lenovo,
            Yes,
        ));
        let _task = app.update_flash(FlashMsg::FlashNext);
        assert!(!app.flash.no_efisp_load);
        assert_eq!(app.flash.step(), FlashStep::Confirm);
        let _task = app.update_flash(FlashMsg::FlashClearBootloader);
        assert!(!app.flash.no_efisp_load);
        assert!(!app.flash.bootloader_execution_allowed());
        let _task = app.update_flash(FlashMsg::FlashBack);
        let _task = app.update_flash(FlashMsg::FlashNext);
        assert!(app.flash.no_efisp_load);
    }

    #[test]
    fn flash_execution_normalizes_stale_rollback_selection() {
        let mut app = App::default();
        app.device.model = "TB376FC".to_string();
        app.wf_config.modify_rollback = RollbackSetting::Off;
        let _task = app.update_flash(FlashMsg::FlashExecStart);
        assert_eq!(app.wf_config.modify_rollback, RollbackSetting::Auto);
    }

    #[test]
    fn clearing_the_flash_folder_clears_dependent_loader_state() {
        let mut app = App::default();
        app.flash.firmware_folder = Some("firmware".to_string());
        app.flash.firmware_rollback_indices = Some((Ok(1), Ok(2)));
        app.flash.loader_required = true;
        app.flash.loader_override = Some("loader.melf".to_string());
        app.flash.loader_error = Some("invalid loader".to_string());

        let _task = app.update_flash(FlashMsg::FlashClearFolder);

        assert!(app.flash.firmware_folder.is_none());
        assert!(app.flash.firmware_rollback_indices.is_none());
        assert!(!app.flash.loader_required);
        assert!(app.flash.loader_override.is_none());
        assert!(app.flash.loader_error.is_none());
    }

    fn precheck_app(conn: ConnectionStatus, device_model: &str, fingerprint: Option<&str>) -> App {
        let mut app = App::default();
        app.device.connection = conn;
        app.device.model = device_model.to_string();
        app.flash.firmware_folder = Some("/tmp/fw".to_string());
        app.flash.firmware_identity = Some(FirmwareIdentity {
            efisp_load: ltbox_patch::efisp_load::EfispLoad::Undetermined,
            key_class: ltbox_patch::key_map::KeyClass::Testkey,
            fingerprint: fingerprint.map(str::to_string),
            model_token: fingerprint.map(|_| "TB520FU".to_string()),
        });
        app
    }

    const TB520FU_FINGERPRINT: &str = "Lenovo/TB520FU/TB520FU:17/CP2A/test:user/test-keys";

    #[test]
    fn flash_model_precheck_matches_the_connected_model() {
        for conn in [ConnectionStatus::Adb, ConnectionStatus::Fastboot] {
            let app = precheck_app(conn, "TB520FU", Some(TB520FU_FINGERPRINT));
            assert!(app.flash_model_precheck().is_match());
            assert!(app.flash_model_precheck_error().is_none());
        }
        // With no device the polled model is not current, so neither a match
        // nor a mismatch is claimed from it.
        for model in ["TB520FU", "TB323FU"] {
            let app = precheck_app(ConnectionStatus::None, model, Some(TB520FU_FINGERPRINT));
            let precheck = app.flash_model_precheck();
            assert!(!precheck.is_match() && !precheck.is_mismatch());
            assert!(app.flash_model_precheck_error().is_none());
        }
        // The worker strips spaces from the polled model before matching.
        let app = precheck_app(ConnectionStatus::Adb, "TB 520FU", Some(TB520FU_FINGERPRINT));
        assert!(app.flash_model_precheck().is_match());
    }

    #[test]
    fn flash_model_precheck_reports_a_different_model() {
        let app = precheck_app(ConnectionStatus::Adb, "TB323FU", Some(TB520FU_FINGERPRINT));
        assert!(app.flash_model_precheck().is_mismatch());
        assert!(app.flash_model_precheck_error().is_some());
    }

    #[test]
    fn flash_model_precheck_agrees_with_the_worker_predicate() {
        let fingerprints = [
            TB520FU_FINGERPRINT,
            "Lenovo/TB323FU/TB323FU:15/AQ3A/ZUXOS_1.1.10:user/release-keys",
            "Lenovo/TB376FC_PRC/TB376FC:15/build/TB376FC_CN_OPEN_USER:user/release-keys",
            "Lenovo/TB322FC/TB322FC:15/example:user/release-keys",
        ];
        for fingerprint in fingerprints {
            for model in ltbox_core::model::SUPPORTED_MODELS {
                let app = precheck_app(ConnectionStatus::Adb, model, Some(fingerprint));
                let worker_accepts = ltbox_core::model::fingerprint_model_match(
                    fingerprint,
                    &model.replace(' ', ""),
                );
                let precheck = app.flash_model_precheck();
                assert_eq!(
                    precheck.is_match(),
                    worker_accepts,
                    "{model} / {fingerprint}"
                );
                assert_eq!(
                    precheck.is_mismatch(),
                    !worker_accepts,
                    "{model} / {fingerprint}"
                );
            }
        }
    }

    #[test]
    fn flash_model_precheck_is_not_checked_without_a_device_model() {
        for model in ["", " "] {
            let mut app = precheck_app(ConnectionStatus::Adb, model, Some(TB520FU_FINGERPRINT));
            assert!(app.flash_model_precheck().is_not_checked());
            app.flash.set_step(FlashStep::Confirm);
            let _task = app.update_flash(FlashMsg::FlashExecStart);
            assert!(app.operation.is_running());
        }
    }

    #[test]
    fn flash_model_precheck_is_not_checked_without_a_fingerprint() {
        let mut app = precheck_app(ConnectionStatus::Adb, "TB323FU", None);
        assert!(app.flash_model_precheck().is_not_checked());
        app.flash.firmware_identity = None;
        assert!(app.flash_model_precheck().is_not_checked());
        assert!(app.flash_model_precheck_error().is_none());
    }

    #[test]
    fn flash_model_precheck_is_not_checked_on_an_edl_start() {
        let mut app = precheck_app(ConnectionStatus::Edl, "TB323FU", Some(TB520FU_FINGERPRINT));
        assert!(app.flash_model_precheck().is_not_checked());
        // Not checked never blocks: the worker reads the model over EDL.
        app.flash.set_step(FlashStep::Confirm);
        let _task = app.update_flash(FlashMsg::FlashExecStart);
        assert!(app.operation.is_running());
        assert!(app.error_msg.is_none());
    }

    #[test]
    fn flash_model_precheck_is_not_checked_when_the_setting_skips_it() {
        let mut app = precheck_app(ConnectionStatus::Adb, "TB323FU", Some(TB520FU_FINGERPRINT));
        app.skip_model_check = true;
        assert!(app.flash_model_precheck().is_not_checked());
        assert!(app.flash_model_precheck_error().is_none());
        app.flash.set_step(FlashStep::Confirm);
        let _task = app.update_flash(FlashMsg::FlashExecStart);
        assert!(app.operation.is_running());
        assert!(app.error_msg.is_none());
    }

    #[test]
    fn flash_model_precheck_mismatch_does_not_start_the_flash() {
        let mut app = precheck_app(ConnectionStatus::Adb, "TB323FU", Some(TB520FU_FINGERPRINT));
        app.flash.set_step(FlashStep::Confirm);
        let before = app.log_lines.clone();

        let _task = app.update_flash(FlashMsg::FlashExecStart);
        assert!(!app.operation.is_running());
        assert_eq!(app.log_lines, before);
        // The exec step has no inline reason, so this path keeps the error.
        assert!(app.error_msg.is_some());

        app.error_msg = None;
        let _task = app.update_flash(FlashMsg::FlashNext);
        assert_eq!(app.flash.step(), FlashStep::Confirm);
        assert!(!app.operation.is_running());
        assert_eq!(app.log_lines, before);
        // Confirm states the mismatch inline; no stale global duplicate.
        assert!(app.error_msg.is_none());
        assert_eq!(
            app.flash_nav_block_reason(),
            app.flash_model_precheck_error()
        );
    }

    #[test]
    fn flash_model_precheck_mismatch_holds_the_folder_step() {
        let mut app = precheck_app(ConnectionStatus::Adb, "TB323FU", Some(TB520FU_FINGERPRINT));
        app.flash.set_step(FlashStep::Folder);
        app.flash.firmware_identity_dialog = Some(FirmwareIdentityDialog::Ready);

        let _task = app.update_flash(FlashMsg::FlashFirmwareIdentityDialogAction);
        assert!(app.flash.firmware_identity_dialog.is_none());
        assert_eq!(app.flash.step(), FlashStep::Folder);
        assert!(app.error_msg.is_none());
        assert_eq!(
            app.flash_nav_block_reason(),
            app.flash_model_precheck_error()
        );

        let _task = app.update_flash(FlashMsg::FlashNext);
        assert_eq!(app.flash.step(), FlashStep::Folder);
        assert!(!app.flash.firmware_identity_pending);
        assert!(app.error_msg.is_none());

        // The same firmware on the right tablet advances.
        app.device.model = "TB520FU".to_string();
        app.error_msg = None;
        app.flash.firmware_identity_dialog = Some(FirmwareIdentityDialog::Ready);
        let _task = app.update_flash(FlashMsg::FlashFirmwareIdentityDialogAction);
        assert_eq!(app.flash.step(), FlashStep::Confirm);
        assert!(app.error_msg.is_none());
    }

    fn started_lines(setting: RollbackSetting) -> Vec<String> {
        let mut app = App::default();
        app.wf_config.modify_rollback = setting;
        app.flash.firmware_folder = Some("/tmp/fw".to_string());
        // The Task is never polled, so the worker does not run; only the
        // handler's opening log lines matter.
        let _task = app.update_flash(FlashMsg::FlashExecStart);
        app.log_lines.clone()
    }

    #[test]
    fn every_rollback_setting_starts_the_flash() {
        // Manual is the only setting that carries indices; the others must
        // not be blocked on them, or the run stalls on phase 1 with an empty log.
        for setting in [
            RollbackSetting::On,
            RollbackSetting::Auto,
            RollbackSetting::Off,
        ] {
            let lines = started_lines(setting);
            // Region / rollback / wipe lines, counted so the check is locale-independent.
            let flash_lines = lines
                .iter()
                .filter(|line| line.starts_with("[Flash]"))
                .count();
            assert_eq!(
                flash_lines, 3,
                "{setting:?} never reached the opening log lines: {lines:?}"
            );
        }
    }
}
