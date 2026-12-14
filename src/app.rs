//! 应用状态、两种布局与输入。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use cpui::{Align, App, Bitmap, Color, Key, Rect, Shortcut, Style, Ui};

use crate::grid::{
    CELL_GAP, Grid, IconSize, Metrics, PAD_BOTTOM, PAD_TOP, SECTION_GAP, SECTION_HEAD_H, TABS_H,
    TOP_BAR_H,
};
use crate::icons::Icons;
use crate::launch;
use crate::store::{self, AppItem, Category, Store};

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

/// 一格：哪一节、第几个槽位。空白槽也算槽位，所以不带 `Option`。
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
    /// 唯一事实来源。
    store: Store,
    /// 图标：位图缓存 + 后台抽取。
    icons: Icons,
    /// GUI 起来后第一次 `ui()` 里起图标线程，测试与演示数据不起。
    prefetch: bool,
    /// 条目 GUID → 图标来源路径。每帧去 stat 一遍太贵，按 GUID 记一次。
    sources: RefCell<HashMap<String, Option<PathBuf>>>,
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
    /// 演示数据：不开线程、不读文件，测试与快照用它。
    pub fn demo() -> Launcher {
        Launcher::with_store(Store::demo())
    }

    /// 读真实数据；坏文件留底的话，启动后状态栏上说明一句。
    pub fn open() -> Launcher {
        let loaded = Store::open(&store::data_base());
        let mut launcher = Launcher::with_store(loaded.store);
        if let Some(note) = loaded.note {
            launcher.status = note;
        }
        launcher.prefetch = true;
        launcher
    }

    pub fn with_store(store: Store) -> Launcher {
        Launcher {
            store,
            icons: Icons::default(),
            prefetch: false,
            sources: RefCell::new(HashMap::new()),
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
            status: String::from("单击选中，再点一次或回车启动；Ctrl+L 换布局"),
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
        let last = self.store.categories.len().saturating_sub(1);
        let index = index.min(last);
        self.section = index;
        match self.mode {
            ViewMode::Paged => {}
            ViewMode::Scroll => self.pending_scroll = Some(index),
        }
    }

    fn move_sel(&mut self, dx: isize, dy: isize) {
        let slots = self.store.slots_len(self.section);
        if slots == 0 {
            return;
        }
        let cols = self.grid.cols.max(1) as isize;
        let current = self
            .sel
            .filter(|s| s.section == self.section)
            .map_or(0, |s| s.slot) as isize;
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

    /// 选中一格；空白格也选得上（M2 往里投放就靠它）。
    fn select(&mut self, cell: CellRef) {
        self.sel = Some(cell);
        self.status = match self.item_at(cell) {
            Some(item) => format!("已选 {}（再点一次或回车启动）", item.name),
            None => String::from("这一格是空的"),
        };
    }

    /// 启动选中的那一格。
    fn launch(&mut self) {
        let Some(cell) = self.sel else {
            return;
        };
        let Some(item) = self.item_at(cell) else {
            self.status = String::from("这一格是空的，没有可启动的条目");
            return;
        };
        let name = item.name.clone();
        self.status = match launch::start(&self.store, item) {
            Ok(()) => format!("已启动 {name}"),
            Err(reason) => format!("{name} 启动不了：{reason}"),
        };
    }

    fn item_at(&self, cell: CellRef) -> Option<&AppItem> {
        self.store.at(cell.section, cell.slot)
    }

    /// 一格要画的图标；没有位图时返回 `None`，界面画占位。
    fn icon_of(&self, item: &AppItem) -> Option<Bitmap> {
        let source = {
            let mut sources = self.sources.borrow_mut();
            sources
                .entry(item.guid.clone())
                .or_insert_with(|| self.store.icon_source(item))
                .clone()
        }?;
        self.icons.get(&source)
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
                    .slot_at(x, local_y, self.store.slots_len(self.section))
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
                        .slot_at(x, y - grid_top, self.store.slots_len(section))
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
        if self.prefetch {
            self.prefetch = false;
            let waker = ui.waker();
            let paths: Vec<PathBuf> = self
                .store
                .apps
                .values()
                .filter_map(|item| self.store.icon_source(item))
                .collect();
            self.icons.start(waker, paths);
        }
        self.icons.drain();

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
                app.store.categories.len(),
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
    let names: Vec<String> = app
        .store
        .categories
        .iter()
        .map(|category| category.name.clone())
        .collect();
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
            let button = ui.button(name.as_str()).small();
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
    let section = app.section.min(app.store.categories.len().saturating_sub(1));
    let (_, resp) = ui.scroll().fill().children_with_response(|ui| {
        grid_cells(ui, c, app, section, &grid, 0.0);
    });
    app.paged_offset = ui.scroll_offset(&resp);
    app.frames.clear();

    press(app, ui);
}

fn scroll_view(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors) {
    let grid = Grid::new(ui.available_width(), app.sizes);
    app.grid = grid;

    let count = app.store.categories.len();
    let mut frames = Vec::with_capacity(count);
    let mut top = PAD_TOP;
    for category in &app.store.categories {
        let height = SECTION_HEAD_H + grid.height(category.slots.len());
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
            for (index, frame) in frames.iter().enumerate() {
                // 只声明与视口相交的节，其余留同样高的空块，总高不变。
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
        header(ui, c, &app.store.categories[index], index, count, stick, stuck);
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
            activate(app, cell);
        }
    }
}

/// 按下时的动作：点已选中的格子就启动，点别的先选中。
fn press(app: &mut Launcher, ui: &mut Ui<'_>) {
    let input = ui.input();
    let (pressed, pointer) = (input.pressed, input.pointer);
    if pressed
        && let Some((x, y)) = pointer
        && let Some(cell) = app.hit(x, y)
    {
        activate(app, cell);
    }
}

fn activate(app: &mut Launcher, cell: CellRef) {
    if app.sel == Some(cell) {
        app.launch();
    } else {
        app.select(cell);
    }
}

/// 一节的网格：外层容器定高，格子全部按自己算的矩形绝对定位。
fn grid_cells(ui: &mut Ui<'_>, c: &Colors, app: &Launcher, section: usize, grid: &Grid, top: f32) {
    let slots = app.store.slots_len(section);
    let height = grid.height(slots);
    ui.container(Style::column().w_fill().h(height))
        .children(|ui| {
            for slot in 0..slots {
                let rect = grid.cell_rect(slot, top);
                let cell = CellRef { section, slot };
                let item = app.store.at(section, slot);
                let icon = item.and_then(|item| app.icon_of(item));
                cell_view(
                    ui,
                    c,
                    CellDraw {
                        item,
                        icon: icon.as_ref(),
                        rect,
                        m: grid.m,
                        selected: app.sel == Some(cell),
                        hovered: app.hover == Some(cell),
                    },
                );
            }
        });
}

/// 画一格要的东西。
struct CellDraw<'a> {
    item: Option<&'a AppItem>,
    icon: Option<&'a Bitmap>,
    rect: Rect,
    m: Metrics,
    selected: bool,
    hovered: bool,
}

/// 一格：图标（或占位）+ 最多两行名字。空白格只剩背景，照样能被选中、能被投放。
fn cell_view(ui: &mut Ui<'_>, c: &Colors, cell: CellDraw<'_>) {
    let CellDraw {
        item,
        icon,
        rect,
        m,
        selected,
        hovered,
    } = cell;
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
        let Some(item) = item else {
            return;
        };
        ui.container(
            Style::column()
                .size(m.icon, m.icon)
                .items_center()
                .justify_center(),
        )
        .children(|ui| match icon {
            Some(bitmap) => {
                ui.image(bitmap).size(m.icon, m.icon);
            }
            None => {
                ui.container(
                    Style::column()
                        .size(m.icon, m.icon)
                        .items_center()
                        .justify_center()
                        .bg(placeholder_color(&item.name))
                        .rounded(m.icon * 0.24),
                )
                .children(|ui| {
                    let initial = item.name.chars().next().unwrap_or('?');
                    ui.text(format_args!("{initial}"))
                        .text_size(m.icon * 0.42)
                        .text_color(Color::hex(0xffffff));
                });
            }
        });
        ui.container(Style::row().w(rect.w - 12.0).mt(CELL_GAP).justify_center())
            .children(|ui| {
                ui.text(item.name.as_str())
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
    category: &Category,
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
            ui.text(category.name.as_str())
                .text_size(13.0)
                .text_color(c.fg);
            ui.text(format_args!("{}", category.slots.len()))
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

/// 占位图标的颜色：同一个名字总是同一个颜色，换个地方看到也认得出。
fn placeholder_color(name: &str) -> Color {
    let mut hash: u32 = 2166136261;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    hue_color((hash % 360) as f32)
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
    use crate::store::Category;
    use cpui_test::{Harness, Role, Setup};

    fn harness() -> Harness<Launcher> {
        Harness::with(Setup::new().size(920, 640), Launcher::demo())
    }

    /// 一页五个槽位，中间两格是空白：`[a, null, null, b, c]`。
    fn store_with_blanks() -> Store {
        let mut store = Store::demo();
        store.categories.clear();
        store.categories.push(Category {
            guid: String::from("p1"),
            name: String::from("第一页"),
            slots: vec![
                Some(String::from("demo-0-0")),
                None,
                None,
                Some(String::from("demo-0-1")),
                Some(String::from("demo-0-2")),
            ],
        });
        store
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

    #[test]
    fn blank_slots_take_room_and_still_hit() {
        let mut h = Harness::with(
            Setup::new().size(920, 640),
            Launcher::with_store(store_with_blanks()),
        );
        h.frame();
        // 空白格是位置：5 个槽位就是 5 个格子，后面的条目不往前挤。
        assert_eq!(h.app.store.slots_len(0), 5);
        assert!(h.app.store.at(0, 1).is_none(), "空槽没有条目");
        assert!(h.app.store.at(0, 2).is_none(), "空槽没有条目");
        assert!(h.app.store.at(0, 3).is_some());
        let grid = Grid::new(h.app.win.0, h.app.sizes);
        assert!(grid.cell_rect(3, 0.0).x > grid.cell_rect(2, 0.0).x);

        // 点空白格：选中，但不启动，状态说它是空的。
        let rect = grid.cell_rect(1, 0.0);
        let y = TOP_BAR_H + SECTION_HEAD_H + rect.y + 10.0;
        h.click_at((rect.x + 10.0, y));
        assert_eq!(h.app.sel, Some(CellRef { section: 0, slot: 1 }));
        assert!(h.app.status.contains("空的"), "{}", h.app.status);
    }

    #[test]
    fn a_second_click_launches_the_selected_item() {
        let mut h = harness();
        h.frame();
        let grid = Grid::new(h.app.win.0, h.app.sizes);
        let rect = grid.cell_rect(0, 0.0);
        let x = rect.x + 10.0;
        let y = TOP_BAR_H + SECTION_HEAD_H + rect.y + 10.0;

        h.click_at((x, y));
        assert_eq!(h.app.sel, Some(CellRef { section: 0, slot: 0 }));
        assert!(h.app.status.contains("已选"), "{}", h.app.status);

        // 演示数据没有路径：启动会停下来说清楚，不会真起进程。
        h.click_at((x, y));
        assert!(h.app.status.contains("没有路径"), "{}", h.app.status);
    }

    #[test]
    fn enter_launches_the_selection() {
        let mut h = harness();
        h.frame();
        h.key(Key::Down);
        h.key(Key::Enter);
        assert!(h.app.status.contains("没有路径"), "{}", h.app.status);
    }
}

#[cfg(test)]
mod snapshots {
    use super::*;
    use crate::store::Category;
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

    /// 空白格在界面上就是空位：网格不缩、后面的格子不往前挤。
    #[test]
    fn blank_slots_layout() {
        let mut store = Store::demo();
        store.categories.clear();
        store.categories.push(Category {
            guid: String::from("p1"),
            name: String::from("第一页"),
            slots: vec![
                Some(String::from("demo-0-0")),
                None,
                None,
                Some(String::from("demo-0-1")),
                Some(String::from("demo-0-2")),
            ],
        });
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.assert_snapshot("blank-slots");
    }
}
