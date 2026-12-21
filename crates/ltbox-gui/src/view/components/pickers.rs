use super::*;
use iced::widget::column;

/// Add 8px to the step frame's 16px gap so picker fields sit 24px below the title.
pub(crate) const PICKER_BODY_PADDING: iced::Padding = iced::Padding {
    top: 8.0,
    right: 28.0,
    bottom: 28.0,
    left: 28.0,
};

impl App {
    pub(crate) fn wizard_picker_row(
        &self,
        path: Option<&str>,
        kind: PickerPathKind,
        select: Option<Message>,
        clear: Option<Message>,
    ) -> Element<'static, Message> {
        let mut controls = row![
            picker_path_field(path, self.t(kind.placeholder_key()).to_string(), false,),
            picker_action_button(self.t("btn_pick").to_string(), select, true),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .width(Length::Fill);
        if let Some(clear) = clear {
            controls = controls.push(picker_action_button(
                self.t("btn_clear").to_string(),
                Some(clear),
                false,
            ));
        }
        controls.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerPathKind {
    File,
    Folder,
}

impl PickerPathKind {
    fn placeholder_key(self) -> &'static str {
        match self {
            Self::File => "picker_no_file_selected",
            Self::Folder => "picker_no_folder_selected",
        }
    }
}
impl App {
    pub(crate) fn picker_recent_list<F>(
        &self,
        items: &[String],
        on_pick: F,
        label_key: &str,
        is_file_picker: bool,
    ) -> Element<'_, Message>
    where
        F: Fn(String) -> Message,
    {
        if items.is_empty() {
            return column![].into();
        }
        // The connected tablet's canonical model, when it is known. Without it
        // no row can be called a match or a mismatch, so none is.
        let device_model = (!self.skip_model_check
            && self.device.connection != ConnectionStatus::None)
            .then(|| ltbox_core::model::known_model(&self.device.model))
            .flatten();
        let mut entries: Vec<RecentEntry<'_>> = self
            .recent_paths
            .visible(items)
            .into_iter()
            .map(|path| RecentEntry::new(path, device_model))
            .collect();
        // Stable: entries for the connected model first, recency order otherwise.
        entries.sort_by_key(|entry| entry.model_match != Some(true));
        let exists = |path: &String| {
            if is_file_picker {
                std::path::Path::new(path).is_file()
            } else {
                std::path::Path::new(path).is_dir()
            }
        };
        // The menu forgets list entries only; nothing on disk is touched.
        let all_paths = items.to_vec();
        let missing_paths: Vec<String> =
            items.iter().filter(|path| !exists(path)).cloned().collect();
        let clear_menu = iced::widget::pick_list(
            [RecentClear::Missing, RecentClear::All],
            None::<RecentClear>,
            move |choice| {
                Message::RecentClear(match choice {
                    RecentClear::Missing => missing_paths.clone(),
                    RecentClear::All => all_paths.clone(),
                })
            },
        )
        // No label: the path field's own "Clear" sits right above. The trash
        // handle is the whole control at rest, with the name in its tooltip.
        .placeholder(String::new())
        .handle(iced::widget::pick_list::Handle::Static(
            iced::widget::pick_list::Icon {
                font: iced::Font::with_name("lucide"),
                code_point: recent_clear_glyph(),
                size: Some(16.0.into()),
                line_height: iced::widget::text::LineHeight::default(),
                shaping: iced::widget::text::Shaping::Basic,
            },
        ))
        .text_size(theme::text_size::BODY_SMALL)
        .padding(iced::Padding {
            top: 4.0,
            right: 2.0,
            bottom: 4.0,
            left: 8.0,
        })
        .style(recent_clear_style)
        .menu_style(m3_pick_list_menu_style);
        let clear_menu = iced::widget::tooltip(
            clear_menu,
            container(text(self.t("btn_clear").to_string()).size(11.0))
                .padding([6, 10])
                .style(|t: &Theme| theme::tooltip_style(t, theme::shape::SM)),
            iced::widget::tooltip::Position::Top,
        );
        let mut rows = column![].spacing(0).width(Length::Fill);
        for (index, entry) in entries.into_iter().enumerate() {
            let path = entry.path;
            if index > 0 {
                rows = rows.push(iced::widget::rule::horizontal(1).style(|t: &Theme| {
                    iced::widget::rule::Style {
                        color: pal_of(t).outline_variant,
                        radius: 0.0.into(),
                        fill_mode: iced::widget::rule::FillMode::Full,
                        snap: true,
                    }
                }));
            }
            let exists = exists(path);
            let foreground = |t: &Theme| pal_of(t).on_surface_variant;
            let message = exists.then(|| on_pick(path.clone()));
            let (name, parent) = (entry.name.to_string(), entry.parent.to_string());
            let path_text = iced::widget::responsive(move |size| {
                let width = (size.width - 8.0).max(0.0);
                let mut lines = column![
                    text(elide_path_middle(&name, width))
                        .font(theme::mono_font())
                        .size(theme::text_size::BODY_SMALL)
                        .style(on_surface_style)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::None),
                ]
                .spacing(2)
                .width(Length::Fill);
                if !parent.is_empty() {
                    lines = lines.push(
                        text(elide_path_middle_at(
                            &parent,
                            width,
                            theme::text_size::LABEL_SMALL,
                        ))
                        .font(theme::mono_font())
                        .size(theme::text_size::LABEL_SMALL)
                        .style(muted_style)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::None),
                    );
                }
                container(lines)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(iced::Padding {
                        right: 8.0,
                        ..Default::default()
                    })
                    .align_y(iced::Alignment::Center)
                    .clip(true)
                    .into()
            });
            let mut content = row![
                lucide_icon(
                    if is_file_picker {
                        icon::recent_file()
                    } else {
                        icon::fab_open_folder()
                    },
                    17.0,
                    foreground
                ),
                path_text,
            ]
            .spacing(11)
            .align_y(iced::Alignment::Center)
            .width(Length::Fill);
            // A missing entry cannot be picked, so its model says nothing useful.
            if exists && let Some(model) = entry.model {
                let tone = if entry.model_match == Some(true) {
                    RecentChipTone::Match
                } else {
                    RecentChipTone::Neutral
                };
                content = content.push(recent_row_chip(model.to_string(), tone));
            }
            if exists && entry.model_match == Some(false) {
                content = content.push(recent_row_chip(
                    self.t("recent_model_mismatch").to_string(),
                    RecentChipTone::Mismatch,
                ));
            }
            if !exists {
                content = content.push(
                    text(
                        self.t(if is_file_picker {
                            "recent_missing_file"
                        } else {
                            "recent_missing_folder"
                        })
                        .to_string(),
                    )
                    .size(theme::text_size::LABEL_SMALL)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .style(|t: &Theme| iced::widget::text::Style {
                        color: Some(pal_of(t).error),
                    }),
                );
            }
            rows = rows.push(
                button(
                    container(content)
                        .height(Length::Fill)
                        .align_y(iced::Alignment::Center)
                        .width(Length::Fill),
                )
                .on_press_maybe(message)
                .height(RECENT_ROW_HEIGHT)
                .width(Length::Fill)
                .padding([0, 14])
                .style(move |t: &Theme, status| button::Style {
                    background: (exists && theme::state_alpha(status) > 0.0).then_some(
                        theme::with_alpha(pal_of(t).on_surface, theme::state_alpha(status)).into(),
                    ),
                    text_color: pal_of(t).on_surface,
                    ..Default::default()
                }),
            );
        }
        column![
            row![
                lucide_icon(icon::history(), 12.0, |t: &Theme| pal_of(t)
                    .on_surface_variant),
                text(self.t(label_key).to_string())
                    .size(theme::text_size::LABEL_SMALL)
                    .font(theme::emphasis::medium())
                    .style(muted_style),
                Space::new().width(Length::Fill),
                clear_menu,
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
            container(rows)
                .width(Length::Fill)
                .clip(true)
                .style(|t: &Theme| container::Style {
                    border: iced::Border {
                        color: pal_of(t).outline_variant,
                        width: 1.0,
                        radius: theme::shape::MD.into()
                    },
                    ..Default::default()
                }),
        ]
        .spacing(8)
        .padding(iced::Padding {
            top: 16.0,
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }
}
const PICKER_PATH_HEIGHT: f32 = 36.0;

/// What the recent list's Clear menu forgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecentClear {
    /// Entries whose file or folder is gone.
    Missing,
    All,
}

impl std::fmt::Display for RecentClear {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            ltbox_core::i18n::tr(match self {
                Self::Missing => "recent_clear_missing",
                Self::All => "recent_clear_all",
            })
        )
    }
}

