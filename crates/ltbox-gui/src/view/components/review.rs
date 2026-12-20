use super::*;
use iced::widget::column;

pub(crate) fn sec_hdr<'a>(label: &str, label_alpha: f32, collapsed: bool) -> Element<'a, Message> {
    // Reserve the same vertical slot for the divider and label so the Tools
    // destinations stay in place throughout the hover transition.
    const HEADER_HEIGHT: f32 = 40.0;
    if collapsed {
        return container(widget::rule::horizontal(1).style(shell_rule_style))
            .padding([0, 12])
            .width(Length::Fixed(NAV_BTN_COLLAPSED_WIDTH))
            .height(Length::Fixed(HEADER_HEIGHT))
            .align_y(iced::Alignment::Center)
            .into();
    }
    let owned = label.to_string();
    let alpha = label_alpha;
    container(
        // Uppercase and letter-spacing carry "section label" here; the
        // mockup's mono does not, because it has no CJK and this string is
        // localized — asking for a Latin-only face would break ko/ja/zh/ru.
        text(owned.to_uppercase())
            .size(theme::text_size::LABEL_SMALL)
            // Same no-wrap rationale as nav_btn — section header text
            // ("Tools" / "도구") must not flow into two lines mid-tween.
            .wrapping(iced::widget::text::Wrapping::None)
            .style(move |t: &Theme| iced::widget::text::Style {
                color: Some(with_alpha(pal_of(t).on_surface_variant, alpha)),
            }),
    )
    .padding([0, 20])
    .height(Length::Fixed(HEADER_HEIGHT))
    .align_y(iced::Alignment::Center)
    .into()
}

pub(crate) fn info_kv<'a>(label: &str, value: &str) -> Element<'a, Message> {
    column![
        text(label.to_string())
            .size(theme::text_size::LABEL_SMALL)
            .style(muted_style),
        // Value outranks its caption on weight and color rather than size; at 16 px
        // the kv grid competed with the device name above it.
        text(value.to_string())
            .size(theme::text_size::BODY_MEDIUM)
            .font(theme::emphasis::medium()),
    ]
    .spacing(3.0)
    .into()
}

pub(crate) fn info_kv_center<'a>(label: &str, value: &str) -> Element<'a, Message> {
    column![
        text(label.to_string())
            .size(11)
            .style(muted_style)
            .width(Length::Fill)
            .center(),
        // `WordOrGlyph` so a long, space-less file path wraps at glyph
        // boundaries within the panel instead of overflowing + clipping.
        text(value.to_string())
            .size(14)
            .width(Length::Fill)
            .center()
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
    ]
    .spacing(3)
    .width(Length::Fill)
    .align_x(iced::Alignment::Center)
    .into()
}

/// Inset of every confirm row, read-only or editable, so the two kinds line
/// up. The side inset keeps the hover fill and the focus ring of an editable
/// row off its text; the vertical one keeps the full-flash review short.
pub(crate) const CONFIRM_ROW_PADDING: [f32; 2] = [7.0, 8.0];

/// Read-only row used by wizard confirmation screens. It shares the
/// definition-list hierarchy of the editable full-flash review.
pub(crate) fn confirm_definition_row<'a>(label: &str, value: &str) -> Element<'a, Message> {
    confirm_definition_content(
        label,
        text(value.to_string())
            .size(theme::text_size::BODY_MEDIUM)
            .font(theme::emphasis::medium())
            .width(Length::Fill)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
            .into(),
    )
}

/// One wrapping body sentence stating what a device-writing confirm step will
/// change. Callers pass it as the first leading element of
/// [`App::confirm_step_frame`] and only when the sentence holds for the route.
pub(crate) fn confirm_effect_line<'a>(sentence: String) -> Element<'a, Message> {
    text(sentence)
        .size(theme::text_size::BODY_MEDIUM)
        .width(Length::Fill)
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
        .into()
}

/// Measure against the value column, not the window, and retain the full path in a tooltip.
pub(crate) fn confirm_path_row<'a>(label: &str, value: &str) -> Element<'a, Message> {
    confirm_definition_content(label, compact_review_path(value))
}

pub(crate) fn compact_review_path<'a>(value: &str) -> Element<'a, Message> {
    let path = value.to_string();
    let full_path = path.clone();
    let value = widget::responsive(move |size| {
        container(
            text(elide_path_middle(&path, size.width))
                .font(theme::mono_font())
                .size(theme::text_size::BODY_SMALL)
                .wrapping(iced::widget::text::Wrapping::None),
        )
        .width(Length::Fill)
        .height(20)
        .clip(true)
        .into()
    });
    widget::tooltip(
        container(value).width(Length::Fill).height(20),
        container(
            text(full_path)
                .size(theme::text_size::BODY_SMALL)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        )
        .padding([8, 12])
        .max_width(480)
        .style(|t| theme::tooltip_style(t, theme::shape::SM)),
        widget::tooltip::Position::Top,
    )
    .into()
}

