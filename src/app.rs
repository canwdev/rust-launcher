//! 应用状态、两种布局与输入。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use cpui::{
    Align, App, AppControl, Bitmap, Color, FileDialog, IconName, Key, Rect, Response, Shortcut,
    Style, Ui, Waker, Window,
};
use cpui_desktop::TrayEvent;

use crate::desktop::{self, DesktopState};
use crate::grid::{
    CELL_GAP, Grid, IconSize, Metrics, PAD_BOTTOM, PAD_TOP, SECTION_GAP, SECTION_HEAD_H, TABS_H,
    TOP_BAR_H,
};
use crate::icons::Icons;
use crate::launch;
use crate::prefs::{Prefs, ThemePref};
use crate::store::{self, AppItem, Store};

const DIALOG_EDIT: &str = "item-edit";
const DIALOG_RENAME: &str = "rename";
const DIALOG_CONFIRM: &str = "confirm-remove";
const DIALOG_ADD_FILES: &str = "add-files";
const DIALOG_SETTINGS: &str = "settings";

/// 分页：顶部页签 + 单页网格。
/// 卷轴：所有页纵向连成一条，页签吸顶，内容仍是网格。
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
}

/// 一格：哪一节、第几个槽位。空白槽也算槽位，所以不带 `Option`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellRef {
    pub section: usize,
    pub slot: usize,
}

/// 卷轴布局里一节的几何，坐标以滚动内容为基准。
#[derive(Clone, Copy)]
struct Frame {
    top: f32,
    height: f32,
}

/// 拖动中的一格：值要 `'static`，所以只带坐标，不带引用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DragCell {
    section: usize,
    slot: usize,
}

/// 松手时会落在目标格的哪一边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DragMark {
    cell: CellRef,
    after: bool,
}

/// 界面这一帧要做的事：先收集，布局结束后统一改 `store`，不在画格子的循环里改集合。
#[derive(Debug)]
enum Action {
    Activate(CellRef),
    Launch(CellRef),
    DropCell {
        from: DragCell,
        to: CellRef,
        after: bool,
    },
    PickFiles,
    NewCategory,
    DuplicateCategory {
        index: usize,
    },
    RenameCategory {
        index: usize,
        name: String,
    },
    RequestDeleteCategory {
        index: usize,
        name: String,
    },
    OpenEdit {
        guid: String,
    },
    OpenCreate {
        section: usize,
        slot: Option<usize>,
    },
    RenameItem {
        guid: String,
        name: String,
    },
    DuplicateItem {
        cell: CellRef,
    },
    InsertBlank {
        cell: CellRef,
    },
    DeleteBlank {
        cell: CellRef,
    },
    RequestDeleteItem {
        guid: String,
        name: String,
    },
}

/// 「新建 / 编辑条目」对话框的草稿；打开多久，就留多久。
#[derive(Clone, Debug)]
struct EditState {
    target: EditTarget,
    name: String,
    path: String,
    args: String,
    working_dir: String,
    run_as_admin: bool,
    error: Option<String>,
}

#[derive(Clone, Debug)]
enum EditTarget {
    New { section: usize, slot: Option<usize> },
    Edit { guid: String },
}

/// 改名对话框的草稿。
#[derive(Clone, Debug)]
struct RenameState {
    target: RenameTarget,
    name: String,
    error: Option<String>,
}

#[derive(Clone, Debug)]
enum RenameTarget {
    Item { guid: String },
    Category { index: usize },
}

/// 删除前的确认。
#[derive(Clone, Debug)]
enum Confirm {
    Item { guid: String, name: String },
    Category { index: usize, name: String },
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
    /// 本帧卷轴布局的滚动偏移。
    offset: f32,
    /// 本帧分页布局的滚动偏移。
    paged_offset: f32,
    frames: Vec<Frame>,
    pending_scroll: Option<usize>,
    content_top: f32,
    win: (f32, f32),
    /// 顶栏搜索词；非空时直接按卷轴布局展示匹配结果。
    query: String,
    /// 搜索词刚改过，下一帧把滚动区拉回顶部。
    scroll_top: bool,
    /// 本帧的翻页滚动请求（正数向下、负数向上，单位是视口的 0.8 倍）。
    page_scroll: f32,
    /// `frames` 每一节对应的 store 页面下标（搜索时会跳过没有命中的页面）。
    frame_sections: Vec<usize>,
    /// 每一节实际显示的格子（正常布局含空白格；搜索时只有命中的格子），顺序即网格顺序。
    view_cells: Vec<Vec<CellRef>>,
    /// 真实数据才落盘；演示数据与测试默认只改内存。
    persist: bool,
    /// 资源管理器拖文件进来时，指针压着的那一格。
    file_over: Option<CellRef>,
    /// 界面内拖动时，松手会落到的目标格与左右边。
    drag_mark: Option<DragMark>,
    /// 打开着的条目对话框。
    edit: Option<EditState>,
    /// 打开着的改名对话框。
    rename: Option<RenameState>,
    /// 等着确认的删除。
    confirm: Option<Confirm>,
    /// 桌面集成：单实例、全局热键、托盘。
    desktop: DesktopState,
    /// 自己的偏好（窗口位置、主题），与 mygo 数据文件分开存。
    prefs: Prefs,
    /// 上一次真正发给 CPUI 的主题 / 置顶设置。
    applied_theme: Option<ThemePref>,
    applied_always_on_top: Option<bool>,
    /// `App::update` 拿到的唤醒器，关闭到托盘时用它叫醒窗口去隐藏。
    waker: Option<Waker>,
    /// 用户关窗口时先藏起来而不是退出。
    hide_requested: bool,
    summon_requested: bool,
    toggle_requested: bool,
    /// 托盘或热键可以把窗口叫回来。
    background_ready: bool,
    /// 下一次画界面时把焦点放进搜索框。
    focus_search: bool,
    /// 一次性错误提示（toast），报完就清。
    toast: Option<String>,
    pub status: String,
}

impl Launcher {
    /// 演示数据：不开线程、不读文件，测试与快照用它。
    pub fn demo() -> Launcher {
        Launcher::with_store(Store::demo())
    }

    /// 读真实数据与偏好；坏文件留底的话，启动后状态栏与提示上说明一句。
    pub fn open_with(prefs: Prefs) -> Launcher {
        let loaded = Store::open(&store::data_base());
        let mut launcher = Launcher::with_store(loaded.store);
        if let Some(note) = loaded.note {
            launcher.status = note.clone();
            launcher.toast = Some(note);
        }
        launcher.prefs = prefs;
        launcher.prefetch = true;
        launcher.persist = true;
        launcher
    }

