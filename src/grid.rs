//! 网格几何。
//!
//! 全部自己算：格子在哪、指针落在哪一格、总高多少，都不从控件反读 bounds。
//! 尺寸取 mygo 的三档（`src/icon_size.go`），长卷布局与分页布局共用这一套。

use cpui::Rect;

/// 标题栏高度，两种布局共用。
pub const TOP_BAR_H: f32 = 50.0;
/// 分页布局的页签行高度。
pub const TABS_H: f32 = 40.0;
/// 长卷布局每节吸顶页签的高度。
pub const SECTION_HEAD_H: f32 = 38.0;
/// 长卷布局两节之间的距离。
pub const SECTION_GAP: f32 = 10.0;

/// 网格四周留白：左右对齐、顶部一点、底部留给加号。
pub const PAD_X: f32 = 10.0;
pub const PAD_TOP: f32 = 8.0;
pub const PAD_BOTTOM: f32 = 18.0;

/// 图标与名字之间的距离。
pub const CELL_GAP: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSize {
    Small,
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub icon: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub font: f32,
}

impl IconSize {
    pub fn metrics(self) -> Metrics {
        match self {
            IconSize::Small => Metrics {
                icon: 30.0,
                cell_w: 72.0,
                cell_h: 78.0,
                font: 11.5,
            },
            IconSize::Medium => Metrics {
                icon: 40.0,
                cell_w: 86.0,
                cell_h: 92.0,
                font: 12.0,
            },
            IconSize::Large => Metrics {
                icon: 54.0,
                cell_w: 108.0,
                cell_h: 112.0,
                font: 13.0,
            },
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            IconSize::Small => "小",
            IconSize::Medium => "中",
            IconSize::Large => "大",
        }
    }

    pub fn next(self) -> IconSize {
        match self {
            IconSize::Small => IconSize::Medium,
            IconSize::Medium => IconSize::Large,
            IconSize::Large => IconSize::Small,
        }
    }
}

/// 一页网格的列数、列宽与格子尺寸。
#[derive(Clone, Copy)]
pub struct Grid {
    pub cols: usize,
    pub track: f32,
    pub m: Metrics,
}

impl Grid {
    pub fn new(width: f32, size: IconSize) -> Grid {
        let m = size.metrics();
        let room = (width - PAD_X * 2.0).max(m.cell_w);
        let cols = (room / m.cell_w).floor().max(1.0) as usize;
        Grid {
            cols,
            track: room / cols as f32,
            m,
        }
    }

    pub fn rows(&self, slots: usize) -> usize {
        slots.div_ceil(self.cols)
    }

    /// 网格总高（含上下留白），不含任何节标题。
    pub fn height(&self, slots: usize) -> f32 {
        PAD_TOP + self.rows(slots) as f32 * self.m.cell_h + PAD_BOTTOM
    }

    /// 第 `slot` 格在一个从 `top` 开始的网格里的矩形。
    pub fn cell_rect(&self, slot: usize, top: f32) -> Rect {
        let row = slot / self.cols;
        let col = slot % self.cols;
        Rect::new(
            PAD_X + col as f32 * self.track,
            top + PAD_TOP + row as f32 * self.m.cell_h,
            self.track,
            self.m.cell_h,
        )
    }

    /// 指针在 `(x, y)`（相对网格左上角，已扣掉滚动）时落在哪一格。
    pub fn slot_at(&self, x: f32, y: f32, slots: usize) -> Option<usize> {
        if x < PAD_X || y < PAD_TOP {
            return None;
        }
        let col = ((x - PAD_X) / self.track) as usize;
        let row = ((y - PAD_TOP) / self.m.cell_h) as usize;
        if col >= self.cols {
            return None;
        }
        let slot = row * self.cols + col;
        (slot < slots).then_some(slot)
    }
}
