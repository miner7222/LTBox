//! KonaBess wizard and DTB target-selection dialog.

use crate::focus_button::button;
use crate::*;
use iced::widget::{self, Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;

impl App {
    fn konabess_nav_block_reason(&self) -> Option<String> {
        (!ltbox_core::model::capabilities(&self.device.model).konabess)
            .then(|| tr_args!("model_unsupported", model = self.device.model.as_str()))
            .or_else(|| {
                (self.konabess.step == KonaBessStep::Loader)
                    .then(|| self.device_block_reason())
                    .flatten()
            })
    }

    pub(crate) fn view_konabess_wizard(&self) -> Element<'_, Message> {
        if self.log_popup_open && (self.konabess.is_in_exec() || self.konabess.target_popup_open) {
            return self.log_popup_view();
        }
        let step_labels = self.step_labels(&self.konabess);
        let is_exec = self.konabess.is_in_exec();
        let step_bar = if is_exec {
            empty_wizard_step_bar()
        } else {
            wizard_step_bar(
                &step_labels,
                self.konabess.step_index(),
                self.window_size_class(),
                true,
            )
        };
        let title_key = match self.konabess.step {
            KonaBessStep::Loader => "edl_loader_title",
            KonaBessStep::Table => "konabess_table_title",
            KonaBessStep::Confirm => "konabess_confirm_title",
            KonaBessStep::Apply => "konabess_apply_title",
        };
        let app_bar_subtitle = if self.konabess.step == KonaBessStep::Loader {
            Some(self.loader_picker_subtitle())
        } else {
            self.konabess
                .is_in_exec()
                .then(|| self.exec_app_bar_subtitle())
                .flatten()
        };
        let body = match self.konabess.step {
            KonaBessStep::Loader => self.konabess_loader_step(),
            KonaBessStep::Table => self.konabess_table_step(),
            KonaBessStep::Confirm => self.konabess_confirm_step(),
            KonaBessStep::Apply => self.konabess_apply_step(),
        };
        let body = if is_exec {
            body
        } else if self.konabess.step == KonaBessStep::Loader {
            self.wizard_picker_step(self.t(title_key).to_string(), body)
        } else {
            wizard_step_body(self.t(title_key).to_string(), body)
        };

        let nav: Element<'_, Message> = if konabess_nav_visible(self.konabess.step) {
            let is_confirm = self.konabess.step == KonaBessStep::Confirm;
            let unsupported = self.konabess_nav_block_reason();
            let label = if is_confirm {
                self.t("btn_start")
            } else {
                self.t("btn_next")
            };
            let primary_role = if is_confirm {
                WizardPrimaryRole::Destructive
            } else {
                WizardPrimaryRole::Primary
            };
            if self.konabess.step == KonaBessStep::Table {
                wizard_nav(
                    WizardLeadingAction::Cancel,
                    label,
                    primary_role,
                    self.konabess.can_next()
                        && (self.konabess.step != KonaBessStep::Loader || self.device_reachable())
                        && !self.operation.is_running()
                        && ltbox_core::model::capabilities(&self.device.model).konabess,
                    unsupported,
                    self.t("btn_cancel"),
                    Message::KonaBess(KonaBessMsg::KonaBessBack),
                    Message::KonaBess(KonaBessMsg::KonaBessNext),
                )
            } else {
                wizard_nav(
                    WizardLeadingAction::back_if(self.konabess.step != KonaBessStep::Loader),
                    label,
                    primary_role,
                    self.konabess.can_next()
                        && (self.konabess.step != KonaBessStep::Loader || self.device_reachable())
                        && !self.operation.is_running()
                        && ltbox_core::model::capabilities(&self.device.model).konabess,
                    unsupported,
                    self.t("btn_back"),
                    Message::KonaBess(KonaBessMsg::KonaBessBack),
                    Message::KonaBess(KonaBessMsg::KonaBessNext),
                )
            }
        } else {
            empty_wizard_nav()
        };

        column![
            wizard_action_bar(
                self.window_size_class(),
                self.t("nav_konabess").to_string(),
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

    fn konabess_loader_step(&self) -> Element<'_, Message> {
        self.loader_picker_card(
            &self.konabess.loader_path,
            self.konabess.loader_error.as_ref(),
            Message::KonaBess(KonaBessMsg::KonaBessSelectLoader),
            |path| Message::KonaBess(KonaBessMsg::KonaBessLoaderChosen(Some(path))),
        )
    }

    fn konabess_table_step(&self) -> Element<'_, Message> {
        let target = self
            .konabess
            .selected_target()
            .map(target_label)
            .unwrap_or_else(|| self.t("konabess_target_none").to_string());
        let target_button = m3_text_button(tr_args!(
            "label_value",
            label = self.t("konabess_table_target"),
            value = target
        ))
        .on_press(Message::KonaBess(KonaBessMsg::KonaBessOpenTarget));
        let import_button = m3_text_button(self.t("konabess_import_button").to_string())
            .on_press(Message::KonaBess(KonaBessMsg::KonaBessSelectImport));
        let mut revert_button = m3_text_button(self.t("konabess_revert_button").to_string());
        if self.konabess.can_revert() {
            revert_button =
                revert_button.on_press(Message::KonaBess(KonaBessMsg::KonaBessRevertEdits));
        }
        let mut toolbar = row![target_button, Space::new().width(Length::Fill)]
            .spacing(4.0)
            .align_y(iced::Alignment::Center)
            .width(Length::Fill);
        if self.konabess.edited_dirty {
            toolbar = toolbar.push(
                text(self.t("konabess_table_modified").to_string())
                    .size(11.0)
                    .style(muted_style),
            );
        }
        toolbar = toolbar.push(revert_button).push(import_button);

        let mut content = column![toolbar].spacing(8.0).width(Length::Fill);
        let validation = self.konabess.editor_validation();
        // Summary chips, the comparable-only note and the advisory chip share
        // one wrapping line so the table keeps the height.
        let mut summary_line = match (
            self.konabess.edited_table.as_ref(),
            self.konabess.stock_table.as_ref(),
            self.konabess.selected_chip(),
        ) {
            (Some(table), Some(stock), Some(chip)) => {
                Some(gpu_summary_view(table, stock, chip, self))
            }
            _ => None,
        };
        if !validation.warnings.is_empty() {
            summary_line = Some(
                summary_line
                    .unwrap_or_else(summary_line_row)
                    .push(advisory_chip(
                        finding_count(&validation.warnings),
                        self.konabess.warnings_expanded,
                    )),
            );
        }
        if let Some(summary_line) = summary_line {
            content = content.push(summary_line.wrap().vertical_spacing(6.0));
        }
        if let Some(error) = self.konabess.import_error.as_deref() {
            content = content.push(dialog_field_error(error));
        } else if let Some(path) = self.konabess.import_path.as_deref() {
            content = content.push(
                text(tr_args!("konabess_import_loaded", path = path))
                    .size(11.0)
                    .style(muted_style),
            );
        }
        // Hard errors block Next, so their panel is never collapsed.
        if !validation.hard_errors.is_empty() {
            content = content.push(finding_panel(&validation.hard_errors, false, self));
        }
        if !validation.warnings.is_empty() && self.konabess.warnings_expanded {
            content = content.push(finding_panel(&validation.warnings, true, self));
        }
        content = content.push(widget::rule::horizontal(1).style(shell_rule_style));
        let fill_height = self.window_size.1 >= GPU_TABLE_FILL_MIN_WINDOW_HEIGHT;
        content = content.push(match self.konabess.edited_table.as_ref() {
            Some(table) => gpu_table_view(table, self, &validation, fill_height),
            None => text(self.t("konabess_target_no_table").to_string())
                .size(12.0)
                .style(muted_style)
                .center()
                .width(Length::Fill)
                .into(),
        });

        let padded = content.padding(20.0);
        if fill_height {
            return container(padded)
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }
        scrollable(padded)
            .style(m3_scrollable_style)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn konabess_confirm_step(&self) -> Element<'_, Message> {
        let dash = "—";
        let chip = self.konabess.selected_chip().unwrap_or(dash);
        let target = self
            .konabess
            .selected_target()
            .map(target_label)
            .unwrap_or_else(|| dash.to_string());
        let stock_shape = self
            .konabess
            .stock_table
            .as_ref()
            .map(table_shape)
            .unwrap_or_else(|| dash.to_string());
        let edited_shape = self
            .konabess
            .edited_table
            .as_ref()
            .map(table_shape)
            .unwrap_or_else(|| dash.to_string());
        let change_state = if self.konabess.edited_dirty {
            self.t("konabess_confirm_modified")
        } else {
            self.t("konabess_confirm_unchanged")
        };
        let loader = self.konabess.loader_path.as_deref().unwrap_or(dash);
        let import_path = self.konabess.import_path.as_deref().unwrap_or(dash);

        self.confirm_step_frame(
            vec![confirm_effect_line(
                self.t("konabess_confirm_effect").to_string(),
            )],
            vec![
                self.confirm_device_row(),
                confirm_definition_row(self.t("konabess_confirm_chip"), chip),
                confirm_definition_row(self.t("konabess_table_target"), &target),
                confirm_definition_row(self.t("konabess_confirm_device_values"), &stock_shape),
                confirm_definition_row(self.t("konabess_confirm_edited_values"), &edited_shape),
                confirm_definition_row(self.t("konabess_confirm_changes"), change_state),
            ],
            vec![
                confirm_path_row(self.t("edl_loader_label"), loader),
                confirm_path_row(self.t("konabess_confirm_import"), import_path),
            ],
        )
    }

    fn konabess_apply_step(&self) -> Element<'_, Message> {
        self.exec_step_view()
    }

    pub(crate) fn konabess_target_popup_view(&self) -> Element<'_, Message> {
        let selected = self.konabess.selected_target_index;
        let mut candidates = column![].spacing(2.0).width(Length::Fill);
        for candidate in &self.konabess.candidates {
            let index = candidate.index;
            let is_selected = selected == Some(index);
            let can_select = candidate.chip.is_some();
            let model = candidate
                .model
                .as_deref()
                .unwrap_or_else(|| self.t("common_unknown"));
            let chip = candidate
                .chip
                .as_deref()
                .unwrap_or_else(|| self.t("common_unknown"));
            let shape = compact_gpu_shape(candidate.gpu_shape.as_ref(), self);
            let is_likely = self.konabess.is_probable_target(index);
            let likely_note = is_likely.then(|| self.t("konabess_target_likely").to_string());
            let identity = match msm_id_label(&candidate.msm_id) {
                Some(msm_id) => format!("#{index} · {model} · {chip} · msm-id {msm_id}"),
                None => format!("#{index} · {model} · {chip}"),
            };
            let details = row![
                text(identity)
                    .size(theme::text_size::BODY_MEDIUM)
                    .width(Length::Fill),
            ]
            .align_y(iced::Alignment::Center);
            let mut candidate_body = column![details].spacing(3.0);
            if let Some(note) = likely_note {
                candidate_body = candidate_body.push(
                    text(note)
                        .size(11.0)
                        .style(move |theme| target_note_style(theme, is_selected, is_likely)),
                );
            }
            candidate_body = candidate_body.push(
                text(shape)
                    .size(11.0)
                    .style(move |theme| target_shape_style(theme, is_selected, is_likely)),
            );
            if !can_select {
                candidate_body = candidate_body.push(
                    text(self.t("konabess_target_unknown_chip_unusable").to_string())
                        .size(11.0)
                        .style(|theme: &Theme| iced::widget::text::Style {
                            color: Some(pal_of(theme).error),
                        }),
                );
            }
            let mut candidate_button = button(
                row![
                    selection_radio(is_selected, can_select, false),
                    candidate_body.width(Length::Fill),
                    Space::new().height(56.0),
                ]
                .spacing(16)
                .align_y(iced::Alignment::Center),
            );
            if can_select {
                candidate_button = candidate_button.on_press(Message::KonaBess(
                    KonaBessMsg::KonaBessTargetSelected(index),
                ));
            }
            candidates = candidates.push(
                candidate_button
                    .padding([8.0, 16.0])
                    .width(Length::Fill)
                    .style(move |theme: &Theme, status| {
                        expressive_choice_style(theme, status, is_selected, false)
                    }),
            );
        }
        if self.konabess.candidates.is_empty() {
            candidates = candidates.push(
                text(self.t("konabess_target_no_candidates").to_string())
                    .size(12.0)
                    .style(muted_style)
                    .center()
                    .width(Length::Fill),
            );
        }

        let summary = tr_args!(
            "konabess_target_summary",
            count = self.konabess.candidates.len().to_string()
        );
        let mut confirm = m3_filled_button(self.t("btn_ok").to_string());
        if selected.is_some() {
            confirm = confirm.on_press(Message::KonaBess(KonaBessMsg::KonaBessTargetConfirm));
        }
        let header: Element<'_, Message> = column![
            text(self.t("konabess_target_title").to_string()).size(16.0),
            text(self.t("konabess_target_subtitle").to_string())
                .size(12.0)
                .style(muted_style),
            text(summary).size(11.0).style(muted_style),
        ]
        .spacing(6)
        .into();
        let body: Element<'_, Message> = scrollable(candidates)
            .style(m3_scrollable_style)
            .height(Length::Fixed(300.0))
            .into();
        let footer: Element<'_, Message> = row![
            Space::new().width(Length::Fill),
            m3_outlined_button(self.t("btn_cancel").to_string())
                .on_press(Message::KonaBess(KonaBessMsg::KonaBessTargetDismiss)),
            confirm,
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center)
        .into();
        m3_dialog(dialog_sections(
            header,
            body,
            footer,
            theme::DIALOG_WIDTH_LG,
            true,
        ))
    }
}

