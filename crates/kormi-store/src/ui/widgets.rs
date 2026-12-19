//! Shared Manga-styled building blocks: inked cards, chips, stamps, tiles, repo cards, and the
//! loading / empty / error states.

use cpui::{Color, CursorIcon, IconName, Response, Scrollbar, Style, Ui};
use kormi_core::{FavoriteRepo, InstalledAppRecord, KormiError, RepoSummary};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::nav::RepoKey;
use crate::state::record_for;
use crate::util::{compact_number, error_detail, error_title, initials, platform_label};

use super::{UiCtx, widgets};

/// Manga overline: 11px bold, wide tracking, muted, uppercase.
pub fn overline(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str) {
    ui.text(text.to_uppercase())
        .text_size(11.0)
        .font_bold()
        .letter_spacing(1.1)
        .text_color(ctx.palette.ink_muted);
}

/// Manga section title: 19px bold, tracked, uppercase, ink.
pub fn section_title(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str) {
    ui.text(text.to_uppercase())
        .text_size(19.0)
        .font_bold()
        .letter_spacing(0.9)
        .text_color(ctx.palette.ink);
}

/// Inked panel: panel fill, thick ink border, square corners.
pub fn panel_style(ctx: &UiCtx) -> Style {
    Style::column().w_fill().bg(ctx.palette.panel).border(2.5, ctx.palette.outline)
}

/// Small bordered info chip (platforms, tags, asset kinds).
pub fn info_chip(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str) {
    let p = ctx.palette;
    ui.row()
        .px(6)
        .py(2)
        .items_center()
        .bg(p.background)
        .border(1.5, p.outline_variant)
        .children(|ui| {
            ui.text(text.to_uppercase())
                .text_size(10.5)
                .font_bold()
                .letter_spacing(0.5)
                .text_color(p.ink_muted);
        });
}

/// Stamp badge: accent fill, ink border, bold uppercase label.
pub fn stamp(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str) {
    let p = ctx.palette;
    ui.row()
        .px(7)
        .py(2)
        .items_center()
        .bg(p.primary)
        .border(1.5, p.outline)
        .children(|ui| {
            ui.text(text.to_uppercase())
                .text_size(10.5)
                .font_bold()
                .letter_spacing(0.6)
                .text_color(p.on_primary);
        });
}

/// Selectable filter chip. Returns true when clicked.
pub fn filter_chip(ui: &mut Ui<'_>, ctx: &UiCtx, label: &str, selected: bool) -> bool {
    let p = ctx.palette;
    let fg = if selected { p.on_primary } else { p.ink };
    let style = if selected {
        Style::row().bg(p.primary).border(2.0, p.outline).box_shadow(p.hard_shadow(2.5))
    } else {
        Style::row().bg(p.panel).border(2.0, p.outline_variant)
    }
    .h(32)
    .px(12)
    .gap(6)
    .items_center();
    let (_, resp) = ui
        .container(style)
        .hover(move |s| if selected { s.bg(p.primary_hover) } else { s.bg(p.well) })
        .children_with_response(|ui| {
            ui.text(label)
                .text_size(12.5)
                .font_bold()
                .letter_spacing(0.4)
                .text_color(fg);
        });
    resp.clicked()
}

/// Square icon tile: avatar bitmap when loaded, otherwise a monogram. Ink border, well fill.
pub fn icon_tile(ui: &mut Ui<'_>, ctx: &UiCtx, images: &mut ImageService, avatar_url: Option<&str>, fallback: &str, size: f32) {
    let p = ctx.palette;
    let bitmap = avatar_url.and_then(|url| images.avatar(url));
    ui.column()
        .size(size, size)
        .items_center()
        .justify_center()
        .bg(p.well)
        .border((size / 18.0).clamp(2.0, 3.0), p.outline)
        .overflow_hidden()
        .children(|ui| match bitmap {
            Some(bmp) => {
                ui.image(&bmp).size(size - 4.0, size - 4.0);
            }
            None => {
                ui.text(initials(fallback))
                    .text_size((size * 0.36).clamp(12.0, 26.0))
                    .font_bold()
                    .text_color(p.ink_muted);
            }
        });
}

