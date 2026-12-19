//! UI strings (English + Simplified Chinese) and the current language.
//!
//! Keys follow the upstream `komi-store` string names; values are copied from
//! `strings.xml` / `strings-zh-rCN.xml` where a key exists upstream (brand names that refer to this
//! app are localized as Kormi Store; upstream Komi Store references stay unchanged). App-specific
//! keys are listed at the end of the table. The current language also drives `winc_i18n` (used by the vendored
//! `winc-preview` Markdown/typography crates for their own diagnostic messages).

#[cfg(not(test))]
use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(not(test))]
static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);

// Test builds run cases in parallel threads: a process-global language lets one test switch
// another test's language mid-assertion, so tests keep the language per thread instead.
#[cfg(test)]
std::thread_local! {
    static CURRENT: std::cell::Cell<u8> = const { std::cell::Cell::new(Lang::En as u8) };
}

fn store_current(value: u8) {
    #[cfg(not(test))]
    CURRENT.store(value, Ordering::Relaxed);
    #[cfg(test)]
    CURRENT.with(|c| c.set(value));
}

fn load_current() -> u8 {
    #[cfg(not(test))]
    {
        CURRENT.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        CURRENT.with(|c| c.get())
    }
}

/// UI language. `tag()` is the BCP-47 tag stored in `settings.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    En = 0,
    ZhCn = 1,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::ZhCn];

    pub fn tag(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::ZhCn => "zh-CN",
        }
    }

    /// Name written in the language itself (not translated).
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::ZhCn => "简体中文",
        }
    }

    /// Parses a stored tag; anything Chinese maps to Simplified Chinese (the only Chinese table).
    pub fn from_tag(tag: &str) -> Lang {
        let lower = tag.trim().to_ascii_lowercase().replace('_', "-");
        if lower == "zh" || lower.starts_with("zh-") {
            Lang::ZhCn
        } else {
            Lang::En
        }
    }
}

/// Default UI language for a system locale name (e.g. `zh-CN`, `en-US`).
pub fn default_lang_from_locale(locale: &str) -> Lang {
    Lang::from_tag(locale)
}

/// The `winc_i18n` locale paired with each UI language.
fn winc_locale(lang: Lang) -> winc_i18n::Locale {
    match lang {
        Lang::En => winc_i18n::Locale::EnUs,
        Lang::ZhCn => winc_i18n::Locale::ZhCn,
    }
}

/// Sets the UI language and keeps `winc_i18n` in sync.
pub fn set_lang(lang: Lang) {
    store_current(lang as u8);
    winc_i18n::set_locale(winc_locale(lang));
}

/// The current UI language.
pub fn lang() -> Lang {
    if load_current() == Lang::ZhCn as u8 {
        Lang::ZhCn
    } else {
        Lang::En
    }
}

/// Looks up `key` in the current language. A missing key returns the key itself (and panics in
/// debug builds so tests catch it).
pub fn tr(key: &'static str) -> &'static str {
    match STRINGS.binary_search_by(|entry| entry.0.cmp(key)) {
        Ok(i) => match lang() {
            Lang::En => STRINGS[i].1,
            Lang::ZhCn => STRINGS[i].2,
        },
        Err(_) => {
            debug_assert!(false, "missing i18n key: {key}");
            key
        }
    }
}

/// Like [`tr`] but substitutes Android-style `%1$s` / `%2$d` placeholders from `args`.
pub fn tf(key: &'static str, args: &[&str]) -> String {
    format_template(tr(key), args)
}

/// Substitutes `%N$s` and `%N$d` (1-based) with `args[N - 1]`. Unknown placeholders stay intact.
pub fn format_template(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut rest = template;
    while let Some(pos) = rest.find('%') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let digits_len = after.bytes().take_while(u8::is_ascii_digit).count();
        let spec = &after[digits_len..];
        let converted = if digits_len > 0
            && spec.len() >= 2
            && spec.as_bytes()[0] == b'$'
            && matches!(spec.as_bytes()[1], b's' | b'd')
        {
            let index: usize = after[..digits_len].parse().unwrap_or(0);
            let consumed = digits_len + 2;
            match index.checked_sub(1).and_then(|i| args.get(i)) {
                Some(value) => {
                    out.push_str(value);
                }
                None => {
                    out.push('%');
                    out.push_str(&after[..consumed]);
                }
            }
            &after[consumed..]
        } else {
            out.push('%');
            after
        };
        rest = converted;
    }
    out.push_str(rest);
    out
}

/// Whether `key` exists in the table (used by tests).
#[cfg(test)]
pub fn has_key(key: &str) -> bool {
    STRINGS.binary_search_by(|entry| entry.0.cmp(key)).is_ok()
}

