//! Manga personality design tokens mapped onto CPUI's [`Theme`], plus Markdown colors.
//!
//! Colors come from `komi-store`'s Manga personality (`MangaColors.kt`, `MangaAccentSwatch.kt`):
//! papers Day / Night / Nord and accents Crimson / Cobalt / Sun / Frost / Mono. Corners are square
//! (radius 0), borders are thick ink, and shadows are drawn as sharp offset [`BoxShadow`]s by the
//! widgets that use them.

use cpui::{Appearance, BoxShadow, Color, Theme};
use cpui_render::Color as RenderColor;
use kormi_core::{Accent, MangaPaper, Personality, Settings, ThemeMode};
use winc_syntax::TokenKind;

/// Opaque black/white helpers.
const WHITE: u32 = 0xFFFFFF;
const BLACK: u32 = 0x000000;

/// Resolved Manga colors for one paper + accent combination.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MangaPalette {
    /// Dark paper (Night or Nord) or the Classic dark scheme.
    pub dark: bool,
    /// Which personality these tokens belong to (Manga: square/inked; Classic: soft rounded).
    pub personality: Personality,
    /// The paper these colors belong to (Manga only; Classic keeps the stored paper untouched).
    pub paper: MangaPaper,
    /// Normalized accent id (Wallpaper falls back to Crimson).
    pub accent_id: Accent,
    /// Page background.
    pub background: Color,
    /// Panel / card / input fill.
    pub panel: Color,
    /// Recessed well fill (surfaceVariant).
    pub well: Color,
    /// Body ink (onBackground / onSurface).
    pub ink: Color,
    /// Muted ink (onSurfaceVariant).
    pub ink_muted: Color,
    /// Thick ink border color (outline).
    pub outline: Color,
    /// Subtle border color (outlineVariant).
    pub outline_variant: Color,
    /// 40% ink dividers.
    pub divider: Color,
    /// Accent fill.
    pub primary: Color,
    /// Text/icon color on the accent.
    pub on_primary: Color,
    pub primary_hover: Color,
    pub primary_active: Color,
    /// Accent at 12% over the page, for tints.
    pub primary_tint: Color,
    /// Error fill.
    pub error: Color,
    /// Text on the error fill.
    pub on_error: Color,
    /// GitHub-like status colors.
    pub success: Color,
    pub warning: Color,
    /// Opaque hard-shadow color.
    pub shadow: Color,
    /// Dim overlay under dialogs.
    pub scrim: Color,
    /// Hover wash over panel backgrounds (ink @ 8%).
    pub hover_wash: Color,
    /// Disabled text (ink @ 38%).
    pub disabled: Color,
    /// Disabled container fill (ink @ 12%).
    pub disabled_container: Color,
    /// Screentone dot opacity.
    pub screentone_opacity: f32,
}

