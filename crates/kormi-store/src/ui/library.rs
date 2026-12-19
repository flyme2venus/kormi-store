//! Library: installed apps tracked by Kormi Store, active downloads, update checks.

use cpui::{IconName, Style, Ui};
use kormi_core::{InstalledAppRecord, Settings};

use crate::actions::Action;
use crate::i18n::{tr, tf};
use crate::images::ImageService;
use crate::state::{DownloadTask, LibrarySort, LibraryState, TaskStage};
use crate::util::{format_bytes, strip_tag, viewed_ago};

use super::widgets;
use super::UiCtx;

/// One visible installed-app row (pre-resolved by the app).
pub struct LibraryRow {
    pub record: InstalledAppRecord,
    pub launchable: bool,
    pub avatar_url: Option<String>,
}

/// Pre-filtered data for one Library frame.
pub struct LibraryView<'a> {
    pub rows: &'a [LibraryRow],
    pub tasks: &'a [&'a DownloadTask],
    pub total_records: usize,
    pub updatable: usize,
}

/// Declares the Library screen.
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut LibraryState,
    view: &LibraryView<'_>,
    settings: &Settings,
    images: &mut ImageService,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;

    // ---- toolbar
    ui.column().w_fill().px(18.0).pt(14.0).pb(6.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text_input(&mut state.query)
                .placeholder(tr("search_your_apps"))
                .icon(IconName::Search)
                .clearable();
            let mut sort = state.sort;
            let options = [
                (LibrarySort::UpdatesFirst, tr(LibrarySort::UpdatesFirst.label_key())),
                (LibrarySort::RecentlyUpdated, tr(LibrarySort::RecentlyUpdated.label_key())),
                (LibrarySort::Name, tr(LibrarySort::Name.label_key())),
            ];
            if ui.select(&mut sort, &options).small().w(168.0).aria_label(tr("sort_apps")).changed() {
                actions.push(Action::LibrarySort(sort));
            }
            if ui
                .button(tr("check_for_updates"))
                .icon(IconName::Sync)
                .outline()
                .small()
                .loading(state.checking)
                .disabled(state.checking || view.total_records == 0)
                .clicked()
            {
                actions.push(Action::LibraryCheckUpdates);
            }
        });
        // Status line.
        ui.row().w_fill().h(20.0).gap(8.0).items_center().children(|ui| {
            if state.scanning {
                ui.spinner().size(13.0);
                ui.text(tr("library_scanning")).text_size(12.0).text_color(p.ink_muted);
            } else if state.checking {
                ui.spinner().size(13.0);
                ui.text(tr("checking_for_updates")).text_size(12.0).text_color(p.ink_muted);
            } else if let Some(ts) = state.last_checked {
                ui.text(tf("last_checked", &[&viewed_ago(ts, kormi_core::now_ms())]))
                    .text_size(12.0)
                    .text_color(p.ink_muted);
            } else {
                ui.text(tr("library_section_installed").to_uppercase())
                    .text_size(11.0)
                    .font_bold()
                    .letter_spacing(1.0)
                    .text_color(p.ink_muted);
            }
            ui.spacer();
            if let Some(ts) = state.last_checked {
                ui.request_repaint_after(std::time::Duration::from_secs(30));
                let _ = ts;
            }
        });
    });

    let scroll_mode = widgets::scrollbar(settings.scrollbar_enabled);
    let ((), area) = ui
        .scroll()
        .fill()
        .scrollbar(scroll_mode)
        .children_with_response(|ui| {
            ui.column().w_fill().px(18.0).pt(6.0).pb(32.0).gap(12.0).children(|ui| {
                // Empty library.
                if view.total_records == 0 && view.tasks.is_empty() {
                    if state.scanning || !state.startup_done {
                        widgets::loading_state(ui, tr("library_scanning"));
                    } else if widgets::empty_state(
                        ui,
                        ctx,
                        IconName::Package,
                        tr("library_empty_title"),
                        tr("library_empty_subtitle"),
                        Some((tr("bottom_nav_explore_title"), IconName::Compass)),
                    ) {
                        actions.push(Action::SelectTop(crate::nav::Screen::Explore));
                    }
                    return;
                }

                // ---- In progress
                if !view.tasks.is_empty() {
                    section_header(ui, ctx, tr("apps_section_in_progress"), view.tasks.len());
                    for task in view.tasks {
                        task_row(ui, ctx, task, actions);
                    }
                }

                // ---- Updates banner
                if view.updatable > 0 {
                    let style = Style::column()
                        .w_fill()
                        .p(14.0)
                        .gap(8.0)
                        .bg(crate::theme::mix(p.panel, p.primary, 0.08))
                        .border(2.5, p.primary)
                        .box_shadow(p.hard_shadow(4.0));
                    ui.container(style).children(|ui| {
                        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                let title = if view.updatable == 1 {
                                    tr("apps_updates_banner_title_one").to_string()
                                } else {
                                    tf("apps_updates_banner_title_other", &[&view.updatable.to_string()])
                                };
                                ui.text(title).text_size(16.5).font_bold().text_color(p.ink);
                                ui.text(tr("apps_updates_banner_subtitle"))
                                    .text_size(12.5)
                                    .text_color(p.ink_muted);
                            });
                            if ui
                                .button(tr("update_all"))
                                .icon(IconName::Rocket)
                                .primary()
                                .disabled(!view.tasks.is_empty())
                                .clicked()
                            {
                                actions.push(Action::LibraryUpdateAll);
                            }
                        });
                    });
                }

                // ---- Installed apps
                if view.rows.is_empty() {
                    if view.total_records > 0 {
                        widgets::empty_state(
                            ui,
                            ctx,
                            IconName::Search,
                            tr("no_apps_found"),
                            tr("search_your_apps"),
                            None,
                        );
                    }
                    return;
                }
                section_header(ui, ctx, tr("library_section_installed"), view.rows.len());
                for row in view.rows {
                    installed_row(ui, ctx, row, images, actions);
                }
            });
        });
    widgets::sync_scroll(ui, &area, &mut state.scroll, &mut state.scroll_restore);
}

