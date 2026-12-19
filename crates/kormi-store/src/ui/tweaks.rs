//! Tweaks: 230dp sub-sidebar + scrolling content (Appearance, Language, Connectivity, Storage, About).

use std::path::Path;

use cpui::{IconName, Style, Ui};
use kormi_core::{Accent, ContentWidth, MangaPaper, Personality, ProxyMode, Settings, ThemeMode, TranslationProvider};

use crate::actions::Action;
use crate::i18n::{tr, tf, Lang};
use crate::state::{TweaksSection, TweaksState, default_port};
use crate::translate::{
    effective_target_lang, language_display_name, language_options, provider_help_key, provider_label_key,
};
use crate::theme::{self, MangaPalette};
use crate::util::format_bytes;

use super::widgets::{self, AccentSwatch};
use super::UiCtx;

fn section_icon(section: TweaksSection) -> IconName {
    match section {
        TweaksSection::Appearance => IconName::Contrast,
        TweaksSection::Language => IconName::Globe,
        TweaksSection::Translation => IconName::Text,
        TweaksSection::Connectivity => IconName::Plug,
        TweaksSection::Sources => IconName::Link,
        TweaksSection::Storage => IconName::HardDrive,
        TweaksSection::About => IconName::Info,
    }
}

fn accent_label(accent: Accent) -> &'static str {
    match accent {
        Accent::Cobalt => tr("tweaks_accent_cobalt"),
        Accent::Sun => tr("tweaks_accent_sun"),
        Accent::Frost => tr("tweaks_accent_frost"),
        Accent::Mono => tr("tweaks_accent_mono"),
        _ => tr("tweaks_accent_crimson"),
    }
}

const ACCENTS: [Accent; 5] = [Accent::Crimson, Accent::Cobalt, Accent::Sun, Accent::Frost, Accent::Mono];

/// Declares the Tweaks screen.
pub fn show(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut TweaksState,
    settings: &mut Settings,
    lang: Lang,
    downloads_dir: &Path,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    ui.row().w_fill().h_fill().items_stretch().children(|ui| {
        // ---- sub-sidebar (230dp)
        ui.column().w(230.0).h_fill().bg(p.panel).children(|ui| {
            ui.row().w_fill().px(16.0).pt(18.0).pb(14.0).gap(9.0).items_center().children(|ui| {
                ui.icon(IconName::Settings).size(20.0).text_color(p.primary);
                ui.text(tr("tweaks_title").to_uppercase())
                    .text_size(20.0)
                    .font_bold()
                    .letter_spacing(1.0)
                    .text_color(p.ink);
            });
            ui.scroll()
                .w_fill()
                .h_fill()
                .scrollbar(widgets::scrollbar(settings.scrollbar_enabled))
                .children(|ui| {
                    ui.column().w_fill().px(12.0).pb(14.0).gap(6.0).children(|ui| {
                        for section in TweaksSection::ALL {
                            let selected = state.section == section;
                            let fg = if selected { p.on_primary } else { p.ink };
                            let label = tr(section.label_key());
                            let base = if selected {
                                Style::row().bg(p.primary).border(2.0, p.outline).box_shadow(p.hard_shadow(3.0))
                            } else {
                                Style::row()
                            };
                            let (_, resp) = ui
                                .container(base.h(40.0).w_fill().px(11.0).gap(9.0).items_center())
                                .hover(move |s| if selected { s.bg(p.primary_hover) } else { s.bg(p.hover_wash) })
                                .children_with_response(|ui| {
                                    ui.icon(section_icon(section)).size(16.0).text_color(fg);
                                    ui.text(label).text_size(14.0).font_semibold().text_color(fg).truncate();
                                });
                            if resp.clicked() {
                                actions.push(Action::TweaksSection(section));
                            }
                        }
                    });
                });
        });
        // ink edge
        ui.container(Style::row().w(3.0).h_fill().bg(p.outline));

        // ---- content pane
        ui.scroll()
            .fill()
            .scrollbar(widgets::scrollbar(settings.scrollbar_enabled))
            .children(|ui| {
                let avail = ui.available_width();
                let col_w = (avail - 48.0).clamp(280.0, 680.0);
                ui.row().w_fill().justify_center().children(|ui| {
                    ui.column().w(col_w).py(22.0).gap(14.0).children(|ui| {
                        let title = tr(state.section.label_key());
                        widgets::section_title(ui, ctx, title);
                        let mut changed = false;
                        match state.section {
                            TweaksSection::Appearance => appearance(ui, ctx, settings, &mut changed),
                            TweaksSection::Language => language(ui, ctx, settings, lang, &mut changed, actions),
                            TweaksSection::Translation => translation(ui, ctx, state, lang, actions),
                            TweaksSection::Connectivity => connectivity(ui, ctx, state, actions),
                            TweaksSection::Sources => super::sources::sources(ui, ctx, state, settings, actions),
                            TweaksSection::Storage => storage(ui, ctx, state, settings, downloads_dir, actions),
                            TweaksSection::About => about(ui, ctx, actions),
                        }
                        if changed {
                            actions.push(Action::SettingsChanged);
                        }
                        widgets::bottom_inset(ui, ctx);
                    });
                });
            });
    });
}

