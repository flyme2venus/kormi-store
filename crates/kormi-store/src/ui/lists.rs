//! Local lists: Favourites and Recently Viewed (persisted in the store, no network).

use cpui::{IconName, Style, Ui};
use kormi_core::{FavoriteRepo, RecentlyViewed, Settings};

use crate::actions::Action;
use crate::i18n::tr;
use crate::images::ImageService;
use crate::nav::{RepoKey, Screen};
use crate::state::{FavouritesSort, FavouritesState, RecentState};
use crate::util::{added_ago, viewed_ago};

use super::widgets;
use super::UiCtx;

/// Extracts the forge host from a repository URL (`None` for GitHub). Re-exported from
/// [`crate::starred`] so the list screens and the starred helpers share one implementation.
pub use crate::starred::host_from_url;

fn matches_query(query: &str, parts: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|word| parts.iter().any(|p| p.to_lowercase().contains(word)))
}

/// Declares the Favourites screen.
pub fn favourites(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut FavouritesState,
    favourites: &[FavoriteRepo],
    settings: &Settings,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;

    // Toolbar: search + sort (only useful when the list is non-empty).
    if !favourites.is_empty() {
        ui.row().w_fill().px(18.0).pt(14.0).pb(6.0).gap(8.0).items_center().children(|ui| {
            ui.text_input(&mut state.query)
                .placeholder(tr("search_repositories_hint"))
                .icon(IconName::Search)
                .clearable();
            let mut sort = state.sort;
            let options = [
                (FavouritesSort::RecentlyAdded, tr("sort_recently_added")),
                (FavouritesSort::Name, tr("sort_name")),
            ];
            if ui.select(&mut sort, &options).small().w(170.0).aria_label(tr("sort_label")).changed() {
                actions.push(Action::FavouritesSort(sort));
            }
        });
    }

    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            ui.column().w_fill().px(18.0).pt(8.0).pb(32.0).gap(14.0).children(|ui| {
                if favourites.is_empty() {
                    if widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Heart,
                        tr("no_favorite_repos"),
                        tr("favourites_empty_subtitle"),
                        Some((tr("bottom_nav_explore_title"), IconName::Compass)),
                    ) {
                        actions.push(Action::SelectTop(Screen::Explore));
                    }
                    return;
                }
                let mut shown: Vec<&FavoriteRepo> = favourites
                    .iter()
                    .filter(|f| {
                        matches_query(
                            &state.query,
                            &[
                                &f.repo_name,
                                &f.repo_owner,
                                f.repo_description.as_deref().unwrap_or(""),
                                f.primary_language.as_deref().unwrap_or(""),
                            ],
                        )
                    })
                    .collect();
                match state.sort {
                    FavouritesSort::RecentlyAdded => shown.sort_by(|a, b| b.added_at.cmp(&a.added_at)),
                    FavouritesSort::Name => shown.sort_by(|a, b| a.repo_name.to_lowercase().cmp(&b.repo_name.to_lowercase())),
                }
                if shown.is_empty() {
                    widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Search,
                        tr("no_repositories_found"),
                        tr("search_repositories_hint"),
                        None,
                    );
                    return;
                }
                let now = kormi_core::now_ms();
                ui.grid(340.0).w_fill().gap(16.0).children(|ui| {
                    for fav in shown {
                        ui.key(("fav", fav.repo_id, fav.repo_owner.clone(), fav.repo_name.clone()), |ui| {
                            favourite_card(ui, ctx, fav, now, images, actions);
                        });
                    }
                });
                ui.container(Style::row().w_fill().h(4.0).bg(p.background));
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}

fn favourite_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    fav: &FavoriteRepo,
    now: i64,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let avatar = if fav.repo_owner_avatar_url.trim().is_empty() { None } else { Some(fav.repo_owner_avatar_url.as_str()) };
    let style = widgets::panel_style(ctx).p(14.0).gap(8.0).box_shadow(p.hard_shadow(4.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(6.0)))
        .active(move |s| s.bg(p.well))
        .children_with_response(|ui| {
        ui.row().w_fill().gap(11.0).items_start().children(|ui| {
            widgets::icon_tile(ui, ctx, images, avatar, &fav.repo_name, 46.0);
            ui.column().w_fill().gap(3.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(&fav.repo_name)
                        .text_size(16.0)
                        .font_bold()
                        .text_color(p.ink)
                        .w_fill()
                        .truncate();
                    if ui
                        .button("")
                        .icon(IconName::Heart)
                        .icon_only()
                        .small()
                        .ghost()
                        .tooltip(tr("remove_from_favourites"))
                        .clicked()
                    {
                        actions.push(Action::RemoveFavourite(fav.repo_id));
                    }
                });
                if host_from_url(&fav.repo_url).is_none() && !fav.repo_owner.trim().is_empty() {
                    if widgets::owner_link(ui, ctx, &fav.repo_owner, 12.0) {
                        actions.push(Action::OpenDeveloperProfile(fav.repo_owner.clone()));
                    }
                } else {
                    ui.text(format!("@{}", fav.repo_owner))
                        .text_size(12.0)
                        .text_color(p.primary)
                        .font_semibold()
                        .truncate();
                }
            });
        });
        let desc = fav
            .repo_description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(tr("no_description"));
        ui.text(desc).text_size(13.0).line_height(18.5).text_color(p.ink_muted).line_clamp(2);
        ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if let Some(lang) = fav.primary_language.as_deref().filter(|l| !l.trim().is_empty()) {
                ui.text(format!("◇ {lang}")).text_size(12.0).text_color(p.ink_muted);
            }
            if let Some(v) = fav.latest_version.as_deref().filter(|v| !v.trim().is_empty()) {
                widgets::info_chip(ui, ctx, v);
            }
            ui.spacer();
            ui.text(added_ago(fav.added_at, now)).text_size(11.5).text_color(p.ink_muted);
        });
    });
    if resp.clicked() {
        actions.push(Action::OpenDetails(RepoKey::new(
            fav.repo_owner.clone(),
            fav.repo_name.clone(),
            host_from_url(&fav.repo_url),
        )));
    }
}