    /// 接上桌面集成（`main` 在单实例与热键就绪后调用）；`--demo` 也走这里但不写盘。
    pub fn attach_desktop(&mut self, prefs: Prefs, desktop: DesktopState) {
        self.prefs = prefs;
        self.desktop = desktop;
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
            query: String::new(),
            scroll_top: false,
            page_scroll: 0.0,
            frame_sections: Vec::new(),
            view_cells: Vec::new(),
            persist: false,
            file_over: None,
            drag_mark: None,
            edit: None,
            rename: None,
            confirm: None,
            desktop: DesktopState::headless(),
            prefs: Prefs::default(),
            applied_theme: None,
            applied_always_on_top: None,
            waker: None,
            hide_requested: false,
            summon_requested: false,
            toggle_requested: false,
            background_ready: false,
            focus_search: false,
            toast: None,
            status: String::new(),
        }
    }

    /// 改完数据后写盘；写不进去在状态栏与提示上说明，界面照常跑。
    fn persist_status(&mut self, status: String) {
        if self.persist
            && let Err(reason) = self.store.save()
        {
            self.report_error(format!("{status}；保存失败：{reason}"));
            return;
        }
        self.status = status;
    }

    /// 设置开关这类不需要状态文案的保存；出错才报。
    fn save_store_quiet(&mut self) {
        if self.persist
            && let Err(reason) = self.store.save()
        {
            self.report_error(format!("保存失败：{reason}"));
        }
    }

    fn save_prefs(&mut self) {
        if self.persist
            && let Err(reason) = self.prefs.save(&self.store.base)
        {
            self.report_error(format!("保存设置失败：{reason}"));
        }
    }

    /// 报错：状态栏与一次性 toast 都显示，测试也能读到 `status`。
    fn report_error(&mut self, message: String) {
        self.toast = Some(message.clone());
        self.status = message;
    }

    /// 每帧把窗口的位置/大小/最大化收进偏好，退出或收起时再落盘。
    fn remember_window(&mut self, ui: &Ui) {
        let (width, height) = ui.window_size();
        if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
            self.prefs.window.width = width;
            self.prefs.window.height = height;
        }
        if let Some((x, y)) = ui.window_position()
            && x.is_finite()
            && y.is_finite()
        {
            self.prefs.window.x = Some(x);
            self.prefs.window.y = Some(y);
        }
        self.prefs.window.maximized = ui.window_maximized();
    }

    /// 结构变了以后把选中与当前页收回到有效范围。
    fn fix_selection(&mut self) {
        if self.store.categories.is_empty() {
            self.section = 0;
            self.sel = None;
            return;
        }
        self.section = self.section.min(self.store.categories.len() - 1);
        if let Some(cell) = self.sel
            && (cell.section >= self.store.categories.len()
                || cell.slot >= self.store.slots_len(cell.section))
        {
            self.sel = None;
        }
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// 搜索时也画卷轴；平时看所选布局。
    fn effective_scroll(&self) -> bool {
        self.searching() || self.mode == ViewMode::Scroll
    }

    fn update_content_top(&mut self) {
        self.content_top = if self.effective_scroll() {
            TOP_BAR_H
        } else {
            TOP_BAR_H + TABS_H
        };
    }

    fn toggle(&mut self) {
        let old = self.mode;
        self.mode = self.mode.other();
        self.on_mode_changed(old);
    }

    fn on_mode_changed(&mut self, old: ViewMode) {
        self.update_content_top();
        if self.mode == ViewMode::Scroll && old != ViewMode::Scroll {
            self.pending_scroll = Some(self.section);
        }
    }

    fn on_query_changed(&mut self) {
        self.sel = None;
        self.hover = None;
        self.drag_mark = None;
        self.file_over = None;
        self.offset = 0.0;
        self.paged_offset = 0.0;
        self.scroll_top = true;
        self.pending_scroll = None;
        self.update_content_top();
    }

    fn goto(&mut self, index: usize) {
        let last = self.store.categories.len().saturating_sub(1);
        let index = index.min(last);
        self.section = index;
        if self.effective_scroll() {
            self.pending_scroll = Some(index);
        }
    }

    /// 切到相邻页面；卷轴/搜索里通过 pending_scroll 跳到那一节。
    fn tab_page(&mut self, delta: isize) {
        if self.searching() {
            if self.frame_sections.is_empty() {
                return;
            }
            let current = self
                .frame_sections
                .iter()
                .position(|&section| section == self.section)
                .unwrap_or(0) as isize;
            let count = self.frame_sections.len() as isize;
            let next = (current + delta).rem_euclid(count) as usize;
            let section = self.frame_sections[next];
            self.goto(section);
            return;
        }
        let count = self.store.categories.len();
        if count < 2 {
            return;
        }
        let current = self.section.min(count - 1) as isize;
        let next = (current + delta).rem_euclid(count as isize) as usize;
        self.goto(next);
    }

    fn search_terms(&self) -> Vec<String> {
        self.query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }

    fn all_cells(&self, section: usize) -> Vec<CellRef> {
        (0..self.store.slots_len(section))
            .map(|slot| CellRef { section, slot })
            .collect()
    }

    fn matching_cells(&self, section: usize, terms: &[String]) -> Vec<CellRef> {
        let Some(category) = self.store.categories.get(section) else {
            return Vec::new();
        };
        let mut cells = Vec::new();
        for (slot, entry) in category.slots.iter().enumerate() {
            let Some(guid) = entry.as_deref() else {
                continue;
            };
            let Some(item) = self.store.item(guid) else {
                continue;
            };
            let hit = terms
                .iter()
                .all(|term| contains_query(&item.name, term) || contains_query(&item.path, term));
            if hit {
                cells.push(CellRef { section, slot });
            }
        }
        cells
    }

    fn move_sel(&mut self, dx: isize, dy: isize) {
        if self.searching() {
            self.move_sel_search(dx, dy);
            return;
        }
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

    /// 搜索结果按节排列；方向键先在节内走，越过上下边界跳到相邻命中节的同一列。
    fn move_sel_search(&mut self, dx: isize, dy: isize) {
        if self.view_cells.iter().all(Vec::is_empty) {
            return;
        }
        let cols = self.grid.cols.max(1) as isize;
        let current = self.sel.and_then(|sel| {
            self.frame_sections
                .iter()
                .enumerate()
                .find_map(|(display, &section)| {
                    if section != sel.section {
                        return None;
                    }
                    let cells = self.view_cells.get(display)?;
                    cells
                        .iter()
                        .position(|cell| *cell == sel)
                        .map(|index| (display, index))
                })
        });
        let Some((display, index)) = current else {
            if let Some(cell) = self.view_cells.iter().flatten().next().copied() {
                self.section = cell.section;
                self.select(cell);
            }
            return;
        };
        let (len, target_within, next_display) = {
            let cells = &self.view_cells[display];
            let len = cells.len();
            let rows = len.div_ceil(cols.max(1) as usize) as isize;
            let row = index as isize / cols + dy;
            let col = (index as isize % cols + dx).clamp(0, cols - 1);
            if row >= 0 && row < rows {
                let target = (row * cols + col) as usize;
                let target = if target < len { Some(target) } else { None };
                (len, target, None)
            } else {
                let next = if row < 0 {
                    (0..display).rev().find(|&d| {
                        self.view_cells
                            .get(d)
                            .is_some_and(|cells| !cells.is_empty())
                    })
                } else {
                    ((display + 1)..self.view_cells.len()).find(|&d| {
                        self.view_cells
                            .get(d)
                            .is_some_and(|cells| !cells.is_empty())
                    })
                };
                (len, None, next)
            }
        };
        let _ = len;
        if let Some(target) = target_within {
            let cell = self.view_cells[display][target];
            self.section = cell.section;
            self.select(cell);
            return;
        }
        let Some(next) = next_display else {
            return;
        };
        let Some(other) = self.view_cells.get(next) else {
            return;
        };
        if other.is_empty() {
            return;
        }
        let rows = other.len().div_ceil(cols.max(1) as usize) as isize;
        let row = if dy < 0 { rows - 1 } else { 0 };
        let col = (index as isize % cols + dx).clamp(0, cols - 1);
        let target = (row * cols + col).clamp(0, other.len() as isize - 1) as usize;
        let cell = other[target];
        self.section = cell.section;
        self.select(cell);
    }

    /// 选中一格；空白格也选得上（M2 往里投放就靠它）。
    fn select(&mut self, cell: CellRef) {
        self.sel = Some(cell);
        self.status = match self.item_at(cell) {
            Some(item) => format!("已选 {}", item.name),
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
        match launch::start(&self.store, item) {
            Ok(()) => self.status = format!("已启动 {name}"),
            Err(reason) => self.report_error(format!("{name} 启动不了：{reason}")),
        }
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

    /// 指针落在哪一格；卷轴布局里吸顶页签先吃掉命中。
    fn hit(&self, x: f32, y: f32) -> Option<CellRef> {
        if y < self.content_top {
            return None;
        }
        if self.effective_scroll() {
            if self.header_at(x, y).is_some() {
                return None;
            }
            for (display, frame) in self.frames.iter().enumerate() {
                let top = self.content_top + frame.top - self.offset;
                let bottom = top + frame.height;
                if y < top || y >= bottom {
                    continue;
                }
                let grid_top = top + SECTION_HEAD_H;
                if y < grid_top {
                    return None;
                }
                let cells = self.view_cells.get(display)?;
                let index = self.grid.slot_at(x, y - grid_top, cells.len())?;
                return cells.get(index).copied();
            }
            None
        } else {
            let cells = self.view_cells.first()?;
            let local_y = y - self.content_top + self.paged_offset;
            let index = self.grid.slot_at(x, local_y, cells.len())?;
            cells.get(index).copied()
        }
    }

    /// 某一格在窗口里的矩形；布局没算过时返回 `None`。
    fn cell_window_rect(&self, cell: CellRef) -> Option<Rect> {
        if self.effective_scroll() {
            let display = self
                .frame_sections
                .iter()
                .position(|&section| section == cell.section)?;
            let cells = self.view_cells.get(display)?;
            let slot = cells.iter().position(|c| *c == cell)?;
            let frame = self.frames.get(display)?;
            let local = self.grid.cell_rect(slot, 0.0);
            let grid_top = self.content_top + frame.top - self.offset + SECTION_HEAD_H;
            Some(Rect::new(local.x, grid_top + local.y, local.w, local.h))
        } else {
            let cells = self.view_cells.first()?;
            let slot = cells.iter().position(|c| *c == cell)?;
            let local = self.grid.cell_rect(slot, 0.0);
            Some(Rect::new(
                local.x,
                self.content_top + local.y - self.paged_offset,
                local.w,
                local.h,
            ))
        }
    }

    /// 卷轴里指针 `y` 落在哪一节（含页签）；不在任何一节里时用当前节。
    fn section_at_y(&self, y: f32) -> usize {
        if self.effective_scroll() {
            for (display, frame) in self.frames.iter().enumerate() {
                let top = self.content_top + frame.top - self.offset;
                if y >= top && y < top + frame.height {
                    return self.frame_sections.get(display).copied().unwrap_or(display);
                }
            }
        }
        self.section
    }

    /// 指针落在哪一节吸顶页签上（返回该节对应的页面下标）。
    fn header_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.effective_scroll() || y < self.content_top {
            return None;
        }
        for (display, frame) in self.frames.iter().enumerate() {
            let top = self.content_top + frame.top - self.offset;
            let bottom = top + frame.height;
            if bottom <= self.content_top || top >= self.win.1 {
                continue;
            }
            let stick = sticky_y(top, bottom, self.content_top);
            if y >= stick && y <= stick + SECTION_HEAD_H && x >= 0.0 {
                return Some(self.frame_sections.get(display).copied().unwrap_or(display));
            }
        }
        None
    }

    /// 指针、悬停、拖放目标都从同一份几何来，状态只写一遍。
    fn update_hover(&mut self, ui: &Ui) {
        let pointer = ui.input().pointer;
        self.hover = pointer.and_then(|(x, y)| self.hit(x, y));
        self.file_over = if ui.files_hovering() {
            pointer.and_then(|(x, y)| self.hit(x, y))
        } else {
            None
        };
        self.drag_mark = if ui.is_dragging() {
            pointer.and_then(|(x, y)| {
                let cell = self.hit(x, y)?;
                let rect = self.cell_window_rect(cell)?;
                Some(DragMark {
                    cell,
                    after: x > rect.x + rect.w / 2.0,
                })
            })
        } else {
            None
        };
    }

    /// 资源管理器拖进来的文件：落在空白格就填那一格，落在已占用格按左右半边插入，
    /// 落在别处就追加到指针所在的节末尾。
    fn add_dropped_files(&mut self, files: Vec<PathBuf>, pointer: Option<(f32, f32)>) {
        if files.is_empty() {
            return;
        }
        let target = pointer.and_then(|(x, y)| self.hit(x, y));
        let mut added = 0usize;
        let mut first_cell = None;

        if let Some(cell) = target
            && self.store.at(cell.section, cell.slot).is_none()
            && self
                .store
                .fill_blank(cell.section, cell.slot, &files[0])
                .is_some()
        {
            added += 1;
            first_cell = Some(cell);
            if files.len() > 1 {
                let rest = self
                    .store
                    .add_paths_at(cell.section, cell.slot + 1, &files[1..]);
                added += rest.len();
            }
        }
        if added == 0 {
            let (section, at) = match target {
                Some(cell) => {
                    let after = pointer
                        .zip(self.cell_window_rect(cell))
                        .is_some_and(|((x, _), rect)| x > rect.x + rect.w / 2.0);
                    (cell.section, cell.slot + usize::from(after))
                }
                None => {
                    let section = pointer.map_or(self.section, |(_, y)| self.section_at_y(y));
                    (section, self.store.slots_len(section))
                }
            };
            let added_guids = self.store.add_paths_at(section, at, &files);
            added = added_guids.len();
            if added > 0 {
                first_cell = Some(CellRef { section, slot: at });
            }
        }
        if added == 0 {
            self.status = String::from("没有可添加的文件");
            return;
        }
        self.fix_selection();
        if let Some(cell) = first_cell {
            self.sel = Some(cell);
        }
        self.persist_status(format!("已添加 {added} 项"));
    }

    fn add_files_at_current(&mut self, paths: Vec<PathBuf>) {
        let section = self
            .section
            .min(self.store.categories.len().saturating_sub(1));
        let at = self.store.slots_len(section);
        let added = self.store.add_paths_at(section, at, &paths);
        if added.is_empty() {
            self.status = String::from("没有可添加的文件");
            return;
        }
        self.sel = Some(CellRef { section, slot: at });
        self.persist_status(format!("已添加 {} 项", added.len()));
    }
}

/// 搜索匹配：大小写不敏感的包含；ASCII 走逐字节比较，非 ASCII 退回小写后再找。
fn contains_query(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        let bytes = text.as_bytes();
        let len = needle.len();
        if bytes.len() < len {
            return false;
        }
        bytes
            .windows(len)
            .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
    } else {
        text.to_lowercase().contains(needle)
    }
}

/// 吸顶位置：本节页签贴住内容区顶部，直到被本节底部推走。
fn sticky_y(top: f32, bottom: f32, floor: f32) -> f32 {
    let ceiling = (bottom - SECTION_HEAD_H).max(floor);
    top.clamp(floor, ceiling)
}

impl App for Launcher {
    fn close_requested(&mut self, _window: Window) -> bool {
        self.save_prefs();
        if self.store.settings.background_on_close
            && (self.background_ready || self.desktop.can_background())
            && self.waker.is_some()
        {
            self.hide_requested = true;
            if let Some(waker) = self.waker.clone() {
                waker.wake();
            }
            return false;
        }
        true
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        let waker = app.waker();
        self.waker = Some(waker.clone());
        let events = self.desktop.poll(waker);
        self.background_ready = events.background_ready;
        for args in events.activations {
            let paths: Vec<PathBuf> = args.into_iter().filter(|path| path.exists()).collect();
            if !paths.is_empty() {
                self.add_files_at_current(paths);
            }
            self.summon_requested = true;
        }
        for event in events.tray_events {
            match event {
                TrayEvent::Clicked => self.summon_requested = true,
                TrayEvent::Menu(id) if id == "open" => self.summon_requested = true,
                TrayEvent::Menu(id) if id == "quit" => {
                    self.save_prefs();
                    app.quit();
                    return;
                }
                _ => {}
            }
        }
        if events.hotkey_pressed {
            self.toggle_requested = true;
        }
        if self.hide_requested {
            self.hide_requested = false;
            self.save_prefs();
            app.hide_window(Window::MAIN);
            return;
        }
        if self.summon_requested {
            self.summon_requested = false;
            self.show_main(app);
        }
        if self.toggle_requested {
            self.toggle_requested = false;
            if app.is_window_visible(Window::MAIN) && !app.is_window_minimized(Window::MAIN) {
                self.save_prefs();
                app.hide_window(Window::MAIN);
            } else {
                self.show_main(app);
            }
        }
        if app.windows().is_empty() {
            self.save_prefs();
            if !self.store.settings.background_on_close || !self.background_ready {
                app.quit();
            }
        }
    }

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
        if let Some(message) = self.toast.take() {
            ui.toast(message).danger();
        }
        if self.applied_theme != Some(self.prefs.theme) {
            self.applied_theme = Some(self.prefs.theme);
            ui.set_appearance(self.prefs.theme.appearance());
        }
        if self.applied_always_on_top != Some(self.store.settings.always_on_top) {
            self.applied_always_on_top = Some(self.store.settings.always_on_top);
            ui.set_always_on_top(self.store.settings.always_on_top);
        }

        // 文件对话框与资源管理器拖入的文件都在第一遍输入里到：先收下，再画新数据。
        let picked = ui
            .file_dialog_result(DIALOG_ADD_FILES)
            .map(<[PathBuf]>::to_vec);
        if let Some(paths) = picked {
            self.add_files_at_current(paths);
        }
        let dropped = ui.dropped_files().to_vec();
        if !dropped.is_empty() {
            let pointer = ui.input().pointer;
            self.add_dropped_files(dropped, pointer);
        }

        self.fix_selection();
        self.win = ui.window_size();
        self.remember_window(ui);
        self.update_content_top();
        let c = colors(ui);
        self.update_hover(ui);

        let mut actions = Vec::new();
        let mut search_response = None;
        ui.column().fill().children(|ui| {
            let search = top_bar(self, ui, &c, &mut actions);
            search_response = Some(search);
            if self.focus_search {
                self.focus_search = false;
                ui.focus(&search);
            }
            hairline(ui, &c, TOP_BAR_H - 1.0);
            if self.effective_scroll() {
                scroll_view(self, ui, &c, &mut actions);
            } else {
                paged(self, ui, &c, &mut actions);
            }
        });

        dialogs(self, ui);
        keys(self, ui, search_response.as_ref());
        self.apply_actions(ui, actions);

        // 拖动时跟着指针的小标签：只在窗口内拖动时显示。
        let drag_payload = ui.drag_payload::<DragCell>().copied();
        if let Some(drag) = drag_payload {
            let label = self
                .store
                .at(drag.section, drag.slot)
                .map_or_else(|| String::from("空白格"), |item| item.name.clone());
            ui.drag_preview(|ui| {
                ui.text(label.as_str()).text_size(12.0);
            });
        }
    }
}

