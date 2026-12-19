//! App shell: the Manga sidebar (expanded / icon rail) and the top bar.

use cpui::{Color, FillRule, IconName, Path, Rect, Style, Ui};
use kormi_core::{DiscoveryPlatform, FeedCategory, Settings};

use crate::actions::Action;
use crate::i18n::{tr, Lang};
use crate::nav::{Nav, Screen, SidebarItem};
use crate::state::TweaksSection;
use crate::util::platform_label;

use super::UiCtx;

// ---------------------------------------------------------------------------
// Custom title / menu row
// ---------------------------------------------------------------------------

/// Fixed width of one caption button (minimize / maximize-restore / close).
pub const CAPTION_BUTTON_WIDTH: f32 = 46.0;
/// Height of the caption buttons (they fill the row above its 1px divider).
pub const CAPTION_HEIGHT: f32 = 38.0;
/// Windows-style close-button hover red.
const CLOSE_HOVER_RED: Color = Color::hex(0xC42B1C);

/// Outcome of the custom title/menu row for this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TitleRowResult {
    /// The close button is hovered (drives its white glyph on the red hover fill next frame).
    pub close_hovered: bool,
    /// The close button was clicked this frame (`ui.request_close()` was already called).
    pub close_clicked: bool,
}

/// Declares the full-width custom title/menu row: app menus on the left, draggable empty space in
/// between, and the minimize / maximize-restore / close caption buttons flush at the far right
/// above the row's 1px divider. The outer container uses CPUI's `.drag_window()`: dragging empty
/// space moves the undecorated window, double-click toggles maximize and right-click shows the
/// system window menu. Menus and buttons are child widgets, so they keep their clicks and never
/// start a drag.
///
/// `MenuBar` is the only in-flow child, so its own 1px bottom rule spans the full width. The
/// caption buttons are an absolute overlay at the top-right covering only the 38dp menu row (not
/// the divider row), which keeps the divider one CPUI-drawn rule at every DPI scale.
pub fn title_row<'a>(
    ui: &mut Ui<'a>,
    ctx: &UiCtx,
    focused: bool,
    close_hovered: bool,
    menus: impl FnOnce(&mut Ui<'a>),
) -> TitleRowResult {
    let p = ctx.palette;
    let mut result = TitleRowResult::default();
    ui.container(Style::row().w_fill().bg(p.background))
        .drag_window()
        .children(|ui| {
            ui.menu_bar().children(menus);
            // Declared after the menu bar so it sits above it in paint and hit-test order.
            ui.container(
                Style::row()
                    .absolute()
                    .top(0.0)
                    .right(0.0)
                    .w(CAPTION_BUTTON_WIDTH * 3.0)
                    .h(CAPTION_HEIGHT)
                    .gap(0.0)
                    .items_center()
                    .bg(p.background),
            )
            .children(|ui| {
                if caption_button(ui, ctx, IconName::Minus, tr("window_minimize"), focused, false, false, false)
                    .clicked()
                {
                    ui.minimize_window();
                }
                let maximized = ui.window_maximized();
                let (icon, label) = if maximized {
                    (IconName::WindowRestore, tr("window_restore"))
                } else {
                    (IconName::WindowMaximize, tr("window_maximize"))
                };
                if caption_button(ui, ctx, icon, label, focused, false, true, false).clicked() {
                    ui.set_window_maximized(!maximized);
                }
                let close = caption_button(
                    ui,
                    ctx,
                    IconName::Close,
                    tr("window_close"),
                    focused,
                    true,
                    false,
                    close_hovered,
                );
                result.close_hovered = close.hovered();
                if close.clicked() {
                    result.close_clicked = true;
                    // Same path as the system close button: `App::close_requested` flushes
                    // app-local prefs (window.json) synchronously before the window closes.
                    ui.request_close();
                }
            });
        });
    result
}

#[allow(clippy::too_many_arguments)]
fn caption_button(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    icon: IconName,
    label: &str,
    focused: bool,
    close_hover: bool,
    maximize: bool,
    hovered: bool,
) -> cpui::Response {
    let p = ctx.palette;
    let mut theme = ui.theme();
    theme.control_height_sm = CAPTION_HEIGHT;
    theme.radius = 0.0;
    theme.radius_sm = 0.0;
    theme.radius_lg = 0.0;
    theme.spacing = 0.0;
    theme.muted = if close_hover {
        CLOSE_HOVER_RED
    } else if p.dark {
        crate::theme::mix(p.background, p.ink, 0.14)
    } else {
        crate::theme::mix(p.background, p.ink, 0.08)
    };
    theme.foreground = if close_hover {
        if hovered { Color::hex(0xFFFFFF) } else { p.ink }
    } else if focused {
        p.ink
    } else {
        p.ink_muted
    };
    ui.with_theme(theme, |ui| {
        let button = ui
            .button("")
            .icon(icon)
            .ghost()
            .small()
            .w(CAPTION_BUTTON_WIDTH)
            .tab_stop(false)
            .tooltip(label)
            .aria_label(label);
        let button = if maximize { button.maximize_button() } else { button };
        button.response()
    })
}

