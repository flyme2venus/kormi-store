//! Developer profile screen: identity card, metrics, meta chips and the public repositories grid.

use cpui::{IconName, Style, Ui};
use kormi_core::{FavoriteRepo, InstalledAppRecord, KormiError, Settings, UserProfile};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::profile::{normalize_blog_url, profile_web_url};
use crate::util::{error_detail, iso_date};

use super::UiCtx;
use super::widgets;

/// Declares the Developer Profile screen.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut crate::profile::DeveloperProfileState,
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
            let avail = ui.available_width();
            let col_w = (avail - 36.0).clamp(360.0, 1040.0);
            ui.row().w_fill().justify_center().children(|ui| {
                ui.column().w(col_w).pt(20.0).pb(40.0).gap(16.0).children(|ui| {
                    if let Some(profile) = state.profile.clone() {
                        profile_view(
                            ui,
                            ctx,
                            &profile,
                            &state.repos,
                            state.repos_loading,
                            state.repos_has_more,
                            state.repos_error.as_ref(),
                            settings,
                            images,
                            favourites,
                            records,
                            actions,
                        );
                    } else if let Some(err) = state.error.clone() {
                        error_view(ui, ctx, &state.username, &err, actions);
                    } else {
                        skeleton_view(ui, ctx);
                    }
                });
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}

fn skeleton_view(ui: &mut Ui<'_>, ctx: &UiCtx) {
    let p = ctx.palette;
    let style = widgets::panel_style(ctx).p(18.0).gap(14.0).box_shadow(p.hard_shadow(5.0));
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(16.0).items_center().children(|ui| {
            ui.container(Style::row().size(88.0, 88.0).bg(p.well).border(2.0, p.outline_variant));
            ui.column().w_fill().gap(8.0).children(|ui| {
                ui.container(Style::row().w(200.0).h(18.0).bg(p.well));
                ui.container(Style::row().w(120.0).h(12.0).bg(p.well));
                ui.container(Style::row().w_fill().h(10.0).bg(p.well));
            });
        });
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            ui.spinner().size(18.0);
            ui.text(tr("status_loading")).text_size(13.0).text_color(p.ink_muted);
        });
    });
    for _ in 0..2 {
        ui.container(Style::row().w_fill().p(14.0).gap(12.0).items_center().bg(p.panel).border(1.5, p.outline_variant)).children(|ui| {
            ui.container(Style::row().size(46.0, 46.0).bg(p.well));
            ui.column().w_fill().gap(6.0).children(|ui| {
                ui.container(Style::row().w(180.0).h(12.0).bg(p.well));
                ui.container(Style::row().w_fill().h(9.0).bg(p.well));
            });
        });
    }
}

fn error_view(ui: &mut Ui<'_>, ctx: &UiCtx, username: &str, err: &KormiError, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = widgets::panel_style(ctx).p(20.0).gap(12.0).box_shadow(p.hard_shadow(5.0));
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(14.0).items_center().children(|ui| {
            widgets::error_icon_tile(ui, ctx, IconName::Error);
            ui.column().w_fill().gap(3.0).children(|ui| {
                ui.text(tr("failed_to_load_profile")).text_size(17.0).font_bold().text_color(p.ink);
                ui.text(format!("@{username}")).text_size(13.0).font_semibold().text_color(p.primary);
                ui.text(error_detail(err)).text_size(13.0).line_height(18.0).text_color(p.ink_muted);
            });
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if ui.button(tr("dev_profile_retry")).icon(IconName::Refresh).primary().clicked() {
                actions.push(Action::DevProfileRetry);
            }
            if ui
                .button(tr("open_on_github"))
                .icon(IconName::ExternalLink)
                .outline()
                .clicked()
            {
                actions.push(Action::OpenUrl(profile_web_url(username)));
            }
        });
    });
}

fn meta_chip(ui: &mut Ui<'_>, ctx: &UiCtx, icon: IconName, text: &str) {
    let p = ctx.palette;
    ui.row()
        .px(7.0)
        .py(2.0)
        .gap(5.0)
        .items_center()
        .bg(p.background)
        .border(1.5, p.outline_variant)
        .children(|ui| {
            ui.icon(icon).size(12.0).text_color(p.ink_muted);
            ui.text(text).text_size(11.5).text_color(p.ink_muted).truncate();
        });
}

fn meta_link(ui: &mut Ui<'_>, ctx: &UiCtx, icon: IconName, text: &str, url: String, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let (_, resp) = ui
        .container(
            Style::row()
                .px(7.0)
                .py(2.0)
                .gap(5.0)
                .items_center()
                .bg(p.primary_tint)
                .border(1.5, p.primary),
        )
        .hover(move |s| s.bg(p.well))
        .children_with_response(|ui| {
            ui.icon(icon).size(12.0).text_color(p.primary);
            ui.text(text).text_size(11.5).font_semibold().text_color(p.primary).truncate();
        });
    if resp.clicked() {
        actions.push(Action::OpenUrl(url));
    }
}

fn metric_tile(ui: &mut Ui<'_>, ctx: &UiCtx, value: &str, label: &str) {
    let p = ctx.palette;
    ui.column()
        .w_fill()
        .p(10.0)
        .gap(1.0)
        .bg(p.well)
        .border(2.0, p.outline)
        .children(|ui| {
            ui.text(value).text_size(20.0).font_bold().text_color(p.ink).truncate();
            ui.text(label.to_uppercase())
                .text_size(10.0)
                .font_bold()
                .letter_spacing(0.8)
                .text_color(p.ink_muted)
                .truncate();
        });
}

