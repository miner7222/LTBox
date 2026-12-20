use super::*;
use iced::widget::column;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WizardStepState {
    Completed,
    Active,
    Upcoming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BannerSeverity {
    Warning,
    Error,
}

pub(crate) fn wizard_step_state(index: usize, current: usize) -> WizardStepState {
    use WizardStepState::{Active, Completed, Upcoming};

    match index.cmp(&current) {
        std::cmp::Ordering::Less => Completed,
        std::cmp::Ordering::Equal => Active,
        std::cmp::Ordering::Greater => Upcoming,
    }
}

/// Expanded step bar row height; the trailing rule adds one more pixel.
const WIZARD_STEP_BAR_HEIGHT: f32 = 52.0;
/// Compact's condensed step indicator row height.
const COMPACT_WIZARD_STEP_BAR_HEIGHT: f32 = 48.0;

/// `total_known` is false while a choice still ahead can change `steps`; the
/// compact counter then omits the total. The expanded bar prints no count.
pub(crate) fn wizard_step_bar(
    steps: &[&str],
    current: usize,
    size_class: WindowSizeClass,
    total_known: bool,
) -> Element<'static, Message> {
    let labels: Vec<String> = steps.iter().map(|label| (*label).to_string()).collect();
    let steps_len = labels.len();

    if size_class == WindowSizeClass::Compact {
        const TRACK_WIDTH: f32 = 110.0;
        let displayed_step = current.saturating_add(1).min(steps_len.max(1));
        let progress = if steps_len == 0 {
            0.0
        } else {
            displayed_step as f32 / steps_len as f32
        };
        let active_label = labels
            .get(current)
            .or_else(|| labels.last())
            .cloned()
            .unwrap_or_default();
        let track = container(
            container(Space::new())
                .width(Length::Fixed(TRACK_WIDTH * progress))
                .height(Length::Fixed(4.0))
                .style(|t: &Theme| container::Style {
                    background: Some(pal_of(t).primary.into()),
                    ..Default::default()
                }),
        )
        .width(Length::Fixed(TRACK_WIDTH))
        .height(Length::Fixed(4.0))
        .style(|t: &Theme| container::Style {
            background: Some(pal_of(t).surface_container_high.into()),
            border: iced::Border {
                radius: theme::shape::FULL.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let counter = if total_known {
            format!("{displayed_step} / {steps_len} ·")
        } else {
            format!("{displayed_step} ·")
        };
        let condensed = row![
            track,
            text(counter)
                .size(12)
                .font(theme::emphasis::medium())
                .wrapping(iced::widget::text::Wrapping::None),
            text(active_label)
                .size(12)
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(10)
        .padding([8, 24])
        .height(Length::Fixed(COMPACT_WIZARD_STEP_BAR_HEIGHT))
        .align_y(iced::Alignment::Center);
        return column![
            container(condensed)
                .width(Length::Fill)
                // The step bar reads as part of the content area, not as
                // shell chrome, so it takes the body background rather than
                // the surface the app bar and status bar share.
                .style(|t: &Theme| container::Style {
                    background: Some(pal_of(t).background.into()),
                    ..Default::default()
                }),
            widget::rule::horizontal(1).style(shell_rule_style),
        ]
        .height(Length::Fixed(COMPACT_WIZARD_STEP_BAR_HEIGHT + 1.0))
        .into();
    }

    {
        let mut r = row![]
            .spacing(0)
            .align_y(iced::Alignment::Center)
            .padding([8, 24])
            .height(Length::Fixed(WIZARD_STEP_BAR_HEIGHT));

        for (i, label) in labels.iter().enumerate() {
            if i > 0 {
                let completed = i <= current;
                let connector = container(Space::new().width(Length::Fixed(12.0)))
                    .width(Length::Fill)
                    .height(2)
                    .style(move |t: &Theme| {
                        let p = pal_of(t);
                        let color = if completed {
                            p.primary
                        } else {
                            p.outline_variant
                        };
                        container::Style {
                            background: Some(color.into()),
                            ..Default::default()
                        }
                    });
                r = r.push(container(connector).padding([0, 10]).width(Length::Fill));
            }

            let state = wizard_step_state(i, current);
            let marker_text = if state == WizardStepState::Completed {
                "\u{2713}".to_string()
            } else {
                (i + 1).to_string()
            };

            let marker = container(text(marker_text).size(12).center().style(move |t: &Theme| {
                let p = pal_of(t);
                let color = match state {
                    WizardStepState::Completed => p.on_primary_container,
                    WizardStepState::Active => p.on_primary,
                    WizardStepState::Upcoming => p.on_surface_variant,
                };
                iced::widget::text::Style { color: Some(color) }
            }))
            .width(26)
            .height(26)
            .align_x(iced::alignment::Horizontal::Center)
            .align_y(iced::alignment::Vertical::Center)
            .style(move |t: &Theme| {
                let p = pal_of(t);
                let (background, border_color) = match state {
                    WizardStepState::Completed => (p.primary_container, p.primary_container),
                    WizardStepState::Active => (p.primary, p.primary),
                    WizardStepState::Upcoming => (p.surface_container_high, p.outline_variant),
                };
                container::Style {
                    background: Some(background.into()),
                    border: iced::Border {
                        color: border_color,
                        width: 1.0,
                        radius: theme::shape::FULL.into(),
                    },
                    ..Default::default()
                }
            });

            let mut label_node = text(label.clone())
                .size(12)
                .wrapping(iced::widget::text::Wrapping::None)
                .style(move |t: &Theme| {
                    let p = pal_of(t);
                    let color = match state {
                        WizardStepState::Completed => p.on_primary_container,
                        WizardStepState::Active => p.on_surface,
                        WizardStepState::Upcoming => p.on_surface_variant,
                    };
                    iced::widget::text::Style { color: Some(color) }
                });
            if state == WizardStepState::Active {
                label_node = label_node.font(theme::emphasis::medium());
            }
            let step_node: Element<'static, Message> = row![marker, label_node]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into();
            r = r.push(step_node);
        }

        column![
            container(r)
                .width(Length::Fill)
                // The step bar reads as part of the content area, not as
                // shell chrome, so it takes the body background rather than
                // the surface the app bar and status bar share.
                .style(|t: &Theme| container::Style {
                    background: Some(pal_of(t).background.into()),
                    ..Default::default()
                }),
            widget::rule::horizontal(1).style(shell_rule_style),
        ]
        .height(Length::Fixed(WIZARD_STEP_BAR_HEIGHT + 1.0))
        .into()
    }
}

/// Execution screens carry phase position in their checklist, so reserving
/// the normal setup-step bar would repeat the same hierarchy twice.
pub(crate) fn empty_wizard_step_bar() -> Element<'static, Message> {
    Space::new().height(0).into()
}

/// Lines of step guidance the fixed-height app bars show before cutting.
const SUBTITLE_MAX_LINES: usize = 2;

/// Compact desktop top app bar for a screen or wizard title/description.
pub(crate) fn large_top_app_bar<'a>(
    title: String,
    subtitle: Option<String>,
) -> Element<'a, Message> {
    large_top_app_bar_with_chip(title, subtitle, false)
}

/// [`large_top_app_bar`] with the "Writes to Device" chip at the right end when
/// `writes_to_device` is set.
fn large_top_app_bar_with_chip<'a>(
    title: String,
    subtitle: Option<String>,
    writes_to_device: bool,
) -> Element<'a, Message> {
    let padding = iced::Padding {
        top: 5.0,
        right: 24.0,
        bottom: 5.0,
        left: 24.0,
    };
    let content_min_height = WIZARD_TOP_APP_BAR_HEIGHT - padding.top - padding.bottom;
    // The subtitle sits beside the title and may wrap to two lines. Its box is
    // fixed at two line heights, so longer guidance is cut rather than growing
    // the bar, and a single line stays vertically centred beside the title.
    let mut content = row![
        text(title)
            .size(theme::text_size::TITLE_LARGE)
            .font(theme::emphasis::medium())
            .line_height(28.0 / 22.0)
            .style(on_surface_style)
            .wrapping(iced::widget::text::Wrapping::None)
    ]
    .spacing(14)
    .width(Length::Fill)
    .align_y(iced::Alignment::Center);

    let has_subtitle = subtitle.as_ref().is_some_and(|s| !s.trim().is_empty());
    if let Some(subtitle) = subtitle.filter(|s| !s.trim().is_empty()) {
        content = content.push(
            text(subtitle)
                .size(theme::text_size::BODY_SMALL)
                .line_height(16.0 / 12.0)
                .style(muted_style)
                .width(Length::Fill)
                .height(Length::Fixed(SUBTITLE_MAX_LINES as f32 * 16.0))
                .align_y(iced::alignment::Vertical::Center)
                .wrapping(iced::widget::text::Wrapping::Word),
        );
    }
    content = push_writes_chip(content, writes_to_device, has_subtitle);

    column![
        container(
            row![
                Space::new().height(Length::Fixed(content_min_height)),
                container(content)
                    .width(Length::Fill)
                    .max_width(WIZARD_TOP_APP_BAR_MAX_WIDTH),
            ]
            // At 64px this is M3's small top app bar, not the large variant,
            // so the title is centred in the bar rather than baseline-aligned.
            .align_y(iced::Alignment::Center)
        )
        .width(Length::Fill)
        .height(Length::Fixed(WIZARD_TOP_APP_BAR_HEIGHT))
        .padding(padding)
        .align_x(iced::Alignment::Start)
        .style(|t: &Theme| panel_bg(t)),
        widget::rule::horizontal(1).style(shell_rule_style),
    ]
    .into()
}