fn item_icon(item: SidebarItem) -> IconName {
    match item {
        SidebarItem::Explore => IconName::Compass,
        SidebarItem::Charts => IconName::Award,
        SidebarItem::Search => IconName::Search,
        SidebarItem::Library => IconName::Package,
        SidebarItem::Favourites => IconName::Heart,
        SidebarItem::Starred => IconName::Star,
        SidebarItem::Recent => IconName::History,
        SidebarItem::Tweaks => IconName::Settings,
        SidebarItem::Account => IconName::User,
    }
}

fn item_label_key(item: SidebarItem) -> &'static str {
    match item {
        SidebarItem::Explore => "bottom_nav_explore_title",
        SidebarItem::Charts => "bottom_nav_top_charts_title",
        SidebarItem::Search => "bottom_nav_search_title",
        SidebarItem::Library => "bottom_nav_apps_title",
        SidebarItem::Favourites => "favourites",
        SidebarItem::Starred => "stars",
        SidebarItem::Recent => "recently_viewed",
        SidebarItem::Tweaks => "tweaks_title",
        SidebarItem::Account => "account_title",
    }
}

fn platform_icon(platform: DiscoveryPlatform) -> IconName {
    match platform {
        DiscoveryPlatform::All => IconName::Globe,
        DiscoveryPlatform::Android => IconName::Smartphone,
        DiscoveryPlatform::Windows => IconName::Monitor,
        DiscoveryPlatform::Macos => IconName::Laptop,
        DiscoveryPlatform::Linux => IconName::Server,
        DiscoveryPlatform::Ios => IconName::Tablet,
    }
}

/// Sidebar platform rows in Manga order (never iOS).
pub const PLATFORMS: [DiscoveryPlatform; 5] = [
    DiscoveryPlatform::All,
    DiscoveryPlatform::Android,
    DiscoveryPlatform::Windows,
    DiscoveryPlatform::Macos,
    DiscoveryPlatform::Linux,
];

fn category_label(category: FeedCategory) -> &'static str {
    match category {
        FeedCategory::All => tr("category_all"),
        FeedCategory::Ai => tr("category_ai"),
        FeedCategory::Privacy => tr("category_privacy"),
        FeedCategory::Networking => tr("category_networking"),
        FeedCategory::Media => tr("category_media"),
        FeedCategory::Social => tr("category_social"),
        FeedCategory::Reading => tr("category_reading"),
        FeedCategory::Tools => tr("category_tools"),
    }
}

pub const CATEGORIES: [FeedCategory; 8] = [
    FeedCategory::All,
    FeedCategory::Ai,
    FeedCategory::Privacy,
    FeedCategory::Networking,
    FeedCategory::Media,
    FeedCategory::Social,
    FeedCategory::Reading,
    FeedCategory::Tools,
];

/// Section label: expanded text or the 30×2.5dp ink bar in rail mode.
fn section_label(ui: &mut Ui<'_>, ctx: &UiCtx, rail: bool, text: &str) {
    let p = ctx.palette;
    if rail {
        ui.column().w_fill().items_center().pt(8.0).pb(2.0).children(|ui| {
            ui.container(Style::row().w(24).h(2.5).bg(p.outline));
        });
    } else {
        ui.column().w_fill().px(8.0).pt(10.0).pb(3.0).children(|ui| {
            ui.text(text.to_uppercase())
                .text_size(11.0)
                .font_bold()
                .letter_spacing(1.1)
                .text_color(p.ink_muted);
        });
    }
}

fn nav_row(ui: &mut Ui<'_>, ctx: &UiCtx, rail: bool, icon: IconName, label: &str, selected: bool) -> bool {
    let p = ctx.palette;
    let fg = if selected { p.on_primary } else { p.ink };
    let base = if selected {
        Style::row().bg(p.primary).border(2.0, p.outline).box_shadow(p.hard_shadow(3.0))
    } else {
        Style::row()
    };
    let mut style = base.h(40.0).w_fill().px(if rail { 0.0 } else { 10.0 }).gap(10.0).items_center();
    if rail {
        style = style.justify_center();
    }
    let (_, resp) = ui
        .container(style)
        .hover(move |s| if selected { s.bg(p.primary_hover) } else { s.bg(p.hover_wash) })
        .active(move |s| if selected { s.bg(p.primary_active) } else { s.bg(p.well) })
        .children_with_response(|ui| {
        ui.icon(icon).size(17.0).text_color(fg);
        if !rail {
            ui.text(label).text_size(14.0).font_semibold().text_color(fg).truncate();
        }
    });
    if rail {
        ui.tooltip(&resp, label);
    }
    resp.clicked()
}

