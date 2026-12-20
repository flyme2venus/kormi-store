//! Details: header, install controls (release/channel/asset pickers + Windows install CTA),
//! stats, What's New, release list with assets, and the README rendered through [`MarkdownView`].

use cpui::{Align, CursorIcon, IconName, Side, Sizing, Style, Ui};
use kormi_core::{Release, RepoSummary, WindowsArch, WindowsAssetKind, classify_windows_asset};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::nav::RepoKey;
use crate::state::{
    Channel, CtaState, DetailsState, DownloadTask, TaskStage, is_installer_asset, latest_release_tag, resolve_release_index,
    visible_release_indices,
};
use crate::theme::mix;
use crate::util::{
    asset_arch_label, asset_kind_label, compact_number, error_detail, format_bytes, iso_date, strip_tag, version_is_newer,
};

use super::widgets::{self, ErrorChoice};
use super::UiCtx;

/// Tag for the README `custom_area` (handled by `KormiApp::paint`).
pub const README_TAG: u32 = 1;
/// Tag for the What's New release-notes `custom_area` (in-flow above Releases/README).
pub const NOTES_TAG: u32 = 2;
/// Base font size of the rendered release notes (logical pixels).
pub const NOTES_BASE_FONT: f32 = 13.5;
/// Collapsed height cap for long release notes (about eight body lines, logical pixels).
pub const NOTES_COLLAPSED_HEIGHT: f32 = 220.0;
/// Horizontal padding of the What's New panel (matches `style.p(NOTES_PANEL_PAD)`).
pub const NOTES_PANEL_PAD: f32 = 14.0;

/// Width available to the release-notes Markdown area inside the Details column.
pub fn notes_area_width(content_width: f32) -> f32 {
    (content_width.max(360.0) - 2.0 * NOTES_PANEL_PAD).max(1.0)
}

/// Derived facts about the repository's install state, computed by the app before rendering.
pub struct DetailsEnv<'a> {
    pub is_favourite: bool,
    /// Version currently installed (registry version or recorded pending install).
    pub installed_version: Option<&'a str>,
    /// A registry app matching this repository exists (Launch / Uninstall can use it).
    pub has_installed_app: bool,
    /// Active download/install task for this repository.
    pub task: Option<&'a DownloadTask>,
    pub arch: WindowsArch,
    pub prefer_exe: bool,
    /// Maximum width of the details column (from the Content width setting / window size).
    pub content_width: f32,
    pub scrollbar_enabled: bool,
    /// A GitHub token is installed (reviews can be written, voted, reported).
    pub signed_in: bool,
    /// The stored session expired (`auth_invalid`): show the "sign in again" hints.
    pub session_expired: bool,
    /// The repository is starred locally (persisted in the store).
    pub is_starred: bool,
    /// Star toggles sync with GitHub (signed in + GitHub repository).
    pub star_syncs: bool,
    /// The repository lives on github.com (star sync, developer profiles, issues & pulls),
    /// otherwise forge-specific hints/links apply.
    pub star_is_github: bool,
    /// The repository is hidden from discovery surfaces (Explore, charts, search).
    pub is_hidden: bool,
    /// Effective translation target: language code and display name.
    pub translation_target: &'a str,
    pub translation_target_name: &'a str,
    /// The selected translation provider has its credentials configured.
    pub translation_configured: bool,
}

/// Declares the Details body.
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    state: &mut DetailsState,
    env: &DetailsEnv<'_>,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    // No summary yet: either an error card or a loading state.
    if state.summary.is_none() {
        if let Some(err) = state.repo_error.clone() {
            ui.column().w_fill().h_fill().children(|ui| match widgets::error_state(ui, ctx, &err, true) {
                ErrorChoice::Retry => actions.push(Action::DetailsRetry),
                ErrorChoice::Back => actions.push(Action::Back),
                ErrorChoice::None => {}
            });
            return;
        }
        widgets::loading_state(ui, tr("status_loading"));
        return;
    }

    // A refresh failed while the previous summary is still shown.
    let refresh_error = state.repo_error.clone();
    let repo = state.summary.clone().unwrap_or_default();
    let p = ctx.palette;
    let col_w = env.content_width.max(360.0);
    let scroll_mode = widgets::scrollbar(env.scrollbar_enabled);

    let mut anchor_click: Option<f32> = None;
    let ((), area) = {
        let state: &DetailsState = &*state;
        ui.scroll()
            .fill()
            .scrollbar(scroll_mode)
            .children_with_response(|ui| {
                ui.row().w_fill().justify_center().children(|ui| {
                    ui.column().w(col_w).pt(18.0).pb(44.0).gap(24.0).children(|ui| {
                        if let Some(err) = &refresh_error {
                            ui.alert(format!("{}: {}", tr("error_state_title_generic"), error_brief_text(err))).danger();
                        }
                        header_section(ui, ctx, key, &repo, state, env, images, actions);
                        install_section(ui, ctx, &repo, state, env, actions);
                        stats_section(ui, ctx, &repo, state, key, env.star_is_github, actions);
                        whats_new_section(ui, ctx, state, env, actions);
                        super::reviews::section(ui, ctx, key, state, env, images, actions);
                        releases_section(ui, ctx, state, env, actions);
                        readme_section(ui, ctx, state, env, actions, &mut anchor_click);
                        // Reserve a little room so the last shadow never touches the scroll edge.
                        ui.container(Style::row().w_fill().h(4.0).bg(p.background));
                    });
                });
            })
    };
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
    // A README anchor click (in-page link or outline entry): jump so the heading lands near the
    // top of the scroll viewport.
    if let Some(heading_y) = anchor_click {
        let viewport_top = area.rect().y;
        let target = crate::markdown::anchor_scroll_target(state.scroll, heading_y, viewport_top, 12.0);
        state.scroll = target;
        state.scroll_restore = false;
        ui.set_scroll_offset(&area, target);
    }
}

