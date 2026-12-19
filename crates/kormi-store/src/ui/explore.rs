//! Explore: the discovery feed as a responsive grid/list of Manga repository cards.

use cpui::{IconName, Ui};
use kormi_core::{DiscoveryPlatform, FavoriteRepo, FeedCategory, InstalledAppRecord, RepoSummary, Settings};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::state::ExploreState;
use crate::util::{error_brief, platform_label};

use super::widgets::{self, ErrorChoice};
use super::UiCtx;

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

/// Declares the Explore body inside the content pane.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut ExploreState,
    platform: DiscoveryPlatform,
    category: FeedCategory,
    settings: &Settings,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    actions: &mut Vec<Action>,
) {
    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            ui.column().w_fill().px(18.0).pt(16.0).pb(32.0).gap(14.0).children(|ui| {
                // Initial load.
                if !state.loaded && state.loading {
                    widgets::loading_state(ui, tr("feed_loading"));
                    return;
                }
                // Error with nothing to show.
                if !state.loaded && state.error.is_some() && !state.loading {
                    if let Some(err) = &state.error
                        && widgets::error_state(ui, ctx, err, false) == ErrorChoice::Retry
                    {
                        actions.push(Action::ExploreRetry);
                    }
                    return;
                }
                // A refresh failed while older items are still on screen.
                if let Some(err) = &state.error
                    && state.loaded
                    && !state.loading
                {
                    ui.alert(format!("{}: {}", tr("feed_failed_to_load"), error_brief(err))).danger();
                }

                let filtered: Vec<RepoSummary> = if category == FeedCategory::All {
                    Vec::new()
                } else {
                    state.items.iter().filter(|r| category.matches(&r.topic_codes)).cloned().collect()
                };
                let items: &[RepoSummary] = if category == FeedCategory::All { &state.items } else { &filtered };

                if items.is_empty() {
                    let subtitle = tf("feed_empty_subtitle", &[category_label(category), platform_label(platform)]);
                    if widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Compass,
                        tr("feed_empty_title"),
                        &subtitle,
                        Some((tr("feed_empty_reset"), IconName::Refresh)),
                    ) {
                        actions.push(Action::SetCategory(FeedCategory::All));
                    }
                    return;
                }

                widgets::repo_cards(
                    ui,
                    ctx,
                    items,
                    settings.repo_grid_layout,
                    None,
                    images,
                    favourites,
                    records,
                    actions,
                );

                // Bottom: load more / spinner / end cap.
                if state.has_more || state.loading_more {
                    if widgets::load_more_row(ui, ctx, state.loading_more, state.has_more) {
                        actions.push(Action::ExploreLoadMore);
                    }
                } else {
                    widgets::end_cap(ui, ctx);
                }
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}