fn checkbox_canvas(ui: &mut Ui<'_>, p: &crate::theme::MangaPalette, checked: bool) {
    ui.canvas(14.0, 14.0).pointer_events_none().paint(|c| {
        if checked {
            c.rect(Rect::new(0.0, 0.0, 14.0, 14.0), p.primary);
            c.icon(IconName::Check, Rect::new(1.5, 1.5, 11.0, 11.0), p.on_primary);
        } else {
            c.rect(Rect::new(0.0, 0.0, 14.0, 14.0), p.outline);
            c.rect(Rect::new(2.0, 2.0, 10.0, 10.0), p.panel);
        }
    });
}

fn platform_row(ui: &mut Ui<'_>, ctx: &UiCtx, rail: bool, platform: DiscoveryPlatform, selected: bool) -> bool {
    let p = ctx.palette;
    let label = platform_label(platform);
    let fg = if selected { p.ink } else { p.ink_muted };
    let base = if rail && selected {
        Style::row().bg(p.primary_tint).border(2.0, p.outline)
    } else {
        Style::row()
    };
    let mut style = base.h(32.0).w_fill().px(if rail { 0.0 } else { 6.0 }).gap(8.0).items_center();
    if rail {
        style = style.justify_center();
    }
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.bg(p.hover_wash))
        .children_with_response(|ui| {
        if !rail {
            checkbox_canvas(ui, &p, selected);
        }
        ui.icon(platform_icon(platform)).size(if rail { 16.0 } else { 14.0 }).text_color(fg);
        if !rail {
            ui.text(label)
                .text_size(13.5)
                .when(selected, |t| t.font_semibold())
                .text_color(fg)
                .truncate();
        }
    });
    if rail {
        ui.tooltip(&resp, label);
    }
    resp.clicked()
}

fn diamond_canvas(ui: &mut Ui<'_>, p: &crate::theme::MangaPalette, selected: bool) {
    ui.canvas(11.0, 11.0).pointer_events_none().paint(|c| {
        let mut path = Path::new();
        path.move_to(5.5, 0.5)
            .line_to(10.5, 5.5)
            .line_to(5.5, 10.5)
            .line_to(0.5, 5.5)
            .close();
        if selected {
            c.fill_path(&path, FillRule::NonZero, p.primary);
        } else {
            c.fill_path(&path, FillRule::NonZero, p.ink_muted);
            let mut inner = Path::new();
            inner.move_to(5.5, 2.3).line_to(8.7, 5.5).line_to(5.5, 8.7).line_to(2.3, 5.5).close();
            c.fill_path(&inner, FillRule::NonZero, p.panel);
        }
    });
}

fn category_row(ui: &mut Ui<'_>, ctx: &UiCtx, rail: bool, category: FeedCategory, selected: bool) -> bool {
    let p = ctx.palette;
    let label = category_label(category);
    let fg = if selected { p.ink } else { p.ink_muted };
    let base = if rail && selected {
        Style::row().bg(p.primary_tint).border(2.0, p.outline)
    } else {
        Style::row()
    };
    let mut style = base.h(30.0).w_fill().px(if rail { 0.0 } else { 6.0 }).gap(8.0).items_center();
    if rail {
        style = style.justify_center();
    }
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.bg(p.hover_wash))
        .children_with_response(|ui| {
        diamond_canvas(ui, &p, selected);
        if !rail {
            ui.text(label)
                .text_size(13.5)
                .when(selected, |t| t.font_semibold())
                .text_color(fg)
                .truncate();
        }
    });
    if rail {
        ui.tooltip(&resp, label);
    }
    resp.clicked()
}

