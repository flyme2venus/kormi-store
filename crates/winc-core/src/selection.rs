//! 选区：锚点和光标两端的位置，以及区间的端点与夹取。

use std::ops::Range;

/// 选区：`anchor` 是起点，`head` 是光标所在的一端。
///
/// 两者相等时选区折叠为一个光标。`anchor` 可以大于 `head`（反向选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Selection {
    /// 选区起点（位置，从 0 起的 `char` 偏移）。
    pub anchor: usize,
    /// 光标所在的一端（位置，从 0 起的 `char` 偏移）。
    pub head: usize,
}

impl Selection {
    /// 创建一个位于 `pos` 的折叠光标。
    pub fn point(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    /// 用起点 `anchor` 和光标端 `head` 创建一个选区。
    pub fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    /// 返回选区的起点，即 `anchor` 与 `head` 中较小的位置（`char` 偏移）。
    pub fn from(&self) -> usize {
        self.anchor.min(self.head)
    }

    /// 返回选区的终点，即 `anchor` 与 `head` 中较大的位置（`char` 偏移）。
    pub fn to(&self) -> usize {
        self.anchor.max(self.head)
    }

    /// 返回选区覆盖的位置范围，左闭右开。
    pub fn range(&self) -> Range<usize> {
        self.from()..self.to()
    }

    /// 是否是折叠光标，即起点与光标端重合、没有选中文本。
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// 返回把光标端移到 `pos` 后的选区。
    ///
    /// `extend` 为真时保留起点以扩展选区，否则返回 `pos` 处的折叠光标。
    pub fn moved_to(&self, pos: usize, extend: bool) -> Self {
        if extend {
            Self {
                anchor: self.anchor,
                head: pos,
            }
        } else {
            Self::point(pos)
        }
    }

    /// 返回两端位置都不超过 `len` 的选区，`len` 是文本的 `char` 数。
    pub fn clamped(&self, len: usize) -> Self {
        Self {
            anchor: self.anchor.min(len),
            head: self.head.min(len),
        }
    }
}
