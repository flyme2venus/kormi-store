//! Tweaks → Sources: built-in and custom forge hosts, plus per-host access tokens.

use cpui::{IconName, Style, Ui};
use kormi_core::Settings;

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::sources::{HostTokenRow, is_builtin_host, source_options};
use crate::state::TweaksState;
use crate::util::format_date;

use super::UiCtx;
use super::widgets;

fn group(ui: &mut Ui<'_>, ctx: &UiCtx, body: impl FnOnce(&mut Ui<'_>)) {
    let style = widgets::panel_style(ctx).p(16.0).gap(12.0).box_shadow(ctx.palette.hard_shadow(4.0));
    ui.container(style).children(body);
}

fn group_heading(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str) {
    widgets::overline(ui, ctx, text);
}

fn host_chip(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str, accent: bool) {
    let p = ctx.palette;
    let (bg, border, fg) = if accent { (p.primary_tint, p.primary, p.primary) } else { (p.background, p.outline_variant, p.ink_muted) };
    ui.row().px(8.0).py(3.0).items_center().bg(bg).border(1.5, border).children(|ui| {
        ui.text(text).text_size(12.0).font_semibold().text_color(fg);
    });
}

/// Declares the Sources section content inside Tweaks.
pub fn sources(ui: &mut Ui<'_>, ctx: &UiCtx, state: &mut TweaksState, settings: &Settings, actions: &mut Vec<Action>) {
    let p = ctx.palette;

    // ---- Built-in hosts.
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("sources_builtin_hosts"));
        ui.flow().w_fill().gap(6.0).children(|ui| {
            host_chip(ui, ctx, "GitHub", true);
            for host in crate::sources::BUILTIN_FORGE_HOSTS {
                host_chip(ui, ctx, host, false);
            }
        });
        ui.text(tr("sources_builtin_note")).text_size(12.0).line_height(17.5).text_color(p.ink_muted);
    });

    // ---- Custom forge hosts.
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("sources_custom_hosts"));
        ui.text(tr("custom_forges_dialog_help")).text_size(12.5).line_height(18.0).text_color(p.ink_muted);
        if settings.custom_forge_hosts.is_empty() {
            ui.text(tr("custom_forges_empty")).text_size(13.0).text_color(p.ink_muted);
        } else {
            ui.column().w_fill().gap(6.0).children(|ui| {
                for host in &settings.custom_forge_hosts {
                    let row_style = Style::row()
                        .w_fill()
                        .h(38.0)
                        .px(10.0)
                        .gap(8.0)
                        .items_center()
                        .bg(p.background)
                        .border(1.5, p.outline_variant);
                    let host_key = host.clone();
                    ui.key(("custom-host", host.clone()), |ui| {
                        ui.container(row_style).children(|ui| {
                            ui.icon(IconName::Link).size(14.0).text_color(p.primary);
                            ui.text(&host_key).text_size(13.5).font_semibold().text_color(p.ink).w_fill().truncate();
                            if ui
                                .button("")
                                .icon(IconName::Trash)
                                .icon_only()
                                .small()
                                .ghost()
                                .tooltip(tr("sources_remove_host_action"))
                                .clicked()
                            {
                                actions.push(Action::RemoveCustomHost(host_key.clone()));
                            }
                        });
                    });
                }
            });
        }
        ui.column().w_fill().gap(4.0).children(|ui| {
            widgets::overline(ui, ctx, tr("custom_forges_entry_label"));
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text_input(&mut state.source_host_input)
                    .placeholder(tr("sources_add_host_placeholder"))
                    .w_fill();
                if ui
                    .button(tr("custom_forges_add_button"))
                    .icon(IconName::Plus)
                    .primary()
                    .small()
                    .clicked()
                {
                    actions.push(Action::AddCustomHost);
                }
            });
            if let Some(key) = state.source_error {
                ui.text(tr(key)).text_size(12.5).font_semibold().text_color(p.error);
            }
            ui.text(tr("sources_add_host_hint")).text_size(11.5).text_color(p.ink_muted);
        });
    });

    // ---- Per-host access tokens.
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("host_tokens_title"));
        ui.text(tr("host_tokens_entry_subtitle")).text_size(12.5).line_height(18.0).text_color(p.ink_muted);
        ui.text(tr("host_tokens_security_note")).text_size(11.5).line_height(17.0).text_color(p.ink_muted);

        // Stored tokens list.
        if state.host_tokens_loading && state.host_tokens.is_none() {
            ui.row().w_fill().gap(8.0).items_center().py(4.0).children(|ui| {
                ui.spinner().size(16.0);
                ui.text(tr("status_loading")).text_size(13.0).text_color(p.ink_muted);
            });
        } else if let Some(err) = state.host_tokens_error.clone().filter(|_| state.host_tokens.is_none()) {
            let style = Style::row().w_fill().p(10.0).gap(8.0).items_center().bg(p.error.alpha(0.08)).border(1.5, p.error);
            ui.container(style).children(|ui| {
                ui.icon(IconName::Warning).size(15.0).text_color(p.error);
                ui.column().w_fill().gap(1.0).children(|ui| {
                    ui.text(tr("host_tokens_load_failed")).text_size(13.0).font_semibold().text_color(p.ink);
                    ui.text(err).text_size(11.5).text_color(p.ink_muted);
                });
                if ui.button(tr("retry")).icon(IconName::Refresh).outline().small().clicked() {
                    actions.push(Action::RefreshHostTokens);
                }
            });
        } else if let Some(rows) = &state.host_tokens {
            if rows.is_empty() {
                ui.text(tr("host_tokens_empty_title")).text_size(13.5).font_semibold().text_color(p.ink);
                ui.text(tr("host_tokens_empty_subtitle")).text_size(12.5).text_color(p.ink_muted);
            } else {
                ui.column().w_fill().gap(6.0).children(|ui| {
                    for row in rows {
                        token_row(ui, ctx, row, actions);
                    }
                });
            }
        }

        ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
        widgets::overline(ui, ctx, tr("host_tokens_add_title"));
        ui.column().w_fill().gap(4.0).children(|ui| {
            widgets::overline(ui, ctx, tr("host_tokens_host_label"));
            let mut host = state.token_host.trim().to_ascii_lowercase();
            let options = source_options(&settings.custom_forge_hosts);
            if !options.iter().any(|(h, _)| h.eq_ignore_ascii_case(&host)) {
                host = options.first().map(|(h, _)| h.clone()).unwrap_or_default();
            }
            if ui
                .select(&mut host, &options)
                .w_fill()
                .aria_label(tr("host_tokens_host_label"))
                .changed()
                && host != state.token_host
            {
                state.token_host = host;
                state.token_error = None;
            }
            if is_builtin_host(&state.token_host) && state.token_host.eq_ignore_ascii_case("github.com") {
                ui.text(tr("host_tokens_oauth_coexistence")).text_size(11.5).line_height(17.0).text_color(p.ink_muted);
            }
        });
        ui.column().w_fill().gap(4.0).children(|ui| {
            widgets::overline(ui, ctx, tr("host_tokens_field_display_name"));
            ui.text_input(&mut state.token_label)
                .placeholder(tr("account_optional_label"))
                .w_fill();
        });
        ui.column().w_fill().gap(4.0).children(|ui| {
            widgets::overline(ui, ctx, tr("host_tokens_field_token"));
            ui.text_input(&mut state.token_input)
                .password()
                .revealable()
                .w_fill();
        });
        if let Some(key) = state.token_error {
            ui.text(tr(key)).text_size(12.5).font_semibold().text_color(p.error);
        }
        if let Some(line) = state.token_error_line.clone() {
            ui.text(line).text_size(12.5).font_semibold().text_color(p.error);
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if ui
                .button(tr("host_tokens_action_save"))
                .icon(IconName::Key)
                .primary()
                .loading(state.token_saving)
                .disabled(state.token_saving)
                .clicked()
            {
                actions.push(Action::SaveHostToken);
            }
            ui.spacer();
            if ui
                .button("")
                .icon(IconName::Refresh)
                .icon_only()
                .small()
                .outline()
                .loading(state.host_tokens_loading)
                .disabled(state.host_tokens_loading)
                .tooltip(tr("action_refresh"))
                .clicked()
            {
                actions.push(Action::RefreshHostTokens);
            }
        });
    });
}

