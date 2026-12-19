//! Search: a real CPUI text field with IME support, sort/platform selects, recent history and the
//! shared repo card grid for results.

use cpui::{IconName, Style, Ui};
use kormi_core::{DiscoveryPlatform, FavoriteRepo, InstalledAppRecord, SearchHistoryEntry, SearchOrigin, Settings, SortBy};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::state::SearchState;
use crate::util::error_brief;

use super::widgets::{self, ErrorChoice};
use super::UiCtx;

/// Declares the Search screen (toolbar + scrollable results).
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut SearchState,
    settings: &Settings,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    history: &[SearchHistoryEntry],
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;

    // ---- toolbar (fixed above the scroll area)
    ui.column().w_fill().px(18.0).pt(14.0).pb(10.0).gap(10.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            let input = ui
                .text_input(&mut state.query)
                .placeholder(tr("search_repositories_hint"))
                .icon(IconName::Search)
                .clearable()
                .response();
            if state.focus_pending {
                ui.focus(&input);
                state.focus_pending = false;
            }
            if input.submitted() {
                actions.push(Action::SearchSubmit);
            }
            if ui.button(tr("bottom_nav_search_title")).icon(IconName::Search).primary().clicked() {
                actions.push(Action::SearchSubmit);
            }
        });
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            ui.text(tr("sort_label")).text_size(12.0).font_semibold().text_color(p.ink_muted);
            let mut sort = state.sort;
            let sort_options = [
                (SortBy::BestMatch, tr("sort_best_match")),
                (SortBy::MostStars, tr("sort_most_stars")),
                (SortBy::RecentlyUpdated, tr("sort_recently_updated")),
                (SortBy::RecentlyReleased, tr("sort_recently_released")),
            ];
            if ui.select(&mut sort, &sort_options).small().w(170.0).changed() {
                actions.push(Action::SearchSort(sort));
            }
            ui.text(tr("label_platform")).text_size(12.0).font_semibold().text_color(p.ink_muted);
            let mut platform = state.platform;
            let platform_options = [
                (DiscoveryPlatform::All, tr("category_all")),
                (DiscoveryPlatform::Android, tr("platform_android")),
                (DiscoveryPlatform::Windows, tr("platform_windows")),
                (DiscoveryPlatform::Macos, tr("platform_macos")),
                (DiscoveryPlatform::Linux, tr("platform_linux")),
            ];
            if ui.select(&mut platform, &platform_options).small().w(130.0).changed() {
                actions.push(Action::SearchPlatform(platform));
            }
            if state.origin == Some(SearchOrigin::GitHub) {
                ui.text("GitHub")
                    .text_size(11.0)
                    .font_bold()
                    .letter_spacing(0.6)
                    .text_color(p.ink_muted);
            } else if state.origin == Some(SearchOrigin::Forgejo) {
                ui.text(crate::sources::source_label(&state.source))
                    .text_size(11.0)
                    .font_bold()
                    .letter_spacing(0.6)
                    .text_color(p.ink_muted);
            }
        });
        // Search source: GitHub or a Forgejo/Gitea host (built-in or custom).
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            ui.text(tr("search_source_label")).text_size(12.0).font_semibold().text_color(p.ink_muted);
            let mut source = state.source.clone();
            let options = crate::sources::source_options(&settings.custom_forge_hosts);
            if ui
                .select(&mut source, &options)
                .small()
                .w(190.0)
                .aria_label(tr("search_source_label"))
                .changed()
                && source != state.source
            {
                actions.push(Action::SearchSource(source));
            }
            ui.spacer();
            if crate::sources::is_forge_source(&state.source) {
                ui.text(tr("search_source_forge_note"))
                    .text_size(11.5)
                    .text_color(p.ink_muted)
                    .truncate();
            }
        });
    });

    // ---- scrollable results / history
    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            ui.column().w_fill().px(18.0).pt(4.0).pb(32.0).gap(14.0).children(|ui| {
                if state.loading && state.items.is_empty() {
                    widgets::loading_state(ui, tr("status_loading"));
                    return;
                }
                if let Some(err) = &state.error
                    && state.items.is_empty()
                    && !state.loading
                    && state.searched
                {
                    if widgets::error_state(ui, ctx, err, false) == ErrorChoice::Retry {
                        actions.push(Action::SearchRetry);
                    }
                    return;
                }
                if let Some(err) = &state.error
                    && !state.items.is_empty()
                    && !state.loading
                {
                    ui.alert(error_brief(err)).danger();
                }

                let trimmed = state.query.trim();
                // Recent searches when the field is empty and there is nothing to show.
                if trimmed.is_empty() && state.items.is_empty() && !state.loading && !history.is_empty() {
                    ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                        widgets::section_title(ui, ctx, tr("recent_searches"));
                        ui.spacer();
                        if ui.button(tr("clear_all_history")).icon(IconName::Trash).ghost().small().clicked() {
                            actions.push(Action::SearchClearHistory);
                        }
                    });
                    for entry in history {
                        ui.key(("search-history", entry.query.clone()), |ui| {
                            let style = Style::row()
                                .w_fill()
                                .h(42.0)
                                .px(12.0)
                                .gap(10.0)
                                .items_center()
                                .bg(p.panel)
                                .border(1.5, p.outline_variant);
                            let (_, row) = ui
                                .container(style)
                                .hover(move |s| s.bg(p.well))
                                .children_with_response(|ui| {
                                ui.icon(IconName::History).size(15.0).text_color(p.ink_muted);
                                ui.text(&entry.query).text_size(14.0).text_color(p.ink).w_fill().truncate();
                                if ui
                                    .button("")
                                    .icon(IconName::Close)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .tooltip(tr("remove_search_history_item"))
                                    .clicked()
                                {
                                    actions.push(Action::SearchRemoveHistory(entry.query.clone()));
                                }
                            });
                            if row.clicked() {
                                actions.push(Action::SearchRun(entry.query.clone()));
                            }
                        });
                    }
                    return;
                }

                // Start state: nothing typed or searched yet.
                if !state.searched && trimmed.is_empty() && !state.loading {
                    widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Search,
                        tr("search_start_title"),
                        tr("search_start_subtitle"),
                        None,
                    );
                    return;
                }
                // A query was submitted before, the field is now blank.
                if !state.searched && trimmed.is_empty() {
                    widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Search,
                        tr("search_start_title"),
                        tr("search_start_subtitle"),
                        None,
                    );
                    return;
                }

                if state.items.is_empty() && !state.loading {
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

                // Result count line.
                let count_text = match state.total {
                    Some(total) => tf("results_found", &[&total.to_string()]),
                    None => tf("results_found", &[&state.items.len().to_string()]),
                };
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(count_text)
                        .text_size(12.0)
                        .font_semibold()
                        .letter_spacing(0.4)
                        .text_color(p.ink_muted);
                    ui.spacer();
                    if !state.submitted.is_empty() {
                        ui.text(format!("“{}”", state.submitted))
                            .text_size(12.0)
                            .text_color(p.ink_muted)
                            .truncate();
                    }
                });

                widgets::repo_cards(
                    ui,
                    ctx,
                    &state.items,
                    settings.repo_grid_layout,
                    None,
                    images,
                    favourites,
                    records,
                    actions,
                );

                if state.has_more || state.loading_more {
                    if widgets::load_more_row(ui, ctx, state.loading_more, state.has_more) {
                        actions.push(Action::SearchLoadMore);
                    }
                } else if !state.items.is_empty() {
                    widgets::end_cap(ui, ctx);
                }
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}
