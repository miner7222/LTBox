//! Advanced menu, generic Advanced wizard views and steps, and image-info exec.

use crate::focus_button::button;
use crate::*;
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};

impl App {
    pub(crate) fn view_advanced(&self) -> Element<'_, Message> {
        // Dedicated wizards preempt the grid.
        if self.advanced_wizard_open.is_flash_parts() {
            return self.view_flash_parts_wizard();
        }
        if self.advanced_wizard_open.is_dump_parts() {
            return self.view_dump_parts_wizard();
        }
        if self.advanced_wizard_open.is_dump_phys() {
            return self.view_dump_phys_wizard();
        }
        if self.advanced_wizard_open.is_flash_phys() {
            return self.view_flash_phys_wizard();
        }
        if self.advanced_wizard_open.is_simple_flash() {
            return self.view_simple_flash_wizard();
        }
        if self.adv_wizard.action.is_some() && !self.adv_needs_country {
            return self.view_adv_wizard();
        }

        let nav_width = match self.window_size_class() {
            WindowSizeClass::Compact => SIDEBAR_RAIL_WIDTH,
            WindowSizeClass::Expanded => SIDEBAR_EXPANDED_WIDTH,
        };
        let available_width = self.window_size.0 - nav_width - 48.0;
        let columns = ((available_width / 240.0).floor() as usize).max(1);
        let mut content = column![].spacing(14.0).width(Length::Fill);

        for section in ADV_SECTIONS {
            content = content.push(
                text(self.t(section.title_key).to_string())
                    .size(11.0)
                    .style(muted_style),
            );
            let mut rows = column![].spacing(8.0);
            for chunk in section.items.chunks(columns) {
                let mut r = row![].spacing(8.0).width(Length::Fill);
                let height = adv_grid_card_height(columns);
                for &item in chunk {
                    r = r.push(adv_grid_btn(
                        item,
                        self.t(item.label_key()),
                        self.t(item.desc_key()),
                        height,
                        item.model_supports(self.model_capabilities()),
                    ));
                }
                for _ in chunk.len()..columns {
                    r = r.push(Space::new().width(Length::Fill));
                }
                rows = rows.push(r);
            }
            content = content.push(rows);
        }

        let body = scrollable(container(content).padding(24.0).width(Length::Fill))
            .style(m3_scrollable_style)
            .width(Length::Fill)
            .height(Length::Fill);