fn error_brief_text(err: &kormi_core::KormiError) -> String {
    crate::util::error_brief(err)
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn header_section(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    repo: &RepoSummary,
    _state: &DetailsState,
    env: &DetailsEnv<'_>,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let title = if repo.name.trim().is_empty() { repo.display_title() } else { repo.name.as_str() };
    let owner = if repo.owner.login.trim().is_empty() { tr("unknown_owner") } else { repo.owner.login.as_str() };
    let avatar = if repo.owner.avatar_url.trim().is_empty() { None } else { Some(repo.owner.avatar_url.as_str()) };
    // Owner handles open the internal developer profile on GitHub; other hosts open the repo page.
    let owner_login = repo.owner.login.trim().to_string();
    let open_owner_profile = env.star_is_github && !owner_login.is_empty();
    let repo_url = repo.html_url.trim().to_string();

    let style = widgets::panel_style(ctx).p(18.0).gap(12.0).box_shadow(p.hard_shadow(6.0));
    ui.container(style).children(|ui| {
        widgets::screentone(ui, ctx);
        // Top row: icon tile, owner / name / last push, star + favourite buttons.
        ui.row().w_fill().gap(16.0).items_start().children(|ui| {
            ui.column().box_shadow(p.hard_shadow(3.0)).children(|ui| {
                let (_, avatar_resp) = ui
                    .container(Style::row())
                    .hover(move |s| s.bg(p.well))
                    .children_with_response(|ui| {
                        widgets::icon_tile(ui, ctx, images, avatar, title, 84.0);
                    });
                if avatar_resp.clicked() {
                    if open_owner_profile {
                        actions.push(Action::OpenDeveloperProfile(owner_login.clone()));
                    } else if !repo_url.is_empty() {
                        actions.push(Action::OpenUrl(repo_url.clone()));
                    }
                }
            });
            ui.column().w_fill().gap(4.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    let (_, owner_resp) = ui
                        .container(Style::row().px(4.0).py(1.0).gap(2.0).items_center())
                        .hover(move |s| s.bg(p.well))
                        .children_with_response(|ui| {
                            ui.text(format!("@{owner}"))
                                .text_size(13.0)
                                .font_bold()
                                .text_color(p.primary)
                                .truncate();
                            if open_owner_profile {
                                ui.icon(IconName::ChevronRight).size(12.0).text_color(p.ink_muted);
                            }
                        });
                    if owner_resp.hovered() && (open_owner_profile || !repo_url.is_empty()) {
                        ui.set_cursor(CursorIcon::Pointer);
                    }
                    if let (true, true) = (owner_resp.clicked(), open_owner_profile) {
                        actions.push(Action::OpenDeveloperProfile(owner_login.clone()));
                    } else if owner_resp.clicked() && !repo_url.is_empty() {
                        actions.push(Action::OpenUrl(repo_url.clone()));
                    }
                    if let Some(host) = repo.source_host.as_deref().filter(|h| !h.is_empty()) {
                        widgets::info_chip(ui, ctx, host);
                    }
                    if env.is_hidden {
                        widgets::info_chip(ui, ctx, tr("repo_hidden_badge"));
                    }
                    ui.spacer();
                    // Star (local + GitHub sync) — distinct icon and tooltip from Favourites (heart).
                    let star_label = if env.is_starred { tr("details_unstar") } else { tr("details_star") };
                    let star_hint = if env.star_syncs {
                        tr("star_hint_sync")
                    } else if env.star_is_github {
                        tr("star_hint_sign_in")
                    } else {
                        tr("star_hint_local")
                    };
                    let star_btn = ui
                        .button("")
                        .icon(IconName::Star)
                        .icon_only()
                        .small()
                        .when(env.is_starred, |b| b.primary())
                        .when(!env.is_starred, |b| b.outline())
                        .tooltip(format!("{star_label} — {star_hint}"));
                    if star_btn.clicked() {
                        actions.push(Action::ToggleStarred(repo.clone()));
                    }
                    let fav_label = if env.is_favourite { tr("remove_from_favourites") } else { tr("add_to_favourites") };
                    let fav_btn = ui
                        .button("")
                        .icon(IconName::Heart)
                        .icon_only()
                        .small()
                        .when(env.is_favourite, |b| b.primary())
                        .when(!env.is_favourite, |b| b.outline())
                        .tooltip(fav_label);
                    if fav_btn.clicked() {
                        actions.push(Action::ToggleFavourite(repo.clone()));
                    }
                });
                ui.text(title)
                    .text_size(30.0)
                    .font_bold()
                    .letter_spacing(0.3)
                    .line_height(36.0)
                    .text_color(p.ink);
                if let Some(pushed) = repo.pushed_at.as_deref().or(repo.updated_at.as_deref()).filter(|s| !s.is_empty()) {
                    ui.text(tf("details_last_push", &[&iso_date(pushed)]))
                        .text_size(12.0)
                        .text_color(p.ink_muted);
                }
            });
        });

        let desc = repo
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(tr("no_description"));
        ui.text(desc).text_size(14.5).line_height(21.0).text_color(p.ink).w_fill();

        // Topics + platform chips.
        if !repo.topics.is_empty() || !repo.available_platforms.is_empty() {
            ui.flow().w_fill().gap(6.0).children(|ui| {
                for topic in repo.topics.iter().take(10) {
                    let label = topic.trim();
                    if !label.is_empty() {
                        widgets::info_chip(ui, ctx, &format!("#{label}"));
                    }
                }
                for pl in &repo.available_platforms {
                    let label = crate::util::platform_label(*pl);
                    let p2 = ctx.palette;
                    ui.row()
                        .px(7)
                        .py(2)
                        .bg(p2.primary_tint)
                        .border(1.5, p2.primary)
                        .children(|ui| {
                            ui.text(label.to_uppercase())
                                .text_size(10.5)
                                .font_bold()
                                .letter_spacing(0.5)
                                .text_color(p2.primary);
                        });
                }
            });
        }

        // Actions row: open repository, issues / pull requests, hide/unhide.
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if !repo_url.is_empty() {
                if ui
                    .button(tr("open_repository"))
                    .icon(IconName::ExternalLink)
                    .outline()
                    .small()
                    .clicked()
                {
                    actions.push(Action::OpenUrl(repo_url.clone()));
                }
                // GitHub repos get internal Issues / Pull requests screens; other hosts open the
                // external tracker.
                if ui
                    .button(tr("issues"))
                    .icon(IconName::Bug)
                    .ghost()
                    .small()
                    .clicked()
                {
                    if env.star_is_github {
                        actions.push(Action::OpenRepoIssues(key.clone()));
                    } else {
                        actions.push(Action::OpenUrl(format!("{}/issues", repo_url.trim_end_matches('/'))));
                    }
                }
                if env.star_is_github
                    && ui
                        .button(tr("repo_pages_details_pulls_button"))
                        .icon(IconName::GitPullRequest)
                        .ghost()
                        .small()
                        .clicked()
                {
                    actions.push(Action::OpenRepoPulls(key.clone()));
                }
            }
            if env.is_hidden {
                if ui
                    .button(tr("hidden_repositories_unhide_action"))
                    .icon(IconName::Eye)
                    .outline()
                    .small()
                    .clicked()
                {
                    actions.push(Action::UnhideRepo(crate::sources::hidden_id_for(repo)));
                }
            } else if ui
                .button(tr("hide_repository"))
                .icon(IconName::EyeOff)
                .ghost()
                .small()
                .clicked()
            {
                actions.push(Action::HideRepoRequest(key.clone()));
            }
            ui.spacer();
            if let Some(version) = env.installed_version {
                ui.text(tf("details_installed_version", &[version]))
                    .text_size(12.0)
                    .font_semibold()
                    .text_color(p.primary);
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Install controls
// ---------------------------------------------------------------------------

fn label_value(ui: &mut Ui<'_>, ctx: &UiCtx, label: &str, value: &str) -> cpui::Response {
    let p = ctx.palette;
    ui.column().w_fill().gap(4.0).children(|ui| {
        ui.text(label.to_uppercase())
            .text_size(10.5)
            .font_bold()
            .letter_spacing(0.8)
            .text_color(p.primary);
        let (_, resp) = ui
            .row()
            .w_fill()
            .h(38.0)
            .px(12.0)
            .gap(8.0)
            .items_center()
            .bg(p.panel)
            .border(2.0, p.outline_variant)
            .hover(move |s| s.bg(p.well).border(2.0, p.outline))
            .children_with_response(|ui| {
                ui.text(value)
                    .text_size(13.0)
                    .font_semibold()
                    .text_color(p.ink)
                    .w_fill()
                    .truncate();
                ui.icon(IconName::ChevronDown).size(16.0).text_color(p.ink_muted);
            });
        if resp.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        resp
    })
}

fn badge_chip(ui: &mut Ui<'_>, ctx: &UiCtx, label: &str, accent: bool) {
    let p = ctx.palette;
    let (bg, fg, border) = if accent {
        (p.primary_tint, p.primary, p.primary)
    } else {
        (p.well, p.ink_muted, p.outline_variant)
    };
    ui.row()
        .px(6.0)
        .py(2.0)
        .bg(bg)
        .border(1.5, border)
        .children(|ui| {
            ui.text(label.to_uppercase())
                .text_size(10.0)
                .font_bold()
                .letter_spacing(0.5)
                .text_color(fg);
        });
}

fn install_section(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    _repo: &RepoSummary,
    state: &DetailsState,
    env: &DetailsEnv<'_>,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let style = widgets::panel_style(ctx).p(16.0).gap(12.0).box_shadow(p.hard_shadow(4.0));
    ui.container(style).children(|ui| {
        // Releases still loading or failed → status card.
        if state.releases.is_none() {
            if let Some(err) = state.rel_error.as_ref().filter(|_| !state.rel_loading) {
                ui.row().w_fill().gap(12.0).items_center().children(|ui| {
                    widgets::error_icon_tile(ui, ctx, IconName::Error);
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        ui.text(tr("releases_load_failed")).text_size(16.0).font_bold().text_color(p.ink);
                        ui.text(error_detail(err)).text_size(13.0).text_color(p.ink_muted);
                    });
                    if ui.button(tr("retry")).icon(IconName::Refresh).primary().clicked() {
                        actions.push(Action::DetailsRetry);
                    }
                });
            } else {
                ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                    ui.spinner().size(18.0);
                    ui.text(if state.rel_loading { tr("loading_releases") } else { tr("status_loading") }).muted();
                });
            }
            return;
        }
        let releases: &[Release] = state.releases.as_deref().unwrap_or(&[]);
        if releases.is_empty() {
            ui.text(tr("no_releases_published")).text_size(14.0).font_semibold().text_color(p.ink_muted);
            return;
        }

        let current = state.current_release(env.arch, env.prefer_exe);
        let current_asset = current.and_then(|r| state.current_asset(r, env.arch, env.prefer_exe));
        let auto_idx = resolve_release_index(releases, state.channel, None, env.arch, env.prefer_exe);
        let is_auto_release = match (current, auto_idx) {
            (Some(c), Some(i)) => releases[i].id == c.id,
            _ => false,
        };

        // Channel + Version + Asset pickers.
        ui.row().w_fill().gap(12.0).items_end().children(|ui| {
            // Channel (when releases exist).
            ui.column().gap(4.0).children(|ui| {
                ui.text(tr("details_channel").to_uppercase())
                    .text_size(10.5)
                    .font_bold()
                    .letter_spacing(0.8)
                    .text_color(p.primary);
                let mut channel = state.channel;
                let changed = ui.segmented(&mut channel).small().aria_label(tr("details_channel")).children(|g| {
                    g.item(Channel::Stable, tr("category_stable"));
                    g.item(Channel::PreRelease, tr("category_pre_release"));
                });
                if changed {
                    actions.push(Action::DetailsChannel(channel));
                }
            });

            // Version picker trigger.
            let version_value = current.map(|r| r.tag_name.clone()).unwrap_or_else(|| tr("no_version_selected").to_string());
            let version_resp = label_value(ui, ctx, tr("versions_title"), &version_value);
            ui.popover(&version_resp).side(Side::Bottom).align(Align::Start).w(380.0).children(|ui| {
                version_picker(ui, ctx, state, env, actions);
            });

            // Asset picker trigger.
            let asset_value = current_asset.map(|a| a.name.clone()).unwrap_or_else(|| tr("no_assets_selected").to_string());
            let asset_resp = label_value(ui, ctx, tr("assets_title"), &asset_value);
            ui.popover(&asset_resp).side(Side::Bottom).align(Align::Start).w(420.0).children(|ui| {
                asset_picker(ui, ctx, current, state, env, actions);
            });
        });

        // ---- CTA
        let cta = compute_cta(env, releases, current, current_asset);
        match cta {
            CtaState::Hidden => {}
            CtaState::Active => {
                if let Some(task) = env.task {
                    active_task_card(ui, ctx, task, actions);
                }
            }
            CtaState::Install { update } => {
                if let (Some(rel), Some(asset)) = (current, current_asset) {
                    let title = if update {
                        tf("update_to_version", &[&rel.tag_name])
                    } else if is_auto_release {
                        tr("install_latest").to_string()
                    } else {
                        tf("install_version", &[&rel.tag_name])
                    };
                    let detail = format!("{} · {}", asset.name, format_bytes(asset.size));
                    if primary_cta(ui, ctx, &title, &detail, if update { IconName::Rocket } else { IconName::Download }) {
                        actions.push(Action::DetailsInstall);
                    }
                }
            }
            CtaState::Installed => {
                ui.row().w_fill().gap(10.0).children(|ui| {
                    if ui
                        .button(tr("uninstall"))
                        .icon(IconName::Trash)
                        .outline()
                        .w_fill()
                        .clicked()
                    {
                        actions.push(Action::DetailsUninstallRequest);
                    }
                    if ui.button(tr("open_app")).icon(IconName::Play).primary().w_fill().clicked() {
                        actions.push(Action::DetailsOpen);
                    }
                });
                if !env.has_installed_app {
                    ui.text(tr("details_installer_pending"))
                        .text_size(12.0)
                        .text_color(p.ink_muted);
                }
                if let Some(v) = env.installed_version
                    && let Some(latest) = latest_release_tag(releases)
                    && version_is_newer(latest, v)
                {
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.icon(IconName::Info).size(15.0).text_color(p.primary);
                        ui.text(tf("details_update_available", &[latest]))
                            .text_size(12.5)
                            .font_semibold()
                            .text_color(p.primary);
                    });
                }
            }
            CtaState::Unavailable => {
                let (title, detail) = match (current, current_asset) {
                    (Some(_rel), Some(asset)) if !is_installer_asset(asset) => {
                        (tr("not_available").to_string(), format!("{} · {}", asset.name, tr("details_no_installer")))
                    }
                    (Some(rel), None) if rel.assets.is_empty() => {
                        (tr("not_available").to_string(), format!("{} · {}", rel.tag_name, tr("no_assets_in_list")))
                    }
                    (Some(rel), Some(asset)) => (
                        tr("no_build_for_this_device").to_string(),
                        format!("{} · {}", rel.tag_name, asset.name),
                    ),
                    (Some(rel), None) => (
                        tr("no_build_for_this_device").to_string(),
                        format!("{} · {}", rel.tag_name, tr("no_assets_selected")),
                    ),
                    (None, _) => (tr("not_available").to_string(), String::new()),
                };
                disabled_cta(ui, ctx, &title, if detail.is_empty() { None } else { Some(&detail) });
            }
        }

        // Hint line under the CTA.
        ui.row().w_fill().gap(8.0).items_start().children(|ui| {
            ui.icon(IconName::Info).size(14.0).text_color(p.ink_muted);
            ui.text(tr("details_install_notes"))
                .text_size(12.0)
                .line_height(17.0)
                .text_color(p.ink_muted)
                .w_fill();
        });
    });
}

