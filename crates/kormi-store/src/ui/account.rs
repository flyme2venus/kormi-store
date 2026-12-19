//! Account / Profile screen: signed-out sign-in methods (web OAuth + PKCE, device flow, personal
//! access token) and the signed-in profile with repositories, rate-limit info and sign-out.

use cpui::{IconName, Style, Ui};
use kormi_core::{FavoriteRepo, InstalledAppRecord, RateLimit, Settings};

use crate::account::{
    AuthErrorKind, AuthTab, AuthUiState, DeviceFlowState, GITHUB_TOKEN_SETTINGS_URL, PatForm, SessionState,
    WebAuthState, format_mmss,
};
use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::util::error_detail;

use super::UiCtx;
use super::widgets;

/// Declares the Account screen.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    session: &SessionState,
    auth: &mut AuthUiState,
    rate_limit: Option<&RateLimit>,
    settings: &Settings,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    scroll: &mut f32,
    scroll_restore: &mut bool,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            let avail = ui.available_width();
            let col_w = if session.signed_in() && !session.expired {
                (avail - 36.0).clamp(360.0, 1040.0)
            } else {
                (avail - 36.0).clamp(320.0, 640.0)
            };
            ui.row().w_fill().justify_center().children(|ui| {
                ui.column().w(col_w).pt(20.0).pb(40.0).gap(16.0).children(|ui| {
                    if session.signed_in() {
                        if session.expired {
                            expired_view(ui, ctx, auth, actions);
                        } else {
                            signed_in_view(ui, ctx, session, rate_limit, settings, images, favourites, records, actions);
                        }
                    } else {
                        if session.expired {
                            corrupt_banner(ui, ctx);
                        }
                        hero(ui, ctx);
                        signed_out_auth(ui, ctx, auth, actions);
                        ui.text(tr("account_dpapi_note"))
                            .text_size(11.5)
                            .text_color(p.ink_muted)
                            .text_align(cpui::Align::Center)
                            .w_fill();
                    }
                });
            });
        });
    widgets::sync_scroll(ui, &area, scroll, scroll_restore);
    let _ = p;
}

// ---------------------------------------------------------------------------
// Signed-out hero
// ---------------------------------------------------------------------------

fn hero(ui: &mut Ui<'_>, ctx: &UiCtx) {
    let p = ctx.palette;
    ui.column().w_fill().pt(8.0).gap(12.0).items_center().children(|ui| {
        ui.column()
            .size(68.0, 68.0)
            .items_center()
            .justify_center()
            .bg(p.primary)
            .border(2.5, p.outline)
            .box_shadow(p.hard_shadow(4.0))
            .children(|ui| {
                ui.text("K").text_size(34.0).font_bold().text_color(p.on_primary);
            });
        ui.text(tr("unlock_full_experience"))
            .text_size(28.0)
            .font_bold()
            .letter_spacing(0.3)
            .line_height(33.0)
            .text_color(p.ink)
            .text_align(cpui::Align::Center);
        ui.text(tr("profile_sign_in_description"))
            .text_size(14.0)
            .line_height(20.0)
            .text_color(p.ink_muted)
            .text_align(cpui::Align::Center);
    });

    // Benefits card.
    let style = widgets::panel_style(ctx).p(16.0).gap(2.0).box_shadow(p.hard_shadow(4.0));
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
            ui.column()
                .size(42.0, 42.0)
                .items_center()
                .justify_center()
                .bg(p.primary_tint)
                .border(1.5, p.primary)
                .children(|ui| {
                    ui.icon(IconName::Zap).size(20.0).text_color(p.primary);
                });
            ui.column().w_fill().gap(2.0).children(|ui| {
                ui.text(tr("more_requests")).text_size(15.0).font_bold().text_color(p.ink);
                ui.text(tr("more_requests_description"))
                    .text_size(13.0)
                    .line_height(18.0)
                    .text_color(p.ink_muted);
            });
        });
    });
}