impl MangaPalette {
    /// Builds the palette for a paper and accent.
    pub fn from_paper(paper: MangaPaper, accent: Accent) -> Self {
        let accent_id = normalize_accent(accent);
        let (dark, background, ink, panel, well, muted, shadow, error, on_error, screentone_opacity) = match paper {
            MangaPaper::Day => (
                false,
                Color::hex(0xF1EADC),
                Color::hex(0x1B150D),
                Color::hex(0xFAF5EA),
                Color::hex(0xE7DEC9),
                Color::hex(0x695F50),
                Color::hex(0x1B150D),
                Color::hex(0xB3261E),
                Color::hex(WHITE),
                0.16,
            ),
            MangaPaper::Night => (
                true,
                Color::hex(0x0C0A07),
                Color::hex(0xF0E9DA),
                Color::hex(0x16120C),
                Color::hex(0x211B12),
                Color::hex(0x968B77),
                Color::hex(BLACK),
                Color::hex(0xFF6B5E),
                Color::hex(0x1B150D),
                0.20,
            ),
            MangaPaper::Nord => (
                true,
                Color::hex(0x2E3440),
                Color::hex(0xECEFF4),
                Color::hex(0x3B4252),
                Color::hex(0x434C5E),
                Color::hex(0x9AA5BD),
                Color::hex(0x20242E),
                Color::hex(0xE5818A),
                Color::hex(0x20242E),
                0.16,
            ),
        };
        let (primary, on_primary) = match accent_id {
            Accent::Cobalt => (Color::hex(0x1F4ED8), Color::hex(WHITE)),
            Accent::Sun => (Color::hex(0xF5A300), Color::hex(0x1B150D)),
            Accent::Frost => (Color::hex(0x88C0D0), Color::hex(0x2E3440)),
            Accent::Mono => (ink, background),
            _ => (Color::hex(0xD8202A), Color::hex(WHITE)),
        };
        let toward = if dark { Color::hex(WHITE) } else { ink };
        let primary_hover = mix(primary, toward, if accent_id == Accent::Mono { 0.14 } else { 0.10 });
        let primary_active = mix(primary, toward, if accent_id == Accent::Mono { 0.24 } else { 0.20 });
        let (success, warning) = if dark {
            (Color::hex(0x3FB950), Color::hex(0xD29922))
        } else {
            (Color::hex(0x1A7F37), Color::hex(0x9A6700))
        };
        MangaPalette {
            dark,
            personality: Personality::Manga,
            paper,
            accent_id,
            background,
            panel,
            well,
            ink,
            ink_muted: muted,
            outline: ink,
            outline_variant: muted,
            divider: ink.alpha(0.40),
            primary,
            on_primary,
            primary_hover,
            primary_active,
            primary_tint: primary.alpha(0.12),
            error,
            on_error,
            success,
            warning,
            shadow,
            scrim: shadow.alpha(0.55),
            hover_wash: ink.alpha(0.08),
            disabled: ink.alpha(0.38),
            disabled_container: ink.alpha(0.12),
            screentone_opacity,
        }
    }

    /// Approximate Classic (Material 3-style) palette for the light or dark scheme. Uses soft
    /// borders, state-layer hovers, no screentone, rounded CPUI radii and soft shadows.
    pub fn from_classic(dark: bool, accent: Accent, amoled: bool) -> Self {
        let accent_id = normalize_accent(accent);
        let (background, panel, well, ink, muted, outline, outline_variant, shadow, error, on_error) = if dark {
            if amoled {
                (
                    Color::hex(BLACK),
                    Color::hex(BLACK),
                    Color::hex(0x14161C),
                    Color::hex(0xE7ECF5),
                    Color::hex(0x9AA6BA),
                    Color::hex(0x2C3342),
                    Color::hex(0x343C4C),
                    Color::hex(BLACK),
                    Color::hex(0xFF6B62),
                    Color::hex(0x2A0A08),
                )
            } else {
                (
                    Color::hex(0x101318),
                    Color::hex(0x171B23),
                    Color::hex(0x222836),
                    Color::hex(0xE7ECF5),
                    Color::hex(0x9AA6BA),
                    Color::hex(0x2D3646),
                    Color::hex(0x394356),
                    Color::hex(BLACK),
                    Color::hex(0xFF6B62),
                    Color::hex(0x2A0A08),
                )
            }
        } else {
            (
                Color::hex(0xF4F6FB),
                Color::hex(WHITE),
                Color::hex(0xE8ECF5),
                Color::hex(0x1B2230),
                Color::hex(0x5E6B82),
                Color::hex(0xC9D2E3),
                Color::hex(0xDCE3EF),
                Color::hex(0x1B2230),
                Color::hex(0xB3261E),
                Color::hex(WHITE),
            )
        };
        let lighten = |c: Color| if dark { mix(c, Color::hex(WHITE), 0.28) } else { c };
        let (primary, on_primary) = match accent_id {
            Accent::Cobalt => (lighten(Color::hex(0x3B5BDB)), Color::hex(WHITE)),
            Accent::Sun => (Color::hex(0xF4BE48), Color::hex(0x1B150D)),
            Accent::Frost => (lighten(Color::hex(0x00696E)), Color::hex(WHITE)),
            Accent::Mono => (ink, background),
            _ => (lighten(Color::hex(0xB3261E)), Color::hex(WHITE)),
        };
        let toward = if dark { Color::hex(WHITE) } else { ink };
        let primary_hover = mix(primary, toward, 0.08);
        let primary_active = mix(primary, toward, 0.16);
        let (success, warning) = if dark {
            (Color::hex(0x3FB950), Color::hex(0xD29922))
        } else {
            (Color::hex(0x1A7F37), Color::hex(0x9A6700))
        };
        MangaPalette {
            dark,
            personality: Personality::Classic,
            paper: if dark { MangaPaper::Night } else { MangaPaper::Day },
            accent_id,
            background,
            panel,
            well,
            ink,
            ink_muted: muted,
            outline,
            outline_variant,
            divider: ink.alpha(0.14),
            primary,
            on_primary,
            primary_hover,
            primary_active,
            primary_tint: primary.alpha(0.12),
            error,
            on_error,
            success,
            warning,
            shadow,
            scrim: shadow.alpha(0.36),
            hover_wash: ink.alpha(0.05),
            disabled: ink.alpha(0.38),
            disabled_container: ink.alpha(0.08),
            screentone_opacity: 0.0,
        }
    }

