//! Ratings & reviews section for the Details page, plus its composer / report / delete dialogs.

use cpui::{Align, CursorIcon, IconName, Key, Rect, Response, Sizing, Style, Ui, Widget, accesskit::Role};
use kormi_core::{Review, ReviewSort};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::nav::RepoKey;
use crate::reviews::{
    APP_LABEL_MAX, MineLoad, REPORT_NOTE_MAX, REPORT_REASONS, REVIEW_SORTS, REVIEW_TEXT_MAX, ReportDialog,
    ReviewComposer, average_text, cannot_review_key, needs_sign_in, page_error_key, rating_level_key,
    report_reason_key, sort_label_key, visible_reviews,
};
use crate::state::DetailsState;
use crate::util::relative_iso;

use super::UiCtx;
use super::details::DetailsEnv;
use super::widgets;

/// CPUI dialog keys for the review dialogs.
pub const COMPOSER_DIALOG: &str = "komi-review-composer";
pub const REPORT_DIALOG: &str = "komi-review-report";
pub const DELETE_DIALOG: &str = "komi-review-delete";

/// Read-only five-star row (`rating` clamped to 0..=5).
pub fn star_row(ui: &mut Ui<'_>, ctx: &UiCtx, rating: i32, size: f32) {
    let p = ctx.palette;
    ui.row().gap(1.0).items_center().children(|ui| {
        for i in 0..5 {
            let on = i < rating;
            let color = if on { p.primary } else { p.ink_muted.alpha(0.45) };
            ui.icon(IconName::Star).size(size).text_color(color);
        }
    });
}

/// Interactive 1..=5 star picker: click a star to set the rating, Left/Right adjust it.
pub struct StarInput<'a> {
    pub ctx: &'a UiCtx,
    pub value: &'a mut u8,
    pub star: f32,
}

impl Widget for StarInput<'_> {
    fn show(self, ui: &mut Ui<'_>) -> Response {
        let p = self.ctx.palette;
        let star = self.star;
        let gap = 4.0f32;
        let w = 5.0 * star + 4.0 * gap;
        let h = star + 2.0;
        let value = *self.value;
        let step = star + gap;
        let mut response = ui
            .canvas(w, h)
            .focusable()
            .keys(&[Key::Left, Key::Right])
            .aria_role(Role::Slider)
            .aria_range(f64::from(value), 1.0, 5.0)
            .paint(move |pnt| {
                let state = pnt.response();
                let hovered = state.hovered() || state.focused();
                for i in 0..5i32 {
                    let x = i as f32 * step;
                    let on = i < i32::from(value);
                    let color = if on {
                        p.primary
                    } else if hovered {
                        p.ink_muted.alpha(0.8)
                    } else {
                        p.ink_muted.alpha(0.45)
                    };
                    pnt.icon(IconName::Star, Rect::new(x, 1.0, star, star), color);
                }
            });
        if response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        let old = *self.value;
        if response.clicked()
            && let Some((px, _)) = ui.pointer()
            && response.rect().w > 0.0
        {
            let picked = (((px - response.rect().x) / step).floor() as i32 + 1).clamp(1, 5) as u8;
            *self.value = picked;
        }
        if ui.key_pressed_on(&response, Key::Right) {
            *self.value = (*self.value).saturating_add(1).clamp(1, 5);
        }
        if ui.key_pressed_on(&response, Key::Left) {
            *self.value = (*self.value).saturating_sub(1).max(1);
        }
        if *self.value != old {
            response.mark_changed();
        }
        response
    }
}

