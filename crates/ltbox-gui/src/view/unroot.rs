//! Unroot wizard view + steps. Extracted from `main.rs`.

use crate::focus_button::{self as button, button};
use crate::*;
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;

impl App {
    pub(crate) fn view_unroot_wizard(&self) -> Element<'_, Message> {
        if self.log_popup_open && self.unroot.is_in_exec() {
            return self.log_popup_view();
        }
        let step_labels = self.step_labels(&self.unroot);
        let is_exec = self.unroot.is_in_exec();
        let step_bar = if is_exec {
            empty_wizard_step_bar()
        } else {
            wizard_step_bar(
                &step_labels,
                self.unroot.step_index(),
                self.window_size_class(),
                true,
            )
        };
        let body = match self.unroot.step {
            UnrootStep::Method => self.unroot_type_step(),
            UnrootStep::Loader => self.unroot_loader_step(),
            UnrootStep::Folder => self.unroot_folder_step(),
            UnrootStep::Confirm => self.unroot_confirm_step(),
            UnrootStep::Restore => self.unroot_exec_step(),
        };
        let (step_title, app_bar_subtitle) = self.unroot_step_copy();
        let body = if is_exec || self.unroot.step == UnrootStep::Method {
            body
        } else {
            if matches!(self.unroot.step, UnrootStep::Loader | UnrootStep::Folder) {
                self.wizard_picker_step(step_title, body)
            } else {
                wizard_step_body(step_title, body)
            }
        };
        let nav = if !is_exec {
            let is_start = self.unroot.step == UnrootStep::Confirm;
            let label_owned = if is_start {
                self.t("btn_start").to_string()
            } else {
                self.t("btn_next").to_string()
            };
            let can = self.unroot_nav_can();
            let primary_role = if is_start {
                WizardPrimaryRole::Destructive
            } else {
                WizardPrimaryRole::Primary
            };
            wizard_nav(
                WizardLeadingAction::back_if(self.unroot.step != UnrootStep::Method),
                &label_owned,
                primary_role,
                can,
                self.unroot_nav_block_reason(),
                self.t("btn_back"),
                Message::Unroot(UnrootMsg::UnrootBack),
                Message::Unroot(UnrootMsg::UnrootNext),
            )
        } else {
            empty_wizard_nav()
        };
        column![
            wizard_action_bar(
                self.window_size_class(),
                self.t("nav_unroot").to_string(),
                app_bar_subtitle,
            ),
            step_bar,
            body,
            nav,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn unroot_step_copy(&self) -> (String, Option<String>) {
        let title = match self.unroot.step {
            UnrootStep::Method => self.t("unroot_method_title").to_string(),
            UnrootStep::Loader => self.t("edl_loader_title").to_string(),
            UnrootStep::Folder => self.t("unroot_folder_title").to_string(),
            UnrootStep::Confirm => self.t("unroot_confirm_title").to_string(),
            UnrootStep::Restore => {
                let (title, _) = self.exec_status_copy();
                return (title, self.exec_app_bar_subtitle());
            }
        };
        (
            title,
            match self.unroot.step {
                UnrootStep::Loader => Some(self.loader_picker_subtitle()),
                UnrootStep::Folder => self
                    .unroot
                    .unroot_type
                    .map(|kind| self.unroot_folder_desc(kind).to_string()),
                UnrootStep::Method | UnrootStep::Confirm | UnrootStep::Restore => None,
            },
        )
    }

    /// Whether the Unroot footer's Next/Start is enabled.
    pub(crate) fn unroot_nav_can(&self) -> bool {
        let is_start = self.unroot.step == UnrootStep::Confirm;
        self.unroot.can_next()
            && ltbox_core::model::capabilities(&self.device.model).unroot
            && !(self.operation.is_running() && is_start)
            && (!is_start || unroot_connection_ready(self.device.connection))
    }

    /// Why the Unroot footer is disabled: the model (every step), then its
    /// stricter connection rule (Start only), with its own message.
    pub(crate) fn unroot_nav_block_reason(&self) -> Option<String> {
        if !ltbox_core::model::capabilities(&self.device.model).unroot {
            return Some(self.model_unsupported_reason());
        }
        if self.unroot.step != UnrootStep::Confirm
            || !self.unroot.can_next()
            || self.operation.is_running()
        {
            return None;
        }
        (!unroot_connection_ready(self.device.connection))
            .then(|| self.t("err_unroot_connection_required").to_string())
    }

    pub(crate) fn unroot_type_step(&self) -> Element<'_, Message> {
        let size_class = self.window_size_class();
        let content_width = self.window_size.0
            - match size_class {
                WindowSizeClass::Compact => SIDEBAR_RAIL_WIDTH,
                WindowSizeClass::Expanded => SIDEBAR_EXPANDED_WIDTH,
            };
        let icon_size = self.wizard_list_icon(WIZARD_LIST_GLYPH_ICON_SIZE);
        let metrics = self.wizard_list_metrics(WIZARD_LIST_LABEL_SIZE, WIZARD_LIST_DESC_SIZE);
        let xiaoxin_pro13 = !ltbox_core::model::capabilities(&self.device.model).unroot;
        let unsupported = tr_args!("model_unsupported", model = self.device.model.as_str());
        // Reuses the root wizard's LKM/GKI glyphs; the title and label disambiguate.
        let lkm_icon = lucide_list_primary(icon::root_lkm(), icon_size);
        let gki_icon = lucide_list_primary(icon::root_gki(), icon_size);
        let lkm_card = if xiaoxin_pro13 {
            wizard_list_option_card(
                lucide_list_disabled(icon::root_lkm(), icon_size),
                self.t(UnrootType::MagiskLkm.label_key()),
                &unsupported,
                false,
                None,
                metrics,
            )
        } else {
            wizard_list_option_card(
                lkm_icon,
                self.t(UnrootType::MagiskLkm.label_key()),
                self.t(UnrootType::MagiskLkm.desc_key()),
                self.unroot.unroot_type == Some(UnrootType::MagiskLkm),
                Some(Message::Unroot(UnrootMsg::SetUnrootType(
                    UnrootType::MagiskLkm,
                ))),
                metrics,
            )
        };
        let gki_card = if xiaoxin_pro13 {
            wizard_list_option_card(
                lucide_list_disabled(icon::root_gki(), icon_size),
                self.t(UnrootType::APatchGki.label_key()),
                &unsupported,
                false,
                None,
                metrics,
            )
        } else {
            wizard_list_option_card(
                gki_icon,
                self.t(UnrootType::APatchGki.label_key()),
                self.t(UnrootType::APatchGki.desc_key()),
                self.unroot.unroot_type == Some(UnrootType::APatchGki),
                Some(Message::Unroot(UnrootMsg::SetUnrootType(
                    UnrootType::APatchGki,
                ))),
                metrics,
            )
        };
        let mut cards = column![lkm_card, gki_card].spacing(8.0).width(Length::Fill);
        if let Some(note) = self.wizard_device_note() {
            cards = cards.push(wizard_device_note_line(note));
        }
        wizard_selection_step(
            content_width,
            self.t("unroot_method_title").to_string(),
            cards.into(),
        )
    }

