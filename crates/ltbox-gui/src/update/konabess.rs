//! KonaBess wizard handlers for stock-image inspection, target selection, and
//! the irreversible rebuild/flash continuation.

use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
    pub(crate) fn update_konabess(&mut self, msg: KonaBessMsg) -> Task<Message> {
        if !ltbox_core::model::capabilities(&self.device.model).konabess
            && matches!(
                &msg,
                KonaBessMsg::KonaBessSelectLoader | KonaBessMsg::KonaBessNext
            )
        {
            self.error_msg = Some(tr_args!(
                "model_unsupported",
                model = self.device.model.as_str()
            ));
            return Task::none();
        }
        match msg {
            KonaBessMsg::KonaBessSelectLoader => self
                .pick_loader(|path| Message::KonaBess(KonaBessMsg::KonaBessLoaderChosen(path)))
                .map(self.picker_reply()),
            KonaBessMsg::KonaBessLoaderChosen(path) => {
                self.apply_loader_pick(path, |app, loader, err| {
                    // KonaBess additionally refuses a loader whose kind does not
                    // match the connected model.
                    match loader {
                        Some(l) if !app.loader_fits_model(std::path::Path::new(&l)) => {
                            app.konabess.loader_path = None;
                            app.konabess.loader_error =
                                Some(app.t("loader_model_mismatch_tooltip").to_string());
                        }
                        other => {
                            app.konabess.loader_path = other;
                            app.konabess.loader_error = err;
                        }
                    }
                });
                Task::none()
            }
            KonaBessMsg::KonaBessSelectImport => pickers::pick_file_for(
                pickers::FilePickSpec::single().with_filter(
                    self.t("picker_target_konabess_export").to_string(),
                    &["txt"],
                ),
                &self.recent_paths,
                |path| Message::KonaBess(KonaBessMsg::KonaBessImportChosen(path)),
            )
            .map(self.picker_reply()),
            KonaBessMsg::KonaBessImportChosen(path) => {
                if let Some(path) = path {
                    if std::path::Path::new(&path).is_file() {
                        self.remember_recent(pickers::PickerKind::File, &path);
                    }
                    match ltbox_patch::konabess::read_export(std::path::Path::new(&path)) {
                        Ok(export) => match self.konabess.overwrite_edited_from_import(export) {
                            Ok(()) => {
                                self.konabess.import_path = Some(path);
                                self.konabess.import_error = None;
                            }
                            Err(KonaBessImportError::ChipMismatch { expected, actual }) => {
                                self.konabess.import_error = Some(tr_args!(
                                    "konabess_import_chip_mismatch",
                                    expected = expected,
                                    actual = actual
                                ));
                            }
                            Err(KonaBessImportError::NoTarget) => {
                                self.konabess.import_error =
                                    Some(self.t("konabess_import_no_target").to_string());
                            }
                            Err(KonaBessImportError::TargetChipUnknown) => {
                                self.konabess.import_error =
                                    Some(self.t("konabess_import_unknown_chip").to_string());
                            }
                        },
                        Err(error) => {
                            self.konabess.import_error = Some(tr_args!(
                                "konabess_export_invalid",
                                error = error.to_string()
                            ));
                        }
                    }
                }
                Task::none()
            }
            KonaBessMsg::KonaBessOpenTarget => {
                self.konabess.open_target_popup();
                Task::none()
            }
            KonaBessMsg::KonaBessRevertEdits => {
                self.konabess.revert_edits();
                Task::none()
            }
            KonaBessMsg::KonaBessCellChanged(key, value) => {
                self.konabess.edit_cell(key, value);
                Task::none()
            }
            KonaBessMsg::KonaBessAddLevel(group) => {
                self.konabess.add_level(group);
                Task::none()
            }
            KonaBessMsg::KonaBessRemoveLevel(group, level) => {
                self.konabess.remove_level(group, level);
                Task::none()
            }
            KonaBessMsg::KonaBessToggleWarnings => {
                self.konabess.warnings_expanded = !self.konabess.warnings_expanded;
                Task::none()
            }
            KonaBessMsg::KonaBessToggleRowDetails(group, level) => {
                self.konabess.toggle_row_details(group, level);
                Task::none()
            }
            KonaBessMsg::KonaBessNext => {
                match self.konabess.step {
                    KonaBessStep::Loader => {
                        // A queued Next may arrive after a disconnect. Refuse before
                        // reserving the operation or opening the progress dialog.
                        if !self.device_reachable() {
                            return Task::none();
                        }
                        let selected = self.konabess.loader_path.clone();
                        match self.validate_loader_path(&selected) {
                            Ok(loader) if self.loader_fits_model(std::path::Path::new(&loader)) => {
                                self.konabess.loader_error = None;
                                if self.operation.is_running() {
                                    return Task::none();
                                }
                                self.konabess.cleanup_prepared();
                                let phases = self
                                    .begin_phased_op(View::KonaBess, OperationPhaseKind::KonaBess);
                                let conn = self.device.connection;
                                let uses_gbl = ltbox_core::model::capabilities(&self.device.model)
                                    .root_uses_gbl;
                                let device_model = self.device.model.clone();
                                let ll = self.live_labels();
                                let loader = std::path::PathBuf::from(loader);
                                return task_worker(
                                    move || {
                                        konabess_inspection_worker(
                                            conn,
                                            loader,
                                            uses_gbl,
                                            device_model,
                                            ll,
                                            phases,
                                        )
                                    },
                                    |result| match result {
                                        Ok(result) => Message::KonaBess(
                                            KonaBessMsg::KonaBessInspectionReady(result),
                                        ),
                                        Err(error) => Message::KonaBess(
                                            KonaBessMsg::KonaBessInspectionFailed(error),
                                        ),
                                    },
                                );
                            }
                            Ok(_) => {
                                self.error_msg = None;
                                self.konabess.loader_error =
                                    Some(self.t("loader_model_mismatch_tooltip").to_string());
                            }
                            Err(()) => {
                                self.konabess.loader_error = self.error_msg.take();
                            }
                        }
                    }
                    KonaBessStep::Table if self.konabess.can_next() => self.konabess.next(),
                    KonaBessStep::Confirm if self.konabess.can_next() => {
                        if self.operation.is_running() {
                            return Task::none();
                        }
                        let Some(loader) = self.konabess.loader_path.clone() else {
                            return Task::none();
                        };
                        if self.validate_loader_path(&Some(loader.clone())).is_err() {
                            return Task::none();
                        }
                        let Some(prepared) = self.konabess.prepared.clone() else {
                            return Task::none();
                        };
                        let Some(target_index) = self.konabess.selected_target_index else {
                            return Task::none();
                        };
                        let Some(chip) = self.konabess.selected_chip().map(str::to_owned) else {
                            return Task::none();
                        };
                        let Some(table) = self.konabess.edited_table.clone() else {
                            return Task::none();
                        };
                        self.konabess.next();
                        let phases =
                            self.begin_phased_op(View::KonaBess, OperationPhaseKind::KonaBess);
                        return task_worker(
                            move || {
                                konabess_flash_worker(
                                    std::path::PathBuf::from(loader),
                                    prepared,
                                    target_index,
                                    chip,
                                    table,
                                    phases,
                                )
                            },
                            |result| match result {
                                Ok(_) => Message::KonaBess(KonaBessMsg::KonaBessFlashDone),
                                Err(error) => Message::OperationError(error),
                            },
                        );
                    }
                    KonaBessStep::Table | KonaBessStep::Confirm | KonaBessStep::Apply => {}
                }
                Task::none()
            }
            KonaBessMsg::KonaBessBack => {
                if self.konabess.step == KonaBessStep::Loader {
                    self.bump_picker_epoch();
                    self.konabess.reset();
                } else if self.konabess.step == KonaBessStep::Table
                    && self.konabess.prepared.is_some()
                {
                    let _ = self.konabess.dismiss_target_popup();
                    return self.cancel_konabess_inspection();
                } else {
                    self.konabess.back();
                }
                Task::none()
            }
            KonaBessMsg::KonaBessInspectionReady(result) => {
                self.flush_exec_done_log();
                self.end_op();
                self.operation.set_completed_step(2);
                let probable_dtb_index = result.prepared.probable_dtb_index;
                self.konabess.prepared = Some(result.prepared);
                if self.operation.direct_update.is_active() {
                    // Defensive: a direct update is active, so keep no table the
                    // user cannot apply or cancel; finish the EDL cleanup instead.
                    // CancelDone releases the busy reservation before the updater exits.
                    return self.cancel_konabess_inspection();
                }
                self.konabess
                    .apply_inspection_result(result.candidates, probable_dtb_index);
                self.konabess.step = KonaBessStep::Table;
                // The inspection left the device in EDL. Record it so the
                // session counts as in progress (navigation keeps it) until
                // Apply or Cancel returns the device. No USB was enumerated,
                // so the tablet choice is left alone.
                self.apply_observed_connection(DevicePollResult {
                    status: ConnectionStatus::Edl,
                    ..DevicePollResult::default()
                });
                Task::none()
            }
            KonaBessMsg::KonaBessInspectionFailed(error) => {
                self.konabess.cleanup_prepared();
                self.konabess.step = KonaBessStep::Loader;
                self.update(Message::OperationError(error))
            }
            KonaBessMsg::KonaBessTargetSelected(index) => {
                self.konabess.select_target(index);
                Task::none()
            }
            KonaBessMsg::KonaBessTargetConfirm => {
                self.konabess.confirm_target();
                Task::none()
            }
            KonaBessMsg::KonaBessTargetDismiss => {
                if self.konabess.dismiss_target_popup() {
                    self.cancel_konabess_inspection()
                } else {
                    Task::none()
                }
            }
            KonaBessMsg::KonaBessCancelDone => {
                self.flush_exec_done_log();
                self.end_silent_op();
                self.konabess.cleanup_prepared();
                self.konabess.step = KonaBessStep::Loader;
                Task::none()
            }
            KonaBessMsg::KonaBessFlashDone => {
                self.flush_exec_done_log();
                self.end_op();
                self.konabess.cleanup_prepared();
                Task::none()
            }
        }
    }

    pub(super) fn cancel_konabess_inspection(&mut self) -> Task<Message> {
        self.bump_picker_epoch();
        let Some(loader) = self.konabess.loader_path.clone() else {
            self.konabess.cleanup_prepared();
            self.konabess.step = KonaBessStep::Loader;
            return Task::none();
        };
        self.begin_silent_op(View::KonaBess);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    ltbox_core::runtime::run_heavy(move || {
                        konabess_cancel_worker(std::path::PathBuf::from(loader))
                    })
                })
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
            },
            |_| Message::KonaBess(KonaBessMsg::KonaBessCancelDone),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltbox_patch::konabess::{
        GpuGroup, GpuLevel, GpuProperty, GpuTable, KonaBessExport, VendorBootDtbInfo,
    };

    const SUN_EXPORT: &str = "konabess://H4sIAAAAAAAACmWOywrCMBBFf6WM2wTiYxUf+CFu2mSsAzGmmUbF0n+XpEUUF7O551zmDmAuFEADJw8CLLIBDclTDwLOETvQ0JnbVbQhyfCIDu/oWKpqOPmSc0C0siFf7audejZ42M6EPPVUu09rEpaZL5heKA06x1OqSlpbG5H5GxT9b8Cx/I/YFulHyZvn6mq9yWgsB+MbZCgNFesAAAA=";
    const UNKNOWN_FIELD_EXPORT: &str = "konabess://H4sIAAAAAAAACmWPywrCMBBFf6WM2wbqYxUf+CGCtMm1BtKY5qFi6b9L0iKKi9nccy4zM5C4KkucfDRUkoQXxCkaFaiki0NPnHpx68rWRmYfTuMO7VlVDCeTc28ByRplin2xq54NDtuZKKOCqvWnNQnLxBdevcAEtPZTWuW0ltLB+2+Q9b8Djnm/Q5ulHyXdPFdX601CY570TgzR4dzdJIgPBFM3GpJ4cBHj+AbhUQm8CgEAAA==";

    fn table(frequency: u32) -> GpuTable {
        GpuTable {
            groups: vec![GpuGroup {
                id: 0,
                header_properties: vec![GpuProperty {
                    name: "qcom,speed-bin".into(),
                    cells: vec![0],
                }],
                levels: vec![GpuLevel {
                    id: 0,
                    properties: vec![
                        GpuProperty {
                            name: "reg".into(),
                            cells: vec![0],
                        },
                        GpuProperty {
                            name: "qcom,gpu-freq".into(),
                            cells: vec![frequency],
                        },
                        GpuProperty {
                            name: "qcom,level".into(),
                            cells: vec![200],
                        },
                    ],
                }],
            }],
        }
    }

    fn candidate(index: usize, chip: &str, frequency: u32) -> VendorBootDtbInfo {
        VendorBootDtbInfo {
            index,
            model: Some("test".into()),
            chip: Some(chip.into()),
            msm_id: Vec::new(),
            gpu_shape: None,
            table: Some(table(frequency)),
        }
    }

    fn app_ready_for_inspection_result() -> App {
        App {
            konabess: KonaBessWizard {
                step: KonaBessStep::Loader,
                loader_path: Some("loader.melf".into()),
                ..KonaBessWizard::default()
            },
            ..App::default()
        }
    }

    fn prepared(root: &std::path::Path, probable_dtb_index: Option<usize>) -> KonaBessPrepared {
        let work_dir = root.join("work");
        std::fs::create_dir_all(&work_dir).unwrap();
        KonaBessPrepared {
            vendor_boot: work_dir.join("vendor_boot.img"),
            vbmeta: work_dir.join("vbmeta.img"),
            backup_dir: root.join("backup_konabess"),
            slot_suffix: "_b".into(),
            probable_dtb_index,
            device_model: "TB323FU".into(),
            work_dir,
        }
    }

    #[test]
    fn self_update_waits_for_late_inspection_cleanup_before_exiting() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app_ready_for_inspection_result();
        let prepared = prepared(root.path(), None);
        let work_dir = prepared.work_dir.clone();
        app.begin_silent_op(View::KonaBess);
        app.operation.direct_update = DirectUpdateState::Updating;

        // Drop the cancellation task without contacting hardware. Its completion
        // is injected below, after the updater reports success.
        assert_eq!(
            app.update(Message::KonaBess(KonaBessMsg::KonaBessInspectionReady(
                KonaBessInspectionResult {
                    prepared,
                    candidates: vec![],
                }
            )))
            .units(),
            1
        );
        assert!(app.operation.is_running());
        assert!(!app.konabess.target_popup_open);
        drop(app.update(Message::SelfUpdateFinished(Ok(()))));
        assert!(!app.can_exit_after_self_update());
        drop(app.update(Message::KonaBess(KonaBessMsg::KonaBessCancelDone)));
        assert!(!app.operation.is_running());
        assert!(app.konabess.prepared.is_none());
        assert!(!work_dir.exists());
        assert!(app.can_exit_after_self_update());
    }

    #[test]
    fn inspection_result_enters_target_picker_without_preselection() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app_ready_for_inspection_result();
        let prepared = prepared(root.path(), Some(4));

        let task = app.update_konabess(KonaBessMsg::KonaBessInspectionReady(
            KonaBessInspectionResult {
                prepared: prepared.clone(),
                candidates: vec![candidate(4, "sun", 700_000_000)],
            },
        ));

        assert!(app.konabess.target_popup_open);
        assert_eq!(app.konabess.candidates.len(), 1);
        assert!(app.konabess.is_probable_target(4));
        assert_eq!(app.konabess.selected_target_index, None);
        assert_eq!(app.konabess.prepared, Some(prepared));
        assert_eq!(app.konabess.stock_table, None);
        assert_eq!(app.konabess.edited_table, None);
        assert_eq!(app.konabess.step, KonaBessStep::Table);
        assert!(!app.operation.is_running());
        assert_eq!(task.units(), 0);
    }

    #[test]
    fn sidebar_round_trip_preserves_prepared_konabess_table_state() {
        let root = tempfile::tempdir().unwrap();
        let loader = root.path().join("loader.melf");
        std::fs::write(&loader, []).unwrap();
        let prepared = prepared(root.path(), Some(4));
        let work_dir = prepared.work_dir.clone();
        std::fs::write(&prepared.vendor_boot, [1]).unwrap();
        std::fs::write(&prepared.vbmeta, [2]).unwrap();
        let mut app = App {
            device: DeviceSnapshot {
                connection: ConnectionStatus::Edl,
                ..Default::default()
            },
            current_view: View::KonaBess,
            konabess: KonaBessWizard {
                step: KonaBessStep::Table,
                loader_path: Some(loader.display().to_string()),
                prepared: Some(prepared.clone()),
                ..KonaBessWizard::default()
            },
            ..App::default()
        };
        app.konabess.apply_inspection_result(
            vec![
                candidate(4, "sun", 700_000_000),
                candidate(7, "sun", 900_000_000),
            ],
            Some(4),
        );
        assert!(app.konabess.select_target(4));
        assert_eq!(app.konabess.confirm_target(), Some(4));
        app.konabess
            .overwrite_edited_from_import(KonaBessExport {
                chip: "sun".into(),
                description: "sidebar state".into(),
                table: table(800_000_000),
                import_warnings: vec![],
            })
            .unwrap();
        app.konabess.import_path = Some("imported-settings.txt".into());

        let expected_candidates = app.konabess.candidates.clone();
        let expected_stock = app.konabess.stock_table.clone();
        let expected_edited = app.konabess.edited_table.clone();

        assert_eq!(app.update(Message::Navigate(View::Dashboard)).units(), 0);
        assert_eq!(app.current_view, View::Dashboard);
        assert!(work_dir.exists());
        assert_eq!(app.update(Message::Navigate(View::KonaBess)).units(), 0);

        assert_eq!(app.current_view, View::KonaBess);
        assert_eq!(app.konabess.step, KonaBessStep::Table);
        assert_eq!(app.konabess.prepared, Some(prepared));
        assert_eq!(app.konabess.candidates, expected_candidates);
        assert_eq!(app.konabess.selected_target_index, Some(4));
        assert_eq!(app.konabess.stock_table, expected_stock);
        assert_eq!(app.konabess.edited_table, expected_edited);
        assert!(app.konabess.edited_dirty);
        assert_eq!(
            app.konabess.import_path.as_deref(),
            Some("imported-settings.txt")
        );
        assert!(work_dir.exists());
        assert!(
            app.konabess
                .prepared
                .as_ref()
                .is_some_and(|state| state.vendor_boot.exists() && state.vbmeta.exists())
        );
    }

    #[test]
    fn every_inspection_result_opens_existing_target_popup_without_selection() {
        let cases = [
            (None, vec![candidate(4, "sun", 700_000_000)], None),
            (Some(99), vec![candidate(4, "sun", 700_000_000)], None),
            (
                Some(4),
                vec![
                    candidate(4, "sun", 700_000_000),
                    candidate(4, "sun", 800_000_000),
                ],
                None,
            ),
        ];

        for (probable_dtb_index, candidates, expected_selection) in cases {
            let root = tempfile::tempdir().unwrap();
            let mut app = app_ready_for_inspection_result();
            let task = app.update_konabess(KonaBessMsg::KonaBessInspectionReady(
                KonaBessInspectionResult {
                    prepared: prepared(root.path(), probable_dtb_index),
                    candidates,
                },
            ));

            assert!(app.konabess.target_popup_open);
            assert_eq!(app.konabess.selected_target_index, expected_selection);
            assert_eq!(app.konabess.step, KonaBessStep::Table);
            assert!(!app.operation.is_running());
            assert_eq!(task.units(), 0);
        }
    }

    #[test]
    fn imported_chip_mismatch_surfaces_error_without_changing_table() {
        let root = tempfile::tempdir().unwrap();
        let export_path = root.path().join("settings.txt");
        std::fs::write(&export_path, SUN_EXPORT).unwrap();
        let mut app = app_ready_for_inspection_result();
        app.konabess
            .apply_inspection_result(vec![candidate(4, "pineapple", 700_000_000)], Some(4));
        assert!(app.konabess.select_target(4));
        assert_eq!(app.konabess.confirm_target(), Some(4));
        let before = app.konabess.edited_table.clone();

        let task = app.update_konabess(KonaBessMsg::KonaBessImportChosen(Some(
            export_path.display().to_string(),
        )));

        let error = app.konabess.import_error.as_deref().unwrap();
        assert!(error.contains("pineapple"));
        assert!(error.contains("sun"));
        assert_eq!(app.konabess.edited_table, before);
        assert!(!app.konabess.edited_dirty);
        assert_eq!(task.units(), 0);
    }

    #[test]
    fn imported_unknown_field_is_accepted_and_surfaces_a_warning() {
        let root = tempfile::tempdir().unwrap();
        let export_path = root.path().join("settings.txt");
        std::fs::write(&export_path, UNKNOWN_FIELD_EXPORT).unwrap();
        let mut app = app_ready_for_inspection_result();
        app.konabess
            .apply_inspection_result(vec![candidate(4, "sun", 700_000_000)], Some(4));
        assert!(app.konabess.select_target(4));
        assert_eq!(app.konabess.confirm_target(), Some(4));

        let task = app.update_konabess(KonaBessMsg::KonaBessImportChosen(Some(
            export_path.display().to_string(),
        )));

        assert!(app.konabess.import_error.is_none());
        assert_eq!(
            app.konabess.import_path.as_deref(),
            Some(export_path.to_str().unwrap())
        );
        assert!(
            app.konabess
                .editor_validation()
                .warnings
                .iter()
                .any(|warning| {
                    warning.path == "export / future_mode"
                        && warning.message.contains("unknown export field")
                })
        );
        assert_eq!(task.units(), 0);
    }

    #[test]
    fn loader_next_without_usable_connection_never_starts_inspection() {
        let root = tempfile::tempdir().unwrap();
        let loader = root.path().join("loader.melf");
        std::fs::write(&loader, []).unwrap();
        for connection in [
            ConnectionStatus::None,
            ConnectionStatus::AdbUnauthorized,
            ConnectionStatus::AdbSideload,
            ConnectionStatus::AdbServerBlocking,
        ] {
            let mut app = App {
                device: DeviceSnapshot {
                    model: "TB320FC".into(),
                    connection,
                    ..DeviceSnapshot::default()
                },
                konabess: KonaBessWizard {
                    loader_path: Some(loader.display().to_string()),
                    ..KonaBessWizard::default()
                },
                ..App::default()
            };
            assert!(
                app.konabess.can_next(),
                "valid loader alone is insufficient"
            );
            let task = app.update_konabess(KonaBessMsg::KonaBessNext);
            assert_eq!(task.units(), 0, "{connection:?}");
            assert!(!app.operation.is_running());
            assert_eq!(app.konabess.step, KonaBessStep::Loader);
            assert!(app.konabess.prepared.is_none());
        }
    }

    #[test]
    fn loader_next_starts_export_free_inspection_before_table_step() {
        let root = tempfile::tempdir().unwrap();
        let loader = root.path().join("loader.melf");
        std::fs::write(&loader, []).unwrap();
        let mut app = App {
            device: DeviceSnapshot {
                connection: ConnectionStatus::Edl,
                model: "TB320FC".into(),
                ..DeviceSnapshot::default()
            },
            konabess: KonaBessWizard {
                loader_path: Some(loader.display().to_string()),
                ..KonaBessWizard::default()
            },
            ..App::default()
        };

        let task = app.update_konabess(KonaBessMsg::KonaBessNext);

        assert_eq!(task.units(), 1);
        assert!(app.operation.is_running());
        assert_eq!(app.konabess.step, KonaBessStep::Loader);
        assert!(app.konabess.import_path.is_none());
        assert!(app.konabess.edited_table.is_none());
    }

    #[test]
    fn confirm_next_starts_in_memory_apply_step() {
        let root = tempfile::tempdir().unwrap();
        let loader = root.path().join("loader.melf");
        std::fs::write(&loader, []).unwrap();
        let prepared = prepared(root.path(), Some(4));
        let mut app = App {
            konabess: KonaBessWizard {
                loader_path: Some(loader.display().to_string()),
                prepared: Some(prepared),
                ..KonaBessWizard::default()
            },
            ..App::default()
        };
        app.konabess
            .apply_inspection_result(vec![candidate(4, "sun", 700_000_000)], Some(4));
        assert!(app.konabess.select_target(4));
        assert_eq!(app.konabess.confirm_target(), Some(4));
        app.konabess.step = KonaBessStep::Confirm;

        let task = app.update_konabess(KonaBessMsg::KonaBessNext);

        assert_eq!(task.units(), 1);
        assert_eq!(app.konabess.step, KonaBessStep::Apply);
        assert!(app.operation.is_running());
    }

    #[test]
    fn wizard_transitions_table_confirm_apply_and_cleans_up_on_abandon() {
        let root = tempfile::tempdir().unwrap();
        let loader = root.path().join("loader.melf");
        std::fs::write(&loader, []).unwrap();
        let prepared = prepared(root.path(), Some(4));
        let work_dir = prepared.work_dir.clone();
        let mut app = App {
            konabess: KonaBessWizard {
                loader_path: Some(loader.display().to_string()),
                prepared: Some(prepared),
                ..KonaBessWizard::default()
            },
            ..App::default()
        };
        app.konabess
            .apply_inspection_result(vec![candidate(4, "sun", 700_000_000)], Some(4));
        app.konabess.step = KonaBessStep::Table;

        assert_eq!(app.update_konabess(KonaBessMsg::KonaBessNext).units(), 0);
        assert_eq!(app.konabess.step, KonaBessStep::Table);
        assert!(app.konabess.target_popup_open);

        assert_eq!(
            app.update_konabess(KonaBessMsg::KonaBessTargetSelected(4))
                .units(),
            0
        );
        assert_eq!(
            app.update_konabess(KonaBessMsg::KonaBessTargetConfirm)
                .units(),
            0
        );
        assert!(!app.konabess.target_popup_open);
        assert_eq!(app.update_konabess(KonaBessMsg::KonaBessNext).units(), 0);
        assert_eq!(app.konabess.step, KonaBessStep::Confirm);
        assert_eq!(app.update_konabess(KonaBessMsg::KonaBessBack).units(), 0);
        assert_eq!(app.konabess.step, KonaBessStep::Table);

        let cancel = app.update_konabess(KonaBessMsg::KonaBessBack);
        assert_eq!(cancel.units(), 1);
        assert!(app.operation.is_running());
        let _ = app.update_konabess(KonaBessMsg::KonaBessCancelDone);
        assert_eq!(app.konabess.step, KonaBessStep::Loader);
        assert!(app.konabess.prepared.is_none());
        assert!(!work_dir.exists());
    }

    #[test]
    fn flash_completion_cleans_prepared_workspace() {
        let root = tempfile::tempdir().unwrap();
        let prepared = prepared(root.path(), Some(4));
        let work_dir = prepared.work_dir.clone();
        let mut app = App {
            konabess: KonaBessWizard {
                step: KonaBessStep::Apply,
                prepared: Some(prepared),
                candidates: vec![candidate(4, "sun", 700_000_000)],
                ..KonaBessWizard::default()
            },
            ..App::default()
        };
        assert!(app.konabess.select_target(4));

        let task = app.update_konabess(KonaBessMsg::KonaBessFlashDone);

        assert_eq!(task.units(), 0);
        assert!(app.konabess.prepared.is_none());
        assert!(app.konabess.candidates.is_empty());
        assert!(app.konabess.stock_table.is_none());
        assert!(app.konabess.edited_table.is_none());
        assert!(!work_dir.exists());
    }

    fn app_with_prepared_table(root: &std::path::Path, step: KonaBessStep) -> App {
        let mut app = app_ready_for_inspection_result();
        app.konabess.prepared = Some(prepared(root, None));
        app.konabess.step = step;
        app.current_view = View::KonaBess;
        app
    }

    fn assert_cancel_worker_started(app: &App) {
        // The cancel worker owns the cleanup: the operation is reserved and the
        // workspace survives until `KonaBessCancelDone`.
        assert!(app.operation.is_running());
        assert_eq!(app.operation.view(), Some(View::KonaBess));
        assert!(app.konabess.prepared.is_some());
    }

    #[test]
    fn start_over_from_prepared_konabess_runs_the_cancel_worker() {
        for step in [KonaBessStep::Table, KonaBessStep::Confirm] {
            let root = tempfile::tempdir().unwrap();
            let mut app = app_with_prepared_table(root.path(), step);
            assert_eq!(app.update(Message::StartOver).units(), 1);
            assert_cancel_worker_started(&app);
            drop(app.update(Message::KonaBess(KonaBessMsg::KonaBessCancelDone)));
            assert!(!app.operation.is_running());
            assert!(app.konabess.prepared.is_none());
            assert_eq!(app.konabess.step, KonaBessStep::Loader);
        }
    }

    #[test]
    fn inspection_records_edl_so_navigation_keeps_the_session() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app_ready_for_inspection_result();
        app.current_view = View::KonaBess;
        drop(
            app.update(Message::KonaBess(KonaBessMsg::KonaBessInspectionReady(
                crate::KonaBessInspectionResult {
                    prepared: prepared(root.path(), None),
                    candidates: Vec::new(),
                },
            ))),
        );
        assert_eq!(app.device.connection, ConnectionStatus::Edl);
        assert!(app.konabess_in_progress());
        // Leaving and coming back keeps the prepared table; no cancel runs.
        drop(app.update(Message::Navigate(View::Root)));
        drop(app.update(Message::Navigate(View::KonaBess)));
        assert!(!app.operation.is_running());
        assert!(app.konabess.prepared.is_some());
        assert_eq!(app.konabess.step, KonaBessStep::Table);
    }

    #[test]
    fn device_swap_drops_the_prepared_workspace_without_the_cancel_worker() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app_with_prepared_table(root.path(), KonaBessStep::Table);
        let work_dir = app.konabess.prepared.as_ref().unwrap().work_dir.clone();
        app.forget_previous_device_state();
        assert!(!app.operation.is_running());
        assert!(app.konabess.prepared.is_none());
        assert!(!work_dir.exists());
        assert_eq!(app.konabess.step, KonaBessStep::Loader);
    }
}