/// Renders the Ratings & reviews section inside the Details column.
pub fn section(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    state: &DetailsState,
    env: &DetailsEnv<'_>,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let reviews = &state.reviews;
    widgets::section_title(ui, ctx, tr("reviews_section_title"));

    // Initial load or quiet unavailable state.
    if reviews.loading && reviews.items.is_empty() && reviews.summary.is_none() && reviews.error.is_none() {
        ui.row().w_fill().py(10.0).gap(10.0).items_center().children(|ui| {
            ui.spinner().size(18.0);
            ui.text(tr("reviews_loading")).text_size(13.0).text_color(p.ink_muted);
        });
        return;
    }
    if reviews.unavailable && reviews.items.is_empty() {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.icon(IconName::Info).size(14.0).text_color(p.ink_muted);
            ui.text(tr("reviews_unavailable")).text_size(13.0).text_color(p.ink_muted);
            ui.spacer();
            if ui.button(tr("reviews_retry_load")).icon(IconName::Refresh).ghost().small().clicked() {
                actions.push(Action::ReviewsRetry(key.clone()));
            }
        });
        return;
    }
    if let Some(err) = reviews.error.as_ref().filter(|_| reviews.items.is_empty() && !reviews.loading) {
        let style = widgets::panel_style(ctx).p(14.0).gap(8.0);
        ui.container(style).children(|ui| {
            ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                widgets::error_icon_tile(ui, ctx, IconName::Error);
                ui.column().w_fill().gap(2.0).children(|ui| {
                    ui.text(tr("reviews_load_failed")).text_size(15.0).font_bold().text_color(p.ink);
                    ui.text(tr(page_error_key(err).unwrap_or("reviews_error_generic")))
                        .text_size(13.0)
                        .text_color(p.ink_muted);
                });
                if ui.button(tr("reviews_retry")).icon(IconName::Refresh).primary().clicked() {
                    actions.push(Action::ReviewsRetry(key.clone()));
                }
            });
        });
        return;
    }

    // ---- Summary panel with histogram bars (bars double as star filters).
    if let Some(summary) = reviews.summary.as_ref().filter(|s| s.count > 0) {
        let style = widgets::panel_style(ctx).p(16.0).gap(8.0).box_shadow(p.hard_shadow(4.0));
        ui.container(style).children(|ui| {
            ui.row().w_fill().gap(20.0).items_center().children(|ui| {
                ui.column().gap(3.0).items_center().children(|ui| {
                    ui.text(average_text(summary).unwrap_or_else(|| "—".to_string()))
                        .text_size(34.0)
                        .font_bold()
                        .text_color(p.primary);
                    star_row(ui, ctx, summary.average.unwrap_or(0.0).round() as i32, 16.0);
                    ui.text(tf("reviews_count_label", &[&summary.count.to_string()]))
                        .text_size(12.0)
                        .text_color(p.ink_muted);
                });
                ui.column().w_fill().gap(3.0).children(|ui| {
                    let max = (1..=5u8).map(|s| summary.stars(s)).max().unwrap_or(1).max(1);
                    for stars in (1..=5u8).rev() {
                        let count = summary.stars(stars);
                        let fraction = count as f32 / max as f32;
                        let selected = reviews.rating_filter == Some(stars);
                        let bg = if selected { p.primary_tint } else { p.background };
                        let (_, row) = ui
                            .container(
                                Style::row()
                                    .w_fill()
                                    .h(22.0)
                                    .px(6.0)
                                    .gap(8.0)
                                    .items_center()
                                    .bg(bg)
                                    .border(1.5, if selected { p.primary } else { p.outline_variant }),
                            )
                            .hover(move |s| s.bg(p.well))
                            .children_with_response(|ui| {
                                ui.text(tf("reviews_filter_stars", &[&stars.to_string()]))
                                    .text_size(11.5)
                                    .font_bold()
                                    .text_color(p.ink_muted)
                                    .w(24.0);
                                let (fill, track) = (p.primary, p.well);
                                ui.canvas(Sizing::FILL, 8.0).paint(move |c| {
                                    let (w, _) = c.size();
                                    c.rect(Rect::new(0.0, 0.0, w, 8.0), track);
                                    c.rect(Rect::new(0.0, 0.0, w * fraction, 8.0), fill);
                                });
                                ui.text(count.to_string())
                                    .text_size(11.5)
                                    .text_color(p.ink_muted)
                                    .w(34.0)
                                    .text_align(Align::End);
                            });
                        if row.clicked() {
                            actions.push(Action::ReviewsSetFilter(if selected { None } else { Some(stars) }, key.clone()));
                        }
                    }
                });
            });
        });
    }

    // ---- Controls: sort + active filter chip.
    ui.row().w_fill().gap(10.0).items_center().children(|ui| {
        ui.text(tr("reviews_sort_label")).text_size(12.0).font_semibold().text_color(p.ink_muted);
        let mut sort = reviews.sort;
        let options: Vec<(ReviewSort, &'static str)> = REVIEW_SORTS.iter().map(|s| (*s, tr(sort_label_key(*s)))).collect();
        if ui.select(&mut sort, &options).small().w(160.0).aria_label(tr("reviews_sort_label")).changed()
            && sort != reviews.sort
        {
            actions.push(Action::ReviewsSort(sort, key.clone()));
        }
        if let Some(stars) = reviews.rating_filter {
            ui.container(
                Style::row()
                    .h(28.0)
                    .px(8.0)
                    .gap(4.0)
                    .items_center()
                    .bg(p.primary_tint)
                    .border(1.5, p.primary),
            )
            .children(|ui| {
                ui.text(tf("reviews_filter_stars", &[&stars.to_string()]))
                    .text_size(12.0)
                    .font_bold()
                    .text_color(p.primary);
                if ui
                    .button("")
                    .icon(IconName::Close)
                    .icon_only()
                    .small()
                    .ghost()
                    .tooltip(tr("reviews_filter_all"))
                    .clicked()
                {
                    actions.push(Action::ReviewsSetFilter(None, key.clone()));
                }
            });
        }
        ui.spacer();
        if reviews.loading || (reviews.mine_loading && reviews.mine.state().is_none()) {
            ui.spinner().size(14.0);
        }
    });

    if let Some(notice) = reviews.notice {
        ui.text(tr(notice)).text_size(12.5).font_semibold().text_color(p.error);
    }

    // ---- Own pinned review, "Rate this app" block, sign-in / expiry hints.
    let can_write = crate::reviews::can_rate(env.signed_in, env.session_expired);
    if let Some(own) = reviews.own_review() {
        own_review_card(ui, ctx, key, own, can_write, reviews.deleting, images, actions);
    }
    if env.session_expired {
        expired_row(ui, ctx, actions);
    } else if !can_write {
        sign_in_row(ui, ctx, actions);
    } else {
        match &reviews.mine {
            MineLoad::Loaded(mine) => {
                if mine.review.is_none() {
                    if let Some(reason) = mine.cannot_review_reason.as_deref() {
                        cannot_review_row(ui, ctx, reason);
                    } else if mine.can_review {
                        rate_row(ui, ctx, key, actions);
                    }
                }
            }
            MineLoad::Error(err) => {
                if !needs_sign_in(err) {
                    ui.text(tr(page_error_key(err).unwrap_or("reviews_error_generic")))
                        .text_size(12.5)
                        .text_color(p.error);
                }
            }
            MineLoad::Loading | MineLoad::NotLoaded => {}
        }
    }

    // ---- Public review list.
    let now = kormi_core::now_ms();
    let visible = visible_reviews(reviews);
    if visible.is_empty() {
        if !reviews.loading && reviews.error.is_none() {
            let empty = if reviews.rating_filter.is_some() { tr("reviews_empty_filtered") } else { tr("reviews_empty") };
            ui.text(empty).text_size(13.0).text_color(p.ink_muted).w_fill();
        }
    } else {
        ui.column().w_fill().gap(10.0).children(|ui| {
            for review in visible {
                review_card(ui, ctx, key, review, reviews, now, images, actions);
            }
        });
        if reviews.has_more || reviews.loading_more {
            ui.column().w_fill().py(4.0).items_center().children(|ui| {
                if ui
                    .button(tr("load_more"))
                    .icon(IconName::ChevronDown)
                    .outline()
                    .small()
                    .loading(reviews.loading_more)
                    .disabled(reviews.loading_more)
                    .clicked()
                {
                    actions.push(Action::ReviewsLoadMore(key.clone()));
                }
            });
        }
    }
}

