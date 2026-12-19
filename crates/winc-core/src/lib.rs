//! 文本内核（精简版）：只保留 vendored Markdown 预览与排版用到的部分。
//!
//! Vendored from Winc's `winc-core`, pruned to [`text`] (line/column mapping, fence info strings,
//! shaping checks, wrapping) and [`Selection`] / [`edit::selected_lines`].

mod selection;
pub mod text;
pub use selection::Selection;
pub use text::{indent, wrap};

/// 精简的编辑辅助：仅保留语法高亮用到的选区行范围换算。
pub mod edit {
    use crate::Selection;
    use crate::text::Lines;

    /// 返回选区覆盖的首行和末行（从 0 起）。选区终点在行首时不算入下一行。
    pub fn selected_lines(text: &impl Lines, selection: Selection) -> (usize, usize) {
        let (first, _) = text.pos_to_line_col(selection.from());
        let (mut last, last_col) = text.pos_to_line_col(selection.to());

        if last > first && last_col == 0 {
            last -= 1;
        }

        (first, last)
    }
}