/// Halftone dot wash for the top-right corner of a card. The painter is opaque, so it also
/// "eats" clicks/hovers in that corner region of the card behind it.
pub fn screentone(ui: &mut Ui<'_>, ctx: &UiCtx) {
    let p = ctx.palette;
    if p.screentone_opacity <= 0.0 {
        return;
    }
    let color = p.ink.alpha(p.screentone_opacity);
    let place = Style::row().absolute().top(4.0).right(4.0).w(126.0).h(92.0);
    ui.container(place).children(|ui| {
        ui.canvas(126.0, 92.0).paint(|canvas| {
            canvas.opaque();
            let region = 120.0f32;
            for row in 0..10 {
                for col in 0..14 {
                    let x = 126.0 - 10.0 - col as f32 * 8.0;
                    let y = 10.0 + row as f32 * 8.0;
                    let t = ((col as f32 * 8.0 + (row as f32 - 5.0).abs() * 4.0) / region).clamp(0.0, 1.0);
                    let alpha = (1.0 - t).powf(1.4);
                    if alpha > 0.05 {
                        canvas.circle((x, y), 1.5, 2.0, color.alpha(color.a * alpha));
                    }
                }
            }
        });
    });
}

/// Scrollbar mode from the `scrollbar_enabled` setting.
pub fn scrollbar(enabled: bool) -> Scrollbar {
    if enabled { Scrollbar::Auto } else { Scrollbar::Scroll }
}

/// Rounded-none red-tinted error icon tile.
pub fn error_icon_tile(ui: &mut Ui<'_>, ctx: &UiCtx, icon: IconName) {
    let p = ctx.palette;
    ui.column()
        .size(60.0, 60.0)
        .items_center()
        .justify_center()
        .bg(p.error.alpha(0.12))
        .border(2.5, p.error)
        .children(|ui| {
            ui.icon(icon).size(28.0).text_color(p.error);
        });
}

/// Centred loading state with a spinner.
pub fn loading_state(ui: &mut Ui<'_>, label: &str) {
    ui.column().w_fill().py(72).items_center().gap(12).children(|ui| {
        ui.spinner().size(30.0);
        ui.text(label).muted();
    });
}

/// Centred empty state; returns true when its optional action button was clicked.
pub fn empty_state(ui: &mut Ui<'_>, ctx: &UiCtx, icon: IconName, title: &str, subtitle: &str, action: Option<(&str, IconName)>) -> bool {
    let p = ctx.palette;
    let mut clicked = false;
    ui.column().w_fill().py(56).px(16).items_center().gap(12).children(|ui| {
        ui.column()
            .size(64.0, 64.0)
            .items_center()
            .justify_center()
            .bg(p.well)
            .border(2.5, p.outline)
            .box_shadow(p.hard_shadow(4.0))
            .children(|ui| {
                ui.icon(icon).size(28.0).text_color(p.ink);
            });
        ui.text(title.to_uppercase())
            .text_size(19.0)
            .font_bold()
            .letter_spacing(0.8)
            .text_color(p.ink)
            .text_align(cpui::Align::Center);
        ui.column().max_w(430).children(|ui| {
            ui.text(subtitle)
                .text_size(13.5)
                .line_height(20.0)
                .text_color(p.ink_muted)
                .text_align(cpui::Align::Center);
        });
        if let Some((label, icon)) = action {
            if ui.button(label).icon(icon).primary().clicked() {
                clicked = true;
            }
        }
    });
    clicked
}

/// What the user chose in an [`error_state`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorChoice {
    None,
    Retry,
    Back,
}

/// Centred error card with typed title/detail and Retry / Go back buttons.
pub fn error_state(ui: &mut Ui<'_>, ctx: &UiCtx, err: &KormiError, can_back: bool) -> ErrorChoice {
    let p = ctx.palette;
    let mut choice = ErrorChoice::None;
    ui.column().w_fill().py(48).px(16).items_center().children(|ui| {
        let style = panel_style(ctx).max_w(480).p(24).gap(12).items_center().box_shadow(p.hard_shadow(6.0));
        ui.container(style).children(|ui| {
            error_icon_tile(ui, ctx, error_icon(err));
            ui.text(error_title(err))
                .text_size(18.0)
                .font_bold()
                .text_color(p.ink)
                .text_align(cpui::Align::Center);
            ui.text(error_detail(err))
                .text_size(13.5)
                .line_height(20.0)
                .text_color(p.ink_muted)
                .text_align(cpui::Align::Center);
            ui.row().gap(8).items_center().children(|ui| {
                if can_back && ui.button(tr("error_state_go_back")).outline().clicked() {
                    choice = ErrorChoice::Back;
                }
                if ui.button(tr("retry")).icon(IconName::Refresh).primary().clicked() {
                    choice = ErrorChoice::Retry;
                }
            });
        });
    });
    choice
}