fn sign_in_row(ui: &mut Ui<'_>, ctx: &UiCtx, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = Style::row()
        .w_fill()
        .p(12.0)
        .gap(10.0)
        .items_center()
        .bg(p.background)
        .border(1.5, p.outline_variant);
    ui.container(style).children(|ui| {
        ui.icon(IconName::Info).size(15.0).text_color(p.ink_muted);
        ui.text(tr("reviews_signed_out_hint"))
            .text_size(12.5)
            .text_color(p.ink_muted)
            .w_fill();
        if ui.button(tr("reviews_sign_in")).icon(IconName::User).outline().small().clicked() {
            actions.push(Action::ReviewsGoToAccount);
        }
    });
}

fn expired_row(ui: &mut Ui<'_>, ctx: &UiCtx, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = Style::row()
        .w_fill()
        .p(12.0)
        .gap(10.0)
        .items_center()
        .bg(p.error.alpha(0.10))
        .border(1.5, p.error);
    ui.container(style).children(|ui| {
        ui.icon(IconName::Warning).size(15.0).text_color(p.error);
        ui.text(tr("reviews_error_auth_invalid"))
            .text_size(12.5)
            .font_semibold()
            .text_color(p.error)
            .w_fill();
        if ui.button(tr("sign_in_again")).icon(IconName::User).primary().small().clicked() {
            actions.push(Action::ReviewsGoToAccount);
        }
    });
}