/// `qcom,msm-id` as `id/revision` pairs in lowercase hex, so a user can match the
/// DTB their SoC boots against `/sys/firmware/devicetree/base/qcom,msm-id`
/// (`xxd` prints the same cells as raw bytes: `0000 02b8 0002 0000`). A cell
/// count that could also be legacy 3-cell records (3, 6, 9, ...) or is odd is
/// shown cell by cell rather than grouped wrongly.
fn msm_id_label(cells: &[u32]) -> Option<String> {
    if cells.is_empty() {
        return None;
    }
    let (pairs, rest) = cells.as_chunks::<2>();
    Some(if rest.is_empty() && !cells.len().is_multiple_of(3) {
        pairs
            .iter()
            .map(|[id, revision]| format!("{id:#x}/{revision:#x}"))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        cells
            .iter()
            .map(|cell| format!("{cell:#x}"))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn target_label(target: &ltbox_patch::konabess::VendorBootDtbInfo) -> String {
    format!("#{}", target.index)
}

fn table_shape(table: &ltbox_patch::konabess::GpuTable) -> String {
    table
        .groups
        .iter()
        .map(|group| format!("{}×{}", group.id, group.levels.len()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn ordered_property_names(group: &ltbox_patch::konabess::GpuGroup) -> Vec<&str> {
    let mut names = Vec::new();
    for level in &group.levels {
        for property in &level.properties {
            if !names.contains(&property.name.as_str()) {
                names.push(property.name.as_str());
            }
        }
    }
    names
}

const GPU_TABLE_HEADER_HEIGHT: f32 = 42.0;
/// One body row: a 12 px input or pick list is 12 × 1.3 + 2 × 7 = 29.6 px tall,
/// plus 4 px cell padding above and below, rounded up with 2.4 px to spare.
const GPU_TABLE_ROW_HEIGHT: f32 = 40.0;
/// A row whose frequency differs from stock stacks the stock hint
/// (11 × 1.3 = 14.3 px) under the input: 29.6 + 1 + 14.3 + 8 = 52.9 px.
const GPU_TABLE_HINT_ROW_HEIGHT: f32 = 56.0;
/// Row action buttons (detail toggle, Remove icon), sized to the row instead
/// of the 48 px default.
const GPU_ROW_ACTION_HEIGHT: f32 = GPU_TABLE_ROW_HEIGHT - 8.0;
// The main row must fit the 700 px content area of the 820 px minimum
// window (820 - 80 rail - 2 × 20 padding): 112 + 112 + 204 + 106 + 160 = 694.
/// Level id plus one badge; the widest is ru "Начальный":
/// 13 + 5 + (62.9 + 12) + 16 = 108.9 px.
const GPU_LEVEL_COLUMN_WIDTH: f32 = 112.0;
/// The input, or the ru stock hint "Заводское {value}" (94.7 px), plus 16.
const GPU_FREQUENCY_COLUMN_WIDTH: f32 = 112.0;
/// The 158 px picker (fits "SUPER_TURBO_NO_CPR"), 7 px gap, the three-digit
/// vote (about 20 px) and 16 px padding: 201 px.
const GPU_VOLTAGE_COLUMN_WIDTH: f32 = 204.0;
const GPU_DELTA_COLUMN_WIDTH: f32 = 106.0;
/// Finding marker, detail toggle, at least 8 px, Remove icon button. The
/// widest toggle is fr "Masquer" (57.5 + 2 × 16 = 89.5 px):
/// 5 + 14 + 4 + 89.5 + 8 + 32 + 5 = 157.5 px.
const GPU_ACTION_COLUMN_WIDTH: f32 = 160.0;
/// Compact Remove icon button, sized to the row like the text button.
const GPU_ROW_ICON_BUTTON_SIZE: f32 = GPU_ROW_ACTION_HEIGHT;
const GPU_VOTE_PICKER_WIDTH: f32 = 158.0;
/// Detail input widths per cell: bus values are small integers; other
/// properties keep the per-cell width their former table column gave them.
const GPU_BUS_INPUT_WIDTH: f32 = 68.0;
const GPU_DETAIL_CELL_WIDTH: f32 = 110.0;
const GPU_DETAIL_PADDING: f32 = 12.0;

#[derive(Debug, Clone, PartialEq, Eq)]
enum GpuTableColumn {
    Frequency,
    Voltage,
    Delta,
    Bus(Vec<String>),
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoltageDelta {
    Stock,
    Down(usize),
    Up(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GpuComparisonSummary {
    stock_max_vote: Option<u32>,
    undervolted_levels: usize,
    frequency_changes_by_bin: Vec<(u32, usize)>,
    has_non_comparable_bin: bool,
}

fn table_property_names(table: &ltbox_patch::konabess::GpuTable) -> Vec<&str> {
    let mut names = Vec::new();
    for group in &table.groups {
        for name in ordered_property_names(group) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn gpu_table_columns(table: &ltbox_patch::konabess::GpuTable) -> Vec<GpuTableColumn> {
    let property_names = table_property_names(table);
    let bus_names = property_names
        .iter()
        .filter(|name| name.starts_with("qcom,bus-"))
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>();
    let mut columns = vec![
        GpuTableColumn::Frequency,
        GpuTableColumn::Voltage,
        GpuTableColumn::Delta,
    ];
    if !bus_names.is_empty() {
        columns.push(GpuTableColumn::Bus(bus_names));
    }
    columns.extend(
        property_names
            .into_iter()
            .filter(|name| is_row_detail_property(name) && !name.starts_with("qcom,bus-"))
            .map(|name| GpuTableColumn::Other(name.to_string())),
    );
    columns
}

/// Width of a main-row column. Bus and other properties have none: they are
/// edited in the row detail.
fn gpu_main_column_width(column: &GpuTableColumn) -> Option<f32> {
    match column {
        GpuTableColumn::Frequency => Some(GPU_FREQUENCY_COLUMN_WIDTH),
        GpuTableColumn::Voltage => Some(GPU_VOLTAGE_COLUMN_WIDTH),
        GpuTableColumn::Delta => Some(GPU_DELTA_COLUMN_WIDTH),
        GpuTableColumn::Bus(_) | GpuTableColumn::Other(_) => None,
    }
}

/// Property names shown in a row detail, in column order.
fn detail_property_names(columns: &[GpuTableColumn]) -> Vec<&str> {
    columns
        .iter()
        .flat_map(|column| match column {
            GpuTableColumn::Bus(names) => names.iter().map(String::as_str).collect(),
            GpuTableColumn::Other(name) => vec![name.as_str()],
            GpuTableColumn::Frequency | GpuTableColumn::Voltage | GpuTableColumn::Delta => {
                Vec::new()
            }
        })
        .collect()
}

fn scalar_property(properties: &[ltbox_patch::konabess::GpuProperty], name: &str) -> Option<u32> {
    let cells = &properties
        .iter()
        .find(|property| property.name == name)?
        .cells;
    (cells.len() == 1).then(|| cells[0])
}

fn comparable_stock_group<'a>(
    group: &ltbox_patch::konabess::GpuGroup,
    stock: &'a ltbox_patch::konabess::GpuTable,
) -> Option<&'a ltbox_patch::konabess::GpuGroup> {
    stock
        .groups
        .iter()
        .find(|candidate| candidate.id == group.id)
        .filter(|candidate| candidate.levels.len() == group.levels.len())
}

fn voltage_delta(chip: &str, edited_vote: u32, stock_vote: u32) -> Option<VoltageDelta> {
    if edited_vote == stock_vote {
        return Some(VoltageDelta::Stock);
    }
    let votes = ltbox_patch::konabess::regulator_level_votes(chip)?;
    let edited = votes.iter().position(|vote| *vote == edited_vote)?;
    let stock = votes.iter().position(|vote| *vote == stock_vote)?;
    Some(if edited < stock {
        VoltageDelta::Down(stock - edited)
    } else {
        VoltageDelta::Up(edited - stock)
    })
}

fn gpu_comparison_summary(
    table: &ltbox_patch::konabess::GpuTable,
    stock: &ltbox_patch::konabess::GpuTable,
    chip: &str,
) -> GpuComparisonSummary {
    let stock_max_vote = stock
        .groups
        .iter()
        .flat_map(|group| &group.levels)
        .filter_map(|level| scalar_property(&level.properties, "qcom,level"))
        .max();
    let mut undervolted_levels = 0;
    let mut frequency_changes_by_bin = Vec::new();
    let mut has_non_comparable_bin = table.groups.len() != stock.groups.len();

    for group in &table.groups {
        let Some(stock_group) = comparable_stock_group(group, stock) else {
            has_non_comparable_bin = true;
            continue;
        };
        let mut frequency_changes = 0;
        for (level, stock_level) in group.levels.iter().zip(&stock_group.levels) {
            if let (Some(edited_vote), Some(stock_vote)) = (
                scalar_property(&level.properties, "qcom,level"),
                scalar_property(&stock_level.properties, "qcom,level"),
            ) && matches!(
                voltage_delta(chip, edited_vote, stock_vote),
                Some(VoltageDelta::Down(_))
            ) {
                undervolted_levels += 1;
            }
            if scalar_property(&level.properties, "qcom,gpu-freq")
                != scalar_property(&stock_level.properties, "qcom,gpu-freq")
            {
                frequency_changes += 1;
            }
        }
        if frequency_changes > 0 {
            frequency_changes_by_bin.push((group.id, frequency_changes));
        }
    }

    GpuComparisonSummary {
        stock_max_vote,
        undervolted_levels,
        frequency_changes_by_bin,
        has_non_comparable_bin,
    }
}

fn voltage_label(chip: &str, vote: u32) -> String {
    ltbox_patch::konabess::regulator_level_name(chip, vote)
        .map_or_else(|| vote.to_string(), |name| format!("{name} ({vote})"))
}

fn gpu_summary_view<'a>(
    table: &ltbox_patch::konabess::GpuTable,
    stock: &ltbox_patch::konabess::GpuTable,
    chip: &str,
    app: &'a App,
) -> iced::widget::Row<'a, Message> {
    let summary = gpu_comparison_summary(table, stock, chip);
    let frequency_changes = if summary.frequency_changes_by_bin.is_empty() {
        app.t("konabess_summary_none").to_string()
    } else {
        summary
            .frequency_changes_by_bin
            .iter()
            .map(|(bin, count)| {
                tr_args!(
                    "konabess_summary_frequency_bin",
                    bin = bin.to_string(),
                    count = count.to_string()
                )
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let stock_max = summary.stock_max_vote.map_or_else(
        || app.t("common_unknown").to_string(),
        |vote| voltage_label(chip, vote),
    );
    let mut metrics = summary_line_row()
        .push(summary_metric(
            app.t("konabess_summary_chip"),
            format!("{chip} · {}", app.device.model),
        ))
        .push(summary_metric(
            app.t("konabess_summary_stock_max"),
            stock_max,
        ))
        .push(summary_metric(
            app.t("konabess_summary_undervolted"),
            summary.undervolted_levels.to_string(),
        ))
        .push(summary_metric(
            app.t("konabess_summary_frequency_changes"),
            frequency_changes,
        ));
    if summary.has_non_comparable_bin {
        metrics = metrics.push(summary_partial_note(
            app.t("konabess_summary_comparable_only"),
        ));
    }
    metrics
}

/// The row the table step wraps into its single summary line.
fn summary_line_row<'a>() -> iced::widget::Row<'a, Message> {
    row![]
        .spacing(8.0)
        .width(Length::Fill)
        .align_y(iced::Alignment::Center)
}

/// Compact advisory chip on the summary line. It toggles the advisory finding
/// panel; hard errors never go through it.
fn advisory_chip(count: usize, expanded: bool) -> Element<'static, Message> {
    let label = row![
        lucide_icon(icon::banner_warning(), 13.0, |theme: &Theme| {
            pal_of(theme).on_warning_container
        }),
        text(tr_args!(
            "konabess_warning_summary",
            count = count.to_string()
        ))
        .size(11.0)
        .font(theme::emphasis::medium())
        .wrapping(iced::widget::text::Wrapping::None),
    ]
    .spacing(5.0)
    // A button lays its content out from the top-left, so the row has to fill
    // the 26 px pill for `align_y` to centre it like the plain chips.
    .height(Length::Fill)
    .align_y(iced::Alignment::Center);
    button(label)
        .height(Length::Fixed(26.0))
        .padding([0.0, 10.0])
        .on_press(Message::KonaBess(KonaBessMsg::KonaBessToggleWarnings))
        .style(move |theme: &Theme, status| advisory_chip_style(theme, status, expanded))
        .into()
}

fn advisory_chip_style(
    theme: &Theme,
    status: iced::widget::button::Status,
    expanded: bool,
) -> iced::widget::button::Style {
    let palette = pal_of(theme);
    let base = palette.warning_container;
    let background = match status {
        iced::widget::button::Status::Hovered => {
            theme::mix_color(base, palette.on_warning_container, theme::state::HOVER)
        }
        iced::widget::button::Status::Pressed => {
            theme::mix_color(base, palette.on_warning_container, theme::state::PRESSED)
        }
        _ => base,
    };
    iced::widget::button::Style {
        background: Some(background.into()),
        text_color: palette.on_warning_container,
        border: iced::Border {
            color: palette.warning,
            // The open panel is shown under the line; a heavier outline marks
            // the chip that controls it.
            width: if expanded { 2.0 } else { 1.0 },
            radius: theme::shape::FULL.into(),
        },
        ..Default::default()
    }
}

fn summary_metric(label: &str, value: String) -> Element<'static, Message> {
    container(
        row![
            text(label.to_string()).size(11.0).style(muted_style),
            text(value).size(11.0).font(theme::emphasis::medium()),
        ]
        .spacing(5.0)
        .align_y(iced::Alignment::Center),
    )
    .height(Length::Fixed(26.0))
    .padding([0.0, 10.0])
    .align_y(iced::alignment::Vertical::Center)
    .style(summary_metric_style)
    .into()
}

fn summary_partial_note(value: &str) -> Element<'static, Message> {
    container(
        text(value.to_string())
            .size(11.0)
            .style(warning_container_text_style),
    )
    .height(Length::Fixed(26.0))
    .padding([0.0, 10.0])
    .align_y(iced::alignment::Vertical::Center)
    .style(comparison_note_style)
    .into()
}

fn summary_metric_style(theme: &Theme) -> container::Style {
    let palette = pal_of(theme);
    container::Style {
        background: Some(palette.surface_container_high.into()),
        border: iced::Border {
            radius: theme::shape::FULL.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Shortest window that still leaves the table room to fill and scroll behind
/// its own header. Below this the step scrolls as one page instead.
const GPU_TABLE_FILL_MIN_WINDOW_HEIGHT: f32 = 700.0;

fn gpu_table_view<'a>(
    table: &'a ltbox_patch::konabess::GpuTable,
    app: &'a App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
    fill_height: bool,
) -> Element<'a, Message> {
    let columns = gpu_table_columns(table);
    let main_columns = columns
        .iter()
        .filter_map(|column| Some((column, gpu_main_column_width(column)?)))
        .collect::<Vec<_>>();
    let detail_names = detail_property_names(&columns);
    let table_width = GPU_LEVEL_COLUMN_WIDTH
        + main_columns.iter().map(|(_, width)| width).sum::<f32>()
        + GPU_ACTION_COLUMN_WIDTH;
    let header = gpu_table_header(&main_columns, app);
    let mut groups = column![].spacing(18.0).width(Length::Fixed(table_width));
    let has_hard_errors = validation.has_hard_errors();
    for (group_position, group) in table.groups.iter().enumerate() {
        let stock_group = app
            .konabess
            .stock_table
            .as_ref()
            .and_then(|stock| comparable_stock_group(group, stock));
        let comparable = stock_group.is_some();
        let has_warning = validation
            .warnings
            .iter()
            .any(|issue| issue_belongs_to_group(issue, group.id));
        let mut add_button = m3_text_button(app.t("konabess_add_level").to_string());
        if !has_hard_errors {
            add_button = add_button.on_press(Message::KonaBess(KonaBessMsg::KonaBessAddLevel(
                group_position,
            )));
        }
        let mut group_label = row![].spacing(5.0).align_y(iced::Alignment::Center);
        if has_warning {
            group_label = group_label.push(lucide_icon(
                icon::banner_warning(),
                13.0,
                |theme: &Theme| pal_of(theme).on_warning_container,
            ));
        }
        group_label = group_label.push(
            text(format!("Bin {}", group.id))
                .size(14.0)
                .font(theme::emphasis::medium())
                .style(move |theme| group_heading_text_style(theme, has_warning)),
        );
        let group_label = container(group_label)
            .padding([4.0, 8.0])
            .style(move |theme| group_heading_style(theme, has_warning));
        let mut group_heading = row![group_label]
            .spacing(8.0)
            .align_y(iced::Alignment::Center)
            .width(Length::Fixed(table_width));
        for property in &group.header_properties {
            group_heading = group_heading.push(group_property_chip(property));
        }
        if !comparable {
            group_heading = group_heading.push(summary_partial_note(
                app.t("konabess_comparison_unavailable"),
            ));
        }
        group_heading = group_heading.push(add_button);
        let group_heading = group_heading.wrap().vertical_spacing(6.0);

        let mut table_rows = column![].spacing(0).width(Length::Fixed(table_width));
        for (level_position, level) in group.levels.iter().enumerate() {
            let row_height = gpu_row_height(level, stock_group, level_position);
            let has_detail = level
                .properties
                .iter()
                .any(|property| is_row_detail_property(&property.name));
            let (detail_error, detail_warning) =
                app.konabess
                    .row_detail_findings(validation, group_position, level_position);
            let finding = (detail_error || detail_warning).then_some(detail_error);
            let detail_open = has_detail
                && app
                    .konabess
                    .row_details_open(group_position, level_position, finding.is_some());
            let mut cells =
                row![level_cell(group, level_position, level.id, row_height, app)].spacing(0);
            for (column, width) in &main_columns {
                cells = cells.push(gpu_table_body_cell(
                    column,
                    *width,
                    group_position,
                    level_position,
                    level,
                    stock_group,
                    row_height,
                    app,
                    validation,
                ));
            }
            cells = cells.push(row_action_cell(
                group_position,
                level_position,
                RowActionState {
                    has_detail,
                    detail_open,
                    finding,
                    can_remove: group.levels.len() > 1 && !has_hard_errors,
                },
                row_height,
                app,
            ));
            table_rows = table_rows.push(cells);
            if detail_open {
                table_rows = table_rows.push(row_detail_view(
                    &detail_names,
                    group_position,
                    level_position,
                    level,
                    table_width,
                    app,
                    validation,
                ));
            }
        }
        groups = groups.push(column![group_heading, table_rows].spacing(6.0));
    }

    // Everything above the table is fixed height, so a `Fill` table would
    // collapse in a short window. Fill only when there is room; otherwise take
    // the natural height and let the caller scroll the step as one page.
    let vertical = if fill_height {
        Length::Fill
    } else {
        Length::Shrink
    };
    let body: Element<'_, Message> = if fill_height {
        scrollable(groups)
            .direction(widget::scrollable::Direction::Vertical(
                widget::scrollable::Scrollbar::default(),
            ))
            .style(m3_scrollable_style)
            .width(Length::Fixed(table_width))
            .height(Length::Fill)
            .into()
    } else {
        groups.into()
    };
    let fixed_header_table = column![header, body]
        .spacing(0)
        .width(Length::Fixed(table_width))
        .height(vertical);
    container(
        scrollable(fixed_header_table)
            .direction(widget::scrollable::Direction::Horizontal(
                widget::scrollable::Scrollbar::default(),
            ))
            .style(m3_scrollable_style)
            .width(Length::Fixed(table_width))
            .height(vertical),
    )
    .center_x(Length::Fill)
    .height(vertical)
    .into()
}

fn gpu_table_header<'a>(columns: &[(&GpuTableColumn, f32)], app: &'a App) -> Element<'a, Message> {
    let mut header = row![table_header_cell(
        text(app.t("konabess_column_level").to_string()).size(11.0),
        GPU_LEVEL_COLUMN_WIDTH,
    )]
    .spacing(0);
    for (column, width) in columns {
        let content: Element<'a, Message> = match column {
            GpuTableColumn::Frequency => text(app.t("konabess_column_frequency").to_string())
                .size(11.0)
                .into(),
            GpuTableColumn::Voltage => text(app.t("konabess_column_voltage").to_string())
                .size(11.0)
                .into(),
            GpuTableColumn::Delta => text(app.t("konabess_column_delta").to_string())
                .size(11.0)
                .into(),
            // Never a main column; see `gpu_main_column_width`.
            GpuTableColumn::Bus(_) | GpuTableColumn::Other(_) => continue,
        };
        header = header.push(table_header_cell(content, *width));
    }
    header = header.push(table_header_cell(
        Space::new().width(Length::Shrink),
        GPU_ACTION_COLUMN_WIDTH,
    ));
    header.into()
}

fn table_header_cell<'a>(
    content: impl Into<Element<'a, Message>>,
    width: f32,
) -> Element<'a, Message> {
    container(content)
        .padding([5.0, 9.0])
        .width(Length::Fixed(width))
        .height(Length::Fixed(GPU_TABLE_HEADER_HEIGHT))
        .align_y(iced::alignment::Vertical::Center)
        .style(table_border_style(true))
        .into()
}

fn group_property_chip(property: &ltbox_patch::konabess::GpuProperty) -> Element<'static, Message> {
    debug_assert_eq!(
        gpu_property_editability(GpuPropertyLocation::GroupHeader, &property.name),
        GpuPropertyEditability::ReadOnly,
    );
    container(
        row![
            text(property_label(&property.name))
                .size(theme::text_size::LABEL_SMALL)
                .style(muted_style),
            text(
                property
                    .cells
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            )
            .size(theme::text_size::LABEL_SMALL)
            .font(theme::mono_font()),
        ]
        .spacing(5.0)
        .align_y(iced::Alignment::Center),
    )
    .height(Length::Fixed(24.0))
    .padding([0.0, 8.0])
    .align_y(iced::alignment::Vertical::Center)
    .style(summary_metric_style)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn gpu_table_body_cell<'a>(
    column: &GpuTableColumn,
    width: f32,
    group_position: usize,
    level_position: usize,
    level: &'a ltbox_patch::konabess::GpuLevel,
    stock_group: Option<&ltbox_patch::konabess::GpuGroup>,
    row_height: f32,
    app: &'a App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
) -> Element<'a, Message> {
    match column {
        GpuTableColumn::Frequency => {
            let property = level
                .properties
                .iter()
                .enumerate()
                .find(|(_, property)| property.name == "qcom,gpu-freq");
            match property {
                Some((property_position, property)) => frequency_property_cell(
                    property,
                    |cell| {
                        GpuCellKey::level(group_position, level_position, property_position, cell)
                    },
                    changed_stock_frequency(level, stock_group, level_position),
                    width,
                    row_height,
                    app,
                    validation,
                ),
                None => table_cell("—".to_string(), false, width, row_height),
            }
        }
        GpuTableColumn::Voltage => {
            let property = level
                .properties
                .iter()
                .enumerate()
                .find(|(_, property)| property.name == "qcom,level");
            match property {
                Some((property_position, property)) => voltage_property_cell(
                    property,
                    |cell| {
                        GpuCellKey::level(group_position, level_position, property_position, cell)
                    },
                    width,
                    row_height,
                    app,
                    validation,
                ),
                None => table_cell("—".to_string(), false, width, row_height),
            }
        }
        GpuTableColumn::Delta => {
            let delta = stock_group
                .and_then(|group| group.levels.get(level_position))
                .and_then(|stock_level| {
                    Some((
                        scalar_property(&level.properties, "qcom,level")?,
                        scalar_property(&stock_level.properties, "qcom,level")?,
                    ))
                })
                .and_then(|(edited, stock)| {
                    voltage_delta(app.konabess.selected_chip()?, edited, stock)
                });
            delta_cell(delta, width, row_height, app)
        }
        // Never a main column; see `gpu_main_column_width`.
        GpuTableColumn::Bus(_) | GpuTableColumn::Other(_) => {
            Space::new().width(Length::Fixed(width)).into()
        }
    }
}