fn compute_cta(
    env: &DetailsEnv<'_>,
    releases: &[Release],
    current: Option<&Release>,
    current_asset: Option<&kormi_core::ReleaseAsset>,
) -> CtaState {
    if env.task.is_some() {
        return CtaState::Active;
    }
    if releases.is_empty() {
        return CtaState::Hidden;
    }
    let Some(rel) = current else { return CtaState::Hidden };
    let installer = current_asset.filter(|a| is_installer_asset(a));
    match env.installed_version {
        Some(installed) => {
            let tag = rel.tag_name.as_str();
            if strip_tag(tag).eq_ignore_ascii_case(&strip_tag(installed)) {
                CtaState::Installed
            } else if version_is_newer(tag, installed) {
                // A newer release whose selected asset is a payload/archive (not an installer)
                // must not pretend the update is installed or offer to launch it.
                if installer.is_some() {
                    CtaState::Install { update: true }
                } else {
                    CtaState::Unavailable
                }
            } else if installer.is_some() {
                CtaState::Install { update: false }
            } else {
                CtaState::Installed
            }
        }
        None => {
            if installer.is_some() {
                CtaState::Install { update: false }
            } else {
                CtaState::Unavailable
            }
        }
    }
}

/// Full-width primary install button (56dp, ink border, hard shadow).
fn primary_cta(ui: &mut Ui<'_>, ctx: &UiCtx, title: &str, detail: &str, icon: IconName) -> bool {
    let p = ctx.palette;
    let style = Style::column()
        .w_fill()
        .min_h(56.0)
        .px(16.0)
        .py(8.0)
        .justify_center()
        .items_center()
        .bg(p.primary)
        .border(2.5, p.outline)
        .box_shadow(p.hard_shadow(4.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.bg(p.primary_hover))
        .active(move |s| s.bg(p.primary_active).box_shadow(p.hard_shadow(1.0)))
        .children_with_response(|ui| {
        ui.row().gap(10.0).items_center().children(|ui| {
            ui.icon(icon).size(19.0).text_color(p.on_primary);
            ui.column().gap(0).children(|ui| {
                ui.text(title)
                    .text_size(16.0)
                    .font_bold()
                    .letter_spacing(0.4)
                    .text_color(p.on_primary);
                ui.text(detail)
                    .text_size(11.5)
                    .text_color(p.on_primary.alpha(0.82))
                    .truncate();
            });
        });
    });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    resp.clicked()
}

fn disabled_cta(ui: &mut Ui<'_>, ctx: &UiCtx, title: &str, detail: Option<&str>) {
    let p = ctx.palette;
    let style = Style::column()
        .w_fill()
        .min_h(56.0)
        .px(16.0)
        .py(8.0)
        .justify_center()
        .items_center()
        .bg(p.well)
        .border(2.5, p.outline_variant);
    ui.container(style).children(|ui| {
        ui.row().gap(10.0).items_center().children(|ui| {
            ui.icon(IconName::Ban).size(18.0).text_color(p.disabled);
            ui.column().gap(0).children(|ui| {
                ui.text(title).text_size(15.5).font_bold().text_color(p.disabled);
                if let Some(d) = detail {
                    ui.text(d).text_size(11.5).text_color(p.disabled).truncate();
                }
            });
        });
    });
}

fn active_task_card(ui: &mut Ui<'_>, ctx: &UiCtx, task: &DownloadTask, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = Style::column()
        .w_fill()
        .p(14.0)
        .gap(8.0)
        .bg(mix(p.panel, p.primary, 0.07))
        .border(2.0, p.outline);
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            ui.spinner().size(18.0);
            let stage = match task.stage {
                TaskStage::Downloading => tr("downloading"),
                TaskStage::Installing => tr("installing"),
            };
            ui.text(stage.to_uppercase())
                .text_size(13.5)
                .font_bold()
                .letter_spacing(0.6)
                .text_color(p.ink);
            ui.spacer();
            let progress = if task.stage == TaskStage::Installing {
                tr("details_stage_preparing").to_string()
            } else {
                widgets::progress_text(task.downloaded, task.total.or(Some(task.asset_size).filter(|s| *s > 0)))
            };
            ui.text(progress).text_size(12.0).text_color(p.ink_muted).truncate();
            if ui
                .button("")
                .icon(IconName::Close)
                .icon_only()
                .small()
                .ghost()
                .tooltip(tr("delete_task"))
                .clicked()
            {
                actions.push(Action::DetailsCancelTask);
            }
        });
        let fraction = task.fraction().map(f64::from);
        ui.progress(fraction).aria_label(tr("downloading"));
        ui.text(format!("{} · {}", task.asset_name, task.tag))
            .text_size(11.5)
            .text_color(p.ink_muted)
            .truncate();
    });
}