    /// Preview palette for the accent swatches in Tweaks (matches the active personality).
    pub fn preview(personality: Personality, dark: bool, accent: Accent) -> Self {
        match personality {
            Personality::Manga => Self::from_paper(if dark { MangaPaper::Night } else { MangaPaper::Day }, accent),
            Personality::Classic => Self::from_classic(dark, accent, false),
        }
    }

    /// Whether this palette uses the Classic personality tokens.
    pub fn is_classic(&self) -> bool {
        self.personality == Personality::Classic
    }

    /// Manga: hard offset shadow (zero blur). Classic: soft elevation shadow.
    pub fn hard_shadow(&self, offset: f32) -> BoxShadow {
        if self.is_classic() {
            BoxShadow::new(12.0, self.shadow.alpha(if self.dark { 0.42 } else { 0.16 }))
                .offset(0.0, (offset * 0.6).max(1.0))
        } else {
            BoxShadow::new(0, self.shadow).offset(offset, offset)
        }
    }

    /// Maps this palette onto a CPUI [`Theme`] (Manga: square corners; Classic: rounded corners).
    pub fn cpui_theme(&self) -> Theme {
        let base = if self.dark { Theme::dark() } else { Theme::light() };
        let danger_toward = if self.dark { Color::hex(WHITE) } else { Color::hex(BLACK) };
        let classic = self.is_classic();
        Theme {
            background: self.background,
            foreground: self.ink,
            surface: self.panel,
            muted: self.well,
            muted_foreground: self.ink_muted,
            border: self.outline_variant,
            border_strong: self.outline,
            accent: self.primary,
            accent_hover: self.primary_hover,
            accent_active: self.primary_active,
            accent_foreground: self.on_primary,
            switch_thumb_off: if self.dark { self.ink_muted } else { Color::hex(WHITE) },
            secondary: self.well,
            secondary_foreground: self.ink,
            danger: self.error,
            danger_hover: mix(self.error, danger_toward, 0.12),
            danger_active: mix(self.error, danger_toward, 0.22),
            danger_foreground: self.on_error,
            success: self.success,
            success_foreground: if self.dark { Color::hex(0x052E16) } else { Color::hex(WHITE) },
            warning: self.warning,
            warning_foreground: if self.dark { Color::hex(0x1B150D) } else { Color::hex(WHITE) },
            ring: self.primary.alpha(if classic {
                if self.dark { 0.50 } else { 0.35 }
            } else if self.dark {
                0.45
            } else {
                0.30
            }),
            shadow: self.shadow.alpha(if classic { 0.20 } else { 0.28 }),
            scrim: self.scrim,
            tooltip: self.ink,
            tooltip_foreground: self.background,
            selection: self.primary.alpha(0.30),
            font_size: 14.0,
            font_size_sm: 12.0,
            font_size_heading: 20.0,
            font_size_title: 24.0,
            radius_sm: if classic { 8.0 } else { 0.0 },
            radius: if classic { 12.0 } else { 0.0 },
            radius_lg: if classic { 16.0 } else { 0.0 },
            control_height_sm: 34.0,
            control_height: 44.0,
            control_height_lg: 54.0,
            row_height: 36.0,
            spacing: 8.0,
            motion: if classic { 0.16 } else { 0.12 },
            disabled_opacity: 0.5,
            ..base
        }
    }
}