fn corrupt_banner(ui: &mut Ui<'_>, ctx: &UiCtx) {
    let p = ctx.palette;
    let style = Style::column()
        .w_fill()
        .p(14.0)
        .gap(4.0)
        .bg(p.error.alpha(0.10))
        .border(2.0, p.error);
    ui.container(style).children(|ui| {
        ui.row().gap(8.0).items_center().children(|ui| {
            ui.icon(IconName::Warning).size(16.0).text_color(p.error);
            ui.text(tr("session_expired_title")).text_size(15.0).font_bold().text_color(p.error);
        });
        ui.text(tr("account_session_expired_banner"))
            .text_size(12.5)
            .line_height(18.0)
            .text_color(p.ink);
    });
}

/// The three sign-in methods: segmented tabs with the active flow's panel.
fn auth_panel(ui: &mut Ui<'_>, ctx: &UiCtx, auth: &mut AuthUiState, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = widgets::panel_style(ctx).p(16.0).gap(12.0).box_shadow(p.hard_shadow(5.0));
    ui.container(style).children(|ui| {
        widgets::overline(ui, ctx, tr("account_auth_method"));
        let mut tab = auth.tab;
        let changed = ui
            .segmented(&mut tab)
            .small()
            .w_fill()
            .aria_label(tr("account_auth_method"))
            .children(|g| {
                for option in AuthTab::ALL {
                    g.item(option, tr(option.label_key()));
                }
            });
        if changed && tab != auth.tab {
            auth.tab = tab;
            actions.push(Action::AuthTab(tab));
        }
        match auth.tab {
            AuthTab::Browser => web_panel(ui, ctx, &mut auth.web, actions),
            AuthTab::Device => device_panel(ui, ctx, &mut auth.device, actions),
            AuthTab::Token => pat_panel(ui, ctx, &mut auth.pat, actions),
        }
    });
}

/// Signed-out layout: primary web sign-in + guest + "More sign-in options" toggle.
fn signed_out_auth(ui: &mut Ui<'_>, ctx: &UiCtx, auth: &mut AuthUiState, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let web_idle = matches!(auth.web, WebAuthState::Idle | WebAuthState::Failed { .. });
    let flow_active = matches!(auth.device, DeviceFlowState::Starting { .. } | DeviceFlowState::Prompt(_))
        || matches!(auth.web, WebAuthState::Starting { .. } | WebAuthState::Completing { .. });
    let expanded = auth.show_options || flow_active || matches!(auth.web, WebAuthState::Waiting { .. });

    if !expanded {
        if ui
            .button(tr("sign_in_with_github"))
            .icon(IconName::FileGit)
            .primary()
            .large()
            .w_fill()
            .clicked()
        {
            actions.push(Action::AuthStartWeb);
        }
        if ui.button(tr("continue_as_guest")).ghost().w_fill().clicked() {
            actions.push(Action::SelectTop(crate::nav::Screen::Explore));
        }
        if ui
            .button(tr("auth_more_signin_options"))
            .icon(IconName::ChevronDown)
            .ghost()
            .small()
            .clicked()
        {
            auth.show_options = true;
        }
        return;
    }

    // If a flow started from the primary button, keep the browser tab selected and visible.
    if matches!(auth.web, WebAuthState::Starting { .. } | WebAuthState::Waiting { .. } | WebAuthState::Completing { .. }) {
        auth.show_options = true;
    }
    auth_panel(ui, ctx, auth, actions);
    ui.row().w_fill().gap(8.0).justify_center().items_center().children(|ui| {
        if ui.button(tr("continue_as_guest")).ghost().small().clicked() {
            actions.push(Action::SelectTop(crate::nav::Screen::Explore));
        }
        if web_idle
            && !matches!(auth.device, DeviceFlowState::Starting { .. } | DeviceFlowState::Prompt(_))
            && ui.button(tr("auth_hide_signin_options")).icon(IconName::ChevronUp).ghost().small().clicked()
        {
            auth.show_options = false;
            auth.tab = AuthTab::Browser;
        }
    });
    let _ = p;
}

fn error_box(ui: &mut Ui<'_>, ctx: &UiCtx, error: AuthErrorKind) {
    let p = ctx.palette;
    let style = Style::column()
        .w_fill()
        .p(12.0)
        .gap(4.0)
        .bg(p.error.alpha(0.12))
        .border(1.5, p.error);
    ui.container(style).children(|ui| {
        ui.row().gap(8.0).items_center().children(|ui| {
            ui.icon(IconName::Warning).size(16.0).text_color(p.error);
            ui.text(tr(error.title_key())).text_size(14.0).font_bold().text_color(p.error);
        });
        if let Some(hint) = error.hint_key() {
            ui.text(tr(hint)).text_size(12.5).line_height(18.0).text_color(p.ink_muted);
        }
    });
}