fn error_icon(err: &KormiError) -> IconName {
    match err {
        KormiError::Network(_) | KormiError::Io(_) => IconName::WifiOff,
        KormiError::RateLimited(_) => IconName::Hourglass,
        KormiError::Http { status: 404, .. } | KormiError::NotFound(_) => IconName::Search,
        _ => IconName::Error,
    }
}

/// End-of-list cap: divider + "続く · TO BE CONTINUED" + divider.
pub fn end_cap(ui: &mut Ui<'_>, ctx: &UiCtx) {
    let p = ctx.palette;
    ui.row().w_fill().py(14).gap(12).items_center().children(|ui| {
        ui.container(Style::row().h(2).w_fill().bg(p.divider));
        ui.text(tr("feed_end_cap"))
            .text_size(11.5)
            .font_bold()
            .letter_spacing(1.2)
            .text_color(p.ink_muted);
        ui.container(Style::row().h(2).w_fill().bg(p.divider));
    });
}

/// Load-more row: a button while more pages exist, a spinner while loading, end cap otherwise.
pub fn load_more_row(ui: &mut Ui<'_>, ctx: &UiCtx, loading_more: bool, has_more: bool) -> bool {
    let mut clicked = false;
    if loading_more {
        ui.column().w_fill().py(16).items_center().children(|ui| {
            ui.spinner().size(26.0);
        });
    } else if has_more {
        ui.column().w_fill().py(16).items_center().children(|ui| {
            if ui.button(tr("load_more")).icon(IconName::ChevronDown).outline().clicked() {
                clicked = true;
            }
        });
    } else {
        widgets::end_cap(ui, ctx);
    }
    clicked
}

// ---------------------------------------------------------------------------
// Repository cards (Explore / Charts / Search)
// ---------------------------------------------------------------------------

/// Which card badge to show (Charts variants).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardBadge {
    None,
    Rank(u32),
    Trending(i32),
    NewRelease,
}

/// Renders the list of repositories as a responsive card grid or a single-column list.
#[allow(clippy::too_many_arguments)]
pub fn repo_cards(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    items: &[RepoSummary],
    grid: bool,
    badges: Option<&[CardBadge]>,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    actions: &mut Vec<Action>,
) {
    if grid {
        let avail = ui.available_width().max(240.0);
        let cols = (((avail + 16.0) / (290.0 + 16.0)).floor() as u32).clamp(1, 3);
        ui.grid_cols(cols).w_fill().gap(18).children(|ui| {
            for (i, repo) in items.iter().enumerate() {
                let badge = badges.and_then(|b| b.get(i).copied()).unwrap_or(CardBadge::None);
                repo_card(ui, ctx, repo, badge, images, favourites, records, actions);
            }
        });
        // Reserve room for the hard shadows of the last row inside the scroll content.
        ui.container(Style::row().w_fill().h(6));
    } else {
        ui.column().w_fill().gap(14).children(|ui| {
            for (i, repo) in items.iter().enumerate() {
                let badge = badges.and_then(|b| b.get(i).copied()).unwrap_or(CardBadge::None);
                repo_card_list(ui, ctx, repo, badge, images, favourites, records, actions);
            }
        });
        ui.container(Style::row().w_fill().h(4));
    }
}

fn is_favourite(favourites: &[FavoriteRepo], repo: &RepoSummary) -> bool {
    favourites.iter().any(|f| f.repo_id == repo.id || (f.repo_owner.eq_ignore_ascii_case(&repo.owner.login) && f.repo_name.eq_ignore_ascii_case(&repo.name)))
}

fn is_installed(records: &[InstalledAppRecord], repo: &RepoSummary) -> bool {
    repo.id != 0 && records.iter().any(|r| r.repo_id == repo.id)
        || record_for(records, &RepoKey::from_summary(repo)).is_some()
}