fn token_row(ui: &mut Ui<'_>, ctx: &UiCtx, row: &HostTokenRow, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = Style::row()
        .w_fill()
        .p(10.0)
        .gap(10.0)
        .items_center()
        .bg(p.background)
        .border(1.5, p.outline_variant);
    let host = row.host.clone();
    ui.key(("host-token", row.host.clone(), row.name.clone()), |ui| {
        ui.container(style).children(|ui| {
            ui.icon(IconName::Key).size(16.0).text_color(p.primary);
            ui.column().w_fill().gap(2.0).children(|ui| {
                ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                    ui.text(&row.host).text_size(13.5).font_bold().text_color(p.ink).truncate();
                    if !row.name.trim().is_empty() {
                        widgets::info_chip(ui, ctx, &row.name);
                    } else {
                        ui.text(tr("host_tokens_unnamed")).text_size(11.5).text_color(p.ink_muted);
                    }
                });
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(&row.masked).text_size(11.5).mono().text_color(p.ink_muted);
                    if let Some(created) = row.created_ms {
                        ui.text(tf("host_tokens_created_label", &[&format_date(created)]))
                            .text_size(11.0)
                            .text_color(p.ink_muted);
                    }
                    ui.spacer();
                });
            });
            if ui
                .button("")
                .icon(IconName::Trash)
                .icon_only()
                .small()
                .ghost()
                .tooltip(tr("host_tokens_action_delete"))
                .clicked()
            {
                actions.push(Action::DeleteHostTokenRequest(host.clone()));
            }
        });
    });
}
