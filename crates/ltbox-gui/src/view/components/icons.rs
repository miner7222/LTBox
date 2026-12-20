use super::*;

pub(crate) fn svg_icon(bytes: &'static [u8], size: f32) -> Element<'static, Message> {
    iced::widget::svg(iced::widget::svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .into()
}

static SKROOT_ICON_HANDLE: std::sync::LazyLock<iced::widget::image::Handle> =
    std::sync::LazyLock::new(|| {
        iced::widget::image::Handle::from_bytes(
            include_bytes!("../../../assets/icons/skroot.png").as_slice(),
        )
    });

pub(crate) fn skroot_icon(size: f32) -> Element<'static, Message> {
    widget::image(SKROOT_ICON_HANDLE.clone())
        .width(size)
        .height(size)
        .content_fit(iced::ContentFit::ScaleDown)
        .into()
}

/// Primary-coloured Lucide icon sized to `size`, for wizard tiles, status
/// markers and confirm-step eyebrows.
pub(crate) fn lucide_primary(
    icon: iced::widget::Text<'static, Theme, iced::Renderer>,
    size: f32,
) -> Element<'static, Message> {
    icon.size(size)
        .style(|t: &Theme| iced::widget::text::Style {
            color: Some(pal_of(t).primary),
        })
        .into()
}

/// Primary-coloured Lucide icon for a single-column wizard row. The row's
/// cross-axis limit can be shorter than Iced's default 1.3x text line box at
/// large icon sizes; use a one-em line box here so the glyph remains centred
/// without changing the shared Lucide helpers used by other surfaces.
pub(crate) fn lucide_list_primary(
    icon: iced::widget::Text<'static, Theme, iced::Renderer>,
    size: f32,
) -> Element<'static, Message> {
    icon.size(size)
        .line_height(1.0)
        .style(|t: &Theme| iced::widget::text::Style {
            color: Some(pal_of(t).primary),
        })
        .into()
}

/// Error-coloured Lucide icon. Pairs with
/// [`wizard_list_option_card_destructive`] so a data-erasing
/// option reads as destructive at the glyph, not just at the border.
pub(crate) fn lucide_error(
    icon: iced::widget::Text<'static, Theme, iced::Renderer>,
    size: f32,
) -> Element<'static, Message> {
    icon.size(size)
        .style(|t: &Theme| iced::widget::text::Style {
            color: Some(pal_of(t).error),
        })
        .into()
}

/// Disabled-state Lucide icon — `on_surface` at 0.38 alpha (M3 disabled
/// content tone). Pass `None` to [`wizard_list_option_card`] so the whole row
/// reads as "not pickable on this device".
pub(crate) fn lucide_disabled(
    icon: iced::widget::Text<'static, Theme, iced::Renderer>,
    size: f32,
) -> Element<'static, Message> {
    icon.size(size)
        .style(|t: &Theme| iced::widget::text::Style {
            color: Some(with_alpha(pal_of(t).on_surface, 0.38)),
        })
        .into()
}

/// Disabled-state counterpart to [`lucide_list_primary`].
pub(crate) fn lucide_list_disabled(
    icon: iced::widget::Text<'static, Theme, iced::Renderer>,
    size: f32,
) -> Element<'static, Message> {
    icon.size(size)
        .line_height(1.0)
        .style(|t: &Theme| iced::widget::text::Style {
            color: Some(with_alpha(pal_of(t).on_surface, 0.38)),
        })
        .into()
}

/// Lucide icon coloured by an arbitrary theme-driven closure. Used
/// where colour depends on widget state (nav active / disabled,
/// op success / failure, title-bar hover).
pub(crate) fn lucide_icon(
    icon: iced::widget::Text<'static, Theme, iced::Renderer>,
    size: f32,
    color: impl Fn(&Theme) -> iced::Color + 'static,
) -> Element<'static, Message> {
    icon.size(size)
        // Without this the glyph carries iced's default 1.3 relative line
        // height, so a 20px icon is laid out in a 26px box and its ink sits
        // below the centre of whatever slot it is aligned in. Pinning the line
        // box to the glyph size makes centring exact.
        .line_height(iced::widget::text::LineHeight::Absolute(size.into()))
        .style(move |t: &Theme| iced::widget::text::Style {
            color: Some(color(t)),
        })
        .into()
}

/// Wrap a wizard icon. Icons already carry their own rounded-rect bg,
/// so no outer border.
pub(crate) fn icon_tile(icon: Element<'static, Message>) -> Element<'static, Message> {
    container(icon).padding(0).into()
}

impl RebootTarget {
    pub(crate) fn icon(self, size: f32) -> Element<'static, Message> {
        let glyph = match self {
            Self::System => icon::reboot_system(),
            Self::Recovery => icon::reboot_recovery(),
            Self::Bootloader => icon::reboot_bootloader(),
            Self::Fastbootd => icon::reboot_fastbootd(),
            Self::Edl => icon::reboot_edl(),
        };
        lucide_list_primary(glyph, size)
    }
}

impl Family {
    pub(crate) fn icon_sized(self, size: f32) -> Element<'static, Message> {
        // Kept as bundled SVG assets — these are per-brand logos, not
        // monochrome glyphs, so Lucide's icon set doesn't cover them.
        let bytes: &'static [u8] = match self {
            Self::Magisk => include_bytes!("../../../assets/icons/magisk.svg"),
            Self::KernelSU => include_bytes!("../../../assets/icons/kernelsu.svg"),
            Self::APatch => include_bytes!("../../../assets/icons/apatch.svg"),
            Self::Skroot => return skroot_icon(size),
        };
        svg_icon(bytes, size)
    }
}

impl Provider {
    /// Provider brand logo at the explicit size used by a compact list row.
    pub(crate) fn icon_sized(self, size: f32) -> Element<'static, Message> {
        // Provider brand logos — kept as bespoke SVG, not Lucide.
        let bytes: &'static [u8] = match self {
            Self::Magisk => include_bytes!("../../../assets/icons/magisk.svg"),
            Self::MagiskForks => include_bytes!("../../../assets/icons/local_magisk.svg"),
            Self::KernelSULocal => include_bytes!("../../../assets/icons/local_ksu.svg"),
            Self::KernelSU => include_bytes!("../../../assets/icons/kernelsu.svg"),
            Self::KernelSUNext => include_bytes!("../../../assets/icons/kernelsu_next.svg"),
            Self::BakaSU => include_bytes!("../../../assets/icons/bakasu.svg"),
            Self::APatch => include_bytes!("../../../assets/icons/apatch.svg"),
        };
        svg_icon(bytes, size)
    }
}

impl RootMode {
    pub(crate) fn icon(self, size: f32) -> Element<'static, Message> {
        // Lucide chip/layers glyphs.
        let glyph = match self {
            Self::Lkm => icon::root_lkm(),
            Self::Gki => icon::root_gki(),
        };
        lucide_primary(glyph, size)
    }
}

impl VerChoice {
    pub(crate) fn icon(self, size: f32) -> Element<'static, Message> {
        let glyph = match self {
            Self::Stable => icon::ver_stable(),
            Self::Nightly => icon::ver_nightly(),
        };
        lucide_primary(glyph, size)
    }
}

impl NightlySource {
    pub(crate) fn icon(self, size: f32) -> Element<'static, Message> {
        let glyph = match self {
            Self::AutoDetect => icon::nightly_auto(),
            Self::ManualInput => icon::nightly_manual(),
        };
        lucide_primary(glyph, size)
    }
}
