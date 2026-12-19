//! Starred repositories screen: locally persisted stars with optional GitHub import and sync.

use cpui::{IconName, Style, Ui};
use kormi_core::{Settings, StarredRepository};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::nav::Screen;
use crate::starred::{host_from_url, key_for_starred, starred_time, visible_starred};
use crate::state::{StarredSort, StarredState};
use crate::util::{added_ago, compact_number};

use super::widgets;
use super::UiCtx;

/// Declares the Starred repositories screen.
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut StarredState,
    starred: &[StarredRepository],
    signed_in: bool,
    settings: &Settings,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;

    // Header: count + Import GitHub stars.
    ui.row().w_fill().px(18.0).pt(14.0).pb(6.0).gap(8.0).items_center().children(|ui| {
        ui.text(format!("{} · {}", tr("starred_repositories").to_uppercase(), starred.len()))
            .text_size(11.5)
            .font_bold()
            .letter_spacing(1.0)
            .text_color(p.ink_muted);
        ui.spacer();
        if !signed_in && !state.importing {
            ui.text(tr("star_sign_in_required")).text_size(12.0).text_color(p.ink_muted);
        }
        let import_tip = if signed_in { tr("starred_import_github") } else { tr("star_sign_in_required") };
        if ui
            .button(tr("starred_import_github"))
            .icon(IconName::Download)
            .outline()
            .small()
            .loading(state.importing)
            .disabled(state.importing)
            .tooltip(import_tip)
            .clicked()
        {
            actions.push(Action::StarredImport);
        }
    });

    // Toolbar: search + sort (only useful when there is something to filter).
    if !starred.is_empty() {
        ui.row().w_fill().px(18.0).pb(6.0).gap(8.0).items_center().children(|ui| {
            ui.text_input(&mut state.query)
                .placeholder(tr("search_repositories_hint"))
                .icon(IconName::Search)
                .clearable();
            let mut sort = state.sort;
            let options: Vec<(StarredSort, &'static str)> = StarredSort::ALL.iter().map(|s| (*s, tr(s.label_key()))).collect();
            if ui.select(&mut sort, &options).small().w(170.0).aria_label(tr("sort_label")).changed() {
                actions.push(Action::StarredSort(sort));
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
                if let Some(err) = state.import_error.clone() {
                    let style = widgets::panel_style(ctx).p(12.0).gap(8.0).border(1.5, p.error);
                    ui.container(style).children(|ui| {
                        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                            ui.icon(IconName::Warning).size(16.0).text_color(p.error);
                            ui.text(tf("starred_import_failed", &[&err]))
                                .text_size(13.0)
                                .line_height(18.0)
                                .text_color(p.ink)
                                .w_fill();
                            if ui
                                .button(tr("retry"))
                                .icon(IconName::Refresh)
                                .outline()
                                .small()
                                .loading(state.importing)
                                .disabled(state.importing)
                                .clicked()
                            {
                                actions.push(Action::StarredImport);
                            }
                        });
                    });
                }
                if starred.is_empty() {
                    if state.importing {
                        widgets::loading_state(ui, tr("starred_importing"));
                        return;
                    }
                    let subtitle = if signed_in { tr("star_repos_hint") } else { tr("starred_empty_hint_sign_in") };
                    if widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Star,
                        tr("no_starred_repos"),
                        subtitle,
                        Some((tr("bottom_nav_explore_title"), IconName::Compass)),
                    ) {
                        actions.push(Action::SelectTop(Screen::Explore));
                    }
                    return;
                }
                let shown = visible_starred(starred, state.sort, &state.query);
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
                    for item in shown {
                        ui.key(("starred", item.repo_id, item.repo_owner.clone(), item.repo_name.clone()), |ui| {
                            starred_card(ui, ctx, item, now, images, actions);
                        });
                    }
                });
                ui.container(Style::row().w_fill().h(4.0).bg(p.background));
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}

fn starred_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    item: &StarredRepository,
    now: i64,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let avatar = if item.repo_owner_avatar_url.trim().is_empty() {
        None
    } else {
        Some(item.repo_owner_avatar_url.as_str())
    };
    let host = host_from_url(&item.repo_url);
    let style = widgets::panel_style(ctx).p(14.0).gap(8.0).box_shadow(p.hard_shadow(4.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(6.0)))
        .active(move |s| s.bg(p.well))
        .children_with_response(|ui| {
            ui.row().w_fill().gap(11.0).items_start().children(|ui| {
                widgets::icon_tile(ui, ctx, images, avatar, &item.repo_name, 46.0);
                ui.column().w_fill().gap(3.0).children(|ui| {
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.text(&item.repo_name)
                            .text_size(16.0)
                            .font_bold()
                            .text_color(p.ink)
                            .w_fill()
                            .truncate();
                        if ui
                            .button("")
                            .icon(IconName::Star)
                            .icon_only()
                            .small()
                            .ghost()
                            .tooltip(tr("starred_remove"))
                            .clicked()
                        {
                            actions.push(Action::RemoveStarred(key_for_starred(item)));
                        }
                    });
                    ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                        if host.is_none() && !item.repo_owner.trim().is_empty() {
                            if widgets::owner_link(ui, ctx, &item.repo_owner, 12.0) {
                                actions.push(Action::OpenDeveloperProfile(item.repo_owner.clone()));
                            }
                        } else {
                            ui.text(format!("@{}", item.repo_owner))
                                .text_size(12.0)
                                .font_semibold()
                                .text_color(p.primary)
                                .truncate();
                        }
                        if let Some(host) = host.as_deref() {
                            widgets::info_chip(ui, ctx, host);
                        }
                    });
                });
            });
            let desc = item
                .repo_description
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .unwrap_or(tr("no_description"));
            ui.text(desc).text_size(13.0).line_height(18.5).text_color(p.ink_muted).line_clamp(2);
            ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                if let Some(lang) = item.primary_language.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
                    ui.text(format!("◇ {lang}")).text_size(12.0).text_color(p.ink_muted);
                }
                if item.stargazers_count > 0 {
                    ui.icon(IconName::Star).size(12.0).text_color(p.primary);
                    ui.text(compact_number(u64::from(item.stargazers_count)))
                        .text_size(11.5)
                        .text_color(p.ink_muted);
                }
                if item.forks_count > 0 {
                    ui.icon(IconName::GitFork).size(12.0).text_color(p.ink_muted);
                    ui.text(compact_number(u64::from(item.forks_count)))
                        .text_size(11.5)
                        .text_color(p.ink_muted);
                }
                if item.is_installed {
                    widgets::info_chip(ui, ctx, tr("card_installed"));
                }
                if let Some(v) = item.latest_version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                    widgets::info_chip(ui, ctx, v);
                }
                ui.spacer();
                ui.text(added_ago(starred_time(item), now))
                    .text_size(11.5)
                    .text_color(p.ink_muted);
            });
        });
    if resp.clicked() {
        actions.push(Action::OpenDetails(key_for_starred(item)));
    }
}
