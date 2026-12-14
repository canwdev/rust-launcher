//! 应用状态、两种布局与输入。

use cpui::{Align, App, Color, Key, Rect, Shortcut, Style, Ui};

use crate::grid::{
    CELL_GAP, Grid, IconSize, Metrics, PAD_BOTTOM, PAD_TOP, SECTION_GAP, SECTION_HEAD_H, TABS_H,
    TOP_BAR_H,
};
use crate::model::{Item, Section, Store};

/// 分页：顶部页签 + 单页网格。
/// 长卷：所有页纵向连成一条，页签吸顶，内容仍是网格。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Paged,
    Scroll,
}

impl ViewMode {
    fn other(self) -> ViewMode {
        match self {
            ViewMode::Paged => ViewMode::Scroll,
            ViewMode::Scroll => ViewMode::Paged,
        }
    }

    fn name(self) -> &'static str {
        match self {
            ViewMode::Paged => "分页",
            ViewMode::Scroll => "长卷",
        }
    }
}

/// 一格：哪一节、第几个槽位。空白槽不存在，所以不需要 `Option` 包槽位。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellRef {
    pub section: usize,
    pub slot: usize,
}

/// 长卷布局里一节的几何，坐标以滚动内容为基准。
#[derive(Clone, Copy)]
struct Frame {
    top: f32,
    height: f32,
}

pub struct Launcher {
    store: Store,
    mode: ViewMode,
    section: usize,
    sizes: IconSize,
    sel: Option<CellRef>,
    hover: Option<CellRef>,
    grid: Grid,
    /// 本帧长卷布局的滚动偏移。
    offset: f32,
    /// 本帧分页布局的滚动偏移。
    paged_offset: f32,
    frames: Vec<Frame>,
    pending_scroll: Option<usize>,
    content_top: f32,
    win: (f32, f32),
    pub status: String,
}

impl Launcher {
    pub fn demo() -> Launcher {
        Launcher {
            store: Store::demo(),
            mode: ViewMode::Scroll,
            section: 0,
            sizes: IconSize::Medium,
            sel: None,
            hover: None,
            grid: Grid::new(900.0, IconSize::Medium),
            offset: 0.0,
            paged_offset: 0.0,
            frames: Vec::new(),
            pending_scroll: None,
            content_top: TOP_BAR_H + TABS_H,
            win: (900.0, 640.0),
            status: String::from("拖入文件、点页签切换；Ctrl+L 换布局"),
        }
    }

    fn toggle(&mut self) {
        self.mode = self.mode.other();
        self.content_top = match self.mode {
            ViewMode::Paged => TOP_BAR_H + TABS_H,
            ViewMode::Scroll => TOP_BAR_H,
        };
        if self.mode == ViewMode::Scroll {
            self.pending_scroll = Some(self.section);
        }
        self.status = format!("切到{}布局", self.mode.name());
    }

    fn goto(&mut self, index: usize) {
        let last = self.store.sections.len().saturating_sub(1);
        let index = index.min(last);
        self.section = index;
        match self.mode {
            ViewMode::Paged => {}
            ViewMode::Scroll => self.pending_scroll = Some(index),
        }
    }

    fn move_sel(&mut self, dx: isize, dy: isize) {
        let Some(section) = self.store.get(self.section) else {
            return;
        };
        let slots = section.items.len();
        if slots == 0 {
            return;
        }
        let cols = self.grid.cols.max(1) as isize;
        let current = self
            .sel
            .filter(|s| s.section == self.section)
            .map(|s| s.slot)
            .unwrap_or(0) as isize;
        let row = current / cols + dy;
        let col = (current % cols + dx).clamp(0, cols - 1);
        let slot = (row.max(0) * cols + col) as usize;
        if slot < slots {
            self.select(CellRef {
                section: self.section,
                slot,
            });
        }
    }

    fn select(&mut self, cell: CellRef) {
        self.sel = Some(cell);
        if let Some(item) = self.item(cell) {
            self.status = format!("已选 {}（单击再确认启动；M1 接 ShellExecuteEx）", item.name);
        }
    }

    fn launch(&mut self) {
        let Some(cell) = self.sel else {
            return;
        };
        if let Some(item) = self.item(cell) {
            self.status = format!("启动 {}：M1 接 ShellExecuteEx", item.name);
        }
    }

