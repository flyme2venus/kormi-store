//! Issues & Pull requests screens for GitHub repositories (pushed from the Details page).

use cpui::{Color, CursorIcon, IconName, Style, Ui};
use kormi_core::{IssueLabel, IssueState, Settings};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::nav::RepoKey;
use crate::repopages::{
    RepoPagesKind, RepoPagesState, RepoRow, filter_label_key, label_text_color, pages_web_url, parse_label_color,
};
use crate::util::{error_brief, relative_iso};

use super::UiCtx;
use super::widgets;

/// Closed / merged state colour (GitHub-like violet; the Manga palette has no purple token).
const STATE_PURPLE: u32 = 0x8250DF;

fn state_color(ctx: &UiCtx, row: &RepoRow) -> Color {
    if row.is_closed() {
        Color::hex(STATE_PURPLE)
    } else {
        ctx.palette.success
    }
}

fn state_icon(kind: RepoPagesKind, row: &RepoRow) -> IconName {
    match kind {
        RepoPagesKind::Issues => {
            if row.is_closed() {
                IconName::Success
            } else {
                IconName::Circle
            }
        }
        RepoPagesKind::Pulls => {
            if row.is_merged() {
                IconName::GitMerge
            } else {
                IconName::GitPullRequest
            }
        }
    }
}

/// Declares the Issues or Pull requests screen for `key`.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    key: &RepoKey,
    repo_url: &str,
    state: &mut RepoPagesState,
    settings: &Settings,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let kind = state.kind;

    // Forgejo / other hosts: issue pages are GitHub-only.
    if !crate::starred::is_github_key(key) {
        ui.column().w_fill().h_fill().justify_center().items_center().children(|ui| {
            if widgets::empty_state(
                ui,
                ctx,
                IconName::Info,
                tr("repo_pages_unavailable_title"),
                tr("repo_pages_unavailable_body"),
                Some((tr("open_repository"), IconName::ExternalLink)),
            ) && !repo_url.trim().is_empty()
            {
                actions.push(Action::OpenUrl(repo_url.to_string()));
            }
        });
        return;
    }

    // ---- toolbar: state filter + repo label + refresh
    ui.column().w_fill().px(18.0).pt(14.0).pb(8.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(10.0).items_center().children(|ui| {
            let mut filter = state.filter;
            let changed = ui
                .segmented(&mut filter)
                .small()
                .aria_label(tr(kind.title_key()))
                .children(|g| {
                    g.item(IssueState::Open, tr(filter_label_key(IssueState::Open)));
                    g.item(IssueState::Closed, tr(filter_label_key(IssueState::Closed)));
                });
            if changed && filter != state.filter {
                actions.push(Action::RepoPagesFilter(kind, filter));
            }
            ui.text(key.slug()).text_size(12.5).font_semibold().text_color(p.ink_muted).truncate();
            ui.spacer();
            if state.loading && !state.rows.is_empty() {
                ui.spinner().size(16.0);
            }
        });
    });

    // ---- scrollable list
    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            ui.column().w_fill().px(18.0).pt(4.0).pb(32.0).gap(10.0).children(|ui| {
                // Loading skeletons on first load.
                if state.loading && state.rows.is_empty() {
                    for _ in 0..4 {
                        skeleton_row(ui, ctx);
                    }
                    return;
                }
                // Error state when nothing is on screen yet.
                if let Some(err) = state.error.as_ref().filter(|_| state.rows.is_empty()) {
                    let style = widgets::panel_style(ctx).p(16.0).gap(10.0);
                    ui.container(style).children(|ui| {
                        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
                            widgets::error_icon_tile(ui, ctx, IconName::Error);
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                ui.text(tr("error_state_title_generic")).text_size(15.0).font_bold().text_color(p.ink);
                                ui.text(error_brief(err)).text_size(13.0).text_color(p.ink_muted);
                            });
                            if ui.button(tr("retry")).icon(IconName::Refresh).primary().clicked() {
                                actions.push(Action::RepoPagesRetry(kind));
                            }
                        });
                    });
                    return;
                }
                // Refresh failed while rows stay visible.
                if let Some(err) = state.error.as_ref().filter(|_| !state.rows.is_empty()) {
                    ui.alert(error_brief(err)).danger();
                }
                if state.rows.is_empty() {
                    let icon = match kind {
                        RepoPagesKind::Issues => IconName::Circle,
                        RepoPagesKind::Pulls => IconName::GitPullRequest,
                    };
                    widgets::empty_state(ui, ctx, icon, tr(kind.empty_key(state.filter)), "", None);
                    return;
                }
                let now = kormi_core::now_ms();
                let fallback_url = pages_web_url(&key.owner, &key.name, kind);
                for row in &state.rows {
                    ui.key(("repo-page-row", row.number()), |ui| {
                        row_card(ui, ctx, kind, row, &fallback_url, now, images, actions);
                    });
                }
                if state.has_more || state.loading_more {
                    ui.column().w_fill().py(4.0).items_center().children(|ui| {
                        if ui
                            .button(tr("load_more"))
                            .icon(IconName::ChevronDown)
                            .outline()
                            .small()
                            .loading(state.loading_more)
                            .disabled(state.is_busy())
                            .clicked()
                        {
                            actions.push(Action::RepoPagesLoadMore(kind));
                        }
                    });
                } else {
                    widgets::end_cap(ui, ctx);
                }
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}

