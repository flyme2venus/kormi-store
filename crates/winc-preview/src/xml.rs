//! XML 元素嵌套层数的粗略统计（精简版）。
//!
//! Vendored from Winc's `winc-preview/src/xml.rs`, pruned to the nesting guard used by the SVG
//! parser before handing text to a tree-building XML parser.

/// 建成整棵树的 XML 中元素最多嵌套的层数（层）。
///
/// 建树的解析器按层递归，数千层即耗尽后台线程的栈，进程随之中止，因此在解析之前先数一遍
/// （[`nesting_exceeds`]）。取自调参：512 层远超文档、图形实际使用的层数，递归的栈占用在
/// 默认的线程栈以内。
pub(crate) const MAX_NESTING: usize = 512;

/// `text` 里元素的嵌套是否超过 `limit` 层。
///
/// 只粗略地识别 XML 写法：注释、CDATA、`<!DOCTYPE>`、处理指令、属性值里的 `>`。多算几层不要紧，
/// 只要不会少算。
pub(crate) fn nesting_exceeds(text: &str, limit: usize) -> bool {
    let bytes = text.as_bytes();
    let skip_to = |from: usize, end: &[u8]| {
        memchr::memmem::find(&bytes[from..], end).map_or(bytes.len(), |i| from + i + end.len())
    };
    let (mut i, mut depth) = (0, 0usize);
    while let Some(at) = memchr::memchr(b'<', &bytes[i..]) {
        let at = i + at;
        let rest = &bytes[at + 1..];
        i = if rest.starts_with(b"!--") {
            skip_to(at, b"-->")
        } else if rest.starts_with(b"![CDATA[") {
            skip_to(at, b"]]>")
        } else if rest.starts_with(b"?") {
            skip_to(at, b"?>")
        } else if rest.starts_with(b"!") {
            // `<!DOCTYPE … [ … ]>`：内部子集里的声明也带尖括号。
            let mut j = at + 2;
            let mut brackets = 0usize;
            while j < bytes.len() {
                match bytes[j] {
                    b'[' => brackets += 1,
                    b']' => brackets = brackets.saturating_sub(1),
                    b'>' if brackets == 0 => break,
                    _ => {}
                }
                j += 1;
            }
            j + 1
        } else {
            // 开始或结束标签：找到不在引号里的 `>`。
            let mut j = at + 1;
            let mut quote = None;
            while j < bytes.len() {
                match (quote, bytes[j]) {
                    (None, b'"' | b'\'') => quote = Some(bytes[j]),
                    (Some(q), c) if c == q => quote = None,
                    (None, b'>') => break,
                    _ => {}
                }
                j += 1;
            }
            if rest.starts_with(b"/") {
                depth = depth.saturating_sub(1);
            } else if bytes.get(j.wrapping_sub(1)) != Some(&b'/') {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            j + 1
        };
        if i >= bytes.len() {
            break;
        }
    }
    false
}
