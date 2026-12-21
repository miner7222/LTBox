//! Bootloader analysis result table, hover tooltips, copy actions and CSV export.

use crate::focus_button::{self as button, button};
use crate::*;
use iced::widget::{self, Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;
use ltbox_patch::abl::RollbackProtection;
use ltbox_patch::key_map::KeyClass;

impl App {
    pub(crate) fn adv_abl_analysis_exec_step(&self) -> Element<'_, Message> {
        let mut actions = row![]
            .spacing(ACTION_BUTTON_SPACING)
            .align_y(iced::Alignment::Center)
            .height(Length::Fill);
        if !self.operation.is_running() {
            if self.adv_wizard.abl_report.is_some() {
                actions = actions.push(wizard_secondary_action(
                    icon::fab_save_log(),
                    self.t("adv_abl_export_csv").to_string(),
                    Some(Message::Adv(AdvMsg::AdvAblExportCsv)),
                ));
            }
            actions = actions
                .push(wizard_secondary_action(
                    icon::fab_back(),
                    self.t("btn_back_to_advanced").to_string(),
                    Some(Message::StartOver),
                ))
                .push(wizard_primary_action(
                    icon::fab_start_over(),
                    self.t("btn_start_over").to_string(),
                    Some(Message::Adv(AdvMsg::AdvWizOpen(AdvAction::AblAnalysis))),
                    None,
                    false,
                ));
        }

        let body = container(self.abl_analysis_card())
            .padding(20)
            .width(Length::Fill)
            .height(Length::Fill);

        column![
            body,
            wizard_action_footer(row![].height(Length::Fill), actions),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn abl_analysis_card(&self) -> Element<'static, Message> {
        let Some(report) = &self.adv_wizard.abl_report else {
            let content: Element<'static, Message> =
                if let Some(error) = self.adv_wizard.abl_error.clone() {
                    column![
                        text(self.t("adv_abl_analysis_failed").to_string())
                            .size(theme::text_size::BODY_MEDIUM)
                            .font(theme::emphasis::medium()),
                        text(error)
                            .size(theme::text_size::BODY_SMALL)
                            .style(muted_style)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    ]
                    .spacing(6)
                    .align_x(iced::Alignment::Center)
                    .into()
                } else {
                    text(tr_args!(
                        "adv_abl_scanning",
                        count = self.adv_wizard.file_paths.len().to_string()
                    ))
                    .size(theme::text_size::BODY_MEDIUM)
                    .style(muted_style)
                    .into()
                };
            return container(
                container(content)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|t: &Theme| container::Style {
                background: Some(pal_of(t).surface_container.into()),
                border: iced::Border {
                    color: pal_of(t).outline_variant,
                    width: 1.0,
                    radius: theme::shape::MD.into(),
                },
                ..Default::default()
            })
            .into();
        };

        let summary = tr_args!(
            "adv_abl_summary",
            count = report.rows.len().to_string(),
            issues = report.with_known_issues().to_string()
        );
        let header = container(
            row![
                abl_header_cell(self.t("adv_abl_col_file").to_string(), 21),
                abl_header_cell(self.t("adv_abl_col_model").to_string(), 20),
                abl_header_with_tip(
                    self.t("adv_abl_col_rollback").to_string(),
                    self.t("adv_abl_rollback_tip").to_string(),
                    16,
                ),
                abl_header_cell(self.t("adv_abl_col_issues").to_string(), 27),
                abl_header_cell(self.t("adv_abl_col_key").to_string(), 16),
            ]
            .width(Length::Fill),
        )
        .padding([7, 10])
        .width(Length::Fill)
        .style(|t: &Theme| container::Style {
            background: Some(pal_of(t).surface_container_low.into()),
            ..Default::default()
        });

        let mut row_column = column![].spacing(0).width(Length::Fill);
        for (index, analysis_row) in report.rows.iter().enumerate() {
            if index > 0 {
                row_column = row_column.push(abl_rule());
            }
            row_column = row_column.push(
                container(
                    row![
                        self.abl_file_cell(analysis_row),
                        self.abl_model_cell(analysis_row),
                        self.abl_rollback_cell(analysis_row),
                        self.abl_issues_cell(analysis_row),
                        self.abl_key_cell(analysis_row),
                    ]
                    .width(Length::Fill)
                    .align_y(iced::Alignment::Center),
                )
                .padding([10, 10])
                .width(Length::Fill),
            );
        }

        let card = container(
            column![
                container(text(summary).size(12).style(muted_style)).padding(iced::Padding {
                    top: 12.0,
                    right: 16.0,
                    bottom: 10.0,
                    left: 16.0,
                }),
                abl_rule(),
                header,
                abl_rule(),
                scrollable(row_column)
                    .style(m3_scrollable_style)
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        // Keep the filled header row inside the 1 px card border.
        .padding(1)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|t: &Theme| container::Style {
            background: Some(pal_of(t).surface_container.into()),
            border: iced::Border {
                color: pal_of(t).outline_variant,
                width: 1.0,
                radius: theme::shape::MD.into(),
            },
            ..Default::default()
        });

        card.into()
    }

    fn abl_file_cell(&self, analysis_row: &AblAnalysisRow) -> Element<'static, Message> {
        let name = analysis_row.file_name();
        let elide_name = name.clone();
        let label = iced::widget::responsive(move |size| {
            text(elide_path_middle(&elide_name, (size.width - 8.0).max(0.0)))
                .size(12)
                .wrapping(iced::widget::text::Wrapping::None)
                .into()
        });
        let path = analysis_row.path.display().to_string();
        let copy = path.clone();
        let target = button(
            container(label)
                .width(Length::Fill)
                .height(ABL_LINE_HEIGHT)
                .clip(true),
        )
        .on_press(Message::CopyToClipboard(copy))
        .padding([2.0, ABL_CELL_INSET])
        .width(Length::Fill)
        .style(abl_copy_button_style);
        let tip = column![
            abl_tooltip_caption(self.t("adv_abl_full_path_label").to_string()),
            text(path)
                .font(theme::mono_font())
                .size(10.5)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            abl_tooltip_caption(self.t("adv_abl_click_copy").to_string()),
        ]
        .spacing(2);
        container(abl_tooltip(target.into(), tip.into()))
            .width(Length::FillPortion(21))
            .into()
    }

    fn abl_model_cell(&self, analysis_row: &AblAnalysisRow) -> Element<'static, Message> {
        let content: Element<'static, Message> = if analysis_row.result.is_err() {
            Space::new().into()
        } else if let Some(label) = analysis_row.device_label() {
            text(label)
                .size(12)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                .into()
        } else {
            text(self.t("common_unknown").to_string())
                .size(12)
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                .into()
        };
        abl_text_cell(content, 20)
    }

    fn abl_rollback_cell(&self, analysis_row: &AblAnalysisRow) -> Element<'static, Message> {
        let content: Element<'static, Message> = match analysis_row.rollback_protection() {
            Some(RollbackProtection::Yes) => text(self.t("common_yes").to_string()).size(12).into(),
            Some(RollbackProtection::No) => text(self.t("common_no").to_string()).size(12).into(),
            Some(RollbackProtection::Undetermined) => {
                text(self.t("adv_abl_rollback_undetermined").to_string())
                    .size(12)
                    .style(muted_style)
                    .into()
            }
            None => Space::new().into(),
        };
        abl_text_cell(content, 16)
    }

    fn abl_issues_cell(&self, analysis_row: &AblAnalysisRow) -> Element<'static, Message> {
        if let Err(error) = &analysis_row.result {
            let failed = text(self.t("adv_abl_analysis_failed").to_string())
                .size(12)
                .style(|t: &Theme| iced::widget::text::Style {
                    color: Some(pal_of(t).error),
                });
            let tip = container(
                text(error.clone())
                    .size(10.5)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            )
            .padding([8, 10])
            .max_width(480)
            .style(|t| theme::tooltip_style(t, theme::shape::XS));
            return abl_text_cell(
                iced::widget::tooltip(failed, tip, iced::widget::tooltip::Position::Top)
                    .gap(4)
                    .into(),
                27,
            );
        }

        let issues = analysis_row.issues();
        let content: Element<'static, Message> = if issues.is_empty() {
            text(self.t("adv_abl_issue_none").to_string())
                .size(12)
                .style(muted_style)
                .into()
        } else {
            let mut chips: Vec<Element<'static, Message>> = Vec::new();
            for issue in issues {
                let chip = button(
                    container(
                        text(self.t(issue.label_key()).to_string())
                            .size(11)
                            .wrapping(iced::widget::text::Wrapping::None),
                    )
                    .align_y(iced::Alignment::Center),
                )
                .on_press(Message::CopyToClipboard(issue.cves().to_string()))
                .padding([2, 8])
                .style(abl_issue_chip_style);
                let tip = column![
                    abl_tooltip_caption(self.t("adv_abl_cve_label").to_string()),
                    text(issue.cves())
                        .font(theme::mono_font())
                        .size(10.5)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    abl_tooltip_caption(self.t("adv_abl_click_copy").to_string()),
                ]
                .spacing(2);
                chips.push(abl_tooltip(chip.into(), tip.into()));
            }
            row(chips)
                .spacing(5)
                .align_y(iced::Alignment::Center)
                .wrap()
                .into()
        };
        abl_text_cell(content, 27)
    }

    fn abl_key_cell(&self, analysis_row: &AblAnalysisRow) -> Element<'static, Message> {
        let Ok(analysis) = &analysis_row.result else {
            return Space::new().width(Length::FillPortion(16)).into();
        };
        let key_name = self
            .t(key_class_label_key(analysis.avb_key_class))
            .to_string();
        let Some(sha1) = analysis.avb_key_sha1.as_deref() else {
            let tip = container(text(self.t("adv_abl_no_key").to_string()).size(11))
                .padding([8, 10])
                .max_width(360)
                .style(|t| theme::tooltip_style(t, theme::shape::XS));
            let key_label: Element<'static, Message> =
                text(key_name).size(12).style(muted_style).into();
            return abl_text_cell(
                iced::widget::tooltip(key_label, tip, iced::widget::tooltip::Position::Top)
                    .gap(4)
                    .into(),
                16,
            );
        };
        let target = button(
            container(
                text(key_name)
                    .size(12)
                    .wrapping(iced::widget::text::Wrapping::None),
            )
            .align_y(iced::Alignment::Center),
        )
        .on_press(Message::CopyToClipboard(sha1.to_string()))
        .padding([2.0, ABL_CELL_INSET])
        .style(abl_copy_button_style);
        let tip = column![
            abl_tooltip_caption(self.t("adv_abl_sha1_label").to_string()),
            text(sha1.to_string())
                .font(theme::mono_font())
                .size(10.5)
                .wrapping(iced::widget::text::Wrapping::None),
            abl_tooltip_caption(self.t("adv_abl_click_copy").to_string()),
        ]
        .spacing(2);
        container(abl_tooltip(target.into(), tip.into()))
            .width(Length::FillPortion(16))
            .into()
    }
}

