use super::*;
use iced::widget::column;

/// Fixed card height for the grid, so every card stays level. A card holds a
/// label and a description (writing tools mark themselves in red, not with a
/// chip). With two or fewer columns (text about 314 px wide) every locale's
/// label fits one line and its description two, or three in Japanese; narrower
/// cards are sized for the worst measured copy at about 206 px: a two-line
/// label and three description lines (French, Russian) or a one-line label and
/// four description lines (Japanese).
pub(crate) fn adv_grid_card_height(columns: usize) -> f32 {
    if columns <= 2 { 96.0 } else { 112.0 }
}

pub(crate) fn adv_grid_btn<'a>(
    item: AdvAction,
    label: &str,
    desc: &str,
    height: f32,
    enabled: bool,
) -> Element<'a, Message> {
    // Inner container: border-only via `sel_card_style`. An opaque
    // background, as `theme::surface_card_style` paints, would sit on top
    // of the button's hover fill and swallow the highlight, making the
    // grid feel dead on hover.
    // A card the connected model cannot use keeps its geometry but drops the
    // error accent and every interaction; text and glyph use the outline tone.
    let writes = item.writes_to_device() && enabled;
    let foreground = move |t: &Theme| {
        let p = pal_of(t);
        iced::widget::text::Style {
            color: Some(if !enabled {
                p.outline
            } else if writes {
                p.error
            } else {
                p.on_surface
            }),
        }
    };
    let description = move |t: &Theme| {
        if enabled {
            muted_style(t)
        } else {
            iced::widget::text::Style {
                color: Some(pal_of(t).outline),
            }
        }
    };
    let title = text(label.to_string())
        .size(12.0)
        .width(Length::Fill)
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
        .style(foreground);
    // The alert glyph marks a device write without relying on the red alone.
    let title: Element<'a, Message> = if item.writes_to_device() {
        row![title, icon::banner_error().size(14).style(foreground)]
            .spacing(6)
            .align_y(iced::Alignment::Start)
            .into()
    } else {
        title.into()
    };
    let body = column![
        title,
        text(desc.to_string())
            .size(theme::text_size::LABEL_SMALL)
            .line_height(15.0 / 11.0)
            .width(Length::Fill)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
            .style(description),
    ]
    .spacing(5.0)
    .width(Length::Fill);
    let content = container(body)
        .padding([14.0, 14.0])
        .width(Length::Fill)
        .height(Length::Fixed(height))
        .clip(true)
        .align_x(iced::alignment::Horizontal::Left)
        .style(move |t: &Theme| sel_card_style_for(t, false, writes));

    button(content)
        .on_press_maybe(enabled.then_some(Message::Adv(AdvMsg::AdvConfirm(item))))
        .padding(0)
        .width(Length::Fill)
        .style(move |t: &Theme, status| sel_card_btn_style_for(t, status, false, writes))
        .into()
}

/// Keep wizard choices in one centered column at every window width.
/// The existing desktop width cap leaves extra space as margins, not empty panes.
pub(crate) fn wizard_selection_step<'a>(
    content_width: f32,
    step_title: String,
    options: Element<'a, Message>,
) -> Element<'a, Message> {
    let heading = text(step_title)
        .size(theme::text_size::TITLE_MEDIUM)
        .font(theme::emphasis::medium())
        .style(on_surface_style)
        .width(Length::Fill)
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph);

    container(
        container(column![heading, options].spacing(16).width(Length::Fill))
            .padding([20.0, WIZARD_STEP_HORIZONTAL_PADDING])
            .width(Length::Fixed(
                content_width.clamp(1.0, WIZARD_LIST_MAX_WIDTH),
            )),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(iced::alignment::Horizontal::Center)
    .align_y(iced::alignment::Vertical::Top)
    .into()
}

pub(crate) fn wizard_list_option_card(
    icon: Element<'static, Message>,
    label: &str,
    sub: &str,
    selected: bool,
    msg: Option<Message>,
    metrics: ListRowMetrics,
) -> Element<'static, Message> {
    wizard_list_option_card_with_role(
        icon,
        label,
        sub,
        selected,
        msg,
        metrics,
        WizardListOptionRole::Standard,
    )
}

/// Selection-row variant with an inline recommendation pill. The pill stays
/// inside the row's trailing edge so it participates in layout instead of
/// covering the label or card border.
pub(crate) fn wizard_list_option_card_recommended(
    icon: Element<'static, Message>,
    label: &str,
    sub: &str,
    selected: bool,
    msg: Option<Message>,
    metrics: ListRowMetrics,
    recommendation: (&str, &str),
) -> Element<'static, Message> {
    wizard_list_option_card_with_role(
        icon,
        label,
        sub,
        selected,
        msg,
        metrics,
        WizardListOptionRole::Recommended {
            label: recommendation.0.to_string(),
            tip: recommendation.1.to_string(),
        },
    )
}

/// Error-role variant for an irreversible selection such as wiping user data.
pub(crate) fn wizard_list_option_card_destructive(
    icon: Element<'static, Message>,
    label: &str,
    sub: &str,
    selected: bool,
    msg: Option<Message>,
    metrics: ListRowMetrics,
) -> Element<'static, Message> {
    wizard_list_option_card_with_role(
        icon,
        label,
        sub,
        selected,
        msg,
        metrics,
        WizardListOptionRole::Destructive,
    )
}

enum WizardListOptionRole {
    Standard,
    Destructive,
    Recommended { label: String, tip: String },
}