    fn item(&self, cell: CellRef) -> Option<&Item> {
        self.store.get(cell.section)?.items.get(cell.slot)
    }

    /// 指针落在哪一格；长卷布局里先让吸顶页签吃掉命中。
    fn hit(&self, x: f32, y: f32) -> Option<CellRef> {
        if y < self.content_top {
            return None;
        }
        match self.mode {
            ViewMode::Paged => {
                let local_y = y - self.content_top + self.paged_offset;
                self.grid
                    .slot_at(x, local_y, self.section_len(self.section))
                    .map(|slot| CellRef {
                        section: self.section,
                        slot,
                    })
            }
            ViewMode::Scroll => {
                for (section, frame) in self.frames.iter().enumerate() {
                    let top = self.content_top + frame.top - self.offset;
                    let bottom = top + frame.height;
                    if y < top || y >= bottom {
                        continue;
                    }
                    let grid_top = top + SECTION_HEAD_H;
                    if y < grid_top {
                        return None;
                    }
                    return self
                        .grid
                        .slot_at(x, y - grid_top, self.section_len(section))
                        .map(|slot| CellRef { section, slot });
                }
                None
            }
        }
    }

    /// 指针落在哪一节吸顶页签上。
    fn header_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.mode != ViewMode::Scroll || y < self.content_top {
            return None;
        }
        for (section, frame) in self.frames.iter().enumerate() {
            let top = self.content_top + frame.top - self.offset;
            let bottom = top + frame.height;
            if bottom <= self.content_top || top >= self.win.1 {
                continue;
            }
            let stick = sticky_y(top, bottom, self.content_top);
            if y >= stick && y <= stick + SECTION_HEAD_H && x >= 0.0 {
                return Some(section);
            }
        }
        None
    }

    fn section_len(&self, section: usize) -> usize {
        self.store.get(section).map_or(0, |s| s.items.len())
    }

    fn update_hover(&mut self, ui: &Ui) {
        self.hover = ui.input().pointer.and_then(|(x, y)| self.hit(x, y));
    }
}

/// 吸顶位置：本节页签贴住内容区顶部，直到被本节底部推走。
fn sticky_y(top: f32, bottom: f32, floor: f32) -> f32 {
    let ceiling = (bottom - SECTION_HEAD_H).max(floor);
    top.clamp(floor, ceiling)
}

impl App for Launcher {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.win = ui.window_size();
        self.content_top = match self.mode {
            ViewMode::Paged => TOP_BAR_H + TABS_H,
            ViewMode::Scroll => TOP_BAR_H,
        };
        let c = colors(ui);
        self.update_hover(ui);

        ui.column().fill().children(|ui| {
            top_bar(self, ui, &c);
            hairline(ui, &c, TOP_BAR_H - 1.0);
            match self.mode {
                ViewMode::Paged => paged(self, ui, &c),
                ViewMode::Scroll => scroll_view(self, ui, &c),
            }
        });

        keys(self, ui);
    }
}

#[derive(Clone, Copy)]
struct Colors {
    bg: Color,
    fg: Color,
    muted_fg: Color,
    muted: Color,
    accent: Color,
    border: Color,
}

fn colors(ui: &Ui) -> Colors {
    let t = ui.theme();
    Colors {
        bg: t.background,
        fg: t.foreground,
        muted_fg: t.muted_foreground,
        muted: t.muted,
        accent: t.accent,
        border: t.border,
    }
}

fn top_bar(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors) {
    let mut toggle = false;
    let mut cycle = false;
    let toggle_label = format!("切到{}", app.mode.other().name());
    let size_label = format!("图标{}", app.sizes.name());
    ui.container(
        Style::row()
            .w_fill()
            .h(TOP_BAR_H)
            .px(16.0)
            .items_center()
            .justify_between()
            .bg(c.bg),
    )
    .children(|ui| {
        ui.row().gap(10.0).items_center().children(|ui| {
            ui.text("Rust Launcher").text_size(14.0).text_color(c.fg);
            ui.text(format_args!(
                "{} 节 · {} 项",
                app.store.sections.len(),
                app.store.total_items()
            ))
            .text_size(11.0)
            .text_color(c.muted_fg);
            ui.text(app.status.as_str())
                .text_size(11.0)
                .text_color(c.muted_fg)
                .truncate()
                .w((app.win.0 - 420.0).max(80.0));
        });
        ui.row().gap(8.0).items_center().children(|ui| {
            if ui.button(toggle_label.as_str()).small().clicked() {
                toggle = true;
            }
            if ui.button(size_label.as_str()).small().clicked() {
                cycle = true;
            }
        });
    });
    if toggle {
        app.toggle();
    }
    if cycle {
        app.sizes = app.sizes.next();
        app.status = format!("图标：{}", app.sizes.name());
    }
}