/// Blends `a` toward `b` by `t` (0..=1).
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

fn normalize_accent(accent: Accent) -> Accent {
    match accent {
        Accent::Wallpaper => Accent::Crimson,
        other => other,
    }
}

/// Theme pair + CPUI appearance resolved from persisted settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedTheme {
    pub appearance: Appearance,
    pub light: MangaPalette,
    pub dark: MangaPalette,
}

impl ResolvedTheme {
    pub fn from_settings(settings: &Settings) -> Self {
        match settings.personality {
            Personality::Manga => {
                let paper = settings.manga_paper;
                let light = MangaPalette::from_paper(MangaPaper::Day, settings.accent);
                let dark_paper = if paper == MangaPaper::Nord { MangaPaper::Nord } else { MangaPaper::Night };
                let dark = MangaPalette::from_paper(dark_paper, settings.accent);
                let appearance = match (settings.theme_mode, paper) {
                    (ThemeMode::Light, _) => Appearance::Light,
                    (ThemeMode::Dark, _) => Appearance::Dark,
                    (ThemeMode::System, MangaPaper::Day) => Appearance::Light,
                    (ThemeMode::System, MangaPaper::Nord) => Appearance::Dark,
                    (ThemeMode::System, MangaPaper::Night) => Appearance::System,
                };
                ResolvedTheme { appearance, light, dark }
            }
            Personality::Classic => {
                let light = MangaPalette::from_classic(false, settings.accent, false);
                let dark = MangaPalette::from_classic(true, settings.accent, settings.amoled);
                // Classic mode: explicit `is_dark_theme` (None = follow the system) wins; when it
                // has never been set the stored theme mode is used as a sensible starting point.
                let appearance = match settings.is_dark_theme {
                    Some(true) => Appearance::Dark,
                    Some(false) => Appearance::Light,
                    None => match settings.theme_mode {
                        ThemeMode::Light => Appearance::Light,
                        ThemeMode::Dark => Appearance::Dark,
                        ThemeMode::System => Appearance::System,
                    },
                };
                ResolvedTheme { appearance, light, dark }
            }
        }
    }

    /// The CPUI themes to hand to `ui.set_themes`.
    pub fn cpui_themes(&self) -> (Theme, Theme) {
        (self.light.cpui_theme(), self.dark.cpui_theme())
    }

    /// The palette currently shown, given the resolved dark flag from `ui.theme()`.
    pub fn active(&self, dark: bool) -> MangaPalette {
        if dark { self.dark } else { self.light }
    }
}

/// Kibo-style helpers keeping the persisted `theme_mode` + `manga_paper` pair coherent when the
/// user edits one of the two controls in Tweaks.
pub fn set_theme_mode(settings: &mut Settings, mode: ThemeMode) {
    settings.theme_mode = mode;
    match mode {
        ThemeMode::Light => settings.manga_paper = MangaPaper::Day,
        ThemeMode::Dark => {
            if settings.manga_paper == MangaPaper::Day {
                settings.manga_paper = MangaPaper::Night;
            }
        }
        ThemeMode::System => {}
    }
}