/// Code point of the menu's trash handle, read from the generated icon table
/// so it follows `fonts/lucide.toml`.
fn recent_clear_glyph() -> char {
    icon::ALL_ICONS
        .iter()
        .find(|(name, _)| *name == "recent_clear")
        .and_then(|(_, code)| code.chars().next())
        .unwrap_or('\u{E18E}')
}

/// The Clear menu at rest is a compact supplementary action: only its trash
/// handle shows, in the accent while hovered or open. The control is as wide
/// as its menu, so a state layer would paint an empty slab beside the icon.
fn recent_clear_style(
    t: &Theme,
    status: iced::widget::pick_list::Status,
) -> iced::widget::pick_list::Style {
    let p = pal_of(t);
    let resting = matches!(status, iced::widget::pick_list::Status::Active);
    iced::widget::pick_list::Style {
        text_color: p.on_surface_variant,
        placeholder_color: p.on_surface_variant,
        handle_color: if resting {
            p.on_surface_variant
        } else {
            p.primary
        },
        background: iced::Color::TRANSPARENT.into(),
        border: iced::Border {
            color: iced::Color::TRANSPARENT,
            width: 0.0,
            radius: theme::shape::SM.into(),
        },
    }
}

/// Two text lines (the entry's name, then its parent folder) plus breathing room.
const RECENT_ROW_HEIGHT: f32 = 52.0;