fn version_picker(ui: &mut Ui<'_>, ctx: &UiCtx, state: &DetailsState, env: &DetailsEnv<'_>, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let releases = state.releases.as_deref().unwrap_or(&[]);
    let visible = visible_release_indices(releases, state.channel);
    let current_id = state.current_release(env.arch, env.prefer_exe).map(|r| r.id);
    let latest_tag = latest_release_tag(releases);
    ui.text(tr("select_version")).text_size(15.0).font_bold().text_color(p.ink);
    if visible.is_empty() {
        ui.text(tr("no_releases_published")).text_size(13.0).text_color(p.ink_muted);
        return;
    }
    ui.scroll().w_fill().max_h(320.0).children(|ui| {
        ui.column().w_fill().gap(4.0).children(|ui| {
            for idx in visible {
                let rel = &releases[idx];
                let selected = current_id == Some(rel.id);
                let style = Style::column()
                    .w_fill()
                    .p(10.0)
                    .gap(4.0)
                    .when(selected, |s| s.bg(p.primary_tint).border(1.5, p.primary))
                    .when(!selected, |s| s.border(1.5, p.outline_variant));
                let (_, resp) = ui.container(style).hover(move |s| s.bg(p.well)).children_with_response(|ui| {
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.text(&rel.tag_name)
                            .text_size(14.0)
                            .font_bold()
                            .text_color(if selected { p.primary } else { p.ink })
                            .truncate();
                        if latest_tag == Some(rel.tag_name.as_str()) {
                            badge_chip(ui, ctx, tr("latest_badge"), true);
                        }
                        if rel.is_effectively_prerelease() {
                            badge_chip(ui, ctx, tr("pre_release_badge"), false);
                        }
                        ui.spacer();
                        if let Some(date) = rel.published_or_created() {
                            ui.text(iso_date(date)).text_size(11.5).text_color(p.ink_muted);
                        }
                        if selected {
                            ui.icon(IconName::Check).size(16.0).text_color(p.primary);
                        }
                    });
                });
                if resp.clicked() {
                    actions.push(Action::DetailsPickRelease(rel.id));
                    ui.close_popover();
                }
            }
        });
    });
}