/// Horizontal padding of the copy buttons. Header and plain-text cells take
/// the same inset so every column's text starts on one line.
const ABL_CELL_INSET: f32 = 4.0;
/// Height of one 12 px table line; the elided file name needs a definite one.
const ABL_LINE_HEIGHT: f32 = 18.0;

fn abl_header_cell(label: String, portion: u16) -> Element<'static, Message> {
    abl_text_cell(
        text(label)
            .size(11)
            .style(muted_style)
            .wrapping(iced::widget::text::Wrapping::None)
            .into(),
        portion,
    )
}

fn abl_header_with_tip(label: String, tip: String, portion: u16) -> Element<'static, Message> {
    let label: Element<'static, Message> = text(label)
        .size(11)
        .style(muted_style)
        .wrapping(iced::widget::text::Wrapping::None)
        .into();
    let tip: Element<'static, Message> = text(tip)
        .size(10.5)
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
        .into();
    abl_text_cell(abl_tooltip(label, tip), portion)
}

/// Column cell whose content is not a copy button, inset to match one.
fn abl_text_cell(content: Element<'static, Message>, portion: u16) -> Element<'static, Message> {
    container(content)
        .padding(iced::Padding {
            left: ABL_CELL_INSET,
            right: ABL_CELL_INSET,
            ..Default::default()
        })
        .width(Length::FillPortion(portion))
        .into()
}

fn key_class_label_key(class: KeyClass) -> &'static str {
    match class {
        KeyClass::Testkey => "flash_key_testkey",
        KeyClass::Lenovo => "flash_key_lenovo",
        KeyClass::Unknown => "flash_key_unknown",
    }
}