/// Account row shown in the sidebar's bottom block: avatar/login when signed in, "Sign in"
/// otherwise.
fn account_row(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    rail: bool,
    session: &crate::account::SessionState,
    images: &mut crate::images::ImageService,
    selected: bool,
) -> bool {
    let p = ctx.palette;
    let label = if session.signed_in() {
        session
            .display_login()
            .map(|l| format!("@{l}"))
            .unwrap_or_else(|| tr("account_title").to_string())
    } else {
        tr("account_sign_in").to_string()
    };
    let fg = if selected { p.on_primary } else { p.ink };
    let base = if selected {
        Style::row().bg(p.primary).border(2.0, p.outline).box_shadow(p.hard_shadow(3.0))
    } else {
        Style::row()
    };
    let mut style = base.h(40.0).w_fill().px(if rail { 0.0 } else { 10.0 }).gap(10.0).items_center();
    if rail {
        style = style.justify_center();
    }
    let avatar = session.avatar_url().map(str::to_string);
    let bitmap = avatar.as_deref().and_then(|url| images.avatar(url));
    let signed_in = session.signed_in();
    let expired = session.expired;
    let (_, resp) = ui
        .container(style)
        .hover(move |s| if selected { s.bg(p.primary_hover) } else { s.bg(p.hover_wash) })
        .active(move |s| if selected { s.bg(p.primary_active) } else { s.bg(p.well) })
        .children_with_response(|ui| {
            match bitmap {
                Some(bmp) if signed_in => {
                    ui.container(Style::row().size(22.0, 22.0).border(1.5, p.outline).overflow_hidden()).children(|ui| {
                        ui.image(&bmp).size(22.0, 22.0);
                    });
                }
                _ => {
                    ui.icon(IconName::User).size(17.0).text_color(fg);
                }
            }
            if !rail {
                ui.text(&label).text_size(14.0).font_semibold().text_color(fg).w_fill().truncate();
                if signed_in {
                    if expired {
                        ui.icon(IconName::Warning).size(14.0).text_color(if selected { p.on_primary } else { p.error });
                    } else {
                        ui.icon(IconName::Check).size(13.0).text_color(if selected { p.on_primary } else { p.primary });
                    }
                }
            }
        });
    if rail {
        ui.tooltip(&resp, label);
    }
    resp.clicked()
}

/// Declares the sidebar (expanded 216dp or 62–64dp rail). The caller places the 3dp ink edge.
#[allow(clippy::too_many_arguments)]
pub fn sidebar(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    rail: bool,
    nav: &Nav,
    platform: DiscoveryPlatform,
    category: FeedCategory,
    settings: &Settings,
    lang: Lang,
    session: &crate::account::SessionState,
    images: &mut crate::images::ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let active = nav.sidebar_active();
    let current = nav.current();
    let on_browse = matches!(current, Screen::Explore | Screen::Charts | Screen::Search);
    let on_explore = matches!(current, Screen::Explore);
    let width = if rail { 62.0 } else { 216.0 };

    ui.column().w(width).h_fill().bg(p.panel).children(|ui| {
        // Brand block.
        if rail {
            ui.column().w_fill().items_center().pt(12.0).pb(6.0).children(|ui| {
                if accent_tile(ui, ctx, "K", 34.0) {
                    actions.push(Action::SelectTop(Screen::Explore));
                }
            });
        } else {
            let (_, brand) = ui
                .row()
                .w_fill()
                .px(14.0)
                .pt(14.0)
                .pb(8.0)
                .gap(10.0)
                .items_center()
                .hover(move |s| s.bg(p.hover_wash))
                .children_with_response(|ui| {
                    accent_tile(ui, ctx, "K", 34.0);
                    ui.column().gap(0).children(|ui| {
                        ui.text("KORMI STORE")
                            .text_size(15.5)
                            .font_bold()
                            .letter_spacing(1.2)
                            .text_color(p.ink);
                        ui.text("WINDOWS · CPUI")
                            .text_size(9.5)
                            .font_bold()
                            .letter_spacing(1.0)
                            .text_color(p.ink_muted);
                    });
                });
            if brand.clicked() {
                actions.push(Action::SelectTop(Screen::Explore));
            }
        }

        // Scrollable navigation.
        ui.scroll()
            .w_fill()
            .h_fill()
            .scrollbar(super::widgets::scrollbar(settings.scrollbar_enabled))
            .children(|ui| {
                ui.column().w_fill().px(10.0).pt(4.0).pb(10.0).gap(4.0).children(|ui| {
                    section_label(ui, ctx, rail, tr("sidebar_browse"));
                    for item in SidebarItem::ALL {
                        let selected = active == item;
                        if nav_row(ui, ctx, rail, item_icon(item), tr(item_label_key(item)), selected) {
                            actions.push(Action::SelectTop(item.screen()));
                        }
                    }

                    if on_browse {
                        section_label(ui, ctx, rail, tr("sidebar_platform"));
                        for pl in PLATFORMS {
                            if platform_row(ui, ctx, rail, pl, platform == pl) {
                                actions.push(Action::SetPlatform(pl));
                            }
                        }
                    }
                    if on_explore {
                        section_label(ui, ctx, rail, tr("sidebar_categories"));
                        for cat in CATEGORIES {
                            if category_row(ui, ctx, rail, cat, category == cat) {
                                actions.push(Action::SetCategory(cat));
                            }
                        }
                    }
                });
            });

        // Bottom: account, language and about shortcuts.
        ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
        ui.column().w_fill().px(10.0).py(8.0).gap(4.0).children(|ui| {
            if account_row(ui, ctx, rail, session, images, active == SidebarItem::Account) {
                actions.push(Action::SelectTop(Screen::Account));
            }
            let lang_label = lang.native_name();
            if nav_row(ui, ctx, rail, IconName::Globe, lang_label, false) {
                actions.push(Action::OpenTweaksSection(TweaksSection::Language));
            }
            if nav_row(ui, ctx, rail, IconName::Info, tr("tweaks_section_about"), false) {
                actions.push(Action::OpenTweaksSection(TweaksSection::About));
            }
        });
    });
}