fn asset_picker(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    release: Option<&Release>,
    state: &DetailsState,
    env: &DetailsEnv<'_>,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    ui.text(tr("details_pick_asset")).text_size(15.0).font_bold().text_color(p.ink);
    let Some(rel) = release else {
        ui.text(tr("no_version_selected")).text_size(13.0).text_color(p.ink_muted);
        return;
    };
    if rel.assets.is_empty() {
        ui.text(tr("no_assets_in_list")).text_size(13.0).text_color(p.ink_muted);
        return;
    }
    let selected_id = state.current_asset(rel, env.arch, env.prefer_exe).map(|a| a.id);
    ui.scroll().w_fill().max_h(300.0).children(|ui| {
        ui.column().w_fill().gap(4.0).children(|ui| {
            for asset in &rel.assets {
                let selected = selected_id == Some(asset.id);
                let installer = is_installer_asset(asset);
                let style = Style::column()
                    .w_fill()
                    .p(9.0)
                    .gap(3.0)
                    .when(selected, |s| s.bg(p.primary_tint).border(1.5, p.primary))
                    .when(!selected, |s| s.border(1.5, p.outline_variant));
                let (_, resp) = ui.container(style).hover(move |s| s.bg(p.well)).children_with_response(|ui| {
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.text(&asset.name)
                            .text_size(12.5)
                            .font_semibold()
                            .text_color(if installer { p.ink } else { p.ink_muted })
                            .w_fill()
                            .truncate();
                        if selected {
                            ui.icon(IconName::Check).size(15.0).text_color(p.primary);
                        }
                    });
                    ui.row().w_fill().gap(5.0).items_center().children(|ui| {
                        widgets::info_chip(ui, ctx, asset_kind_label(&asset.name));
                        let arch = asset_arch_label(&asset.name);
                        if !arch.is_empty() {
                            widgets::info_chip(ui, ctx, arch);
                        }
                        ui.text(format_bytes(asset.size)).text_size(11.5).text_color(p.ink_muted);
                    });
                });
                if resp.clicked() {
                    actions.push(Action::DetailsPickAsset(asset.id));
                    ui.close_popover();
                }
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

fn stat_tile(ui: &mut Ui<'_>, ctx: &UiCtx, value: &str, label: &str, accent: bool) {
    let p = ctx.palette;
    ui.column()
        .w_fill()
        .p(13.0)
        .gap(2.0)
        .bg(p.well)
        .border(2.0, p.outline)
        .children(|ui| {
            ui.text(value)
                .text_size(21.0)
                .font_bold()
                .letter_spacing(0.3)
                .text_color(if accent { p.primary } else { p.ink })
                .truncate();
            ui.text(label.to_uppercase())
                .text_size(10.5)
                .font_bold()
                .letter_spacing(0.8)
                .text_color(p.ink_muted)
                .truncate();
        });
}

fn stats_section(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    repo: &RepoSummary,
    state: &DetailsState,
    key: &RepoKey,
    is_github: bool,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    widgets::section_title(ui, ctx, tr("details_stats_section"));
    let license = repo
        .license
        .as_ref()
        .and_then(|l| l.spdx_id.as_deref().filter(|s| !s.trim().is_empty()).or(l.name.as_deref()))
        .unwrap_or(tr("license_none"));
    let latest = state
        .releases
        .as_deref()
        .and_then(latest_release_tag)
        .unwrap_or(tr("license_none"));
    ui.grid_cols(3).w_fill().gap(12.0).children(|ui| {
        stat_tile(ui, ctx, &compact_number(u64::from(repo.forks_count)), tr("forks"), false);
        stat_tile(ui, ctx, &compact_number(u64::from(repo.stargazers_count)), tr("stars"), true);
        // Issues tile: internal Issues screen for GitHub repos, external tracker otherwise.
        let issues_url = format!("{}/issues", repo.html_url.trim_end_matches('/'));
        let (_, tile) = ui
            .column()
            .w_fill()
            .p(13.0)
            .gap(2.0)
            .bg(p.well)
            .border(2.0, p.outline)
            .hover(move |s| s.bg(p.background))
            .children_with_response(|ui| {
                ui.text(compact_number(u64::from(repo.open_issues_count)))
                    .text_size(21.0)
                    .font_bold()
                    .text_color(p.ink)
                    .truncate();
                ui.text(tr("issues").to_uppercase())
                    .text_size(10.5)
                    .font_bold()
                    .letter_spacing(0.8)
                    .text_color(p.ink_muted);
            });
        if tile.clicked() {
            if is_github {
                actions.push(Action::OpenRepoIssues(key.clone()));
            } else if !repo.html_url.trim().is_empty() {
                actions.push(Action::OpenUrl(issues_url));
            }
        }
        stat_tile(ui, ctx, &compact_number(repo.download_count), tr("downloads"), false);
        stat_tile(ui, ctx, license, tr("license"), false);
        stat_tile(ui, ctx, latest, tr("versions_title"), false);
    });
}

// ---------------------------------------------------------------------------
// What's New
// ---------------------------------------------------------------------------

/// Translation controls for one release's notes (same toolbar pattern as the README).
fn notes_translation_toolbar(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    body_hash: u64,
    tr_state: &crate::translate::ReadmeTranslation,
    env: &DetailsEnv<'_>,
    actions: &mut Vec<Action>,
) {
    use crate::translate::TranslationStatus;
    let p = ctx.palette;
    let matches = tr_state.matches(body_hash, env.translation_target);
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        let target_name = env.translation_target_name;
        if matches && tr_state.is_loading() {
            ui.spinner().size(14.0);
            ui.text(tr("translation_card_subtitle_translating"))
                .text_size(12.0)
                .text_color(p.ink_muted)
                .w_fill();
            ui.button(tr("translation_card_subtitle_translating"))
                .icon(IconName::Globe)
                .outline()
                .small()
                .loading(true)
                .disabled(true);
        } else if matches && let Some(error_key) = tr_state.error_key() {
            ui.icon(IconName::Warning).size(14.0).text_color(p.error);
            ui.text(tr(error_key))
                .text_size(12.0)
                .line_height(17.0)
                .text_color(p.error)
                .w_fill();
            if ui
                .button(tr("translation_card_retry"))
                .icon(IconName::Refresh)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::DetailsToggleNotesTranslation);
            }
        } else if matches && matches!(tr_state.status, TranslationStatus::Ready { .. }) && tr_state.show_translated {
            ui.icon(IconName::Check).size(14.0).text_color(p.primary);
            ui.text(tf("translation_card_subtitle_translated", &[target_name]))
                .text_size(12.0)
                .text_color(p.ink_muted)
                .w_fill();
            if ui
                .button(tr("translation_card_show_original"))
                .icon(IconName::FileText)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::DetailsToggleNotesTranslation);
            }
        } else {
            if !env.translation_configured {
                ui.text(tr("translation_status_missing"))
                    .text_size(11.5)
                    .text_color(p.ink_muted)
                    .w_fill();
            } else {
                ui.spacer();
            }
            if ui
                .button(tf("translation_card_translate_to", &[target_name]))
                .icon(IconName::Globe)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::DetailsToggleNotesTranslation);
            }
        }
    });
}

