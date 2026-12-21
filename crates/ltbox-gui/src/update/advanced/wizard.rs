use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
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
                self.bump_picker_epoch();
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
                    self.bump_picker_epoch();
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
                if self.adv_wizard.is_abl_analysis() && self.adv_wizard.step == AdvStep::Source {
                    self.adv_wizard.next();
                    return self.update(Message::Adv(AdvMsg::AdvAblAnalysisExecStart));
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
                if self.adv_wizard.is_image_info() || self.adv_wizard.is_abl_analysis() {
                    let (filter_label, filter_exts) = self.adv_wizard.accepted_exts();
                    let spec =
                        pickers::FilePickSpec::multi().with_filter(filter_label, filter_exts);
                    return pickers::pick_files_for(spec, &self.recent_paths, |__v| {
                        Message::Adv(AdvMsg::AdvWizBrowseManyDone(__v))
                    })
                    .map(self.picker_reply());
                }
                let kind = self.adv_wizard.picker_kind();
                if kind.is_folder() {
                    return pickers::pick_folder_for(kind, &self.recent_paths, |__v| {
                        Message::Adv(AdvMsg::AdvWizBrowseDone(__v))
                    })
                    .map(self.picker_reply());
                }
                let (filter_label, filter_exts) = self.advanced_picker_exts();
                let mut spec = pickers::FilePickSpec::single();
                if !filter_exts.is_empty() {
                    spec = spec.with_filter(filter_label, filter_exts);
                }
                pickers::pick_file_for(spec, &self.recent_paths, |__v| {
                    Message::Adv(AdvMsg::AdvWizBrowseDone(__v))
                })
                .map(self.picker_reply())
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
                    let accepted = self.adv_wizard.accepted_exts().1;
                    let paths: Vec<String> = paths
                        .into_iter()
                        .filter(|p| pickers::path_matches_extensions(p, accepted))
                        .collect();
                    for p in &paths {
                        if std::path::Path::new(p).exists() {
                            self.remember_recent(pickers::PickerKind::File, p);
                        }
                    }
                    self.adv_wizard.file_paths = paths;
                    self.adv_wizard.file_path = None;
                    self.adv_wizard.abl_report = None;
                    self.adv_wizard.abl_error = None;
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
                let reply = Message::Adv(AdvMsg::AdvFileSelected(action, Some(path)));
                self.update(Message::PickerReply(self.picker_origin(), Box::new(reply)))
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
            AdvMsg::AdvAblAnalysisExecStart => {
                let paths: Vec<std::path::PathBuf> = self
                    .adv_wizard
                    .file_paths
                    .iter()
                    .map(std::path::PathBuf::from)
                    .collect();
                self.adv_wizard.abl_report = None;
                self.adv_wizard.abl_error = None;
                self.begin_silent_op(View::Advanced);
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            ltbox_core::runtime::run_heavy(move || analyze_abl_paths(&paths))
                        })
                        .await
                        .unwrap_or_else(|e| Err(tr_args!("err_task_failed_with_error", error = e)))
                    },
                    |__v| Message::Adv(AdvMsg::AdvAblAnalysisExecDone(__v)),
                )
            }
            AdvMsg::AdvAblAnalysisExecDone(result) => {
                self.end_silent_op();
                match result {
                    Ok(report) => {
                        self.error_msg = None;
                        self.adv_wizard.abl_report = Some(report);
                    }
                    Err(e) => {
                        self.error_msg = Some(e.clone());
                        self.operation_error = Some(e.clone());
                        self.adv_wizard.abl_error = Some(e);
                    }
                }
                Task::none()
            }
            AdvMsg::AdvAblExportCsv => {
                if self.adv_wizard.abl_report.is_none() {
                    return Task::none();
                }
                let dialog = pickers::build_file_dialog(
                    &pickers::FilePickSpec::single().with_filter("CSV", &["csv"]),
                    &self.recent_paths,
                )
                .set_file_name("abl_analysis.csv");
                Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    |path| Message::Adv(AdvMsg::AdvAblCsvPath(path)),
                )
            }
            AdvMsg::AdvAblCsvPath(path) => {
                let (Some(path), Some(csv)) = (
                    path,
                    self.adv_wizard
                        .abl_report
                        .as_ref()
                        .map(AblAnalysisReport::csv),
                ) else {
                    return Task::none();
                };
                let output = path.clone();
                task_heavy(
                    move || std::fs::write(&output, csv).map_err(|e| e.to_string()),
                    move |result| Message::Adv(AdvMsg::AdvAblCsvSaved(path, result)),
                    Err,
                )
            }
            AdvMsg::AdvAblCsvSaved(path, result) => match result {
                Ok(()) => {
                    self.remember_recent(pickers::PickerKind::File, &path.to_string_lossy());
                    let toast = tr_args!("adv_abl_csv_saved", path = path.display().to_string());
                    self.update(Message::ToastShow(toast))
                }
                Err(error) => {
                    self.error_msg = Some(tr_args!("err_abl_csv_save_failed", error = error));
                    Task::none()
                }
            },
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