/// The stock frequency to hint under an edited frequency, when the bin is
/// comparable and the scalar frequency differs from stock.
fn changed_stock_frequency(
    level: &ltbox_patch::konabess::GpuLevel,
    stock_group: Option<&ltbox_patch::konabess::GpuGroup>,
    level_position: usize,
) -> Option<u32> {
    let stock_level = stock_group?.levels.get(level_position)?;
    let stock = scalar_property(&stock_level.properties, "qcom,gpu-freq")?;
    let current = scalar_property(&level.properties, "qcom,gpu-freq")?;
    (current != stock).then_some(stock)
}

/// Rows stay compact unless the frequency cell stacks a stock hint.
fn gpu_row_height(
    level: &ltbox_patch::konabess::GpuLevel,
    stock_group: Option<&ltbox_patch::konabess::GpuGroup>,
    level_position: usize,
) -> f32 {
    if changed_stock_frequency(level, stock_group, level_position).is_some() {
        GPU_TABLE_HINT_ROW_HEIGHT
    } else {
        GPU_TABLE_ROW_HEIGHT
    }
}

fn level_cell<'a>(
    group: &ltbox_patch::konabess::GpuGroup,
    level_position: usize,
    level_id: u32,
    row_height: f32,
    app: &'a App,
) -> Element<'a, Message> {
    let initial = scalar_property(&group.header_properties, "qcom,initial-pwrlevel")
        == u32::try_from(level_position).ok();
    let floor = scalar_property(&group.header_properties, "qcom,initial-min-pwrlevel")
        == u32::try_from(level_position).ok();
    let mut content = row![
        text(level_id.to_string())
            .size(12.0)
            .font(theme::mono_font())
            .style(muted_style),
    ]
    .spacing(5.0)
    .align_y(iced::Alignment::Center);
    if initial {
        content = content.push(level_badge(app.t("konabess_badge_default"), true));
    }
    if floor {
        content = content.push(level_badge(app.t("konabess_badge_floor"), false));
    }
    container(content)
        .padding([4.0, 8.0])
        .width(Length::Fixed(GPU_LEVEL_COLUMN_WIDTH))
        .height(Length::Fixed(row_height))
        .align_y(iced::alignment::Vertical::Center)
        .style(derived_table_cell_style)
        .into()
}