/// A bordered settings group card.
fn group(ui: &mut Ui<'_>, ctx: &UiCtx, body: impl FnOnce(&mut Ui<'_>)) {
    let style = widgets::panel_style(ctx).p(16.0).gap(12.0).box_shadow(ctx.palette.hard_shadow(4.0));
    ui.container(style).children(body);
}

/// Row: title + optional subtitle on the left, control on the right.
fn row(ui: &mut Ui<'_>, ctx: &UiCtx, title: &str, subtitle: Option<&str>, control: impl FnOnce(&mut Ui<'_>)) {
    let p = ctx.palette;
    ui.row().w_fill().gap(14.0).items_center().children(|ui| {
        ui.column().w_fill().gap(2.0).children(|ui| {
            ui.text(title).text_size(15.0).font_semibold().text_color(p.ink);
            if let Some(sub) = subtitle {
                ui.text(sub).text_size(12.5).line_height(17.5).text_color(p.ink_muted);
            }
        });
        control(ui);
    });
}

fn group_heading(ui: &mut Ui<'_>, ctx: &UiCtx, text: &str) {
    widgets::overline(ui, ctx, text);
}

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

fn appearance(ui: &mut Ui<'_>, ctx: &UiCtx, settings: &mut Settings, changed: &mut bool) {
    let p = ctx.palette;

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_personality_label"));
        row(ui, ctx, tr("tweaks_personality_label"), Some(tr("tweaks_personality_subtitle")), |ui| {
            let mut personality = settings.personality;
            let c = ui
                .segmented(&mut personality)
                .small()
                .aria_label(tr("tweaks_personality_label"))
                .children(|g| {
                    g.item(Personality::Manga, tr("personality_manga"));
                    g.item(Personality::Classic, tr("personality_classic"));
                });
            if c {
                settings.personality = personality;
                *changed = true;
            }
        });
    });

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_section_appearance_mode"));
        if settings.personality == Personality::Classic {
            row(ui, ctx, tr("appearance_section_mode"), None, |ui| {
                let mut mode: Option<bool> = settings.is_dark_theme;
                let c = ui.segmented(&mut mode).small().aria_label(tr("appearance_section_mode")).children(|g| {
                    g.item(None, tr("theme_system"));
                    g.item(Some(false), tr("theme_light"));
                    g.item(Some(true), tr("theme_dark"));
                });
                if c {
                    theme::set_classic_mode(settings, mode);
                    *changed = true;
                }
            });
            let is_light = settings.is_dark_theme == Some(false)
                || (settings.is_dark_theme.is_none() && settings.theme_mode == ThemeMode::Light);
            if !is_light {
                row(ui, ctx, tr("amoled_black_theme"), Some(tr("amoled_black_description")), |ui| {
                    let mut on = settings.amoled;
                    if ui.switch(&mut on, "").aria_label(tr("amoled_black_theme")).changed() {
                        settings.amoled = on;
                        *changed = true;
                    }
                });
            }
            ui.text(tr("tweaks_theme_note_classic")).text_size(12.0).text_color(p.ink_muted);
        } else {
            row(ui, ctx, tr("appearance_section_mode"), None, |ui| {
                let mut mode = settings.theme_mode;
                let c = ui.segmented(&mut mode).small().aria_label(tr("appearance_section_mode")).children(|g| {
                    g.item(ThemeMode::System, tr("theme_system"));
                    g.item(ThemeMode::Light, tr("theme_light"));
                    g.item(ThemeMode::Dark, tr("theme_dark"));
                });
                if c {
                    theme::set_theme_mode(settings, mode);
                    *changed = true;
                }
            });
            row(ui, ctx, tr("appearance_section_paper"), None, |ui| {
                let mut paper = settings.manga_paper;
                let c = ui.segmented(&mut paper).small().aria_label(tr("appearance_section_paper")).children(|g| {
                    g.item(MangaPaper::Day, tr("paper_day"));
                    g.item(MangaPaper::Night, tr("paper_night"));
                    g.item(MangaPaper::Nord, tr("paper_nord"));
                });
                if c {
                    theme::set_paper(settings, paper);
                    *changed = true;
                }
            });
            ui.text(tr("tweaks_theme_note")).text_size(12.0).text_color(p.ink_muted);
        }
    });

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_section_accent"));
        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
            let dark = p.dark;
            for accent in ACCENTS {
                let preview = MangaPalette::preview(settings.personality, dark, accent);
                let selected = p.accent_id == accent;
                let swatch = AccentSwatch {
                    color: preview.primary,
                    on_color: preview.on_primary,
                    ink: preview.outline,
                    paper: preview.background,
                    shadow: preview.shadow,
                    mono: accent == Accent::Mono,
                    selected,
                };
                let el = ui.add(swatch).tooltip(accent_label(accent));
                if el.clicked() {
                    settings.accent = accent;
                    *changed = true;
                }
            }
            ui.spacer();
            ui.text(accent_label(settings.accent))
                .text_size(13.5)
                .font_semibold()
                .text_color(p.ink);
        });
    });

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_section_layout"));
        row(ui, ctx, tr("repo_layout_title"), None, |ui| {
            let mut grid = settings.repo_grid_layout;
            let c = ui.segmented(&mut grid).small().aria_label(tr("repo_layout_title")).children(|g| {
                g.item(true, tr("repo_layout_grid"));
                g.item(false, tr("repo_layout_list"));
            });
            if c {
                settings.repo_grid_layout = grid;
                *changed = true;
            }
        });
        row(ui, ctx, tr("scrollbar_option_title"), Some(tr("scrollbar_option_description")), |ui| {
            let mut on = settings.scrollbar_enabled;
            if ui.switch(&mut on, "").aria_label(tr("scrollbar_option_title")).changed() {
                settings.scrollbar_enabled = on;
                *changed = true;
            }
        });
        row(ui, ctx, tr("content_width_title"), Some(tr("content_width_description")), |ui| {
            let mut width = settings.content_width;
            let c = ui.segmented(&mut width).small().aria_label(tr("content_width_title")).children(|g| {
                g.item(ContentWidth::Compact, tr("content_width_compact"));
                g.item(ContentWidth::Wide, tr("content_width_wide"));
                g.item(ContentWidth::ExtraWide, tr("content_width_extra_wide"));
            });
            if c {
                settings.content_width = width;
                *changed = true;
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Language
// ---------------------------------------------------------------------------

fn language(ui: &mut Ui<'_>, ctx: &UiCtx, settings: &mut Settings, lang: Lang, changed: &mut bool, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("select_language"));
        ui.row().w_fill().gap(12.0).items_center().children(|ui| {
            for option in Lang::ALL {
                let selected = option == lang;
                let p = ctx.palette;
                let fg = if selected { p.on_primary } else { p.ink };
                let base = if selected {
                    Style::row().bg(p.primary).border(2.0, p.outline).box_shadow(p.hard_shadow(2.5))
                } else {
                    Style::row().bg(p.panel).border(2.0, p.outline_variant)
                };
                let (_, resp) = ui
                    .container(base.h(40.0).px(16.0).gap(8.0).items_center())
                    .hover(move |s| if selected { s.bg(p.primary_hover) } else { s.bg(p.well) })
                    .children_with_response(|ui| {
                        ui.icon(if selected { IconName::Check } else { IconName::Globe })
                            .size(15.0)
                            .text_color(fg);
                        ui.text(option.native_name()).text_size(14.0).font_semibold().text_color(fg);
                    });
                if resp.clicked() && !selected {
                    settings.language = option.tag().to_string();
                    *changed = true;
                    actions.push(Action::LanguageChanged(option));
                }
            }
        });
        ui.text(tr("tweaks_language_note")).text_size(12.5).text_color(p.ink_muted);
    });
}

// ---------------------------------------------------------------------------
// Translation
// ---------------------------------------------------------------------------

fn translation(ui: &mut Ui<'_>, ctx: &UiCtx, state: &mut TweaksState, lang: Lang, actions: &mut Vec<Action>) {
    let p = ctx.palette;

    // ---- Provider + credentials (draft; applied by Save).
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("translation_provider_title"));
        ui.text(tr("translation_provider_description"))
            .text_size(12.5)
            .line_height(18.0)
            .text_color(p.ink_muted);

        let mut provider = state.translation_draft.provider;
        let options: Vec<(TranslationProvider, &'static str)> = TranslationProvider::ALL
            .iter()
            .map(|provider| (*provider, tr(provider_label_key(*provider))))
            .collect();
        if ui
            .select(&mut provider, &options)
            .w_fill()
            .aria_label(tr("translation_provider_title"))
            .changed()
            && provider != state.translation_draft.provider
        {
            state.translation_draft.provider = provider;
            state.translation_error = None;
        }

        ui.text(tr(provider_help_key(state.translation_draft.provider)))
            .text_size(12.0)
            .line_height(17.5)
            .text_color(p.ink_muted);

        match state.translation_draft.provider {
            // Google needs no credentials; its help text is the provider note above.
            TranslationProvider::Google => {}
            TranslationProvider::Youdao => {
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_youdao_app_key"));
                    ui.text_input(&mut state.translation_draft.youdao_app_key).w_fill();
                });
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_youdao_app_secret"));
                    ui.text_input(&mut state.translation_draft.youdao_app_secret)
                        .password()
                        .revealable()
                        .w_fill();
                });
            }
            TranslationProvider::LibreTranslate => {
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_libre_base_url"));
                    ui.text_input(&mut state.translation_draft.libre_translate_base_url)
                        .placeholder(kormi_core::LIBRE_TRANSLATE_DEFAULT_URL)
                        .w_fill();
                });
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_libre_api_key"));
                    ui.text_input(&mut state.translation_draft.libre_translate_api_key)
                        .password()
                        .revealable()
                        .w_fill();
                });
            }
            TranslationProvider::DeepL => {
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_deepl_auth_key"));
                    ui.text_input(&mut state.translation_draft.deepl_auth_key)
                        .password()
                        .revealable()
                        .w_fill();
                });
            }
            TranslationProvider::Microsoft => {
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_microsoft_key"));
                    ui.text_input(&mut state.translation_draft.microsoft_translator_key)
                        .password()
                        .revealable()
                        .w_fill();
                });
                ui.column().w_fill().gap(4.0).children(|ui| {
                    widgets::overline(ui, ctx, tr("translation_microsoft_region"));
                    ui.text_input(&mut state.translation_draft.microsoft_translator_region)
                        .placeholder("global")
                        .w_fill();
                });
            }
        }

        // Effective readiness of the selected provider for the draft.
        let ready = state.translation_draft.is_provider_configured();
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            let (icon, key, color) = if ready {
                (IconName::Check, "translation_status_ready", p.primary)
            } else {
                (IconName::Info, "translation_status_missing", p.ink_muted)
            };
            ui.icon(icon).size(14.0).text_color(color);
            ui.text(tr(key)).text_size(12.5).font_semibold().text_color(color);
            ui.spacer();
            if ready {
                ui.text(tr(provider_label_key(state.translation_draft.provider)))
                    .text_size(12.0)
                    .text_color(p.ink_muted);
            }
        });
    });

    // ---- Target language + auto-translate.
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("translation_card_title"));
        ui.column().w_fill().gap(4.0).children(|ui| {
            widgets::overline(ui, ctx, tr("translation_card_target_label"));
            let mut target = effective_target_lang(&state.translation_draft, lang);
            let options = language_options();
            if ui
                .select(&mut target, &options)
                .w_fill()
                .aria_label(tr("translation_card_target_label"))
                .changed()
            {
                state.translation_draft.auto_translate_target_lang = Some(target);
            }
            if state.translation_draft.auto_translate_target_lang.is_none() {
                ui.text(tf("translation_auto_target_followup", &[lang.native_name()]))
                    .text_size(11.5)
                    .text_color(p.ink_muted);
            }
        });
        row(ui, ctx, tr("translation_auto_title"), Some(tr("translation_auto_subtitle")), |ui| {
            let mut auto = state.translation_draft.auto_translate_enabled;
            if ui
                .switch(&mut auto, "")
                .aria_label(tr("translation_auto_title"))
                .changed()
            {
                state.translation_draft.auto_translate_enabled = auto;
            }
        });
        ui.text(tr("translation_intro")).text_size(12.0).text_color(p.ink_muted);
    });

    if let Some(key) = state.translation_error {
        ui.text(tr(key)).text_size(12.5).font_semibold().text_color(p.error);
    }
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        if ui
            .button(tr("translation_save"))
            .icon(IconName::Save)
            .primary()
            .clicked()
        {
            actions.push(Action::TranslationSave);
        }
        ui.spacer();
        ui.text(language_display_name(&effective_target_lang(&state.translation_draft, lang)))
            .text_size(11.5)
            .text_color(p.ink_muted);
    });
}

