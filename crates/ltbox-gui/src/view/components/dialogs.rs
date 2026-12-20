use super::*;
use iced::widget::column;

/// Centered M3 dialog card on a scrim; `inner` owns padding/width. MODAL: the
/// layer is wrapped in `opaque`, so nothing behind it reacts. Use for confirm
/// dialogs and popups that must block the panel behind them.
pub(crate) fn m3_dialog(inner: Element<'_, Message>) -> Element<'_, Message> {
    // The scrim only paints; `opaque` is what stops hover/click falling through
    // the parent `Stack`. The card's own buttons still receive clicks.
    iced::widget::opaque(m3_dialog_layers(inner))
}

/// Like [`m3_dialog`] but MODELESS: no `opaque`, so pointer events fall through
/// the scrim to the panel behind. Used by the busy progress dialog so a
/// long-running flash doesn't trap the user.
pub(crate) fn m3_dialog_modeless(inner: Element<'_, Message>) -> Element<'_, Message> {
    m3_dialog_layers(inner)
}

/// Twelve-pixel label placed directly above an outlined dialog input.
pub(crate) fn dialog_field_label<'a>(label: impl Into<String>) -> Element<'a, Message> {
    text(label.into())
        .size(theme::text_size::BODY_SMALL)
        .style(muted_style)
        .into()
}

/// Inline validation feedback paired with an error-outlined field.
pub(crate) fn dialog_field_error<'a>(message: impl Into<String>) -> Element<'a, Message> {
    row![
        lucide_error(icon::field_error(), 14.0),
        text(message.into())
            .size(theme::text_size::BODY_SMALL)
            .style(|t: &Theme| iced::widget::text::Style {
                color: Some(pal_of(t).error),
            }),
    ]
    .spacing(6)
    .align_y(iced::Alignment::Center)
    .into()
}

/// Standard dialog anatomy. Boundary rules are opt-in and belong only to
/// bodies that actually scroll beneath a fixed header/footer.
pub(crate) fn dialog_sections<'a>(
    header: Element<'a, Message>,
    body: Element<'a, Message>,
    footer: Element<'a, Message>,
    width: f32,
    scrolling: bool,
) -> Element<'a, Message> {
    let mut content = column![
        container(header)
            .padding(iced::Padding {
                top: 24.0,
                right: theme::DIALOG_H_PADDING,
                bottom: 0.0,
                left: theme::DIALOG_H_PADDING,
            })
            .width(Length::Fill)
    ];
    if scrolling {
        content = content.push(widget::rule::horizontal(1).style(shell_rule_style));
    }
    content = content.push(
        container(body)
            .padding(iced::Padding {
                top: 16.0,
                right: theme::DIALOG_H_PADDING,
                bottom: 0.0,
                left: theme::DIALOG_H_PADDING,
            })
            .width(Length::Fill),
    );
    if scrolling {
        content = content.push(widget::rule::horizontal(1).style(shell_rule_style));
    }
    content
        .push(
            container(footer)
                .padding(iced::Padding {
                    top: 24.0,
                    right: theme::DIALOG_H_PADDING,
                    bottom: 24.0,
                    left: theme::DIALOG_H_PADDING,
                })
                .width(Length::Fill),
        )
        .spacing(0)
        .width(Length::Fixed(width))
        .into()
}

/// A dialog selection uses the same radio and state colors as wizard choices.
pub(crate) fn dialog_choice<'a>(
    label: impl Into<String>,
    description: Option<String>,
    selected: bool,
    action: Option<Message>,
) -> Element<'a, Message> {
    let enabled = action.is_some();
    let mut copy = column![
        text(label.into())
            .size(theme::text_size::BODY_MEDIUM)
            .font_maybe(selected.then_some(theme::emphasis::medium()))
    ]
    .spacing(4)
    .width(Length::Fill);
    let height = if description.is_some() { 72.0 } else { 56.0 };
    if let Some(description) = description {
        copy = copy.push(
            text(description)
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style),
        );
    }
    button(container(
        row![
            selection_radio(selected, enabled, false),
            copy,
            Space::new().height(height - 16.0)
        ]
        .spacing(16)
        .align_y(iced::Alignment::Center),
    ))
    .padding([8, 16])
    .width(Length::Fill)
    .on_press_maybe(action)
    .style(move |t, status| dialog_choice_style(t, status, selected))
    .into()
}