fn level_badge(value: &str, initial: bool) -> Element<'static, Message> {
    container(
        text(value.to_string())
            .size(theme::text_size::LABEL_SMALL)
            .font(theme::emphasis::medium()),
    )
    .height(Length::Fixed(18.0))
    .padding([0.0, 6.0])
    .align_y(iced::alignment::Vertical::Center)
    .style(move |theme: &Theme| {
        let palette = pal_of(theme);
        let (background, foreground) = if initial {
            (palette.primary_container, palette.on_primary_container)
        } else {
            (palette.surface_container_high, palette.on_surface_variant)
        };
        container::Style {
            background: Some(background.into()),
            text_color: Some(foreground),
            border: iced::Border {
                radius: theme::shape::FULL.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    })
    .into()
}

fn frequency_property_cell<'a>(
    property: &ltbox_patch::konabess::GpuProperty,
    key_for_cell: impl Fn(usize) -> GpuCellKey,
    stock_hint: Option<u32>,
    width: f32,
    row_height: f32,
    app: &'a App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
) -> Element<'a, Message> {
    let inputs = property_inputs(property, key_for_cell, width - 16.0, app, validation);
    let mut content = column![inputs].spacing(1.0);
    if let Some(stock) = stock_hint {
        content = content.push(
            text(tr_args!(
                "konabess_stock_hint",
                value = format_frequency_mhz(stock)
            ))
            .size(theme::text_size::LABEL_SMALL)
            .font(theme::mono_font())
            .style(muted_style),
        );
    }
    container(content)
        .padding([4.0, 8.0])
        .width(Length::Fixed(width))
        .height(Length::Fixed(row_height))
        .align_y(iced::alignment::Vertical::Center)
        .style(table_border_style(false))
        .into()
}