// ---------------------------------------------------------------------------
// Web OAuth + PKCE
// ---------------------------------------------------------------------------

fn web_panel(ui: &mut Ui<'_>, ctx: &UiCtx, web: &mut WebAuthState, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    match web {
        WebAuthState::Idle => {
            ui.text(tr("account_web_caption")).text_size(13.0).line_height(19.0).text_color(p.ink_muted);
            if ui
                .button(tr("sign_in_with_github"))
                .icon(IconName::FileGit)
                .primary()
                .w_fill()
                .clicked()
            {
                actions.push(Action::AuthStartWeb);
            }
        }
        WebAuthState::Starting { .. } => {
            ui.row().w_fill().py(8.0).gap(10.0).items_center().children(|ui| {
                ui.spinner().size(18.0);
                ui.text(tr("account_web_starting")).text_size(13.5).text_color(p.ink);
            });
        }
        WebAuthState::Waiting { pending, callback_input, paste_error } => {
            let now = kormi_core::now_ms();
            let remaining = pending.remaining_ms(now);
            ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                ui.spinner().size(18.0);
                ui.text(tr("waiting_for_authorization")).text_size(14.0).font_semibold().text_color(p.ink);
            });
            ui.text(tr("account_web_waiting_hint")).text_size(13.0).line_height(19.0).text_color(p.ink_muted);
            ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                ui.text(tf("account_web_time_left", &[&format_mmss(remaining)]))
                    .text_size(12.0)
                    .tabular_nums(true)
                    .text_color(p.ink_muted);
                let fraction = (remaining as f64 / kormi_core::WEB_OAUTH_WATCHDOG_MS as f64).clamp(0.0, 1.0);
                ui.progress(Some(fraction));
            });
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                if ui
                    .button(tr("account_web_open_again"))
                    .icon(IconName::ExternalLink)
                    .outline()
                    .small()
                    .clicked()
                {
                    actions.push(Action::OpenUrl(pending.auth_url.clone()));
                }
                if ui.button(tr("account_web_cancel")).icon(IconName::Close).ghost().small().clicked() {
                    actions.push(Action::AuthCancelWeb);
                }
            });
            ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
            widgets::overline(ui, ctx, tr("account_web_paste_title"));
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text_input(callback_input).placeholder(tr("account_web_paste_placeholder")).w_fill();
                if ui
                    .button(tr("account_web_paste_submit"))
                    .icon(IconName::Check)
                    .outline()
                    .small()
                    .clicked()
                {
                    actions.push(Action::AuthWebPasteSubmit);
                }
            });
            if let Some(err) = *paste_error {
                ui.text(tr(err.title_key())).text_size(12.5).font_semibold().text_color(p.error);
            }
        }
        WebAuthState::Completing { .. } => {
            ui.row().w_fill().py(8.0).gap(10.0).items_center().children(|ui| {
                ui.spinner().size(18.0);
                ui.text(tr("waiting_for_authorization")).text_size(13.5).text_color(p.ink);
            });
        }
        WebAuthState::Failed { error } => {
            error_box(ui, ctx, *error);
            if ui
                .button(tr("account_web_try_again"))
                .icon(IconName::Refresh)
                .primary()
                .w_fill()
                .clicked()
            {
                actions.push(Action::AuthStartWeb);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Device flow
// ---------------------------------------------------------------------------

fn device_panel(ui: &mut Ui<'_>, ctx: &UiCtx, device: &mut DeviceFlowState, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    match device {
        DeviceFlowState::Idle => {
            ui.text(tr("account_device_intro")).text_size(13.0).line_height(19.0).text_color(p.ink_muted);
            if ui
                .button(tr("account_device_start"))
                .icon(IconName::Rocket)
                .primary()
                .w_fill()
                .clicked()
            {
                actions.push(Action::AuthStartDevice);
            }
        }
        DeviceFlowState::Starting { .. } => {
            ui.row().w_fill().py(8.0).gap(10.0).items_center().children(|ui| {
                ui.spinner().size(18.0);
                ui.text(tr("account_device_starting")).text_size(13.5).text_color(p.ink);
            });
        }
        DeviceFlowState::Failed { error } => {
            error_box(ui, ctx, *error);
            if ui
                .button(tr("try_again"))
                .icon(IconName::Refresh)
                .primary()
                .w_fill()
                .clicked()
            {
                actions.push(Action::AuthStartDevice);
            }
        }
        DeviceFlowState::Prompt(prompt) => {
            let now = kormi_core::now_ms();
            let remaining = prompt.remaining_ms(now);
            let total = (prompt.expires_at_ms - prompt.started_at_ms).max(1);
            let urgent = remaining < 60_000;
            let code_style = Style::column()
                .w_fill()
                .p(14.0)
                .gap(8.0)
                .bg(p.background)
                .border(2.0, p.outline);
            ui.container(code_style).children(|ui| {
                ui.text(tr("enter_code_on_github")).text_size(13.0).text_color(p.ink_muted);
                ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                    ui.text(prompt.user_code.clone())
                        .text_size(28.0)
                        .font_bold()
                        .letter_spacing(2.5)
                        .mono()
                        .text_color(p.ink);
                    ui.spacer();
                    let code = prompt.user_code.clone();
                    let copy = ui
                        .button(tr("account_device_copy"))
                        .icon(IconName::Copy)
                        .outline()
                        .small()
                        .tooltip(tr("copy_code"));
                    if copy.clicked() {
                        actions.push(Action::CopyText(code));
                    }
                });
                let fraction = (remaining as f64 / total as f64).clamp(0.0, 1.0);
                ui.progress(Some(fraction));
                ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                    ui.text(tf("account_device_expires_in", &[&format_mmss(remaining)]))
                        .text_size(12.0)
                        .tabular_nums(true)
                        .text_color(if urgent { p.error } else { p.ink_muted });
                    ui.spacer();
                    if prompt.poll_inflight {
                        ui.spinner().size(14.0);
                    }
                });
            });
            if prompt.poll_inflight {
                ui.text(tr("account_device_polling")).text_size(12.5).text_color(p.ink_muted);
            }
            if prompt.slow_down && !prompt.poll_inflight {
                ui.text(tf("account_device_slow", &[&prompt.interval_secs.to_string()]))
                    .text_size(12.0)
                    .text_color(p.ink_muted);
            }
            let open_target = prompt.open_url().to_string();
            let poll_inflight = prompt.poll_inflight;
            if ui.button(tr("open_github")).icon(IconName::ExternalLink).primary().w_fill().clicked() {
                actions.push(Action::OpenUrl(open_target));
            }
            if ui
                .button(if poll_inflight { tr("auth_polling_status") } else { tr("auth_check_status") })
                .icon(IconName::Refresh)
                .outline()
                .w_fill()
                .loading(poll_inflight)
                .disabled(poll_inflight)
                .clicked()
            {
                actions.push(Action::AuthDeviceCheckNow);
            }
            ui.row().w_fill().justify_center().children(|ui| {
                if ui.button(tr("cancel")).ghost().small().clicked() {
                    actions.push(Action::AuthDeviceCancel);
                }
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Personal access token
// ---------------------------------------------------------------------------

fn pat_panel(ui: &mut Ui<'_>, ctx: &UiCtx, pat: &mut PatForm, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    ui.text(tr("pat_sheet_description")).text_size(13.0).line_height(19.0).text_color(p.ink_muted);
    widgets::overline(ui, ctx, tr("pat_input_label"));
    let input = ui
        .text_input(&mut pat.token)
        .placeholder(tr("pat_input_placeholder"))
        .password()
        .revealable()
        .w_fill()
        .response();
    if input.submitted() && !pat.checking {
        actions.push(Action::AuthPatSubmit);
    }
    if let Some(err) = pat.error {
        ui.text(tr(err)).text_size(12.5).font_semibold().text_color(p.error);
    }
    if let Some(notice) = pat.notice {
        ui.text(tr(notice)).text_size(12.0).text_color(p.ink_muted);
    }
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        if ui
            .button(tr("pat_open_settings"))
            .icon(IconName::ExternalLink)
            .ghost()
            .small()
            .clicked()
        {
            actions.push(Action::OpenUrl(GITHUB_TOKEN_SETTINGS_URL.to_string()));
        }
        ui.spacer();
        if ui
            .button(tr("pat_submit"))
            .icon(IconName::Key)
            .primary()
            .loading(pat.checking)
            .disabled(pat.checking)
            .clicked()
        {
            actions.push(Action::AuthPatSubmit);
        }
    });
}