fn cannot_review_row(ui: &mut Ui<'_>, ctx: &UiCtx, reason: &str) {
    let p = ctx.palette;
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.icon(IconName::Info).size(14.0).text_color(p.ink_muted);
        ui.text(tr(cannot_review_key(reason).unwrap_or("reviews_cannot_banned")))
            .text_size(12.5)
            .text_color(p.ink_muted);
    });
}

fn rate_row(ui: &mut Ui<'_>, ctx: &UiCtx, key: &RepoKey, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    ui.container(widgets::panel_style(ctx).p(12.0).gap(6.0)).children(|ui| {
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            ui.icon(IconName::Star).size(16.0).text_color(p.primary);
            ui.text(tr("reviews_rate_this_app")).text_size(14.0).font_semibold().text_color(p.ink);
            ui.spacer();
            ui.text(tr("reviews_composer_pick_rating")).text_size(12.0).text_color(p.ink_muted);
        });
        let mut picked = 0u8;
        let resp = ui
            .add(StarInput { ctx, value: &mut picked, star: 26.0 })
            .aria_label(tr("reviews_composer_rating_label"));
        if resp.changed() && picked > 0 {
            actions.push(Action::ReviewsNewComposer(key.clone(), picked));
        }
    });
}

fn tags_row(ui: &mut Ui<'_>, ctx: &UiCtx, review: &Review, edited: bool, date: Option<&str>, now: i64) {
    let p = ctx.palette;
    ui.row().w_fill().gap(6.0).items_center().children(|ui| {
        star_row(ui, ctx, review.rating, 13.0);
        if let Some(version) = review.version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            widgets::info_chip(ui, ctx, version);
        }
        if let Some(platform) = review.platform.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            widgets::info_chip(ui, ctx, platform);
        }
        if let Some(label) = review.app_label.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            widgets::info_chip(ui, ctx, label);
        }
        if edited {
            ui.text(tr("reviews_edited")).text_size(11.0).text_color(p.ink_muted);
        }
        ui.spacer();
        if let Some(iso) = date.filter(|d| !d.trim().is_empty()) {
            ui.text(relative_iso(iso, now)).text_size(11.5).text_color(p.ink_muted);
        }
    });
}

fn reply_block(ui: &mut Ui<'_>, ctx: &UiCtx, review: &Review) {
    let p = ctx.palette;
    let reply = review.reply.as_ref().filter(|r| !r.text.trim().is_empty());
    let Some(reply) = reply else { return };
    let style = Style::column()
        .w_fill()
        .p(10.0)
        .gap(3.0)
        .bg(p.well)
        .border(1.5, p.outline_variant);
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(6.0).items_center().children(|ui| {
            widgets::info_chip(ui, ctx, tr("reviews_developer"));
            ui.text(format!("@{}", reply.author.login))
                .text_size(12.5)
                .font_semibold()
                .text_color(p.ink)
                .truncate();
            ui.spacer();
            if let Some(date) = reply.created_at.as_deref().filter(|d| !d.trim().is_empty()) {
                ui.text(relative_iso(date, kormi_core::now_ms()))
                    .text_size(11.0)
                    .text_color(p.ink_muted);
            }
        });
        ui.text(reply.text.trim())
            .text_size(13.0)
            .line_height(18.5)
            .text_color(p.ink)
            .w_fill()
            .selectable();
    });
}

fn review_text(ui: &mut Ui<'_>, ctx: &UiCtx, key: &RepoKey, review: &Review, expanded: bool, actions: &mut Vec<Action>) {
    let Some(body) = review.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) else { return };
    let long = body.chars().count() > 420 || body.lines().count() > 6;
    if long && !expanded {
        ui.text(body)
            .text_size(13.5)
            .line_height(20.0)
            .text_color(ctx.palette.ink)
            .w_fill()
            .selectable()
            .line_clamp(6);
    } else {
        ui.text(body)
            .text_size(13.5)
            .line_height(20.0)
            .text_color(ctx.palette.ink)
            .w_fill()
            .selectable();
    }
    if long
        && ui
            .button(if expanded { tr("reviews_show_less") } else { tr("reviews_show_more") })
            .ghost()
            .small()
            .clicked()
    {
        actions.push(Action::ReviewsToggleExpanded(key.clone(), review.id.clone()));
    }
}