/// Sets the Classic light/dark override (`None` = follow the system).
pub fn set_classic_mode(settings: &mut Settings, mode: Option<bool>) {
    settings.is_dark_theme = mode;
}

/// Updates the paper choice and keeps the mode coherent.
pub fn set_paper(settings: &mut Settings, paper: MangaPaper) {
    settings.manga_paper = paper;
    match paper {
        MangaPaper::Day => settings.theme_mode = ThemeMode::Light,
        MangaPaper::Night => {
            if settings.theme_mode == ThemeMode::Light {
                settings.theme_mode = ThemeMode::Dark;
            }
        }
        MangaPaper::Nord => settings.theme_mode = ThemeMode::Dark,
    }
}

// ---------------------------------------------------------------------------
// Markdown colors
// ---------------------------------------------------------------------------

/// Colors used to lay out and draw Markdown (derived from the active CPUI theme).
#[derive(Clone, Copy, PartialEq)]
pub struct MarkdownTheme {
    /// Page background; fills blend into it. Matches CPUI's `Theme::background`.
    pub surface: RenderColor,
    /// Body text.
    pub text: RenderColor,
    /// Secondary text: sixth-level headings, blockquote text, alert text.
    pub muted: RenderColor,
    /// Links, task check marks and diagram accents.
    pub accent: RenderColor,
    /// Dark appearance (picks the opacity set in `winc_typeset::Colors::new`).
    pub dark: bool,
    syntax: SyntaxPalette,
}

impl MarkdownTheme {
    /// Derives the Markdown colors from a CPUI theme.
    pub fn from_cpui(theme: &Theme) -> Self {
        let dark = theme.is_dark();
        Self {
            surface: theme.background,
            text: theme.foreground,
            muted: theme.muted_foreground,
            accent: theme.accent,
            dark,
            syntax: if dark { SyntaxPalette::DARK } else { SyntaxPalette::LIGHT },
        }
    }

    /// Color of a syntax-highlighted token in fenced code blocks.
    pub fn token(&self, kind: TokenKind) -> RenderColor {
        let s = &self.syntax;
        match kind {
            TokenKind::Text => self.text,
            TokenKind::Keyword => s.keyword,
            TokenKind::Builtin => s.builtin,
            TokenKind::Type => s.ty,
            TokenKind::String => s.string,
            TokenKind::Escape => s.escape,
            TokenKind::Number => s.number,
            TokenKind::Comment => s.comment,
            TokenKind::Function => s.function,
            TokenKind::Decorator => s.decorator,
            TokenKind::Property => s.property,
            TokenKind::Variable => s.variable,
            TokenKind::Parameter => s.parameter,
            TokenKind::Constant => s.constant,
            TokenKind::Namespace => s.namespace,
            TokenKind::Operator => s.operator,
            TokenKind::Interpolation => s.interpolation,
            TokenKind::Tag => s.tag,
            TokenKind::Attribute => s.attribute,
            TokenKind::Heading => s.keyword,
            TokenKind::Emphasis => s.ty,
            TokenKind::Strong => s.keyword,
            TokenKind::Link => s.function,
            TokenKind::Inserted => s.string,
            TokenKind::Deleted => s.keyword,
            TokenKind::Warning => s.constant,
            TokenKind::Separator => s.comment,
        }
    }

    /// Fill of an image placeholder box.
    pub fn placeholder_fill(&self) -> RenderColor {
        self.text.alpha(0.045)
    }