/// Declares the Recently Viewed screen.
pub fn recent(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut RecentState,
    recent: &[RecentlyViewed],
    settings: &Settings,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    // Header row: count + Clear history.
    ui.row().w_fill().px(18.0).pt(14.0).pb(6.0).gap(8.0).items_center().children(|ui| {
        ui.text(format!("{} · {}", tr("recently_viewed").to_uppercase(), recent.len()))
            .text_size(11.5)
            .font_bold()
            .letter_spacing(1.0)
            .text_color(p.ink_muted);
        ui.spacer();
        if ui
            .button(tr("recent_clear"))
            .icon(IconName::Trash)
            .outline()
            .small()
            .disabled(recent.is_empty())
            .clicked()
        {
            actions.push(Action::ClearRecentConfirm);
        }
    });

    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            ui.column().w_fill().px(18.0).pt(8.0).pb(32.0).gap(14.0).children(|ui| {
                if recent.is_empty() {
                    if widgets::empty_state(
                        ui,
                        ctx,
                        IconName::History,
                        tr("recent_empty_title"),
                        tr("profile_recently_viewed_description"),
                        Some((tr("bottom_nav_explore_title"), IconName::Compass)),
                    ) {
                        actions.push(Action::SelectTop(Screen::Explore));
                    }
                    return;
                }
                let now = kormi_core::now_ms();
                ui.grid(340.0).w_fill().gap(16.0).children(|ui| {
                    for item in recent {
                        ui.key(("recent", item.repo_id, item.owner.clone(), item.name.clone()), |ui| {
                            recent_card(ui, ctx, item, now, images, actions);
                        });
                    }
                });
                ui.container(Style::row().w_fill().h(4.0).bg(p.background));
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}

fn recent_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    item: &RecentlyViewed,
    now: i64,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let avatar = if item.avatar_url.trim().is_empty() { None } else { Some(item.avatar_url.as_str()) };
    let style = widgets::panel_style(ctx).p(14.0).gap(8.0).box_shadow(p.hard_shadow(4.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(6.0)))
        .active(move |s| s.bg(p.well))
        .children_with_response(|ui| {
        ui.row().w_fill().gap(11.0).items_start().children(|ui| {
            widgets::icon_tile(ui, ctx, images, avatar, &item.name, 46.0);
            ui.column().w_fill().gap(3.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(&item.name)
                        .text_size(16.0)
                        .font_bold()
                        .text_color(p.ink)
                        .w_fill()
                        .truncate();
                    if ui
                        .button("")
                        .icon(IconName::Close)
                        .icon_only()
                        .small()
                        .ghost()
                        .tooltip(tr("recently_viewed_remove_cd"))
                        .clicked()
                    {
                        actions.push(Action::RemoveRecent(item.repo_id));
                    }
                });
                if host_from_url(&item.html_url).is_none() && !item.owner.trim().is_empty() {
                    if widgets::owner_link(ui, ctx, &item.owner, 12.0) {
                        actions.push(Action::OpenDeveloperProfile(item.owner.clone()));
                    }
                } else {
                    ui.text(format!("@{}", item.owner))
                        .text_size(12.0)
                        .font_semibold()
                        .text_color(p.primary)
                        .truncate();
                }
            });
        });
        let desc = item
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(tr("no_description"));
        ui.text(desc).text_size(13.0).line_height(18.5).text_color(p.ink_muted).line_clamp(2);
        ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if let Some(lang) = item.language.as_deref().filter(|l| !l.trim().is_empty()) {
                ui.text(format!("◇ {lang}")).text_size(12.0).text_color(p.ink_muted);
            }
            if item.stargazers_count > 0 {
                ui.icon(IconName::Star).size(12.0).text_color(p.primary);
                ui.text(crate::util::compact_number(u64::from(item.stargazers_count)))
                    .text_size(11.5)
                    .text_color(p.ink_muted);
            }
            ui.spacer();
            ui.text(viewed_ago(item.viewed_at, now)).text_size(11.5).text_color(p.ink_muted);
        });
    });
    if resp.clicked() {
        actions.push(Action::OpenDetails(RepoKey::new(
            item.owner.clone(),
            item.name.clone(),
            host_from_url(&item.html_url),
        )));
    }
}