fn own_review_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    review: &Review,
    can_act: bool,
    deleting: bool,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let now = kormi_core::now_ms();
    let style = Style::column()
        .w_fill()
        .p(13.0)
        .gap(7.0)
        .bg(crate::theme::mix(p.panel, p.primary, 0.06))
        .border(2.0, p.primary);
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            let own_avatar = review.author.avatar_url.as_deref().filter(|u| !u.trim().is_empty());
            widgets::icon_tile(ui, ctx, images, own_avatar, &review.author.login, 34.0);
            ui.column().w_fill().gap(1.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    if !review.author.login.trim().is_empty() {
                        let (_, author_resp) = ui
                            .container(Style::row().px(4.0).py(1.0))
                            .hover(move |s| s.bg(p.well))
                            .children_with_response(|ui| {
                                ui.text(format!("@{}", review.author.login))
                                    .text_size(14.0)
                                    .font_bold()
                                    .text_color(p.ink)
                                    .truncate();
                            });
                        if author_resp.clicked() {
                            actions.push(Action::OpenDeveloperProfile(review.author.login.clone()));
                        }
                    } else {
                        ui.text("@").text_size(14.0).font_bold().text_color(p.ink);
                    }
                    widgets::info_chip(ui, ctx, tr("reviews_own_badge"));
                    ui.spacer();
                    if can_act {
                        if ui.button(tr("reviews_action_edit")).icon(IconName::Edit).outline().small().clicked() {
                            actions.push(Action::ReviewsEditComposer(key.clone()));
                        }
                        if ui
                            .button(tr("reviews_action_delete"))
                            .icon(IconName::Trash)
                            .outline()
                            .small()
                            .loading(deleting)
                            .disabled(deleting)
                            .clicked()
                        {
                            actions.push(Action::ReviewsDeleteRequest(key.clone()));
                        }
                    }
                });
                if review.hidden {
                    ui.text(tr("reviews_hidden_notice"))
                        .text_size(12.0)
                        .line_height(17.0)
                        .text_color(p.error);
                }
            });
        });
        tags_row(
            ui,
            ctx,
            review,
            review.edited,
            review.updated_at.as_deref().or(review.created_at.as_deref()),
            now,
        );
        if let Some(body) = review.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            ui.text(body).text_size(13.5).line_height(20.0).text_color(p.ink).w_fill().selectable();
        }
        if review.reply.as_ref().is_some_and(|r| !r.text.trim().is_empty()) {
            reply_block(ui, ctx, review);
        }
    });
}