fn abl_rule<'a>() -> Element<'a, Message> {
    widget::rule::horizontal(1)
        .style(|t: &Theme| widget::rule::Style {
            color: pal_of(t).outline_variant,
            radius: 0.0.into(),
            fill_mode: widget::rule::FillMode::Full,
            snap: true,
        })
        .into()
}

fn abl_tooltip<'a>(
    target: Element<'a, Message>,
    tip: Element<'a, Message>,
) -> Element<'a, Message> {
    widget::tooltip(
        target,
        container(tip)
            .padding([8, 10])
            .max_width(480)
            .style(|t| theme::tooltip_style(t, theme::shape::XS)),
        widget::tooltip::Position::Top,
    )
    .gap(4)
    .into()
}

/// Dimmed caption line in a tooltip: the field label above, the copy hint below.
fn abl_tooltip_caption(caption: String) -> Element<'static, Message> {
    text(caption)
        .size(10)
        .style(|t: &Theme| iced::widget::text::Style {
            color: Some(theme::with_alpha(pal_of(t).inverse_on_surface, 0.78)),
        })
        .into()
}

fn abl_copy_button_style(t: &Theme, status: button::Status) -> button::Style {
    let p = pal_of(t);
    let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: active.then(|| theme::with_alpha(p.primary, 0.08).into()),
        text_color: if active { p.primary } else { p.on_surface },
        border: iced::Border {
            radius: theme::shape::XS.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn abl_issue_chip_style(t: &Theme, status: button::Status) -> button::Style {
    let p = pal_of(t);
    let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(
            theme::mix_color(
                p.error_container,
                p.on_error_container,
                if active { 0.10 } else { 0.0 },
            )
            .into(),
        ),
        text_color: p.on_error_container,
        border: iced::Border {
            radius: theme::shape::SM.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}
