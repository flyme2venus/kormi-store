//! 把其他格式的文档（docx、EPUB）转换成 Markdown 时共用的转义与判断（精简版）。
//!
//! Vendored from Winc's `winc-preview/src/convert.rs`, pruned to the helpers used by the
//! Markdown parser (`destination` and its `link_target` helper).

/// 返回可以放进 HTML 属性值（双引号）中的 `text`。
pub(crate) fn html_attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 返回可以放进 `<…>` 链接地址中的 `url`：去掉换行，`<`、`>` 和空格按百分号转义。
fn link_target(url: &str) -> String {
    url.chars()
        .filter(|c| *c != '\n' && *c != '\r')
        .map(|c| match c {
            '<' => "%3C".to_owned(),
            '>' => "%3E".to_owned(),
            ' ' => "%20".to_owned(),
            c => c.to_string(),
        })
        .collect()
}

/// 返回写在 Markdown 链接、图片 `(…)` 中的地址 `url`；含空白、括号或尖括号时用 `<…>` 包裹。
///
/// 反斜杠写成 `\\`：Markdown 把 `\` 加标点当作转义，地址以 `\` 结尾时 `\)` 会吞掉右括号。
pub(crate) fn destination(url: &str) -> String {
    let url = url.trim().replace('\\', "\\\\");
    if url.contains(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>')) {
        format!("<{}>", link_target(&url))
    } else {
        url
    }
}