// ---------------------------------------------------------------------------
// Connectivity
// ---------------------------------------------------------------------------

fn connectivity(ui: &mut Ui<'_>, ctx: &UiCtx, state: &mut TweaksState, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_connection_proxy_mode"));
        let mut mode = state.proxy_mode;
        let c = ui.segmented(&mut mode).small().w_fill().aria_label(tr("tweaks_connection_proxy_mode")).children(|g| {
            g.item(ProxyMode::None, tr("tweaks_connection_mode_no_proxy"));
            g.item(ProxyMode::System, tr("tweaks_connection_mode_system"));
            g.item(ProxyMode::Http, tr("tweaks_connection_mode_http"));
            g.item(ProxyMode::Socks, tr("tweaks_connection_mode_socks"));
        });
        if c {
            let old_default = default_port(state.proxy_mode).to_string();
            let was_manual = state.proxy_mode == ProxyMode::Http || state.proxy_mode == ProxyMode::Socks;
            state.proxy_mode = mode;
            state.proxy_error = None;
            if (mode == ProxyMode::Http || mode == ProxyMode::Socks)
                && (!was_manual || state.proxy_port.trim().is_empty() || state.proxy_port.trim() == old_default)
            {
                state.proxy_port = default_port(mode).to_string();
            }
        }
        match state.proxy_mode {
            ProxyMode::System => {
                ui.text(tr("tweaks_connection_system_note")).text_size(12.5).text_color(p.ink_muted);
            }
            ProxyMode::None => {
                ui.text(tr("tweaks_connection_mode_no_proxy")).text_size(12.5).text_color(p.ink_muted);
            }
            ProxyMode::Http | ProxyMode::Socks => {
                ui.column().w_fill().gap(8.0).children(|ui| {
                    ui.row().w_fill().gap(10.0).children(|ui| {
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            widgets::overline(ui, ctx, tr("proxy_host"));
                            ui.text_input(&mut state.proxy_host).placeholder("127.0.0.1");
                        });
                        ui.column().w(120.0).gap(4.0).children(|ui| {
                            widgets::overline(ui, ctx, tr("proxy_port"));
                            ui.text_input(&mut state.proxy_port).placeholder("8080");
                        });
                    });
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        widgets::overline(ui, ctx, tr("proxy_username"));
                        ui.text_input(&mut state.proxy_user).placeholder("user");
                    });
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        widgets::overline(ui, ctx, tr("proxy_password"));
                        ui.text_input(&mut state.proxy_pass).password().revealable().placeholder("••••••");
                    });
                });
            }
        }
        if let Some(key) = state.proxy_error {
            ui.text(tr(key)).text_size(12.5).font_semibold().text_color(p.error);
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if ui
                .button(tr("tweaks_connection_test"))
                .icon(IconName::Plug)
                .outline()
                .loading(state.proxy_testing)
                .disabled(state.proxy_testing)
                .clicked()
            {
                actions.push(Action::ProxyTest);
            }
            if ui.button(tr("proxy_save")).icon(IconName::Save).primary().clicked() {
                actions.push(Action::ProxySave);
            }
            ui.spacer();
            let url = state.draft_proxy().ok().and_then(|p| p.to_url());
            match url {
                Some(url) => {
                    ui.text(url).text_size(11.5).mono().text_color(p.ink_muted).truncate();
                }
                None => {
                    ui.text(TweaksState::proxy_mode_label(state.proxy_mode))
                        .text_size(11.5)
                        .text_color(p.ink_muted);
                }
            }
        });
        ui.text(tr("tweaks_connection_proxy_note")).text_size(12.0).text_color(p.ink_muted);

        // Effective connection read-out (system detection / active manual proxy).
        ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
        group_heading(ui, ctx, tr("tweaks_connection_effective"));
        ui.row().w_fill().gap(8.0).items_start().children(|ui| {
            ui.icon(IconName::Wifi).size(14.0).text_color(p.ink_muted);
            let text = effective_connection_text(state);
            ui.text(text)
                .text_size(12.5)
                .line_height(18.0)
                .text_color(p.ink_muted)
                .w_fill();
        });
    });

    // ---- Download mirror selector.
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_mirror_title"));
        ui.text(tr("tweaks_mirror_hint")).text_size(12.5).line_height(18.0).text_color(p.ink_muted);
        let mut choice = state.mirror_choice;
        let changed = ui.segmented(&mut choice).small().w_fill().aria_label(tr("tweaks_mirror_title")).children(|g| {
            for option in crate::state::MirrorChoice::ALL {
                g.item(option, tr(option.label_key()));
            }
        });
        if changed && choice != state.mirror_choice {
            state.mirror_choice = choice;
            state.mirror_error = None;
        }
        match state.mirror_choice {
            crate::state::MirrorChoice::Auto => {
                ui.text(tf("tweaks_mirror_auto_note", &[crate::state::auto_mirror().name]))
                    .text_size(12.0)
                    .text_color(p.ink_muted);
            }
            crate::state::MirrorChoice::Direct => {}
            crate::state::MirrorChoice::Custom => {
                widgets::overline(ui, ctx, tr("tweaks_mirror_custom_label"));
                ui.text_input(&mut state.mirror_template)
                    .placeholder(tr("tweaks_mirror_custom_placeholder"))
                    .w_fill();
            }
        }
        if let Some(err) = state.mirror_error {
            ui.text(tr(err)).text_size(12.5).font_semibold().text_color(p.error);
        }
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if ui
                .button(tr("tweaks_mirror_save"))
                .icon(IconName::Save)
                .primary()
                .small()
                .clicked()
            {
                actions.push(Action::MirrorSave);
            }
            ui.spacer();
            match state.mirror_choice {
                crate::state::MirrorChoice::Custom => {
                    ui.text(state.mirror_template.trim())
                        .text_size(11.5)
                        .mono()
                        .text_color(p.ink_muted)
                        .truncate();
                }
                _ => {}
            }
        });
    });
}