impl Launcher {
    fn show_main(&mut self, app: &mut AppControl<'_>) {
        if app.windows().contains(&Window::MAIN) {
            app.focus_window(Window::MAIN);
        } else {
            app.open_window(Window::MAIN, desktop::window_options(&self.prefs));
        }
        self.focus_search = true;
    }

    fn drop_cell(&mut self, from: DragCell, to: CellRef, after: bool) {
        if from.section == to.section {
            let raw_at = to.slot + usize::from(after);
            let target = if from.slot < raw_at {
                raw_at - 1
            } else {
                raw_at
            };
            let len = self.store.slots_len(to.section);
            if len == 0 {
                return;
            }
            let target = target.min(len - 1);
            if self.store.move_slot(to.section, from.slot, target) {
                self.sel = Some(CellRef {
                    section: to.section,
                    slot: target,
                });
                self.persist_status(String::from("已移动条目"));
            }
        } else {
            let at = to.slot + usize::from(after);
            let dest_name = self
                .store
                .categories
                .get(to.section)
                .map(|c| c.name.clone())
                .unwrap_or_default();
            if self
                .store
                .move_slot_to(from.section, from.slot, to.section, at)
            {
                let slot = at.min(self.store.slots_len(to.section).saturating_sub(1));
                self.sel = Some(CellRef {
                    section: to.section,
                    slot,
                });
                self.fix_selection();
                self.persist_status(format!("已移到「{dest_name}」"));
            }
        }
    }