fn section_header(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str, count: usize) {
    let p = ctx.palette;
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(text.to_uppercase())
            .text_size(11.5)
            .font_bold()
            .letter_spacing(1.1)
            .text_color(p.ink_muted);
        ui.text(format!("· {count}")).text_size(11.5).font_bold().text_color(p.primary);
        ui.container(Style::row().h(2.0).w_fill().bg(p.divider));
    });
}

fn task_row(ui: &mut Ui<'_>, ctx: &UiCtx, task: &DownloadTask, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let style = widgets::panel_style(ctx).p(12.0).gap(8.0);
    ui.container(style).children(|ui| {
        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
            ui.spinner().size(20.0);
            ui.column().w_fill().gap(2.0).children(|ui| {
                ui.text(&task.app_name).text_size(15.0).font_bold().text_color(p.ink).truncate();
                let stage = match task.stage {
                    TaskStage::Downloading => tr("downloading"),
                    TaskStage::Installing => tr("installing"),
                };
                ui.text(format!(
                    "{stage} · {} · {}",
                    task.asset_name,
                    widgets::progress_text(task.downloaded, task.total.or(Some(task.asset_size).filter(|s| *s > 0)))
                ))
                .text_size(12.0)
                .text_color(p.ink_muted)
                .truncate();
            });
            if ui
                .button("")
                .icon(IconName::Close)
                .icon_only()
                .small()
                .outline()
                .tooltip(tr("delete_task"))
                .clicked()
            {
                actions.push(Action::LibraryCancelTask(task.id));
            }
        });
        ui.progress(task.fraction().map(f64::from));
    });
}