fn whats_new_section(ui: &mut Ui<'_>, ctx: &UiCtx, state: &DetailsState, env: &DetailsEnv<'_>, actions: &mut Vec<Action>) {
    use crate::translate::{content_hash, TranslationStatus};
    let p = ctx.palette;
    let Some(rel) = state.current_release(env.arch, env.prefer_exe) else { return };
    widgets::section_title(ui, ctx, tr("whats_new"));
    let style = widgets::panel_style(ctx).p(NOTES_PANEL_PAD).gap(8.0);
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(&rel.tag_name)
                .text_size(16.0)
                .font_bold()
                .text_color(p.primary)
                .truncate();
            if rel.is_effectively_prerelease() {
                badge_chip(ui, ctx, tr("pre_release_badge"), false);
            }
            ui.spacer();
            if let Some(date) = rel.published_or_created() {
                ui.text(iso_date(date)).text_size(12.0).text_color(p.ink_muted);
            }
        });
        let body = rel.body.as_deref().map(str::trim).filter(|b| !b.is_empty());
        match body {
            None => {
                ui.text(tr("no_release_notes")).text_size(13.5).text_color(p.ink_muted);
            }
            Some(text) => {
                let body_hash = content_hash(text);
                let tr_state = &state.notes_translation;
                notes_translation_toolbar(ui, ctx, body_hash, tr_state, env, actions);
                let showing = tr_state.matches(body_hash, env.translation_target)
                    && tr_state.show_translated
                    && matches!(tr_state.status, TranslationStatus::Ready { .. });
                let display: &str = if showing { tr_state.text.as_deref().unwrap_or(text) } else { text };
                let expanded = state.notes_expanded;
                if let Some(view) = &state.notes_markdown {
                    // Height is measured from `ui` (see `KormiApp::sync_details_notes_markdown`), so
                    // the area reserves the right space even before (or without) being painted.
                    let height = state.notes_area_height.max(24.0);
                    let area = ui
                        .custom_area(NOTES_TAG, Sizing::FILL, height)
                        .track_pointer()
                        .response();
                    let rect = area.rect();
                    if let Some(pointer) = ui.pointer() {
                        let inside = rect.w > 0.0 && rect.contains(pointer.0, pointer.1);
                        if inside && view.hits.clickable_at(pointer) {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if inside && area.clicked() {
                            if let Some(url) = view.hits.link_at(pointer) {
                                match crate::markdown::resolve_notes_link(view, url) {
                                    crate::markdown::NotesLinkAction::Open(target) => {
                                        actions.push(Action::OpenUrl(target));
                                    }
                                    crate::markdown::NotesLinkAction::MissingAnchor => {
                                        actions.push(Action::DetailsAnchorMissing);
                                    }
                                    crate::markdown::NotesLinkAction::Ignore => {}
                                }
                            } else if let Some(code) = view.hits.code_at(pointer) {
                                actions.push(Action::CopyText(code.to_string()));
                            }
                        }
                    }
                } else {
                    // Failsafe before the first layout sync: plain text without Markdown parsing.
                    ui.text(display)
                        .text_size(NOTES_BASE_FONT)
                        .line_height(20.0)
                        .text_color(p.ink)
                        .w_fill()
                        .selectable();
                }
                if state.notes_long
                    && ui
                        .button(if expanded { tr("show_less") } else { tr("read_more") })
                        .icon(if expanded { IconName::ChevronUp } else { IconName::ChevronDown })
                        .ghost()
                        .small()
                        .clicked()
                {
                    actions.push(Action::DetailsExpandNotes(!expanded));
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Releases + assets list
// ---------------------------------------------------------------------------

fn releases_section(ui: &mut Ui<'_>, ctx: &UiCtx, state: &DetailsState, env: &DetailsEnv<'_>, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let releases = state.releases.as_deref().unwrap_or(&[]);
    if releases.is_empty() {
        return;
    }
    let visible = visible_release_indices(releases, state.channel);
    if visible.is_empty() {
        return;
    }
    let current = state.current_release(env.arch, env.prefer_exe);
    let latest_tag = latest_release_tag(releases);
    widgets::section_title(ui, ctx, tr("details_releases_title"));
    const LISTED_RELEASES: usize = 6;
    ui.column().w_fill().gap(10.0).children(|ui| {
        for idx in visible.iter().copied().take(LISTED_RELEASES) {
            let rel = &releases[idx];
            let selected = current.is_some_and(|c| c.id == rel.id);
            let style = Style::column()
                .w_fill()
                .p(13.0)
                .gap(8.0)
                .when(selected, |s| s.bg(mix(p.panel, p.primary, 0.07)).border(2.0, p.primary))
                .when(!selected, |s| s.bg(p.panel).border(1.5, p.outline_variant));
            let (_, card) = ui
                .container(style)
                .hover(move |s| s.bg(mix(p.panel, p.primary, 0.05)))
                .children_with_response(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(&rel.tag_name)
                        .text_size(15.0)
                        .font_bold()
                        .text_color(if selected { p.primary } else { p.ink })
                        .truncate();
                    if latest_tag == Some(rel.tag_name.as_str()) {
                        badge_chip(ui, ctx, tr("latest_badge"), true);
                    }
                    if rel.is_effectively_prerelease() {
                        badge_chip(ui, ctx, tr("pre_release_badge"), false);
                    }
                    ui.spacer();
                    if let Some(date) = rel.published_or_created() {
                        ui.text(iso_date(date)).text_size(12.0).text_color(p.ink_muted);
                    }
                    if selected {
                        ui.icon(IconName::Check).size(16.0).text_color(p.primary);
                    }
                });
                if let Some(body) = rel.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                    let preview = crate::markdown::plain_text_preview(body, 190);
                    if !preview.is_empty() {
                        ui.text(preview).text_size(12.5).line_height(18.0).text_color(p.ink_muted).line_clamp(2);
                    }
                }
                let asset_count = rel.assets.len();
                if selected {
                    // Assets of the selected release.
                    if rel.assets.is_empty() {
                        ui.text(tr("no_assets_in_list")).text_size(12.5).text_color(p.ink_muted);
                    } else {
                        let selected_asset = state.current_asset(rel, env.arch, env.prefer_exe).map(|a| a.id);
                        ui.column().w_fill().gap(5.0).children(|ui| {
                            for asset in &rel.assets {
                                let is_selected = selected_asset == Some(asset.id);
                                let kind = classify_windows_asset(&asset.name);
                                let row_style = Style::row()
                                    .w_fill()
                                    .p(8.0)
                                    .gap(8.0)
                                    .items_center()
                                    .bg(p.background)
                                    .when(is_selected, |s| s.border(2.0, p.primary))
                                    .when(!is_selected, |s| s.border(1.5, p.outline_variant));
                                let (_, row) = ui
                                    .container(row_style)
                                    .hover(move |s| s.bg(p.well))
                                    .children_with_response(|ui| {
                                    let icon = match kind {
                                        WindowsAssetKind::Msi | WindowsAssetKind::Exe => IconName::Package,
                                        WindowsAssetKind::Other => IconName::FileArchive,
                                    };
                                    ui.icon(icon)
                                        .size(15.0)
                                        .text_color(if kind == WindowsAssetKind::Other { p.ink_muted } else { p.primary });
                                    ui.column().w_fill().gap(2.0).children(|ui| {
                                        ui.text(&asset.name)
                                            .text_size(12.5)
                                            .font_semibold()
                                            .text_color(if kind == WindowsAssetKind::Other { p.ink_muted } else { p.ink })
                                            .truncate();
                                        ui.row().gap(5.0).items_center().children(|ui| {
                                            widgets::info_chip(ui, ctx, asset_kind_label(&asset.name));
                                            let arch = asset_arch_label(&asset.name);
                                            if !arch.is_empty() {
                                                widgets::info_chip(ui, ctx, arch);
                                            }
                                            ui.text(format_bytes(asset.size))
                                                .text_size(11.5)
                                                .text_color(p.ink_muted);
                                        });
                                    });
                                    if is_selected {
                                        ui.icon(IconName::Check).size(16.0).text_color(p.primary);
                                    }
                                });
                                if row.clicked() {
                                    actions.push(Action::DetailsPickAsset(asset.id));
                                }
                            }
                        });
                    }
                } else {
                    let unit = if asset_count == 1 { "asset" } else { "assets" };
                    ui.text(format!("{asset_count} {unit}"))
                        .text_size(11.5)
                        .text_color(p.ink_muted);
                }
            });
            if card.clicked() && !selected {
                actions.push(Action::DetailsPickRelease(rel.id));
            }
        }
    });
    let hidden = visible.len().saturating_sub(LISTED_RELEASES);
    if hidden > 0 {
        ui.text(tf("details_more_releases", &[&hidden.to_string()]))
            .text_size(12.0)
            .text_color(p.ink_muted);
    }
}

