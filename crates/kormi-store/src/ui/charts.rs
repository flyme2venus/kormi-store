//! Top Charts: Trending / Releases / Popular lists plus topic chips, sharing the repo cards.

use cpui::{IconName, Ui};
use kormi_core::{DiscoveryPlatform, FavoriteRepo, InstalledAppRecord, Settings, TopicCategory};

use crate::actions::Action;
use crate::i18n::tr;
use crate::images::ImageService;
use crate::state::{ChartSlot, ChartTab, ChartsState};
use crate::util::error_brief;

use super::widgets::{self, CardBadge, ErrorChoice};
use super::UiCtx;

fn topic_key(topic: TopicCategory) -> &'static str {
    match topic {
        TopicCategory::Privacy => "topic_privacy",
        TopicCategory::Media => "topic_media",
        TopicCategory::Productivity => "topic_productivity",
        TopicCategory::Networking => "topic_networking",
        TopicCategory::DevTools => "topic_dev_tools",
    }
}

fn topic_icon(topic: TopicCategory) -> IconName {
    match topic {
        TopicCategory::Privacy => IconName::ShieldCheck,
        TopicCategory::Media => IconName::Image,
        TopicCategory::Productivity => IconName::Checklist,
        TopicCategory::Networking => IconName::Globe,
        TopicCategory::DevTools => IconName::Terminal,
    }
}

pub const TOPICS: [TopicCategory; 5] = [
    TopicCategory::Privacy,
    TopicCategory::Media,
    TopicCategory::Productivity,
    TopicCategory::Networking,
    TopicCategory::DevTools,
];

/// Labels DNS / bare chart tabs mapping to `ChartTab`.
fn tabs() -> [(ChartTab, &'static str); 3] {
    [
        (ChartTab::Trending, tr("home_chart_trending")),
        (ChartTab::Releases, tr("home_chart_releases")),
        (ChartTab::Popular, tr("home_chart_popular")),
    ]
}

/// Declares the Top Charts body.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut ChartsState,
    platform: DiscoveryPlatform,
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
                // Chart tabs.
                ui.flow().w_fill().gap(8.0).children(|ui| {
                    for (tab, label) in tabs() {
                        let selected = state.topic.is_none() && state.tab == tab;
                        if widgets::filter_chip(ui, ctx, label, selected) {
                            actions.push(Action::ChartsTab(tab));
                        }
                    }
                });
                // Topic chips.
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    widgets::overline(ui, ctx, tr("charts_topics"));
                    for topic in TOPICS {
                        let selected = state.topic == Some(topic);
                        let label = tr(topic_key(topic));
                        let clicked = {
                            let p = ctx.palette;
                            let fg = if selected { p.on_primary } else { p.ink };
                            let (_, resp) = ui
                                .row()
                                .h(30.0)
                                .px(10.0)
                                .gap(6.0)
                                .items_center()
                                .when(selected, |s| s.bg(p.primary).border(2.0, p.outline))
                                .when(!selected, |s| s.bg(p.panel).border(1.5, p.outline_variant))
                                .hover(move |s| if selected { s.bg(p.primary_hover) } else { s.bg(p.well) })
                                .children_with_response(|ui| {
                                    ui.icon(topic_icon(topic)).size(14.0).text_color(fg);
                                    ui.text(label).text_size(12.5).font_semibold().text_color(fg);
                                });
                            resp.clicked()
                        };
                        if clicked {
                            actions.push(Action::ChartsTopic(if selected { None } else { Some(topic) }));
                        }
                    }
                });

                let slot: Option<&ChartSlot> = state.active_slot(platform);
                let loading = slot.is_some_and(|s| s.loading);
                let loaded = slot.is_some_and(|s| s.loaded);
                let error = slot.and_then(|s| s.error.as_ref());

                if !loaded && (loading || slot.is_none()) {
                    widgets::loading_state(ui, tr("feed_loading"));
                    return;
                }
                if !loaded && error.is_some() && !loading {
                    if let Some(err) = error
                        && widgets::error_state(ui, ctx, err, false) == ErrorChoice::Retry
                    {
                        actions.push(Action::ChartsRetry);
                    }
                    return;
                }
                if let Some(err) = error
                    && loaded
                    && !loading
                {
                    ui.alert(error_brief(err)).danger();
                }

                let Some(slot) = slot else { return };
                if slot.items.is_empty() {
                    if widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Award,
                        tr("feed_empty_title"),
                        tr("feed_empty_reset"),
                        Some((tr("home_retry"), IconName::Refresh)),
                    ) {
                        actions.push(Action::ChartsRetry);
                    }
                    return;
                }

                let badges: Vec<CardBadge> = match (state.topic, state.tab) {
                    (None, ChartTab::Popular) => (0..slot.items.len()).map(|i| CardBadge::Rank(i as u32 + 1)).collect(),
                    (None, ChartTab::Trending) => slot
                        .items
                        .iter()
                        .map(|r| CardBadge::Trending(r.daily_stars.unwrap_or(0)))
                        .collect(),
                    (None, ChartTab::Releases) => slot
                        .items
                        .iter()
                        .map(|r| if widgets::is_new_release(r) { CardBadge::NewRelease } else { CardBadge::None })
                        .collect(),
                    _ => Vec::new(),
                };
                widgets::repo_cards(
                    ui,
                    ctx,
                    &slot.items,
                    settings.repo_grid_layout,
                    Some(&badges),
                    images,
                    favourites,
                    records,
                    actions,
                );
                widgets::end_cap(ui, ctx);
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}