/// Read-only summary of the connection that is actually in effect.
fn effective_connection_text(state: &TweaksState) -> String {
    match state.proxy_mode {
        ProxyMode::System => match &state.system_proxy_info {
            None => tr("tweaks_connection_effective_unknown").to_string(),
            Some(None) => tr("tweaks_connection_effective_none").to_string(),
            Some(Some(url)) => tf("tweaks_connection_effective_system", &[url]),
        },
        ProxyMode::None => tr("tweaks_connection_effective_direct").to_string(),
        ProxyMode::Http | ProxyMode::Socks => match state.draft_proxy().ok().and_then(|p| p.to_url()) {
            Some(url) => tf("tweaks_connection_effective_manual", &[&url]),
            None => tr("tweaks_connection_effective_unknown").to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Storage & data
// ---------------------------------------------------------------------------

fn storage(
    ui: &mut Ui<'_>,
    ctx: &UiCtx,
    state: &mut TweaksState,
    settings: &Settings,
    downloads_dir: &Path,
    actions: &mut Vec<Action>,
) {
    let p = ctx.palette;
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_storage_cache_title"));
        row(ui, ctx, tr("tweaks_storage_cache_hint"), None, |ui| {
            let size_text = state
                .cache_bytes
                .map(format_bytes)
                .unwrap_or_else(|| tr("status_loading").to_string());
            ui.text(size_text).text_size(14.0).font_bold().text_color(p.ink);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            if ui
                .button(tr("tweaks_storage_refresh"))
                .icon(IconName::Refresh)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::RefreshSizes);
            }
            if ui
                .button(tr("tweaks_storage_clear_cache"))
                .icon(IconName::Trash)
                .outline()
                .small()
                .disabled(state.cache_busy)
                .loading(state.cache_busy)
                .clicked()
            {
                actions.push(Action::ClearCacheRequest);
            }
        });
    });

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_storage_downloads_title"));
        ui.text(downloads_dir.display().to_string())
            .text_size(12.5)
            .mono()
            .text_color(p.ink_muted)
            .w_fill();
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            let size_text = state
                .downloads_bytes
                .map(format_bytes)
                .unwrap_or_else(|| tr("status_loading").to_string());
            ui.text(tf("tweaks_storage_using_label", &[&size_text]))
                .text_size(13.0)
                .font_semibold()
                .text_color(p.ink);
            ui.spacer();
            if ui
                .button(tr("tweaks_storage_open_downloads"))
                .icon(IconName::FolderOpen)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::OpenDownloadsFolder);
            }
            if ui
                .button(tr("tweaks_storage_refresh"))
                .icon(IconName::Refresh)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::RefreshSizes);
            }
        });
    });

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("section_privacy_and_data"));
        row(ui, ctx, tr("tweaks_privacy_clear_viewed_title"), Some(tr("tweaks_privacy_clear_viewed_body")), |ui| {
            if ui
                .button(tr("tweaks_privacy_clear_viewed_dialog_confirm"))
                .icon(IconName::Trash)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::ClearRecentConfirm);
            }
        });
    });

    // Hidden repositories (muted from Explore, charts and search).
    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("tweaks_privacy_hidden_repos_title"));
        ui.text(tr("tweaks_privacy_hidden_repos_body"))
            .text_size(12.5)
            .line_height(18.0)
            .text_color(p.ink_muted);
        if settings.hidden_repos.is_empty() {
            ui.text(tr("hidden_repositories_empty_title")).text_size(13.5).font_semibold().text_color(p.ink);
            ui.text(tr("hidden_repositories_empty_description"))
                .text_size(12.0)
                .line_height(17.0)
                .text_color(p.ink_muted);
        } else {
            let now = kormi_core::now_ms();
            ui.column().w_fill().gap(6.0).children(|ui| {
                for repo in &settings.hidden_repos {
                    let row_style = Style::row()
                        .w_fill()
                        .p(9.0)
                        .gap(10.0)
                        .items_center()
                        .bg(p.background)
                        .border(1.5, p.outline_variant);
                    let id = repo.repo_id;
                    let name = repo.repo_name.clone();
                    let owner = repo.repo_owner.clone();
                    let hidden_at = repo.hidden_at;
                    ui.key(("hidden-repo", id), |ui| {
                        ui.container(row_style).children(|ui| {
                            ui.icon(IconName::EyeOff).size(15.0).text_color(p.ink_muted);
                            ui.column().w_fill().gap(1.0).children(|ui| {
                                ui.text(&name).text_size(13.5).font_semibold().text_color(p.ink).truncate();
                                ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                                    ui.text(format!("@{owner}"))
                                        .text_size(11.5)
                                        .text_color(p.primary)
                                        .truncate();
                                    ui.text(crate::util::added_ago(hidden_at, now))
                                        .text_size(11.0)
                                        .text_color(p.ink_muted);
                                });
                            });
                            if ui
                                .button(tr("hidden_repositories_unhide_action"))
                                .icon(IconName::Eye)
                                .outline()
                                .small()
                                .clicked()
                            {
                                actions.push(Action::UnhideRepo(id));
                            }
                        });
                    });
                }
            });
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                if ui
                    .button(tr("hidden_repositories_unhide_all"))
                    .icon(IconName::Eye)
                    .outline()
                    .small()
                    .clicked()
                {
                    actions.push(Action::UnhideAllRepos);
                }
                ui.spacer();
                ui.text(settings.hidden_repos.len().to_string())
                    .text_size(11.5)
                    .text_color(p.ink_muted);
            });
        }
    });
}