        column![
            large_top_app_bar(self.t("nav_advanced").to_string(), None),
            body,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    /// `(needs_system, system_ok, loader_ok)` for the Advanced footer.
    /// Change Country Code (PatchDevinfo) runs over EDL but is launched from
    /// ADB, where the model is read, so its Start requires ADB. Its picked
    /// loader must still fit the connected model at Start (the device may have
    /// been swapped after the loader was picked).
    fn adv_nav_system_gate(&self, is_start: bool) -> (bool, bool, bool) {
        let needs_system =
            is_start && matches!(self.adv_wizard.action, Some(AdvAction::PatchDevinfo));
        let system_ok = self.device.connection == ConnectionStatus::Adb;
        let loader_ok = !needs_system
            || self
                .adv_wizard
                .file_path
                .as_deref()
                .map(|p| self.loader_fits_model(std::path::Path::new(p)))
                .unwrap_or(true);
        (needs_system, system_ok, loader_ok)
    }

    /// Start of Change RPMB Region: the transport check only applies there.
    fn adv_nav_rpmb_start(&self) -> bool {
        self.adv_wizard.is_confirm_step() && self.adv_wizard.is_rpmb_region()
    }

    fn adv_nav_rpmb_model_ok(&self) -> bool {
        self.adv_wizard
            .action
            .is_none_or(|action| action.model_supports(self.model_capabilities()))
    }

    fn adv_nav_rpmb_transport_ok(&self) -> bool {
        matches!(
            self.device.connection,
            ConnectionStatus::Adb | ConnectionStatus::Fastboot
        )
    }

    fn adv_nav_detect_arb_step0(&self) -> bool {
        matches!(self.adv_wizard.action, Some(AdvAction::DetectArb))
            && self.adv_wizard.step == AdvStep::Source
    }

    /// Whether the Advanced wizard footer's Next/Start is enabled.
    pub(crate) fn adv_nav_can(&self) -> bool {
        let detect_arb_step0 = self.adv_nav_detect_arb_step0();
        let is_start = self.adv_wizard.is_confirm_step() || detect_arb_step0;
        // DetectArb's Start needs a reachable device. Other ops need no device.
        let needs_device = matches!(self.adv_wizard.action, Some(AdvAction::DetectArb));
        let (needs_system, system_ok, loader_ok) = self.adv_nav_system_gate(is_start);
        (if detect_arb_step0 {
            self.can_query_rollback()
        } else {
            self.adv_wizard.can_next()
        }) && !self.operation.is_running()
            && (!is_start || !needs_device || self.device_reachable())
            && (!needs_system || system_ok)
            && loader_ok
            && (!self.adv_nav_rpmb_start()
                || (self.adv_nav_rpmb_model_ok() && self.adv_nav_rpmb_transport_ok()))
    }

    /// Why the Advanced footer is disabled: Change Country's ADB / loader-fit
    /// gate, or DetectArb's device. A model without rollback protection is
    /// stated in DetectArb's body; a missing loader is the picker's own state.
    pub(crate) fn adv_nav_block_reason(&self) -> Option<String> {
        let detect_arb_step0 = self.adv_nav_detect_arb_step0();
        let is_start = self.adv_wizard.is_confirm_step() || detect_arb_step0;
        let (needs_system, system_ok, loader_ok) = self.adv_nav_system_gate(is_start);
        if self.adv_nav_rpmb_start() && !self.adv_nav_rpmb_model_ok() {
            Some(self.t("adv_rpmb_region_unavailable").to_string())
        } else if self.adv_nav_rpmb_start() && !self.adv_nav_rpmb_transport_ok() {
            Some(self.t("adv_rpmb_region_needs_adb_or_fastboot").to_string())
        } else if needs_system && !system_ok {
            Some(self.t("adv_country_needs_system").to_string())
        } else if needs_system && !loader_ok {
            Some(self.t("loader_model_mismatch_tooltip").to_string())
        } else if detect_arb_step0
            && is_rollback_protected_model(&self.device.model)
            && !self.operation.is_running()
        {
            // The device first, so "the connected device" is never claimed
            // without one; then a picked loader that no longer fits it.
            self.device_block_reason().or_else(|| {
                let unfit = self.rollback_query_needs_loader()
                    && self.adv_wizard.file_path.as_deref().is_some_and(|path| {
                        std::path::Path::new(path).is_file()
                            && !self.loader_fits_model(std::path::Path::new(path))
                    });
                unfit.then(|| self.t("loader_model_mismatch_tooltip").to_string())
            })
        } else {
            None
        }
    }

    /// Whether the Simple Firmware Flasher footer's Next/Start is enabled.
    pub(crate) fn simple_flash_nav_can(&self) -> bool {
        let is_start = self.simple_flash.is_on_confirm_step();
        self.simple_flash.can_next()
            && !(self.operation.is_running() && is_start)
            && (!is_start || self.device_reachable())
    }

    /// Why the Simple Firmware Flasher's Start is disabled: the device.
    pub(crate) fn simple_flash_nav_block_reason(&self) -> Option<String> {
        if !self.simple_flash.is_on_confirm_step()
            || !self.simple_flash.can_next()
            || self.operation.is_running()
        {
            return None;
        }
        self.device_block_reason()
    }

    /// Advanced wizard. PatchDevinfo: source/country/confirm/exec.
    /// Others: source/confirm/exec.
    pub(crate) fn view_adv_wizard(&self) -> Element<'_, Message> {
        let is_exec = self.adv_wizard.is_in_exec();
        let local_analysis = self.adv_wizard.is_image_info() || self.adv_wizard.is_abl_analysis();
        let shared_exec = is_exec && !local_analysis;
        if self.log_popup_open && is_exec && !local_analysis {
            return self.log_popup_view();
        }

        let step_labels = self.step_labels(&self.adv_wizard);
        let step_bar = if shared_exec {
            empty_wizard_step_bar()
        } else {
            wizard_step_bar(
                &step_labels,
                self.adv_wizard.step_index(),
                self.window_size_class(),
                true,
            )
        };

        let needs_country = self.adv_wizard.needs_country();
        let needs_region_target = self.adv_wizard.needs_region_target();
        let is_confirm = self.adv_wizard.is_confirm_step();

        let detect_arb_step0 = matches!(self.adv_wizard.action, Some(AdvAction::DetectArb))
            && self.adv_wizard.step == AdvStep::Source;
        let detect_arb_loader = detect_arb_step0
            && is_rollback_protected_model(&self.device.model)
            && self.rollback_query_needs_loader();
        let body: Element<'_, Message> = if is_exec && self.adv_wizard.is_image_info() {
            self.adv_image_info_exec_step()
        } else if is_exec && self.adv_wizard.is_abl_analysis() {
            self.adv_abl_analysis_exec_step()
        } else if is_exec {
            self.exec_step_view()
        } else if detect_arb_step0 {
            self.adv_wiz_detect_arb_step()
        } else if is_confirm {
            self.adv_wiz_confirm_step()
        } else if needs_country && self.adv_wizard.step == AdvStep::Loader {
            self.adv_wiz_loader_step()
        } else if needs_region_target && self.adv_wizard.step == AdvStep::RegionTarget {
            self.adv_wiz_region_target_step()
        } else {
            self.adv_wiz_source_step()
        };
        let flow_title = self
            .adv_wizard
            .action
            .map(|action| self.t(action.label_key()).to_string())
            .unwrap_or_else(|| self.t("nav_advanced").to_string());
        let (step_title, step_subtitle) = self
            .adv_step_copy()
            .unwrap_or_else(|| (flow_title.clone(), None));
        let body = if shared_exec {
            body
        } else {
            // Change RPMB Region's first step is the target card, not a picker.
            if detect_arb_loader
                || (!is_confirm
                    && self.adv_wizard.is_first_step()
                    && !self.adv_wizard.is_rpmb_region())
            {
                self.wizard_picker_step(step_title, body)
            } else {
                wizard_step_body(step_title, body)
            }
        };
        let app_bar_subtitle = if is_exec {
            self.exec_app_bar_subtitle()
        } else {
            step_subtitle
        };