// ---------------------------------------------------------------------------
// Signed-in profile
// ---------------------------------------------------------------------------

fn expired_view(ui: &mut Ui<'_>, ctx: &UiCtx, auth: &mut AuthUiState, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = Style::column()
        .w_fill()
        .p(18.0)
        .gap(10.0)
        .bg(p.error.alpha(0.08))
        .border(2.5, p.error)
        .box_shadow(p.hard_shadow(4.0));
    ui.container(style).children(|ui| {
        ui.row().gap(8.0).items_center().children(|ui| {
            ui.icon(IconName::Warning).size(20.0).text_color(p.error);
            ui.text(tr("session_expired_title")).text_size(19.0).font_bold().text_color(p.error);
        });
        ui.text(tr("session_expired_message")).text_size(13.5).line_height(19.5).text_color(p.ink);
        ui.text(tr("session_expired_hint")).text_size(12.5).text_color(p.ink_muted);
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if ui.button(tr("sign_in_again")).icon(IconName::User).primary().clicked() {
                actions.push(Action::AuthStartWeb);
            }
            if ui.button(tr("account_sign_out")).icon(IconName::LogOut).outline().clicked() {
                actions.push(Action::AccountSignOutRequest);
            }
        });
    });
    auth.show_options = true;
    auth_panel(ui, ctx, auth, actions);
}