    fn apply_actions(&mut self, ui: &mut Ui<'_>, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Activate(cell) => activate(self, cell),
                Action::Launch(cell) => {
                    self.select(cell);
                    self.launch();
                }
                Action::DropCell { from, to, after } => self.drop_cell(from, to, after),
                Action::PickFiles => {
                    ui.show_file_dialog(
                        DIALOG_ADD_FILES,
                        FileDialog::open_files().title("添加文件"),
                    );
                }
                Action::NewCategory => {
                    let name = String::from("新页面");
                    let index = self.store.add_category(&name);
                    self.goto(index);
                    self.persist_status(format!("已新建页面「{name}」"));
                }
                Action::DuplicateCategory { index } => {
                    if let Some(new_index) = self.store.duplicate_category(index) {
                        let name = self.store.categories[new_index].name.clone();
                        self.goto(new_index);
                        self.persist_status(format!("已复制页面「{name}」"));
                    }
                }
                Action::RenameCategory { index, name } => {
                    self.rename = Some(RenameState {
                        target: RenameTarget::Category { index },
                        name,
                        error: None,
                    });
                    ui.open_dialog(DIALOG_RENAME);
                }
                Action::RequestDeleteCategory { index, name } => {
                    let empty = self
                        .store
                        .categories
                        .get(index)
                        .is_some_and(|c| c.slots.iter().all(Option::is_none));
                    if empty {
                        if self.store.remove_category(index) {
                            self.fix_selection();
                            self.persist_status(format!("已删除页面「{name}」"));
                        }
                    } else {
                        self.confirm = Some(Confirm::Category { index, name });
                        ui.open_dialog(DIALOG_CONFIRM);
                    }
                }
                Action::OpenEdit { guid } => {
                    if let Some(item) = self.store.item(&guid) {
                        self.edit = Some(EditState {
                            target: EditTarget::Edit { guid: guid.clone() },
                            name: item.name.clone(),
                            path: item.path.clone(),
                            args: item.args.clone(),
                            working_dir: item.working_dir.clone(),
                            run_as_admin: item.run_as_admin,
                            error: None,
                        });
                        ui.open_dialog(DIALOG_EDIT);
                    }
                }
                Action::OpenCreate { section, slot } => {
                    self.edit = Some(EditState {
                        target: EditTarget::New { section, slot },
                        name: String::new(),
                        path: String::new(),
                        args: String::new(),
                        working_dir: String::new(),
                        run_as_admin: false,
                        error: None,
                    });
                    ui.open_dialog(DIALOG_EDIT);
                }
                Action::RenameItem { guid, name } => {
                    self.rename = Some(RenameState {
                        target: RenameTarget::Item { guid },
                        name,
                        error: None,
                    });
                    ui.open_dialog(DIALOG_RENAME);
                }
                Action::DuplicateItem { cell } => {
                    if self.store.duplicate_item(cell.section, cell.slot).is_some() {
                        self.sel = Some(CellRef {
                            section: cell.section,
                            slot: cell.slot + 1,
                        });
                        self.fix_selection();
                        self.persist_status(String::from("已复制条目"));
                    }
                }
                Action::InsertBlank { cell } => {
                    if self.store.insert_blank(cell.section, cell.slot) {
                        self.sel = Some(cell);
                        self.persist_status(String::from("已插入空白格"));
                    }
                }
                Action::DeleteBlank { cell } => {
                    if self.store.delete_blank(cell.section, cell.slot) {
                        self.fix_selection();
                        self.persist_status(String::from("已删除空白格"));
                    }
                }
                Action::RequestDeleteItem { guid, name } => {
                    self.confirm = Some(Confirm::Item { guid, name });
                    ui.open_dialog(DIALOG_CONFIRM);
                }
            }
        }
    }
}

/// 对话框：打开状态由 CPUI 按键保存，草稿与目标留在 `Launcher` 上。
fn dialogs(app: &mut Launcher, ui: &mut Ui<'_>) {
    let mut close_edit = false;
    let mut save_edit = false;
    let mut edit_outcome = None;
    if let Some(edit) = app.edit.as_mut() {
        let title = match edit.target {
            EditTarget::New { .. } => "添加条目",
            EditTarget::Edit { .. } => "编辑条目",
        };
        edit_outcome = ui.dialog(DIALOG_EDIT).title(title).children(|ui| {
            let mut cancel = false;
            let mut save = false;
            let mut error = edit.error.clone();
            ui.field("名称").children(|ui| {
                ui.text_input(&mut edit.name)
                    .placeholder("留空则用文件名")
                    .autofocus();
            });
            ui.field("路径")
                .required()
                .when_some(error.take(), |f, e| f.error(e))
                .children(|ui| {
                    ui.text_input(&mut edit.path)
                        .placeholder("程序、文件或文件夹");
                });
            ui.field("参数").children(|ui| {
                ui.text_input(&mut edit.args).placeholder("原样交给 shell");
            });
            ui.field("工作目录").children(|ui| {
                ui.text_input(&mut edit.working_dir)
                    .placeholder("留空则不指定");
            });
            ui.checkbox(&mut edit.run_as_admin, "以管理员身份运行");
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button("取消").outline().clicked() {
                    cancel = true;
                }
                if ui.button("保存").primary().clicked() {
                    save = true;
                }
            });
            (cancel, save)
        });
    }
    if let Some((cancel, save)) = edit_outcome {
        if cancel {
            close_edit = true;
            app.edit = None;
        } else if save {
            save_edit = true;
        }
    }
    if save_edit && finish_edit(app) {
        close_edit = true;
    }
    if close_edit {
        ui.close_dialog(DIALOG_EDIT);
    }
    if app.edit.is_some() && ui.dialog_dismissed(DIALOG_EDIT) {
        app.edit = None;
    }

    let mut close_rename = false;
    let mut save_rename = false;
    let mut rename_outcome = None;
    if let Some(rename) = app.rename.as_mut() {
        let title = match rename.target {
            RenameTarget::Item { .. } => "重命名条目",
            RenameTarget::Category { .. } => "重命名页面",
        };
        rename_outcome = ui.dialog(DIALOG_RENAME).title(title).children(|ui| {
            let mut cancel = false;
            let mut save = false;
            let mut error = rename.error.clone();
            ui.field("名称")
                .required()
                .when_some(error.take(), |f, e| f.error(e))
                .children(|ui| {
                    ui.text_input(&mut rename.name).autofocus();
                });
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button("取消").outline().clicked() {
                    cancel = true;
                }
                if ui.button("保存").primary().clicked() {
                    save = true;
                }
            });
            (cancel, save)
        });
    }
    if let Some((cancel, save)) = rename_outcome {
        if cancel {
            close_rename = true;
            app.rename = None;
        } else if save {
            save_rename = true;
        }
    }
    if save_rename && finish_rename(app) {
        close_rename = true;
    }
    if close_rename {
        ui.close_dialog(DIALOG_RENAME);
    }
    if app.rename.is_some() && ui.dialog_dismissed(DIALOG_RENAME) {
        app.rename = None;
    }

    let mut settings_close = false;
    let mut theme_changed = false;
    let mut background_changed = false;
    let mut top_changed = false;
    let settings_outcome = ui.dialog(DIALOG_SETTINGS).title("设置").children(|ui| {
        if ui
            .segmented(&mut app.prefs.theme)
            .small()
            .w_fill()
            .aria_label("主题")
            .children(|group| {
                group.item(ThemePref::System, "跟随系统");
                group.item(ThemePref::Light, "浅色");
                group.item(ThemePref::Dark, "深色");
            })
        {
            theme_changed = true;
        }
        if ui
            .switch(
                &mut app.store.settings.background_on_close,
                "关闭后留在托盘",
            )
            .changed()
        {
            background_changed = true;
        }
        if ui
            .switch(&mut app.store.settings.always_on_top, "窗口置顶")
            .changed()
        {
            top_changed = true;
        }
        ui.row()
            .w_fill()
            .justify_end()
            .children(|ui| ui.button("关闭").primary().clicked())
    });
    if settings_outcome == Some(true) {
        settings_close = true;
    }
    if theme_changed {
        app.applied_theme = None;
        app.save_prefs();
    }
    if top_changed {
        app.applied_always_on_top = None;
    }
    if background_changed || top_changed {
        app.save_store_quiet();
    }
    if settings_close {
        ui.close_dialog(DIALOG_SETTINGS);
    }

    let mut confirmed = false;
    if let Some(confirm) = &app.confirm {
        let (title, description) = match confirm {
            Confirm::Item { name, .. } => (
                String::from("删除条目？"),
                format!("「{name}」会从所有页面移除，磁盘上的文件不会删除。"),
            ),
            Confirm::Category { name, .. } => (
                String::from("删除页面？"),
                format!("「{name}」和它里面的条目会一并移除，磁盘上的文件不会删除。"),
            ),
        };
        confirmed = ui
            .alert_dialog(DIALOG_CONFIRM, title)
            .description(description)
            .confirm("删除")
            .danger()
            .confirmed();
    }
    if confirmed {
        match app.confirm.take() {
            Some(Confirm::Item { guid, name }) if app.store.remove_item(&guid) => {
                app.sources.borrow_mut().remove(&guid);
                app.fix_selection();
                app.persist_status(format!("已删除「{name}」"));
            }
            Some(Confirm::Category { index, name }) if app.store.remove_category(index) => {
                app.fix_selection();
                app.persist_status(format!("已删除页面「{name}」"));
            }
            _ => {}
        }
    } else if app.confirm.is_some() && !ui.is_dialog_open(DIALOG_CONFIRM) {
        app.confirm = None;
    }
}