pub(crate) fn confirm_definition_content<'a>(
    label: &str,
    value: Element<'a, Message>,
) -> Element<'a, Message> {
    column![
        row![
            container(
                text(label.to_string())
                    .size(theme::text_size::BODY_SMALL)
                    .style(muted_style)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            )
            .width(Length::Fixed(180.0)),
            value,
        ]
        .spacing(16)
        .align_y(iced::Alignment::Start)
        .width(Length::Fill)
        .padding(CONFIRM_ROW_PADDING),
        widget::rule::horizontal(1).style(shell_rule_style),
    ]
    .spacing(0)
    .width(Length::Fill)
    .into()
}

/// Compact two-column information table shared by read-only detail dialogs.
pub(crate) fn info_key_value_table(fields: Vec<(String, String)>) -> Element<'static, Message> {
    let mut table = column![].spacing(0);
    for (index, (key, value)) in fields.into_iter().enumerate() {
        let key_cell = text(key).size(12).style(muted_style).width(180);
        let value_cell = text(value)
            .size(12)
            .width(Length::Fill)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph);
        let row_inner = row![key_cell, value_cell]
            .spacing(12)
            .padding([4, 10])
            .align_y(iced::Alignment::Center);
        let zebra = index % 2 == 1;
        table = table.push(container(row_inner).width(Length::Fill).style(
            move |theme: &Theme| -> container::Style {
                let palette = pal_of(theme);
                container::Style {
                    background: zebra.then_some(palette.surface_container_low.into()),
                    ..Default::default()
                }
            },
        ));
    }
    table.into()
}

impl App {
    /// Device row shared by every device-writing confirm step:
    /// `{market_name} · {model} · {connection} · {slot}`. An empty name or
    /// model reads as a dash; the slot part is left out while it is unknown.
    /// With nothing connected the row is the connection label alone.
    pub(crate) fn confirm_device_row<'a>(&self) -> Element<'a, Message> {
        // Nothing connected: two dashes would only pad "not connected".
        if self.device.connection == ConnectionStatus::None
            && self.device.market_name.is_empty()
            && self.device.model.is_empty()
        {
            return confirm_definition_row(
                self.t("dash_device"),
                self.t(self.connection_label_key()),
            );
        }
        let or_dash = |value: &str| {
            if value.is_empty() {
                "—".to_string()
            } else {
                value.to_string()
            }
        };
        let mut parts = vec![
            or_dash(&self.device.market_name),
            or_dash(&self.device.model),
            or_dash(self.t(self.connection_label_key())),
        ];
        if !self.device.slot.is_empty() {
            parts.push(self.device.slot.clone());
        }
        confirm_definition_row(self.t("dash_device"), &parts.join(" · "))
    }

    /// Shared confirm-screen frame below the in-content step heading. Leading
    /// rows are full-width callouts or lists; review values use the same
    /// one-column definition list as the editable full-flash confirmation.
    pub(crate) fn confirm_step_frame<'a>(
        &self,
        leading: Vec<Element<'a, Message>>,
        grid: Vec<Element<'a, Message>>,
        trailing: Vec<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let mut content = column![]
            .spacing(8)
            .padding([18, 28])
            .width(Length::Fill)
            .align_x(iced::Alignment::Center);

        if !leading.is_empty() {
            content = content.push(column(leading).spacing(8).width(Length::Fill));
        }

        // Definition rows own their bottom dividers. Paths are definition rows
        // too: a second section divider would duplicate the preceding row's
        // rule. Keep every summary row in one uninterrupted list regardless of
        // which optional groups the caller supplies.
        let rows: Vec<_> = grid.into_iter().chain(trailing).collect();
        if !rows.is_empty() {
            content = content.push(column(rows).spacing(0).width(Length::Fill));
        }

        // The scroller itself shrinks when content is short. Its child
        // deliberately has no fill height: a scrollable measures content
        // with an unbounded vertical limit, where Fill cannot resolve to the
        // viewport.
        let summary = iced::widget::scrollable(content)
            .style(m3_scrollable_style)
            .height(Length::Shrink)
            .width(Length::Fill);

        container(
            container(summary)
                .width(Length::Fill)
                .max_width(WIZARD_CONFIRM_MAX_WIDTH),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .align_y(iced::alignment::Vertical::Top)
        .into()
    }
}