fn voltage_property_cell<'a>(
    property: &ltbox_patch::konabess::GpuProperty,
    key_for_cell: impl Fn(usize) -> GpuCellKey,
    width: f32,
    row_height: f32,
    app: &'a App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
) -> Element<'a, Message> {
    let mut controls = row![].spacing(7.0).align_y(iced::Alignment::Center);
    for (cell_position, committed) in property.cells.iter().copied().enumerate() {
        let key = key_for_cell(cell_position);
        let (hard_error, warning) = cell_validation_state(app, validation, key);
        if let Some(chip) = app.konabess.selected_chip()
            && let Some(options) = regulator_vote_choices(chip, committed)
        {
            let selected = RegulatorVoteChoice::new(chip, committed);
            let keyboard_options = options.clone();
            let picker = widget::pick_list(options, Some(selected.clone()), move |choice| {
                Message::KonaBess(KonaBessMsg::KonaBessCellChanged(
                    key,
                    choice.vote.to_string(),
                ))
            })
            .text_size(12.0)
            .font(theme::emphasis::medium())
            .padding([7.0, 8.0])
            .style(move |theme: &Theme, status| {
                gpu_picker_style(theme, status, hard_error, warning)
            })
            .menu_style(m3_pick_list_menu_style)
            .width(Length::Fixed(GPU_VOTE_PICKER_WIDTH));
            controls = controls.push(focus_button::cycle(
                picker,
                format!("gpu-vote-{key:?}"),
                &keyboard_options,
                &selected,
                |choice| {
                    Message::KonaBess(KonaBessMsg::KonaBessCellChanged(
                        key,
                        choice.vote.to_string(),
                    ))
                },
            ));
            if selected.name.is_some() {
                controls = controls.push(
                    text(committed.to_string())
                        .size(11.0)
                        .font(theme::mono_font())
                        .style(muted_style),
                );
            }
            continue;
        }
        controls = controls.push(gpu_text_input(
            app.konabess.cell_text(key, committed, &property.name),
            key,
            GPU_VOTE_PICKER_WIDTH,
            hard_error,
            warning,
        ));
    }
    container(controls)
        .padding([4.0, 8.0])
        .width(Length::Fixed(width))
        .height(Length::Fixed(row_height))
        .align_y(iced::alignment::Vertical::Center)
        .style(table_border_style(false))
        .into()
}

fn delta_cell<'a>(
    delta: Option<VoltageDelta>,
    width: f32,
    row_height: f32,
    app: &'a App,
) -> Element<'a, Message> {
    let badge = delta.map(|delta| {
        let (label, tone) = match delta {
            VoltageDelta::Stock => (app.t("konabess_delta_stock").to_string(), DeltaTone::Stock),
            VoltageDelta::Down(steps) => (
                tr_args!("konabess_delta_down", count = steps.to_string()),
                DeltaTone::Down,
            ),
            VoltageDelta::Up(steps) => (
                tr_args!("konabess_delta_up", count = steps.to_string()),
                DeltaTone::Up,
            ),
        };
        container(
            text(label)
                .size(theme::text_size::LABEL_SMALL)
                .font(theme::emphasis::medium())
                .wrapping(iced::widget::text::Wrapping::None),
        )
        // 6 px insets leave the badge text 106 - 2 × 6 - 2 × 6 = 82 px for a
        // two-digit "{count} below stock".
        .height(Length::Fixed(22.0))
        .padding([0.0, 6.0])
        .align_y(iced::alignment::Vertical::Center)
        .style(move |theme: &Theme| delta_badge_style(theme, tone))
    });
    let content: Element<'a, Message> =
        badge.map_or_else(|| Space::new().width(Length::Shrink).into(), Into::into);
    container(content)
        .padding([4.0, 6.0])
        .width(Length::Fixed(width))
        .height(Length::Fixed(row_height))
        .align_y(iced::alignment::Vertical::Center)
        .style(table_border_style(false))
        .into()
}