fn paged(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors) {
    let names: Vec<&'static str> = app.store.sections.iter().map(|s| s.name).collect();
    let active = app.section.min(names.len().saturating_sub(1));
    let mut pick = None;
    ui.container(
        Style::row()
            .w_fill()
            .h(TABS_H)
            .px(10.0)
            .gap(6.0)
            .items_center()
            .bg(c.bg),
    )
    .children(|ui| {
        for (i, name) in names.iter().enumerate() {
            let button = ui.button(*name).small();
            if i == active {
                if button.primary().clicked() {
                    pick = Some(i);
                }
            } else if button.clicked() {
                pick = Some(i);
            }
        }
        if ui.button("+").small().clicked() {
            pick = Some(active);
        }
    });
    if let Some(index) = pick {
        app.section = index;
    }

    let grid = Grid::new(ui.available_width(), app.sizes);
    app.grid = grid;
    let section = app.section.min(app.store.sections.len().saturating_sub(1));
    let (_, resp) = ui.scroll().fill().children_with_response(|ui| {
        grid_cells(ui, c, app, section, &grid, 0.0);
    });
    app.paged_offset = ui.scroll_offset(&resp);
    app.frames.clear();

    let input = ui.input();
    let (pressed, pointer) = (input.pressed, input.pointer);
    if pressed
        && let Some((x, y)) = pointer
        && let Some(cell) = app.hit(x, y)
    {
        app.select(cell);
    }
}

fn scroll_view(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors) {
    let grid = Grid::new(ui.available_width(), app.sizes);
    app.grid = grid;

    let count = app.store.sections.len();
    let mut frames = Vec::with_capacity(count);
    let mut top = PAD_TOP;
    for section in &app.store.sections {
        let height = SECTION_HEAD_H + grid.height(section.items.len());
        frames.push(Frame { top, height });
        top += height + SECTION_GAP;
    }
    app.frames = frames.clone();

    let win_h = app.win.1;
    let offset = app.offset;
    let (_, resp) = ui.scroll().fill().children_with_response(|ui| {
        ui.container(
            Style::column()
                .w_fill()
                .pt(PAD_TOP)
                .pb(PAD_BOTTOM)
                .gap(SECTION_GAP),
        )
        .children(|ui| {
            for (index, _) in app.store.sections.iter().enumerate() {
                let frame = frames[index];
                // 预留：只声明与视口相交的节，其余留同样高的空块，总高不变。
                let top = TOP_BAR_H + frame.top - offset;
                if top + frame.height <= TOP_BAR_H || top >= win_h {
                    ui.container(Style::column().w_fill().h(frame.height));
                    continue;
                }
                ui.container(Style::column().w_fill().h(frame.height).pt(SECTION_HEAD_H))
                    .children(|ui| {
                        grid_cells(ui, c, app, index, &grid, 0.0);
                    });
            }
        });
    });

    app.offset = ui.scroll_offset(&resp);
    // 跳转的这一帧不改「当前节」：等下一帧布局把偏移应用了，滚动位置自然给出它。
    let jumping = app.pending_scroll.is_some();
    if let Some(index) = app.pending_scroll.take()
        && let Some(frame) = frames.get(index)
    {
        app.section = index;
        ui.set_scroll_offset(&resp, (frame.top - PAD_TOP).max(0.0));
    }
    if !jumping {
        // 滚动位置决定「当前节」：最后一节已经滚到内容区顶部的。
        app.section = frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| frame.top - PAD_TOP <= app.offset + 1.0)
            .map(|(index, _)| index)
            .next_back()
            .unwrap_or(0);
    }

    // 吸顶页签画在滚动区之外，按窗口坐标定位，不跟着内容走。
    for (index, frame) in frames.iter().enumerate() {
        let screen = TOP_BAR_H + frame.top - app.offset;
        let bottom = screen + frame.height;
        if bottom <= TOP_BAR_H + 1.0 || screen >= win_h {
            continue;
        }
        let stick = sticky_y(screen, bottom, TOP_BAR_H);
        let stuck = stick > screen + 0.5;
        header(
            ui,
            c,
            &app.store.sections[index],
            index,
            count,
            stick,
            stuck,
        );
    }

    let input = ui.input();
    let (pressed, pointer) = (input.pressed, input.pointer);
    if pressed && let Some((x, y)) = pointer {
        if let Some(index) = app.header_at(x, y) {
            app.section = index;
            if let Some(frame) = frames.get(index) {
                ui.set_scroll_offset(&resp, (frame.top - PAD_TOP).max(0.0));
            }
        } else if let Some(cell) = app.hit(x, y) {
            app.select(cell);
        }
    }
}