        let nav: Element<'_, Message> = if is_exec {
            empty_wizard_nav()
        } else {
            let label = if is_confirm || detect_arb_step0 {
                self.t("btn_start").to_string()
            } else {
                self.t("btn_next").to_string()
            };
            let is_start = is_confirm || detect_arb_step0;
            let can = self.adv_nav_can();
            let hint = self.adv_nav_block_reason();
            // Only a Start that writes to the device is destructive; DetectArb's
            // Start and the local-file actions are reads.
            let primary_role = if is_start
                && self
                    .adv_wizard
                    .action
                    .is_some_and(|action| action.writes_to_device())
            {
                WizardPrimaryRole::Destructive
            } else {
                WizardPrimaryRole::Primary
            };
            // Back on the first step closes the wizard, so it is the only
            // leading button there; later steps keep Cancel plus Back.
            let leading_action = if self.adv_wizard.is_first_step() {
                WizardLeadingAction::Cancel
            } else {
                WizardLeadingAction::Back
            };
            wizard_nav(
                leading_action,
                &label,
                primary_role,
                can,
                hint,
                self.t("btn_back"),
                Message::Adv(AdvMsg::AdvWizBack),
                Message::Adv(AdvMsg::AdvWizNext),
            )
        };

        column![
            wizard_action_bar_with_chip(
                self.window_size_class(),
                flow_title,
                app_bar_subtitle,
                self.adv_wizard
                    .action
                    .is_some_and(|action| action.writes_to_device()),
            ),
            step_bar,
            body,
            nav,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn adv_step_copy(&self) -> Option<(String, Option<String>)> {
        let action = self.adv_wizard.action?;
        let is_exec = self.adv_wizard.is_in_exec();
        if is_exec {
            let (title, subtitle) = self.exec_status_copy();
            return Some((title, Some(subtitle)));
        }
        if action == AdvAction::DetectArb
            && self.adv_wizard.step == AdvStep::Source
            && is_rollback_protected_model(&self.device.model)
            && self.rollback_query_needs_loader()
        {
            return Some((
                self.t("edl_loader_title").to_string(),
                Some(self.loader_picker_subtitle()),
            ));
        }

        let (title, subtitle) = if self.adv_wizard.is_confirm_step() {
            (
                self.t(action.label_key()).to_string(),
                self.t(action.desc_key()).to_string(),
            )
        } else if self.adv_wizard.needs_country() && self.adv_wizard.step == AdvStep::Loader {
            (
                self.t("edl_loader_title").to_string(),
                self.loader_picker_subtitle(),
            )
        } else if self.adv_wizard.needs_region_target()
            && self.adv_wizard.step == AdvStep::RegionTarget
        {
            let subtitle_key = if self.adv_wizard.is_rpmb_region() {
                "adv_rpmb_region_target_subtitle"
            } else {
                "adv_region_target_subtitle"
            };
            (
                self.t("adv_region_target_title").to_string(),
                self.t(subtitle_key).to_string(),
            )
        } else {
            let subtitle = if matches!(action, AdvAction::DetectArb | AdvAction::PatchDevinfo) {
                self.loader_picker_subtitle()
            } else {
                self.t(action.source_desc_key()).to_string()
            };
            (self.t(action.source_title_key()).to_string(), subtitle)
        };

        Some((title, Some(subtitle)))
    }

    /// Step 0 — shared file/folder source picker.
    pub(crate) fn adv_wiz_source_step(&self) -> Element<'_, Message> {
        let Some(_) = self.adv_wizard.action else {
            return container(text("")).into();
        };
        let status = if (self.adv_wizard.is_image_info() || self.adv_wizard.is_abl_analysis())
            && !self.adv_wizard.file_paths.is_empty()
        {
            Some(if self.adv_wizard.is_abl_analysis() {
                tr_args!(
                    "adv_abl_selected_count",
                    count = self.adv_wizard.file_paths.len().to_string()
                )
            } else {
                tr_args!(
                    "adv_image_info_selected_count",
                    count = self.adv_wizard.file_paths.len().to_string()
                )
            })
        } else {
            self.adv_wizard.file_path.clone()
        };
        let recents = if self.adv_wizard.is_image_info() {
            self.recent_file_chips(
                &["img"],
                |p| Message::Adv(AdvMsg::AdvWizBrowseManyDone(Some(vec![p]))),
                "picker_recents",
            )
        } else if self.adv_wizard.is_abl_analysis() {
            self.recent_file_chips(
                &["elf", "img"],
                |p| Message::Adv(AdvMsg::AdvWizBrowseManyDone(Some(vec![p]))),
                "picker_recents",
            )
        } else if self.adv_wizard.is_folder_op() {
            self.recent_chips(
                self.recent_paths
                    .recent(self.adv_wizard.picker_kind().storage_key()),
                |p| Message::Adv(AdvMsg::AdvWizBrowseDone(Some(p))),
                "picker_recents",
                false,
            )
        } else {
            self.recent_file_chips(
                self.advanced_picker_exts().1,
                |p| Message::Adv(AdvMsg::AdvWizBrowseDone(Some(p))),
                "picker_recents",
            )
        };
        scrollable(
            column![
                self.wizard_picker_row(
                    status.as_deref(),
                    if self.adv_wizard.is_folder_op() {
                        PickerPathKind::Folder
                    } else {
                        PickerPathKind::File
                    },
                    Some(Message::Adv(AdvMsg::AdvWizBrowse)),
                    None
                ),
                recents,
            ]
            .spacing(6)
            .padding(PICKER_BODY_PADDING)
            .width(Length::Fill),
        )
        .height(Length::Fill)
        .into()
    }

    /// Step 1 for Change Country Code: pick the EDL loader (the device is
    /// transitioned to EDL with it). Same loader-browse the DetectArb step uses.
    pub(crate) fn adv_wiz_loader_step(&self) -> Element<'_, Message> {
        self.loader_picker_card(
            &self.adv_wizard.file_path,
            None,
            Message::Adv(AdvMsg::AdvWizBrowse),
            |p| Message::Adv(AdvMsg::AdvWizBrowseDone(Some(p))),
        )
    }

    /// Step 1 for `RegionConvert`: selection card that opens the target picker
    /// popup.
    pub(crate) fn adv_wiz_region_target_step(&self) -> Element<'_, Message> {
        let selected = self.adv_wizard.region_target.is_some();
        let status = match self.adv_wizard.region_target {
            Some(target) => self.t(target.label_key()).to_string(),
            None => self.t("adv_region_target_placeholder").to_string(),
        };
        let btn = button(
            container(
                column![
                    text(self.t("btn_pick_region_target").to_string())
                        .size(14.0)
                        .center(),
                    text(self.t("adv_region_target_desc").to_string())
                        .size(11.0)
                        .style(muted_style)
                        .center(),
                ]
                .spacing(6.0)
                .width(Length::Fixed(280.0))
                .align_x(iced::Alignment::Center),
            )
            .padding([20.0, 24.0])
            .width(Length::Fixed(280.0))
            .style(move |t: &Theme| sel_card_style(t, selected)),
        )
        .width(Length::Shrink)
        .on_press(Message::Adv(AdvMsg::AdvWizOpenRegionTarget))
        .padding(0)
        .style(move |t: &Theme, status| sel_card_btn_style(t, status, selected));
        let btn_row = row![
            Space::new().width(Length::Fill),
            btn,
            Space::new().width(Length::Fill),
        ];
        let status_style = move |t: &Theme| {
            let p = pal_of(t);
            iced::widget::text::Style {
                color: Some(if selected {
                    p.success
                } else {
                    p.on_surface_variant
                }),
            }
        };
        let col = column![
            btn_row,
            text(status)
                .size(12.0)
                .width(Length::Fill)
                .style(status_style)
                .center()
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        ]
        .spacing(14.0)
        .padding(28.0)
        .width(Length::Fill)
        .align_x(iced::Alignment::Center);
        container(col)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .align_y(iced::alignment::Vertical::Top)
            .into()
    }

    /// Present the actual transport requirement; never an empty source step.
    pub(crate) fn adv_wiz_detect_arb_step(&self) -> Element<'_, Message> {
        if !is_rollback_protected_model(&self.device.model) {
            text(self.t("arb_detect_no_anti_rollback").to_string())
                .size(theme::text_size::BODY_MEDIUM)
                .into()
        } else if self.rollback_query_needs_loader() {
            self.adv_wiz_loader_step()
        } else {
            confirm_definition_row(self.t("unroot_backup_manifest_model"), &self.device.model)
        }
    }

    /// Confirm step — Next becomes Start.
    pub(crate) fn adv_wiz_confirm_step(&self) -> Element<'_, Message> {
        if self.adv_wizard.action.is_none() {
            return container(text("")).into();
        }
        let dash = "—".to_string();
        let path = self
            .adv_wizard
            .file_path
            .clone()
            .unwrap_or_else(|| dash.clone());
        // Change Country Code shows the EDL loader (its `file_path`); other ops
        // show the picked source file/folder.
        let source_label = if self.adv_wizard.needs_country() {
            self.t("edl_loader_label")
        } else {
            self.t("adv_confirm_source")
        };
        // Only Change Country Code writes to the device among the actions that
        // reach this step; the local-file tools get no device row or effect.
        let mut notices = Vec::new();
        let mut grid_rows = Vec::new();
        if self.adv_wizard.needs_country() {
            notices.push(confirm_effect_line(
                self.t("adv_country_confirm_effect").to_string(),
            ));
            grid_rows.push(self.confirm_device_row());
        }
        let is_rpmb = self.adv_wizard.is_rpmb_region();
        if is_rpmb {
            notices.push(confirm_effect_line(
                self.t("adv_rpmb_region_confirm_effect").to_string(),
            ));
            grid_rows.push(self.confirm_device_row());
        }
        if !self.adv_nav_can() {
            notices.extend(self.start_block_notices(self.adv_nav_block_reason()));
        }
        if self.adv_wizard.needs_country() {
            let code = self.adv_wizard.country.clone().unwrap_or(dash.clone());
            grid_rows.push(confirm_definition_row(self.t("adv_confirm_country"), &code));
        }
        if self.adv_wizard.needs_region_target() {
            let label = self
                .adv_wizard
                .region_target
                .map(|r| self.t(r.label_key()).to_string())
                .unwrap_or(dash);
            grid_rows.push(confirm_definition_row(
                self.t("adv_confirm_region_target"),
                &label,
            ));
        }
        if is_rpmb {
            // Nothing is read from disk: no source/path row.
            return self.confirm_step_frame(notices, grid_rows, vec![]);
        }
        if matches!(self.adv_wizard.action, Some(AdvAction::PatchArb))
            && let Some(targets) = self.adv_wizard.arb_targets
        {
            if let Some((boot_idx, vbmeta_idx)) = self.adv_wizard.arb_inspect {
                for (key, original, target) in [
                    ("adv_arb_inspect_boot", boot_idx, targets.boot),
                    ("adv_arb_inspect_vbmeta", vbmeta_idx, targets.vbmeta_system),
                ] {
                    grid_rows.push(confirm_definition_content(
                        self.t(key),
                        text(format!("{original} → {target}"))
                            .size(theme::text_size::BODY_MEDIUM)
                            .style(move |t: &Theme| iced::widget::text::Style {
                                color: Some(if original != target {
                                    pal_of(t).error
                                } else {
                                    pal_of(t).on_surface
                                }),
                            })
                            .into(),
                    ));
                }
            }
            grid_rows.push(confirm_path_row(source_label, &path));
            return self.confirm_step_frame(notices, grid_rows, vec![]);
        }
        self.confirm_step_frame(
            notices,
            grid_rows,
            vec![confirm_path_row(source_label, &path)],
        )
    }

    pub(crate) fn adv_image_info_exec_step(&self) -> Element<'_, Message> {
        let editor = iced::widget::text_editor(&self.image_info_log_editor)
            .on_action(Message::ImageInfoLogEditorAction)
            .size(11.0)
            .font(theme::mono_font())
            .height(Length::Fill)
            .padding(iced::Padding {
                top: 0.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
            .style(m3_log_text_editor_style);

        let utility_actions = row![wizard_secondary_action(
            icon::fab_save_log(),
            self.t("btn_save_log").to_string(),
            Some(Message::SaveLog),
        )]
        .spacing(ACTION_BUTTON_SPACING)
        .align_y(iced::Alignment::Center);
        let mut actions = utility_actions
            .spacing(ACTION_BUTTON_SPACING)
            .align_y(iced::Alignment::Center)
            .height(Length::Fill);

        if !self.operation.is_running() {
            // StartOver returns to the Advanced grid; Start Over reopens this
            // tool at its image picker.
            actions = actions
                .push(wizard_secondary_action(
                    icon::fab_back(),
                    self.t("btn_back_to_advanced").to_string(),
                    Some(Message::StartOver),
                ))
                .push(wizard_primary_action(
                    icon::fab_start_over(),
                    self.t("btn_start_over").to_string(),
                    Some(Message::Adv(AdvMsg::AdvWizOpen(AdvAction::ImageInfo))),
                    None,
                    false,
                ));
        }

        let body = column![m3_log_text_field(
            self.t("adv_image_info").to_string(),
            editor.into()
        )]
        .spacing(12.0)
        .padding(20.0)
        .width(Length::Fill)
        .height(Length::Fill);

        column![
            container(body).width(Length::Fill).height(Length::Fill),
            wizard_action_footer(row![].height(Length::Fill), actions),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    /// Simple Firmware Flash wizard: source folder → confirm → exec.
    pub(crate) fn view_simple_flash_wizard(&self) -> Element<'_, Message> {
        if self.log_popup_open && self.simple_flash.is_in_exec() {
            return self.log_popup_view();
        }
        let step_labels = self.step_labels(&self.simple_flash);
        let is_exec = self.simple_flash.is_in_exec();
        let on_source = self.simple_flash.step == SimpleFlashStep::Source;
        let step_bar = if is_exec {
            empty_wizard_step_bar()
        } else {
            wizard_step_bar(
                &step_labels,
                self.simple_flash.step_index(),
                self.window_size_class(),
                true,
            )
        };
        let body: Element<'_, Message> = match self.simple_flash.step {
            SimpleFlashStep::Source => self.simple_flash_intro_step(),
            SimpleFlashStep::Confirm => self.simple_flash_confirm_step(),
            SimpleFlashStep::Exec => self.exec_step_view(),
        };
        let (step_title, app_bar_subtitle) = self.simple_flash_step_copy();
        let body = if is_exec {
            body
        } else {
            wizard_step_body(step_title, body)
        };
        let nav = if !is_exec {
            let is_start = self.simple_flash.is_on_confirm_step();
            let label = if is_start {
                self.t("btn_start").to_string()
            } else {
                self.t("btn_next").to_string()
            };
            let can = self.simple_flash_nav_can();
            let primary_role = if is_start {
                WizardPrimaryRole::Destructive
            } else {
                WizardPrimaryRole::Primary
            };
            // Back on the intro step returns to the Advanced grid, so it is the
            // only leading button there.
            let leading_action = if on_source {
                WizardLeadingAction::Cancel
            } else {
                WizardLeadingAction::Back
            };
            wizard_nav(
                leading_action,
                &label,
                primary_role,
                can,
                self.simple_flash_nav_block_reason(),
                self.t("btn_back"),
                if on_source {
                    // Back on the intro step returns to the Advanced grid.
                    Message::SimpleFlash(SimpleFlashMsg::SimpleFlashClose)
                } else {
                    Message::SimpleFlash(SimpleFlashMsg::SimpleFlashBack)
                },
                Message::SimpleFlash(SimpleFlashMsg::SimpleFlashNext),
            )
        } else {
            empty_wizard_nav()
        };
        column![
            wizard_action_bar_with_chip(
                self.window_size_class(),
                self.t("adv_simple_flash").to_string(),
                app_bar_subtitle,
                AdvAction::SimpleFlash.writes_to_device(),
            ),
            step_bar,
            body,
            nav,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn simple_flash_step_copy(&self) -> (String, Option<String>) {
        let title_key = match self.simple_flash.step {
            SimpleFlashStep::Source => AdvAction::SimpleFlash.source_title_key(),
            SimpleFlashStep::Confirm => "flash_confirm_title",
            SimpleFlashStep::Exec => {
                let (title, _) = self.exec_status_copy();
                return (title, self.exec_app_bar_subtitle());
            }
        };
        (
            self.t(title_key).to_string(),
            (self.simple_flash.step == SimpleFlashStep::Source)
                .then(|| self.t("flash_folder_desc").to_string()),
        )
    }

    /// Source step — top-aligned firmware-folder picker, matching the other
    /// wizard source pickers.
    fn simple_flash_intro_step(&self) -> Element<'_, Message> {
        scrollable(
            column![
                self.wizard_picker_row(
                    self.simple_flash.firmware_folder.as_deref(),
                    PickerPathKind::Folder,
                    Some(Message::SimpleFlash(
                        SimpleFlashMsg::SimpleFlashSelectFolder
                    )),
                    None
                ),
                self.recent_chips(
                    self.recent_paths
                        .recent(pickers::PickerKind::QfilFirmwareFolder.storage_key()),
                    |p| Message::SimpleFlash(SimpleFlashMsg::SimpleFlashFolderChosen(Some(p))),
                    "picker_recents",
                    false
                ),
                text(self.t("adv_simple_flash_note").to_string())
                    .size(theme::text_size::BODY_SMALL)
                    .style(muted_style)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::Word),
            ]
            .spacing(6)
            .padding(PICKER_BODY_PADDING)
            .width(Length::Fill),
        )
        .height(Length::Fill)
        .into()
    }

    /// Confirm step, as the firmware-flash confirm but fixed: region edit and
    /// rollback bypass are off, and device region, target and wipe outcome are
    /// "unknown" because Simple Flash detects and modifies nothing (the wipe is
    /// up to the firmware's own rawprogram).
    fn simple_flash_confirm_step(&self) -> Element<'_, Message> {
        let unknown = self.t("common_unknown").to_string();
        let off = self.t("flash_confirm_rb_off").to_string();
        let region_patch_off = self.t("flash_confirm_region_patch_off").to_string();
        let folder = self
            .simple_flash
            .firmware_folder
            .clone()
            .unwrap_or_else(|| "—".to_string());
        let warning = self.message_banner(
            BannerSeverity::Error,
            icon::banner_error(),
            self.t("flash_confirm_warning_title").to_string(),
            text(self.t("simple_flash_confirm_warning").to_string())
                .size(theme::text_size::BODY_MEDIUM)
                .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                .style(error_container_text_style)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        );
        self.confirm_step_frame(
            if self.simple_flash_nav_can() {
                vec![warning]
            } else {
                let mut leading = self.start_block_notices(self.simple_flash_nav_block_reason());
                leading.push(warning);
                leading
            },
            vec![
                self.confirm_device_row(),
                confirm_definition_row(self.t("flash_confirm_region"), &unknown),
                confirm_definition_row(self.t("flash_confirm_target"), &unknown),
                confirm_definition_row(self.t("flash_confirm_data"), &unknown),
                confirm_definition_row(self.t("flash_confirm_region_edit"), &region_patch_off),
                confirm_definition_row(self.t("flash_confirm_rollback"), &off),
            ],
            vec![confirm_path_row(self.t("flash_confirm_folder"), &folder)],
        )
    }
}