/// One recent path with the model token found in its name, if any.
struct RecentEntry<'a> {
    path: &'a String,
    /// Row title: the last component, widened to start at the folder that
    /// names the model when that is an ancestor (`TB520FU_…\image`).
    name: &'a str,
    /// The rest of the path, shown under the title.
    parent: &'a str,
    /// First supported model named by the nearest path component naming one.
    model: Option<&'static str>,
    /// `Some` only when both a token and the connected model are known; an
    /// absent token or an unknown device is never a match.
    model_match: Option<bool>,
}

impl<'a> RecentEntry<'a> {
    fn new(path: &'a String, device_model: Option<&'static str>) -> Self {
        // Firmware folders end in a generic `image` and loaders carry no model
        // in their file name, so the token is looked for up the path, nearest
        // component first.
        let mut rest = path.as_str();
        let named = loop {
            let (component, above) = split_recent_path(rest);
            if let Some(model) = ltbox_core::model::fingerprint_models(component).next() {
                break Some((component, above, model));
            }
            if above.is_empty() || above.len() >= rest.len() {
                break None;
            }
            rest = above;
        };
        let Some((component, above, model)) = named else {
            let (name, parent) = split_recent_path(path);
            return Self {
                path,
                name,
                parent,
                model: None,
                model_match: None,
            };
        };
        let model_match = device_model
            .map(|device| ltbox_core::model::fingerprint_model_match(component, device));
        Self {
            path,
            name: &path[rest.len() - component.len()..],
            parent: above,
            model: Some(model),
            model_match,
        }
    }
}

#[cfg(test)]
mod recent_entry_tests {
    use super::RecentEntry;