/// Radio indicator for a selection row — these rows are a single-choice
/// group, and without it nothing on the row says so before you click one.
/// The ring takes the interactive `outline` tone at rest and the row's own
/// accent once chosen, so a destructive choice reads red rather than primary.
pub(crate) fn selection_radio(
    selected: bool,
    enabled: bool,
    destructive: bool,
) -> Element<'static, Message> {
    const RING: f32 = 20.0;
    const DOT: f32 = 10.0;
    let dot: Element<'static, Message> = if selected {
        container(Space::new())
            .width(Length::Fixed(DOT))
            .height(Length::Fixed(DOT))
            .style(move |t: &Theme| {
                let p = pal_of(t);
                let accent = if destructive { p.error } else { p.primary };
                container::Style {
                    background: Some(
                        if enabled {
                            accent
                        } else {
                            with_alpha(accent, 0.38)
                        }
                        .into(),
                    ),
                    border: iced::Border {
                        radius: theme::shape::FULL.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })
            .into()
    } else {
        Space::new().into()
    };
    container(dot)
        .width(Length::Fixed(RING))
        .height(Length::Fixed(RING))
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .style(move |t: &Theme| {
            let p = pal_of(t);
            let accent = if destructive { p.error } else { p.primary };
            let ring = if selected { accent } else { p.outline };
            container::Style {
                border: iced::Border {
                    color: if enabled {
                        ring
                    } else {
                        with_alpha(ring, 0.38)
                    },
                    width: 2.0,
                    radius: theme::shape::FULL.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn wizard_list_option_card_with_role(
    icon: Element<'static, Message>,
    label: &str,
    sub: &str,
    selected: bool,
    msg: Option<Message>,
    metrics: ListRowMetrics,
    role: WizardListOptionRole,
) -> Element<'static, Message> {
    let (destructive, recommendation) = match role {
        WizardListOptionRole::Standard => (false, None),
        WizardListOptionRole::Destructive => (true, None),
        WizardListOptionRole::Recommended { label, tip } => (false, Some((label, tip))),
    };
    let enabled = msg.is_some();
    let selected = selected && enabled;
    let foreground = move |t: &Theme| {
        let p = pal_of(t);
        iced::widget::text::Style {
            color: Some(if selected && destructive {
                p.on_error_container
            } else if selected {
                p.on_primary_container
            } else if enabled {
                p.on_surface
            } else {
                with_alpha(p.on_surface, 0.38)
            }),
        }
    };
    let mut label_text = text(label.to_string())
        .size(metrics.label_size)
        .line_height(20.0 / 14.0)
        .style(foreground)
        .width(Length::Fill);
    if selected && enabled {
        label_text = label_text.font(theme::emphasis::medium());
    }
    let mut copy = column![label_text]
        .spacing(metrics.text_gap)
        .width(Length::Fill);
    if !sub.is_empty() {
        copy = copy.push(
            text(sub.to_string())
                .size(metrics.desc_size)
                .line_height(16.0 / 12.0)
                .style(move |t: &Theme| {
                    if selected || !enabled {
                        foreground(t)
                    } else {
                        muted_style(t)
                    }
                })
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        );
    }
    let text_block = container(copy).width(Length::Fill);
    let mut body = row![
        selection_radio(selected && enabled, enabled, destructive && enabled),
        icon_tile(icon),
        text_block
    ]
    .spacing(metrics.icon_gap)
    .align_y(iced::Alignment::Center);
    if let Some((label, tip)) = recommendation {
        let pill = container(
            row![
                lucide_icon(icon::rec_badge(), 11.0, |t: &Theme| pal_of(t)
                    .on_primary_container),
                text(label)
                    .size(11.0)
                    .font(theme::emphasis::medium())
                    .wrapping(iced::widget::text::Wrapping::None)
                    .style(|t: &Theme| iced::widget::text::Style {
                        color: Some(pal_of(t).on_primary_container),
                    }),
            ]
            .spacing(4.0)
            .align_y(iced::Alignment::Center),
        )
        .height(Length::Fixed(20.0))
        .padding([0, 8])
        .align_y(iced::alignment::Vertical::Center)
        .style(|t: &Theme| {
            let p = pal_of(t);
            container::Style {
                background: Some(p.primary_container.into()),
                border: iced::Border {
                    radius: theme::shape::FULL.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        });
        let pill_with_tip = widget::tooltip(
            pill,
            container(
                text(tip)
                    .size(12.0)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            )
            .padding([8, 12])
            .max_width(240.0)
            .style(|t: &Theme| theme::tooltip_style(t, theme::shape::SM)),
            widget::tooltip::Position::Top,
        )
        .gap(6.0);
        body = body.push(pill_with_tip);
    }

    let min_height = if sub.is_empty() {
        metrics.height
    } else {
        crate::layout_constraints::WIZARD_LIST_TWO_LINE_HEIGHT
    };
    let inner = container(
        row![
            body.width(Length::Fill),
            Space::new().height(min_height - metrics.padding.top - metrics.padding.bottom),
        ]
        .align_y(iced::Alignment::Center),
    )
    .padding(metrics.padding)
    .width(Length::Fill)
    .align_y(iced::Alignment::Center);
    let btn = button(inner).padding(0).width(Length::Fill);
    match msg {
        Some(m) => btn
            .on_press(m)
            .style(move |t: &Theme, status| {
                expressive_choice_style(t, status, selected, destructive)
            })
            .into(),
        None => btn
            .style(|t: &Theme, _status| {
                let p = pal_of(t);
                button::Style {
                    background: Some(with_alpha(p.surface_container_low, 0.5).into()),
                    text_color: with_alpha(p.on_surface, 0.38),
                    border: iced::Border {
                        radius: 4.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })
            .into(),
    }
}