/// Pill that marks a tool as one that writes to the device: alert glyph and the
/// words, on the error role, so the mark never rests on colour alone.
pub(crate) fn writes_to_device_chip() -> Element<'static, Message> {
    let color = |t: &Theme| iced::widget::text::Style {
        color: Some(pal_of(t).error),
    };
    container(
        row![
            icon::banner_error().size(14).style(color),
            text(ltbox_core::i18n::tr("adv_writes_chip").to_string())
                .size(theme::text_size::LABEL_SMALL)
                .wrapping(iced::widget::text::Wrapping::None)
                .style(color),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center),
    )
    .padding([3, 10])
    .style(|t: &Theme| {
        let p = pal_of(t);
        container::Style {
            background: Some(p.surface_container_high.into()),
            border: iced::Border {
                color: p.error,
                width: 1.0,
                radius: theme::shape::FULL.into(),
            },
            ..Default::default()
        }
    })
    .into()
}

/// Append the app-bar chip to the bar's content row, pushed to the right edge
/// when no subtitle already fills the row.
fn push_writes_chip<'a>(
    content: iced::widget::Row<'a, Message>,
    writes_to_device: bool,
    has_subtitle: bool,
) -> iced::widget::Row<'a, Message> {
    if !writes_to_device {
        return content;
    }
    let content = if has_subtitle {
        content
    } else {
        content.push(Space::new().width(Length::Fill))
    };
    content.push(writes_to_device_chip())
}