fn skeleton_row(ui: &mut Ui<'_>, ctx: &UiCtx) {
    let p = ctx.palette;
    let style = Style::row()
        .w_fill()
        .p(14.0)
        .gap(12.0)
        .items_center()
        .bg(p.panel)
        .border(1.5, p.outline_variant);
    ui.container(style).children(|ui| {
        ui.container(Style::row().size(22.0, 22.0).bg(p.well));
        ui.column().w_fill().gap(7.0).children(|ui| {
            ui.container(Style::row().w_fill().h(12.0).bg(p.well));
            ui.container(Style::row().w(180.0).h(9.0).bg(p.well));
        });
    });
}

fn label_chips(ui: &mut Ui<'_>, ctx: &UiCtx, labels: &[IssueLabel]) {
    if labels.is_empty() {
        return;
    }
    ui.flow().w_fill().gap(5.0).children(|ui| {
        for label in labels.iter().take(8) {
            let name = label.name.trim();
            if name.is_empty() {
                continue;
            }
            match parse_label_color(&label.color) {
                Some(color) => {
                    let fg = label_text_color(color, Color::hex(0xFFFFFF), ctx.palette.ink);
                    ui.row()
                        .px(7.0)
                        .py(1.5)
                        .gap(6.0)
                        .items_center()
                        .bg(color)
                        .border(1.5, ctx.palette.outline)
                        .children(|ui| {
                            ui.container(Style::row().size(6.0, 6.0).bg(fg).rounded(3.0));
                            ui.text(name).text_size(11.0).font_semibold().text_color(fg).truncate();
                        });
                }
                None => widgets::info_chip(ui, ctx, name),
            }
        }
    });
}

fn row_card(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    kind: RepoPagesKind,
    row: &RepoRow,
    fallback_url: &str,
    now: i64,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    let accent = state_color(ctx, row);
    let icon = state_icon(kind, row);
    let style = widgets::panel_style(ctx).p(13.0).gap(7.0).box_shadow(p.hard_shadow(3.0));
    let (_, resp) = ui
        .container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(5.0)))
        .active(move |s| s.bg(p.well))
        .children_with_response(|ui| {
            ui.row().w_fill().gap(10.0).items_start().children(|ui| {
                ui.column().pt(2.0).children(|ui| {
                    ui.icon(icon).size(18.0).text_color(accent);
                });
                ui.column().w_fill().gap(5.0).children(|ui| {
                    // Title + PR badges.
                    ui.row().w_fill().gap(6.0).items_start().children(|ui| {
                        ui.text(row.title()).text_size(14.5).font_semibold().line_height(19.5).text_color(p.ink).w_fill().line_clamp(2);
                        if row.is_draft() {
                            widgets::info_chip(ui, ctx, tr("repo_pages_pr_draft"));
                        }
                        if row.is_merged() {
                            let color = Color::hex(STATE_PURPLE);
                            ui.row()
                                .px(7.0)
                                .py(2.0)
                                .bg(color.alpha(0.16))
                                .border(1.5, color)
                                .children(|ui| {
                                    ui.text(tr("repo_pages_pr_state_merged"))
                                        .text_size(10.5)
                                        .font_bold()
                                        .text_color(color);
                                });
                        }
                    });
                    // Meta: #number · avatar + author · opened ago · comments
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.text(format!("#{}", row.number()))
                            .text_size(12.0)
                            .font_semibold()
                            .mono()
                            .text_color(p.ink_muted);
                        let login = row.author_login().trim();
                        if !login.is_empty() {
                            let avatar = row.avatar_url();
                            widgets::icon_tile(ui, ctx, images, avatar, login, 20.0);
                            if widgets::owner_link(ui, ctx, login, 12.0) {
                                actions.push(Action::OpenDeveloperProfile(login.to_string()));
                            }
                        }
                        if !row.created_at().trim().is_empty() {
                            ui.text(tf("repo_pages_opened_ago", &[&relative_iso(row.created_at(), now)]))
                                .text_size(11.5)
                                .text_color(p.ink_muted)
                                .truncate();
                        }
                        ui.spacer();
                        if row.comments() > 0 {
                            ui.icon(IconName::MessageCircle).size(13.0).text_color(p.ink_muted);
                            ui.text(row.comments().to_string())
                                .text_size(11.5)
                                .font_semibold()
                                .tabular_nums(true)
                                .text_color(p.ink_muted);
                        }
                    });
                    label_chips(ui, ctx, row.labels());
                });
            });
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if resp.clicked() {
        let url = if row.html_url().trim().is_empty() {
            fallback_url.to_string()
        } else {
            row.html_url().trim().to_string()
        };
        if !url.is_empty() {
            actions.push(Action::OpenUrl(url));
        }
    }
}