/// 收下条目对话框的草稿；成功返回 `true`（关闭对话框）。校验失败把草稿留回去。
fn finish_edit(app: &mut Launcher) -> bool {
    let Some(edit) = app.edit.take() else {
        return true;
    };
    let path = edit.path.trim().to_string();
    if path.is_empty() {
        let mut retry = edit;
        retry.error = Some(String::from("请填写路径"));
        app.edit = Some(retry);
        return false;
    }
    let mut name = edit.name.trim().to_string();
    if name.is_empty() {
        name = store::default_title(&path);
    }
    if name.is_empty() {
        name = path.clone();
    }
    let args = edit.args.trim().to_string();
    let working_dir = edit.working_dir.trim().to_string();
    match &edit.target {
        EditTarget::Edit { guid } => {
            let guid = guid.clone();
            let Some(item) = app.store.apps.get_mut(&guid) else {
                app.status = String::from("这个条目已经不在了");
                return true;
            };
            if item.path != path {
                item.link.clear();
            }
            item.name = name.clone();
            item.path = path;
            item.args = args;
            item.working_dir = working_dir;
            item.run_as_admin = edit.run_as_admin;
            app.sources.borrow_mut().remove(&guid);
            app.persist_status(format!("已更新 {name}"));
        }
        EditTarget::New { section, slot } => {
            let section = *section;
            if section >= app.store.categories.len() {
                app.status = String::from("目标页面已经不在了");
                return true;
            }
            let item = AppItem {
                guid: store::new_guid(),
                name: name.clone(),
                path,
                icon: String::new(),
                runtime_ms: 0,
                args,
                working_dir,
                run_as_admin: edit.run_as_admin,
                link: String::new(),
            };
            let placed = match slot {
                Some(slot)
                    if *slot < app.store.slots_len(section)
                        && app.store.at(section, *slot).is_none() =>
                {
                    app.store.set_slot(section, *slot, item);
                    Some(CellRef {
                        section,
                        slot: *slot,
                    })
                }
                Some(slot) => {
                    let at = (*slot).min(app.store.slots_len(section));
                    if app.store.insert_item(section, at, item).is_some() {
                        Some(CellRef { section, slot: at })
                    } else {
                        None
                    }
                }
                None => {
                    let at = app.store.slots_len(section);
                    if app.store.insert_item(section, at, item).is_some() {
                        Some(CellRef { section, slot: at })
                    } else {
                        None
                    }
                }
            };
            if let Some(cell) = placed {
                app.sel = Some(cell);
                app.fix_selection();
                app.persist_status(format!("已添加 {name}"));
            } else {
                app.status = String::from("添加失败：目标位置不可用");
            }
        }
    }
    true
}

/// 收下改名草稿；成功返回 `true`（关闭对话框）。
fn finish_rename(app: &mut Launcher) -> bool {
    let Some(rename) = app.rename.take() else {
        return true;
    };
    let name = rename.name.trim().to_string();
    if name.is_empty() {
        let mut retry = rename;
        retry.error = Some(String::from("名称不能为空"));
        app.rename = Some(retry);
        return false;
    }
    match rename.target {
        RenameTarget::Item { guid } => {
            let Some(item) = app.store.apps.get_mut(&guid) else {
                app.status = String::from("这个条目已经不在了");
                return true;
            };
            item.name = name.clone();
            app.persist_status(format!("已重命名 {name}"));
        }
        RenameTarget::Category { index } => {
            if app.store.rename_category(index, &name) {
                app.persist_status(format!("已重命名页面「{name}」"));
            }
        }
    }
    true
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

fn top_bar(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors, actions: &mut Vec<Action>) -> Response {
    let mut add_files = false;
    let mut add_page = false;
    let mut query_changed = false;
    let mut mode_changed = false;
    let old_mode = app.mode;
    let mut search_response = None;
    ui.container(
        Style::row()
            .w_fill()
            .h(TOP_BAR_H)
            .px(16.0)
            .gap(12.0)
            .items_center()
            .justify_between()
            .bg(c.bg),
    )
    .children(|ui| {
        ui.row().gap(10.0).items_center().children(|ui| {
            let search_w = (app.win.0 * 0.34).clamp(180.0, 320.0);
            let response = ui
                .text_input(&mut app.query)
                .small()
                .w(search_w)
                .icon(IconName::Search)
                .placeholder("搜索")
                .clearable()
                .aria_label("搜索")
                .response();
            if response.changed() {
                query_changed = true;
            }
            search_response = Some(response);
            if !app.status.is_empty() {
                let status_w = (app.win.0 - search_w - 390.0).max(0.0);
                if status_w >= 60.0 {
                    ui.text(app.status.as_str())
                        .text_size(11.0)
                        .text_color(c.muted_fg)
                        .truncate()
                        .w(status_w);
                }
            }
        });
        ui.row().gap(8.0).items_center().children(|ui| {
            if ui
                .segmented(&mut app.mode)
                .small()
                .aria_label("布局")
                .children(|group| {
                    group.item(ViewMode::Paged, "分页");
                    group.item(ViewMode::Scroll, "卷轴");
                })
            {
                mode_changed = true;
            }
            ui.segmented(&mut app.sizes)
                .small()
                .aria_label("图标")
                .children(|group| {
                    group.item(IconSize::Small, "小");
                    group.item(IconSize::Medium, "中");
                    group.item(IconSize::Large, "大");
                });
            if ui
                .button("添加文件")
                .icon(IconName::FilePlus)
                .small()
                .ghost()
                .icon_only()
                .tooltip("添加文件")
                .clicked()
            {
                add_files = true;
            }
            if ui
                .button("新建页面")
                .icon(IconName::Plus)
                .small()
                .ghost()
                .icon_only()
                .tooltip("新建页面")
                .clicked()
            {
                add_page = true;
            }
            let gear = ui
                .button("设置")
                .icon(IconName::Settings)
                .small()
                .ghost()
                .icon_only()
                .tooltip("设置")
                .response();
            if gear.clicked() {
                ui.open_dialog(DIALOG_SETTINGS);
            }
        });
    });
    if query_changed {
        app.on_query_changed();
    }
    if mode_changed {
        app.on_mode_changed(old_mode);
    }
    if add_files {
        actions.push(Action::PickFiles);
    }
    if add_page {
        actions.push(Action::NewCategory);
    }
    search_response.expect("搜索输入框已声明")
}

fn page_menu(ui: &mut Ui<'_>, app: &Launcher, actions: &mut Vec<Action>, index: usize, name: &str) {
    if ui.menu_item("重命名…").clicked() {
        actions.push(Action::RenameCategory {
            index,
            name: name.to_string(),
        });
    }
    if ui.menu_item("复制页面").clicked() {
        actions.push(Action::DuplicateCategory { index });
    }
    ui.menu_separator();
    let removable = app.store.categories.len() > 1;
    if ui.menu_item("删除页面").disabled(!removable).clicked() {
        actions.push(Action::RequestDeleteCategory {
            index,
            name: name.to_string(),
        });
    }
}

fn paged(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors, actions: &mut Vec<Action>) {
    let names: Vec<String> = app
        .store
        .categories
        .iter()
        .map(|category| category.name.clone())
        .collect();
    let active = app.section.min(names.len().saturating_sub(1));
    let mut pick = None;
    let mut add_page = false;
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
            let button = if i == active {
                button.primary()
            } else {
                button
            };
            let response = button.response();
            if response.clicked() {
                pick = Some(i);
            }
            ui.context_menu(&response).children(|ui| {
                page_menu(ui, app, actions, i, name);
            });
        }
        if ui.button("+").small().clicked() {
            add_page = true;
        }
    });
    if let Some(index) = pick {
        app.section = index;
    }
    if add_page {
        actions.push(Action::NewCategory);
    }

    let grid = Grid::new(ui.available_width(), app.sizes);
    app.grid = grid;
    let section = app
        .section
        .min(app.store.categories.len().saturating_sub(1));
    let cells = app.all_cells(section);
    if cells.is_empty() {
        app.paged_offset = 0.0;
        app.frames.clear();
        app.frame_sections.clear();
        app.view_cells.clear();
        app.page_scroll = 0.0;
        let empty_store = app
            .store
            .categories
            .iter()
            .all(|category| category.slots.is_empty());
        let title = if empty_store {
            "还没有条目"
        } else {
            "这一页是空的"
        };
        ui.empty(title).icon(IconName::Folder);
        return;
    }
    let (_, resp) = ui.scroll().fill().children_with_response(|ui| {
        grid_cells(ui, c, app, &cells, &grid, 0.0, actions);
    });
    app.paged_offset = ui.scroll_offset(&resp);
    if app.page_scroll != 0.0 {
        if let Some(metrics) = ui.scroll_metrics(&resp) {
            let delta = app.page_scroll.signum() * metrics.viewport * 0.8;
            let target = (metrics.offset + delta).clamp(0.0, metrics.max_offset());
            ui.set_scroll_offset(&resp, target);
            app.paged_offset = target;
        }
        app.page_scroll = 0.0;
    }
    app.frames.clear();
    app.frame_sections.clear();
    app.view_cells = vec![cells];
}