    pub(crate) fn unroot_loader_step(&self) -> Element<'_, Message> {
        self.loader_picker_card(
            &self.unroot.loader_path,
            self.unroot.loader_error.as_ref(),
            Message::Unroot(UnrootMsg::UnrootSelectLoader),
            |p| Message::Unroot(UnrootMsg::UnrootLoaderChosen(Some(p))),
        )
    }

    pub(crate) fn unroot_folder_step(&self) -> Element<'_, Message> {
        let mut backups = column![
            text(self.t("unroot_backups_title").to_string())
                .size(theme::text_size::TITLE_MEDIUM)
                .font(theme::emphasis::medium()),
        ]
        .spacing(8)
        .width(Length::Fill);
        if let Some(error) = &self.unroot.backup_scan_error {
            backups = backups.push(dialog_field_error(format!(
                "{}: {error}",
                self.t("unroot_backups_error")
            )));
        } else if self.unroot.backup_folders.is_empty() {
            backups = backups.push(
                container(
                    text(self.t("unroot_backups_empty").to_string())
                        .size(theme::text_size::BODY_SMALL)
                        .style(muted_style),
                )
                .padding([12, 4]),
            );
        } else {
            for entry in &self.unroot.backup_folders {
                let path = entry.path.to_string_lossy().into_owned();
                let name = entry
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                let selected = self.unroot.folder_path.as_deref() == Some(path.as_str());
                let folder = button(
                    row![
                        selection_radio(selected, true, false),
                        text(name).size(WIZARD_LIST_LABEL_SIZE).width(Length::Fill),
                    ]
                    .spacing(12)
                    .align_y(iced::Alignment::Center),
                )
                .padding([12, 16])
                .width(Length::Fill)
                .on_press(Message::Unroot(UnrootMsg::UnrootBackupPicked(path.clone())))
                .style(move |t: &Theme, status| sel_card_btn_style_for(t, status, selected, false));
                let mut item = row![folder]
                    .spacing(8)
                    .align_y(iced::Alignment::Center)
                    .width(Length::Fill);
                if entry.has_manifest {
                    let tooltip_copy = self.t("unroot_backup_details_tooltip").to_string();
                    let detail = iced::widget::tooltip(
                        button(
                            container(text("?").size(14.0).font(theme::emphasis::medium()))
                                .width(Length::Fixed(24.0))
                                .height(Length::Fixed(24.0))
                                .align_x(iced::Alignment::Center)
                                .align_y(iced::Alignment::Center)
                                .style(|t: &Theme| container::Style {
                                    border: iced::Border {
                                        color: pal_of(t).outline,
                                        width: 1.0,
                                        radius: 12.0.into(),
                                    },
                                    ..Default::default()
                                }),
                        )
                        .padding(12)
                        .width(Length::Fixed(48.0))
                        .height(Length::Fixed(48.0))
                        .on_press(Message::Unroot(UnrootMsg::UnrootBackupManifestOpen(path)))
                        .style(|theme: &Theme, status| {
                            let palette = pal_of(theme);
                            button::Style {
                                background: theme::state_layer_bg(status, palette.primary)
                                    .map(Into::into),
                                text_color: palette.primary,
                                border: iced::Border {
                                    color: palette.outline,
                                    width: 0.0,
                                    radius: theme::shape::FULL.into(),
                                },
                                ..Default::default()
                            }
                        }),
                        container(text(tooltip_copy).size(11.0))
                            .padding([6, 10])
                            .max_width(280.0)
                            .style(|theme: &Theme| theme::tooltip_style(theme, theme::shape::SM)),
                        iced::widget::tooltip::Position::Top,
                    )
                    .gap(6.0);
                    item = item.push(detail);
                }
                backups = backups.push(item);
            }
        }

        scrollable(
            column![
                self.wizard_picker_row(
                    self.unroot.folder_path.as_deref(),
                    PickerPathKind::Folder,
                    Some(Message::Unroot(UnrootMsg::UnrootSelectFolder)),
                    None
                ),
                backups,
            ]
            .spacing(20)
            .padding(PICKER_BODY_PADDING)
            .width(Length::Fill),
        )
        .height(Length::Fill)
        .into()
    }

    pub(crate) fn unroot_backup_manifest_popup(&self) -> Element<'_, Message> {
        let Some(dialog) = self.unroot.backup_manifest_dialog.as_ref() else {
            return container(text("")).into();
        };
        let folder = dialog.folder.display().to_string();
        let header = column![
            text(self.t("unroot_backup_manifest_title").to_string())
                .size(theme::text_size::DIALOG_HEADLINE)
                .line_height(32.0 / 24.0),
            text(folder)
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style),
        ]
        .spacing(12);
        let body: Element<'_, Message> = match &dialog.result {
            Ok(info) => {
                let missing = "—".to_string();
                info_key_value_table(vec![
                    (
                        self.t("unroot_backup_manifest_model").to_string(),
                        info.model.clone().unwrap_or_else(|| missing.clone()),
                    ),
                    (
                        self.t("unroot_backup_manifest_fingerprint").to_string(),
                        info.fingerprint.clone().unwrap_or_else(|| missing.clone()),
                    ),
                    (
                        self.t("unroot_backup_manifest_recorded_at").to_string(),
                        info.recorded_at
                            .as_deref()
                            .map(backup::format_recorded_at)
                            .unwrap_or_else(|| missing.clone()),
                    ),
                    (
                        self.t("unroot_backup_manifest_slot").to_string(),
                        info.slot.clone().unwrap_or(missing),
                    ),
                ])
            }
            Err(error) => dialog_field_error(format!(
                "{}: {error}",
                self.t("unroot_backup_manifest_error")
            )),
        };
        let close = m3_outlined_button(self.t("btn_close").to_string())
            .on_press(Message::Unroot(UnrootMsg::UnrootBackupManifestClose));
        m3_dialog(dialog_sections(
            header.into(),
            body,
            row![Space::new().width(Length::Fill), close]
                .align_y(iced::Alignment::Center)
                .into(),
            theme::DIALOG_WIDTH_MD,
            dialog.result.is_ok(),
        ))
    }

    pub(crate) fn unroot_confirm_step(&self) -> Element<'_, Message> {
        let dash = "—".to_string();
        let method = self
            .unroot
            .unroot_type
            .map(|t| self.t(t.label_key()).to_string())
            .unwrap_or_else(|| dash.clone());
        let loader = self
            .unroot
            .loader_path
            .clone()
            .unwrap_or_else(|| dash.clone());
        let folder = self
            .unroot
            .folder_path
            .clone()
            .unwrap_or_else(|| dash.clone());
        let notices = if self.unroot_nav_can() {
            vec![]
        } else {
            self.start_block_notices(self.unroot_nav_block_reason())
        };
        self.confirm_step_frame(
            notices,
            vec![
                self.confirm_device_row(),
                confirm_definition_row(self.t("unroot_step_method"), &method),
            ],
            vec![
                confirm_path_row(self.t("edl_loader_label"), &loader),
                self.unroot_confirm_backup_row(&folder),
            ],
        )
    }

    /// Backup row: `{model} · {slot} · {date}` over the folder path. A folder
    /// without a readable manifest shows the path alone. The mismatch chip only
    /// informs; the worker's own check still decides.
    fn unroot_confirm_backup_row<'a>(&self, folder: &str) -> Element<'a, Message> {
        let label = self.t("unroot_confirm_backup");
        let Some(Ok(info)) = self.unroot.selected_manifest.as_ref() else {
            return confirm_path_row(label, folder);
        };
        let part = |value: Option<String>| value.unwrap_or_else(|| "—".to_string());
        let summary = [
            part(info.model.clone()),
            part(info.slot.clone()),
            part(info.recorded_at.as_deref().map(backup::format_recorded_at)),
        ]
        .join(" · ");
        let mut value = column![
            text(summary)
                .size(theme::text_size::BODY_MEDIUM)
                .font(theme::emphasis::medium())
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            compact_review_path(folder),
        ]
        .spacing(4)
        .width(Length::Fill);
        if self.backup_is_from_another_model(info) {
            value = value.push(dialog_field_error(
                self.t("unroot_backup_model_mismatch").to_string(),
            ));
        }
        confirm_definition_content(label, value.into())
    }

    /// Same test as the worker: a fingerprint naming a known model that is not
    /// the device's. No verdict when the device model or the fingerprint is
    /// missing.
    fn backup_is_from_another_model(&self, info: &backup::BackupManifestInfo) -> bool {
        let Some(fingerprint) = info.fingerprint.as_deref().filter(|f| !f.is_empty()) else {
            return false;
        };
        !self.skip_model_check
            && !self.device.model.is_empty()
            && ltbox_core::model::fingerprint_names_known_model(fingerprint)
            && !fingerprint_token_match(fingerprint, &self.device.model)
    }

    pub(crate) fn unroot_exec_step(&self) -> Element<'_, Message> {
        self.exec_step_view()
    }
}