pub(crate) fn m3_log_text_field<'a>(
    label: impl Into<String>,
    editor: Element<'a, Message>,
) -> Element<'a, Message> {
    m3_log_text_field_with_action(label, None, editor)
}

pub(crate) fn m3_log_text_field_with_action<'a>(
    label: impl Into<String>,
    action: Option<Element<'a, Message>>,
    editor: Element<'a, Message>,
) -> Element<'a, Message> {
    // Titled like the other dashboard cards rather than as an M2 filled text
    // field: a `primary` active indicator at the bottom of a full-height
    // read-only log would sit hundreds of pixels from its caption, marking
    // "focus" on a surface that is never focused.
    let label = label.into();
    let mut label_content = row![
        text(label)
            .size(theme::text_size::BODY_MEDIUM)
            .font(theme::emphasis::medium())
            .line_height(1.0)
            .style(muted_style),
        Space::new().width(Length::Fill),
    ]
    .spacing(8.0)
    .align_y(iced::Alignment::Center);
    let has_action = action.is_some();
    if let Some(action) = action {
        label_content = label_content.push(action);
    }
    let label_padding = if has_action {
        iced::Padding {
            top: 8.0,
            right: 12.0,
            bottom: 4.0,
            left: 18.0,
        }
    } else {
        iced::Padding {
            top: 12.0,
            right: 18.0,
            bottom: 8.0,
            left: 18.0,
        }
    };
    let label_row = container(label_content)
        .padding(label_padding)
        .width(Length::Fill);

    let field = column![
        label_row,
        container(editor).width(Length::Fill).height(Length::Fill),
    ]
    .spacing(0)
    .height(Length::Fill)
    .width(Length::Fill);

    container(field)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|t: &Theme| {
            theme::surface_card_style(t, theme::SurfaceLevel::Default, theme::shape::MD)
        })
        .into()
}

/// Shared scrim + centered card layers behind [`m3_dialog`] /
/// [`m3_dialog_modeless`]. The scrim only paints its dim background (in iced a
/// plain `container` does not capture pointer events); modality is decided by
/// the caller wrapping this in `opaque` or not.
fn m3_dialog_layers(inner: Element<'_, Message>) -> Element<'_, Message> {
    let card = container(inner).style(move |t: &Theme| {
        let p = pal_of(t);
        container::Style {
            background: Some(p.surface_container_high.into()),
            border: iced::Border {
                color: p.outline_variant,
                width: 1.0,
                // M3 puts every dialog at the extra-large step; the mockup
                // squares its cards down to 12, but dialogs are the one
                // component the spec keeps round.
                radius: theme::shape::XL.into(),
            },
            shadow: iced::Shadow {
                color: with_alpha(p.shadow, 0.3),
                offset: iced::Vector::new(0.0, 8.0),
                blur_radius: 24.0,
            },
            ..Default::default()
        }
    });
    let scrim = container(Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        // M3 modal scrim: the `scrim` role (black) at 32%.
        .style(|t: &Theme| container::Style {
            background: Some(with_alpha(pal_of(t).scrim, 0.32).into()),
            ..Default::default()
        });
    let centered = container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill);
    iced::widget::stack![scrim, centered].into()
}

/// Shared pointer and keyboard entry point for persistent explanatory copy.
pub(crate) fn help_button(title: String, body: String) -> Element<'static, Message> {
    let tip = title.clone();
    widget::tooltip(
        button(
            container(lucide_icon(icon::help_context(), 24.0, |t: &Theme| {
                pal_of(t).on_surface_variant
            }))
            .center_x(48)
            .center_y(48),
        )
        .padding(0)
        .on_press(Message::HelpShow(title, body))
        .style(m3_standard_icon_button_style),
        container(text(tip).size(11.0))
            .padding([6, 10])
            .style(|t: &Theme| theme::tooltip_style(t, theme::shape::SM)),
        widget::tooltip::Position::Top,
    )
    .into()
}