/// 一节的网格：外层容器定高，格子全部按自己算的矩形绝对定位。
fn grid_cells(ui: &mut Ui<'_>, c: &Colors, app: &Launcher, section: usize, grid: &Grid, top: f32) {
    let Some(data) = app.store.get(section) else {
        return;
    };
    let height = grid.height(data.items.len());
    ui.container(Style::column().w_fill().h(height))
        .children(|ui| {
            for (slot, item) in data.items.iter().enumerate() {
                let rect = grid.cell_rect(slot, top);
                let cell = CellRef { section, slot };
                cell_view(
                    ui,
                    c,
                    item,
                    rect,
                    grid.m,
                    app.sel == Some(cell),
                    app.hover == Some(cell),
                );
            }
        });
}

fn cell_view(
    ui: &mut Ui<'_>,
    c: &Colors,
    item: &Item,
    rect: Rect,
    m: Metrics,
    selected: bool,
    hovered: bool,
) {
    let background = if selected {
        c.accent.alpha(0.20)
    } else if hovered {
        c.muted
    } else {
        c.bg.alpha(0.0)
    };
    ui.container(
        Style::column()
            .absolute()
            .left(rect.x)
            .top(rect.y)
            .size(rect.w, rect.h)
            .items_center()
            .bg(background)
            .rounded(8.0),
    )
    .children(|ui| {
        ui.container(
            Style::column()
                .size(m.icon, m.icon)
                .items_center()
                .justify_center()
                .bg(hue_color(item.hue))
                .rounded(m.icon * 0.24),
        )
        .children(|ui| {
            let initial = item.name.chars().next().unwrap_or('?');
            ui.text(format_args!("{initial}"))
                .text_size(m.icon * 0.42)
                .text_color(Color::hex(0xffffff));
        });
        ui.container(Style::row().w(rect.w - 12.0).mt(CELL_GAP).justify_center())
            .children(|ui| {
                ui.text(item.name)
                    .text_size(m.font)
                    .line_clamp(2)
                    .text_align(Align::Center)
                    .text_color(c.fg);
            });
    });
}

fn hairline(ui: &mut Ui<'_>, c: &Colors, y: f32) {
    ui.container(
        Style::row()
            .absolute()
            .inset_x(0.0)
            .top(y)
            .h(1.0)
            .bg(c.border),
    );
}

fn header(
    ui: &mut Ui<'_>,
    c: &Colors,
    section: &Section,
    index: usize,
    total: usize,
    y: f32,
    stuck: bool,
) {
    let mut style = Style::row()
        .absolute()
        .inset_x(0.0)
        .top(y)
        .h(SECTION_HEAD_H)
        .px(16.0)
        .items_center()
        .justify_between()
        .bg(c.bg);
    if stuck {
        style = style.shadow(8.0, 1.0, Color::hex(0x000000).alpha(0.08));
    }
    ui.container(style).children(|ui| {
        ui.row().gap(8.0).items_center().children(|ui| {
            ui.text(section.name).text_size(13.0).text_color(c.fg);
            ui.text(format_args!("{}", section.items.len()))
                .text_size(11.0)
                .text_color(c.muted_fg);
        });
        ui.text(format_args!("{} / {}", index + 1, total))
            .text_size(11.0)
            .text_color(c.muted_fg);
        if stuck {
            ui.container(
                Style::row()
                    .absolute()
                    .inset_x(0.0)
                    .bottom(0.0)
                    .h(1.0)
                    .bg(c.border),
            );
        }
    });
}