fn badge_box(ui: &mut Ui<'_>, ctx: &UiCtx, badge: CardBadge) {
    match badge {
        CardBadge::None => {}
        CardBadge::Rank(rank) => stamp(ui, ctx, &format!("NO.{rank:02}")),
        CardBadge::Trending(daily) => {
            if daily > 0 {
                stamp(ui, ctx, &format!("+{}", compact_number(daily.max(0) as u64)));
            }
        }
        CardBadge::NewRelease => stamp(ui, ctx, tr("details_new_badge")),
    }
}

/// Whether the repository's latest release is at most 7 days old ("New" stamp).
pub fn is_new_release(repo: &RepoSummary) -> bool {
    if let Some(iso) = repo.latest_release_date.as_deref()
        && let Some(ms) = crate::util::parse_iso_ms(iso)
    {
        let age = kormi_core::now_ms() - ms;
        return (0..=7 * 86_400_000).contains(&age);
    }
    false
}

/// Badge shown on Explore/Search cards derived from the repository itself.
fn auto_badge(repo: &RepoSummary) -> CardBadge {
    if is_new_release(repo) { CardBadge::NewRelease } else { CardBadge::None }
}

/// Clickable `@login` owner handle used inside cards and rows. Being a child widget, clicking it
/// does not trigger the parent card's click. Returns true when clicked; callers push
/// [`Action::OpenDeveloperProfile`].
pub fn owner_link(ui: &mut Ui<'_>, ctx: &UiCtx, login: &str, size: f32) -> bool {
    let p = ctx.palette;
    let (_, resp) = ui
        .container(Style::row().px(4.0).py(1.0))
        .hover(move |s| s.bg(p.well))
        .children_with_response(|ui| {
            ui.text(format!("@{login}"))
                .text_size(size)
                .font_semibold()
                .text_color(p.primary)
                .truncate();
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    resp.clicked()
}

/// Whether a repository lives on github.com (owner handles open the internal developer profile).
pub fn is_github_repo(repo: &RepoSummary) -> bool {
    crate::starred::is_github_key(&RepoKey::from_summary(repo))
}

/// Context-menu entries shared by every card: open on the forge, toggle favourite.
fn card_context_menu(ui: &mut Ui<'_>, resp: &Response, ctx: &UiCtx, repo: &RepoSummary, fav: bool, actions: &mut Vec<Action>) {
    let _ = ctx;
    ui.context_menu(resp).children(|ui| {
        if !repo.html_url.trim().is_empty() && ui.menu_item(tr("open_on_github")).icon(IconName::ExternalLink).clicked() {
            actions.push(Action::OpenUrl(repo.html_url.clone()));
        }
        let label = if fav { tr("remove_from_favourites") } else { tr("add_to_favourites") };
        if ui.menu_item(label).icon(IconName::Heart).clicked() {
            actions.push(Action::ToggleFavourite(repo.clone()));
        }
    });
}

/// One grid card (Manga `KomiRepoCard`).
#[allow(clippy::too_many_arguments)]
fn repo_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    repo: &RepoSummary,
    badge: CardBadge,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let fav = is_favourite(favourites, repo);
    let installed = is_installed(records, repo);
    let badge = if badge == CardBadge::None { auto_badge(repo) } else { badge };
    let avatar = if repo.owner.avatar_url.trim().is_empty() { None } else { Some(repo.owner.avatar_url.as_str()) };
    let title = if repo.name.trim().is_empty() { repo.display_title() } else { repo.name.as_str() };
    let owner = if repo.owner.login.trim().is_empty() { tr("unknown_owner") } else { repo.owner.login.as_str() };

    let style = panel_style(ctx).p(14).gap(9).box_shadow(p.hard_shadow(5.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(7.0)))
        .active(move |s| s.bg(p.well))
        .children_with_response(|ui| {
        ui.row().w_fill().gap(11).items_center().children(|ui| {
            icon_tile(ui, ctx, images, avatar, title, 54.0);
            ui.column().w_fill().gap(1).children(|ui| {
                ui.text(title).text_size(16.0).font_bold().text_color(p.ink).truncate();
                if is_github_repo(repo) && !repo.owner.login.trim().is_empty() {
                    if owner_link(ui, ctx, owner, 12.0) {
                        actions.push(Action::OpenDeveloperProfile(repo.owner.login.clone()));
                    }
                } else {
                    ui.text(format!("@{owner}"))
                        .text_size(12.0)
                        .text_color(p.ink_muted)
                        .truncate();
                }
            });
            badge_box(ui, ctx, badge);
        });

        let desc = repo
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(tr("no_description"));
        ui.text(desc)
            .text_size(13.0)
            .line_height(18.5)
            .text_color(p.ink_muted)
            .line_clamp(2);

        if !repo.available_platforms.is_empty() {
            ui.flow().w_fill().gap(4).children(|ui| {
                for pl in &repo.available_platforms {
                    info_chip(ui, ctx, platform_label(*pl));
                }
            });
        }

        ui.container(Style::row().w_fill().h(2).bg(p.divider));

        ui.row().w_fill().gap(9).items_center().children(|ui| {
            ui.icon(IconName::Star).size(14.0).text_color(p.primary);
            ui.text(compact_number(repo.stargazers_count as u64))
                .text_size(12.5)
                .font_semibold()
                .text_color(p.ink);
            if repo.download_count > 0 {
                ui.icon(IconName::Download).size(13.0).text_color(p.ink_muted);
                ui.text(compact_number(repo.download_count))
                    .text_size(12.5)
                    .text_color(p.ink_muted);
            }
            if let Some(rating) = repo.rating.as_ref().filter(|r| r.count > 0) {
                ui.icon(IconName::Star).size(12.5).text_color(p.ink_muted);
                ui.text(format!("{:.1} ({})", rating.average, compact_number(u64::from(rating.count))))
                    .text_size(12.0)
                    .text_color(p.ink_muted);
            }
            ui.spacer();
            if installed {
                ui.row()
                    .px(6)
                    .py(2)
                    .bg(p.primary_tint)
                    .border(1.5, p.primary)
                    .children(|ui| {
                        ui.text(tr("installed"))
                            .text_size(10.5)
                            .font_bold()
                            .text_color(p.primary);
                    });
            } else if let Some(tag) = repo.latest_release_tag.as_deref().filter(|t| !t.trim().is_empty()) {
                ui.text(tag).text_size(11.5).text_color(p.ink_muted);
            }
            if fav {
                ui.icon(IconName::Heart).size(14.0).text_color(p.primary);
            }
        });
    });
    if resp.clicked() {
        actions.push(Action::OpenDetails(RepoKey::from_summary(repo)));
    }
    card_context_menu(ui, &resp, ctx, repo, fav, actions);
}

/// One list-layout card (single column, horizontal).
#[allow(clippy::too_many_arguments)]
fn repo_card_list(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    repo: &RepoSummary,
    badge: CardBadge,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let fav = is_favourite(favourites, repo);
    let installed = is_installed(records, repo);
    let badge = if badge == CardBadge::None { auto_badge(repo) } else { badge };
    let avatar = if repo.owner.avatar_url.trim().is_empty() { None } else { Some(repo.owner.avatar_url.as_str()) };
    let title = if repo.name.trim().is_empty() { repo.display_title() } else { repo.name.as_str() };
    let owner = if repo.owner.login.trim().is_empty() { tr("unknown_owner") } else { repo.owner.login.as_str() };
    let style = panel_style(ctx).p(14).gap(8).box_shadow(p.hard_shadow(4.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(6.0)))
        .active(move |s| s.bg(p.well))
        .children_with_response(|ui| {
        ui.row().w_fill().gap(12).items_start().children(|ui| {
            icon_tile(ui, ctx, images, avatar, title, 52.0);
            ui.column().w_fill().gap(4).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text(title).text_size(16.5).font_bold().text_color(p.ink).truncate();
                    if is_github_repo(repo) && !repo.owner.login.trim().is_empty() {
                        if owner_link(ui, ctx, owner, 12.0) {
                            actions.push(Action::OpenDeveloperProfile(repo.owner.login.clone()));
                        }
                    } else {
                        ui.text(format!("@{owner}")).text_size(12.0).text_color(p.ink_muted).truncate();
                    }
                    ui.spacer();
                    badge_box(ui, ctx, badge);
                });
                let desc = repo
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .unwrap_or(tr("no_description"));
                ui.text(desc).text_size(13.0).line_height(18.5).text_color(p.ink_muted).line_clamp(2);
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Star).size(13.0).text_color(p.primary);
                    ui.text(compact_number(repo.stargazers_count as u64)).text_size(12.0).font_semibold();
                    if repo.download_count > 0 {
                        ui.icon(IconName::Download).size(12.0).text_color(p.ink_muted);
                        ui.text(compact_number(repo.download_count)).text_size(12.0).text_color(p.ink_muted);
                    }
                    if let Some(rating) = repo.rating.as_ref().filter(|r| r.count > 0) {
                        ui.text(format!("★ {:.1} ({})", rating.average, compact_number(u64::from(rating.count))))
                            .text_size(12.0)
                            .text_color(p.ink_muted);
                    }
                    for pl in &repo.available_platforms {
                        info_chip(ui, ctx, platform_label(*pl));
                    }
                    ui.spacer();
                    if installed {
                        ui.text(tr("installed")).text_size(11.5).font_bold().text_color(p.primary);
                    } else if let Some(tag) = repo.latest_release_tag.as_deref().filter(|t| !t.trim().is_empty()) {
                        ui.text(tag).text_size(11.5).text_color(p.ink_muted);
                    }
                    if fav {
                        ui.icon(IconName::Heart).size(13.0).text_color(p.primary);
                    }
                });
            });
        });
    });
    if resp.clicked() {
        actions.push(Action::OpenDetails(RepoKey::from_summary(repo)));
    }
    card_context_menu(ui, &resp, ctx, repo, fav, actions);
}