// ---------------------------------------------------------------------------
// README
// ---------------------------------------------------------------------------

fn readme_translation_toolbar(ui: &mut Ui<'_>, ctx: &UiCtx, state: &DetailsState, env: &DetailsEnv<'_>, actions: &mut Vec<Action>) {
    use crate::translate::TranslationStatus;
    let p = ctx.palette;
    let tr_state = &state.readme_translation;
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        let target_name = env.translation_target_name;
        if tr_state.is_loading() {
            ui.spinner().size(14.0);
            ui.text(tr("translation_card_subtitle_translating"))
                .text_size(12.5)
                .text_color(p.ink_muted)
                .w_fill();
            ui.button(tr("translation_card_subtitle_translating"))
                .icon(IconName::Globe)
                .outline()
                .small()
                .loading(true)
                .disabled(true);
        } else if let Some(error_key) = tr_state.error_key() {
            ui.icon(IconName::Warning).size(14.0).text_color(p.error);
            ui.text(tr(error_key))
                .text_size(12.5)
                .line_height(17.5)
                .text_color(p.error)
                .w_fill();
            if ui
                .button(tr("translation_card_retry"))
                .icon(IconName::Refresh)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::DetailsToggleReadmeTranslation);
            }
        } else if matches!(tr_state.status, TranslationStatus::Ready { .. }) && tr_state.show_translated {
            ui.icon(IconName::Check).size(14.0).text_color(p.primary);
            ui.text(tf("translation_card_subtitle_translated", &[target_name]))
                .text_size(12.5)
                .text_color(p.ink_muted)
                .w_fill();
            if ui
                .button(tr("translation_card_show_original"))
                .icon(IconName::FileText)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::DetailsToggleReadmeTranslation);
            }
        } else {
            // Idle, or translated text available while showing the original.
            if !env.translation_configured {
                ui.icon(IconName::Info).size(14.0).text_color(p.ink_muted);
                ui.text(tr("translation_status_missing"))
                    .text_size(12.0)
                    .text_color(p.ink_muted)
                    .w_fill();
            } else {
                ui.spacer();
            }
            if ui
                .button(tf("translation_card_translate_to", &[target_name]))
                .icon(IconName::Globe)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::DetailsToggleReadmeTranslation);
            }
        }
    });
}