// ---------------------------------------------------------------------------
// About
// ---------------------------------------------------------------------------

fn about(ui: &mut Ui<'_>, ctx: &UiCtx, actions: &mut Vec<Action>) {
    let p = ctx.palette;
    group(ui, ctx, |ui| {
        ui.row().w_fill().gap(14.0).items_center().children(|ui| {
            ui.column()
                .size(52.0, 52.0)
                .items_center()
                .justify_center()
                .bg(p.primary)
                .border(2.5, p.outline)
                .box_shadow(p.hard_shadow(3.0))
                .children(|ui| {
                    ui.text("K").text_size(26.0).font_bold().text_color(p.on_primary);
                });
            ui.column().w_fill().gap(2.0).children(|ui| {
                ui.text(tr("about_app_name"))
                    .text_size(24.0)
                    .font_bold()
                    .letter_spacing(0.8)
                    .text_color(p.ink);
                ui.text(tf("about_version", &[env!("CARGO_PKG_VERSION")]))
                    .text_size(12.5)
                    .font_semibold()
                    .text_color(p.primary);
            });
        });
        ui.text(tr("about_description")).text_size(13.5).line_height(20.0).text_color(p.ink_muted);
    });

    group(ui, ctx, |ui| {
        group_heading(ui, ctx, tr("about_links"));
        ui.flow().w_fill().gap(8.0).children(|ui| {
            if ui
                .button(tr("label_website"))
                .icon(IconName::ExternalLink)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::OpenUrl("https://github.com/flyme2venus/kormi-store".to_string()));
            }
            if ui
                .button(tr("label_source_code"))
                .icon(IconName::Code)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::OpenUrl("https://github.com/flyme2venus/kormi-store".to_string()));
            }
            if ui
                .button(tr("label_privacy_policy"))
                .icon(IconName::ShieldCheck)
                .outline()
                .small()
                .clicked()
            {
                actions.push(Action::OpenUrl("https://komistore.app/privacy-policy".to_string()));
            }
        });
        ui.container(Style::row().w_fill().h(2.0).bg(p.divider));
        ui.text(tr("about_license_note")).text_size(12.0).line_height(18.0).text_color(p.ink_muted);
    });
}