fn keys(app: &mut Launcher, ui: &mut Ui<'_>) {
    if ui.shortcut_pressed(Shortcut::parse("mod-l").expect("mod-l")) {
        app.toggle();
    }
    for n in 1..=9u8 {
        let key = Shortcut::parse(&n.to_string()).expect("digit");
        if ui.shortcut_pressed(key) {
            app.goto((n - 1) as usize);
        }
    }
    if ui.key_pressed(Key::Left) {
        app.move_sel(-1, 0);
    }
    if ui.key_pressed(Key::Right) {
        app.move_sel(1, 0);
    }
    if ui.key_pressed(Key::Up) {
        app.move_sel(0, -1);
    }
    if ui.key_pressed(Key::Down) {
        app.move_sel(0, 1);
    }
    if ui.key_pressed(Key::Enter) {
        app.launch();
    }
}

fn hue_color(hue: f32) -> Color {
    let h = hue.rem_euclid(360.0) / 60.0;
    let (s, v) = (0.42, 0.78);
    let chroma = v * s;
    let x = chroma * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = v - chroma;
    Color {
        r: r + m,
        g: g + m,
        b: b + m,
        a: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui_test::{Harness, Role, Setup};

    fn harness() -> Harness<Launcher> {
        Harness::with(Setup::new().size(920, 640), Launcher::demo())
    }

    #[test]
    fn starts_in_scroll_layout_with_all_sections() {
        let mut h = harness();
        h.frame();
        assert_eq!(h.app.mode, ViewMode::Scroll);
        assert_eq!(h.app.frames.len(), 5);
        assert!(h.app.frames[1].top > h.app.frames[0].height);
    }

    #[test]
    fn toggle_button_switches_layout() {
        let mut h = harness();
        h.click(Role::Button, "切到分页");
        assert_eq!(h.app.mode, ViewMode::Paged);
        h.click(Role::Button, "切到长卷");
        assert_eq!(h.app.mode, ViewMode::Scroll);
    }

    #[test]
    fn ctrl_l_switches_layout() {
        let mut h = harness();
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        assert_eq!(h.app.mode, ViewMode::Paged);
    }

    #[test]
    fn clicking_a_section_header_jumps_to_it() {
        let mut h = harness();
        h.frame();
        let y = TOP_BAR_H + h.app.frames[1].top - h.app.offset + 10.0;
        h.click_at((400.0, y));
        assert_eq!(h.app.section, 1);
        h.frame();
        assert!(h.app.offset >= h.app.frames[0].top);
    }

    #[test]
    fn second_header_sticks_to_the_top() {
        let mut h = harness();
        h.scroll_at((400.0, 400.0), 0.0, 500.0);
        h.frame();
        assert!(h.app.offset > 0.0);
        assert_eq!(h.app.header_at(400.0, TOP_BAR_H + 6.0), Some(1));
        assert_eq!(h.app.section, 1, "滚动到哪一节，哪一节就是当前页");
    }

    #[test]
    fn digits_jump_between_sections() {
        let mut h = harness();
        h.key(Key::Down);
        assert!(h.app.sel.is_some());
        h.shortcut(Shortcut::parse("3").expect("3"));
        assert_eq!(h.app.section, 2);
    }
}

#[cfg(test)]
mod snapshots {
    use super::*;
    use cpui_test::{Harness, Role, Setup};

    fn harness() -> Harness<Launcher> {
        Harness::with(Setup::new().size(920, 640), Launcher::demo())
    }

    #[test]
    fn scroll_layout() {
        let mut h = harness();
        h.frame();
        h.assert_snapshot("scroll");
    }

    #[test]
    fn paged_layout() {
        let mut h = harness();
        h.click(Role::Button, "切到分页");
        h.assert_snapshot("paged");
    }

    #[test]
    fn scroll_layout_sticky_second_header() {
        let mut h = harness();
        h.scroll_at((400.0, 400.0), 0.0, 500.0);
        h.frame();
        h.assert_snapshot("scroll-sticky");
    }
}