/// `(key, English, Simplified Chinese)`, sorted by key for binary search.
static STRINGS: &[(&str, &str, &str)] = &[
    // @@STRINGS_BEGIN@@
    ("about_app_name", "Kormi Store", "Kormi Store"),
    ("about_description", "Kormi Store for Windows — discover and install open-source apps from GitHub, Codeberg and other forges.", "Kormi Store 的 Windows 客户端——发现并安装来自 GitHub、Codeberg 等代码托管平台的开源应用。"),
    ("about_license_note", "Licensed under GPL-3.0-or-later. Built with Rust, CPUI 0.4.0, and Markdown rendering from Winc (GPL-3.0-or-later).", "基于 GPL-3.0-or-later 许可发布。使用 Rust、CPUI 0.4.0 构建，Markdown 渲染来自 Winc（GPL-3.0-or-later）。"),
    ("about_links", "Links", "相关链接"),
    ("about_this_app", "About this app", "关于此应用"),
    ("about_version", "Version %1$s", "版本 %1$s"),
    ("account_auth_cancelled", "Sign-in cancelled.", "已取消登录。"),
    ("account_auth_error_generic", "Sign-in failed. Please try again.", "登录失败，请重试。"),
    ("account_auth_invalid_link", "That doesn't look like a sign-in callback link.", "这不像是登录回调链接。"),
    ("account_auth_method", "Sign-in method", "登录方式"),
    ("account_auth_no_pending", "No sign-in is waiting for a callback. Start sign-in first, then paste the link.", "当前没有等待回调的登录请求，请先开始登录再粘贴链接。"),
    ("account_auth_state_mismatch", "This sign-in link doesn't match the current request. Start sign-in again.", "此登录链接与当前请求不匹配，请重新开始登录。"),
    ("account_device_checking", "I already authorized", "我已经授权"),
    ("account_device_copied", "Code copied to clipboard.", "验证码已复制到剪贴板。"),
    ("account_device_copy", "Copy code", "复制验证码"),
    ("account_device_expires_in", "Code expires in %1$s", "验证码将在 %1$s 后过期"),
    ("account_device_intro", "Get a one-time code, open GitHub and enter it there. This window keeps checking until you finish.", "获取一次性验证码，打开 GitHub 并输入。此窗口会自动检查，直到你完成登录。"),
    ("account_device_polling", "Waiting for you to authorize on GitHub…", "正在等待你在 GitHub 上授权…"),
    ("account_device_slow", "GitHub asked us to slow down. Checking again in %1$ds…", "GitHub 要求降低请求频率，将在 %1$d 秒后重试…"),
    ("account_device_start", "Start device sign-in", "开始设备码登录"),
    ("account_device_starting", "Requesting a code…", "正在获取验证码…"),
    ("account_dpapi_note", "Your token is encrypted with Windows DPAPI and stored only on this device.", "你的令牌使用 Windows DPAPI 加密，仅保存在本机。"),
    ("account_my_repos", "My repositories", "我的仓库"),
    ("account_optional_label", "Optional", "可选"),
    ("account_pat_checking", "Checking token…", "正在验证令牌…"),
    ("account_pat_optimistic", "GitHub is unreachable. The token was saved and will be used once you're online.", "无法连接到 GitHub。令牌已保存，联网后即可使用。"),
    ("account_profile_load_failed", "Couldn't load your profile", "无法加载个人资料"),
    ("account_profile_loading", "Loading profile…", "正在加载个人资料…"),
    ("account_rate_limit", "API rate limit: %1$s remaining", "API 请求限额：剩余 %1$s"),
    ("account_rate_limit_unknown", "Rate limit information is not available yet.", "暂无请求限额信息。"),
    ("account_rate_limit_with_total", "API rate limit: %1$s / %2$s remaining", "API 请求限额：剩余 %1$s / %2$s"),
    ("account_repos_empty", "No public repositories found.", "未找到公开仓库。"),
    ("account_repos_load_more", "Load more repositories", "加载更多仓库"),
    ("account_session_expired_banner", "Your GitHub session has expired or the token was revoked. Sign in again to keep using reviews and your profile.", "你的 GitHub 会话已过期或令牌已被撤销。请重新登录以继续使用评价和个人资料功能。"),
    ("account_sign_in", "Sign in", "登录"),
    ("account_sign_in_again", "Sign in again", "重新登录"),
    ("account_sign_out", "Sign out", "退出登录"),
    ("account_sign_out_done", "Signed out.", "已退出登录。"),
    ("account_sign_out_title", "Sign out?", "退出登录？"),
    ("account_signed_in_generic", "Signed in.", "登录成功。"),
    ("account_signed_in_toast", "Signed in as @%1$s", "已登录为 @%1$s"),
    ("account_tab_browser", "Browser", "浏览器"),
    ("account_tab_device", "Device code", "设备码"),
    ("account_tab_token", "Access token", "访问令牌"),
    ("account_title", "Account", "账户"),
    ("account_token_store_failed", "Couldn't save the token securely: %1$s", "无法安全保存令牌：%1$s"),
    ("account_web_cancel", "Cancel sign-in", "取消登录"),
    ("account_web_caption", "Opens GitHub in your browser. After you authorize, this window finishes sign-in automatically.", "将在浏览器中打开 GitHub。授权完成后，此窗口会自动完成登录。"),
    ("account_web_expired_watchdog", "The sign-in request expired. Please try again.", "登录请求已过期，请重试。"),
    ("account_web_open_again", "Open GitHub again", "重新打开 GitHub"),
    ("account_web_paste_placeholder", "githubstore://auth?handoff=…&state=…", "githubstore://auth?handoff=…&state=…"),
    ("account_web_paste_submit", "Complete sign-in", "完成登录"),
    ("account_web_paste_title", "Callback didn't arrive? Paste the callback link", "没有收到回调？粘贴回调链接"),
    ("account_web_starting", "Starting sign-in…", "正在启动登录…"),
    ("account_web_time_left", "Time left: %1$s", "剩余时间：%1$s"),
    ("account_web_try_again", "Start sign-in again", "重新开始登录"),
    ("account_web_waiting_hint", "Finish signing in on GitHub in your browser. This window continues automatically.", "请在浏览器中完成 GitHub 登录，此窗口会自动继续。"),
    ("action_refresh", "Refresh", "刷新"),
    ("add_to_favourites", "Add to favourites", "添加到收藏"),
    ("added_days_ago", "added %1$d day(s) ago", "%1$d 天前添加"),
    ("added_hours_ago", "added %1$d hour(s) ago", "%1$d 小时前添加"),
    ("added_just_now", "added just now", "刚刚添加"),
    ("added_on_date", "added on %1$s", "%1$s 添加"),
    ("added_to_favourites", "Repository added to favourites", "已添加到收藏"),
    ("added_yesterday", "added yesterday", "昨天添加"),
    ("amoled_black_description", "Use a pure-black background in dark mode; saves power on OLED screens.", "深色模式下使用纯黑背景，在 OLED 屏幕上更省电。"),
    ("amoled_black_theme", "True black (AMOLED)", "纯黑（AMOLED）"),
    ("app_name", "Kormi Store", "Kormi Store"),
    ("appearance_section_mode", "Mode", "模式"),
    ("appearance_section_paper", "Paper", "纸张"),
    ("apps_section_in_progress", "In progress", "进行中"),
    ("apps_section_pending_installs", "Ready to install", "可以安装"),
    ("apps_section_up_to_date", "Up to date", "已是最新"),
    ("apps_updates_banner_subtitle", "Review or update everything at once.", "逐个检查或一键全部更新。"),
    ("apps_updates_banner_title_one", "1 update available", "1 个可用更新"),
    ("apps_updates_banner_title_other", "%1$d updates available", "%1$d 个可用更新"),
    ("apps_version_update", "%1$s → %2$s", "%1$s → %2$s"),
    ("assets_title", "Assets", "资源"),
    ("auth_check_status", "I already authorized", "我已经授权"),
    ("auth_error_browser", "Couldn't open the browser", "无法打开浏览器"),
    ("auth_error_code_expired", "The device code has expired.", "设备验证码已过期。"),
    ("auth_error_denied", "Authorization was denied", "授权被拒绝"),
    ("auth_error_rate_limited", "Too many sign-in attempts", "登录尝试次数过多"),
    ("auth_error_unreachable", "Couldn't connect to GitHub", "无法连接到 GitHub"),
    ("auth_hide_signin_options", "Hide options", "隐藏选项"),
    ("auth_hint_check_connection", "Please check your internet connection and try again.", "请检查你的网络连接并重试。"),
    ("auth_hint_denied", "You denied the authorization request. Try again if this was unintentional.", "你拒绝了授权请求。如果是误操作，请重试。"),
    ("auth_hint_other_method", "Use a device code or a personal access token instead.", "请改用设备代码或个人访问令牌。"),
    ("auth_hint_try_again", "Please try signing in again to get a new code.", "请重新登录以获取新的验证码。"),
    ("auth_hint_wait", "Wait a few minutes, then try again.", "请等待几分钟后重试。"),
    ("auth_more_signin_options", "More sign-in options", "更多登录方式"),
    ("auth_polling_status", "Checking…", "正在检查…"),
    ("auth_rate_limited", "Rate limited — retrying in %1$ds", "请求过于频繁，将在 %1$d 秒后重试"),
    ("auth_use_device_code_instead", "Use device code instead", "改用设备代码"),
    ("bottom_nav_apps_title", "Library", "应用库"),
    ("bottom_nav_explore_title", "Explore", "发现"),
    ("bottom_nav_search_title", "Search", "搜索"),
    ("bottom_nav_top_charts_title", "Top Charts", "排行榜"),
    ("cache_cleared", "Cache cleared (%1$s freed).", "缓存已清除（释放 %1$s）。"),
    ("cache_confirm_body", "Removes cached API responses and downloaded README images. Favourites, history and settings are kept.", "将删除缓存的 API 响应和已下载的 README 图片，收藏、历史记录和设置会保留。"),
    ("cache_confirm_title", "Clear cached data?", "清除缓存数据？"),
    ("cancel", "Cancel", "取消"),
    ("card_installed", "Installed", "已安装"),
    ("card_open", "Details", "详情"),
    ("card_update", "Update", "更新"),
    ("category_ai", "AI", "AI"),
    ("category_all", "All", "全部"),
    ("category_media", "Media", "媒体"),
    ("category_networking", "Networking", "网络"),
    ("category_pre_release", "Pre-release", "预发布"),
    ("category_privacy", "Privacy", "隐私"),
    ("category_reading", "Reading", "阅读"),
    ("category_social", "Social", "社交"),
    ("category_stable", "Stable", "稳定版"),
    ("category_tools", "Tools", "工具"),
    ("charts_topics", "Topics", "主题"),
    ("check_for_updates", "Check for updates", "检查更新"),
    ("checking_for_updates", "Checking for updates…", "正在检查更新…"),
    ("clear_all_history", "Clear all", "清除全部"),
    ("confirm_uninstall_message", "Are you sure you want to uninstall %1$s? This action cannot be undone and app data may be lost.", "确定要卸载 %1$s 吗？此操作无法撤销，应用数据可能会丢失。"),
    ("confirm_uninstall_title", "Uninstall app?", "卸载应用？"),
    ("content_width_compact", "Compact", "紧凑"),
    ("content_width_description", "Controls the maximum column width of the details screen (desktop)", "详情页内容列的最大宽度（桌面）"),
    ("content_width_extra_wide", "Extra wide", "超宽"),
    ("content_width_title", "Content width", "内容宽度"),
    ("content_width_wide", "Wide", "宽"),
    ("continue_as_guest", "Continue as Guest", "以访客身份继续"),
    ("copy_code", "Copy the code", "复制代码"),
    ("custom_forges_add_button", "Add", "添加"),
    ("custom_forges_dialog_builtin_note", "Codeberg, gitea.com and git.disroot.org are already searched by default — you don't need to add them here. Use this list only for your own self-hosted Forgejo or Gitea.", "Codeberg、gitea.com 和 git.disroot.org 默认已在搜索范围内，无需在此添加。此列表仅用于你自己的 Forgejo 或 Gitea 自建实例。"),
    ("custom_forges_dialog_help", "Enter the hostname of a Forgejo or Gitea instance (e.g. git.example.com). Kormi Store will accept URLs from these hosts in the manual-link sheet.", "输入 Forgejo 或 Gitea 实例的主机名（例如 git.example.com）。在手动关联表单中，Kormi Store 将接受这些主机的链接。"),
    ("custom_forges_dialog_title", "Custom forges", "自定义代码托管平台"),
    ("custom_forges_empty", "No custom forges yet.", "尚无自定义代码托管平台。"),
    ("custom_forges_entry_label", "Custom forges", "自定义代码托管平台"),
    ("days_ago", "%1$d d ago", "%1$d 天前"),
    ("deeplink_auth_expired", "That sign-in link has expired. Open Account and start sign-in again.", "该登录链接已过期，请打开“账户”重新开始登录。"),
    ("deeplink_unknown", "That link isn't supported.", "不支持该链接。"),
    ("delete_all", "Delete All", "全部删除"),
    ("delete_downloads_confirmation_message", "This will permanently remove all downloaded APKs and installers (%1$s). You can re-download them anytime.", "这将永久删除所有 APK 和安装包（%1$s）。你可以随时重新下载。"),
    ("delete_downloads_confirmation_title", "Delete all downloads?", "删除所有下载？"),
    ("delete_task", "Delete task", "删除任务"),
    ("details_asset_size", "%1$s · %2$s", "%1$s · %2$s"),
    ("details_channel", "Release channel", "发布渠道"),
    ("details_install_notes", "Opens the installer with Windows UAC. The download is cached in the app's data folder.", "安装时会弹出 Windows 用户账户控制（UAC）。下载文件会缓存在应用数据目录中。"),
    ("details_installed_version", "Installed: %1$s", "已安装：%1$s"),
    ("details_installer_pending", "Installer launched — the app appears in Library once the installer finishes.", "安装程序已启动——安装完成后应用会显示在应用库中。"),
    ("details_label", "Details", "详情"),
    ("details_last_push", "Last push %1$s", "最后推送：%1$s"),
    ("details_latest_release", "Latest", "最新"),
    ("details_more_releases", "%1$d more releases are available in the version picker.", "版本选择器中还有 %1$d 个版本。"),
    ("details_new_badge", "New", "新"),
    ("details_no_installer", "No .msi/.exe asset selected", "未选择 .msi/.exe 安装包"),
    ("details_pick_asset", "Choose asset", "选择资源"),
    ("details_pick_version", "Choose version", "选择版本"),
    ("details_readme_lang", "Detected README language: %1$s", "检测到的 README 语言：%1$s"),
    ("details_refresh", "Refresh", "刷新"),
    ("details_refresh_cooldown", "Refresh (%1$ds)", "刷新（%1$d 秒）"),
    ("details_release_assets", "Assets", "资源"),
    ("details_release_notes_empty", "No release notes.", "暂无发行说明。"),
    ("details_releases_title", "Releases", "发布版本"),
    ("details_select_release", "Select release", "选择版本"),
    ("details_stage_preparing", "Preparing…", "正在准备…"),
    ("details_star", "Star", "加星标"),
    ("details_stats_section", "Stats", "统计"),
    ("details_unstar", "Unstar", "取消星标"),
    ("details_update_available", "Update available: %1$s", "可用更新：%1$s"),
    ("details_view_developer_profile", "View profile", "查看资料"),
    ("dev_profile_joined", "Joined %1$s", "加入于 %1$s"),
    ("dev_profile_no_repos", "No public repositories.", "没有公开仓库。"),
    ("dev_profile_org_badge", "Org", "组织"),
    ("dev_profile_repos_load_failed", "Couldn't load repositories", "无法加载仓库"),
    ("dev_profile_repos_section", "Repositories · %1$d", "仓库 · %1$d"),
    ("dev_profile_retry", "Retry", "重试"),
    ("download_failed", "Download failed", "下载失败"),
    ("download_progress", "%1$s / %2$s", "%1$s / %2$s"),
    ("download_total_unknown", "%1$s downloaded", "已下载 %1$s"),
    ("downloading", "Downloading", "正在下载"),
    ("downloads", "Downloads", "下载量"),
    ("enter_code_on_github", "Enter this code on GitHub:", "请在 GitHub 上输入此代码："),
    ("error_generic_detail", "We couldn't load this repo. Use the Retry button below.", "无法加载该仓库，请点击下方按钮重试。"),
    ("error_not_found_detail", "The repository may be private, renamed, or deleted.", "仓库可能为私有、已重命名或已删除。"),
    ("error_offline_detail", "Check your connection and try again.", "请检查网络连接后重试。"),
    ("error_rate_limit_detail", "GitHub or our backend hit a quota. Try again in a moment.", "GitHub 或后端服务已达请求配额上限，请稍后再试。"),
    ("error_state_go_back", "Go back", "返回"),
    ("error_state_title_generic", "Something went wrong", "出错了"),
    ("error_state_title_not_found", "Repository not found", "未找到仓库"),
    ("error_state_title_offline", "You're offline", "当前处于离线状态"),
    ("error_state_title_rate_limit", "Rate limit hit", "已达请求限额"),
    ("failed_to_load_profile", "Failed to load profile", "加载个人资料失败"),
    ("failed_to_save_proxy_settings", "Failed to save proxy settings", "无法保存代理设置"),
    ("favourites", "Favourites", "收藏"),
    ("favourites_empty_subtitle", "Press the heart on any repository to save it here.", "在任意仓库上点击爱心即可收藏到这里。"),
    ("favourites_sort", "Sort", "排序"),
    ("feed_empty_reset", "Reset filters", "重置筛选器"),
    ("feed_empty_subtitle", "No %1$s apps for %2$s yet.", "暂无适用于 %2$s 的 %1$s 应用。"),
    ("feed_empty_title", "Nothing here yet", "这里还空空如也"),
    ("feed_end_cap", "続く · TO BE CONTINUED", "未完待续"),
    ("feed_failed_to_load", "Couldn't load the feed", "无法加载信息流"),
    ("feed_loading", "Loading the latest…", "正在加载最新内容…"),
    ("feed_masthead_subtitle", "発見 · DISCOVER APPS", "发现 · 探索应用"),
    ("feed_masthead_title", "Kormi Store", "Kormi Store"),
    ("feed_masthead_title_accent", "Store", "Store"),
    ("fetch_more_from_github", "Fetch more from GitHub", "从 GitHub 获取更多"),
    ("fetching_from_github", "Fetching from GitHub…", "正在从 GitHub 获取…"),
    ("followers", "Followers", "关注者"),
    ("following", "Following", "正在关注"),
    ("forks", "Forks", "Fork"),
    ("hidden_repositories_empty_description", "Long-press a repository card on Home or Search to hide it from discovery.", "在首页或搜索中长按仓库卡片即可从发现列表中隐藏。"),
    ("hidden_repositories_empty_title", "No hidden repositories", "没有隐藏的仓库"),
    ("hidden_repositories_entry_description", "Manage repositories you hid from Home and Search.", "管理从首页和搜索中隐藏的仓库。"),
    ("hidden_repositories_title", "Hidden repositories", "已隐藏的仓库"),
    ("hidden_repositories_unhidden_all_snackbar", "All repositories unhidden", "所有仓库已重新显示"),
    ("hidden_repositories_unhidden_snackbar", "%1$s unhidden", "%1$s 已重新显示"),
    ("hidden_repositories_unhide_action", "Unhide", "取消隐藏"),
    ("hidden_repositories_unhide_all", "Unhide all", "全部取消隐藏"),
    ("hidden_repositories_unhide_failure", "Could not unhide. Try again.", "无法取消隐藏，请重试。"),
    ("hide_repository", "Hide repository", "隐藏仓库"),
    ("hide_repository_confirm_body", "%1$s will disappear from Explore, charts and search. You can restore it in Tweaks → Storage & data.", "“%1$s”将从发现、排行榜和搜索中隐藏。你可以随时在“调整 → 存储与数据”中恢复。"),
    ("hide_repository_confirm_title", "Hide this repository?", "隐藏此仓库？"),
    ("hide_repository_done", "%1$s hidden from discovery.", "已从发现列表隐藏“%1$s”。"),
    ("home_chart_popular", "Popular", "热门"),
    ("home_chart_releases", "Releases", "新发布"),
    ("home_chart_trending", "Trending", "趋势"),
    ("home_masthead_subtitle", "ランキング · CHARTS & PICKS", "排行榜 · 精选应用"),
    ("home_masthead_title", "Top Charts", "排行榜"),
    ("home_retry", "Retry", "重试"),
    ("host_tokens_action_add", "Add token", "添加令牌"),
    ("host_tokens_action_cancel", "Cancel", "取消"),
    ("host_tokens_action_delete", "Delete", "删除"),
    ("host_tokens_action_save", "Save", "保存"),
    ("host_tokens_add_title", "Add a token", "添加令牌"),
    ("host_tokens_created_label", "Saved %1$s", "保存于 %1$s"),
    ("host_tokens_delete_body", "The token will be removed from this device and no longer sent to %1$s.", "该令牌将从本机删除，并不再发送给 %1$s。"),
    ("host_tokens_delete_failed", "Couldn't delete token for %1$s", "无法删除 %1$s 的令牌"),
    ("host_tokens_delete_title", "Delete token for %1$s?", "删除 %1$s 的令牌？"),
    ("host_tokens_empty_subtitle", "Tap + to add a personal access token", "点按 + 添加个人访问令牌"),
    ("host_tokens_empty_title", "No tokens stored", "尚未保存任何令牌"),
    ("host_tokens_entry_subtitle", "Personal access tokens per forge host (GitHub, Codeberg, Forgejo)", "各代码托管站点的个人访问令牌（GitHub、Codeberg、Forgejo）"),
    ("host_tokens_field_display_name", "Display name (optional)", "显示名称（可选）"),
    ("host_tokens_field_token", "Personal access token", "个人访问令牌"),
    ("host_tokens_host_label", "Host", "主机"),
    ("host_tokens_load_failed", "Couldn't load saved tokens", "无法加载已保存的令牌"),
    ("host_tokens_no_hosts", "Add a custom forge host first.", "请先添加自定义托管平台。"),
    ("host_tokens_oauth_coexistence", "You're signed in to GitHub via the app — that's the recommended path. Add a token here only if browser sign-in won't work (restrictive network, no browser) or for forges other than GitHub.", "你已通过应用登录 GitHub（推荐方式）。仅在无法使用浏览器登录（受限网络、无浏览器环境）或配置 GitHub 以外的代码托管站点时，才需在此添加令牌。"),
    ("host_tokens_save_failed", "Couldn't save token for %1$s", "无法保存 %1$s 的令牌"),
    ("host_tokens_saved", "Saved token for %1$s", "已保存 %1$s 的令牌"),
    ("host_tokens_security_note", "Tokens are encrypted with Windows DPAPI and sent only to their host. Saved tokens are never shown again.", "令牌使用 Windows DPAPI 加密，仅发送到对应主机；保存后不会再次显示完整令牌。"),
    ("host_tokens_title", "Authentication tokens", "认证令牌"),
    ("host_tokens_undo_snackbar", "Token for %1$s removed", "已移除 %1$s 的令牌"),
    ("host_tokens_unnamed", "Unnamed token", "未命名令牌"),
    ("host_tokens_validation_host_invalid", "Invalid host", "无效的主机"),
    ("host_tokens_validation_host_required", "Host required", "必须填写主机"),
    ("host_tokens_validation_token_invalid", "Tokens can't contain spaces or control characters.", "令牌不能包含空格或控制字符。"),
    ("host_tokens_validation_token_required", "Token required", "必须填写令牌"),
    ("host_tokens_validation_token_short", "Token too short", "令牌太短"),
    ("hours_ago", "%1$d h ago", "%1$d 小时前"),
    ("install", "Install", "安装"),
    ("install_latest", "Install latest", "安装最新版本"),
    ("install_ready", "Install (ready)", "安装（已就绪）"),
    ("install_version", "Install %1$s", "安装 %1$s"),
    ("installed", "Installed", "已安装"),
    ("installer_saved_downloads", "Installer was saved into the Downloads folder", "安装包已保存到下载文件夹"),
    ("installing", "Installing", "正在安装"),
    ("invalid_github_url", "Invalid GitHub URL. Use format: github.com/owner/repo", "无效的 GitHub URL。请使用格式：github.com/owner/repo"),
    ("issues", "Issues", "Issues"),
    ("just_now", "Just now", "刚刚"),
    ("label_copied", "Copied", "已复制"),
    ("label_github", "GitHub", "GitHub"),
    ("label_language", "Language", "语言"),
    ("label_platform", "Platform", "平台"),
    ("label_privacy_policy", "Privacy policy (Komi Store)", "隐私政策（Komi Store）"),
    ("label_source", "Source", "来源"),
    ("label_source_code", "Source code", "源代码"),
    ("label_view_repo", "Open repository", "打开仓库"),
    ("label_website", "Project page", "项目主页"),
    ("language_follow_system", "Follow system", "跟随系统"),
    ("last_checked", "Last checked: %1$s", "上次检查：%1$s"),
    ("latest_badge", "Latest", "最新"),
    ("library_empty_subtitle", "Apps you install through Kormi Store appear here. Explore to find something to install.", "通过 Kormi Store 安装的应用会显示在这里。去发现页找找看吧。"),
    ("library_empty_title", "No apps yet", "还没有应用"),
    ("library_install_pending", "Installer launched — refresh once it finishes.", "安装程序已启动——完成后请刷新。"),
    ("library_installed_version", "Version %1$s", "版本 %1$s"),
    ("library_refresh_hint", "Re-scan installed apps", "重新扫描已安装应用"),
    ("library_remove_record", "Remove from library", "从应用库中移除"),
    ("library_scanning", "Scanning installed apps…", "正在扫描已安装的应用…"),
    ("library_section_installed", "Installed apps", "已安装应用"),
    ("library_view_details", "Details", "详情"),
    ("license", "License", "许可证"),
    ("license_none", "—", "—"),
    ("link_copied_to_clipboard", "Link copied to clipboard", "链接已复制到剪贴板"),
    ("link_not_supported", "Only web links (http/https) can be opened.", "只能打开网页链接（http/https）。"),
    ("load_more", "Load more", "加载更多"),
    ("loading_releases", "Loading releases…", "正在加载发布版本…"),
    ("logout", "Logout", "退出登录"),
    ("logout_confirmation", "Are you sure you want to log out?", "确定要退出登录吗？"),
    ("logout_revocation_note", "This will clear your local session and cached data. To fully revoke access, visit GitHub Settings > Applications.", "这将清除你的本地会话和缓存数据。若要彻底撤销访问权限，请前往 GitHub Settings > Applications。"),
    ("logout_success", "Logged out successfully", "已退出登录"),
    ("mark_as_unviewed", "Mark as unviewed", "取消已查看标记"),
    ("mark_as_viewed", "Mark as viewed", "标记为已查看"),
    ("menubar_file_menu", "File", "文件"),
    ("menubar_file_quit", "Quit", "退出"),
    ("menubar_go_menu", "Go", "前往"),
    ("menubar_help_about", "About Kormi Store", "关于 Kormi Store"),
    ("menubar_help_feedback", "Send feedback…", "发送反馈…"),
    ("menubar_help_licenses", "Open source licenses", "开源许可证"),
    ("menubar_help_menu", "Help", "帮助"),
    ("menubar_help_privacy", "Privacy policy", "隐私政策"),
    ("minutes_ago", "%1$d min ago", "%1$d 分钟前"),
    ("more_requests", "More Requests", "更高请求限额"),
    ("more_requests_description", "Sign in to get higher API rate limits and avoid interruptions.", "登录以获得更高的 API 请求限额，避免中断。"),
    ("navigate_back", "Navigate back", "返回"),
    ("navigate_forward", "Navigate forward", "前进"),
    ("no_apps_found", "No apps found", "未找到应用"),
    ("no_assets_in_list", "No assets associated with this release", "此版本没有关联的资源"),
    ("no_assets_selected", "No Assets", "未选择资源"),
    ("no_build_for_this_device", "No build for this device", "没有适用于此设备的版本"),
    ("no_description", "No description provided.", "暂无描述。"),
    ("no_favorite_repos", "No favorite repositories", "没有收藏的仓库"),
    ("no_more_github_results", "No more results on GitHub", "GitHub 上没有更多结果"),
    ("no_release_notes", "No release notes.", "暂无发行说明。"),
    ("no_releases_published", "No releases published yet", "尚未发布任何版本"),
    ("no_repositories_found", "No repositories found", "未找到仓库"),
    ("no_starred_repos", "No starred repositories", "没有加星标的仓库"),
    ("no_version_selected", "No version", "未选择版本"),
    ("not_available", "Not available", "不可用"),
    ("notify_installer_body", "%1$s installer is starting.", "正在启动 %1$s 安装程序。"),
    ("notify_installer_title", "Download finished", "下载完成"),
    ("notify_updates_body", "%1$s installed apps have updates available.", "%1$s 个已安装应用有可用更新。"),
    ("notify_updates_title", "Updates available", "有可用更新"),
    ("open", "Open", "打开"),
    ("open_app", "Open", "打开"),
    ("open_github", "Open GitHub", "打开 GitHub"),
    ("open_github_link", "Open GitHub Link", "打开 GitHub 链接"),
    ("open_in_app", "Open in app", "在应用中打开"),
    ("open_on_github", "Open on GitHub", "在 GitHub 打开"),
    ("open_repository", "Open repository", "打开仓库"),
    ("paper_day", "Day", "日间"),
    ("paper_night", "Night", "夜间"),
    ("paper_nord", "Nord", "Nord"),
    ("pat_cancel", "Cancel", "取消"),
    ("pat_error_bad_credentials", "That token is invalid or has been revoked.", "该令牌无效或已被吊销。"),
    ("pat_error_empty", "Please paste a token.", "请粘贴令牌。"),
    ("pat_error_generic", "Couldn't save token. Please try again.", "保存令牌失败，请重试。"),
    ("pat_error_insufficient_scope", "That token doesn't have the required permissions.", "该令牌缺少所需权限。"),
    ("pat_error_invalid_format", "That doesn't look like a GitHub token. Tokens start with ghp_ or github_pat_.", "这不像是 GitHub 令牌。令牌通常以 ghp_ 或 github_pat_ 开头。"),
    ("pat_input_label", "Personal Access Token", "Personal Access Token"),
    ("pat_input_placeholder", "ghp_… or github_pat_…", "ghp_… 或 github_pat_…"),
    ("pat_open_settings", "Open GitHub token settings", "打开 GitHub 令牌设置"),
    ("pat_sheet_description", "Create a Personal Access Token (classic or fine-grained) on any device that can reach GitHub, then paste it below. Needs read access to repositories and your profile.", "在能访问 GitHub 的任何设备上创建 Personal Access Token（classic 或 fine-grained），然后粘贴到下方。需要对仓库和个人资料的读取权限。"),
    ("pat_sheet_title", "Sign in with Personal Access Token", "使用 Personal Access Token 登录"),
    ("pat_submit", "Sign in", "登录"),
    ("pat_use_token_instead", "Having trouble? Use a Personal Access Token", "遇到问题？使用 Personal Access Token"),
    ("pause", "Pause", "暂停"),
    ("paused", "Paused", "已暂停"),
    ("personality_classic", "Classic", "经典"),
    ("personality_manga", "Manga", "漫画"),
    ("platform_android", "Android", "Android"),
    ("platform_ios", "iOS", "iOS"),
    ("platform_linux", "Linux", "Linux"),
    ("platform_macos", "macOS", "macOS"),
    ("platform_unknown", "Unknown", "未知"),
    ("platform_windows", "Windows", "Windows"),
    ("pre_release_badge", "Pre-release", "预发布"),
    ("profile_company", "Company", "公司"),
    ("profile_location", "Location", "所在地"),
    ("profile_login", "Login", "登录"),
    ("profile_recently_viewed_description", "Repositories you have visited", "你访问过的仓库"),
    ("profile_repos", "Repos", "仓库"),
    ("profile_section_account", "Account", "账户"),
    ("profile_sign_in_description", "Unlock the full experience. Manage your apps, sync your preferences, and browse faster.", "解锁完整体验。管理你的应用、同步偏好设置，更快地浏览。"),
    ("profile_sign_in_title", "Sign in to GitHub", "登录 GitHub"),
    ("profile_stars_description", "Your Starred Repositories from GitHub", "你在 GitHub 上加了星标的仓库"),
    ("profile_title", "Profile", "个人资料"),
    ("proxy_host", "Host", "主机地址"),
    ("proxy_host_required", "Enter a proxy host.", "请输入代理主机地址。"),
    ("proxy_password", "Password (optional)", "密码（可选）"),
    ("proxy_port", "Port", "端口"),
    ("proxy_port_invalid", "Enter a port between 1 and 65535.", "请输入 1 到 65535 之间的端口。"),
    ("proxy_save", "Save", "保存代理"),
    ("proxy_saved", "Proxy settings saved", "代理设置已保存"),
    ("proxy_test_success", "Connection OK (%1$d ms)", "连接正常 (%1$d ms)"),
    ("proxy_username", "Username (optional)", "用户名（可选）"),
    ("rate_limit_close", "Close", "关闭"),
    ("rate_limit_exceeded", "Rate Limit Exceeded", "请求次数已达上限"),
    ("rate_limit_exceeded_retry_in", "Rate limit hit — retry in %1$ds.", "已达请求限额，请在 %1$d 秒后重试。"),
    ("rate_limit_exceeded_signin_hint", "Sign in to GitHub for a higher quota.", "登录 GitHub 可获得更高配额。"),
    ("rate_limit_ok", "OK", "确定"),
    ("rate_limit_resets_in_minutes", "Resets in %1$d minutes", "%1$d 分钟后重置"),
    ("rate_limit_sign_in", "Sign In", "登录"),
    ("read_more", "Read more", "阅读更多"),
    ("readme_anchor_missing", "That section isn't in this README.", "此 README 中没有该章节。"),
    ("readme_empty", "No README available.", "暂无 README。"),
    ("readme_load_failed", "Couldn't load the README", "无法加载 README"),
    ("readme_loading", "Loading README…", "正在加载 README…"),
    ("readme_outline", "Outline", "目录"),
    ("recent_clear", "Clear history", "清除记录"),
    ("recent_cleared", "Viewing history cleared.", "浏览记录已清除。"),
    ("recent_empty_title", "Nothing viewed yet", "还没有浏览记录"),
    ("recent_searches", "Recent searches", "最近搜索"),
    ("recently_viewed", "Recently Viewed", "最近查看"),
    ("recently_viewed_remove_cd", "Remove from history", "从浏览记录中移除"),
    ("redirecting_message", "You can now use the app. Redirecting…", "现在可以使用应用了，正在跳转…"),
    ("releases_load_failed", "Couldn't load releases", "无法加载发布版本"),
    ("releases_load_failed_description", "Check your connection and try again.", "请检查网络连接后重试。"),
    ("remove_from_favourites", "Remove from favourites", "从收藏中移除"),
    ("remove_search_history_item", "Remove", "移除"),
    ("removed_from_favourites", "Repository removed from favourites", "已从收藏中移除"),
    ("repo_hidden_badge", "Hidden", "已隐藏"),
    ("repo_layout_grid", "Grid", "网格"),
    ("repo_layout_list", "List", "列表"),
    ("repo_layout_title", "Repository layout", "仓库布局"),
    ("repo_pages_details_pulls_button", "Pull requests", "拉取请求"),
    ("repo_pages_issues_empty_closed", "No closed issues.", "没有已关闭的 Issue。"),
    ("repo_pages_issues_empty_open", "No open issues.", "没有未关闭的 Issue。"),
    ("repo_pages_issues_filter_closed", "Closed", "已关闭"),
    ("repo_pages_issues_filter_open", "Open", "开启"),
    ("repo_pages_issues_title", "Issues", "Issues"),
    ("repo_pages_opened_ago", "opened %1$s", "创建于 %1$s"),
    ("repo_pages_pr_draft", "Draft", "草稿"),
    ("repo_pages_pr_state_merged", "Merged", "已合并"),
    ("repo_pages_pulls_empty_closed", "No closed pull requests.", "没有已关闭的拉取请求。"),
    ("repo_pages_pulls_empty_open", "No open pull requests.", "没有开启的拉取请求。"),
    ("repo_pages_pulls_title", "Pull requests", "拉取请求"),
    ("repo_pages_refresh", "Refresh", "刷新"),
    ("repo_pages_unavailable_body", "Issues and pull requests are only available for GitHub repositories.", "议题和拉取请求仅适用于 GitHub 仓库。"),
    ("repo_pages_unavailable_title", "Not available for this host", "此托管平台不可用"),
    ("repositories", "Repositories", "仓库"),
    ("results_found", "%1$d results were found", "找到 %1$d 个结果"),
    ("resume", "Resume", "继续"),
    ("retry", "Retry", "重试"),
    ("reviews_action_delete", "Delete", "删除"),
    ("reviews_action_edit", "Edit", "编辑"),
    ("reviews_action_report", "Report", "举报"),
    ("reviews_cancel", "Cancel", "取消"),
    ("reviews_cannot_account_too_new", "Your GitHub account must be at least 30 days old to post a review.", "你的 GitHub 账户注册满 30 天后才能发布评价。"),
    ("reviews_cannot_banned", "You can't post reviews.", "你当前无法发布评价。"),
    ("reviews_cannot_own_repo", "You maintain this repository, so you can't rate it.", "你是此仓库的维护者，无法为其评分。"),
    ("reviews_composer_app_label", "App label (optional)", "应用标签（可选）"),
    ("reviews_composer_app_label_placeholder", "e.g. Desktop, Android", "例如 Desktop、Android"),
    ("reviews_composer_count", "%1$d/%2$d", "%1$d/%2$d"),
    ("reviews_composer_hint", "What do you like or dislike? (optional)", "你喜欢或不喜欢什么？（可选）"),
    ("reviews_composer_pick_rating", "Tap a star to rate", "点按星星即可评分"),
    ("reviews_composer_post", "Post", "发布"),
    ("reviews_composer_public", "Reviews are public and show your GitHub name and avatar.", "评价是公开的，会显示你的 GitHub 名称和头像。"),
    ("reviews_composer_rating_label", "Your rating", "你的评分"),
    ("reviews_composer_save", "Save", "保存"),
    ("reviews_composer_submit_post", "Post review", "发布评价"),
    ("reviews_composer_submit_save", "Save changes", "保存修改"),
    ("reviews_composer_text_label", "Your review (optional)", "你的评价（可选）"),
    ("reviews_composer_title_edit", "Edit your review", "编辑你的评价"),
    ("reviews_composer_title_new", "Rate this app", "为此应用评分"),
    ("reviews_composer_version", "Reviewing %1$s", "正在评价 %1$s"),
    ("reviews_composer_version_label", "Version", "版本"),
    ("reviews_count_label", "%1$d reviews", "%1$d 条评价"),
    ("reviews_delete_body", "Your rating and text will be removed.", "你的评分和文字将被删除。"),
    ("reviews_delete_confirm_body", "Your rating and text will be removed.", "你的评分和文字将被删除。"),
    ("reviews_delete_confirm_title", "Delete your review?", "删除你的评价？"),
    ("reviews_delete_title", "Delete your review?", "删除你的评价？"),
    ("reviews_deleted", "Review deleted", "评价已删除"),
    ("reviews_deleting", "Deleting…", "正在删除…"),
    ("reviews_developer", "Developer", "开发者"),
    ("reviews_downvote", "Downvote", "反对"),
    ("reviews_edit_yours", "Edit your review", "编辑你的评价"),
    ("reviews_edited", "Edited", "已编辑"),
    ("reviews_empty", "No reviews yet. Be the first to rate this app.", "暂无评价。快来成为第一个为此应用评分的人吧。"),
    ("reviews_empty_filtered", "No reviews with this rating yet.", "暂无此评分的评价。"),
    ("reviews_error_app_label_too_long", "App label can be at most 128 characters.", "应用标签最多 128 个字符。"),
    ("reviews_error_auth_invalid", "Your session expired. Sign in again to continue.", "会话已过期，请重新登录后继续。"),
    ("reviews_error_generic", "Something went wrong. Try again.", "出错了，请重试。"),
    ("reviews_error_invalid_input", "That action couldn't be completed. Check the rating and text.", "无法完成该操作，请检查评分和内容。"),
    ("reviews_error_missing_rating", "Rating must be between 1 and 5 stars.", "评分必须在 1 到 5 星之间。"),
    ("reviews_error_network", "No connection. Check your network and try again.", "无网络连接，请检查网络后重试。"),
    ("reviews_error_not_found", "That review is no longer available.", "该评价已不存在。"),
    ("reviews_error_not_maintainer", "Only people who maintain this repository can reply.", "只有此仓库的维护者才能回复。"),
    ("reviews_error_not_moderator", "Only moderators can do that.", "只有管理员才能执行此操作。"),
    ("reviews_error_note_too_long", "Details can be at most 500 characters.", "详细说明最多 500 个字符。"),
    ("reviews_error_own_review", "You can't vote on or report your own review.", "你不能为自己的评价投票或举报。"),
    ("reviews_error_rate_limited", "Too many changes at once. Try again in a minute.", "短时间内修改次数过多，请一分钟后重试。"),
    ("reviews_error_rating_required", "Pick a star rating first.", "请先选择星级评分。"),
    ("reviews_error_sign_in", "Sign in with GitHub again to continue.", "请重新使用 GitHub 登录以继续。"),
    ("reviews_error_text_too_long", "Review text can be at most 2000 characters.", "评价内容最多 2000 个字符。"),
    ("reviews_error_too_long", "That's too long.", "内容太长了。"),
    ("reviews_filter_all", "All ratings", "全部评分"),
    ("reviews_filter_stars", "%1$d★", "%1$d★"),
    ("reviews_hidden_notice", "A moderator hid this review. Only you can see it, and it doesn't count toward the rating.", "管理员已隐藏此评价。只有你能看到，且不计入评分。"),
    ("reviews_level_1", "Hate it", "很差"),
    ("reviews_level_2", "Dislike it", "较差"),
    ("reviews_level_3", "It's OK", "一般"),
    ("reviews_level_4", "Like it", "喜欢"),
    ("reviews_level_5", "Love it", "非常喜欢"),
    ("reviews_load_failed", "Couldn't load reviews.", "无法加载评价。"),
    ("reviews_loading", "Loading reviews…", "正在加载评价…"),
    ("reviews_own_badge", "Your review", "你的评价"),
    ("reviews_posted", "Review posted", "评价已发布"),
    ("reviews_rate_this_app", "Rate this app", "为此应用评分"),
    ("reviews_rated", "Rated %1$s out of 5", "评分 %1$s 分（满分 5 分）"),
    ("reviews_report_choose", "Choose a reason", "选择原因"),
    ("reviews_report_done", "Report sent", "举报已提交"),
    ("reviews_report_note", "Details (optional)", "详细信息（可选）"),
    ("reviews_report_off_topic", "Not about this app", "与此应用无关"),
    ("reviews_report_offensive", "Offensive or abusive", "冒犯或辱骂内容"),
    ("reviews_report_other", "Something else", "其他原因"),
    ("reviews_report_send", "Send report", "提交举报"),
    ("reviews_report_sent", "Thanks. A moderator will take a look.", "谢谢，管理员会尽快查看。"),
    ("reviews_report_spam", "Spam or advertising", "垃圾信息或广告"),
    ("reviews_report_submitting", "Sending…", "正在提交…"),
    ("reviews_report_title", "Report this review", "举报此评价"),
    ("reviews_retry", "Retry", "重试"),
    ("reviews_retry_load", "Retry", "重试"),
    ("reviews_saved", "Review updated", "评价已更新"),
    ("reviews_score", "Score %1$d", "得分 %1$d"),
    ("reviews_section_title", "Ratings & reviews", "评分和评价"),
    ("reviews_see_all", "See all reviews", "查看全部评价"),
    ("reviews_show_less", "Show less", "收起"),
    ("reviews_show_more", "Show more", "展开"),
    ("reviews_sign_in", "Sign in with GitHub to review", "使用 GitHub 登录后即可评价"),
    ("reviews_signed_out_hint", "Sign in with GitHub to rate, vote or report reviews.", "使用 GitHub 登录后即可评分、投票或举报评价。"),
    ("reviews_sort_highest", "Highest rated", "评分最高"),
    ("reviews_sort_label", "Sort", "排序"),
    ("reviews_sort_lowest", "Lowest rated", "评分最低"),
    ("reviews_sort_newest", "Newest", "最新"),
    ("reviews_sort_top", "Top", "热门"),
    ("reviews_unavailable", "Reviews aren't available right now.", "评价暂时不可用。"),
    ("reviews_upvote", "Upvote", "赞同"),
    ("reviews_vote_down", "Downvote", "反对"),
    ("reviews_vote_up", "Upvote", "赞同"),
    ("reviews_vote_up_short", "Upvote", "赞同"),
    ("reviews_write", "Write a review", "写评价"),
    ("reviews_your_review", "Your review", "你的评价"),
    ("scrollbar_option_description", "Show scrollbar on scrollable lists (desktop)", "在可滚动列表中显示滚动条（桌面）"),
    ("scrollbar_option_title", "Scrollbar", "滚动条"),
    ("search_filters_button", "Filters", "筛选"),
    ("search_filters_section_source", "Source", "来源"),
    ("search_repositories_hint", "Search repo, description…", "搜索仓库、描述…"),
    ("search_source_forge_note", "Forgejo sources ignore platform and sort filters.", "Forgejo 来源会忽略平台与排序筛选。"),
    ("search_source_github", "GitHub", "GitHub"),
    ("search_source_label", "Source", "来源"),
    ("search_start_subtitle", "Type at least 2 characters and press Enter.", "输入至少 2 个字符并按回车。"),
    ("search_start_title", "Search for open-source apps", "搜索开源应用"),
    ("search_too_short", "Enter at least 2 characters to search.", "请输入至少 2 个字符后再搜索。"),
    ("search_your_apps", "Search your apps", "搜索应用"),
    ("section_app_block", "App", "应用"),
    ("section_connectivity", "Connectivity", "连接"),
    ("section_look_and_feel", "Look & feel", "外观与显示"),
    ("section_privacy_and_data", "Privacy & data", "隐私与数据"),
    ("seen_history_cleared", "Seen history cleared", "浏览记录已清除"),
    ("select_language", "Select language", "选择语言"),
    ("select_version", "Select version", "选择版本"),
    ("session_expired_hint", "You can still browse as a guest with limited API requests.", "你仍可以访客身份浏览，但 API 请求次数有限。"),
    ("session_expired_message", "Your GitHub session has expired or the token was revoked. Please sign in again to continue using authenticated features.", "你的 GitHub 会话已过期或令牌已被撤销。请重新登录以继续使用需要认证的功能。"),
    ("session_expired_title", "Session Expired", "会话已过期"),
    ("share_repository", "Share repository", "分享仓库"),
    ("show_less", "Show less", "收起"),
    ("sidebar_browse", "Browse", "浏览"),
    ("sidebar_categories", "Categories", "分类"),
    ("sidebar_platform", "Platform", "平台"),
    ("sign_in_again", "Sign In Again", "重新登录"),
    ("sign_in_required", "Sign in required", "需要登录"),
    ("sign_in_with_github", "Sign in with GitHub", "使用 GitHub 登录"),
    ("signed_in", "Signed in!", "登录成功！"),
    ("sort_apps", "Sort apps", "应用排序"),
    ("sort_best_match", "Best match", "最佳匹配"),
    ("sort_label", "Sort", "排序"),
    ("sort_most_stars", "Most stars", "最多星标"),
    ("sort_name", "Name", "名称"),
    ("sort_recently_added", "Recently added", "最近添加"),
    ("sort_recently_released", "Recently released", "最新发布"),
    ("sort_recently_updated", "Recently updated", "最近更新"),
    ("sort_updates_first", "Updates first", "更新优先"),
    ("sources_add_host_hint", "Enter a Forgejo or Gitea hostname (host or host:port, no https://).", "输入 Forgejo 或 Gitea 主机名（host 或 host:port，不要包含 https://）。"),
    ("sources_add_host_placeholder", "git.example.com", "git.example.com"),
    ("sources_builtin_hosts", "Built-in hosts", "内置托管平台"),
    ("sources_builtin_note", "Codeberg, gitea.com and git.disroot.org are searched by default; GitHub always uses the GitHub API.", "Codeberg、gitea.com 和 git.disroot.org 默认即可搜索；GitHub 始终使用 GitHub API。"),
    ("sources_custom_hosts", "Custom forge hosts", "自定义托管平台"),
    ("sources_error_builtin", "That host is already built in.", "该主机已内置。"),
    ("sources_error_duplicate", "That host was already added.", "该主机已添加。"),
    ("sources_error_empty", "Enter a host name.", "请输入主机名。"),
    ("sources_error_invalid", "Enter a valid host name like git.example.com (no scheme or path).", "请输入有效的主机名，例如 git.example.com（不要包含协议或路径）。"),
    ("sources_host_added", "Added %1$s.", "已添加 %1$s。"),
    ("sources_host_removed", "Removed %1$s.", "已移除 %1$s。"),
    ("sources_remove_host_action", "Remove", "移除"),
    ("sources_remove_host_body", "It will be removed from custom sources and its saved access token will be deleted from this device.", "它将从自定义源中移除，其保存的访问令牌也会从本机删除。"),
    ("sources_remove_host_title", "Remove %1$s?", "移除 %1$s？"),
    ("star_added", "Starred", "已加星"),
    ("star_from_github", "You can star a repository from GitHub", "你可以在 GitHub 上给该仓库加星标"),
    ("star_hint_local", "Saved locally for this host", "仅保存在本地"),
    ("star_hint_sign_in", "Sign in to sync stars with GitHub", "登录后可同步到 GitHub 星标"),
    ("star_hint_sync", "Syncs with your GitHub stars", "会同步到你的 GitHub 星标"),
    ("star_removed", "Star removed", "已取消加星"),
    ("star_repos_hint", "Star repositories on GitHub with installable releases to see them here", "在 GitHub 上给带有可安装版本的仓库加星标，即可在此查看"),
    ("star_sign_in_required", "Sign in to star repositories.", "登录后即可为仓库加星。"),
    ("star_sync_failed", "Couldn't update your star on GitHub. Your local star was restored.", "无法在 GitHub 上更新星标，已恢复本地状态。"),
    ("starred_empty_hint_sign_in", "Sign in to import stars from GitHub, or star repositories from Details.", "登录后可导入 GitHub 星标，也可以在详情页为仓库加星标。"),
    ("starred_import_capped", "GitHub has more starred repositories; imported the first %1$d.", "GitHub 上还有更多星标仓库，已导入前 %1$d 个。"),
    ("starred_import_done", "Imported %1$d starred repositories.", "已导入 %1$d 个星标仓库。"),
    ("starred_import_failed", "Couldn't import GitHub stars: %1$s", "导入 GitHub 星标失败：%1$s"),
    ("starred_import_github", "Import GitHub stars", "导入 GitHub 星标"),
    ("starred_importing", "Importing starred repositories…", "正在导入星标仓库…"),
    ("starred_installable_only", "Installable only", "仅可安装"),
    ("starred_remove", "Remove from starred", "取消星标"),
    ("starred_repositories", "Starred Repositories", "星标仓库"),
    ("starred_show_all", "Show all", "显示全部"),
    ("stars", "Stars", "星标"),
    ("status_loading", "Loading…", "正在加载…"),
    ("sync_starred_failed", "Failed to sync starred repos", "同步星标仓库失败"),
    ("theme_dark", "Dark", "深色"),
    ("theme_light", "Light", "浅色"),
    ("theme_system", "System", "跟随系统"),
    ("toast_copied", "Copied to clipboard.", "已复制到剪贴板。"),
    ("toast_copy_failed", "Couldn't copy to clipboard.", "无法复制到剪贴板。"),
    ("toast_digest_failed", "Checksum verification failed.", "校验和不匹配。"),
    ("toast_digest_verified", "SHA-256 checksum verified.", "SHA-256 校验通过。"),
    ("toast_download_cancelled", "Download cancelled.", "已取消下载。"),
    ("toast_download_failed", "Download failed: %1$s", "下载失败：%1$s"),
    ("toast_installer_failed", "Couldn't start the installer: %1$s", "无法启动安装程序：%1$s"),
    ("toast_installer_started", "Installer started.", "安装程序已启动。"),
    ("toast_library_refreshed", "Installed apps refreshed.", "已刷新已安装应用。"),
    ("toast_open_failed", "Couldn't open the app.", "无法打开应用。"),
    ("toast_proxy_test_failed", "Connection failed: %1$s", "连接失败：%1$s"),
    ("toast_removed_downloads", "Download cleared.", "已清除下载。"),
    ("toast_uninstall_failed", "Couldn't start the uninstaller.", "无法启动卸载程序。"),
    ("toast_uninstall_started", "Uninstaller started.", "已启动卸载程序。"),
    ("toast_updates_found", "%1$d update(s) available.", "发现 %1$d 个可用更新。"),
    ("toast_updates_none", "Everything is up to date.", "所有应用均为最新版本。"),
    ("topic_dev_tools", "Dev tools", "开发工具"),
    ("topic_media", "Media", "媒体"),
    ("topic_networking", "Networking", "网络"),
    ("topic_privacy", "Privacy", "隐私"),
    ("topic_productivity", "Productivity", "效率"),
    ("translate_to", "Translate to…", "翻译为…"),
    ("translation_auto_subtitle", "Translate README and release notes automatically when opening a repository. Uses your app language as the target.", "打开仓库时自动翻译 README 和发布说明，目标语言跟随应用语言。"),
    ("translation_auto_target_followup", "Following app language (%1$s)", "跟随应用语言（%1$s）"),
    ("translation_auto_target_label", "Translate into", "翻译为"),
    ("translation_auto_title", "Auto-translate repositories", "自动翻译仓库"),
    ("translation_card_cancel", "Cancel", "取消"),
    ("translation_card_change_language", "Change language", "更改语言"),
    ("translation_card_detected_source", "Detected source: %1$s", "检测到的源语言：%1$s"),
    ("translation_card_retry", "Retry", "重试"),
    ("translation_card_show_original", "Show original", "显示原文"),
    ("translation_card_show_translation", "Show translation", "显示译文"),
    ("translation_card_subtitle_idle", "Render this page in another language.", "将此页面渲染为其他语言。"),
    ("translation_card_subtitle_original", "Showing original", "显示原文"),
    ("translation_card_subtitle_translated", "Translated to %1$s", "已翻译为 %1$s"),
    ("translation_card_subtitle_translating", "Translating…", "正在翻译…"),
    ("translation_card_target_label", "Target language", "目标语言"),
    ("translation_card_title", "Translate", "翻译"),
    ("translation_card_translate_to", "Translate to %1$s", "翻译为 %1$s"),
    ("translation_deepl_auth_key", "Auth key", "Auth 密钥"),
    ("translation_deepl_get_free_key", "Get a free DeepL key →", "获取免费 DeepL 密钥 →"),
    ("translation_deepl_help", "Sign up at deepl.com/pro-api. Free tier keys end with :fx and use the free endpoint automatically. Pro tier keeps your text private; Free tier may use submitted text to improve models.", "在 deepl.com/pro-api 注册。免费版密钥以 :fx 结尾，会自动使用免费端点。专业版会保持你的文本私密；免费版可能使用提交的文本来改进模型。"),
    ("translation_deepl_save", "Save key", "保存密钥"),
    ("translation_deepl_saved", "DeepL key saved", "DeepL 密钥已保存"),
    ("translation_error_deepl_key", "Enter your DeepL auth key.", "请填写 DeepL 认证密钥。"),
    ("translation_error_input", "This text can't be translated (empty or too long).", "无法翻译此文本（为空或过长）。"),
    ("translation_error_libre_url", "Instance URL must start with http:// or https://.", "实例地址必须以 http:// 或 https:// 开头。"),
    ("translation_error_microsoft_key", "Enter your Microsoft Translator subscription key.", "请填写 Microsoft Translator 订阅密钥。"),
    ("translation_error_network", "Couldn't reach the translation service. Check your connection.", "无法连接翻译服务，请检查网络连接。"),
    ("translation_error_not_configured", "Translation provider isn't configured. Set it up in Tweaks → Translation.", "翻译服务尚未配置，请在“调整 → 翻译”中设置。"),
    ("translation_error_provider", "Translation failed. Check the provider settings and try again.", "翻译失败，请检查翻译服务设置后重试。"),
    ("translation_error_rate_limited", "The translation service is rate-limiting requests. Try again in a moment.", "翻译服务请求过于频繁，请稍后再试。"),
    ("translation_error_youdao_required", "Enter both the App Key and App Secret.", "请填写 App Key 和 App Secret。"),
    ("translation_failed", "Translation failed. Please try again.", "翻译失败，请重试。"),
    ("translation_google_help", "Google Translate works without an API key using the free endpoint.", "Google 翻译使用免费接口，无需 API 密钥。"),
    ("translation_intro", "Choose the service used to translate README content.", "选择用于翻译 README 的服务。"),
    ("translation_libre_api_key", "API key (optional)", "API 密钥（可选）"),
    ("translation_libre_base_url", "Instance URL", "实例 URL"),
    ("translation_libre_help", "Works out of the box via the public Disroot mirror — leave fields empty to use it. For more privacy, paste your own self-hosted URL. API key only needed if the instance requires one.", "默认通过公共 Disroot 镜像开箱即用，留空即可。若需更高隐私性，可填入自建实例 URL；仅在实例要求时才需填写 API 密钥。"),
    ("translation_libre_save", "Save settings", "保存设置"),
    ("translation_libre_saved", "LibreTranslate settings saved", "LibreTranslate 设置已保存"),
    ("translation_microsoft_get_free_key", "Get a free Azure key →", "获取免费 Azure 密钥 →"),
    ("translation_microsoft_help", "Azure Translator is privacy-respecting (No-Trace by default — your text is never stored or used for training). Free tier covers 2M characters/month. Region is only needed for non-global resources.", "Azure Translator 注重隐私（默认 No-Trace，不存储文本，也不用于训练）。免费版每月可翻译 200 万字符。仅非全球资源需要填写区域。"),
    ("translation_microsoft_key", "Subscription key", "订阅密钥"),
    ("translation_microsoft_region", "Region (e.g. westeurope, leave empty for Global)", "区域（例如 westeurope，全球资源留空）"),
    ("translation_microsoft_save", "Save credentials", "保存凭据"),
    ("translation_microsoft_saved", "Microsoft Translator credentials saved", "Microsoft Translator 凭据已保存"),
    ("translation_provider_deepl", "DeepL", "DeepL"),
    ("translation_provider_description", "Google works globally without configuration. Youdao works from mainland China but requires API credentials from Youdao's developer portal.", "Google 全球可用，无需配置。有道可从中国大陆直连访问，但需前往有道智云开发者平台申请 API 凭据。"),
    ("translation_provider_google", "Google", "Google"),
    ("translation_provider_libre", "LibreTranslate", "LibreTranslate"),
    ("translation_provider_microsoft", "Microsoft", "Microsoft"),
    ("translation_provider_saved", "Translation service updated", "翻译服务已更新"),
    ("translation_provider_title", "Translation Service", "翻译服务"),
    ("translation_provider_youdao", "Youdao", "有道"),
    ("translation_save", "Save translation settings", "保存翻译设置"),
    ("translation_saved", "Translation settings saved", "翻译设置已保存"),
    ("translation_status_missing", "Not configured yet", "尚未配置"),
    ("translation_status_ready", "Ready to translate", "已就绪，可以翻译"),
    ("translation_target_label", "Target language", "目标语言"),
    ("translation_youdao_app_key", "App Key", "App Key"),
    ("translation_youdao_app_secret", "App Secret", "App Secret"),
    ("translation_youdao_help", "Sign up at ai.youdao.com to get your App Key and App Secret. The free tier is enough for casual use.", "在 ai.youdao.com 注册以获取 App Key 和 App Secret。免费额度足以满足日常使用。"),
    ("translation_youdao_save", "Save credentials", "保存凭据"),
    ("translation_youdao_saved", "Youdao credentials saved", "有道凭据已保存"),
    ("tray_quit", "Quit", "退出"),
    ("tray_show", "Open Kormi Store", "打开 Kormi Store"),
    ("try_again", "Try again", "重试"),
    ("tweaks_accent_cobalt", "Cobalt", "钴蓝"),
    ("tweaks_accent_crimson", "Crimson", "绯红"),
    ("tweaks_accent_frost", "Frost", "霜白"),
    ("tweaks_accent_mono", "Mono", "单色"),
    ("tweaks_accent_sun", "Sun", "暖阳"),
    ("tweaks_app_info_tagline", "Cross-platform app store for GitHub, Codeberg, and Forgejo releases.", "面向 GitHub、Codeberg 和 Forgejo 发布版的跨平台应用商店。"),
    ("tweaks_app_info_website", "Website", "网站"),
    ("tweaks_connection_effective", "Effective connection", "当前生效连接"),
    ("tweaks_connection_effective_direct", "Direct connection via the configured rule.", "按所选规则直接连接。"),
    ("tweaks_connection_effective_manual", "Active proxy: %1$s", "当前生效代理：%1$s"),
    ("tweaks_connection_effective_none", "No Windows system proxy detected — connections go direct.", "未检测到 Windows 系统代理——将直接连接。"),
    ("tweaks_connection_effective_system", "Detected Windows proxy: %1$s", "检测到的 Windows 系统代理：%1$s"),
    ("tweaks_connection_effective_unknown", "Detecting system proxy…", "正在检测系统代理…"),
    ("tweaks_connection_mode_http", "HTTP/HTTPS", "HTTP/HTTPS"),
    ("tweaks_connection_mode_no_proxy", "No proxy", "不使用代理"),
    ("tweaks_connection_mode_socks", "SOCKS5", "SOCKS5"),
    ("tweaks_connection_mode_system", "System", "系统"),
    ("tweaks_connection_proxy_mode", "Proxy mode", "代理模式"),
    ("tweaks_connection_proxy_note", "Used for discovery, downloads and README images.", "用于发现、下载和 README 图片加载。"),
    ("tweaks_connection_system_note", "On Windows, System uses the detected system proxy (WinINET), if one is configured.", "在 Windows 上，“系统”模式会使用检测到的系统代理（WinINET）（如有）。"),
    ("tweaks_connection_test", "Test", "测试"),
    ("tweaks_entry_access_tokens", "Access tokens", "访问令牌"),
    ("tweaks_entry_app_info", "App info", "应用信息"),
    ("tweaks_entry_sources", "Sources", "来源"),
    ("tweaks_entry_subtitle_tap", "Tap to manage", "点按管理"),
    ("tweaks_entry_translation", "Translation", "翻译"),
    ("tweaks_language_note", "Applies immediately to the whole app.", "会立即应用到整个应用。"),
    ("tweaks_licenses_title", "Open source licenses", "开源许可证"),
    ("tweaks_mirror_auto", "Auto (bundled mirror, direct fallback)", "自动（内置镜像，失败回退直连）"),
    ("tweaks_mirror_auto_note", "Auto uses %1$s, a bundled full-download mirror, with automatic fallback to GitHub.", "自动模式使用内置完整下载镜像 %1$s，失败时自动回退到 GitHub 直连。"),
    ("tweaks_mirror_custom", "Custom template", "自定义模板"),
    ("tweaks_mirror_custom_label", "Template (must contain {url})", "模板（必须包含 {url}）"),
    ("tweaks_mirror_custom_placeholder", "https://your-mirror.example/{url}", "https://your-mirror.example/{url}"),
    ("tweaks_mirror_direct", "Direct only", "仅直连"),
    ("tweaks_mirror_hint", "Used for GitHub release asset downloads. Files from other hosts go direct. If the mirror fails, the direct GitHub URL is tried automatically.", "用于加速 GitHub 发布资源的下载，其他主机的文件保持直连。镜像失败时会自动尝试直连 GitHub。"),
    ("tweaks_mirror_invalid", "Enter an https:// template containing {url} (or {owner}, {repo}, {ref}, {path}).", "请输入包含 {url}（或 {owner}、{repo}、{ref}、{path}）的 https:// 模板。"),
    ("tweaks_mirror_save", "Save mirror", "保存镜像"),
    ("tweaks_mirror_saved", "Mirror settings saved", "镜像设置已保存"),
    ("tweaks_mirror_title", "Download mirror", "下载镜像"),
    ("tweaks_personality_label", "Personality", "界面风格"),
    ("tweaks_personality_subtitle", "Manga: inked comic panels. Classic: clean rounded Material style.", "漫画：硬朗墨线画格；经典：简洁圆润的 Material 风格。"),
    ("tweaks_privacy_clear_viewed_body", "Forget which repos you've already opened.", "清除你曾查看过的仓库记录。"),
    ("tweaks_privacy_clear_viewed_dialog_body", "This won't unstar or unfavorite anything.", "这不会影响任何星标或收藏状态。"),
    ("tweaks_privacy_clear_viewed_dialog_confirm", "Clear", "清除"),
    ("tweaks_privacy_clear_viewed_dialog_title", "Clear viewed history?", "清除浏览记录？"),
    ("tweaks_privacy_clear_viewed_title", "Clear viewed history", "清除浏览记录"),
    ("tweaks_privacy_hidden_repos_body", "Repos you've muted from feeds and search.", "你选择从信息流和搜索中排除的仓库。"),
    ("tweaks_privacy_hidden_repos_title", "Hidden repositories", "已隐藏的仓库"),
    ("tweaks_section_about", "About", "关于"),
    ("tweaks_section_accent", "Accent", "强调色"),
    ("tweaks_section_appearance_mode", "Paper & mode", "纸张与模式"),
    ("tweaks_section_language", "Language", "语言"),
    ("tweaks_section_layout", "Layout", "布局"),
    ("tweaks_section_proxy", "Proxy", "代理"),
    ("tweaks_section_storage", "Storage & data", "存储与数据"),
    ("tweaks_storage_cache_hint", "Cached API responses and README images.", "缓存的 API 响应和 README 图片。"),
    ("tweaks_storage_cache_title", "Cache", "缓存"),
    ("tweaks_storage_clear_cache", "Clear cache", "清除缓存"),
    ("tweaks_storage_downloaded_apks_clear", "Clear", "清除"),
    ("tweaks_storage_downloaded_apks_title", "Downloaded APKs", "已下载的 APK"),
    ("tweaks_storage_downloads_title", "Downloaded installers", "已下载的安装包"),
    ("tweaks_storage_open_downloads", "Open folder", "打开文件夹"),
    ("tweaks_storage_refresh", "Refresh", "刷新"),
    ("tweaks_storage_using_label", "Using: %1$s", "占用：%1$s"),
    ("tweaks_theme_note", "Manga personality: Day is the light paper; Night and Nord are dark papers.", "Manga 风格：日间为浅色纸张，夜间与 Nord 为深色纸张。"),
    ("tweaks_theme_note_classic", "Classic follows the mode above; True black applies to the dark scheme.", "经典风格跟随上方模式；纯黑仅应用于深色配色。"),
    ("tweaks_title", "Tweaks", "调整"),
    ("uninstall", "Uninstall", "卸载"),
    ("unknown_owner", "unknown", "未知"),
    ("unlock_full_experience", "Unlock the Full
Experience", "解锁
完整体验"),
    ("unstar_from_github", "You can unstar a repository from GitHub", "你可以在 GitHub 上取消该仓库的星标"),
    ("update", "Update", "更新"),
    ("update_all", "Update All", "全部更新"),
    ("update_to_version", "Update to %1$s", "更新到 %1$s"),
    ("updating", "Updating", "正在更新"),
    ("verifying", "Verifying", "正在验证"),
    ("versions_title", "Versions", "版本"),
    ("waiting_for_authorization", "Waiting for authorization…", "正在等待授权…"),
    ("whats_new", "What’s New", "更新内容"),
    ("window_close", "Close", "关闭"),
    ("window_maximize", "Maximize", "最大化"),
    ("window_minimize", "Minimize", "最小化"),
    ("window_restore", "Restore", "还原"),
    // @@STRINGS_END@@
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_unique_and_complete() {
        assert!(STRINGS.len() > 150, "strings: {}", STRINGS.len());
        for (i, entry) in STRINGS.iter().enumerate() {
            let (key, en, zh) = entry;
            assert!(!key.is_empty() && !en.is_empty() && !zh.is_empty(), "empty entry at {i}: {key}");
            if i > 0 {
                assert!(STRINGS[i - 1].0 < *key, "table not sorted at {key}");
            }
            assert!(has_key(key), "binary search finds {key}");
        }
        // Placeholders must match between the two languages, otherwise one locale breaks.
        for (key, en, zh) in STRINGS {
            let mut pe: Vec<&str> = placeholders(en);
            let mut pz: Vec<&str> = placeholders(zh);
            pe.sort_unstable();
            pz.sort_unstable();
            assert_eq!(pe, pz, "placeholder mismatch for {key}: {en:?} vs {zh:?}");
        }
    }

    fn placeholders(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i > start + 1 && i + 1 < bytes.len() && bytes[i] == b'$' && matches!(bytes[i + 1], b's' | b'd') {
                    out.push(&s[start..i + 2]);
                    i += 2;
                    continue;
                }
            }
            i += 1;
        }
        out
    }

    #[test]
    fn lookup_follows_language_setting() {
        set_lang(Lang::En);
        assert_eq!(tr("bottom_nav_explore_title"), "Explore");
        assert_eq!(tr("category_stable"), "Stable");
        set_lang(Lang::ZhCn);
        assert_eq!(tr("bottom_nav_explore_title"), "发现");
        assert_eq!(tr("category_stable"), "稳定版");
        assert_eq!(lang(), Lang::ZhCn);
        set_lang(Lang::En);
        assert_eq!(lang(), Lang::En);
        // `winc_i18n` is process-global (other tests may call set_lang concurrently), so the
        // mapping is asserted through the pure helper `set_lang` uses.
        assert_eq!(winc_locale(Lang::ZhCn), winc_i18n::Locale::ZhCn);
        assert_eq!(winc_locale(Lang::En), winc_i18n::Locale::EnUs);
        assert!(!has_key("a_key_that_does_not_exist"));
    }

    #[test]
    fn language_tags_and_locale_detection() {
        assert_eq!(Lang::from_tag("zh-CN"), Lang::ZhCn);
        assert_eq!(Lang::from_tag("zh_CN"), Lang::ZhCn);
        assert_eq!(Lang::from_tag("zh-Hans"), Lang::ZhCn);
        assert_eq!(Lang::from_tag("zh-TW"), Lang::ZhCn);
        assert_eq!(Lang::from_tag("en-US"), Lang::En);
        assert_eq!(Lang::from_tag("en"), Lang::En);
        assert_eq!(Lang::from_tag("de-DE"), Lang::En);
        assert_eq!(Lang::from_tag(""), Lang::En);
        assert_eq!(default_lang_from_locale("zh-CN"), Lang::ZhCn);
        assert_eq!(default_lang_from_locale("en-GB"), Lang::En);
        assert_eq!(Lang::ZhCn.tag(), "zh-CN");
        assert_eq!(Lang::En.tag(), "en");
    }

    #[test]
    fn brand_strings_use_kormi_store_and_keep_upstream_komi_store_fixtures() {
        for (key, en_needle, zh_needle) in [
            ("about_app_name", "Kormi Store", "Kormi Store"),
            ("app_name", "Kormi Store", "Kormi Store"),
            ("feed_masthead_title", "Kormi Store", "Kormi Store"),
            ("menubar_help_about", "About Kormi Store", "Kormi Store"),
            ("tray_show", "Open Kormi Store", "Kormi Store"),
        ] {
            let (_, en, zh) = STRINGS.iter().find(|(k, _, _)| *k == key).expect("brand key");
            assert!(en.contains(en_needle), "{key} en = {en}");
            assert!(zh.contains(zh_needle), "{key} zh = {zh}");
        }
        let (_, about, about_zh) = STRINGS.iter().find(|(k, _, _)| *k == "about_description").unwrap();
        assert!(about.starts_with("Kormi Store for Windows"));
        assert!(about_zh.starts_with("Kormi Store"));
        let (_, forks, forks_zh) = STRINGS.iter().find(|(k, _, _)| *k == "custom_forges_dialog_help").unwrap();
        assert!(forks.contains("Kormi Store"));
        assert!(forks_zh.contains("Kormi Store"));
        // Only the privacy policy label intentionally names the upstream Komi Store site.
        for (key, en, zh) in STRINGS {
            assert!(!en.contains("Komi Store") || *key == "label_privacy_policy", "{key} en still says Komi Store: {en}");
            assert!(!zh.contains("Komi Store") || *key == "label_privacy_policy", "{key} zh still says Komi Store: {zh}");
        }
    }

    #[test]
    fn template_formatting_handles_android_placeholders() {
        assert_eq!(format_template("No %1$s apps for %2$s yet.", &["AI", "Windows"]), "No AI apps for Windows yet.");
        assert_eq!(format_template("%1$d results were found", &["42"]), "42 results were found");
        assert_eq!(format_template("100% done", &[]), "100% done");
        assert_eq!(format_template("%1$s → %2$s", &["1.0", "2.0"]), "1.0 → 2.0");
        assert_eq!(format_template("%2$s only", &["a"]), "%2$s only");
        assert_eq!(format_template("no placeholders", &["x"]), "no placeholders");
        set_lang(Lang::ZhCn);
        assert_eq!(tf("results_found", &["7"]), "找到 7 个结果");
        set_lang(Lang::En);
        assert_eq!(tf("results_found", &["7"]), "7 results were found");
    }
}