fn scroll_view(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors, actions: &mut Vec<Action>) {
    let grid = Grid::new(ui.available_width(), app.sizes);
    app.grid = grid;
    let searching = app.searching();
    let terms = if searching {
        app.search_terms()
    } else {
        Vec::new()
    };

    let mut frames = Vec::new();
    let mut frame_sections = Vec::new();
    let mut view_cells = Vec::new();
    let mut top = PAD_TOP;
    for section in 0..app.store.categories.len() {
        let cells = if searching {
            app.matching_cells(section, &terms)
        } else {
            app.all_cells(section)
        };
        if searching && cells.is_empty() {
            continue;
        }
        let height = SECTION_HEAD_H + grid.height(cells.len());
        frames.push(Frame { top, height });
        frame_sections.push(section);
        view_cells.push(cells);
        top += height + SECTION_GAP;
    }
    let frame_count = frames.len();
    app.frames = frames.clone();
    app.frame_sections = frame_sections.clone();
    app.view_cells = view_cells.clone();
    let empty_store = app
        .store
        .categories
        .iter()
        .all(|category| category.slots.is_empty());
    if frame_count == 0 || (!searching && empty_store) {
        app.frames.clear();
        app.frame_sections.clear();
        app.view_cells.clear();
        app.offset = 0.0;
        app.scroll_top = false;
        app.page_scroll = 0.0;
        if searching {
            ui.empty("没有匹配").icon(IconName::Search);
        } else {
            ui.empty("还没有条目").icon(IconName::Folder);
        }
        return;
    }

    let win_h = app.win.1;
    let offset = app.offset;
    let (_, scroll_resp) = ui.scroll().fill().children_with_response(|ui| {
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
                        grid_cells(ui, c, app, &view_cells[index], &grid, 0.0, actions);
                    });
            }
        });
    });

    app.offset = ui.scroll_offset(&scroll_resp);
    let resetting = app.scroll_top;
    if resetting {
        app.scroll_top = false;
        app.offset = 0.0;
        ui.set_scroll_offset(&scroll_resp, 0.0);
    }
    if app.page_scroll != 0.0 {
        if let Some(metrics) = ui.scroll_metrics(&scroll_resp) {
            let delta = app.page_scroll.signum() * metrics.viewport * 0.8;
            let target = (metrics.offset + delta).clamp(0.0, metrics.max_offset());
            ui.set_scroll_offset(&scroll_resp, target);
            app.offset = target;
        }
        app.page_scroll = 0.0;
    }
    // 跳转的这一帧不改「当前节」：等下一帧布局把偏移应用了，滚动位置自然给出它。
    let jumping = resetting || app.pending_scroll.is_some();
    if let Some(index) = app.pending_scroll.take() {
        let display = if searching {
            frame_sections.iter().position(|&section| section == index)
        } else {
            Some(index)
        };
        if let Some(display) = display
            && let Some(frame) = frames.get(display)
        {
            app.section = frame_sections[display];
            ui.set_scroll_offset(&scroll_resp, (frame.top - PAD_TOP).max(0.0));
        }
    }
    if !jumping && !frames.is_empty() {
        // 滚动位置决定「当前节」：最后一节已经滚到内容区顶部的。
        let display = frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| frame.top - PAD_TOP <= app.offset + 1.0)
            .map(|(index, _)| index)
            .next_back()
            .unwrap_or(0);
        app.section = frame_sections[display];
    }

    // 吸顶页签画在滚动区之外，按窗口坐标定位，不跟着内容走。
    for (display, frame) in frames.iter().enumerate() {
        let screen = TOP_BAR_H + frame.top - app.offset;
        let bottom = screen + frame.height;
        if bottom <= TOP_BAR_H + 1.0 || screen >= win_h {
            continue;
        }
        let stick = sticky_y(screen, bottom, TOP_BAR_H);
        let stuck = stick > screen + 0.5;
        let section = frame_sections[display];
        let name = app.store.categories[section].name.clone();
        let shown = view_cells[display].len();
        let response = header(
            ui,
            c,
            HeaderView {
                title: &name,
                count: shown,
                index: display,
                total: frame_count,
                y: stick,
                stuck,
            },
        );
        if response.clicked() {
            app.section = section;
            ui.set_scroll_offset(&scroll_resp, (frame.top - PAD_TOP).max(0.0));
        }
        ui.context_menu(&response).children(|ui| {
            page_menu(ui, app, actions, section, &name);
        });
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
fn grid_cells(
    ui: &mut Ui<'_>,
    c: &Colors,
    app: &Launcher,
    cells: &[CellRef],
    grid: &Grid,
    top: f32,
    actions: &mut Vec<Action>,
) {
    let slots = cells.len();
    let height = grid.height(slots);
    let searching = app.searching();
    ui.container(Style::column().w_fill().h(height))
        .children(|ui| {
            for (index, cell) in cells.iter().copied().enumerate() {
                let rect = grid.cell_rect(index, top);
                let item = app.store.at(cell.section, cell.slot);
                let info = item.map(|item| (item.guid.clone(), item.name.clone()));
                let icon = item.and_then(|item| app.icon_of(item));
                let mark = app.drag_mark.filter(|mark| mark.cell == cell);
                let (_, response) = cell_view(
                    ui,
                    c,
                    CellDraw {
                        item,
                        icon: icon.as_ref(),
                        rect,
                        m: grid.m,
                        selected: app.sel == Some(cell),
                        hovered: app.hover == Some(cell),
                        file_over: app.file_over == Some(cell),
                        drag_mark: mark.map(|mark| mark.after),
                    },
                );

                // 按下拖走 = 换位（空白格也能拖），松在另一格 = 移过去；搜索时结果经过过滤，不拖。
                if !searching {
                    ui.drag_source(&response, move || DragCell {
                        section: cell.section,
                        slot: cell.slot,
                    });
                    let mut target = ui.drop_target::<DragCell>(&response);
                    let relative = target.pointer_relative();
                    if let Some(from) = target.drop() {
                        let after = relative.is_some_and(|(rx, _)| rx >= 0.5);
                        actions.push(Action::DropCell {
                            from,
                            to: cell,
                            after,
                        });
                    }
                }

                if response.clicked() {
                    actions.push(Action::Activate(cell));
                }

                match info {
                    Some((guid, name)) => {
                        ui.context_menu(&response).children(|ui| {
                            item_menu(ui, actions, cell, &guid, &name);
                        });
                    }
                    None => {
                        ui.context_menu(&response).children(|ui| {
                            blank_menu(ui, actions, cell);
                        });
                    }
                }
            }
        });
}

fn item_menu(ui: &mut Ui<'_>, actions: &mut Vec<Action>, cell: CellRef, guid: &str, name: &str) {
    if ui.menu_item("启动").clicked() {
        actions.push(Action::Launch(cell));
    }
    if ui.menu_item("编辑…").clicked() {
        actions.push(Action::OpenEdit {
            guid: guid.to_string(),
        });
    }
    if ui.menu_item("重命名…").clicked() {
        actions.push(Action::RenameItem {
            guid: guid.to_string(),
            name: name.to_string(),
        });
    }
    if ui.menu_item("复制").clicked() {
        actions.push(Action::DuplicateItem { cell });
    }
    if ui.menu_item("插入空白格").clicked() {
        actions.push(Action::InsertBlank { cell });
    }
    ui.menu_separator();
    if ui.menu_item("删除…").danger().clicked() {
        actions.push(Action::RequestDeleteItem {
            guid: guid.to_string(),
            name: name.to_string(),
        });
    }
}

fn blank_menu(ui: &mut Ui<'_>, actions: &mut Vec<Action>, cell: CellRef) {
    if ui.menu_item("在此添加…").clicked() {
        actions.push(Action::OpenCreate {
            section: cell.section,
            slot: Some(cell.slot),
        });
    }
    if ui.menu_item("插入空白格").clicked() {
        actions.push(Action::InsertBlank { cell });
    }
    if ui.menu_item("删除空白格").clicked() {
        actions.push(Action::DeleteBlank { cell });
    }
}

/// 画一格要的东西。
struct CellDraw<'a> {
    item: Option<&'a AppItem>,
    icon: Option<&'a Bitmap>,
    rect: Rect,
    m: Metrics,
    selected: bool,
    hovered: bool,
    file_over: bool,
    /// `Some(after)` 表示拖动会落在这格的左边或右边。
    drag_mark: Option<bool>,
}