#[derive(Debug, Clone, Copy)]
enum DeltaTone {
    Stock,
    Down,
    Up,
}

fn delta_badge_style(theme: &Theme, tone: DeltaTone) -> container::Style {
    let palette = pal_of(theme);
    let (background, foreground) = match tone {
        DeltaTone::Stock => (palette.surface_container_high, palette.on_surface_variant),
        DeltaTone::Down => (palette.secondary_container, palette.on_secondary_container),
        DeltaTone::Up => (palette.warning_container, palette.on_warning_container),
    };
    container::Style {
        background: Some(background.into()),
        text_color: Some(foreground),
        border: iced::Border {
            radius: theme::shape::FULL.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[derive(Debug, Clone, Copy)]
struct RowActionState {
    has_detail: bool,
    detail_open: bool,
    /// `Some(true)` for a hard error in the detail, `Some(false)` for a
    /// warning. A finding keeps the detail open, so its toggle is disabled.
    finding: Option<bool>,
    can_remove: bool,
}

fn row_action_cell<'a>(
    group_position: usize,
    level_position: usize,
    state: RowActionState,
    row_height: f32,
    app: &'a App,
) -> Element<'a, Message> {
    let mut actions = row![].spacing(4.0).align_y(iced::Alignment::Center);
    if let Some(hard_error) = state.finding {
        actions = actions.push(if hard_error {
            lucide_icon(icon::banner_error(), 14.0, |theme: &Theme| {
                pal_of(theme).error
            })
        } else {
            lucide_icon(icon::banner_warning(), 14.0, |theme: &Theme| {
                pal_of(theme).warning
            })
        });
    }
    if state.has_detail {
        let (label_key, tip_key) = if state.detail_open {
            ("konabess_row_details_hide", "konabess_row_details_hide_tip")
        } else {
            ("konabess_row_details", "konabess_row_details_tip")
        };
        let mut toggle = m3_text_button(app.t(label_key).to_string())
            .height(Length::Fixed(GPU_ROW_ACTION_HEIGHT));
        // Hard errors never block the toggle: the user opens the detail to
        // fix them. Only a detail that a finding holds open cannot close.
        if state.finding.is_none() {
            toggle = toggle.on_press(Message::KonaBess(KonaBessMsg::KonaBessToggleRowDetails(
                group_position,
                level_position,
            )));
        }
        actions = actions.push(row_action_tooltip(toggle, app.t(tip_key)));
    }
    let mut remove = m3_icon_button(icon::kpm_remove(), 16.0, m3_standard_icon_button_style)
        .width(Length::Fixed(GPU_ROW_ICON_BUTTON_SIZE))
        .height(Length::Fixed(GPU_ROW_ICON_BUTTON_SIZE));
    if state.can_remove {
        remove = remove.on_press(Message::KonaBess(KonaBessMsg::KonaBessRemoveLevel(
            group_position,
            level_position,
        )));
    }
    actions = actions
        .push(Space::new().width(Length::Fill))
        .push(row_action_tooltip(remove, app.t("konabess_remove_level")));
    container(actions)
        .padding([4.0, 5.0])
        .width(Length::Fixed(GPU_ACTION_COLUMN_WIDTH))
        .height(Length::Fixed(row_height))
        .align_y(iced::alignment::Vertical::Center)
        .style(table_border_style(false))
        .into()
}

fn row_action_tooltip<'a>(
    content: impl Into<Element<'a, Message>>,
    tip: &str,
) -> Element<'a, Message> {
    widget::tooltip(
        content,
        container(text(tip.to_string()).size(11.0))
            .padding([6.0, 10.0])
            .style(|theme: &Theme| theme::tooltip_style(theme, theme::shape::SM)),
        widget::tooltip::Position::Top,
    )
    .gap(6.0)
    .into()
}

/// Every bus and other property of one level, edited with the same inputs,
/// validation and messages the table columns used. It wraps inside the
/// table width so it never brings back the horizontal scrollbar.
fn row_detail_view<'a>(
    detail_names: &[&str],
    group_position: usize,
    level_position: usize,
    level: &'a ltbox_patch::konabess::GpuLevel,
    table_width: f32,
    app: &'a App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
) -> Element<'a, Message> {
    let inner_width = table_width - 2.0 * GPU_DETAIL_PADDING - 2.0;
    let mut items = row![].spacing(16.0);
    for name in detail_names {
        let Some((property_position, property)) = level
            .properties
            .iter()
            .enumerate()
            .find(|(_, property)| property.name == *name)
        else {
            continue;
        };
        let cell_width = if name.starts_with("qcom,bus-") {
            GPU_BUS_INPUT_WIDTH
        } else if matches!(*name, "qcom,level" | "qcom,cx-level") {
            GPU_VOTE_PICKER_WIDTH
        } else {
            GPU_DETAIL_CELL_WIDTH
        };
        let cells = property.cells.len().max(1) as f32;
        let available = (cells * cell_width + (cells - 1.0) * 6.0).min(inner_width);
        let inputs = property_inputs(
            property,
            |cell| GpuCellKey::level(group_position, level_position, property_position, cell),
            available,
            app,
            validation,
        );
        items = items.push(
            column![
                text(property_label(name))
                    .size(theme::text_size::LABEL_SMALL)
                    .font(theme::mono_font())
                    .style(muted_style),
                inputs.wrap().vertical_spacing(4.0),
            ]
            .spacing(3.0),
        );
    }
    container(items.wrap().vertical_spacing(8.0))
        .padding([8.0, GPU_DETAIL_PADDING])
        .width(Length::Fixed(table_width))
        .style(table_border_style(false))
        .into()
}

fn format_frequency_mhz(frequency_hz: u32) -> String {
    const HZ_PER_MHZ: u32 = 1_000_000;
    let whole = frequency_hz / HZ_PER_MHZ;
    let remainder = frequency_hz % HZ_PER_MHZ;
    if remainder == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{remainder:06}")
            .trim_end_matches('0')
            .to_string()
    }
}

fn table_cell(
    value: String,
    header: bool,
    width: f32,
    row_height: f32,
) -> Element<'static, Message> {
    container(
        text(value)
            .size(if header { 11.0 } else { 12.0 })
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
    )
    .padding([7.0, 9.0])
    .width(Length::Fixed(width))
    .height(Length::Fixed(if header {
        GPU_TABLE_HEADER_HEIGHT
    } else {
        row_height
    }))
    .align_y(iced::alignment::Vertical::Center)
    .style(table_border_style(header))
    .into()
}

fn table_border_style(header: bool) -> impl Fn(&Theme) -> container::Style {
    move |theme: &Theme| {
        let palette = pal_of(theme);
        container::Style {
            background: header.then(|| palette.surface_container_high.into()),
            border: iced::Border {
                color: palette.outline_variant,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        }
    }
}

fn property_inputs<'a>(
    property: &ltbox_patch::konabess::GpuProperty,
    key_for_cell: impl Fn(usize) -> GpuCellKey,
    available_width: f32,
    app: &'a App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
) -> iced::widget::Row<'a, Message> {
    let mut inputs = row![].spacing(6.0);
    let gaps = property.cells.len().saturating_sub(1) as f32 * 6.0;
    let field_width = ((available_width - gaps) / property.cells.len().max(1) as f32).max(52.0);
    for (cell_position, committed) in property.cells.iter().copied().enumerate() {
        let key = key_for_cell(cell_position);
        let value = app.konabess.cell_text(key, committed, &property.name);
        if gpu_property_editability(GpuPropertyLocation::Level, &property.name)
            == GpuPropertyEditability::ReadOnly
        {
            inputs = inputs.push(derived_value_cell_with_width(value, field_width));
            continue;
        }
        let (hard_error, warning) = cell_validation_state(app, validation, key);
        if matches!(property.name.as_str(), "qcom,level" | "qcom,cx-level")
            && let Some(chip) = app.konabess.selected_chip()
            && let Some(options) = regulator_vote_choices(chip, committed)
        {
            let selected = RegulatorVoteChoice::new(chip, committed);
            let keyboard_options = options.clone();
            let picker = widget::pick_list(options, Some(selected.clone()), move |choice| {
                Message::KonaBess(KonaBessMsg::KonaBessCellChanged(
                    key,
                    choice.vote.to_string(),
                ))
            })
            .text_size(12.0)
            .padding([7.0, 8.0])
            .style(move |theme: &Theme, status| {
                gpu_picker_style(theme, status, hard_error, warning)
            })
            .menu_style(m3_pick_list_menu_style)
            .width(Length::Fixed(field_width));
            inputs = inputs.push(focus_button::cycle(
                picker,
                format!("gpu-vote-{key:?}"),
                &keyboard_options,
                &selected,
                |choice| {
                    Message::KonaBess(KonaBessMsg::KonaBessCellChanged(
                        key,
                        choice.vote.to_string(),
                    ))
                },
            ));
            continue;
        }
        inputs = inputs.push(gpu_text_input(value, key, field_width, hard_error, warning));
    }
    inputs
}