/// Accent-filled square logo tile with an ink border and hard shadow. Returns true when clicked.
fn accent_tile(ui: &mut Ui<'_>, ctx: &UiCtx, letter: &str, size: f32) -> bool {
    let p = ctx.palette;
    let (_, resp) = ui
        .column()
        .size(size, size)
        .items_center()
        .justify_center()
        .bg(p.primary)
        .border(2.0, p.outline)
        .box_shadow(p.hard_shadow(2.5))
        .children_with_response(|ui| {
            ui.text(letter)
                .text_size(size * 0.5)
                .font_bold()
                .text_color(p.on_primary);
        });
    if resp.hovered() {
        ui.set_cursor(cpui::CursorIcon::Pointer);
    }
    resp.clicked()
}

/// Contents of the top bar.
pub struct TopBar<'a> {
    pub title: &'a str,
    pub accent: Option<&'a str>,
    pub subtitle: Option<&'a str>,
    pub can_back: bool,
    pub can_forward: bool,
    pub show_refresh: bool,
    /// Tooltip shown instead of refreshing (e.g. Details cooldown); disables the button.
    pub refresh_blocked: Option<String>,
    pub refreshing: bool,
}

/// Top bar inside the content pane: back/forward, masthead title, refresh.
pub fn topbar(ui: &mut Ui<'_>, ctx: &UiCtx, bar: &TopBar<'_>, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    ui.row().w_fill().h(60.0).px(12.0).gap(8.0).items_center().bg(p.panel).children(|ui| {
        if ui
            .button("")
            .icon(IconName::ArrowLeft)
            .icon_only()
            .small()
            .outline()
            .disabled(!bar.can_back)
            .tooltip(tr("navigate_back"))
            .clicked()
        {
            actions.push(Action::Back);
        }
        if ui
            .button("")
            .icon(IconName::ArrowRight)
            .icon_only()
            .small()
            .outline()
            .disabled(!bar.can_forward)
            .tooltip(tr("navigate_forward"))
            .clicked()
        {
            actions.push(Action::Forward);
        }
        ui.column().gap(0).children(|ui| {
            ui.row().gap(0).items_baseline().children(|ui| {
                ui.text(bar.title.to_uppercase())
                    .text_size(21.0)
                    .font_bold()
                    .letter_spacing(0.8)
                    .text_color(p.ink)
                    .truncate();
                if let Some(accent) = bar.accent {
                    ui.text(accent.to_uppercase())
                        .text_size(21.0)
                        .font_bold()
                        .letter_spacing(0.8)
                        .text_color(p.primary);
                }
            });
            if let Some(subtitle) = bar.subtitle {
                ui.text(subtitle.to_uppercase())
                    .text_size(10.0)
                    .font_bold()
                    .letter_spacing(1.0)
                    .text_color(p.ink_muted)
                    .truncate();
            }
        });
        ui.spacer();
        if bar.show_refresh {
            let blocked = bar.refresh_blocked.clone();
            let btn = ui
                .button(tr("details_refresh"))
                .icon(IconName::Refresh)
                .small()
                .outline()
                .loading(bar.refreshing)
                .disabled(blocked.is_some())
                .response();
            if btn.clicked() {
                actions.push(Action::Refresh);
            }
            if let Some(tip) = blocked {
                ui.tooltip(&btn, tip);
            }
        }
    });
}

/// Small helper so `Color` is used when callers build custom alpha accents.
#[allow(dead_code)]
pub fn ink_alpha(color: Color, a: f32) -> Color {
    color.alpha(a)
}