/// Wizard app bar for the flow title and optional step guidance. Expanded
/// layouts put the title and up to two lines of guidance side by side;
/// Compact retains the stacked 64 px bar.
pub(crate) fn wizard_action_bar<'a>(
    size_class: WindowSizeClass,
    title: String,
    subtitle: Option<String>,
) -> Element<'a, Message> {
    wizard_action_bar_with_chip(size_class, title, subtitle, false)
}

/// [`wizard_action_bar`] for a tool that writes to the device: the same
/// "Writes to Device" chip as the Advanced grid sits at the right of the bar,
/// so the mark stays visible inside the tool. Callers pass
/// `AdvAction::writes_to_device()`.
pub(crate) fn wizard_action_bar_with_chip<'a>(
    size_class: WindowSizeClass,
    title: String,
    subtitle: Option<String>,
    writes_to_device: bool,
) -> Element<'a, Message> {
    if size_class == WindowSizeClass::Compact {
        return large_top_app_bar_with_chip(title, subtitle, writes_to_device);
    }

    let title = text(title)
        .size(theme::text_size::TITLE_LARGE)
        .font(theme::emphasis::medium())
        .line_height(1.0)
        .style(on_surface_style)
        .wrapping(iced::widget::text::Wrapping::None);
    let mut content = row![title]
        .spacing(14)
        .width(Length::Fill)
        .align_y(iced::Alignment::Center);
    let has_subtitle = subtitle.as_ref().is_some_and(|s| !s.trim().is_empty());
    if let Some(subtitle) = subtitle.filter(|s| !s.trim().is_empty()) {
        content = content.push(
            text(subtitle)
                .size(theme::text_size::BODY_SMALL)
                .line_height(16.0 / 12.0)
                .style(muted_style)
                .width(Length::Fill)
                .height(Length::Fixed(SUBTITLE_MAX_LINES as f32 * 16.0))
                .align_y(iced::alignment::Vertical::Center)
                .wrapping(iced::widget::text::Wrapping::Word),
        );
    }
    content = push_writes_chip(content, writes_to_device, has_subtitle);

    column![
        container(content)
            .width(Length::Fill)
            .height(Length::Fixed(WIZARD_TOP_APP_BAR_HEIGHT))
            .padding([0, 24])
            .align_y(iced::alignment::Vertical::Center)
            .style(|t: &Theme| panel_bg(t)),
        widget::rule::horizontal(1).style(shell_rule_style),
    ]
    .into()
}

/// Put the current step name at the top of the wizard content area. The
/// app bar names the flow; this heading names the step within that flow.
pub(crate) fn wizard_step_body<'a>(
    title: String,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    column![
        container(
            text(title)
                .size(theme::text_size::TITLE_MEDIUM)
                .font(theme::emphasis::medium())
                .style(on_surface_style)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
        )
        .padding(iced::Padding {
            top: 18.0,
            right: 24.0,
            bottom: 0.0,
            left: 24.0,
        })
        .width(Length::Fill),
        body,
    ]
    .spacing(0)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}