    type Parts = (String, String, Option<&'static str>, Option<bool>);

    fn entry(path: &str, device: Option<&'static str>) -> Parts {
        let path = path.to_string();
        let entry = RecentEntry::new(&path, device);
        (
            entry.name.to_string(),
            entry.parent.to_string(),
            entry.model,
            entry.model_match,
        )
    }

    #[test]
    fn model_is_read_from_the_folder_above_a_generic_leaf() {
        let (name, parent, model, matches) = entry(
            r"D:\Firmware\TB323FU_ZUXOS_1.5.10.183\image",
            Some("TB520FU"),
        );
        assert_eq!(name, r"TB323FU_ZUXOS_1.5.10.183\image");
        assert_eq!(parent, r"D:\Firmware");
        assert_eq!(model, Some("TB323FU"));
        assert_eq!(matches, Some(false));
    }

    #[test]
    fn loader_file_takes_the_model_of_its_firmware_folder() {
        let (name, parent, model, matches) = entry(
            "/home/u/TB520FU_ROW/image/xbl_s_devprg_ns.melf",
            Some("TB520FU"),
        );
        assert_eq!(name, "TB520FU_ROW/image/xbl_s_devprg_ns.melf");
        assert_eq!(parent, "/home/u");
        assert_eq!(model, Some("TB520FU"));
        assert_eq!(matches, Some(true));
    }

    #[test]
    fn nearest_component_wins_and_a_named_leaf_is_unchanged() {
        let (name, parent, model, _) = entry(r"D:\TB520FU\TB323FU_fw", None);
        assert_eq!(name, "TB323FU_fw");
        assert_eq!(parent, r"D:\TB520FU");
        assert_eq!(model, Some("TB323FU"));
    }

    #[test]
    fn path_without_a_model_keeps_its_last_component_and_no_verdict() {
        let (name, parent, model, matches) = entry(r"C:\Users\u\image", Some("TB520FU"));
        assert_eq!(name, "image");
        assert_eq!(parent, r"C:\Users\u");
        assert_eq!(model, None);
        assert_eq!(matches, None);
        assert_eq!(entry(r"C:\", Some("TB520FU")).0, r"C:\");
        assert_eq!(entry("/", None).0, "/");
    }
}

/// Split a path into its last component and the parent that holds it. A
/// trailing separator stays with the last component; a bare root or a single
/// component has an empty parent.
fn split_recent_path(path: &str) -> (&str, &str) {
    let is_sep = |c: char| c == '/' || c == '\\';
    let body = path.trim_end_matches(is_sep);
    match body.rfind(is_sep) {
        Some(index) => {
            let parent = &path[..index];
            // Keep the root's own separator: `C:\`, `/`.
            let parent = if parent.is_empty() || parent.ends_with(':') {
                &path[..=index]
            } else {
                parent
            };
            (&path[index + 1..], parent)
        }
        None => (path, ""),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecentChipTone {
    Neutral,
    Match,
    Mismatch,
}

/// Read-only pill on a recent row: the model token found in the entry's name,
/// or the error-role "Different model" mark with its alert glyph, so the
/// mismatch never rests on colour alone.
fn recent_row_chip(label: String, tone: RecentChipTone) -> Element<'static, Message> {
    let color = move |t: &Theme| match tone {
        RecentChipTone::Neutral => pal_of(t).on_surface_variant,
        RecentChipTone::Match => pal_of(t).success,
        RecentChipTone::Mismatch => pal_of(t).error,
    };
    let mut content = row![].spacing(4).align_y(iced::Alignment::Center);
    if tone == RecentChipTone::Mismatch {
        content = content.push(icon::banner_error().size(12).style(move |t: &Theme| {
            iced::widget::text::Style {
                color: Some(color(t)),
            }
        }));
    }
    content = content.push(
        text(label)
            .size(theme::text_size::LABEL_SMALL)
            .wrapping(iced::widget::text::Wrapping::None)
            .style(move |t: &Theme| iced::widget::text::Style {
                color: Some(color(t)),
            }),
    );
    container(content)
        .padding([2, 8])
        .style(move |t: &Theme| {
            let p = pal_of(t);
            let mismatch = tone == RecentChipTone::Mismatch;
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

/// Fewest units the last component keeps beside a root before the root is
/// dropped in favour of a longer piece of the name itself.
const ELIDE_MIN_COMPONENT_UNITS: usize = 12;

/// Shorten a path set in the monospace face at `BODY_SMALL` to `width`.
pub(crate) fn elide_path_middle(path: &str, width: f32) -> String {
    elide_path_middle_at(path, width, theme::text_size::BODY_SMALL)
}

/// Shorten a path set in the monospace face at `size` to `width` by whole
/// components. The root stays, and as many trailing components as fit stay
/// beside it; the parents dropped between them collapse into one ellipsis.
/// Only a last component that cannot fit alone is cut, in its middle, so its
/// head and tail both remain.
pub(crate) fn elide_path_middle_at(path: &str, width: f32, size: f32) -> String {
    // Monospace Latin glyphs occupy roughly 0.6em; CJK glyphs occupy one em.
    let budget = (width / (size * 0.62)).floor().max(1.0) as usize;
    let chars: Vec<char> = path.chars().collect();
    let units = |c: char| if c as u32 >= 0x1100 { 2usize } else { 1usize };
    let measure = |part: &[char]| part.iter().map(|c| units(*c)).sum::<usize>();
    if measure(&chars) <= budget {
        return path.to_string();
    }
    let is_sep = |c: char| c == '/' || c == '\\';
    let prefix_len = if chars.get(1) == Some(&':') {
        3.min(chars.len())
    } else if chars.first().is_some_and(|c| is_sep(*c)) {
        if chars.get(1) == chars.first() {
            chars
                .iter()
                .enumerate()
                .skip(2)
                .filter(|(_, c)| is_sep(**c))
                .nth(1)
                .map(|(i, _)| i + 1)
                .unwrap_or(2)
        } else {
            1
        }
    } else {
        0
    };
    let prefix = &chars[..prefix_len];
    let rest = &chars[prefix_len..];
    // A trailing separator belongs to the last component.
    let body_end = rest
        .iter()
        .rposition(|c| !is_sep(*c))
        .map_or(0, |index| index + 1);
    let last_start = rest[..body_end]
        .iter()
        .rposition(|c| is_sep(*c))
        .map_or(0, |index| index + 1);
    // Where each component after the first begins, outermost first, so the
    // first start that fits keeps the most trailing components.
    let starts: Vec<usize> = rest[..body_end]
        .iter()
        .enumerate()
        .filter(|(_, c)| is_sep(**c))
        .map(|(index, _)| index + 1)
        .collect();
    let last = &rest[last_start..];

    // `parents_sep` is the separator that follows the ellipsis standing in for
    // the dropped parents; the ellipsis is budgeted as one unit.
    let join = |prefix: &[char], parents_sep: Option<char>, tail: &[char]| -> Option<String> {
        let used = measure(prefix) + parents_sep.map_or(0, |_| 2) + measure(tail);
        if used > budget {
            return None;
        }
        let mut shown: String = prefix.iter().collect();
        if let Some(sep) = parents_sep {
            shown.push('…');
            shown.push(sep);
        }
        shown.extend(tail.iter());
        Some(shown)
    };
    let keep_trailing = |prefix: &[char]| {
        starts
            .iter()
            .find_map(|&start| join(prefix, Some(rest[start - 1]), &rest[start..]))
    };
    if let Some(shown) = keep_trailing(prefix) {
        return shown;
    }
    // A root wider than the budget (long UNC names) is the first thing to go,
    // and with it gone every component after it is a candidate, the first too.
    if let Some(&root_sep) = prefix.last().filter(|c| is_sep(**c))
        && body_end > 0
        && let Some(shown) = join(&[], Some(root_sep), rest)
    {
        return shown;
    }
    if !prefix.is_empty()
        && let Some(shown) = keep_trailing(&[])
    {
        return shown;
    }

    // The last component alone is too wide: keep its head and its tail.
    let prefix = if measure(prefix) + 1 + ELIDE_MIN_COMPONENT_UNITS <= budget {
        prefix
    } else {
        &[]
    };
    let name = if last.is_empty() { rest } else { last };
    let avail = budget.saturating_sub(measure(prefix) + 1);
    let head_budget = avail.div_ceil(2);
    let mut head_end = 0;
    let mut spent = 0;
    while head_end < name.len() && spent + units(name[head_end]) <= head_budget {
        spent += units(name[head_end]);
        head_end += 1;
    }
    let mut tail_budget = avail - spent;
    let mut tail_start = name.len();
    while tail_start > head_end && units(name[tail_start - 1]) <= tail_budget {
        tail_budget -= units(name[tail_start - 1]);
        tail_start -= 1;
    }
    let mut shown: String = prefix.iter().collect();
    shown.extend(name[..head_end].iter());
    shown.push('…');
    shown.extend(name[tail_start..].iter());
    shown
}

pub(crate) fn picker_path_field(
    value: Option<&str>,
    placeholder: String,
    filled_background: bool,
) -> Element<'static, Message> {
    let value = value.map(str::to_string);
    let selected = value.is_some();
    // Elide against the width the field actually gets, not an estimate.
    let path = iced::widget::responsive(move |size| {
        let shown = value
            .as_deref()
            .map(|path| elide_path_middle(path, size.width))
            .unwrap_or_else(|| placeholder.clone());
        let label = text(shown)
            .size(if selected {
                theme::text_size::BODY_SMALL
            } else {
                theme::text_size::BODY_MEDIUM
            })
            .font_maybe(selected.then_some(theme::mono_font()))
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Left)
            .wrapping(iced::widget::text::Wrapping::None)
            .style(move |t: &Theme| iced::widget::text::Style {
                color: Some(if selected {
                    pal_of(t).on_surface
                } else {
                    pal_of(t).on_surface_variant
                }),
            });
        container(label)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(iced::alignment::Vertical::Center)
            .into()
    });
    container(path)
        .width(Length::Fill)
        .height(Length::Fixed(PICKER_PATH_HEIGHT))
        .padding([0, 12])
        .clip(true)
        .style(move |t: &Theme| container::Style {
            background: filled_background.then_some(pal_of(t).background.into()),
            border: iced::Border {
                color: pal_of(t).outline,
                width: 1.0,
                radius: theme::shape::SM.into(),
            },
            ..Default::default()
        })
        .into()
}

pub(crate) fn picker_action_button(
    label: String,
    message: Option<Message>,
    outlined: bool,
) -> Element<'static, Message> {
    button(
        container(
            text(label)
                .size(theme::text_size::BODY_SMALL)
                .wrapping(iced::widget::text::Wrapping::None),
        )
        .height(Length::Fill)
        .align_y(iced::alignment::Vertical::Center),
    )
    .on_press_maybe(message)
    .height(Length::Fixed(PICKER_PATH_HEIGHT))
    .padding([0, 12])
    .style(move |t: &Theme, status| {
        let p = pal_of(t);
        let alpha = theme::state_alpha(status);
        button::Style {
            background: (alpha > 0.0).then_some(with_alpha(p.on_surface, alpha).into()),
            text_color: if status == button::Status::Disabled {
                with_alpha(p.on_surface, 0.38)
            } else {
                p.on_surface
            },
            border: iced::Border {
                color: if outlined {
                    p.outline
                } else {
                    iced::Color::TRANSPARENT
                },
                width: if outlined { 1.0 } else { 0.0 },
                radius: theme::button_radius(status).into(),
            },
            ..Default::default()
        }
    })
    .into()
}
impl App {
    /// Hint for the loader picker: the manifest (.xml / .x) hint when the model
    /// needs a Sahara manifest, the standard .melf hint for a known model, else the
    /// generic .melf / .xml / .x hint (no device or unknown model).
    pub(crate) fn loader_picker_subtitle(&self) -> String {
        let key = if self.device.connection == ConnectionStatus::None {
            "loader_picker_subtitle_unknown"
        } else if self.requires_sahara_manifest() {
            "loader_picker_subtitle_manifest"
        } else if self.device.model.is_empty() {
            "loader_picker_subtitle_unknown"
        } else {
            "loader_picker_subtitle_standard"
        };
        self.t(key).to_string()
    }

    /// Center single-pane pickers within the shared wizard width limit.
    pub(crate) fn wizard_picker_step<'a>(
        &self,
        title: String,
        body: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let size = self.window_size_class();
        let width = self.window_size.0
            - if size == WindowSizeClass::Expanded {
                SIDEBAR_EXPANDED_WIDTH
            } else {
                SIDEBAR_RAIL_WIDTH
            };
        container(
            container(wizard_step_body(title, body))
                .width(Length::Fixed(width.clamp(1.0, WIZARD_LIST_MAX_WIDTH)))
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced::alignment::Horizontal::Center)
        .into()
    }
}

#[cfg(test)]
mod picker_path_tests {
    use super::elide_path_middle;

    const DEMO_FIRMWARE: &str =
        "/Users/ltbox/Firmware/TB520FU_ROW_OPEN_USER_Q00002.0_W_ZUI_17.5.10.096_ST_251127";
    const DEMO_LAST: &str = "TB520FU_ROW_OPEN_USER_Q00002.0_W_ZUI_17.5.10.096_ST_251127";

    fn budget(width: f32) -> usize {
        (width / (crate::theme::text_size::BODY_SMALL * 0.62))
            .floor()
            .max(1.0) as usize
    }

    fn units(shown: &str) -> usize {
        shown
            .chars()
            .map(|c| {
                if c == '…' || (c as u32) < 0x1100 {
                    1
                } else {
                    2
                }
            })
            .sum()
    }

    #[test]
    fn whole_components_survive_and_parents_collapse_into_one_ellipsis() {
        let path = r"D:\Firmware\SomeLongDeviceName\SomeLongBuildName\image";
        assert_eq!(elide_path_middle(path, 2000.0), path);
        // Root plus the last two components when they fit.
        assert_eq!(
            elide_path_middle(path, 260.0),
            r"D:\…\SomeLongBuildName\image"
        );
        // Then root plus the last component.
        assert_eq!(elide_path_middle(path, 180.0), r"D:\…\image");
        assert_eq!(
            elide_path_middle("/Users/ltbox/Firmware/build/image", 200.0),
            "/…/Firmware/build/image"
        );
    }

    #[test]
    fn spare_width_keeps_every_trailing_component_that_fits() {
        let path = r"D:\Firmware\TB322FC\ZUI_17.0.10.308_ST_250115\image\vendor_boot.img";
        // 60 units: the four trailing components fill the field exactly.
        let shown = elide_path_middle(path, 450.0);
        assert_eq!(budget(450.0), 60);
        assert_eq!(
            shown,
            r"D:\…\TB322FC\ZUI_17.0.10.308_ST_250115\image\vendor_boot.img"
        );
        // One unit less drops the outermost of them, never one in the middle.
        assert_eq!(
            elide_path_middle(path, 440.0),
            r"D:\…\ZUI_17.0.10.308_ST_250115\image\vendor_boot.img"
        );
        // A smaller face fits more of the same path into the same width.
        assert_eq!(
            super::elide_path_middle_at(path, 440.0, crate::theme::text_size::LABEL_SMALL),
            r"D:\…\TB322FC\ZUI_17.0.10.308_ST_250115\image\vendor_boot.img"
        );
    }

    #[test]
    fn firmware_folder_keeps_its_model_token_at_every_width() {
        let last_start = DEMO_FIRMWARE.rfind('/').unwrap() + 1;
        assert_eq!(&DEMO_FIRMWARE[last_start..], DEMO_LAST);
        for width in [700.0_f32, 520.0, 400.0, 300.0, 200.0] {
            let shown = elide_path_middle(DEMO_FIRMWARE, width);
            assert!(units(&shown) <= budget(width), "{width}: {shown}");
            let tail = shown.rsplit('/').next().unwrap();
            assert!(tail.starts_with("TB520FU"), "{width}: {shown}");
        }
        // Wide enough for the folder but not for its parents: whole folder kept.
        assert_eq!(
            elide_path_middle(DEMO_FIRMWARE, 520.0),
            format!("/…/{DEMO_LAST}")
        );
        // Too narrow for the folder: head and tail of the name both remain.
        let shown = elide_path_middle(DEMO_FIRMWARE, 300.0);
        assert!(shown.contains('…') && shown.ends_with("251127"), "{shown}");
    }

    #[test]
    fn unix_unc_and_unicode_roots_survive_elision() {
        assert_eq!(
            elide_path_middle("/home/user/firmware/verylongbuild/image", 100.0),
            "/…/image"
        );
        assert!(
            elide_path_middle(r"\\server\share\firmware\longbuild\image", 230.0)
                .starts_with(r"\\server\share\")
        );
        // An oversized root goes first; the folder right after it may stay.
        assert_eq!(budget(45.0), 6);
        assert_eq!(elide_path_middle(r"\\longserver\share\a\b", 45.0), r"…\a\b");
        let result = elide_path_middle("D:/펌웨어/아주긴폴더이름/이미지.img", 120.0);
        assert!(result.starts_with("D:/"));
        assert!(result.ends_with(".img"));
    }

    #[test]
    fn oversized_unc_roots_and_tiny_widths_stay_within_the_path_budget() {
        let path = format!(
            r"\\{}\{}\image.img",
            "server".repeat(200),
            "공유".repeat(200)
        );
        let paths = [
            path.as_str(),
            DEMO_FIRMWARE,
            r"D:\a\b\c\d",
            "relative/dir/name",
            "/trailing/dir/slash/",
            "/",
        ];
        for path in paths {
            for width in [0.0_f32, 1.0, 20.0, 100.0, 240.0] {
                let shown = elide_path_middle(path, width);
                assert!(units(&shown) <= budget(width), "{width}: {shown}");
            }
        }
    }
}