/// 一格：图标（或占位）+ 最多两行名字。空白格只剩背景，照样能被选中、能被投放。
fn cell_view(ui: &mut Ui<'_>, c: &Colors, cell: CellDraw<'_>) -> ((), Response) {
    let CellDraw {
        item,
        icon,
        rect,
        m,
        selected,
        hovered,
        file_over,
        drag_mark,
    } = cell;
    let drop_target = file_over || drag_mark.is_some();
    let background = if drop_target {
        c.accent.alpha(0.16)
    } else if selected {
        c.accent.alpha(0.20)
    } else if hovered {
        c.muted
    } else {
        c.bg.alpha(0.0)
    };
    let mut style = Style::column()
        .absolute()
        .left(rect.x)
        .top(rect.y)
        .size(rect.w, rect.h)
        .items_center()
        .bg(background)
        .rounded(8.0);
    if drop_target {
        style = style.border(2.0, c.accent);
    }
    ui.container(style).children_with_response(|ui| {
        if let Some(after) = drag_mark {
            let x = if after { rect.w - 3.0 } else { 1.0 };
            ui.container(
                Style::column()
                    .absolute()
                    .left(x)
                    .top(6.0)
                    .w(2.0)
                    .h(rect.h - 12.0)
                    .bg(c.accent),
            );
        }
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
    })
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

struct HeaderView<'a> {
    title: &'a str,
    count: usize,
    index: usize,
    total: usize,
    y: f32,
    stuck: bool,
}