fn cell_validation_state(
    app: &App,
    validation: &ltbox_patch::konabess::GpuTableValidation,
    key: GpuCellKey,
) -> (bool, bool) {
    app.konabess.cell_finding(validation, key)
}

fn gpu_picker_style(
    theme: &Theme,
    status: widget::pick_list::Status,
    hard_error: bool,
    warning: bool,
) -> widget::pick_list::Style {
    let mut style = m3_pick_list_style(theme, status);
    if hard_error {
        style.border.color = pal_of(theme).error;
        style.border.width = 2.0;
    } else if warning {
        style.border.color = pal_of(theme).warning;
        style.border.width = 2.0;
    }
    style
}

fn gpu_text_input<'a>(
    value: String,
    key: GpuCellKey,
    width: f32,
    hard_error: bool,
    warning: bool,
) -> Element<'a, Message> {
    widget::text_input("", &value)
        .on_input(move |text| Message::KonaBess(KonaBessMsg::KonaBessCellChanged(key, text)))
        .padding([7.0, 8.0])
        .size(12.0)
        .font(theme::mono_font())
        .width(Length::Fixed(width))
        .style(move |theme: &Theme, status| {
            let mut style = m3_text_input_style(theme, status);
            if hard_error {
                style.border.color = pal_of(theme).error;
                style.border.width = 2.0;
            } else if warning {
                let palette = pal_of(theme);
                style.background = palette.warning_container.into();
                style.value = palette.on_warning_container;
                style.placeholder = theme::with_alpha(palette.on_warning_container, 0.62);
                style.selection = theme::with_alpha(palette.warning, 0.30);
                style.border.color = palette.warning;
                style.border.width = 2.0;
            }
            style
        })
        .into()
}

fn derived_value_cell_with_width(value: String, width: f32) -> Element<'static, Message> {
    container(text(value).size(12.0))
        .padding([7.0, 8.0])
        .width(Length::Fixed(width))
        .style(derived_value_style)
        .into()
}

fn derived_value_style(theme: &Theme) -> container::Style {
    let palette = pal_of(theme);
    container::Style {
        background: Some(palette.surface_container_high.into()),
        text_color: Some(palette.on_surface_variant),
        border: iced::Border {
            color: palette.outline_variant,
            width: 1.0,
            radius: theme::shape::XS.into(),
        },
        ..Default::default()
    }
}