    /// Border of an image placeholder box.
    pub fn placeholder_border(&self) -> RenderColor {
        self.text.alpha(0.18)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct SyntaxPalette {
    keyword: RenderColor,
    builtin: RenderColor,
    ty: RenderColor,
    string: RenderColor,
    escape: RenderColor,
    number: RenderColor,
    comment: RenderColor,
    function: RenderColor,
    decorator: RenderColor,
    property: RenderColor,
    variable: RenderColor,
    parameter: RenderColor,
    constant: RenderColor,
    namespace: RenderColor,
    operator: RenderColor,
    interpolation: RenderColor,
    tag: RenderColor,
    attribute: RenderColor,
}

impl SyntaxPalette {
    const DARK: SyntaxPalette = SyntaxPalette {
        keyword: RenderColor::hex(0xc678dd),
        builtin: RenderColor::hex(0x61afef),
        ty: RenderColor::hex(0xe5c07b),
        string: RenderColor::hex(0x98c379),
        escape: RenderColor::hex(0x56b6c2),
        number: RenderColor::hex(0xd19a66),
        comment: RenderColor::hex(0x7f848e),
        function: RenderColor::hex(0x61afef),
        decorator: RenderColor::hex(0xe06c75),
        property: RenderColor::hex(0x61afef),
        variable: RenderColor::hex(0xe06c75),
        parameter: RenderColor::hex(0xd19a66),
        constant: RenderColor::hex(0xd19a66),
        namespace: RenderColor::hex(0xe5c07b),
        operator: RenderColor::hex(0xabb2bf),
        interpolation: RenderColor::hex(0x56b6c2),
        tag: RenderColor::hex(0xe06c75),
        attribute: RenderColor::hex(0xd19a66),
    };

    const LIGHT: SyntaxPalette = SyntaxPalette {
        keyword: RenderColor::hex(0xcf222e),
        builtin: RenderColor::hex(0x0550ae),
        ty: RenderColor::hex(0x953800),
        string: RenderColor::hex(0x0a3069),
        escape: RenderColor::hex(0x116329),
        number: RenderColor::hex(0x0550ae),
        comment: RenderColor::hex(0x6e7781),
        function: RenderColor::hex(0x8250df),
        decorator: RenderColor::hex(0x953800),
        property: RenderColor::hex(0x0550ae),
        variable: RenderColor::hex(0x953800),
        parameter: RenderColor::hex(0x953800),
        constant: RenderColor::hex(0x0550ae),
        namespace: RenderColor::hex(0x953800),
        operator: RenderColor::hex(0x24292f),
        interpolation: RenderColor::hex(0x116329),
        tag: RenderColor::hex(0x116329),
        attribute: RenderColor::hex(0x0550ae),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papers_match_manga_tokens() {
        let day = MangaPalette::from_paper(MangaPaper::Day, Accent::Crimson);
        assert!(!day.dark);
        assert_eq!(day.background, Color::hex(0xF1EADC));
        assert_eq!(day.panel, Color::hex(0xFAF5EA));
        assert_eq!(day.ink, Color::hex(0x1B150D));
        assert_eq!(day.primary, Color::hex(0xD8202A));
        assert_eq!(day.on_primary, Color::hex(WHITE));

        let night = MangaPalette::from_paper(MangaPaper::Night, Accent::Crimson);
        assert!(night.dark);
        assert_eq!(night.background, Color::hex(0x0C0A07));
        assert_eq!(night.ink, Color::hex(0xF0E9DA));
        assert_eq!(night.error, Color::hex(0xFF6B5E));

        let nord = MangaPalette::from_paper(MangaPaper::Nord, Accent::Frost);
        assert!(nord.dark);
        assert_eq!(nord.background, Color::hex(0x2E3440));
        assert_eq!(nord.panel, Color::hex(0x3B4252));
        assert_eq!(nord.primary, Color::hex(0x88C0D0));
        assert_eq!(nord.on_primary, Color::hex(0x2E3440));
    }

    #[test]
    fn accents_and_wallpaper_fallback() {
        let sun = MangaPalette::from_paper(MangaPaper::Day, Accent::Sun);
        assert_eq!(sun.primary, Color::hex(0xF5A300));
        assert_eq!(sun.on_primary, Color::hex(0x1B150D));
        let mono = MangaPalette::from_paper(MangaPaper::Night, Accent::Mono);
        assert_eq!(mono.primary, mono.ink);
        assert_eq!(mono.on_primary, mono.background);
        let wallpaper = MangaPalette::from_paper(MangaPaper::Day, Accent::Wallpaper);
        assert_eq!(wallpaper.accent_id, Accent::Crimson);
        assert_eq!(wallpaper.primary, Color::hex(0xD8202A));
    }

    #[test]
    fn cpui_theme_has_square_corners_and_manga_metrics() {
        let p = MangaPalette::from_paper(MangaPaper::Day, Accent::Cobalt);
        let t = p.cpui_theme();
        assert!(!t.is_dark());
        assert_eq!((t.radius, t.radius_sm, t.radius_lg), (0.0, 0.0, 0.0));
        assert_eq!((t.control_height_sm, t.control_height, t.control_height_lg), (34.0, 44.0, 54.0));
        assert_eq!(t.accent, Color::hex(0x1F4ED8));
        assert_eq!(t.background, p.background);
        assert_eq!(t.foreground, p.ink);
        assert!(t.motion > 0.0);
        let nd = MangaPalette::from_paper(MangaPaper::Night, Accent::Crimson).cpui_theme();
        assert!(nd.is_dark());
        assert_eq!(nd.background, Color::hex(0x0C0A07));
    }

    #[test]
    fn settings_resolve_to_appearance_and_papers() {
        let mut s = Settings::default();
        // Default settings: Day paper, System mode → Day is a light paper, so Appearance::Light.
        assert_eq!(s.manga_paper, MangaPaper::Day);
        assert_eq!(ResolvedTheme::from_settings(&s).appearance, Appearance::Light);
        // Night paper with System mode follows the OS (Day when light, Night when dark).
        s.manga_paper = MangaPaper::Night;
        assert_eq!(ResolvedTheme::from_settings(&s).appearance, Appearance::System);
        assert_eq!(ResolvedTheme::from_settings(&s).dark.paper, MangaPaper::Night);

        s.manga_paper = MangaPaper::Nord;
        s.theme_mode = ThemeMode::System;
        let r = ResolvedTheme::from_settings(&s);
        assert_eq!(r.appearance, Appearance::Dark);
        assert_eq!(r.dark.paper, MangaPaper::Nord);

        set_theme_mode(&mut s, ThemeMode::Light);
        assert_eq!(s.manga_paper, MangaPaper::Day);
        assert_eq!(ResolvedTheme::from_settings(&s).appearance, Appearance::Light);

        set_paper(&mut s, MangaPaper::Nord);
        assert_eq!(s.theme_mode, ThemeMode::Dark);
        assert_eq!(ResolvedTheme::from_settings(&s).appearance, Appearance::Dark);

        set_paper(&mut s, MangaPaper::Night);
        assert_eq!(s.theme_mode, ThemeMode::Dark);
        set_theme_mode(&mut s, ThemeMode::System);
        let r = ResolvedTheme::from_settings(&s);
        assert_eq!(r.appearance, Appearance::System);
        assert_eq!(r.dark.paper, MangaPaper::Night);
        assert_eq!(r.light.paper, MangaPaper::Day);
    }

    #[test]
    fn classic_personality_tokens_and_settings_mapping() {
        let light = MangaPalette::from_classic(false, Accent::Cobalt, false);
        assert!(light.is_classic() && !light.dark);
        assert_eq!(light.background, Color::hex(0xF4F6FB));
        assert_eq!(light.panel, Color::hex(WHITE));
        assert_eq!(light.screentone_opacity, 0.0);
        assert_eq!(light.primary, Color::hex(0x3B5BDB));
        let t = light.cpui_theme();
        assert_eq!((t.radius, t.radius_sm, t.radius_lg), (12.0, 8.0, 16.0));
        assert_eq!(t.accent, Color::hex(0x3B5BDB));
        let manga = MangaPalette::from_paper(MangaPaper::Day, Accent::Cobalt);
        assert_ne!(light.hard_shadow(4.0), manga.hard_shadow(4.0), "classic shadows are soft, not hard offsets");

        let amoled = MangaPalette::from_classic(true, Accent::Sun, true);
        assert!(amoled.dark && amoled.is_classic());
        assert_eq!(amoled.background, Color::hex(BLACK));
        assert_eq!(amoled.panel, Color::hex(BLACK));
        assert_eq!(amoled.primary, Color::hex(0xF4BE48));
        assert_eq!(amoled.on_primary, Color::hex(0x1B150D));
        let normal_dark = MangaPalette::from_classic(true, Accent::Cobalt, false);
        assert_eq!(normal_dark.background, Color::hex(0x101318));
        let mono = MangaPalette::from_classic(false, Accent::Mono, false);
        assert_eq!((mono.primary, mono.on_primary), (mono.ink, mono.background));
        assert_eq!(MangaPalette::preview(Personality::Classic, false, Accent::Frost).personality, Personality::Classic);
        assert_eq!(MangaPalette::preview(Personality::Manga, true, Accent::Crimson).personality, Personality::Manga);

        let mut s = Settings::default();
        assert_eq!(s.personality, Personality::Manga);
        let default_theme = ResolvedTheme::from_settings(&s);
        assert_eq!(default_theme.light.personality, Personality::Manga);
        s.personality = Personality::Classic;
        s.accent = Accent::Cobalt;
        s.is_dark_theme = None;
        s.theme_mode = ThemeMode::System;
        let classic = ResolvedTheme::from_settings(&s);
        assert_eq!(classic.light.personality, Personality::Classic);
        assert_eq!(classic.dark.personality, Personality::Classic);
        assert_eq!(classic.appearance, Appearance::System);
        assert_eq!(classic.light.cpui_theme().radius, 12.0);
        assert_eq!(classic.light.screentone_opacity, 0.0);
        assert!(classic.dark.screentone_opacity == 0.0);
        s.is_dark_theme = Some(false);
        assert_eq!(ResolvedTheme::from_settings(&s).appearance, Appearance::Light);
        s.is_dark_theme = Some(true);
        s.amoled = true;
        let r = ResolvedTheme::from_settings(&s);
        assert_eq!(r.appearance, Appearance::Dark);
        assert_eq!(r.dark.background, Color::hex(BLACK));
        // Manga stays unaffected by the Classic AMOLED flag.
        s.personality = Personality::Manga;
        s.manga_paper = MangaPaper::Day;
        s.theme_mode = ThemeMode::Light;
        let back = ResolvedTheme::from_settings(&s);
        assert_eq!(back.light.screentone_opacity, 0.16);
        assert_eq!(back.light.cpui_theme().radius, 0.0);
        set_classic_mode(&mut s, None);
        assert_eq!(s.is_dark_theme, None);
        for key in [
            "tweaks_personality_label",
            "tweaks_personality_subtitle",
            "personality_manga",
            "personality_classic",
            "tweaks_theme_note_classic",
            "amoled_black_theme",
            "amoled_black_description",
        ] {
            assert!(crate::i18n::has_key(key), "missing {key}");
        }
    }

    #[test]
    fn markdown_theme_follows_cpui() {
        let p = MangaPalette::from_paper(MangaPaper::Night, Accent::Crimson);
        let cpui = p.cpui_theme();
        let md = MarkdownTheme::from_cpui(&cpui);
        assert!(md.dark);
        assert_eq!(md.surface, cpui.background);
        assert_eq!(md.accent, cpui.accent);
        let day = MangaPalette::from_paper(MangaPaper::Day, Accent::Crimson).cpui_theme();
        assert!(!MarkdownTheme::from_cpui(&day).dark);
    }
}