#[allow(clippy::too_many_arguments)]
fn profile_view(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    profile: &UserProfile,
    repos: &[kormi_core::RepoSummary],
    repos_loading: bool,
    repos_has_more: bool,
    repos_error: Option<&KormiError>,
    settings: &Settings,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let login = profile.login.trim();
    let display_login = if login.is_empty() { "?" } else { login };
    let avatar = Some(profile.avatar_url.as_str()).filter(|u| !u.trim().is_empty());
    let web = if profile.html_url.trim().is_empty() {
        profile_web_url(display_login)
    } else {
        profile.html_url.trim().to_string()
    };

    // ---- Identity card
    let style = widgets::panel_style(ctx).p(18.0).gap(12.0).box_shadow(p.hard_shadow(6.0));
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(16.0).items_start().children(|ui| {
            ui.column().box_shadow(p.hard_shadow(3.0)).children(|ui| {
                widgets::icon_tile(ui, ctx, images, avatar, display_login, 92.0);
            });
            ui.column().w_fill().gap(3.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    let name = profile.display_name();
                    ui.text(if name.trim().is_empty() { display_login } else { name })
                        .text_size(25.0)
                        .font_bold()
                        .text_color(p.ink)
                        .truncate();
                    if let Some(kind) = profile.account_type.as_deref().map(str::trim).filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("User")) {
                        if kind.eq_ignore_ascii_case("Organization") {
                            widgets::info_chip(ui, ctx, tr("dev_profile_org_badge"));
                        } else {
                            widgets::info_chip(ui, ctx, &kind.to_uppercase());
                        }
                    }
                    ui.spacer();
                    if ui
                        .button(tr("open_on_github"))
                        .icon(IconName::ExternalLink)
                        .primary()
                        .small()
                        .clicked()
                    {
                        actions.push(Action::OpenUrl(web.clone()));
                    }
                });
                ui.text(format!("@{display_login}"))
                    .text_size(13.5)
                    .font_bold()
                    .text_color(p.primary);
                if let Some(bio) = profile.bio.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                    ui.text(bio).text_size(13.5).line_height(19.5).text_color(p.ink_muted).w_fill();
                }
                let has_meta = profile.company.as_deref().is_some_and(|s| !s.trim().is_empty())
                    || profile.location.as_deref().is_some_and(|s| !s.trim().is_empty())
                    || profile.blog.as_deref().is_some_and(|s| !s.trim().is_empty())
                    || profile.created_at.as_deref().is_some_and(|s| !s.trim().is_empty());
                if has_meta {
                    ui.flow().w_fill().gap(6.0).pt(4.0).children(|ui| {
                        if let Some(company) = profile.company.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            meta_chip(ui, ctx, IconName::Building, company);
                        }
                        if let Some(loc) = profile.location.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            meta_chip(ui, ctx, IconName::MapPin, loc);
                        }
                        if let Some(blog) = profile.blog.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            match normalize_blog_url(blog) {
                                Some(url) => meta_link(ui, ctx, IconName::Link, blog, url, actions),
                                None => meta_chip(ui, ctx, IconName::Link, blog),
                            }
                        }
                        if let Some(joined) = profile.created_at.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            meta_chip(
                                ui,
                                ctx,
                                IconName::Calendar,
                                &tf("dev_profile_joined", &[&iso_date(joined)]),
                            );
                        }
                    });
                }
            });
        });
        ui.grid_cols(3).w_fill().gap(10.0).children(|ui| {
            metric_tile(ui, ctx, &profile.public_repos.to_string(), tr("profile_repos"));
            metric_tile(ui, ctx, &profile.followers.to_string(), tr("followers"));
            metric_tile(ui, ctx, &profile.following.to_string(), tr("following"));
        });
    });

    // ---- Public repositories
    widgets::section_title(ui, ctx, &tf("dev_profile_repos_section", &[&repos.len().to_string()]));
    if let Some(err) = repos_error.filter(|_| repos.is_empty() && !repos_loading) {
        let style = widgets::panel_style(ctx).p(14.0).gap(8.0);
        ui.container(style).children(|ui| {
            ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                ui.icon(IconName::Error).size(16.0).text_color(p.error);
                ui.column().w_fill().gap(1.0).children(|ui| {
                    ui.text(tr("dev_profile_repos_load_failed")).text_size(13.5).font_semibold().text_color(p.ink);
                    ui.text(error_detail(err)).text_size(12.5).text_color(p.ink_muted);
                });
                if ui.button(tr("dev_profile_retry")).icon(IconName::Refresh).outline().small().clicked() {
                    actions.push(Action::DevProfileRetry);
                }
            });
        });
    } else if repos.is_empty() {
        if repos_loading {
            widgets::loading_state(ui, tr("status_loading"));
        } else {
            ui.text(tr("dev_profile_no_repos")).text_size(13.5).text_color(p.ink_muted);
        }
    } else {
        if let Some(err) = repos_error {
            ui.alert(error_detail(err)).danger();
        }
        widgets::repo_cards(
            ui,
            ctx,
            repos,
            settings.repo_grid_layout,
            None,
            images,
            favourites,
            records,
            actions,
        );
        if repos_has_more || repos_loading {
            ui.column().w_fill().items_center().py(4.0).children(|ui| {
                if ui
                    .button(tr("load_more"))
                    .icon(IconName::ChevronDown)
                    .outline()
                    .small()
                    .loading(repos_loading)
                    .disabled(repos_loading)
                    .clicked()
                {
                    actions.push(Action::DevProfileLoadMore);
                }
            });
        } else {
            widgets::end_cap(ui, ctx);
        }
    }
}
