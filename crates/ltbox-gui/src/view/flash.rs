//! Flash wizard view and steps (region, target, data, folder, confirm, exec).

use super::components::{confirm_definition_content, confirm_path_row, elide_path_middle};
use crate::focus_button::{self as button, button};
use crate::*;
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;
use theme::with_alpha;

const FLASH_CONFIRM_LABEL_WIDTH: f32 = 180.0;
const FLASH_CONFIRM_MAX_WIDTH: f32 = 820.0;

/// Read-only status chip for the firmware model pre-check. Mismatch carries
/// the error colour and an alert glyph; Not checked stays muted.
fn flash_model_precheck_chip(
    label: String,
    matched: bool,
    mismatch: bool,
) -> Element<'static, Message> {
    let color = move |t: &Theme| {
        if mismatch {
            pal_of(t).error
        } else if matched {
            pal_of(t).success
        } else {
            pal_of(t).on_surface_variant
        }
    };
    let mut content = row![].spacing(4).align_y(iced::Alignment::Center);
    if mismatch {
        content = content.push(icon::banner_error().size(14).style(move |t: &Theme| {
            iced::widget::text::Style {
                color: Some(color(t)),
            }
        }));
    }
    content = content.push(
        text(label)
            .size(theme::text_size::LABEL_SMALL)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
            .style(move |t: &Theme| iced::widget::text::Style {
                color: Some(color(t)),
            }),
    );
    container(content)
        .padding([3, 10])
        .style(move |t: &Theme| {
            let p = pal_of(t);
            container::Style {
                background: Some(p.surface_container_high.into()),
                border: iced::Border {
                    color: if mismatch {
                        p.error
                    } else {
                        iced::Color::TRANSPARENT
                    },
                    width: if mismatch { 1.0 } else { 0.0 },
                    radius: theme::shape::FULL.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

/// One interactive row in the flash review definition list. Values stay
/// left-aligned; destructive outcomes use the error role on the value only.
fn flash_confirm_definition_row(
    label: String,
    value: String,
    hint: Option<String>,
    destructive: bool,
    changed: bool,
    caution: Option<String>,
    on_open: Message,
) -> Element<'static, Message> {
    let value_text = text(value)
        .size(
            if matches!(on_open, Message::Flash(FlashMsg::FlashSelectFolder)) {
                theme::text_size::BODY_SMALL
            } else {
                theme::text_size::BODY_MEDIUM
            },
        )
        .font(
            if matches!(on_open, Message::Flash(FlashMsg::FlashSelectFolder)) {
                theme::mono_font()
            } else {
                theme::emphasis::medium()
            },
        )
        .width(Length::Fill)
        .wrapping(
            if matches!(on_open, Message::Flash(FlashMsg::FlashSelectFolder)) {
                iced::widget::text::Wrapping::None
            } else {
                iced::widget::text::Wrapping::WordOrGlyph
            },
        )
        .style(move |t: &Theme| iced::widget::text::Style {
            color: Some(if destructive {
                pal_of(t).error
            } else {
                pal_of(t).on_surface
            }),
        });
    // The alert glyph keeps the destructive signal when colour is not seen.
    let value_element: Element<'static, Message> = if destructive {
        row![
            icon::banner_error()
                .size(16)
                .style(|t: &Theme| iced::widget::text::Style {
                    color: Some(pal_of(t).error),
                }),
            value_text
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .width(Length::Fill)
        .into()
    } else {
        value_text.into()
    };
    let mut value_column = column![value_element]
        .spacing(2)
        .width(Length::Fill)
        .align_x(iced::Alignment::Start);
    if let Some(hint) = hint {
        value_column = value_column.push(
            text(hint)
                .size(theme::text_size::LABEL_SMALL)
                .style(muted_style)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        );
    }

    let content = row![
        container(
            text(label)
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        )
        .width(Length::Fixed(FLASH_CONFIRM_LABEL_WIDTH)),
        value_column,
        // Tells an editable row from the read-only ones above it at rest,
        // not only on hover.
        container(
            icon::row_edit()
                .size(16)
                .style(|t: &Theme| iced::widget::text::Style {
                    color: Some(pal_of(t).on_surface_variant),
                }),
        )
        .height(20)
        .align_y(iced::alignment::Vertical::Center),
    ]
    .spacing(16)
    .align_y(iced::Alignment::Start)
    .width(Length::Fill);

    let action = button(content)
        .on_press(on_open)
        .padding(view::components::CONFIRM_ROW_PADDING)
        .width(Length::Fill)
        .style(move |t: &Theme, status| {
            let p = pal_of(t);
            let background = if changed {
                Some(with_alpha(p.primary, 0.12 + theme::state_alpha(status)))
            } else {
                theme::state_layer_bg(status, p.on_surface)
            };
            button::Style {
                background: background.map(Into::into),
                text_color: p.on_surface,
                border: iced::Border {
                    color: if changed {
                        p.primary
                    } else {
                        iced::Color::TRANSPARENT
                    },
                    width: if changed { 1.0 } else { 0.0 },
                    radius: theme::shape::SM.into(),
                },
                ..Default::default()
            }
        });

    let action: Element<'static, Message> = if changed {
        if let Some(caution) = caution {
            iced::widget::tooltip(
                action,
                container(
                    text(caution)
                        .size(theme::text_size::BODY_SMALL)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                )
                .padding([6, 10])
                .max_width(360)
                .style(|t: &Theme| theme::tooltip_style(t, theme::shape::SM)),
                iced::widget::tooltip::Position::Top,
            )
            .into()
        } else {
            action.into()
        }
    } else {
        action.into()
    };

    column![
        action,
        iced::widget::rule::horizontal(1).style(shell_rule_style)
    ]
    .spacing(0)
    .width(Length::Fill)
    .into()
}

impl App {
    pub(crate) fn view_flash_wizard(&self) -> Element<'_, Message> {
        let current_step = self.flash.current_step();
        let step_labels: Vec<&str> = self
            .flash
            .visible_steps()
            .iter()
            .map(|step| self.t(step.label_key()))
            .collect();
        let step_bar = if current_step == FlashStep::Flash {
            empty_wizard_step_bar()
        } else {
            wizard_step_bar(
                &step_labels,
                self.flash.step,
                self.window_size_class(),
                true,
            )
        };
        let body = match current_step {
            FlashStep::Region => self.flash_region_step(),
            FlashStep::Target => self.flash_target_step(),
            FlashStep::Data => self.flash_data_step(),
            FlashStep::Folder => self.flash_folder_step(),
            FlashStep::Bootloader => self.flash_bootloader_step(),
            FlashStep::Confirm => self.flash_confirm_step(),
            FlashStep::Flash => self.flash_exec_step(),
        };
        let (step_title, app_bar_subtitle) = self.flash_step_copy();
        let is_selection_step = matches!(
            current_step,
            FlashStep::Region | FlashStep::Target | FlashStep::Data
        );
        let body = if current_step == FlashStep::Flash || is_selection_step {
            body
        } else if matches!(current_step, FlashStep::Folder | FlashStep::Bootloader) {
            self.wizard_picker_step(step_title, body)
        } else {
            wizard_step_body(step_title, body)
        };
        let nav = if current_step != FlashStep::Flash {
            let is_start = current_step == FlashStep::Confirm;
            let label_owned = if is_start {
                self.t(if self.wf_config.wipe {
                    "btn_start_wipe"
                } else {
                    "btn_start"
                })
                .to_string()
            } else if current_step == FlashStep::Bootloader && self.flash.bootloader_skippable() {
                self.t("btn_skip").to_string()
            } else {
                self.t("btn_next").to_string()
            };
            let can = self.flash_nav_can();
            let disabled_next_hint = self.flash_nav_block_reason();
            let primary_role = if is_start {
                WizardPrimaryRole::Destructive
            } else {
                WizardPrimaryRole::Primary
            };
            wizard_nav_generic_with_disabled_next_tooltip(
                self.flash.step > 0,
                &label_owned,
                primary_role,
                can,
                disabled_next_hint,
                self.t("btn_back"),
                Message::Flash(FlashMsg::FlashBack),
                Message::Flash(FlashMsg::FlashNext),
            )
        } else {
            empty_wizard_nav()
        };
        column![
            wizard_action_bar(
                self.window_size_class(),
                self.t("nav_flash").to_string(),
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

    /// The model pre-check error on the steps it gates. Re-evaluated on every
    /// render: a device swap or a new folder changes the verdict without any
    /// flash message.
    fn flash_nav_model_error(&self) -> Option<String> {
        if matches!(
            self.flash.current_step(),
            FlashStep::Folder | FlashStep::Confirm
        ) {
            self.flash_model_precheck_error()
        } else {
            None
        }
    }

    /// Whether the Flash footer's Next/Start is enabled.
    pub(crate) fn flash_nav_can(&self) -> bool {
        let current_step = self.flash.current_step();
        let is_start = current_step == FlashStep::Confirm;
        self.flash.can_next()
            && (current_step != FlashStep::Region
                || (self.queries.region_pending.is_none() && self.flash_serial_prompt.is_none()))
            && !(self.operation.is_running() && is_start)
            && (!is_start || self.device_reachable())
            && self.flash_nav_model_error().is_none()
    }

    /// Why the Flash footer's Next/Start is disabled: the model mismatch,
    /// then the Confirm step's own conjuncts, then the device. `None` while
    /// an operation runs (the busy surface says why) and on selection steps.
    pub(crate) fn flash_nav_block_reason(&self) -> Option<String> {
        let current_step = self.flash.current_step();
        if current_step == FlashStep::Bootloader {
            return self
                .flash
                .bootloader_block_reason()
                .map(|key| self.t(key).to_string());
        }
        if let Some(error) = self.flash_nav_model_error() {
            return Some(error);
        }
        if current_step != FlashStep::Confirm {
            return None;
        }
        // Re-picking the folder returns to the Folder step, so these Confirm
        // conjuncts are defensive; each still names its own cause.
        if self.flash.firmware_identity.is_none() || self.flash.firmware_folder.is_none() {
            return Some(self.t("start_blocked_firmware_unchecked").to_string());
        }
        if !self.flash.bootloader_execution_allowed() {
            // `None` only for an unrecorded efisp decision, which FlashNext
            // records on the way out of the Bootloader step.
            return self
                .flash
                .bootloader_block_reason()
                .map(|key| self.t(key).to_string());
        }
        if self.flash.loader_required && self.flash.loader_override.is_none() {
            return Some(self.t("flash_loader_missing_title").to_string());
        }
        if self.operation.is_running() {
            return None;
        }
        self.device_block_reason()
    }

    fn flash_step_copy(&self) -> (String, Option<String>) {
        let (title_key, subtitle_key) = match self.flash.current_step() {
            FlashStep::Region => ("flash_region_title", Some("flash_region_subtitle")),
            FlashStep::Target => ("flash_target_title", Some("flash_target_subtitle")),
            FlashStep::Data => ("flash_data_title", Some("flash_data_subtitle")),
            FlashStep::Folder => ("flash_folder_title", Some("flash_folder_desc")),
            FlashStep::Bootloader => (
                "flash_bootloader_title",
                Some(if self.flash.uses_gbl() {
                    "flash_bootloader_efisp_desc"
                } else {
                    "flash_bootloader_pick_subtitle"
                }),
            ),
            FlashStep::Confirm => ("flash_confirm_title", None),
            FlashStep::Flash => {
                let (title, _) = self.exec_status_copy();
                return (title, self.exec_app_bar_subtitle());
            }
        };
        (
            self.t(title_key).to_string(),
            subtitle_key.map(|key| self.t(key).to_string()),
        )
    }

    pub(crate) fn flash_region_step(&self) -> Element<'_, Message> {
        let size_class = self.window_size_class();
        let content_width = self.window_size.0
            - match size_class {
                WindowSizeClass::Compact => SIDEBAR_RAIL_WIDTH,
                WindowSizeClass::Expanded => SIDEBAR_EXPANDED_WIDTH,
            };
        let icon_size = self.wizard_list_icon(WIZARD_LIST_GLYPH_ICON_SIZE);
        let metrics = self.wizard_list_metrics(WIZARD_LIST_LABEL_SIZE, WIZARD_LIST_DESC_SIZE);
        let prc_icon = lucide_list_primary(icon::region_prc(), icon_size);
        let auto_card = wizard_list_option_card_recommended(
            lucide_list_primary(icon::nightly_auto(), icon_size),
            self.t("flash_region_auto"),
            self.t("flash_region_auto_pick_desc"),
            self.flash.region_selection == Some(FlashRegionSelection::Auto),
            Some(Message::Flash(FlashMsg::FlashRegionAuto)),
            metrics,
            (
                self.t("root_recommended_label"),
                self.t("flash_region_auto_recommended_tip"),
            ),
        );
        // PRC-only models (`prc_only`): show ROW as a disabled card rather
        // than hiding it.
        let tb322fc = self.model_capabilities().prc_only;
        let unsupported_tb322fc = tr_args!("model_unsupported", model = self.device.model.as_str());
        let row_card: Element<'_, Message> = if tb322fc {
            wizard_list_option_card(
                lucide_list_disabled(icon::region_row(), icon_size),
                self.t("region_row"),
                &unsupported_tb322fc,
                false,
                None,
                metrics,
            )
        } else {
            wizard_list_option_card(
                lucide_list_primary(icon::region_row(), icon_size),
                self.t("region_row"),
                self.t("region_row_name"),
                self.flash.region_selection
                    == Some(FlashRegionSelection::Manual(DeviceRegion::Row)),
                Some(Message::Flash(FlashMsg::FlashRegion(DeviceRegion::Row))),
                metrics,
            )
        };
        let mut cards = column![
            auto_card,
            wizard_list_option_card(
                prc_icon,
                self.t("region_prc"),
                self.t("region_prc_name"),
                self.flash.region_selection
                    == Some(FlashRegionSelection::Manual(DeviceRegion::Prc)),
                Some(Message::Flash(FlashMsg::FlashRegion(DeviceRegion::Prc))),
                metrics,
            ),
            row_card,
        ]
        .spacing(2.0)
        .width(Length::Fill);
        if self.queries.region_pending.is_some() {
            cards = cards.push(
                container(
                    row![
                        material_circular_progress(MaterialProgressSize::Standard),
                        text(self.t("flash_region_detecting").to_string())
                            .size(theme::text_size::BODY_SMALL)
                            .style(muted_style),
                    ]
                    .spacing(12.0)
                    .align_y(iced::Alignment::Center),
                )
                .padding([8, 12]),
            );
        } else if self.flash.region_auto_unknown {
            // Below all choices so selecting Auto does not move the rows.
            cards = cards.push(
                self.message_banner(
                    BannerSeverity::Warning,
                    icon::banner_warning(),
                    self.t("flash_region_auto_unknown").to_string(),
                    text(self.t("flash_region_auto_unknown_body").to_string())
                        .size(theme::text_size::BODY_MEDIUM)
                        .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                        .style(warning_container_text_style)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                ),
            );
        }
        if let Some(note) = self.wizard_device_note() {
            cards = cards.push(wizard_device_note_line(note));
        }
        wizard_selection_step(
            content_width,
            self.t("flash_region_title").to_string(),
            cards.into(),
        )
    }

    pub(crate) fn flash_target_step(&self) -> Element<'_, Message> {
        let size_class = self.window_size_class();
        let content_width = self.window_size.0
            - match size_class {
                WindowSizeClass::Compact => SIDEBAR_RAIL_WIDTH,
                WindowSizeClass::Expanded => SIDEBAR_EXPANDED_WIDTH,
            };
        let icon_size = self.wizard_list_icon(WIZARD_LIST_GLYPH_ICON_SIZE);
        let metrics = self.wizard_list_metrics(WIZARD_LIST_LABEL_SIZE, WIZARD_LIST_DESC_SIZE);
        let device = lucide_list_primary(icon::tile_device(), icon_size);
        // PRC-only models (`prc_only`) have no cross-region target; disable
        // the OtherRegion card.
        let tb322fc = self.model_capabilities().prc_only;
        let unsupported_tb322fc = tr_args!("model_unsupported", model = self.device.model.as_str());
        // Region-aware descriptions separate the hardware market from the ROM
        // being installed. `device_region` is set in step 0, so `None` is only
        // a defensive fallback.
        let (same_desc, other_desc) = match self.flash.device_region {
            Some(DeviceRegion::Prc) => ("flashtarget_same_desc_prc", "flashtarget_other_desc_prc"),
            Some(DeviceRegion::Row) => ("flashtarget_same_desc_row", "flashtarget_other_desc_row"),
            None => ("flashtarget_same_desc", "flashtarget_other_desc"),
        };
        let other_card: Element<'_, Message> = if tb322fc {
            wizard_list_option_card(
                lucide_list_disabled(icon::tile_globe(), icon_size),
                self.t(FlashTarget::OtherRegion.label_key()),
                &unsupported_tb322fc,
                false,
                None,
                metrics,
            )
        } else {
            wizard_list_option_card(
                lucide_list_primary(icon::tile_globe(), icon_size),
                self.t(FlashTarget::OtherRegion.label_key()),
                self.t(other_desc),
                self.flash.target == Some(FlashTarget::OtherRegion),
                Some(Message::Flash(FlashMsg::FlashTarget(
                    FlashTarget::OtherRegion,
                ))),
                metrics,
            )
        };
        let cards = column![
            other_card,
            wizard_list_option_card(
                device,
                self.t(FlashTarget::SameRegion.label_key()),
                self.t(same_desc),
                self.flash.target == Some(FlashTarget::SameRegion),
                Some(Message::Flash(FlashMsg::FlashTarget(
                    FlashTarget::SameRegion
                ))),
                metrics,
            ),
        ]
        .spacing(2.0)
        .width(Length::Fill);
        wizard_selection_step(
            content_width,
            self.t("flash_target_title").to_string(),
            cards.into(),
        )
    }

    pub(crate) fn flash_data_step(&self) -> Element<'_, Message> {
        let size_class = self.window_size_class();
        let content_width = self.window_size.0
            - match size_class {
                WindowSizeClass::Compact => SIDEBAR_RAIL_WIDTH,
                WindowSizeClass::Expanded => SIDEBAR_EXPANDED_WIDTH,
            };
        let icon_size = self.wizard_list_icon(WIZARD_LIST_GLYPH_ICON_SIZE);
        let metrics = self.wizard_list_metrics(WIZARD_LIST_LABEL_SIZE, WIZARD_LIST_DESC_SIZE);
        let shield = lucide_list_primary(icon::tile_shield(), icon_size);
        // Erasing `metadata` + `userdata` is the one irreversible choice on
        // this step, so it uses the error role.
        let wipe = lucide_error(icon::tile_wipe(), icon_size);
        let mut cards = column![].spacing(2.0).width(Length::Fill);
        cards = cards
            .push(wizard_list_option_card(
                shield,
                self.t(DataMode::Keep.label_key()),
                self.t("datamode_keep_desc"),
                self.flash.data_mode == Some(DataMode::Keep),
                Some(Message::Flash(FlashMsg::FlashDataMode(DataMode::Keep))),
                metrics,
            ))
            .push(wizard_list_option_card_destructive(
                wipe,
                self.t(DataMode::Wipe.label_key()),
                self.t("datamode_wipe_desc"),
                self.flash.data_mode == Some(DataMode::Wipe),
                Some(Message::Flash(FlashMsg::FlashDataMode(DataMode::Wipe))),
                metrics,
            ));
        // Below the options so choosing either one does not move the rows. The
        // risk of keeping data is stated where Keep is chosen; the erase banner
        // states only its consequence and is outlined, so it does not become a
        // second filled error block under the selected destructive row.
        match self.flash.data_mode {
            Some(DataMode::Keep) => {
                cards = cards.push(
                    self.message_banner(
                        BannerSeverity::Warning,
                        icon::banner_warning(),
                        self.t("flash_data_keep_caution_title").to_string(),
                        text(self.t("flash_data_keep_caution_body").to_string())
                            .size(theme::text_size::BODY_MEDIUM)
                            .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                            .style(warning_container_text_style)
                            .width(Length::Fill)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    ),
                );
            }
            Some(DataMode::Wipe) => {
                cards = cards.push(
                    self.message_banner_outlined(
                        BannerSeverity::Error,
                        icon::banner_error(),
                        self.t("flash_data_wipe_warning_title").to_string(),
                        text(self.t("flash_data_wipe_warning_body").to_string())
                            .size(theme::text_size::BODY_MEDIUM)
                            .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                            .style(on_surface_style)
                            .width(Length::Fill)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    ),
                );
            }
            None => {}
        }
        wizard_selection_step(
            content_width,
            self.t("flash_data_title").to_string(),
            cards.into(),
        )
    }

    pub(crate) fn flash_folder_step(&self) -> Element<'_, Message> {
        let selected_path = self.flash.firmware_folder.as_deref();
        let path_row = self.wizard_picker_row(
            selected_path,
            PickerPathKind::Folder,
            Some(Message::Flash(FlashMsg::FlashSelectFolder)),
            selected_path.map(|_| Message::Flash(FlashMsg::FlashClearFolder)),
        );

        let mut content = column![path_row,]
            .spacing(6)
            .padding(PICKER_BODY_PADDING)
            .width(Length::Fill)
            .align_x(iced::Alignment::Start);

        // The folder ships no EDL loader and none is remembered for this
        // model: likely the wrong folder, so ask for the firmware image folder
        // instead of offering a loader picker.
        if selected_path.is_some()
            && self.flash.loader_required
            && self.flash.loader_override.is_none()
        {
            let mut banner_body = column![
                text(self.t("flash_loader_missing_body").to_string())
                    .size(theme::text_size::BODY_MEDIUM)
                    .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                    .style(warning_container_text_style)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            ]
            .spacing(10)
            .width(Length::Fill);
            if let Some(error) = &self.flash.loader_error {
                banner_body = banner_body.push(
                    text(error.clone())
                        .size(theme::text_size::LABEL_SMALL)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                );
            }
            content =
                content
                    .push(Space::new().height(Length::Fixed(16.0)))
                    .push(self.message_banner(
                        BannerSeverity::Warning,
                        icon::banner_warning(),
                        self.t("flash_loader_missing_title").to_string(),
                        banner_body,
                    ));
        }

        // The inspected firmware names another model than the connected tablet.
        if let Some(error) = self.flash_model_precheck_error() {
            content = content.push(Space::new().height(Length::Fixed(16.0))).push(
                self.message_banner(
                    BannerSeverity::Error,
                    icon::banner_error(),
                    self.t("flash_model_mismatch").to_string(),
                    text(error)
                        .size(theme::text_size::BODY_MEDIUM)
                        .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                        .style(error_container_text_style)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                ),
            );
        }

        content = content.push(
            self.recent_chips(
                self.recent_paths
                    .recent(PickerTarget::FlashFolder.kind().storage_key()),
                |path| Message::RecentFolderPicked(PickerTarget::FlashFolder, path),
                "picker_recents",
                false,
            ),
        );

        scrollable(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(m3_scrollable_style)
            .into()
    }

    pub(crate) fn flash_bootloader_step(&self) -> Element<'_, Message> {
        let selected = self.flash.user_abl_path.is_some();
        let analyzing = self.flash.user_abl_analyzing;
        let picker_row = self.wizard_picker_row(
            self.flash.user_abl_path.as_deref(),
            PickerPathKind::File,
            (!analyzing).then_some(Message::Flash(FlashMsg::FlashSelectBootloader)),
            selected.then_some(Message::Flash(FlashMsg::FlashClearBootloader)),
        );

        let verdict_key = if analyzing {
            "flash_bootloader_analyzing"
        } else if self.flash.uses_gbl() {
            match self.flash.user_abl_efisp_load {
                ltbox_patch::efisp_load::EfispLoad::Yes => "common_yes",
                ltbox_patch::efisp_load::EfispLoad::No => "err_abl_efisp_not_loaded",
                ltbox_patch::efisp_load::EfispLoad::Undetermined => "err_abl_efisp_undetermined",
            }
        } else {
            match self.flash.user_abl_key_class {
                Some(ltbox_patch::key_map::KeyClass::Testkey) => "flash_key_testkey",
                Some(ltbox_patch::key_map::KeyClass::Lenovo) => "flash_key_lenovo",
                Some(ltbox_patch::key_map::KeyClass::Unknown) | None => "flash_key_unknown",
            }
        };
        let valid = selected && self.flash.bootloader_can_next();
        let verdict_text = if self.flash.uses_gbl() && selected && !analyzing && valid {
            tr_args!(
                "label_value",
                label = self.t("efisp_load_label"),
                value = self.t(verdict_key)
            )
        } else {
            self.t(verdict_key).to_string()
        };
        let verdict = text(verdict_text)
            .size(theme::text_size::BODY_MEDIUM)
            .style(move |theme: &Theme| iced::widget::text::Style {
                color: Some(if valid {
                    pal_of(theme).success
                } else if selected && !analyzing {
                    pal_of(theme).error
                } else {
                    pal_of(theme).outline
                }),
            });

        let mut content = column![picker_row]
            .spacing(10.0)
            .width(Length::Fill)
            .align_x(iced::Alignment::Start);
        if selected {
            content = content.push(verdict);
        }
        let content = content.push(self.recent_file_chips(
            &["elf"],
            |path| Message::Flash(FlashMsg::FlashBootloaderChosen(Some(path))),
            "picker_recents",
        ));

        container(content)
            .padding(PICKER_BODY_PADDING)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .align_y(iced::alignment::Vertical::Top)
            .into()
    }

    pub(crate) fn flash_confirm_step(&self) -> Element<'_, Message> {
        let dash = "—".to_string();
        // `wf_config` is the worker's only input, so every editable row derives
        // from it rather than from the wizard cards.
        let cfg = &self.wf_config;
        let base = self.confirm_baseline.as_ref();
        let caution = self.t("flash_confirm_override_warning").to_string();
        let open = |f: ConfirmField| Message::Flash(FlashMsg::FlashConfirmOpen(f));

        let device_model = if self.device.model.is_empty() {
            dash.as_str()
        } else {
            self.device.model.as_str()
        };
        let device_row = self.confirm_device_row();

        // What is being written, from the folder inspection. The chip is the
        // worker's own model predicate; it never reads as a match unless run.
        let identity = self.flash.firmware_identity.as_ref();
        let firmware_model = identity
            .and_then(|value| value.model_token.as_deref())
            .unwrap_or_else(|| self.t("flash_firmware_model_unknown"))
            .to_string();
        let precheck = self.flash_model_precheck();
        let chip_label = if precheck.is_match() {
            tr_args!("flash_model_match", model = device_model)
        } else if precheck.is_mismatch() {
            self.t("flash_model_mismatch").to_string()
        } else {
            self.t("flash_model_unchecked").to_string()
        };
        let firmware_model_row = confirm_definition_content(
            self.t("flash_firmware_identity_model"),
            row![
                text(firmware_model)
                    .size(theme::text_size::BODY_MEDIUM)
                    .font(theme::emphasis::medium()),
                flash_model_precheck_chip(chip_label, precheck.is_match(), precheck.is_mismatch(),),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center)
            .wrap()
            .vertical_spacing(6.0)
            .into(),
        );
        let firmware_build_row = match identity.and_then(|value| value.fingerprint.as_deref()) {
            Some(fingerprint) => {
                confirm_path_row(self.t("flash_confirm_firmware_build"), fingerprint)
            }
            None => confirm_definition_row(self.t("flash_confirm_firmware_build"), &dash),
        };
        let key_verdict = match identity.map(|value| value.key_class) {
            Some(ltbox_patch::key_map::KeyClass::Testkey) => "flash_key_testkey",
            Some(ltbox_patch::key_map::KeyClass::Lenovo) => "flash_key_lenovo",
            Some(ltbox_patch::key_map::KeyClass::Unknown) | None => "flash_key_unknown",
        };
        let signing_key_row =
            confirm_definition_row(self.t("flash_firmware_identity_key"), self.t(key_verdict));
        let installed_row = confirm_definition_row(
            self.t("flash_confirm_installed"),
            if self.device.firmware.is_empty() {
                dash.as_str()
            } else {
                self.device.firmware.as_str()
            },
        );

        let region = cfg
            .device_region
            .map(|r| self.t(r.label_key()).to_string())
            .unwrap_or_else(|| dash.clone());
        let region_changed = base.is_some_and(|b| b.device_region != cfg.device_region);

        // Target and region-edit both reflect `modify_region`.
        let target_kind = if cfg.modify_region {
            FlashTarget::OtherRegion
        } else {
            FlashTarget::SameRegion
        };
        let target = self.t(target_kind.label_key()).to_string();
        let modify_changed = base.is_some_and(|b| b.modify_region != cfg.modify_region);

        let data = self
            .t(if cfg.wipe {
                "flash_confirm_data_wipe"
            } else {
                "flash_confirm_data_keep"
            })
            .to_string();
        let data_changed = base.is_some_and(|b| b.wipe != cfg.wipe);

        // Short value labels (On / Auto / Manual / Off), not the verbose log
        // strings.
        let modify_region = self
            .t(if cfg.modify_region {
                "flash_confirm_region_patch_on"
            } else {
                "flash_confirm_region_patch_off"
            })
            .to_string();
        let rollback = self
            .t(match cfg.modify_rollback {
                RollbackSetting::On => "flash_confirm_rb_on",
                RollbackSetting::Auto => "flash_confirm_rb_auto",
                RollbackSetting::Manual => "flash_confirm_rb_manual",
                RollbackSetting::Off => "flash_confirm_rb_off",
            })
            .to_string();
        let rollback_changed = base.is_some_and(|b| b.modify_rollback != cfg.modify_rollback);

        let rollback_caution = if cfg.modify_rollback == RollbackSetting::Manual
            && self.manual_rollback_downgrade_warning().is_some()
        {
            self.t("flash_confirm_rb_manual_downgrade").to_string()
        } else {
            caution.clone()
        };

        // Erasing data is the only irreversible path, so only it gets the
        // error role; keeping data is a risk the user accepted, so a warning.
        // The icon is separate from the localized copy.
        let warning = if cfg.wipe {
            self.message_banner(
                BannerSeverity::Error,
                icon::banner_error(),
                self.t("flash_data_wipe_warning_title").to_string(),
                text(self.t("flash_confirm_warning_wipe").to_string())
                    .size(theme::text_size::BODY_MEDIUM)
                    .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                    .style(error_container_text_style)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            )
        } else {
            self.message_banner(
                BannerSeverity::Warning,
                icon::banner_warning(),
                self.t("flash_confirm_keep_title").to_string(),
                text(self.t("flash_confirm_warning").to_string())
                    .size(theme::text_size::BODY_MEDIUM)
                    .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                    .style(warning_container_text_style)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            )
        };

        let region_row = flash_confirm_definition_row(
            self.t("flash_confirm_region").to_string(),
            region,
            None,
            false,
            region_changed,
            Some(caution.clone()),
            open(ConfirmField::Region),
        );
        let target_row = flash_confirm_definition_row(
            self.t("flash_confirm_target").to_string(),
            target,
            None,
            false,
            modify_changed,
            Some(caution.clone()),
            open(ConfirmField::Target),
        );
        let data_row = flash_confirm_definition_row(
            self.t("flash_confirm_data").to_string(),
            data,
            None,
            cfg.wipe,
            data_changed,
            Some(caution.clone()),
            open(ConfirmField::Data),
        );
        let region_edit_row = flash_confirm_definition_row(
            self.t("flash_confirm_region_edit").to_string(),
            modify_region,
            None,
            false,
            modify_changed,
            Some(caution.clone()),
            open(ConfirmField::RegionEdit),
        );
        let rollback_hint_key =
            if ltbox_core::model::capabilities(&self.device.model).rollback_floor_via_fastboot {
                "flash_confirm_rb_fastboot_hint"
            } else {
                "flash_confirm_rb_edl_hint"
            };
        let rollback_hint = (cfg.modify_rollback == RollbackSetting::Auto)
            .then(|| self.t(rollback_hint_key).to_string());
        let rollback_row = flash_confirm_definition_row(
            self.t("flash_confirm_rollback").to_string(),
            rollback,
            rollback_hint,
            matches!(
                cfg.modify_rollback,
                RollbackSetting::On | RollbackSetting::Manual
            ),
            rollback_changed,
            Some(rollback_caution),
            // Always the setting list, Manual included: it is how the user gets
            // back to On/Auto/Off, and picking Manual there opens the editor.
            open(ConfirmField::Rollback),
        );

        let country_changed = base.is_some_and(|b| b.country_action != cfg.country_action);
        let country_label = if let Some(cc) = cfg.country_action.target() {
            COUNTRY_CODES
                .iter()
                .find(|e| e.code == cc)
                .map(|e| format!("{} — {}", e.code, e.name))
                .unwrap_or_else(|| cc.to_string())
        } else {
            self.t("flash_confirm_country_skip").to_string()
        };
        let country_row = flash_confirm_definition_row(
            self.t("flash_confirm_country").to_string(),
            country_label,
            None,
            false,
            country_changed,
            Some(caution),
            open(ConfirmField::Country),
        );
        let folder_owned = self
            .flash
            .firmware_folder
            .clone()
            .unwrap_or_else(|| dash.clone());
        let folder_row = flash_confirm_definition_row(
            self.t("flash_confirm_folder").to_string(),
            elide_path_middle(
                &folder_owned,
                ((self.window_size.0
                    - if self.window_size_class() == WindowSizeClass::Expanded {
                        SIDEBAR_EXPANDED_WIDTH
                    } else {
                        SIDEBAR_RAIL_WIDTH
                    })
                .min(FLASH_CONFIRM_MAX_WIDTH)
                    - 56.0
                    - FLASH_CONFIRM_LABEL_WIDTH
                    - 16.0)
                    .max(60.0),
            ),
            None,
            false,
            false,
            None,
            Message::Flash(FlashMsg::FlashSelectFolder),
        );

        let definitions = column![
            device_row,
            firmware_model_row,
            firmware_build_row,
            signing_key_row,
            installed_row,
            region_row,
            target_row,
            data_row,
            region_edit_row,
            rollback_row,
            country_row,
            folder_row,
        ]
        .spacing(0)
        .width(Length::Fill)
        .align_x(iced::Alignment::Start);
        let mut content = column![].spacing(16.0);
        if !self.flash_nav_can() {
            for notice in self.start_block_notices(self.flash_nav_block_reason()) {
                content = content.push(notice);
            }
        }
        let content = content
            .push(warning)
            .push(definitions)
            .padding([18.0, 28.0])
            .width(Length::Fill)
            .align_x(iced::Alignment::Start);
        let summary = iced::widget::scrollable(content)
            .style(m3_scrollable_style)
            .height(Length::Shrink)
            .width(Length::Fill);

        container(
            container(summary)
                .width(Length::Fill)
                .max_width(FLASH_CONFIRM_MAX_WIDTH),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .align_y(iced::alignment::Vertical::Top)
        .into()
    }

    pub(crate) fn flash_exec_step(&self) -> Element<'_, Message> {
        self.exec_step_view_with_inline_log()
    }
}