fn header(ui: &mut Ui<'_>, c: &Colors, view: HeaderView<'_>) -> Response {
    let HeaderView {
        title,
        count,
        index,
        total,
        y,
        stuck,
    } = view;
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
    let (_, response) = ui.container(style).children_with_response(|ui| {
        ui.row().gap(8.0).items_center().children(|ui| {
            ui.text(title).text_size(13.0).text_color(c.fg);
            ui.text(format_args!("{count}"))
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
    response
}

fn keys(app: &mut Launcher, ui: &mut Ui<'_>, search: Option<&Response>) {
    // 对话框里的按键归输入框与按钮管，别同时触发上层捷径。
    if ui.is_dialog_open(DIALOG_EDIT)
        || ui.is_dialog_open(DIALOG_RENAME)
        || ui.is_dialog_open(DIALOG_CONFIRM)
        || ui.is_dialog_open(DIALOG_SETTINGS)
    {
        return;
    }
    if ui.shortcut_pressed(Shortcut::parse("mod-l").expect("mod-l")) {
        app.toggle();
    }
    for n in 1..=9u8 {
        let key = Shortcut::parse(&n.to_string()).expect("digit");
        if ui.shortcut_pressed(key) {
            app.goto((n - 1) as usize);
        }
    }
    // Tab / Shift+Tab 切换页面（搜索时在命中的节之间切换），并吃掉键，避免 CPUI 挪焦点。
    if ui.take_key(Key::Tab) {
        let shift = ui.input().shift;
        app.tab_page(if shift { -1 } else { 1 });
    }
    if ui.key_pressed(Key::PageDown) {
        app.page_scroll += 1.0;
    }
    if ui.key_pressed(Key::PageUp) {
        app.page_scroll -= 1.0;
    }
    // 搜索框有焦点时，上下与回车拿去走结果，不让输入框吃掉。
    let search_focus = search.is_some_and(Response::focused);
    if search_focus && app.searching() {
        let keys = ui.input().keys.clone();
        if keys.contains(&Key::Down) {
            app.move_sel(0, 1);
        }
        if keys.contains(&Key::Up) {
            app.move_sel(0, -1);
        }
        if keys.contains(&Key::Enter) {
            app.launch();
        }
        return;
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
    use std::path::Path;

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
    fn layout_switch_changes_mode() {
        let mut h = harness();
        h.click(Role::RadioButton, "分页");
        assert_eq!(h.app.mode, ViewMode::Paged);
        h.click(Role::RadioButton, "卷轴");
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
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 1
            })
        );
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
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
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

    fn temp_base(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rust-launcher-app-{tag}-{}-{}",
            std::process::id(),
            store::new_guid()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn make_file(base: &Path, name: &str) -> PathBuf {
        let path = base.join(name);
        std::fs::write(&path, b"x").expect("写临时文件");
        path
    }

    fn launcher_at(base: &Path, persist: bool) -> Launcher {
        let mut launcher = Launcher::with_store(Store::open(base).store);
        launcher.persist = persist;
        launcher
    }

    fn cell_center(h: &Harness<Launcher>, section: usize, slot: usize) -> (f32, f32) {
        let rect = h
            .app
            .cell_window_rect(CellRef { section, slot })
            .expect("格子有矩形");
        (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
    }

    #[test]
    fn dropping_files_fills_a_blank_and_saves() {
        let base = temp_base("drop-blank");
        let mut launcher = launcher_at(&base, true);
        launcher.store.categories[0].slots = vec![None, None, None];
        let file = make_file(&base, "note.txt");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher);
        h.frame();
        let at = cell_center(&h, 0, 1);
        h.ctx.input.pointer = Some(at);
        h.ctx.input.dropped.push(file);
        h.frame();

        assert_eq!(h.app.store.slots_len(0), 3, "填空白格不改变槽位数");
        assert!(h.app.store.at(0, 0).is_none());
        let item = h.app.store.at(0, 1).expect("空白格被填上");
        assert_eq!(item.name, "note.txt");
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 1
            })
        );
        assert!(h.app.status.contains("已添加"), "{}", h.app.status);

        let reopened = Store::open(&base).store;
        assert_eq!(
            reopened.at(0, 1).map(|i| i.name.as_str()),
            Some("note.txt"),
            "落盘后能读回来"
        );
    }

    #[test]
    fn dropping_on_an_occupied_cell_inserts_by_half() {
        let base = temp_base("drop-occupied");
        let first = make_file(&base, "a");
        let second = make_file(&base, "b");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        let rect = h
            .app
            .cell_window_rect(CellRef {
                section: 0,
                slot: 0,
            })
            .expect("格子有矩形");
        let at = (rect.x + rect.w * 0.8, rect.y + rect.h / 2.0);
        h.ctx.input.pointer = Some(at);
        h.ctx.input.dropped.push(second);
        h.frame();

        assert_eq!(h.app.store.slots_len(0), 2);
        assert_eq!(h.app.store.at(0, 0).map(|i| i.name.as_str()), Some("a"));
        assert_eq!(h.app.store.at(0, 1).map(|i| i.name.as_str()), Some("b"));
    }

    #[test]
    fn dropping_past_the_grid_appends_to_the_section() {
        let base = temp_base("drop-append");
        let first = make_file(&base, "a");
        let second = make_file(&base, "b");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        let rect = h
            .app
            .cell_window_rect(CellRef {
                section: 0,
                slot: 0,
            })
            .expect("格子有矩形");
        let at = (rect.x + 10.0, rect.y + rect.h + 10.0);
        assert!(h.app.hit(at.0, at.1).is_none(), "落点在格子外");
        h.ctx.input.pointer = Some(at);
        h.ctx.input.dropped.push(second);
        h.frame();

        assert_eq!(h.app.store.slots_len(0), 2);
        assert_eq!(h.app.store.at(0, 1).map(|i| i.name.as_str()), Some("b"));
    }

    #[test]
    fn dragging_a_cell_reorders_it() {
        let base = temp_base("drag-reorder");
        let files: Vec<PathBuf> = ["a", "b", "c"]
            .iter()
            .map(|name| make_file(&base, name))
            .collect();
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &files);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        let from = cell_center(&h, 0, 0);
        let rect = h
            .app
            .cell_window_rect(CellRef {
                section: 0,
                slot: 2,
            })
            .expect("格子有矩形");
        let to = (rect.x + rect.w * 0.8, rect.y + rect.h / 2.0);
        h.drag_at(from, to);

        let names: Vec<_> = (0..3)
            .map(|slot| h.app.store.at(0, slot).map(|i| i.name.clone()))
            .collect();
        assert_eq!(
            names,
            vec![Some("b".into()), Some("c".into()), Some("a".into())]
        );
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 2
            })
        );
        assert!(h.app.status.contains("已移动"), "{}", h.app.status);
    }

    #[test]
    fn context_menu_renames_an_item() {
        let base = temp_base("rename-item");
        let first = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "重命名…");
        assert!(h.app.rename.is_some(), "改名框打开了");
        h.click(Role::TextInput, "名称");
        h.shortcut(Shortcut::command('a'));
        h.type_text("Alpha");
        h.click(Role::Button, "保存");

        assert_eq!(h.app.store.at(0, 0).map(|i| i.name.as_str()), Some("Alpha"));
        assert!(h.app.rename.is_none(), "保存后对话框关掉");
        assert!(h.app.status.contains("已重命名"), "{}", h.app.status);
    }

    #[test]
    fn context_menu_edits_an_item() {
        let base = temp_base("edit-item");
        let first = make_file(&base, "a");
        let second = make_file(&base, "b.exe");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "编辑…");
        h.click(Role::TextInput, "路径");
        h.shortcut(Shortcut::command('a'));
        h.type_text(&second.to_string_lossy());
        h.click(Role::Button, "保存");

        let item = h.app.store.at(0, 0).expect("条目还在");
        assert_eq!(item.path, second.to_string_lossy());
        assert_eq!(item.name, "a", "名字没改就保持原样");
    }

    #[test]
    fn context_menu_deletes_an_item_after_confirmation() {
        let base = temp_base("delete-item");
        let first = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "删除…");
        assert!(h.app.confirm.is_some(), "先弹确认框");
        h.click(Role::Button, "删除");

        assert_eq!(h.app.store.slots_len(0), 0);
        assert_eq!(h.app.store.apps.len(), 0);
        assert!(h.app.confirm.is_none());
    }

    #[test]
    fn blank_cell_menu_creates_an_item() {
        let base = temp_base("create-item");
        let mut launcher = launcher_at(&base, false);
        launcher.store.categories[0].slots = vec![None];
        let file = make_file(&base, "tool.exe");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher);
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "在此添加…");
        h.click(Role::TextInput, "路径");
        h.type_text(&file.to_string_lossy());
        h.click(Role::Button, "保存");

        assert_eq!(h.app.store.slots_len(0), 1);
        let item = h.app.store.at(0, 0).expect("新条目落在空白格");
        assert_eq!(item.name, "tool");
        assert_eq!(item.path, file.to_string_lossy());
    }

    #[test]
    fn top_bar_adds_a_page_and_the_tab_menu_renames_and_removes_it() {
        let base = temp_base("pages");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "新建页面");
        assert_eq!(h.app.store.categories.len(), 2);
        assert_eq!(h.app.section, 1);
        assert_eq!(h.app.store.categories[1].name, "新页面");
        h.click(Role::RadioButton, "分页");
        h.secondary_click(Role::Button, "新页面");
        h.click(Role::MenuItem, "重命名…");
        h.click(Role::TextInput, "名称");
        h.shortcut(Shortcut::command('a'));
        h.type_text("Work");
        h.click(Role::Button, "保存");
        assert_eq!(h.app.store.categories[1].name, "Work");

        h.click(Role::Button, "新建页面");
        assert_eq!(h.app.store.categories[2].name, "新页面", "新页面不带序号");

        h.secondary_click(Role::Button, "Work");
        h.click(Role::MenuItem, "删除页面");
        assert_eq!(
            h.app.store.categories.len(),
            2,
            "空页面直接删掉，不留确认框"
        );
        assert!(h.app.confirm.is_none());
    }

    #[test]
    fn tab_cycles_pages_and_page_keys_scroll() {
        let mut h = harness();
        h.frame();
        h.key(Key::Tab);
        assert_eq!(h.app.section, 1, "Tab 切到下一节");
        h.hold_shift(true);
        h.key(Key::Tab);
        h.hold_shift(false);
        assert_eq!(h.app.section, 0, "Shift+Tab 切回上一节");

        h.key(Key::PageDown);
        h.frame();
        assert!(h.app.offset > 0.0, "PageDown 向下翻一屏");
        h.key(Key::PageUp);
        h.frame();
        assert_eq!(h.app.offset, 0.0, "PageUp 回到顶部");
    }

    #[test]
    fn settings_dialog_switches_theme_and_toggles() {
        let base = temp_base("settings");
        let mut light = cpui::Theme::light();
        light.motion = 0.0;
        let mut dark = cpui::Theme::dark();
        dark.motion = 0.0;
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.ctx.set_themes(light, dark);
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::RadioButton, "深色");
        assert_eq!(h.app.prefs.theme, ThemePref::Dark);
        h.frame();
        assert!(h.ctx.theme().is_dark(), "切到深色主题");
        assert_eq!(Prefs::load(&base).theme, ThemePref::Dark, "主题落盘");

        h.click(Role::Switch, "关闭后留在托盘");
        assert!(!h.app.store.settings.background_on_close);
        let reopened = Store::open(&base).store;
        assert!(!reopened.settings.background_on_close, "设置写回数据文件");

        h.click(Role::Switch, "窗口置顶");
        assert!(h.app.store.settings.always_on_top);
        h.click(Role::Button, "关闭");
        h.frame();
        assert!(h.find(Role::RadioButton, "深色").is_none(), "对话框已关闭");
    }

    #[test]
    fn close_requested_hides_for_tray_or_lets_the_window_close() {
        let base = temp_base("close");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        h.app.background_ready = true;
        h.app.waker = Some(Waker::new(|| {}));
        assert!(
            !h.app.close_requested(Window::MAIN),
            "留在托盘时不关窗，先隐藏"
        );
        assert!(h.app.hide_requested);
        assert!(Prefs::path(&base).exists(), "关窗前保存偏好");

        h.app.hide_requested = false;
        h.app.store.settings.background_on_close = false;
        assert!(
            h.app.close_requested(Window::MAIN),
            "关掉托盘设置后正常退出"
        );
    }

    #[test]
    fn window_size_is_remembered_in_prefs() {
        let base = temp_base("window");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.resize(1040, 720);
        assert_eq!(h.app.prefs.window.width, 1040.0);
        assert_eq!(h.app.prefs.window.height, 720.0);
    }

    #[test]
    fn empty_data_shows_empty_state_and_search_no_match() {
        let base = temp_base("empty");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        assert!(h.find(Role::Label, "还没有条目").is_some());
        h.click(Role::TextInput, "搜索");
        h.type_text("nope");
        assert!(h.find(Role::Label, "没有匹配").is_some());
    }

    fn search_store() -> Store {
        let mut store = Store::empty(Path::new("."));
        store.categories.clear();
        let pages: [(&str, &[(&str, &str)]); 2] = [
            ("第一页", &[("Alpha", ""), ("Beta", "C:\\Tools\\Notes.txt")]),
            ("第二页", &[("Gamma", ""), ("Alphabet", "")]),
        ];
        for (page, items) in pages {
            let mut slots = Vec::new();
            for (name, path) in items {
                let guid = store::new_guid();
                store.apps.insert(
                    guid.clone(),
                    AppItem {
                        guid: guid.clone(),
                        name: (*name).to_string(),
                        path: (*path).to_string(),
                        ..AppItem::default()
                    },
                );
                slots.push(Some(guid));
            }
            store.categories.push(Category {
                guid: store::new_guid(),
                name: page.to_string(),
                slots,
            });
        }
        store
    }

    #[test]
    fn search_filters_items_in_scroll_sections_and_matches_path() {
        let mut h = Harness::with(
            Setup::new().size(920, 640),
            Launcher::with_store(search_store()),
        );
        h.frame();
        h.click(Role::TextInput, "搜索");
        h.type_text("alpha");
        assert!(h.app.searching());
        assert_eq!(h.app.frames.len(), 2, "两节都有命中");
        assert_eq!(
            h.app.view_cells[0],
            vec![CellRef {
                section: 0,
                slot: 0
            }]
        );
        assert_eq!(
            h.app.view_cells[1],
            vec![CellRef {
                section: 1,
                slot: 1
            }]
        );
        assert_eq!(h.app.store.apps.len(), 4, "搜索不改数据");

        // 点结果走原来的格子交互。
        let cell = CellRef {
            section: 0,
            slot: 0,
        };
        let rect = h.app.cell_window_rect(cell).expect("结果有矩形");
        h.click_at((rect.x + 10.0, rect.y + 10.0));
        assert_eq!(h.app.sel, Some(cell));

        // 路径也参与匹配，且大小写不敏感。
        h.click(Role::TextInput, "搜索");
        h.shortcut(Shortcut::command('a'));
        h.type_text("notes");
        assert_eq!(h.app.frames.len(), 1);
        assert_eq!(
            h.app.view_cells[0],
            vec![CellRef {
                section: 0,
                slot: 1
            }]
        );
    }

    #[test]
    fn search_arrow_keys_walk_results_and_enter_launches() {
        let mut h = Harness::with(
            Setup::new().size(920, 640),
            Launcher::with_store(search_store()),
        );
        h.frame();
        h.click(Role::TextInput, "搜索");
        h.type_text("alpha");
        h.key(Key::Down);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
        h.key(Key::Down);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 1,
                slot: 1
            }),
            "向下越过节边界到下一节命中"
        );
        h.key(Key::Enter);
        assert!(h.app.status.contains("没有路径"), "{}", h.app.status);
    }

    #[test]
    fn search_uses_scroll_layout_even_in_paged_mode_and_clears_back() {
        let mut h = Harness::with(
            Setup::new().size(920, 640),
            Launcher::with_store(search_store()),
        );
        h.frame();
        h.click(Role::RadioButton, "分页");
        assert_eq!(h.app.mode, ViewMode::Paged);
        h.click(Role::TextInput, "搜索");
        h.type_text("beta");
        assert!(h.app.searching());
        assert_eq!(h.app.content_top, TOP_BAR_H, "搜索时按卷轴布局排");
        assert_eq!(h.app.frames.len(), 1);

        h.type_text("x");
        assert!(h.app.frames.is_empty(), "没有命中时不画节");
        h.shortcut(Shortcut::command('a'));
        h.key(Key::Backspace);
        assert!(!h.app.searching());
        h.frame();
        assert_eq!(
            h.app.content_top,
            TOP_BAR_H + TABS_H,
            "清空搜索回到分页布局"
        );
        assert!(h.app.frames.is_empty(), "分页布局没有卷轴 frames");
        assert_eq!(h.app.view_cells.len(), 1);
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
        h.click(Role::RadioButton, "分页");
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