fn review_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    review: &Review,
    reviews: &crate::reviews::ReviewsState,
    now: i64,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let avatar = review.author.avatar_url.as_deref().filter(|u| !u.trim().is_empty());
    let style = widgets::panel_style(ctx).p(13.0).gap(7.0);
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            widgets::icon_tile(ui, ctx, images, avatar, &review.author.login, 34.0);
            ui.column().w_fill().gap(1.0).children(|ui| {
                if !review.author.login.trim().is_empty() {
                    let (_, author_resp) = ui
                        .container(Style::row().px(4.0).py(1.0))
                        .hover(move |s| s.bg(p.well))
                        .children_with_response(|ui| {
                            ui.text(format!("@{}", review.author.login))
                                .text_size(14.0)
                                .font_bold()
                                .text_color(p.ink)
                                .truncate();
                        });
                    if author_resp.clicked() {
                        actions.push(Action::OpenDeveloperProfile(review.author.login.clone()));
                    }
                } else {
                    ui.text("@").text_size(14.0).font_bold().text_color(p.ink);
                }
                ui.text(relative_iso(review.created_at.as_deref().unwrap_or(""), now))
                    .text_size(11.5)
                    .text_color(p.ink_muted);
            });
        });
        tags_row(ui, ctx, review, review.edited, None, now);
        let expanded = reviews.expanded.contains(&review.id);
        review_text(ui, ctx, key, review, expanded, actions);
        if review.reply.as_ref().is_some_and(|r| !r.text.trim().is_empty()) {
            reply_block(ui, ctx, review);
        }
        // Footer: vote pill + report.
        let my_vote = reviews.vote_of(&review.id);
        let pending = reviews.vote_pending.contains(&review.id);
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            let pill = Style::row().h(32.0).items_center().bg(p.background).border(1.5, p.outline_variant);
            ui.container(pill).children(|ui| {
                let up = ui
                    .button("")
                    .icon(IconName::ThumbsUp)
                    .icon_only()
                    .small()
                    .when(my_vote == 1, |b| b.primary())
                    .when(my_vote != 1, |b| b.ghost())
                    .disabled(pending)
                    .tooltip(tr("reviews_upvote"));
                if up.clicked() {
                    actions.push(Action::ReviewsVote { key: key.clone(), review_id: review.id.clone(), value: 1 });
                }
                ui.text(review.score.to_string())
                    .text_size(13.0)
                    .font_bold()
                    .tabular_nums(true)
                    .text_color(if my_vote == 0 { p.ink_muted } else { p.ink })
                    .w(30.0)
                    .text_align(Align::Center);
                let down = ui
                    .button("")
                    .icon(IconName::ThumbsDown)
                    .icon_only()
                    .small()
                    .when(my_vote == -1, |b| b.primary())
                    .when(my_vote != -1, |b| b.ghost())
                    .disabled(pending)
                    .tooltip(tr("reviews_downvote"));
                if down.clicked() {
                    actions.push(Action::ReviewsVote { key: key.clone(), review_id: review.id.clone(), value: -1 });
                }
            });
            ui.spacer();
            if ui
                .button("")
                .icon(IconName::Flag)
                .icon_only()
                .small()
                .ghost()
                .tooltip(tr("reviews_report_title"))
                .clicked()
            {
                actions.push(Action::ReviewsReportOpen {
                    key: key.clone(),
                    review_id: review.id.clone(),
                    author: review.author.login.clone(),
                });
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Dialogs (need `&mut` state for the text fields)
// ---------------------------------------------------------------------------

/// Declares the composer, report and delete-confirmation dialogs when they are open.
pub fn dialogs(ui: &mut Ui<'_>, ctx: &UiCtx, key: &RepoKey, state: &mut DetailsState, actions: &mut Vec<Action>) {
    // ---- Composer (new review / edit own review)
    if let Some(composer) = state.reviews.composer.as_mut() {
        let editing = composer.editing;
        let title = tr(if editing { "reviews_composer_title_edit" } else { "reviews_composer_title_new" });
        let mut cancel = false;
        let _ = ui.dialog(COMPOSER_DIALOG).title(title).children(|ui| {
            cancel = composer_dialog(ui, ctx, key, composer, actions);
        });
        let submitting = state.reviews.composer.as_ref().is_some_and(|c| c.submitting);
        if (cancel || ui.dialog_dismissed(COMPOSER_DIALOG)) && !submitting {
            state.reviews.composer = None;
            ui.close_dialog(COMPOSER_DIALOG);
        }
    }

    // ---- Report dialog
    if let Some(report) = state.reviews.report.as_mut() {
        let mut cancel = false;
        let _ = ui.dialog(REPORT_DIALOG).title(tr("reviews_report_title")).children(|ui| {
            cancel = report_dialog(ui, ctx, key, report, actions);
        });
        let submitting = state.reviews.report.as_ref().is_some_and(|r| r.submitting);
        if (cancel || ui.dialog_dismissed(REPORT_DIALOG)) && !submitting {
            state.reviews.report = None;
            ui.close_dialog(REPORT_DIALOG);
        }
    }

    // ---- Delete confirmation
    if state.reviews.delete_confirm {
        let confirmed = ui
            .alert_dialog(DELETE_DIALOG, tr("reviews_delete_confirm_title"))
            .description(tr("reviews_delete_confirm_body"))
            .cancel(tr("reviews_cancel"))
            .confirm(tr("reviews_action_delete"))
            .danger()
            .confirmed();
        if confirmed {
            state.reviews.delete_confirm = false;
            actions.push(Action::ReviewsConfirmDelete(key.clone()));
        } else if ui.dialog_dismissed(DELETE_DIALOG) {
            state.reviews.delete_confirm = false;
        }
    }
}

/// Returns true when the Cancel button was clicked.
fn composer_dialog(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    composer: &mut ReviewComposer,
    actions: &mut Vec<Action>,
) -> bool {
    let p = ctx.palette;
    let mut cancel = false;
    ui.column().w_fill().gap(9.0).children(|ui| {
        if !composer.version.trim().is_empty() {
            ui.text(tf("reviews_composer_version", &[&composer.version]))
                .text_size(12.5)
                .font_semibold()
                .text_color(p.primary);
        }
        widgets::overline(ui, ctx, tr("reviews_composer_rating_label"));
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            ui.add(StarInput { ctx, value: &mut composer.rating, star: 26.0 })
                .aria_label(tr("reviews_composer_rating_label"));
            if let Some(level) = rating_level_key(i32::from(composer.rating)) {
                ui.text(tr(level)).text_size(14.0).font_semibold().text_color(p.ink);
            } else {
                ui.text(tr("reviews_composer_pick_rating")).text_size(12.5).text_color(p.ink_muted);
            }
        });
        widgets::overline(ui, ctx, tr("reviews_composer_text_label"));
        ui.textarea(&mut composer.text)
            .placeholder(tr("reviews_composer_hint"))
            .multiline(5)
            .max_length(REVIEW_TEXT_MAX)
            .w_fill();
        let (used, max) = composer.counter();
        ui.row().w_fill().items_center().children(|ui| {
            ui.text(tr("reviews_composer_public")).text_size(11.5).text_color(p.ink_muted);
            ui.spacer();
            ui.text(tf("reviews_composer_count", &[&used.to_string(), &max.to_string()]))
                .text_size(11.5)
                .tabular_nums(true)
                .text_color(if used > max { p.error } else { p.ink_muted });
        });
        widgets::overline(ui, ctx, tr("reviews_composer_app_label"));
        ui.text_input(&mut composer.app_label)
            .placeholder(tr("reviews_composer_app_label_placeholder"))
            .max_length(APP_LABEL_MAX)
            .w_fill();
        if let Some(err) = composer.error {
            ui.text(tr(err)).text_size(12.5).font_semibold().text_color(p.error);
        }
        ui.row().w_fill().gap(8.0).justify_end().items_center().children(|ui| {
            if ui.button(tr("reviews_cancel")).outline().disabled(composer.submitting).clicked() {
                cancel = true;
            }
            let submit_label = if composer.editing { tr("reviews_composer_submit_save") } else { tr("reviews_composer_submit_post") };
            if ui
                .button(submit_label)
                .icon(IconName::Send)
                .primary()
                .loading(composer.submitting)
                .disabled(composer.submitting)
                .clicked()
            {
                actions.push(Action::ReviewsSubmitComposer(key.clone()));
            }
        });
    });
    cancel
}

