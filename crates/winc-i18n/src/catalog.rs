//! 编译时嵌入的语言包（精简版）。
//!
//! 只嵌入预置的 `preview.ftl`，其中仅保留 vendored Markdown 预览与排版代码用到的消息。

use crate::Locale;

/// 列出各领域的文件名，并为每种语言嵌入同名的一组文件。
macro_rules! catalog {
    ($($file:literal),+ $(,)?) => {
        /// 各领域的文件名（不含扩展名），每种语言的目录下都有这一组文件。
        pub(crate) const FILES: &[&str] = &[$($file),+];
        /// 简体中文的各文件内容，顺序与 [`FILES`] 一致。
        const ZH_CN: &[&str] = &[$(include_str!(concat!("../locales/zh-CN/", $file, ".ftl"))),+];
        /// 繁体中文的各文件内容，顺序与 [`FILES`] 一致。
        const ZH_HANT: &[&str] = &[$(include_str!(concat!("../locales/zh-Hant/", $file, ".ftl"))),+];
        /// 英文的各文件内容，顺序与 [`FILES`] 一致。
        const EN_US: &[&str] = &[$(include_str!(concat!("../locales/en-US/", $file, ".ftl"))),+];
    };
}

catalog!["preview"];

/// 返回 `locale` 的各文件名及其内容。
pub(crate) fn sources(locale: Locale) -> impl Iterator<Item = (&'static str, &'static str)> {
    let sources = match locale {
        Locale::ZhCn => ZH_CN,
        Locale::ZhHant => ZH_HANT,
        Locale::EnUs => EN_US,
    };
    FILES.iter().copied().zip(sources.iter().copied())
}