fn derived_table_cell_style(theme: &Theme) -> container::Style {
    let palette = pal_of(theme);
    container::Style {
        background: Some(palette.surface_container_high.into()),
        text_color: Some(palette.on_surface_variant),
        border: iced::Border {
            color: palette.outline_variant,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

fn group_heading_text_style(theme: &Theme, warning: bool) -> iced::widget::text::Style {
    if warning {
        warning_container_text_style(theme)
    } else {
        iced::widget::text::Style {
            color: Some(pal_of(theme).on_secondary_container),
        }
    }
}

fn group_heading_style(theme: &Theme, warning: bool) -> container::Style {
    let palette = pal_of(theme);
    let (background, foreground, border) = if warning {
        (
            palette.warning_container,
            palette.on_warning_container,
            palette.warning,
        )
    } else {
        (
            palette.secondary_container,
            palette.on_secondary_container,
            palette.secondary_container,
        )
    };
    container::Style {
        background: Some(background.into()),
        text_color: Some(foreground),
        border: iced::Border {
            color: border,
            width: 1.0,
            radius: theme::shape::SM.into(),
        },
        ..Default::default()
    }
}

fn comparison_note_style(theme: &Theme) -> container::Style {
    let palette = pal_of(theme);
    container::Style {
        background: Some(palette.warning_container.into()),
        text_color: Some(palette.on_warning_container),
        border: iced::Border {
            color: palette.warning,
            width: 1.0,
            radius: theme::shape::FULL.into(),
        },
        ..Default::default()
    }
}

fn property_label(name: &str) -> String {
    name.strip_prefix("qcom,").unwrap_or(name).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RegulatorVoteChoice {
    vote: u32,
    name: Option<&'static str>,
}

impl RegulatorVoteChoice {
    fn new(chip: &str, vote: u32) -> Self {
        Self {
            vote,
            name: ltbox_patch::konabess::regulator_level_name(chip, vote),
        }
    }
}

impl std::fmt::Display for RegulatorVoteChoice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.name {
            Some(name) => name.fmt(formatter),
            None => self.vote.fmt(formatter),
        }
    }
}

fn regulator_vote_choices(chip: &str, current: u32) -> Option<Vec<RegulatorVoteChoice>> {
    let votes = ltbox_patch::konabess::regulator_level_votes(chip)?;
    let mut choices = votes
        .iter()
        .copied()
        .map(|vote| RegulatorVoteChoice::new(chip, vote))
        .collect::<Vec<_>>();
    if !votes.contains(&current) {
        choices.push(RegulatorVoteChoice::new(chip, current));
    }
    Some(choices)
}

fn finding_panel(
    issues: &[ltbox_patch::konabess::GpuTableIssue],
    warning: bool,
    app: &App,
) -> Element<'static, Message> {
    let count = finding_count(issues);
    let (severity, icon_glyph, title) = if warning {
        (
            BannerSeverity::Warning,
            icon::banner_warning(),
            tr_args!("konabess_warning_summary", count = count.to_string()),
        )
    } else {
        (
            BannerSeverity::Error,
            icon::banner_error(),
            tr_args!("konabess_error_summary", count = count.to_string()),
        )
    };
    // The advisory panel only renders once its chip is expanded, so it lists
    // every finding with its path, like the hard-error panel.
    let mut details = column![].spacing(3.0);
    for issue in issues {
        details = details.push(
            text(localized_issue(issue, warning, app))
                .size(theme::text_size::BODY_MEDIUM)
                .line_height(iced::widget::text::LineHeight::Absolute(20.0.into()))
                .style(if warning {
                    warning_container_text_style
                } else {
                    error_container_text_style
                }),
        );
    }
    app.message_banner(severity, icon_glyph, title, details)
}

const fn finding_count(issues: &[ltbox_patch::konabess::GpuTableIssue]) -> usize {
    issues.len()
}

fn issue_belongs_to_group(issue: &ltbox_patch::konabess::GpuTableIssue, group_id: u32) -> bool {
    let group_path = format!("group {group_id}");
    issue.path == group_path
        || issue
            .path
            .strip_prefix(&group_path)
            .is_some_and(|suffix| suffix.starts_with(" / "))
}

fn localized_issue(
    issue: &ltbox_patch::konabess::GpuTableIssue,
    warning: bool,
    app: &App,
) -> String {
    let detail_key = if !warning {
        if issue
            .message
            .contains("cell input is not a parseable u32 value")
        {
            "konabess_error_invalid_cell"
        } else if issue
            .message
            .contains("required property must contain exactly one u32 cell")
        {
            "konabess_error_missing_required"
        } else if issue
            .message
            .contains("property must contain exactly one u32 cell")
        {
            "konabess_error_single_value"
        } else {
            // Includes an empty multi-cell property ("at least one u32 cell").
            "konabess_error_table_structure"
        }
    } else if issue.message.contains("outside the observed stock range") {
        "konabess_warning_outside_stock"
    } else if issue.message.contains("not strictly descending") {
        "konabess_warning_frequency_order"
    } else if issue.message.contains("was deleted") {
        "konabess_warning_retargeted"
    } else if issue.message.contains("first match wins") {
        "konabess_warning_duplicate_frequency"
    } else if issue.message.contains("unknown export field") {
        "konabess_warning_unknown_export_field"
    } else {
        "konabess_warning_other"
    };
    format!("{}: {}", issue.path, app.t(detail_key))
}

const fn konabess_nav_visible(step: KonaBessStep) -> bool {
    !matches!(step, KonaBessStep::Apply)
}

fn target_note_style(
    theme: &Theme,
    is_selected: bool,
    is_likely: bool,
) -> iced::widget::text::Style {
    if is_selected {
        iced::widget::text::Style {
            color: Some(pal_of(theme).on_primary_container),
        }
    } else if is_likely {
        iced::widget::text::Style {
            color: Some(pal_of(theme).secondary),
        }
    } else {
        muted_style(theme)
    }
}

fn target_shape_style(
    theme: &Theme,
    is_selected: bool,
    is_likely: bool,
) -> iced::widget::text::Style {
    if is_selected {
        iced::widget::text::Style {
            color: Some(theme::with_alpha(pal_of(theme).on_primary_container, 0.72)),
        }
    } else if is_likely {
        iced::widget::text::Style {
            color: Some(theme::with_alpha(pal_of(theme).on_surface_variant, 0.78)),
        }
    } else {
        muted_style(theme)
    }
}

fn compact_gpu_shape(shape: Option<&ltbox_patch::konabess::GpuTableShape>, app: &App) -> String {
    let Some(shape) = shape else {
        return app.t("konabess_target_no_table").to_string();
    };
    if shape.groups.is_empty() {
        return app.t("konabess_target_no_table").to_string();
    }
    shape
        .groups
        .iter()
        .map(|group| format!("G{}×{}", group.id, group.level_count))
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltbox_patch::konabess::{
        GpuGroup, GpuLevel, GpuProperty, GpuTable, GpuTableIssue, VendorBootDtbInfo,
    };

    fn comparison_level(id: u32, frequency: u32, vote: u32) -> GpuLevel {
        GpuLevel {
            id,
            properties: vec![
                GpuProperty {
                    name: "reg".into(),
                    cells: vec![id],
                },
                GpuProperty {
                    name: "qcom,gpu-freq".into(),
                    cells: vec![frequency],
                },
                GpuProperty {
                    name: "qcom,level".into(),
                    cells: vec![vote],
                },
            ],
        }
    }

    fn comparison_group(id: u32, levels: Vec<GpuLevel>) -> GpuGroup {
        GpuGroup {
            id,
            header_properties: vec![],
            levels,
        }
    }

    #[test]
    fn wizard_nav_is_present_before_exec_and_hidden_during_exec() {
        for step in [
            KonaBessStep::Loader,
            KonaBessStep::Table,
            KonaBessStep::Confirm,
        ] {
            assert!(konabess_nav_visible(step));
        }
        assert!(!konabess_nav_visible(KonaBessStep::Apply));
    }

    #[test]
    fn selected_target_sub_lines_use_on_primary_colors() {
        let theme = Theme::Light;
        let palette = pal_of(&theme);

        assert_eq!(
            target_note_style(&theme, true, false).color,
            Some(palette.on_primary_container)
        );
        assert_eq!(
            target_shape_style(&theme, true, false).color,
            Some(theme::with_alpha(palette.on_primary_container, 0.72))
        );
        assert_eq!(
            target_note_style(&theme, false, false).color,
            muted_style(&theme).color
        );
        assert_eq!(
            target_shape_style(&theme, false, false).color,
            muted_style(&theme).color
        );
        assert_eq!(
            target_note_style(&theme, false, true).color,
            Some(palette.secondary)
        );
        assert_eq!(
            target_shape_style(&theme, false, true).color,
            Some(theme::with_alpha(palette.on_surface_variant, 0.78))
        );
    }

    #[test]
    fn advisory_count_includes_cell_and_group_only_findings() {
        let findings = vec![
            GpuTableIssue {
                path: "group 0 / level 0 / qcom,gpu-freq".into(),
                message: "outside the observed stock range".into(),
            },
            GpuTableIssue {
                path: "group 0".into(),
                message: "frequencies are not strictly descending".into(),
            },
            GpuTableIssue {
                path: "group 0 / qcom,initial-pwrlevel".into(),
                message: "target frequency was deleted".into(),
            },
        ];

        assert_eq!(finding_count(&findings), 3);
        assert!(
            findings
                .iter()
                .all(|finding| issue_belongs_to_group(finding, 0))
        );
        assert!(!issue_belongs_to_group(&findings[0], 1));
    }

    #[test]
    fn msm_id_label_shows_id_revision_pairs() {
        assert_eq!(super::msm_id_label(&[]), None);
        assert_eq!(
            super::msm_id_label(&[0x2b8, 0x20000]).as_deref(),
            Some("0x2b8/0x20000")
        );
        assert_eq!(
            super::msm_id_label(&[0x286, 0x20000, 0x2be, 0x20000]).as_deref(),
            Some("0x286/0x20000, 0x2be/0x20000")
        );
        assert_eq!(
            super::msm_id_label(&[0x2b8, 0x20000, 0x8]).as_deref(),
            Some("0x2b8 0x20000 0x8")
        );
        assert_eq!(
            super::msm_id_label(&[1, 2, 3, 4, 5, 6]).as_deref(),
            Some("0x1 0x2 0x3 0x4 0x5 0x6")
        );
    }

    #[test]
    fn target_label_contains_only_the_dtb_index() {
        let target = VendorBootDtbInfo {
            index: 6,
            model: Some("Qualcomm Technologies, Inc. SunP v2 Alt. Thermal Profile SoC".into()),
            chip: Some("sun".into()),
            msm_id: Vec::new(),
            gpu_shape: None,
            table: None,
        };

        assert_eq!(target_label(&target), "#6");
    }

    #[test]
    fn structural_labels_strip_only_the_qcom_prefix() {
        assert_eq!(property_label("qcom,speed-bin"), "speed-bin");
        assert_eq!(property_label("qcom,initial-pwrlevel"), "initial-pwrlevel");
        assert_eq!(property_label("reg"), "reg");
        assert_eq!(property_label("#size-cells"), "#size-cells");
    }

    #[test]
    fn regulator_picker_uses_names_while_unknown_values_remain_editable() {
        let choices = regulator_vote_choices("sun", 51).expect("sun has an upstream mapping");
        assert!(choices.iter().any(|choice| choice.to_string() == "NOM"));
        assert!(choices.iter().any(|choice| choice.to_string() == "51"));
    }

    #[test]
    fn stock_comparison_uses_row_index_only_when_bin_level_counts_match() {
        let stock = GpuTable {
            groups: vec![
                comparison_group(
                    0,
                    vec![
                        comparison_level(0, 900_000_000, 448),
                        comparison_level(1, 800_000_000, 452),
                    ],
                ),
                comparison_group(
                    1,
                    vec![
                        comparison_level(0, 700_000_000, 432),
                        comparison_level(1, 600_000_000, 416),
                    ],
                ),
            ],
        };
        let edited = GpuTable {
            groups: vec![
                comparison_group(
                    0,
                    vec![
                        comparison_level(0, 900_000_000, 432),
                        comparison_level(1, 825_000_000, 452),
                    ],
                ),
                comparison_group(1, vec![comparison_level(0, 750_000_000, 384)]),
            ],
        };

        assert!(comparable_stock_group(&edited.groups[0], &stock).is_some());
        assert!(comparable_stock_group(&edited.groups[1], &stock).is_none());
        assert_eq!(voltage_delta("sun", 432, 448), Some(VoltageDelta::Down(1)));
        assert_eq!(voltage_delta("sun", 452, 432), Some(VoltageDelta::Up(2)));
        assert_eq!(voltage_delta("sun", 452, 452), Some(VoltageDelta::Stock));
        assert_eq!(
            gpu_comparison_summary(&edited, &stock, "sun"),
            GpuComparisonSummary {
                stock_max_vote: Some(452),
                undervolted_levels: 1,
                frequency_changes_by_bin: vec![(0, 1)],
                has_non_comparable_bin: true,
            }
        );
    }

    #[test]
    fn table_columns_follow_first_source_occurrence_across_heterogeneous_rows() {
        let group = GpuGroup {
            id: 0,
            header_properties: vec![],
            levels: vec![
                GpuLevel {
                    id: 0,
                    properties: vec![
                        GpuProperty {
                            name: "reg".into(),
                            cells: vec![0],
                        },
                        GpuProperty {
                            name: "qcom,gpu-freq".into(),
                            cells: vec![900_000_000],
                        },
                    ],
                },
                GpuLevel {
                    id: 1,
                    properties: vec![
                        GpuProperty {
                            name: "reg".into(),
                            cells: vec![1],
                        },
                        GpuProperty {
                            name: "qcom,acd-level".into(),
                            cells: vec![2],
                        },
                    ],
                },
            ],
        };

        assert_eq!(
            ordered_property_names(&group),
            ["reg", "qcom,gpu-freq", "qcom,acd-level"]
        );
    }

    #[test]
    fn loader_block_reason_reports_blocked_adb_states() {
        let mut app = App::default();
        app.konabess.step = KonaBessStep::Loader;

        for (conn, expected_key) in [
            (ConnectionStatus::None, "err_no_device_connected"),
            (
                ConnectionStatus::AdbUnauthorized,
                "start_blocked_adb_unauthorized",
            ),
            (
                ConnectionStatus::AdbServerBlocking,
                "start_blocked_adb_server",
            ),
            (ConnectionStatus::AdbSideload, "start_blocked_adb_sideload"),
        ] {
            app.device.connection = conn;
            assert_eq!(
                app.konabess_nav_block_reason().as_deref(),
                Some(app.t(expected_key)),
                "unexpected block reason for {conn:?}"
            );
        }

        app.device.connection = ConnectionStatus::Adb;
        assert_eq!(app.konabess_nav_block_reason(), None);
    }

    #[test]
    fn localized_hard_errors_distinguish_cell_and_structural_causes() {
        let app = App::default();
        let cases = [
            (
                "group 0 / level 0 / qcom,gpu-freq[0]",
                "cell input is not a parseable u32 value",
                "konabess_error_invalid_cell",
            ),
            (
                "group 0 / level 0 / qcom,gpu-freq",
                "required property must contain exactly one u32 cell",
                "konabess_error_missing_required",
            ),
            (
                "group 0 / level 0 / qcom,level",
                "required property must contain exactly one u32 cell",
                "konabess_error_missing_required",
            ),
            (
                "group 0 / qcom,initial-pwrlevel",
                "property must contain exactly one u32 cell",
                "konabess_error_single_value",
            ),
            (
                "group 0",
                "GPU group must contain at least one level",
                "konabess_error_table_structure",
            ),
        ];

        for (path, message, expected_key) in cases {
            let issue = GpuTableIssue {
                path: path.into(),
                message: message.into(),
            };
            assert_eq!(
                localized_issue(&issue, false, &app),
                format!("{path}: {}", app.t(expected_key))
            );
        }
    }
}