fn installed_row(ui: &mut Ui<'_>, ctx: &UiCtx, row: &LibraryRow, images: &mut ImageService, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    let rec = &row.record;
    let installed = if rec.installed_version.trim().is_empty() {
        rec.installed_version.clone()
    } else {
        strip_tag(&rec.installed_version)
    };
    let latest = rec.latest_version.clone().or_else(|| rec.latest_release_tag.clone().map(|t| strip_tag(&t)));
    let has_updater = rec.update_available && rec.latest_asset_url.as_deref().is_some_and(|u| !u.trim().is_empty());
    let pending = rec.registry_key.is_none() && !row.launchable;

    let style = widgets::panel_style(ctx).p(12.0).gap(8.0);
    ui.container(style)
        .hover(move |s| s.box_shadow(p.hard_shadow(4.0)))
        .children(|ui| {
        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
            widgets::icon_tile(ui, ctx, images, row.avatar_url.as_deref(), &rec.app_name, 46.0);
            ui.column().w_fill().gap(2.0).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text(&rec.app_name)
                        .text_size(16.0)
                        .font_bold()
                        .text_color(p.ink)
                        .truncate();
                    widgets::info_chip(ui, ctx, rec.source_host.as_deref().unwrap_or(tr("label_github")));
                    if rec.update_available {
                        widgets::stamp(ui, ctx, tr("card_update"));
                    }
                });
                ui.text(format!("@{}/{}", rec.repo_owner, rec.repo_name))
                    .text_size(12.0)
                    .text_color(p.ink_muted)
                    .truncate();
                if rec.update_available
                    && let Some(latest) = latest.as_deref()
                {
                    ui.text(tf(
                        "apps_version_update",
                        &[&(if installed.is_empty() { "?" } else { installed.as_str() }), latest],
                    ))
                    .text_size(12.5)
                    .font_semibold()
                    .text_color(p.primary);
                } else if pending {
                    ui.text(tr("details_installer_pending"))
                        .text_size(12.0)
                        .text_color(p.ink_muted)
                        .line_clamp(2);
                } else {
                    ui.text(tf("library_installed_version", &[&installed]))
                        .text_size(12.5)
                        .text_color(p.ink_muted);
                }
                if rec.latest_asset_size.is_some() && rec.update_available {
                    let size = format_bytes(rec.latest_asset_size.unwrap_or(0));
                    let name = rec.latest_asset_name.clone().unwrap_or_default();
                    if !name.is_empty() {
                        ui.text(format!("{name} · {size}"))
                            .text_size(11.5)
                            .text_color(p.ink_muted)
                            .truncate();
                    }
                }
            });
            ui.flow().gap(6.0).justify_end().max_w(360.0).children(|ui| {
                if has_updater
                    && ui
                        .button(tr("update"))
                        .icon(IconName::Download)
                        .primary()
                        .small()
                        .clicked()
                {
                    actions.push(Action::LibraryUpdate(rec.id.clone()));
                }
                if row.launchable
                    && ui
                        .button(tr("open_app"))
                        .icon(IconName::Play)
                        .when(!has_updater, |b| b.primary())
                        .when(has_updater, |b| b.outline())
                        .small()
                        .clicked()
                {
                    actions.push(Action::LibraryOpen(rec.id.clone()));
                }
                if ui
                    .button(tr("library_view_details"))
                    .icon(IconName::Info)
                    .outline()
                    .small()
                    .clicked()
                {
                    actions.push(Action::LibraryDetails(rec.id.clone()));
                }
                if row.launchable
                    && ui
                        .button(tr("uninstall"))
                        .icon(IconName::Trash)
                        .outline()
                        .small()
                        .clicked()
                {
                    actions.push(Action::LibraryUninstall(rec.id.clone()));
                }
                if !row.launchable
                    && ui
                        .button(if pending { tr("library_remove_record") } else { tr("uninstall") })
                        .icon(IconName::Trash)
                        .outline()
                        .small()
                        .clicked()
                {
                    actions.push(Action::LibraryUninstall(rec.id.clone()));
                }
            });
        });
    });
}
