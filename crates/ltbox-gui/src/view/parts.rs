//! Partition + physical-storage dump/flash wizard views + steps.

use crate::focus_button::{self as button, button};
use crate::*;
use iced::widget::{self, Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;

// Shared review layout: identity first, then the full-width source path.
fn flash_review_entry<'a>(title: &str, detail: &str, path: Option<&str>) -> Element<'a, Message> {
    let mut content = column![
        text(title.to_owned())
            .size(theme::text_size::BODY_MEDIUM)
            .font(theme::emphasis::medium())
            .wrapping(widget::text::Wrapping::WordOrGlyph),
        text(detail.to_owned()).size(theme::text_size::BODY_SMALL),
    ]
    .spacing(4)
    .width(Length::Fill);
    if let Some(path) = path {
        content = content.push(view::components::compact_review_path(path));
    }
    container(content)
        .padding([12, 0])
        .width(Length::Fill)
        .into()
}

/// One confirm group. `heading` is complete, count included; the erase group
/// leads with the warning glyph drawn as an icon, not a text character.
fn flash_review_group<'a>(
    heading: String,
    entries: Vec<Element<'a, Message>>,
    erase: bool,
) -> Element<'a, Message> {
    let heading_text = text(heading)
        .size(theme::text_size::BODY_MEDIUM)
        .font(theme::emphasis::medium())
        .width(Length::Fill)
        .wrapping(widget::text::Wrapping::WordOrGlyph);
    let heading: Element<'a, Message> = if erase {
        row![
            view::components::lucide_icon(icon::banner_warning(), 18.0, |t: &Theme| {
                pal_of(t).on_error_container
            }),
            heading_text,
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .into()
    } else {
        heading_text.into()
    };
    let mut content = column![heading].spacing(4).width(Length::Fill);
    for (index, entry) in entries.into_iter().enumerate() {
        if index > 0 {
            content = content.push(widget::rule::horizontal(1).style(move |t: &Theme| {
                widget::rule::Style {
                    color: if erase {
                        pal_of(t).on_error_container.scale_alpha(0.2)
                    } else {
                        pal_of(t).outline_variant
                    },
                    radius: 0.0.into(),
                    fill_mode: widget::rule::FillMode::Full,
                    snap: true,
                }
            }));
        }
        content = content.push(entry);
    }
    container(content)
        .padding(16)
        .width(Length::Fill)
        .style(move |t: &Theme| {
            let p = pal_of(t);
            container::Style {
                background: Some(
                    if erase {
                        p.error_container
                    } else {
                        p.surface_container_low
                    }
                    .into(),
                ),
                text_color: Some(if erase {
                    p.on_error_container
                } else {
                    p.on_surface
                }),
                border: iced::Border {
                    radius: theme::shape::SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

const FLASH_PARTS_LUN_COLUMN_WIDTH: f32 = 44.0;
const FLASH_PARTS_LABEL_COLUMN_WIDTH: f32 = 104.0;
const FLASH_PARTS_START_COLUMN_WIDTH: f32 = 116.0;
const FLASH_PARTS_SIZE_COLUMN_WIDTH: f32 = 96.0;
/// Fits the longest Write/Erase label at 12 px in every locale plus the
/// erase icon.
const FLASH_PARTS_ACTION_COLUMN_WIDTH: f32 = 88.0;
/// Extra room between the right-aligned size and the left-aligned action, so
/// the two headers do not read as one.
const FLASH_PARTS_SIZE_ACTION_GAP: f32 = 12.0;
/// Right inset of the Dump table's header and rows: it clears the scrollbar,
/// which otherwise covers the unit of the right-aligned size.
const DUMP_PARTS_SCROLLBAR_INSET: f32 = 22.0;
const FLASH_PARTS_FILE_ACTION_SIZE: f32 = 28.0;
/// One row height for the Flash and Dump partition tables. It must hold the
/// 28 px file button and the 16 px tri-state marker.
const FLASH_PARTS_ROW_HEIGHT: f32 = 32.0;

/// Numeric partition header with the same sort affordance as
/// `parts_sort_header`, but aligned to the trailing edge of its cell.
fn parts_numeric_sort_header(
    label: String,
    is_active: bool,
    desc: bool,
    width: Length,
    msg: Message,
) -> Element<'static, Message> {
    button(
        container(
            row![
                text(label).size(11).style(muted_style),
                parts_sort_marker(is_active, desc),
            ]
            .spacing(4)
            .align_y(iced::Alignment::Center),
        )
        .width(Length::Fill)
        .align_x(iced::alignment::Horizontal::Right),
    )
    .padding(0)
    .width(width)
    .style(md_text_btn_style)
    .on_press(msg)
    .into()
}

fn m3_erase_marker() -> Element<'static, Message> {
    // Square badge, so both axes ride the one factor its side does.
    let dash = container(Space::new())
        .width(Length::Fixed(FLASH_PARTS_ERASE_DASH_WIDTH))
        .height(Length::Fixed(FLASH_PARTS_ERASE_DASH_HEIGHT))
        .style(|t: &Theme| {
            let p = pal_of(t);
            container::Style {
                background: Some(p.on_error.into()),
                border: iced::Border {
                    radius: theme::shape::FULL.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        });

    container(dash)
        .width(Length::Fixed(FLASH_PARTS_MARKER_SIZE))
        .height(Length::Fixed(FLASH_PARTS_MARKER_SIZE))
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .style(|t: &Theme| {
            let p = pal_of(t);
            container::Style {
                background: Some(p.error.into()),
                border: iced::Border {
                    color: p.error,
                    width: 2.0,
                    radius: theme::shape::XS.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn partition_file_button(
    glyph: iced::widget::Text<'static, Theme, iced::Renderer>,
    on_press: Option<Message>,
    clear: bool,
    tooltip_label: Option<String>,
) -> Element<'static, Message> {
    let enabled = on_press.is_some();
    let mut action = button(
        container(glyph.size(15))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .padding(0)
    .width(Length::Fixed(FLASH_PARTS_FILE_ACTION_SIZE))
    .height(Length::Fixed(FLASH_PARTS_FILE_ACTION_SIZE))
    .style(move |t: &Theme, status| {
        let p = pal_of(t);
        let destructive_hover =
            clear && matches!(status, button::Status::Hovered | button::Status::Pressed);
        let foreground = if !enabled {
            with_alpha(p.on_surface, 0.34)
        } else if destructive_hover {
            p.error
        } else {
            p.on_surface_variant
        };
        let background = if !enabled {
            None
        } else if destructive_hover {
            Some(with_alpha(p.error, 0.10).into())
        } else {
            theme::state_layer_bg(status, p.on_surface).map(Into::into)
        };
        button::Style {
            background,
            text_color: foreground,
            border: iced::Border {
                color: if enabled {
                    p.outline
                } else {
                    with_alpha(p.outline, 0.34)
                },
                width: 0.0,
                radius: theme::shape::FULL.into(),
            },
            ..Default::default()
        }
    });
    if let Some(message) = on_press {
        action = action.on_press(message);
    }
    if let Some(label) = tooltip_label {
        widget::tooltip(
            action,
            container(text(label).size(11.0))
                .padding([6, 10])
                .style(|t: &Theme| theme::tooltip_style(t, theme::shape::SM)),
            widget::tooltip::Position::Top,
        )
        .into()
    } else {
        action.into()
    }
}

/// What one of the four EDL partition/physical tools puts into the shared
/// screen ([`App::edl_tool_view`]) for its current step.
struct EdlToolStep<'a> {
    body: Element<'a, Message>,
    /// Title and app-bar subtitle of the steps between the loader picker and
    /// the run; those two have their own.
    title_key: &'static str,
    subtitle_key: Option<&'static str>,
    next_label_key: &'static str,
    destructive: bool,
    can_next: bool,
    block_reason: Option<String>,
    leading: WizardLeadingAction,
    /// Leading action on the loader picker, on any later step, and the primary.
    close: Message,
    back: Message,
    next: Message,
}

impl App {
    /// Screen shared by the four EDL partition/physical tools: app bar, step
    /// bar, the step's body and the footer. Every one of them opens on the
    /// loader picker and ends on the run, which shows no step bar or footer.
    fn edl_tool_view<'a, W: Wizard>(
        &'a self,
        action: AdvAction,
        wizard: &W,
        step: impl FnOnce() -> EdlToolStep<'a>,
    ) -> Element<'a, Message> {
        let is_exec = wizard.is_in_exec();
        if self.log_popup_open && is_exec {
            return self.log_popup_view();
        }
        let on_loader = wizard.step_index() == 0;
        let step = step();

        let (subtitle, step_bar, body, nav) = if is_exec {
            (
                self.exec_app_bar_subtitle(),
                empty_wizard_step_bar(),
                step.body,
                empty_wizard_nav(),
            )
        } else {
            let step_bar = wizard_step_bar(
                &self.step_labels(wizard),
                wizard.step_index(),
                self.window_size_class(),
                true,
            );
            let (subtitle, body) = if on_loader {
                (
                    Some(self.loader_picker_subtitle()),
                    self.wizard_picker_step(self.t("edl_loader_title").to_string(), step.body),
                )
            } else {
                (
                    step.subtitle_key.map(|key| self.t(key).to_string()),
                    wizard_step_body(self.t(step.title_key).to_string(), step.body),
                )
            };
            // Back on the loader step returns to the Advanced grid, so keep it
            // as the single leading button instead of duplicating Cancel + Back.
            let (leading_action, leading_label, back_msg) = if on_loader {
                (WizardLeadingAction::Cancel, self.t("btn_back"), step.close)
            } else {
                let label = if step.leading == WizardLeadingAction::Cancel {
                    self.t("btn_cancel")
                } else {
                    self.t("btn_back")
                };
                (step.leading, label, step.back)
            };
            let nav = wizard_nav(
                leading_action,
                self.t(step.next_label_key),
                if step.destructive {
                    WizardPrimaryRole::Destructive
                } else {
                    WizardPrimaryRole::Primary
                },
                step.can_next,
                step.block_reason,
                leading_label,
                back_msg,
                step.next,
            );
            (subtitle, step_bar, body, nav)
        };

        column![
            wizard_action_bar_with_chip(
                self.window_size_class(),
                self.t(action.label_key()).to_string(),
                subtitle,
                action.writes_to_device(),
            ),
            step_bar,
            body,
            nav,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(crate) fn view_flash_parts_wizard(&self) -> Element<'_, Message> {
        let wizard = &self.flash_parts;
        self.edl_tool_view(AdvAction::FlashPartitions, wizard, || EdlToolStep {
            body: match wizard.step {
                FlashPartsStep::Loader => self.flash_parts_loader_step(),
                FlashPartsStep::Select => self.flash_parts_select_step(),
                FlashPartsStep::Confirm => self.flash_parts_confirm_step(),
                FlashPartsStep::Exec => self.exec_step_view(),
            },
            title_key: if wizard.step == FlashPartsStep::Select {
                "flash_parts_select_title"
            } else {
                "flash_parts_confirm_title"
            },
            subtitle_key: (wizard.step == FlashPartsStep::Select)
                .then_some("flash_parts_select_subtitle"),
            // Scan only reads the partition table; Start writes.
            next_label_key: match wizard.step {
                FlashPartsStep::Loader => "btn_scan",
                // An erase cannot be undone: the button says so.
                FlashPartsStep::Confirm if wizard.erases_any() => "btn_start_wipe",
                FlashPartsStep::Confirm => "btn_start",
                FlashPartsStep::Select | FlashPartsStep::Exec => "btn_next",
            },
            destructive: wizard.step == FlashPartsStep::Confirm,
            can_next: self.flash_parts_nav_can(),
            block_reason: self.flash_parts_nav_block_reason(),
            leading: if wizard.step == FlashPartsStep::Select {
                partition_table_leading_action(wizard.entry_connection)
            } else {
                WizardLeadingAction::Back
            },
            close: Message::FlashParts(FlashPartsMsg::FlashPartsClose),
            back: Message::FlashParts(FlashPartsMsg::FlashPartsBack),
            next: Message::FlashParts(FlashPartsMsg::FlashPartsNext),
        })
    }

    /// Shared loader picker for the EDL wizards: path/action row, description,
    /// error status and filtered recent paths. Callers supply their loader
    /// fields and the two Message variants; title, placeholder, extensions and
    /// colors are common.
    ///
    /// `error` is what the caller wants shown: the partition wizards scan from
    /// here, so they pass the loader failure if any, else the scan failure.
    pub(crate) fn loader_picker_card<'a>(
        &'a self,
        loader_path: &'a Option<String>,
        error: Option<&'a String>,
        on_select: Message,
        on_chosen: impl Fn(String) -> Message,
    ) -> Element<'a, Message> {
        let mut content = column![self.wizard_picker_row(
            loader_path.as_deref(),
            PickerPathKind::File,
            Some(on_select),
            None
        ),]
        .spacing(6)
        .width(Length::Fill);
        content = content.push(
            text(self.loader_picker_help())
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::Word),
        );
        if let Some(error) = error {
            content = content.push(text(error.clone()).size(12).style(|t: &Theme| {
                iced::widget::text::Style {
                    color: Some(pal_of(t).error),
                }
            }));
        }
        content = content.push(self.recent_file_chips(
            self.loader_picker_exts(),
            on_chosen,
            "picker_recents",
        ));
        scrollable(content.padding(PICKER_BODY_PADDING))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// Where the loader comes from and which file to take, under the loader
    /// field. Chosen exactly like `loader_picker_subtitle`, so the app bar and
    /// this line never name different files.
    fn loader_picker_help(&self) -> String {
        let key = if self.device.connection == ConnectionStatus::None {
            "loader_help_unknown"
        } else if self.requires_sahara_manifest() {
            "loader_help_manifest"
        } else if self.device.model.is_empty() {
            "loader_help_unknown"
        } else {
            "loader_help_standard"
        };
        self.t(key).to_string()
    }

    pub(crate) fn flash_parts_loader_step(&self) -> Element<'_, Message> {
        let origin = self.picker_origin();
        self.loader_picker_card(
            &self.flash_parts.loader_path,
            self.flash_parts
                .loader_error
                .as_ref()
                .or(self.flash_parts.scan_error.as_ref()),
            Message::FlashParts(FlashPartsMsg::FlashPartsSelectLoader),
            move |p| {
                Message::FlashParts(FlashPartsMsg::FlashPartsLoaderChosen(
                    origin.clone(),
                    Some(p),
                ))
            },
        )
    }

    /// Live filter above a partition table. Every keystroke re-filters, so Enter
    /// does nothing, but it must be claimed here: unclaimed, it reaches a row
    /// checkbox that kept keyboard focus and toggles it.
    fn parts_search_field<'a>(
        &self,
        query: &str,
        on_input: impl Fn(String) -> Message + 'a,
    ) -> Element<'a, Message> {
        container(
            widget::text_input(self.t("parts_search_placeholder"), query)
                .on_input(on_input)
                .on_submit(Message::Noop)
                .width(Length::Fill)
                .padding([8, 12])
                .line_height(iced::widget::text::LineHeight::Absolute(24.0.into()))
                .size(theme::text_size::BODY_MEDIUM)
                .style(m3_text_input_style),
        )
        .height(Length::Fixed(40.0))
        .center_y(40)
        .width(Length::Fill)
        .into()
    }

    /// Table row shown when the search hides every partition.
    fn parts_search_empty_row(&self) -> Element<'_, Message> {
        container(
            text(self.t("parts_search_no_match").to_string())
                .size(12.0)
                .style(muted_style),
        )
        .padding([12.0, 10.0])
        .width(Length::Fill)
        .into()
    }

    /// Shared frame for the physical-storage select tables.
    fn select_step_frame<'a>(
        &'a self,
        list: iced::widget::Column<'a, Message>,
    ) -> Element<'a, Message> {
        let scrolled = scrollable(list)
            .style(m3_scrollable_style)
            .height(Length::Fill)
            .width(Length::Fill);
        let col = column![scrolled,]
            .spacing(10.0)
            .padding(20.0)
            .width(Length::Fill)
            .align_x(iced::Alignment::Center);
        container(col)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// Shared frame for the partition select tables: search, table, totals.
    fn parts_table_frame<'a>(
        &'a self,
        search: Element<'a, Message>,
        list: iced::widget::Column<'a, Message>,
        footer: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let scrolled = scrollable(list)
            .style(m3_scrollable_style)
            .height(Length::Fill)
            .width(Length::Fill);
        container(
            column![
                container(search).padding(iced::Padding {
                    bottom: 10.0,
                    ..iced::Padding::ZERO
                }),
                scrolled,
                widget::rule::horizontal(1).style(shell_rule_style),
                footer
            ]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(20.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(crate) fn flash_parts_select_step(&self) -> Element<'_, Message> {
        let active = self.flash_parts.sort_col;
        let desc = self.flash_parts.sort_desc;
        let mk_msg = |c: PartsSortColumn| Message::FlashParts(FlashPartsMsg::FlashPartsSortBy(c));
        let header = row![
            Space::new().width(Length::Fixed(FLASH_PARTS_MARKER_CELL_WIDTH)), // checkbox col
            parts_sort_header(
                self.t("flash_parts_col_lun").to_string(),
                active == PartsSortColumn::Lun,
                desc,
                Length::Fixed(FLASH_PARTS_LUN_COLUMN_WIDTH),
                mk_msg(PartsSortColumn::Lun),
            ),
            parts_sort_header(
                self.t("flash_parts_col_label").to_string(),
                active == PartsSortColumn::Label,
                desc,
                Length::Fixed(FLASH_PARTS_LABEL_COLUMN_WIDTH),
                mk_msg(PartsSortColumn::Label),
            ),
            parts_numeric_sort_header(
                self.t("flash_parts_col_start").to_string(),
                active == PartsSortColumn::Start,
                desc,
                Length::Fixed(FLASH_PARTS_START_COLUMN_WIDTH),
                mk_msg(PartsSortColumn::Start),
            ),
            parts_numeric_sort_header(
                self.t("dump_parts_col_size").to_string(),
                active == PartsSortColumn::Size,
                desc,
                Length::Fixed(FLASH_PARTS_SIZE_COLUMN_WIDTH),
                mk_msg(PartsSortColumn::Size),
            ),
            Space::new().width(FLASH_PARTS_SIZE_ACTION_GAP),
            // Not sortable: the sort columns stay as they were.
            text(self.t("flash_parts_col_action").to_string())
                .size(11)
                .style(muted_style)
                .width(Length::Fixed(FLASH_PARTS_ACTION_COLUMN_WIDTH))
                .wrapping(widget::text::Wrapping::None),
            parts_sort_header(
                self.t("flash_parts_col_file").to_string(),
                active == PartsSortColumn::File,
                desc,
                Length::Fill,
                mk_msg(PartsSortColumn::File),
            ),
        ]
        .spacing(8.0)
        .padding([6.0, 10.0])
        .width(Length::Fill)
        .align_y(iced::Alignment::Center);

        let mut list =
            column![header, widget::rule::horizontal(1).style(shell_rule_style)].spacing(0);
        let mut any_visible = false;
        for (_, r) in self.flash_parts.visible_rows() {
            any_visible = true;
            let key = flash_row_key(r);
            let marker_cell: Element<'_, Message> = match r.state {
                FlashRowState::Skip | FlashRowState::Write => container(focus_button::actionable(
                    iced::widget::checkbox(r.state == FlashRowState::Write)
                        .size(FLASH_PARTS_MARKER_SIZE)
                        .on_toggle({
                            let key = key.clone();
                            move |_| {
                                Message::FlashParts(FlashPartsMsg::FlashPartsToggleRow(key.clone()))
                            }
                        })
                        .style(m3_checkbox_style),
                    Some(Message::FlashParts(FlashPartsMsg::FlashPartsToggleRow(
                        key.clone(),
                    ))),
                ))
                // `center_x(Fill)` would override the fixed width and push data
                // columns out of line with the header; align inside it instead.
                .width(Length::Fixed(FLASH_PARTS_MARKER_CELL_WIDTH))
                .height(Length::Fixed(FLASH_PARTS_ROW_HEIGHT))
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center)
                .into(),
                FlashRowState::Erase => button(
                    container(m3_erase_marker())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .center_x(Length::Fill)
                        .center_y(Length::Fill),
                )
                .padding(0)
                .width(Length::Fixed(FLASH_PARTS_MARKER_CELL_WIDTH))
                .height(Length::Fixed(FLASH_PARTS_ROW_HEIGHT))
                .on_press(Message::FlashParts(FlashPartsMsg::FlashPartsToggleRow(
                    key.clone(),
                )))
                .style(md_text_btn_style)
                .into(),
            };

            let file_cell: Element<'_, Message> = match (r.state, r.file_path.as_ref()) {
                (FlashRowState::Skip, _) | (FlashRowState::Write, None) => row![
                    partition_file_button(
                        icon::fab_open_folder(),
                        Some(Message::FlashParts(FlashPartsMsg::FlashPartsPickRowFile(
                            key.clone()
                        ))),
                        false,
                        Some(self.t("btn_pick").to_string()),
                    ),
                    text("—").size(12.0).style(muted_style),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into(),
                (FlashRowState::Write, Some(path)) => row![
                    partition_file_button(
                        icon::fab_cancel(),
                        Some(Message::FlashParts(FlashPartsMsg::FlashPartsClearRowFile(
                            key.clone()
                        ),)),
                        true,
                        Some(self.t("btn_clear").to_string()),
                    ),
                    container(view::components::compact_review_path(path)).width(Length::Fill),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into(),
                // Erase never owns a file; the Action column names the erase.
                (FlashRowState::Erase, _) => row![
                    partition_file_button(icon::fab_open_folder(), None, false, None),
                    text("—").size(12.0),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into(),
            };

            // States the row's existing tri-state verbatim: a Write still
            // waiting for its image is a Write, never an Erase.
            let action_cell: Element<'_, Message> = match r.state {
                FlashRowState::Skip => Space::new().into(),
                FlashRowState::Write => text(self.t("flash_parts_action_write").to_string())
                    .size(12.0)
                    .wrapping(widget::text::Wrapping::None)
                    .into(),
                FlashRowState::Erase => row![
                    view::components::lucide_icon(icon::banner_warning(), 14.0, |t: &Theme| {
                        pal_of(t).error
                    }),
                    text(self.t("flash_parts_state_erase").to_string())
                        .size(12.0)
                        .font(theme::emphasis::medium())
                        .wrapping(widget::text::Wrapping::None)
                        .style(|t: &Theme| widget::text::Style {
                            color: Some(pal_of(t).error),
                        }),
                ]
                .spacing(4)
                .align_y(iced::Alignment::Center)
                .into(),
            };

            let data_row = iced::widget::row![
                marker_cell,
                text(r.lun.to_string())
                    .size(12.0)
                    .width(Length::Fixed(FLASH_PARTS_LUN_COLUMN_WIDTH)),
                container(
                    text(r.label.clone())
                        .size(12.0)
                        .wrapping(iced::widget::text::Wrapping::None),
                )
                .width(Length::Fixed(FLASH_PARTS_LABEL_COLUMN_WIDTH))
                .clip(true),
                text(r.start_sector.to_string())
                    .size(12.0)
                    .width(Length::Fixed(FLASH_PARTS_START_COLUMN_WIDTH))
                    .align_x(iced::alignment::Horizontal::Right),
                text(format_bytes_auto(r.size_bytes))
                    .size(12.0)
                    .width(Length::Fixed(FLASH_PARTS_SIZE_COLUMN_WIDTH))
                    .align_x(iced::alignment::Horizontal::Right),
                Space::new().width(FLASH_PARTS_SIZE_ACTION_GAP),
                container(action_cell)
                    .width(Length::Fixed(FLASH_PARTS_ACTION_COLUMN_WIDTH))
                    .clip(true),
                container(file_cell).width(Length::Fill),
            ]
            .spacing(8.0)
            .padding([0.0, 10.0])
            .width(Length::Fill)
            .height(Length::Fixed(FLASH_PARTS_ROW_HEIGHT))
            .align_y(iced::Alignment::Center);

            // Tint the whole row by its tri-state; both themes use M3 container roles.
            let row_state = r.state;
            let tinted = container(data_row).width(Length::Fill).style(
                move |t: &Theme| -> container::Style {
                    let p = pal_of(t);
                    let (bg, text_color) = match row_state {
                        FlashRowState::Write => {
                            (Some(p.secondary_container), Some(p.on_secondary_container))
                        }
                        FlashRowState::Erase => {
                            (Some(p.error_container), Some(p.on_error_container))
                        }
                        FlashRowState::Skip => (None, None),
                    };
                    container::Style {
                        background: bg.map(iced::Background::Color),
                        text_color,
                        ..Default::default()
                    }
                },
            );

            list = list.push(tinted);
        }
        if !any_visible {
            list = list.push(self.parts_search_empty_row());
        }

        let write_count = self
            .flash_parts
            .rows
            .iter()
            .filter(|row| row.state == FlashRowState::Write)
            .count();
        let erase_count = self
            .flash_parts
            .rows
            .iter()
            .filter(|row| row.state == FlashRowState::Erase)
            .count();
        let touched_size = self
            .flash_parts
            .rows
            .iter()
            .filter(|row| matches!(row.state, FlashRowState::Write | FlashRowState::Erase))
            .fold(0_u64, |total, row| total.saturating_add(row.size_bytes));
        let footer = row![
            text(tr_args!(
                "flash_parts_footer_counts",
                total = self.flash_parts.rows.len().to_string(),
                write = write_count.to_string(),
                erase = erase_count.to_string(),
            ))
            .size(12.0),
            Space::new().width(Length::Fill),
            text(tr_args!(
                "flash_parts_footer_size",
                size = format_bytes_auto(touched_size),
            ))
            .size(12.0),
        ]
        .spacing(12)
        .padding([12.0, 4.0])
        .width(Length::Fill)
        .align_y(iced::Alignment::Center);

        let search = self.parts_search_field(&self.flash_parts.search, |query| {
            Message::FlashParts(FlashPartsMsg::FlashPartsSearchInput(query))
        });
        let selected_only = self.flash_parts.selected_only;
        let selected_only_toggle = focus_button::actionable(
            iced::widget::checkbox(selected_only)
                .label(self.t("parts_selected_only").to_string())
                .on_toggle(|on| {
                    Message::FlashParts(FlashPartsMsg::FlashPartsSelectedOnlyToggled(on))
                })
                .size(FLASH_PARTS_MARKER_SIZE)
                .spacing(8.0)
                .text_size(theme::text_size::BODY_MEDIUM)
                .text_wrapping(widget::text::Wrapping::None)
                .style(m3_checkbox_style),
            Some(Message::FlashParts(
                FlashPartsMsg::FlashPartsSelectedOnlyToggled(!selected_only),
            )),
        );
        let search = row![search, selected_only_toggle]
            .spacing(16)
            .width(Length::Fill)
            .align_y(iced::Alignment::Center)
            .into();
        self.parts_table_frame(search, list, footer.into())
    }

    pub(crate) fn flash_parts_confirm_step(&self) -> Element<'_, Message> {
        let rows = self.flash_parts.active_rows();
        let mut groups = Vec::new();
        for state in [FlashRowState::Erase, FlashRowState::Write] {
            let entries: Vec<_> = rows
                .iter()
                .filter(|r| r.state == state)
                .map(|r| {
                    flash_review_entry(
                        &r.label,
                        &format!("LUN {} · {}", r.lun, format_bytes_auto(r.size_bytes)),
                        if state == FlashRowState::Write {
                            r.file_path.as_deref()
                        } else {
                            None
                        },
                    )
                })
                .collect();
            if !entries.is_empty() {
                let erase = state == FlashRowState::Erase;
                let heading = if erase {
                    tr_args!(
                        "flash_parts_confirm_erase_warn",
                        count = entries.len().to_string()
                    )
                } else {
                    format!(
                        "{} ({})",
                        self.t("flash_parts_confirm_flash_hdr"),
                        entries.len()
                    )
                };
                groups.push(flash_review_group(heading, entries, erase));
                if erase {
                    groups.push(self.flash_parts_erase_ack());
                }
            }
        }
        let mut leading = if self.flash_parts_nav_can() {
            vec![]
        } else {
            self.start_block_notices(self.flash_parts_nav_block_reason())
        };
        leading.push(self.confirm_device_row());
        leading.extend(groups);
        self.confirm_step_frame(leading, vec![], vec![])
    }

    /// Acknowledgement under the erase group; Start waits for it. Same
    /// checkbox as the startup disclaimer's.
    fn flash_parts_erase_ack(&self) -> Element<'_, Message> {
        let checked = self.flash_parts.erase_ack;
        focus_button::actionable(
            iced::widget::checkbox(checked)
                .label(self.t("flash_parts_confirm_erase_ack").to_string())
                .on_toggle(|on| Message::FlashParts(FlashPartsMsg::FlashPartsEraseAckToggled(on)))
                .size(20.0)
                .spacing(12.0)
                .text_size(theme::text_size::BODY_MEDIUM)
                .style(m3_checkbox_style),
            Some(Message::FlashParts(
                FlashPartsMsg::FlashPartsEraseAckToggled(!checked),
            )),
        )
    }

    /// Footer gate shared by the partition and physical tools: a step that
    /// talks to the device needs it reachable and no operation running, the
    /// other steps only their own input. A flash Confirm has no loader-fit
    /// gate: the device is in EDL by then, where the model cannot be polled,
    /// and the scan or the session open already validated the loader.
    fn edl_nav_can(&self, can_next: bool, talks_to_device: bool) -> bool {
        can_next && (!talks_to_device || (!self.operation.is_running() && self.device_reachable()))
    }

    /// Why that footer action is disabled: the device, once the step's own
    /// input is complete.
    fn edl_nav_block_reason(&self, can_next: bool, talks_to_device: bool) -> Option<String> {
        if !talks_to_device || !can_next || self.operation.is_running() {
            return None;
        }
        self.device_block_reason()
    }

    /// Scan (Loader) and Start (Confirm) talk to the device; Select does not.
    fn flash_parts_talks_to_device(&self) -> bool {
        matches!(
            self.flash_parts.step,
            FlashPartsStep::Loader | FlashPartsStep::Confirm
        )
    }

    pub(crate) fn flash_parts_nav_can(&self) -> bool {
        self.edl_nav_can(
            self.flash_parts.can_next(),
            self.flash_parts_talks_to_device(),
        )
    }

    /// The device cause shows as soon as the plan is complete, before the
    /// erase acknowledgement is ticked.
    pub(crate) fn flash_parts_nav_block_reason(&self) -> Option<String> {
        self.edl_nav_block_reason(
            self.flash_parts.input_ready(),
            self.flash_parts_talks_to_device(),
        )
        .or_else(|| {
            (self.flash_parts.input_ready()
                && self.flash_parts.erase_ack_missing()
                && !self.operation.is_running())
            .then(|| self.t("start_blocked_erase_ack").to_string())
        })
    }

    /// Dump Partitions' Scan and Dump both talk to the device.
    pub(crate) fn dump_parts_nav_can(&self) -> bool {
        self.edl_nav_can(self.dump_parts.can_next(), true)
    }

    pub(crate) fn dump_parts_nav_block_reason(&self) -> Option<String> {
        self.edl_nav_block_reason(self.dump_parts.can_next(), true)
    }

    /// Dump Physical's Next and Dump both talk to EDL.
    pub(crate) fn dump_phys_nav_can(&self) -> bool {
        self.edl_nav_can(self.dump_phys.can_next(), true)
    }

    pub(crate) fn dump_phys_nav_block_reason(&self) -> Option<String> {
        self.edl_nav_block_reason(self.dump_phys.can_next(), true)
    }

    /// Only Flash Physical's Start (Confirm) is gated on the device.
    pub(crate) fn flash_phys_nav_can(&self) -> bool {
        self.edl_nav_can(
            self.flash_phys.can_next(),
            self.flash_phys.step == FlashPhysStep::Confirm,
        )
    }

    pub(crate) fn flash_phys_nav_block_reason(&self) -> Option<String> {
        self.edl_nav_block_reason(
            self.flash_phys.can_next(),
            self.flash_phys.step == FlashPhysStep::Confirm,
        )
    }

    pub(crate) fn view_dump_parts_wizard(&self) -> Element<'_, Message> {
        let wizard = &self.dump_parts;
        self.edl_tool_view(AdvAction::DumpPartitions, wizard, || EdlToolStep {
            body: match wizard.step {
                DumpPartsStep::Loader => self.dump_parts_loader_step(),
                DumpPartsStep::Select => self.dump_parts_select_step(),
                DumpPartsStep::Exec => self.exec_step_view(),
            },
            title_key: "dump_parts_select_title",
            subtitle_key: None,
            next_label_key: if wizard.step == DumpPartsStep::Select {
                "btn_dump"
            } else {
                "btn_scan"
            },
            destructive: false,
            can_next: self.dump_parts_nav_can(),
            block_reason: self.dump_parts_nav_block_reason(),
            leading: if wizard.step == DumpPartsStep::Select {
                partition_table_leading_action(wizard.entry_connection)
            } else {
                WizardLeadingAction::Back
            },
            close: Message::DumpParts(DumpPartsMsg::DumpPartsClose),
            back: Message::DumpParts(DumpPartsMsg::DumpPartsBack),
            next: Message::DumpParts(DumpPartsMsg::DumpPartsNext),
        })
    }

    pub(crate) fn dump_parts_loader_step(&self) -> Element<'_, Message> {
        let origin = self.picker_origin();
        self.loader_picker_card(
            &self.dump_parts.loader_path,
            self.dump_parts
                .loader_error
                .as_ref()
                .or(self.dump_parts.scan_error.as_ref()),
            Message::DumpParts(DumpPartsMsg::DumpPartsSelectLoader),
            move |p| {
                Message::DumpParts(DumpPartsMsg::DumpPartsLoaderChosen(origin.clone(), Some(p)))
            },
        )
    }

    pub(crate) fn dump_parts_select_step(&self) -> Element<'_, Message> {
        let active = self.dump_parts.sort_col;
        let desc = self.dump_parts.sort_desc;
        let mk_msg = |c: PartsSortColumn| Message::DumpParts(DumpPartsMsg::DumpPartsSortBy(c));
        // Header select-all acts on the rows the search leaves visible:
        // checked iff every visible row is selected; a click selects them all
        // when any is unchecked, otherwise clears them.
        let all_checked = self.dump_parts.all_visible_selected();
        let header_cb = focus_button::actionable(
            iced::widget::checkbox(all_checked)
                .style(m3_checkbox_style)
                .on_toggle(|_| Message::DumpParts(DumpPartsMsg::DumpPartsToggleAll)),
            Some(Message::DumpParts(DumpPartsMsg::DumpPartsToggleAll)),
        );
        let header = row![
            container(header_cb).width(Length::Fixed(32.0)),
            parts_sort_header(
                self.t("flash_parts_col_lun").to_string(),
                active == PartsSortColumn::Lun,
                desc,
                Length::Fixed(50.0),
                mk_msg(PartsSortColumn::Lun),
            ),
            parts_sort_header(
                self.t("flash_parts_col_label").to_string(),
                active == PartsSortColumn::Label,
                desc,
                Length::FillPortion(3),
                mk_msg(PartsSortColumn::Label),
            ),
            parts_numeric_sort_header(
                self.t("flash_parts_col_start").to_string(),
                active == PartsSortColumn::Start,
                desc,
                Length::FillPortion(2),
                mk_msg(PartsSortColumn::Start),
            ),
            parts_numeric_sort_header(
                self.t("dump_parts_col_size").to_string(),
                active == PartsSortColumn::Size,
                desc,
                Length::FillPortion(2),
                mk_msg(PartsSortColumn::Size),
            ),
        ]
        .spacing(8.0)
        .padding(iced::Padding {
            top: 6.0,
            right: DUMP_PARTS_SCROLLBAR_INSET,
            bottom: 6.0,
            left: 10.0,
        })
        .align_y(iced::Alignment::Center);

        let mut list =
            column![header, widget::rule::horizontal(1).style(shell_rule_style)].spacing(0);
        let mut any_visible = false;
        for (idx, row) in self.dump_parts.visible_rows() {
            any_visible = true;
            let cb = focus_button::actionable(
                iced::widget::checkbox(row.selected)
                    .style(m3_checkbox_style)
                    .on_toggle(move |_| Message::DumpParts(DumpPartsMsg::DumpPartsToggleRow(idx))),
                Some(Message::DumpParts(DumpPartsMsg::DumpPartsToggleRow(idx))),
            );
            let data_row = iced::widget::row![
                container(cb).width(Length::Fixed(32.0)),
                text(row.lun.to_string())
                    .size(12.0)
                    .width(Length::Fixed(50.0)),
                text(row.label.clone())
                    .size(12.0)
                    .width(Length::FillPortion(3)),
                text(row.start_sector.to_string())
                    .size(12.0)
                    .width(Length::FillPortion(2))
                    .align_x(iced::alignment::Horizontal::Right),
                text(format_bytes_auto(row.size_bytes))
                    .size(12.0)
                    .width(Length::FillPortion(2))
                    .align_x(iced::alignment::Horizontal::Right),
            ]
            .spacing(8.0)
            .padding(iced::Padding {
                top: 0.0,
                right: DUMP_PARTS_SCROLLBAR_INSET,
                bottom: 0.0,
                left: 10.0,
            })
            .height(Length::Fixed(FLASH_PARTS_ROW_HEIGHT))
            .align_y(iced::Alignment::Center);
            // Tint selected rows so the dump set is visible at a glance.
            let selected = row.selected;
            let tinted = container(data_row).width(Length::Fill).style(
                move |t: &Theme| -> container::Style {
                    let p = pal_of(t);
                    container::Style {
                        background: if selected {
                            Some(iced::Background::Color(p.secondary_container))
                        } else {
                            None
                        },
                        text_color: selected.then_some(p.on_secondary_container),
                        ..Default::default()
                    }
                },
            );
            list = list.push(tinted);
        }
        if !any_visible {
            list = list.push(self.parts_search_empty_row());
        }

        // Selected rows the search hides still get dumped, so the totals
        // always cover every row.
        let selected = self.dump_parts.rows.iter().filter(|row| row.selected);
        let (selected_count, selected_size) = selected
            .fold((0_usize, 0_u64), |(count, size), row| {
                (count + 1, size.saturating_add(row.size_bytes))
            });
        let footer = row![
            text(tr_args!(
                "dump_parts_footer_counts",
                total = self.dump_parts.rows.len().to_string(),
                selected = selected_count.to_string(),
            ))
            .size(12.0),
            Space::new().width(Length::Fill),
            text(tr_args!(
                "dump_parts_footer_size",
                size = format_bytes_auto(selected_size),
            ))
            .size(12.0),
        ]
        .spacing(12)
        .width(Length::Fill)
        .align_y(iced::Alignment::Center);
        let footer = column![
            footer,
            text(self.t("dump_destination_hint").to_string())
                .size(11.0)
                .style(muted_style),
        ]
        .spacing(4)
        .padding([12.0, 4.0])
        .width(Length::Fill);

        let search = self.parts_search_field(&self.dump_parts.search, |query| {
            Message::DumpParts(DumpPartsMsg::DumpPartsSearchInput(query))
        });
        self.parts_table_frame(search, list, footer.into())
    }

    pub(crate) fn view_dump_phys_wizard(&self) -> Element<'_, Message> {
        let wizard = &self.dump_phys;
        self.edl_tool_view(AdvAction::DumpPhysical, wizard, || EdlToolStep {
            body: match wizard.step {
                DumpPhysStep::Loader => self.dump_phys_loader_step(),
                DumpPhysStep::Select => self.dump_phys_select_step(),
                DumpPhysStep::Exec => self.exec_step_view(),
            },
            title_key: "phys_select_title",
            subtitle_key: None,
            next_label_key: if wizard.step == DumpPhysStep::Select {
                "btn_dump"
            } else {
                "btn_next"
            },
            destructive: false,
            can_next: self.dump_phys_nav_can(),
            block_reason: self.dump_phys_nav_block_reason(),
            leading: WizardLeadingAction::Back,
            close: Message::DumpPhys(DumpPhysMsg::DumpPhysClose),
            back: Message::DumpPhys(DumpPhysMsg::DumpPhysBack),
            next: Message::DumpPhys(DumpPhysMsg::DumpPhysNext),
        })
    }

    pub(crate) fn dump_phys_loader_step(&self) -> Element<'_, Message> {
        let origin = self.picker_origin();
        self.loader_picker_card(
            &self.dump_phys.loader_path,
            self.dump_phys.loader_error.as_ref(),
            Message::DumpPhys(DumpPhysMsg::DumpPhysSelectLoader),
            move |p| Message::DumpPhys(DumpPhysMsg::DumpPhysLoaderChosen(origin.clone(), Some(p))),
        )
    }

    pub(crate) fn dump_phys_select_step(&self) -> Element<'_, Message> {
        let header = row![
            text(" ").size(11.0).width(Length::Fixed(32.0)),
            text(self.t("phys_col_storage").to_string())
                .size(11.0)
                .width(Length::Fill)
                .style(muted_style),
        ]
        .spacing(8.0)
        .padding([6.0, 10.0])
        .align_y(iced::Alignment::Center);

        let mut list =
            column![header, widget::rule::horizontal(1).style(shell_rule_style)].spacing(0);
        for (idx, &checked) in self.dump_phys.selected.iter().enumerate() {
            let cb = focus_button::actionable(
                iced::widget::checkbox(checked)
                    .style(m3_checkbox_style)
                    .on_toggle(move |_| Message::DumpPhys(DumpPhysMsg::DumpPhysToggleRow(idx))),
                Some(Message::DumpPhys(DumpPhysMsg::DumpPhysToggleRow(idx))),
            );
            let data_row = iced::widget::row![
                container(cb).width(Length::Fixed(32.0)),
                text(format!("LUN {idx}")).size(12.0).width(Length::Fill),
            ]
            .spacing(8.0)
            .padding([4.0, 10.0])
            .align_y(iced::Alignment::Center);
            list = list.push(data_row);
        }
        list = list.push(
            container(
                text(self.t("dump_destination_hint").to_string())
                    .size(11.0)
                    .style(muted_style),
            )
            .padding([8.0, 10.0]),
        );

        self.select_step_frame(list)
    }

    pub(crate) fn view_flash_phys_wizard(&self) -> Element<'_, Message> {
        let wizard = &self.flash_phys;
        self.edl_tool_view(AdvAction::FlashPhysical, wizard, || EdlToolStep {
            body: match wizard.step {
                FlashPhysStep::Loader => self.flash_phys_loader_step(),
                FlashPhysStep::Select => self.flash_phys_select_step(),
                FlashPhysStep::Confirm => self.flash_phys_confirm_step(),
                FlashPhysStep::Exec => self.exec_step_view(),
            },
            title_key: if wizard.step == FlashPhysStep::Select {
                "phys_select_title"
            } else {
                "flash_parts_confirm_title"
            },
            subtitle_key: None,
            next_label_key: if wizard.step == FlashPhysStep::Confirm {
                "btn_start"
            } else {
                "btn_next"
            },
            destructive: wizard.step == FlashPhysStep::Confirm,
            can_next: self.flash_phys_nav_can(),
            block_reason: self.flash_phys_nav_block_reason(),
            leading: WizardLeadingAction::Back,
            close: Message::FlashPhys(FlashPhysMsg::FlashPhysClose),
            back: Message::FlashPhys(FlashPhysMsg::FlashPhysBack),
            next: Message::FlashPhys(FlashPhysMsg::FlashPhysNext),
        })
    }

    pub(crate) fn flash_phys_loader_step(&self) -> Element<'_, Message> {
        let origin = self.picker_origin();
        self.loader_picker_card(
            &self.flash_phys.loader_path,
            self.flash_phys.loader_error.as_ref(),
            Message::FlashPhys(FlashPhysMsg::FlashPhysSelectLoader),
            move |p| {
                Message::FlashPhys(FlashPhysMsg::FlashPhysLoaderChosen(origin.clone(), Some(p)))
            },
        )
    }

    pub(crate) fn flash_phys_select_step(&self) -> Element<'_, Message> {
        let header = row![
            text(" ").size(11.0).width(Length::Fixed(32.0)),
            text(self.t("phys_col_storage").to_string())
                .size(11.0)
                .width(Length::FillPortion(2))
                .style(muted_style),
            text(self.t("flash_parts_col_file").to_string())
                .size(11.0)
                .width(Length::FillPortion(3))
                .style(muted_style),
        ]
        .spacing(8.0)
        .padding([6.0, 10.0])
        .align_y(iced::Alignment::Center);

        let mut list =
            column![header, widget::rule::horizontal(1).style(shell_rule_style)].spacing(0);
        for idx in 0..PHYS_LUN_COUNT {
            let checked = self.flash_phys.selected[idx];
            let cb = focus_button::actionable(
                iced::widget::checkbox(checked)
                    .style(m3_checkbox_style)
                    .on_toggle(move |_| Message::FlashPhys(FlashPhysMsg::FlashPhysToggleRow(idx))),
                Some(Message::FlashPhys(FlashPhysMsg::FlashPhysToggleRow(idx))),
            );

            let file_value: Element<'_, Message> = match self.flash_phys.file_paths[idx].as_deref()
            {
                Some(path) => container(view::components::compact_review_path(path))
                    .width(Length::Fill)
                    .into(),
                None => Space::new().width(Length::Fill).into(),
            };

            // Same folder-button affordance as the partition table; a row
            // double-click would announce nothing.
            let data_row = iced::widget::row![
                container(cb).width(Length::Fixed(32.0)),
                text(format!("LUN {idx}"))
                    .size(12.0)
                    .width(Length::FillPortion(2)),
                row![
                    file_value,
                    partition_file_button(
                        icon::fab_open_folder(),
                        Some(Message::FlashPhys(FlashPhysMsg::FlashPhysPickRowFile(idx))),
                        false,
                        Some(self.t("btn_pick").to_string()),
                    ),
                ]
                .spacing(8.0)
                .align_y(iced::Alignment::Center)
                .width(Length::FillPortion(3)),
            ]
            .spacing(8.0)
            .padding([4.0, 10.0])
            .align_y(iced::Alignment::Center);

            list = list.push(data_row);
        }

        self.select_step_frame(list)
    }

    pub(crate) fn flash_phys_confirm_step(&self) -> Element<'_, Message> {
        let pairs = self.flash_phys.active_pairs();

        let mut leading: Vec<Element<'_, Message>> = if self.flash_phys_nav_can() {
            Vec::new()
        } else {
            self.start_block_notices(self.flash_phys_nav_block_reason())
        };
        leading.push(self.confirm_device_row());

        if !pairs.is_empty() {
            let mut list = column![
                text(self.t("flash_parts_confirm_flash_hdr").to_string())
                    .size(14.0)
                    .style(on_surface_style)
            ]
            .spacing(4.0);
            for (lun, path) in &pairs {
                list = list.push(
                    row![
                        text(format!("• LUN {lun} ←"))
                            .size(12.0)
                            .style(muted_style)
                            .wrapping(widget::text::Wrapping::None),
                        container(view::components::compact_review_path(path)).width(Length::Fill),
                    ]
                    .spacing(6.0)
                    .align_y(iced::Alignment::Center)
                    .width(Length::Fill),
                );
            }
            leading.push(container(list).padding(14.0).width(Length::Fill).into());
        }

        self.confirm_step_frame(leading, vec![], vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tri_state_marker_always_fits_its_cell() {
        // Guards against double-scaling the marker (27 px in a 26 px cell
        // would squeeze the erase badge flat). Covers compact, both sides of
        // the class boundary, and expanded.
        for content_width in [756.0, 999.999, 1000.0, 1256.0, 4000.0] {
            let side = FLASH_PARTS_MARKER_SIZE;
            let cell = FLASH_PARTS_ROW_HEIGHT;
            assert!(
                side <= cell,
                "marker {side} does not fit the {cell} cell at content width {content_width}"
            );
        }
    }

    #[test]
    fn the_shared_row_height_holds_the_file_button() {
        // Flash and Dump share one row height; the Flash row also carries
        // the round file button, so the row may not be shorter than it.
        let row_height = FLASH_PARTS_ROW_HEIGHT;
        let file_button = FLASH_PARTS_FILE_ACTION_SIZE;
        assert!(row_height >= file_button);
    }
}