#[allow(clippy::too_many_arguments)]
fn signed_in_view(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    session: &SessionState,
    rate_limit: Option<&RateLimit>,
    settings: &Settings,
    images: &mut ImageService,
    favourites: &[FavoriteRepo],
    records: &[InstalledAppRecord],
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let login = session.display_login().unwrap_or("").to_string();
    let avatar = session.avatar_url().map(str::to_string);
    let user = session.user.as_ref();

    // ---- Identity card
    let style = widgets::panel_style(ctx).p(18.0).gap(12.0).box_shadow(p.hard_shadow(6.0));
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(16.0).items_start().children(|ui| {
            ui.column().box_shadow(p.hard_shadow(3.0)).children(|ui| {
                widgets::icon_tile(
                    ui,
                    ctx,
                    images,
                    avatar.as_deref(),
                    if login.is_empty() { "GH" } else { &login },
                    84.0,
                );
            });
            ui.column().w_fill().gap(3.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    let name = user
                        .map(|u| u.display_name().to_string())
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| if login.is_empty() { tr("profile_title").to_string() } else { login.clone() });
                    ui.text(name).text_size(24.0).font_bold().text_color(p.ink).truncate();
                    ui.spacer();
                    if ui
                        .button(tr("logout"))
                        .icon(IconName::LogOut)
                        .outline()
                        .small()
                        .clicked()
                    {
                        actions.push(Action::AccountSignOutRequest);
                    }
                });
                if !login.is_empty() {
                    ui.text(format!("@{login}")).text_size(13.5).font_bold().text_color(p.primary);
                }
                if let Some(u) = user {
                    if let Some(bio) = u.bio.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                        ui.text(bio).text_size(13.5).line_height(19.5).text_color(p.ink_muted).line_clamp(3);
                    }
                    let has_meta = u.location.as_deref().is_some_and(|s| !s.trim().is_empty())
                        || u.company.as_deref().is_some_and(|s| !s.trim().is_empty())
                        || u.blog.as_deref().is_some_and(|s| !s.trim().is_empty());
                    if has_meta {
                        ui.flow().w_fill().gap(6.0).pt(4.0).children(|ui| {
                            if let Some(loc) = u.location.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                meta_chip(ui, ctx, IconName::MapPin, loc);
                            }
                            if let Some(company) = u.company.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                meta_chip(ui, ctx, IconName::Building, company);
                            }
                            if let Some(blog) = u.blog.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                meta_chip(ui, ctx, IconName::Link, blog);
                            }
                        });
                    }
                }
            });
        });

        if user.is_none() && session.profile_loading {
            ui.row().gap(10.0).items_center().children(|ui| {
                ui.spinner().size(18.0);
                ui.text(tr("account_profile_loading")).text_size(13.0).text_color(p.ink_muted);
            });
        } else if user.is_none()
            && let Some(err) = session.profile_error.as_ref()
        {
            ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                ui.icon(IconName::Error).size(16.0).text_color(p.error);
                ui.column().w_fill().gap(1.0).children(|ui| {
                    ui.text(tr("account_profile_load_failed")).text_size(13.5).font_semibold().text_color(p.ink);
                    ui.text(error_detail(err)).text_size(12.5).text_color(p.ink_muted);
                });
                if ui.button(tr("retry")).icon(IconName::Refresh).outline().small().clicked() {
                    actions.push(Action::AccountRefresh);
                }
            });
        } else if let Some(u) = user {
            // Metrics strip: Repos / Followers / Following.
            ui.grid_cols(3).w_fill().gap(10.0).children(|ui| {
                metric_tile(ui, ctx, &u.public_repos.to_string(), tr("profile_repos"));
                metric_tile(ui, ctx, &u.followers.to_string(), tr("followers"));
                metric_tile(ui, ctx, &u.following.to_string(), tr("following"));
            });
        }

        // Rate limit line.
        let (rate_text, rate_known) = match rate_limit {
            Some(rl) => match (rl.remaining, rl.limit) {
                (Some(rem), Some(limit)) => {
                    (tf("account_rate_limit_with_total", &[&rem.to_string(), &limit.to_string()]), true)
                }
                (Some(rem), None) => (tf("account_rate_limit", &[&rem.to_string()]), true),
                _ => (tr("account_rate_limit_unknown").to_string(), false),
            },
            None => (tr("account_rate_limit_unknown").to_string(), false),
        };
        ui.row().w_fill().gap(8.0).items_center().pt(2.0).children(|ui| {
            ui.icon(IconName::Zap).size(14.0).text_color(if rate_known { p.primary } else { p.ink_muted });
            ui.text(rate_text)
                .text_size(12.0)
                .text_color(if rate_known { p.ink } else { p.ink_muted });
            ui.spacer();
            if session.profile_loading || session.repos_loading {
                ui.spinner().size(14.0);
            }
        });
    });

    // ---- My repositories
    widgets::section_title(ui, ctx, tr("account_my_repos"));
    if let Some(err) = session.repos_error.as_ref().filter(|_| session.repos.is_empty() && !session.repos_loading) {
        let style = widgets::panel_style(ctx).p(14.0).gap(8.0);
        ui.container(style).children(|ui| {
            ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                ui.icon(IconName::Error).size(16.0).text_color(p.error);
                ui.text(error_detail(err)).text_size(13.0).text_color(p.ink_muted).w_fill();
                if ui.button(tr("retry")).icon(IconName::Refresh).outline().small().clicked() {
                    actions.push(Action::AccountRefresh);
                }
            });
        });
    } else if session.repos.is_empty() {
        if session.repos_loading || session.profile_loading {
            widgets::loading_state(ui, tr("status_loading"));
        } else {
            ui.text(tr("account_repos_empty")).text_size(13.5).text_color(p.ink_muted);
        }
    } else {
        widgets::repo_cards(
            ui,
            ctx,
            &session.repos,
            settings.repo_grid_layout,
            None,
            images,
            favourites,
            records,
            actions,
        );
        if session.repos_has_more || session.repos_loading {
            ui.column().w_fill().items_center().py(4.0).children(|ui| {
                if ui
                    .button(tr("account_repos_load_more"))
                    .icon(IconName::ChevronDown)
                    .outline()
                    .small()
                    .loading(session.repos_loading)
                    .disabled(session.repos_loading)
                    .clicked()
                {
                    actions.push(Action::AccountLoadMoreRepos);
                }
            });
        } else {
            widgets::end_cap(ui, ctx);
        }
    }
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