/// Returns true when the Cancel button was clicked.
fn report_dialog(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    report: &mut ReportDialog,
    actions: &mut Vec<Action>,
) -> bool {
    let p = ctx.palette;
    let mut cancel = false;
    ui.column().w_fill().gap(8.0).children(|ui| {
        if !report.author.trim().is_empty() {
            ui.text(format!("@{}", report.author)).text_size(13.0).font_semibold().text_color(p.primary);
        }
        widgets::overline(ui, ctx, tr("reviews_report_choose"));
        ui.column().w_fill().gap(4.0).children(|ui| {
            for reason in REPORT_REASONS {
                ui.radio(&mut report.reason, reason, tr(report_reason_key(reason)));
            }
        });
        widgets::overline(ui, ctx, tr("reviews_report_note"));
        ui.textarea(&mut report.note)
            .multiline(2)
            .max_length(REPORT_NOTE_MAX)
            .w_fill();
        if let Some(err) = report.error {
            ui.text(tr(err)).text_size(12.5).font_semibold().text_color(p.error);
        }
        ui.row().w_fill().gap(8.0).justify_end().items_center().children(|ui| {
            if ui.button(tr("reviews_cancel")).outline().disabled(report.submitting).clicked() {
                cancel = true;
            }
            if ui
                .button(if report.submitting { tr("reviews_report_submitting") } else { tr("reviews_report_send") })
                .icon(IconName::Flag)
                .primary()
                .loading(report.submitting)
                .disabled(report.submitting)
                .clicked()
            {
                actions.push(Action::ReviewsReportSubmit(key.clone()));
            }
        });
    });
    cancel
}