/// Saves / restores the scroll offset of a screen's scroll area across navigation.
pub fn sync_scroll(ui: &mut Ui<'_>, area: &Response, saved: &mut f32, restore: &mut bool) {
    if std::mem::take(restore) {
        ui.set_scroll_offset(area, *saved);
    } else {
        *saved = ui.scroll_offset(area);
    }
}

/// Formats a download progress line: `1.2 MB / 8.0 MB` or `1.2 MB downloaded`.
pub fn progress_text(downloaded: u64, total: Option<u64>) -> String {
    match total.filter(|t| *t > 0) {
        Some(t) => tf("download_progress", &[&crate::util::format_bytes(downloaded), &crate::util::format_bytes(t)]),
        None => tf("download_total_unknown", &[&crate::util::format_bytes(downloaded)]),
    }
}

/// Manga accent color swatch (40dp square, ink border, hard shadow + check when selected).
pub struct AccentSwatch {
    pub color: Color,
    pub on_color: Color,
    pub ink: Color,
    pub paper: Color,
    pub shadow: Color,
    pub mono: bool,
    pub selected: bool,
}

impl cpui::Widget for AccentSwatch {
    fn show(self, ui: &mut Ui<'_>) -> Response {
        let side = 40.0f32;
        let offset = 4.0f32;
        let full = side + offset;
        let mut response = ui.canvas(full, full).paint(|p| {
            let state = p.response();
            let pressed = state.pressed();
            let hovered = state.hovered();
            let (dx, dy) = if pressed { (offset * 0.5, offset * 0.5) } else { (0.0, 0.0) };
            let shadow = if hovered { offset + 1.0 } else { offset };
            let (sdx, sdy) = if pressed { (offset * 0.5, offset * 0.5) } else { (shadow, shadow) };
            p.rect(cpui::Rect::new(sdx, sdy, side, side), self.shadow);
            let body = cpui::Rect::new(dx, dy, side, side);
            p.rect(body, self.ink);
            let inner = cpui::Rect::new(dx + 2.5, dy + 2.5, side - 5.0, side - 5.0);
            p.rect(inner, self.color);
            if self.mono {
                // Split diagonal-ish swatch: ink upper-left triangle over the paper color.
                let mut path = cpui::Path::new();
                path.move_to(inner.x, inner.y)
                    .line_to(inner.x + inner.w, inner.y)
                    .line_to(inner.x, inner.y + inner.h)
                    .close();
                p.fill_path(&path, cpui::FillRule::NonZero, self.paper);
            }
            if self.selected {
                let check = cpui::Rect::new(dx + 10.0, dy + 10.0, 20.0, 20.0);
                p.icon(IconName::Check, check, self.on_color);
            }
        });
        if response.hovered() {
            ui.set_cursor(cpui::CursorIcon::Pointer);
        }
        if response.clicked() {
            response.mark_changed();
        }
        response
    }
}

/// Reserves room so the last hard shadow inside a scroll area never touches the edge.
pub fn bottom_inset(ui: &mut Ui<'_>, ctx: &UiCtx) {
    ui.container(Style::row().w_fill().h(6.0).bg(ctx.palette.background));
}