/// Popover listing the README headings; choosing one sets `pending` to its anchor key.
fn outline_popover(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    view: &crate::markdown::MarkdownView,
    pending: &mut Option<String>,
) {
    let p = ctx.palette;
    ui.text(tr("readme_outline")).text_size(15.0).font_bold().text_color(p.ink);
    ui.scroll().w_fill().max_h(340.0).children(|ui| {
        ui.column().w_fill().gap(3.0).children(|ui| {
            for entry in view.outline() {
                let indent = ((entry.level.saturating_sub(1)) as f32 * 12.0).min(48.0);
                let style = Style::row()
                    .w_fill()
                    .pl(8.0 + indent)
                    .pr(8.0)
                    .py(5.0)
                    .bg(p.background)
                    .border(1.5, p.outline_variant);
                let label = if entry.title.trim().is_empty() {
                    entry.anchor.replace('-', " ")
                } else {
                    entry.title.clone()
                };
                let anchor = entry.anchor.clone();
                let (_, resp) = ui
                    .container(style)
                    .hover(move |s| s.bg(p.well))
                    .children_with_response(|ui| {
                        ui.text(&label)
                            .text_size(12.5)
                            .font_semibold()
                            .text_color(if entry.level <= 2 { p.ink } else { p.ink_muted })
                            .w_fill()
                            .truncate();
                    });
                if resp.clicked() {
                    *pending = Some(anchor);
                    ui.close_popover();
                }
            }
        });
    });
}

fn readme_section(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &DetailsState,
    env: &DetailsEnv<'_>,
    actions: &mut Vec<Action>,
    anchor_click: &mut Option<f32>,
) {
    let p = ctx.palette;
    let mut pending_anchor: Option<String> = None;
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        widgets::section_title(ui, ctx, tr("about_this_app"));
        ui.spacer();
        if let Some(view) = &state.markdown
            && !view.outline().is_empty()
        {
            let trigger = ui
                .button(tr("readme_outline"))
                .icon(IconName::List)
                .outline()
                .small()
                .response();
            ui.popover(&trigger).side(Side::Bottom).align(Align::End).w(320.0).children(|ui| {
                outline_popover(ui, ctx, view, &mut pending_anchor);
            });
        }
    });
    if let Some(Some(doc)) = &state.readme
        && !doc.content.trim().is_empty()
    {
        readme_translation_toolbar(ui, ctx, state, env, actions);
    }
    match &state.readme {
        None => {
            ui.row().w_fill().py(16.0).gap(10.0).items_center().children(|ui| {
                ui.spinner().size(20.0);
                ui.text(tr("readme_loading")).muted();
            });
        }
        Some(None) => {
            if let Some(err) = &state.readme_error {
                let style = widgets::panel_style(ctx).p(16.0).gap(8.0);
                ui.container(style).children(|ui| {
                    ui.text(tr("readme_load_failed")).text_size(15.0).font_bold().text_color(p.ink);
                    ui.text(error_detail(err)).text_size(13.0).text_color(p.ink_muted);
                    if ui.button(tr("retry")).icon(IconName::Refresh).outline().small().clicked() {
                        actions.push(Action::DetailsRetry);
                    }
                });
            } else {
                ui.text(tr("readme_empty")).text_size(13.5).text_color(p.ink_muted);
            }
        }
        Some(Some(doc)) => {
            if let Some(view) = &state.markdown {
                let height = state.md_area_height.max(24.0);
                let area = ui
                    .custom_area(README_TAG, Sizing::FILL, height)
                    .track_pointer()
                    .response();
                let rect = area.rect();
                // An outline pick from the popover above jumps to the chosen heading.
                if let Some(anchor) = pending_anchor.take()
                    && let Some(offset) = view.anchor_offset(&anchor)
                {
                    *anchor_click = Some(rect.y + offset);
                }
                if let Some(pointer) = ui.pointer() {
                    let inside = rect.w > 0.0 && rect.contains(pointer.0, pointer.1);
                    if inside && view.hits.clickable_at(pointer) {
                        ui.set_cursor(CursorIcon::Pointer);
                    }
                    if inside && area.clicked() {
                        if let Some(url) = view.hits.link_at(pointer) {
                            match crate::markdown::resolve_readme_link(view, url) {
                                crate::markdown::ReadmeLinkAction::Anchor(offset) => {
                                    *anchor_click = Some(rect.y + offset);
                                }
                                crate::markdown::ReadmeLinkAction::MissingAnchor(_) => {
                                    actions.push(Action::DetailsAnchorMissing);
                                }
                                crate::markdown::ReadmeLinkAction::External(target) => {
                                    actions.push(Action::OpenUrl(target));
                                }
                                crate::markdown::ReadmeLinkAction::Ignore => {}
                            }
                        } else if let Some(code) = view.hits.code_at(pointer) {
                            actions.push(Action::CopyText(code.to_string()));
                        }
                    }
                }
                ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
            } else if !doc.content.trim().is_empty() {
                ui.row().w_fill().py(16.0).gap(10.0).items_center().children(|ui| {
                    ui.spinner().size(20.0);
                    ui.text(tr("readme_loading")).muted();
                });
            } else {
                ui.text(tr("readme_empty")).text_size(13.5).text_color(p.ink_muted);
            }
        }
    }
}


