//! 应用状态、两种布局与输入。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpui::accesskit::Role;
use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{
    Align, App, AppControl, Bitmap, Color, FileDialog, IconName, IconSource, Key, Rect, Response,
    Shortcut, Side, Style, Ui, Waker, Window,
};
use cpui_desktop::TrayEvent;

use crate::desktop::{self, DesktopState};
use crate::grid::{
    CELL_GAP, Grid, IconSize, Metrics, PAD_BOTTOM, PAD_TOP, SECTION_GAP, SECTION_HEAD_H, TABS_H,
    TOP_BAR_H,
};
use crate::icons::Icons;
use crate::launch;
use crate::platform;
use crate::prefs::{LayoutPref, Prefs, ThemePref};
use crate::store::{self, AppItem, Store};

const DIALOG_EDIT: &str = "item-edit";
const DIALOG_RENAME: &str = "rename";
const DIALOG_CONFIRM: &str = "confirm-remove";
const DIALOG_ADD_FILES: &str = "add-files";
const DIALOG_ICON: &str = "pick-icon";
const DIALOG_SETTINGS: &str = "settings";
const DIALOG_FOLDER: &str = "folder-panel";
/// 全局热键的显示文本（注册值见 `desktop::HOTKEY`）。
pub const HOTKEY_LABEL: &str = "Ctrl+Shift+Space";
/// 窗口位置/大小变动后的落盘延迟。
const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(700);

/// 数据里的特殊 Shell 位置：回收站、此电脑等，`path` 直接用解析名。
const SHELL_LOCATIONS: [(&str, &str); 8] = [
    ("回收站", "::{645FF040-5081-101B-9F08-00AA002F954E}"),
    ("此电脑", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
    ("控制面板", "::{26EE0668-A00A-44D7-9371-BEB064C98683}"),
    ("个人文件夹", "shell:Profile"),
    ("桌面", "shell:Desktop"),
    ("下载", "shell:Downloads"),
    ("文档", "shell:Personal"),
    ("启动", "shell:Startup"),
];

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

    fn from_pref(pref: LayoutPref) -> ViewMode {
        match pref {
            LayoutPref::Paged => ViewMode::Paged,
            LayoutPref::Scroll => ViewMode::Scroll,
        }
    }

    fn pref(self) -> LayoutPref {
        match self {
            ViewMode::Paged => LayoutPref::Paged,
            ViewMode::Scroll => LayoutPref::Scroll,
        }
    }
}

/// 设置面板的分类，对应左侧导航。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum SettingsPage {
    #[default]
    Appearance,
    Behavior,
    Data,
    About,
}

/// 页面拖动：页签与节标题都能拖，松手按目标页重排或复制。
#[derive(Clone, Copy, Debug)]
struct PageDrag {
    index: usize,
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
    /// 页面拖动：把 `from` 排到 `to` 前面/后面（Ctrl 按住时复制）。
    MovePage {
        from: usize,
        to: usize,
        after: bool,
        copy: bool,
    },
    /// 条目右键的原生 Shell 能力。
    RevealInFolder {
        path: String,
    },
    SystemMenu {
        path: String,
    },
    ShowProperties {
        path: String,
    },
    OpenFolderPanel {
        guid: String,
    },
    UpdateIcon {
        guid: String,
    },
    AddLocation {
        section: usize,
        slot: Option<usize>,
        name: &'static str,
        path: &'static str,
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
    icon: String,
    icon_index: String,
    run_as_admin: bool,
    error: Option<String>,
}

/// 文件夹面板里的一项。
#[derive(Clone, Debug)]
struct FolderEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

/// 文件夹条目单击展开的面板：按需读目录（后台线程），子项可直接启动。
struct FolderPanel {
    title: String,
    path: PathBuf,
    entries: Vec<FolderEntry>,
    error: Option<String>,
    loading: bool,
    rx: Option<Receiver<Result<Vec<FolderEntry>, String>>>,
}

/// 后台线程回传的结果；`ui()` 开头收下，再改状态/报错。
type AsyncResult = Result<String, String>;

enum AsyncMessage {
    Status(AsyncResult),
    /// 批量更新图标的结果：`(条目 GUID, 新的 cached-icons 路径)`。
    Icons(Vec<(String, String)>),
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
    /// 设置面板当前分类。
    settings_page: SettingsPage,
    /// 文件夹条目展开的面板；`None` 表示未打开。
    folder: Option<FolderPanel>,
    /// 后台 Shell 动作的结果；`ui()` 开头收下。
    async_results: Arc<Mutex<Vec<AsyncMessage>>>,
    /// 窗口位置/大小变动后的首次脏标记时间，用去抖落盘。
    window_dirty_since: Option<Duration>,
    /// 启动成功后按 `auto_hide` 最小化窗口（在 `update` 里执行）。
    hide_after_launch: bool,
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
        launcher.apply_prefs_shape();
        launcher.prefetch = true;
        launcher.persist = true;
        launcher
    }

    /// 接上桌面集成（`main` 在单实例与热键就绪后调用）；`--demo` 也走这里但不写盘。
    pub fn attach_desktop(&mut self, prefs: Prefs, desktop: DesktopState) {
        self.prefs = prefs;
        self.desktop = desktop;
        self.apply_prefs_shape();
    }

    /// 把偏好的布局与图标档位套到当前状态上。
    fn apply_prefs_shape(&mut self) {
        self.mode = ViewMode::from_pref(self.prefs.layout);
        self.sizes = self.prefs.icon_size;
        self.grid = Grid::new(900.0, self.sizes);
        self.update_content_top();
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
            settings_page: SettingsPage::default(),
            folder: None,
            async_results: Arc::new(Mutex::new(Vec::new())),
            window_dirty_since: None,
            hide_after_launch: false,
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

    /// 每帧把窗口的位置/大小/最大化收进偏好；变了先记脏，去抖后再落盘。
    fn remember_window(&mut self, ui: &Ui, now: Duration) {
        let old = self.prefs.window.clone();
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
        if self.prefs.window != old {
            if self.window_dirty_since.is_none() {
                self.window_dirty_since = Some(now);
            }
        } else if self
            .window_dirty_since
            .is_some_and(|since| now >= since + WINDOW_SAVE_DEBOUNCE)
        {
            self.window_dirty_since = None;
            self.save_prefs();
        }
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
            let hit = terms.iter().all(|term| {
                contains_query(&item.name, term)
                    || (self.prefs.search.path && contains_query(&item.path, term))
                    || (self.prefs.search.args && contains_query(&item.args, term))
            });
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

    /// 启动选中的那一格；文件夹条目改为展开文件夹面板。
    fn launch(&mut self) {
        let Some(cell) = self.sel else {
            return;
        };
        let Some(item) = self.item_at(cell) else {
            self.status = String::from("这一格是空的，没有可启动的条目");
            return;
        };
        let name = item.name.clone();
        let guid = item.guid.clone();
        if folder_path_of(&self.store, item).is_some() && !item.run_as_admin {
            self.open_folder_panel(&guid);
            return;
        }
        match launch::start(&self.store, item) {
            Ok(()) => {
                self.status = format!("已启动 {name}");
                if self.store.settings.auto_hide {
                    self.hide_after_launch = true;
                }
            }
            Err(reason) => self.report_error(format!("{name} 启动不了：{reason}")),
        }
    }

    /// 展开文件夹面板：`prefetch` 为真时后台读目录，测试/演示同步读。
    fn open_folder_panel(&mut self, guid: &str) {
        let Some(item) = self.store.item(guid) else {
            return;
        };
        let Some(path) = folder_path_of(&self.store, item) else {
            self.status = String::from("这条目不是文件夹");
            return;
        };
        let title = item.name.clone();
        let mut panel = FolderPanel {
            title,
            path: path.clone(),
            entries: Vec::new(),
            error: None,
            loading: true,
            rx: None,
        };
        if self.prefetch {
            let waker = self.waker.clone();
            let (tx, rx) = channel();
            let read_path = path.clone();
            let spawned = std::thread::Builder::new()
                .name(String::from("folder-read"))
                .spawn(move || {
                    let result = read_folder_entries(&read_path);
                    let _ = tx.send(result);
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                });
            if spawned.is_ok() {
                panel.rx = Some(rx);
            } else {
                panel.loading = false;
                panel.error = Some(String::from("起不了读目录线程"));
            }
        } else {
            match read_folder_entries(&path) {
                Ok(entries) => {
                    panel.entries = entries;
                    panel.loading = false;
                }
                Err(reason) => {
                    panel.loading = false;
                    panel.error = Some(reason);
                }
            }
        }
        self.folder = Some(panel);
    }

    /// 收下后台读目录的结果。
    fn poll_folder(&mut self) {
        let Some(panel) = self.folder.as_mut() else {
            return;
        };
        let Some(rx) = panel.rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(entries)) => {
                panel.entries = entries;
                panel.loading = false;
                panel.rx = None;
            }
            Ok(Err(reason)) => {
                panel.error = Some(reason);
                panel.loading = false;
                panel.rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                panel.loading = false;
                panel.rx = None;
            }
        }
    }

    /// 后台执行一个可能阻塞的 Shell 动作；结果回到 `async_results`。
    fn run_async(&self, ui: &Ui, work: impl FnOnce() -> AsyncResult + Send + 'static) {
        let results = Arc::clone(&self.async_results);
        let waker = ui.waker();
        let _ = std::thread::Builder::new()
            .name(String::from("shell-action"))
            .spawn(move || {
                let result = work();
                if let Ok(mut list) = results.lock() {
                    list.push(AsyncMessage::Status(result));
                }
                waker.wake();
            });
    }

    /// 后台批量重抽图标（会读磁盘/调 shell，不占界面帧）；结果回来后再改 store。
    fn run_async_icons(&self, ui: &Ui, items: Vec<(String, PathBuf)>) {
        let results = Arc::clone(&self.async_results);
        let waker = ui.waker();
        let base = self.store.base.clone();
        let _ = std::thread::Builder::new()
            .name(String::from("icons-refresh"))
            .spawn(move || {
                let mut updated = Vec::new();
                for (guid, source) in items {
                    if let Ok(stored) = crate::icons::export_cached_icon(&base, &source) {
                        updated.push((guid, stored));
                    }
                }
                if let Ok(mut list) = results.lock() {
                    list.push(AsyncMessage::Icons(updated));
                }
                waker.wake();
            });
    }

    /// 当前窗口的 HWND（Windows 给原生属性页/菜单当 parent）。
    fn owner_hwnd(ui: &Ui) -> isize {
        match ui.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        }
    }

    /// 条目的真实文件路径（给「打开所在文件夹 / 属性 / 系统菜单」用）；
    /// URL、打包应用等没有文件的条目返回 `None`。
    fn shell_path(&self, item: &AppItem) -> Option<String> {
        if item.path.trim().is_empty() {
            return None;
        }
        if store::is_shell_target(&item.path) {
            let lower = item.path.to_ascii_lowercase();
            return (item.path.starts_with("::") || lower.starts_with("shell:"))
                .then(|| item.path.clone());
        }
        if !item.link.is_empty() {
            let link = self.store.resolve(&item.link);
            if link.exists() {
                return Some(link.to_string_lossy().into_owned());
            }
        }
        let path = self.store.resolve(&item.path);
        (!path.as_os_str().is_empty()).then(|| path.to_string_lossy().into_owned())
    }

    /// 新建/编辑对话框里选择的图标文件结果。
    fn accept_icon_file(&mut self, path: PathBuf) {
        if let Some(edit) = self.edit.as_mut() {
            edit.icon = path.to_string_lossy().into_owned();
            edit.icon_index = String::from("0");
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
        if std::mem::take(&mut self.hide_after_launch) {
            app.minimize_window(Window::MAIN);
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
        let now = ui.elapsed();
        self.poll_folder();
        let inbox: Vec<AsyncMessage> = self
            .async_results
            .lock()
            .map(|mut list| std::mem::take(&mut *list))
            .unwrap_or_default();
        for message in inbox {
            match message {
                AsyncMessage::Status(Ok(status)) => self.status = status,
                AsyncMessage::Status(Err(reason)) => self.report_error(reason),
                AsyncMessage::Icons(updated) => {
                    let count = updated.len();
                    for (guid, stored) in updated {
                        let old = self
                            .store
                            .apps
                            .get_mut(&guid)
                            .map(|item| std::mem::replace(&mut item.icon, stored));
                        if let Some(old) = old {
                            if !old.is_empty() && !store::is_shell_target(&old) {
                                self.icons.forget(&self.store.resolve(&old));
                            }
                            self.sources.borrow_mut().remove(&guid);
                        }
                    }
                    self.persist_status(format!("已更新 {count} 个图标"));
                }
            }
        }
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
        if let Some(paths) = ui.file_dialog_result(DIALOG_ICON).map(<[PathBuf]>::to_vec)
            && let Some(path) = paths.into_iter().next()
        {
            self.accept_icon_file(path);
        }
        let dropped = ui.dropped_files().to_vec();
        if !dropped.is_empty() {
            let pointer = ui.input().pointer;
            self.add_dropped_files(dropped, pointer);
        }

        self.fix_selection();
        self.win = ui.window_size();
        self.remember_window(ui, now);
        if let Some(since) = self.window_dirty_since {
            let due = since + WINDOW_SAVE_DEBOUNCE;
            if now >= due {
                self.window_dirty_since = None;
                self.save_prefs();
            } else {
                ui.request_repaint_after(due - now);
            }
        }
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
        folder_panel(self, ui);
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
        } else if let Some(drag) = ui.drag_payload::<PageDrag>().copied() {
            let label = self
                .store
                .categories
                .get(drag.index)
                .map(|category| category.name.clone())
                .unwrap_or_default();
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
                            icon: item.icon.clone(),
                            icon_index: String::from("0"),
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
                        icon: String::new(),
                        icon_index: String::from("0"),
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
                Action::MovePage {
                    from,
                    to,
                    after,
                    copy,
                } => self.move_page(from, to, after, copy),
                Action::RevealInFolder { path } => {
                    let target = path.clone();
                    self.run_async(ui, move || {
                        platform::open_containing(&target, 0)
                            .map(|()| String::from("已打开所在文件夹"))
                    });
                }
                Action::SystemMenu { path } => {
                    let owner = Self::owner_hwnd(ui);
                    let target = path.clone();
                    self.run_async(ui, move || {
                        platform::show_system_menu(&target, owner)
                            .map(|()| String::from("已打开系统右键菜单"))
                    });
                }
                Action::ShowProperties { path } => {
                    let owner = Self::owner_hwnd(ui);
                    let target = path.clone();
                    self.run_async(ui, move || {
                        platform::show_properties(&target, owner)
                            .map(|()| String::from("已打开属性"))
                    });
                }
                Action::OpenFolderPanel { guid } => self.open_folder_panel(&guid),
                Action::UpdateIcon { guid } => self.update_icon(&guid),
                Action::AddLocation {
                    section,
                    slot,
                    name,
                    path,
                } => {
                    let at = match slot {
                        Some(slot)
                            if self.store.at(section, slot).is_none()
                                && slot < self.store.slots_len(section) =>
                        {
                            // 空白格：直接占用那一格。
                            if self
                                .store
                                .categories
                                .get(section)
                                .and_then(|c| c.slots.get(slot))
                                .is_some()
                            {
                                let item = AppItem {
                                    guid: store::new_guid(),
                                    name: name.to_string(),
                                    path: path.to_string(),
                                    ..AppItem::default()
                                };
                                self.store.set_slot(section, slot, item);
                                self.sel = Some(CellRef { section, slot });
                                self.persist_status(format!("已添加 {name}"));
                                continue;
                            }
                            slot
                        }
                        Some(slot) => slot.min(self.store.slots_len(section)),
                        None => self.store.slots_len(section),
                    };
                    if self.store.add_location(section, at, name, path).is_some() {
                        self.sel = Some(CellRef { section, slot: at });
                        self.fix_selection();
                        self.persist_status(format!("已添加 {name}"));
                    }
                }
            }
        }
    }

    /// 页面拖动：重排，或在 Ctrl 按住时把源页面复制一份插到目标位置。
    fn move_page(&mut self, from: usize, to: usize, after: bool, copy: bool) {
        let len = self.store.categories.len();
        if from >= len || to >= len || (from == to && !copy) {
            return;
        }
        let mut insert_at = (to + usize::from(after)).min(len);
        if copy {
            let Some(new_index) = self.store.duplicate_category(from) else {
                return;
            };
            let category = self.store.categories.remove(new_index);
            let at = insert_at.min(self.store.categories.len());
            self.store.categories.insert(at, category);
            let name = self.store.categories[at].name.clone();
            self.section = at;
            self.fix_selection();
            self.persist_status(format!("已复制页面「{name}」"));
            return;
        }
        let category = self.store.categories.remove(from);
        if from < insert_at {
            insert_at -= 1;
        }
        let at = insert_at.min(self.store.categories.len());
        self.store.categories.insert(at, category);
        self.section = at;
        self.fix_selection();
        self.persist_status(String::from("已调整页面顺序"));
    }

    fn update_icon(&mut self, guid: &str) {
        let Some(item) = self.store.item(guid).cloned() else {
            return;
        };
        if item.icon.contains("custom-icons") {
            self.status = String::from("这是用户指定的图标，无需更新");
            return;
        }
        // 与 mygo 同序：快捷方式本身优先（Explorer 画的带角标图标），其次目标/路径。
        let source = if !item.link.is_empty() {
            let link = self.store.resolve(&item.link);
            link.exists().then_some(link)
        } else {
            None
        }
        .or_else(|| (!item.path.trim().is_empty()).then(|| self.store.resolve(&item.path)));
        let Some(source) = source else {
            self.report_error(String::from("这个条目没有可取图标的来源"));
            return;
        };
        let base = self.store.base.clone();
        match crate::icons::export_cached_icon(&base, &source) {
            Ok(stored) => {
                if !item.icon.is_empty() && !store::is_shell_target(&item.icon) {
                    self.icons.forget(&self.store.resolve(&item.icon));
                }
                self.icons.forget(&self.store.resolve(&stored));
                if let Some(slot) = self.store.apps.get_mut(guid) {
                    slot.icon = stored;
                }
                self.sources.borrow_mut().remove(guid);
                self.persist_status(String::from("已更新图标"));
            }
            Err(reason) => self.report_error(format!("更新图标失败：{reason}")),
        }
    }

    fn update_all_icons(&mut self, ui: &Ui) {
        let mut items = Vec::new();
        for (guid, item) in &self.store.apps {
            if item.icon.contains("custom-icons") {
                continue;
            }
            let source = if !item.link.is_empty() {
                let link = self.store.resolve(&item.link);
                link.exists().then_some(link)
            } else {
                None
            }
            .or_else(|| (!item.path.trim().is_empty()).then(|| self.store.resolve(&item.path)));
            if let Some(source) = source {
                items.push((guid.clone(), source));
            }
        }
        if items.is_empty() {
            self.status = String::from("没有可更新的图标");
            return;
        }
        self.run_async_icons(ui, items);
    }
}

/// 文件夹条目解析成真实目录；不是目录返回 `None`。
fn folder_path_of(store: &Store, item: &AppItem) -> Option<PathBuf> {
    let raw = if !item.path.trim().is_empty() {
        if store::is_shell_target(&item.path) {
            return None;
        }
        item.path.clone()
    } else if !item.working_dir.trim().is_empty() {
        item.working_dir.clone()
    } else {
        return None;
    };
    let path = store.resolve(&raw);
    path.is_dir().then_some(path)
}

/// 读文件夹面板的一层子项：目录在前，名字不区分大小写排序，最多 500 项。
fn read_folder_entries(path: &Path) -> Result<Vec<FolderEntry>, String> {
    let reader = std::fs::read_dir(path).map_err(|e| format!("读不出文件夹：{e}"))?;
    let mut entries = Vec::new();
    for entry in reader.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("thumbs.db") {
            continue;
        }
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        entries.push(FolderEntry {
            name,
            path: entry.path(),
            is_dir,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries.truncate(500);
    Ok(entries)
}

/// 文件夹面板：右侧浮层，按需列出子项，点击直接启动。
fn folder_panel(app: &mut Launcher, ui: &mut Ui<'_>) {
    if app.folder.is_none() {
        return;
    }
    if !ui.is_dialog_open(DIALOG_FOLDER) {
        ui.open_dialog(DIALOG_FOLDER);
    }
    let mut panel = app.folder.take().expect("文件夹面板存在");
    let icons: Vec<Option<Bitmap>> = panel
        .entries
        .iter()
        .map(|entry| app.icons.get(&entry.path))
        .collect();
    let mut open_path: Option<PathBuf> = None;
    let mut open_dir: Option<PathBuf> = None;
    let mut refresh = false;
    let mut close = false;
    let title = format!("文件夹 · {}", panel.title);
    let path_text = panel.path.to_string_lossy().into_owned();
    let shown = ui
        .sheet(DIALOG_FOLDER)
        .title(title)
        .side(Side::Right)
        .size(420.0)
        .children(|ui| {
            ui.text(path_text.as_str()).text_sm().muted().truncate();
            ui.row().w_fill().gap(8.0).children(|ui| {
                if ui.button("在资源管理器中打开").outline().small().clicked() {
                    open_dir = Some(panel.path.clone());
                }
                if ui.button("刷新").outline().small().clicked() {
                    refresh = true;
                }
            });
            if panel.loading {
                ui.row().gap(8.0).items_center().children(|ui| {
                    ui.spinner();
                    ui.text("正在读取…").muted();
                });
            } else if let Some(error) = panel.error.as_deref() {
                ui.alert(error).danger();
            } else if panel.entries.is_empty() {
                ui.empty("空文件夹").icon(IconName::Folder);
            } else {
                ui.scroll().fill().children(|ui| {
                    for (index, entry) in panel.entries.iter().enumerate() {
                        let icon: IconSource =
                            match icons.get(index).and_then(|bitmap| bitmap.as_ref()) {
                                Some(bitmap) => IconSource::from(bitmap),
                                None if entry.is_dir => IconName::Folder.into(),
                                None => IconName::File.into(),
                            };
                        if ui
                            .button(entry.name.as_str())
                            .ghost()
                            .small()
                            .w_fill()
                            .icon(icon)
                            .tooltip(entry.path.to_string_lossy())
                            .clicked()
                        {
                            open_path = Some(entry.path.clone());
                        }
                    }
                });
            }
            ui.row().w_fill().justify_end().children(|ui| {
                if ui.button("关闭").primary().clicked() {
                    close = true;
                }
            });
            close
        })
        .unwrap_or(false);
    if ui.dialog_dismissed(DIALOG_FOLDER) {
        close = true;
    }
    if close || shown {
        if close {
            ui.close_dialog(DIALOG_FOLDER);
        }
        app.folder = None;
        return;
    }
    if refresh {
        panel.loading = true;
        panel.error = None;
        match read_folder_entries(&panel.path) {
            Ok(entries) => {
                panel.entries = entries;
                panel.loading = false;
            }
            Err(reason) => {
                panel.loading = false;
                panel.error = Some(reason);
            }
        }
    }
    app.folder = Some(panel);
    if let Some(dir) = open_dir {
        let target = dir.to_string_lossy().into_owned();
        app.run_async(ui, move || {
            launch::start_path(&target, "", "").map(|()| String::from("已在资源管理器中打开"))
        });
    }
    if let Some(path) = open_path {
        let target = path.to_string_lossy().into_owned();
        if let Err(reason) = launch::start_path(&target, "", "") {
            app.report_error(format!("启动不了：{reason}"));
        }
    }
}

/// 设置面板的一行：左边标题与说明，右边控件。
fn setting_row(
    ui: &mut Ui<'_>,
    title: &str,
    description: Option<&str>,
    control: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .gap(12.0)
        .items_center()
        .py(8.0)
        .children(|ui| {
            ui.column().w_fill().gap(2.0).children(|ui| {
                ui.text(title).font_medium();
                if let Some(text) = description {
                    ui.text(text).text_sm().muted();
                }
            });
            control(ui);
        });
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
            ui.field("图标")
                .description("图片、.ico 或程序/库里的资源；留空则自动取图标")
                .children(|ui| {
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.text_input(&mut edit.icon)
                            .placeholder("留空则自动取图标")
                            .w_fill();
                        let takes_index = store::is_icon_index_target(&edit.icon);
                        if takes_index {
                            ui.text("序号").text_sm().muted();
                            ui.text_input(&mut edit.icon_index)
                                .small()
                                .w(52.0)
                                .aria_label("图标序号");
                        }
                        if ui.button("选择…").outline().small().clicked() {
                            ui.show_file_dialog(
                                DIALOG_ICON,
                                FileDialog::open_file().title("选择图标").filter(
                                    "图片与图标",
                                    &["png", "ico", "exe", "dll", "cpl", "scr"],
                                ),
                            );
                        }
                        if ui.button("清除").outline().small().clicked() {
                            edit.icon.clear();
                            edit.icon_index = String::from("0");
                        }
                    });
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
    let mut prefs_changed = false;
    let mut store_changed = false;
    let mut top_changed = false;
    let mut absolute_changed = false;
    let mut convert_paths: Option<bool> = None;
    let mut update_all_icons = false;
    let mut open_data_dir = false;
    let mut search_changed = false;
    let old_mode = app.mode;
    let old_sizes = app.sizes;
    let settings_outcome = ui
        .sheet(DIALOG_SETTINGS)
        .title("设置")
        .side(Side::Right)
        .size(640.0)
        .children(|ui| {
            let mut close = false;
            ui.row()
                .w_fill()
                .h_fill()
                .gap(20.0)
                .items_start()
                .children(|ui| {
                    ui.column().w(132.0).gap(4.0).pt(8.0).children(|ui| {
                        ui.sidebar_label("设置");
                        ui.sidebar_item(&mut app.settings_page, SettingsPage::Appearance, "外观")
                            .icon(IconName::Palette);
                        ui.sidebar_item(&mut app.settings_page, SettingsPage::Behavior, "行为")
                            .icon(IconName::Settings);
                        ui.sidebar_item(&mut app.settings_page, SettingsPage::Data, "数据")
                            .icon(IconName::Database);
                        ui.sidebar_item(&mut app.settings_page, SettingsPage::About, "关于")
                            .icon(IconName::Info);
                    });
                    ui.column().w_fill().h_fill().gap(8.0).children(|ui| {
                        ui.scroll().fill().children(|ui| {
                            let page = app.settings_page;
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                let heading = match page {
                                    SettingsPage::Appearance => "外观",
                                    SettingsPage::Behavior => "行为",
                                    SettingsPage::Data => "数据",
                                    SettingsPage::About => "关于",
                                };
                                ui.heading(heading);
                                match page {
                                    SettingsPage::Appearance => {
                                        setting_row(
                                            ui,
                                            "主题",
                                            Some("跟随系统或固定浅色 / 深色"),
                                            |ui| {
                                                if ui
                                                    .segmented(&mut app.prefs.theme)
                                                    .small()
                                                    .aria_label("主题")
                                                    .children(|group| {
                                                        group.item(ThemePref::System, "跟随系统");
                                                        group.item(ThemePref::Light, "浅色");
                                                        group.item(ThemePref::Dark, "深色");
                                                    })
                                                {
                                                    theme_changed = true;
                                                }
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "布局",
                                            Some("顶栏也能随时切换"),
                                            |ui| {
                                                if ui
                                                    .segmented(&mut app.prefs.layout)
                                                    .small()
                                                    .aria_label("布局")
                                                    .children(|group| {
                                                        group.item(LayoutPref::Paged, "分页");
                                                        group.item(LayoutPref::Scroll, "卷轴");
                                                    })
                                                {
                                                    prefs_changed = true;
                                                }
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "图标大小",
                                            Some("小 / 中 / 大三档"),
                                            |ui| {
                                                if ui
                                                    .segmented(&mut app.prefs.icon_size)
                                                    .small()
                                                    .aria_label("图标大小")
                                                    .children(|group| {
                                                        group.item(IconSize::Small, "小");
                                                        group.item(IconSize::Medium, "中");
                                                        group.item(IconSize::Large, "大");
                                                    })
                                                {
                                                    prefs_changed = true;
                                                }
                                            },
                                        );
                                    }
                                    SettingsPage::Behavior => {
                                        setting_row(
                                            ui,
                                            "关闭后留在托盘",
                                            Some("可再次唤出窗口"),
                                            |ui| {
                                                if ui
                                                    .switch(
                                                        &mut app.store.settings.background_on_close,
                                                        "关闭后留在托盘",
                                                    )
                                                    .changed()
                                                {
                                                    store_changed = true;
                                                }
                                            },
                                        );
                                        setting_row(ui, "窗口置顶", None, |ui| {
                                            if ui
                                                .switch(
                                                    &mut app.store.settings.always_on_top,
                                                    "窗口置顶",
                                                )
                                                .changed()
                                            {
                                                top_changed = true;
                                            }
                                        });
                                        setting_row(
                                            ui,
                                            "启动后最小化",
                                            Some("启动条目后收起窗口"),
                                            |ui| {
                                                if ui
                                                    .switch(
                                                        &mut app.store.settings.auto_hide,
                                                        "启动后最小化",
                                                    )
                                                    .changed()
                                                {
                                                    store_changed = true;
                                                }
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "全局快捷键",
                                            Some(HOTKEY_LABEL),
                                            |ui| {
                                                ui.row().gap(4.0).items_center().children(|ui| {
                                                    ui.kbd("Ctrl");
                                                    ui.kbd("Shift");
                                                    ui.kbd("Space");
                                                });
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "搜索路径",
                                            Some("匹配名称之外的保存路径"),
                                            |ui| {
                                                if ui
                                                    .switch(&mut app.prefs.search.path, "搜索路径")
                                                    .changed()
                                                {
                                                    prefs_changed = true;
                                                    search_changed = true;
                                                }
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "搜索参数",
                                            Some("同时匹配启动参数"),
                                            |ui| {
                                                if ui
                                                    .switch(&mut app.prefs.search.args, "搜索参数")
                                                    .changed()
                                                {
                                                    prefs_changed = true;
                                                    search_changed = true;
                                                }
                                            },
                                        );
                                    }
                                    SettingsPage::Data => {
                                        setting_row(
                                            ui,
                                            "保存绝对路径",
                                            Some("关闭后尽量存相对路径或 %VAR%"),
                                            |ui| {
                                                if ui
                                                    .switch(
                                                        &mut app.store.settings.absolute_paths,
                                                        "保存绝对路径",
                                                    )
                                                    .changed()
                                                {
                                                    store_changed = true;
                                                    absolute_changed = true;
                                                }
                                            },
                                        );
                                        setting_row(ui, "批量转换已有路径", None, |ui| {
                                            ui.row().gap(8.0).children(|ui| {
                                                if ui
                                                    .button("全部转绝对")
                                                    .outline()
                                                    .small()
                                                    .clicked()
                                                {
                                                    convert_paths = Some(true);
                                                }
                                                if ui
                                                    .button("全部转相对")
                                                    .outline()
                                                    .small()
                                                    .clicked()
                                                {
                                                    convert_paths = Some(false);
                                                }
                                            });
                                        });
                                        setting_row(
                                            ui,
                                            "图标",
                                            Some("重新按路径抽图标，不动自定义图标"),
                                            |ui| {
                                                if ui
                                                    .button("更新全部图标")
                                                    .outline()
                                                    .small()
                                                    .clicked()
                                                {
                                                    update_all_icons = true;
                                                }
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "数据目录",
                                            Some(
                                                &app.store
                                                    .base
                                                    .join(store::DATA_DIR)
                                                    .to_string_lossy(),
                                            ),
                                            |ui| {
                                                if ui.button("打开").outline().small().clicked() {
                                                    open_data_dir = true;
                                                }
                                            },
                                        );
                                    }
                                    SettingsPage::About => {
                                        setting_row(
                                            ui,
                                            "Rust Launcher",
                                            Some(&format!("版本 {}", env!("CARGO_PKG_VERSION"))),
                                            |ui| {
                                                ui.badge("MIT");
                                            },
                                        );
                                        setting_row(
                                            ui,
                                            "界面",
                                            Some("Rust + CPUI，CPU 光栅化，无 WebView"),
                                            |_ui| {},
                                        );
                                        setting_row(
                                            ui,
                                            "数据",
                                            Some(
                                                &app.store
                                                    .base
                                                    .join(store::DATA_DIR)
                                                    .to_string_lossy(),
                                            ),
                                            |_ui| {},
                                        );
                                    }
                                }
                            });
                        });
                        ui.row().w_fill().justify_end().children(|ui| {
                            if ui.button("关闭").primary().clicked() {
                                close = true;
                            }
                        });
                    });
                });
            close
        });
    if settings_outcome == Some(true) {
        settings_close = true;
    }
    if settings_close || ui.dialog_dismissed(DIALOG_SETTINGS) {
        ui.close_dialog(DIALOG_SETTINGS);
    }
    if theme_changed {
        app.applied_theme = None;
        app.save_prefs();
    }
    if prefs_changed {
        app.mode = ViewMode::from_pref(app.prefs.layout);
        app.sizes = app.prefs.icon_size;
        if app.mode != old_mode {
            app.on_mode_changed(old_mode);
        }
        if app.sizes != old_sizes {
            app.grid = Grid::new(app.win.0, app.sizes);
        }
        if search_changed {
            app.on_query_changed();
        }
        app.save_prefs();
    }
    if absolute_changed && let Err(reason) = app.store.save() {
        app.report_error(format!("保存失败：{reason}"));
    }
    if let Some(absolute) = convert_paths {
        app.store.convert_paths(absolute);
        app.sources.borrow_mut().clear();
        app.persist_status(if absolute {
            String::from("已把路径转换为绝对路径")
        } else {
            String::from("已把路径转换为相对路径")
        });
    }
    if update_all_icons {
        app.update_all_icons(ui);
    }
    if open_data_dir {
        let dir = app.store.base.join(store::DATA_DIR);
        let _ = std::fs::create_dir_all(&dir);
        let target = dir.to_string_lossy().into_owned();
        app.run_async(ui, move || {
            platform::open_containing(&target, 0).map(|()| String::from("已打开数据目录"))
        });
    }
    if top_changed {
        app.applied_always_on_top = None;
    }
    if store_changed || top_changed {
        app.save_store_quiet();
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
    let raw_icon = edit.icon.trim().to_string();
    let index_text = edit.icon_index.trim();
    let icon_index: u32 = match index_text.parse() {
        Ok(index) => index,
        Err(_) if !index_text.is_empty() => {
            let mut retry = edit;
            retry.error = Some(String::from("图标序号必须是非负整数"));
            app.edit = Some(retry);
            return false;
        }
        Err(_) => 0,
    };
    let old_icon = match &edit.target {
        EditTarget::Edit { guid } => app
            .store
            .item(guid)
            .map(|item| item.icon.clone())
            .unwrap_or_default(),
        EditTarget::New { .. } => String::new(),
    };
    let resolved_icon = if raw_icon.is_empty() {
        String::new()
    } else if raw_icon == old_icon && icon_index == 0 {
        // 没改过图标字段就原样保留（包括 mygo 生成的 cached-icons 路径）。
        raw_icon.clone()
    } else if raw_icon.contains("custom-icons") {
        raw_icon.clone()
    } else {
        let source = app.store.resolve(&raw_icon);
        match crate::icons::import_custom_icon(&app.store.base, &source, icon_index) {
            Ok(stored) => stored,
            Err(reason) => {
                let mut retry = edit;
                retry.error = Some(reason);
                app.edit = Some(retry);
                return false;
            }
        }
    };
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
            item.icon = resolved_icon;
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
                icon: resolved_icon,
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
    dark: bool,
}

fn colors(ui: &Ui) -> Colors {
    let t = ui.theme();
    Colors {
        bg: t.background,
        fg: t.foreground,
        muted_fg: t.muted_foreground,
        muted: t.muted,
        accent: t.accent,
        border: if t.is_dark() {
            t.border.mix(t.border_strong, 0.35)
        } else {
            t.border
        },
        dark: t.is_dark(),
    }
}

impl Colors {
    /// 选中格底色：深色主题提高浓度，保证与背景有足够对比。
    fn selection(self) -> Color {
        self.accent.alpha(if self.dark { 0.28 } else { 0.20 })
    }

    /// 投放/拖动目标底色。
    fn selection_strong(self) -> Color {
        self.accent.alpha(if self.dark { 0.34 } else { 0.24 })
    }
}

fn top_bar(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors, actions: &mut Vec<Action>) -> Response {
    let mut add_files = false;
    let mut add_page = false;
    let mut query_changed = false;
    let mut mode_changed = false;
    let mut size_changed = false;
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
            if ui
                .segmented(&mut app.sizes)
                .small()
                .aria_label("图标")
                .children(|group| {
                    group.item(IconSize::Small, "小");
                    group.item(IconSize::Medium, "中");
                    group.item(IconSize::Large, "大");
                })
            {
                size_changed = true;
            }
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
        app.prefs.layout = app.mode.pref();
        app.save_prefs();
    }
    if size_changed {
        app.prefs.icon_size = app.sizes;
        app.save_prefs();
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
            ui.drag_source(&response, move || PageDrag { index: i });
            let copy = ui.input().command;
            let dropped = {
                let mut target = ui.drop_target::<PageDrag>(&response);
                let relative = target.pointer_relative();
                target
                    .drop()
                    .map(|from| (from, relative.is_some_and(|(rx, _)| rx >= 0.5)))
            };
            if let Some((from, after)) = dropped {
                actions.push(Action::MovePage {
                    from: from.index,
                    to: i,
                    after,
                    copy,
                });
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
                width: app.win.0,
                searching,
            },
        );
        if response.clicked() {
            app.section = section;
            ui.set_scroll_offset(&scroll_resp, (frame.top - PAD_TOP).max(0.0));
        }
        ui.drag_source(&response, move || PageDrag { index: section });
        let copy = ui.input().command;
        let dropped = {
            let mut target = ui.drop_target::<PageDrag>(&response);
            let relative = target.pointer_relative();
            target
                .drop()
                .map(|from| (from, relative.is_some_and(|(_, ry)| ry >= 0.5)))
        };
        if let Some((from, after)) = dropped {
            actions.push(Action::MovePage {
                from: from.index,
                to: section,
                after,
                copy,
            });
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
    let terms = if searching {
        app.search_terms()
    } else {
        Vec::new()
    };
    ui.container(Style::column().w_fill().h(height))
        .children(|ui| {
            for (index, cell) in cells.iter().copied().enumerate() {
                let rect = grid.cell_rect(index, top);
                let item = app.store.at(cell.section, cell.slot);
                let info = item.map(|item| {
                    (
                        item.guid.clone(),
                        item.name.clone(),
                        app.shell_path(item),
                        folder_path_of(&app.store, item).is_some(),
                        app.store.icon_source(item).is_some(),
                    )
                });
                let icon = item.and_then(|item| app.icon_of(item));
                let mark = app.drag_mark.filter(|mark| mark.cell == cell);
                let response = cell_view(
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
                        highlight: searching.then_some(terms.as_slice()),
                    },
                );

                // 按下拖走 = 换位（空白格也能拖），松在另一格 = 移过去；搜索时结果经过过滤，不拖。
                if !searching {
                    ui.drag_source(&response, move || DragCell {
                        section: cell.section,
                        slot: cell.slot,
                    });
                    let dropped = {
                        let mut target = ui.drop_target::<DragCell>(&response);
                        let relative = target.pointer_relative();
                        target
                            .drop()
                            .map(|from| (from, relative.is_some_and(|(rx, _)| rx >= 0.5)))
                    };
                    if let Some((from, after)) = dropped {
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
                    Some((guid, name, shell_path, is_folder, has_icon)) => {
                        ui.context_menu(&response).children(|ui| {
                            item_menu(
                                ui,
                                actions,
                                ItemMenu {
                                    cell,
                                    guid: &guid,
                                    name: &name,
                                    shell_path,
                                    is_folder,
                                    has_icon,
                                },
                            );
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

struct ItemMenu<'a> {
    cell: CellRef,
    guid: &'a str,
    name: &'a str,
    shell_path: Option<String>,
    is_folder: bool,
    has_icon: bool,
}

fn item_menu(ui: &mut Ui<'_>, actions: &mut Vec<Action>, item: ItemMenu<'_>) {
    let ItemMenu {
        cell,
        guid,
        name,
        shell_path,
        is_folder,
        has_icon,
    } = item;
    if ui.menu_item("启动").clicked() {
        actions.push(Action::Launch(cell));
    }
    if is_folder && ui.menu_item("打开文件夹面板").clicked() {
        actions.push(Action::OpenFolderPanel {
            guid: guid.to_string(),
        });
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
    let can_reveal = shell_path.as_deref().is_some_and(|path| {
        !path.starts_with("::") && !path.to_ascii_lowercase().starts_with("shell:")
    });
    if ui
        .menu_item("打开所在文件夹")
        .disabled(!can_reveal)
        .clicked()
        && let Some(path) = shell_path.clone()
    {
        actions.push(Action::RevealInFolder { path });
    }
    if ui.menu_item("更新图标").disabled(!has_icon).clicked() {
        actions.push(Action::UpdateIcon {
            guid: guid.to_string(),
        });
    }
    let shell_actions = shell_path.is_some();
    if shell_actions {
        if ui.menu_item("系统右键菜单").clicked()
            && let Some(path) = shell_path.clone()
        {
            actions.push(Action::SystemMenu { path });
        }
        if ui.menu_item("属性").clicked()
            && let Some(path) = shell_path.clone()
        {
            actions.push(Action::ShowProperties { path });
        }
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
    ui.submenu("添加系统位置").children(|ui| {
        for (name, path) in SHELL_LOCATIONS {
            if ui.menu_item(name).clicked() {
                actions.push(Action::AddLocation {
                    section: cell.section,
                    slot: Some(cell.slot),
                    name,
                    path,
                });
            }
        }
    });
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
    /// 搜索时高亮命中的词。
    highlight: Option<&'a [String]>,
}

/// 一格：视觉容器（图标/名字）+ 最上层可聚焦的透明交互层（键盘焦点环与读屏名称）。
fn cell_view(ui: &mut Ui<'_>, c: &Colors, cell: CellDraw<'_>) -> Response {
    let CellDraw {
        item,
        icon,
        rect,
        m,
        selected,
        hovered,
        file_over,
        drag_mark,
        highlight,
    } = cell;
    let drop_target = file_over || drag_mark.is_some();
    let background = if drop_target {
        c.selection_strong()
    } else if selected {
        c.selection()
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
    } else if selected {
        style = style.border(1.5, c.accent);
    }
    ui.container(style).children(|ui| {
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
            .children(|ui| match highlight {
                None => {
                    ui.text(item.name.as_str())
                        .text_size(m.font)
                        .line_clamp(2)
                        .text_align(Align::Center)
                        .text_color(c.fg);
                }
                Some(terms) => {
                    let hit_bg = c
                        .accent
                        .alpha(if ui.theme().is_dark() { 0.38 } else { 0.24 });
                    ui.rich_text::<()>(|t| {
                        let spans = highlight_spans(&item.name, terms);
                        for (text, hit) in spans {
                            if text.is_empty() {
                                continue;
                            }
                            if hit {
                                t.text(text).bg(hit_bg);
                            } else {
                                t.text(text);
                            }
                        }
                    })
                    .text_size(m.font)
                    .line_clamp(2)
                    .text_align(Align::Center)
                    .text_color(c.fg)
                    .w_fill();
                }
            });
    });
    let label = item.map_or_else(|| String::from("空白格"), |item| item.name.clone());
    let description = item.map(|item| {
        if item.path.is_empty() {
            String::from("留空条目")
        } else {
            item.path.clone()
        }
    });
    let mut overlay = None;
    ui.container(
        Style::column()
            .absolute()
            .left(rect.x)
            .top(rect.y)
            .size(rect.w, rect.h),
    )
    .children(|ui| {
        let mut canvas = ui
            .canvas(rect.w, rect.h)
            .rounded(8.0)
            .focusable()
            .aria_role(Role::Button)
            .aria_label(label);
        if let Some(path) = description.clone() {
            canvas = canvas.aria_description(path);
        }
        overlay = Some(canvas.paint(|_| {}));
    });
    overlay.expect("格子的交互层已声明")
}

/// 搜索命中高亮：把名字切成普通段与命中段；ASCII 大小写不敏感，非 ASCII 按小写找。
fn highlight_spans(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    if terms.is_empty() || text.is_empty() {
        return vec![(text.to_string(), false)];
    }
    let lower = text.to_lowercase();
    // 小写前后长度一样（常见语言）时直接按字节对齐；变了就退回整段不高亮，仍保留文字。
    if lower.len() != text.len() {
        if terms.iter().any(|term| contains_query(text, term)) {
            return vec![(text.to_string(), true)];
        }
        return vec![(text.to_string(), false)];
    }
    let mut marks = vec![false; text.len()];
    for term in terms {
        if term.is_empty() {
            continue;
        }
        let needle = term.to_lowercase();
        if needle.len() > lower.len() {
            continue;
        }
        for start in 0..=lower.len() - needle.len() {
            if !lower.is_char_boundary(start) {
                continue;
            }
            if lower.as_bytes()[start..start + needle.len()].eq_ignore_ascii_case(needle.as_bytes())
            {
                for mark in &mut marks[start..start + needle.len()] {
                    *mark = true;
                }
            }
        }
    }
    let mut spans = Vec::new();
    let mut start = 0usize;
    let mut current = marks.first().copied().unwrap_or(false);
    for (index, &mark) in marks.iter().enumerate().skip(1) {
        if mark != current && text.is_char_boundary(index) && text.is_char_boundary(start) {
            spans.push((text[start..index].to_string(), current));
            start = index;
            current = mark;
        }
    }
    if text.is_char_boundary(start) {
        spans.push((text[start..].to_string(), current));
    }
    spans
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
    width: f32,
    searching: bool,
}

fn header(ui: &mut Ui<'_>, c: &Colors, view: HeaderView<'_>) -> Response {
    let HeaderView {
        title,
        count,
        index,
        total,
        y,
        stuck,
        width,
        searching,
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
    ui.container(style).children(|ui| {
        ui.row().gap(8.0).items_center().children(|ui| {
            ui.text(title).text_size(13.0).text_color(c.fg);
            ui.text(format_args!("{count}"))
                .text_size(11.0)
                .text_color(c.muted_fg);
        });
        if !searching {
            ui.text(format_args!("{} / {}", index + 1, total))
                .text_size(11.0)
                .text_color(c.muted_fg);
        }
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
    let mut overlay = None;
    ui.container(
        Style::column()
            .absolute()
            .left(0.0)
            .top(y)
            .size(width, SECTION_HEAD_H),
    )
    .children(|ui| {
        overlay = Some(
            ui.canvas(width, SECTION_HEAD_H)
                .focusable()
                .aria_role(Role::Button)
                .aria_label(format!("页面 {title}，{count} 项"))
                .paint(|_| {}),
        );
    });
    overlay.expect("节标题的交互层已声明")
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
        app.prefs.layout = app.mode.pref();
        app.save_prefs();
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
    use std::time::Instant;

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

        h.click(Role::Link, "行为");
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

    #[test]
    fn context_menu_offers_shell_actions_and_updates_icon() {
        let base = temp_base("shell-menu");
        let first = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        assert!(h.find(Role::MenuItem, "打开所在文件夹").is_some());
        assert!(h.find(Role::MenuItem, "更新图标").is_some());
        assert!(h.find(Role::MenuItem, "系统右键菜单").is_some());
        assert!(h.find(Role::MenuItem, "属性").is_some());
        h.click(Role::MenuItem, "更新图标");
        assert!(h.app.status.contains("已更新图标"), "{}", h.app.status);
    }

    #[test]
    fn blank_menu_adds_a_shell_location() {
        let base = temp_base("shell-location");
        let mut launcher = launcher_at(&base, false);
        launcher.store.categories[0].slots = vec![None];
        let mut h = Harness::with(Setup::new().size(920, 640), launcher);
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "添加系统位置");
        h.click(Role::MenuItem, "回收站");
        let item = h.app.store.at(0, 0).expect("回收站落在空白格");
        assert_eq!(item.name, "回收站");
        assert_eq!(item.path, "::{645FF040-5081-101B-9F08-00AA002F954E}");
        assert!(h.app.status.contains("已添加"), "{}", h.app.status);
    }

    #[test]
    fn page_drag_reorders_and_ctrl_drag_copies() {
        let base = temp_base("page-drag");
        let mut launcher = launcher_at(&base, false);
        launcher.store.add_category("B");
        launcher.store.add_category("C");
        launcher.store.rename_category(0, "A");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher);
        h.frame();
        h.click(Role::RadioButton, "分页");
        h.frame();
        let a = h.get(Role::Button, "A").center();
        let c = h.get(Role::Button, "C").center();
        h.drag_at(a, c);
        let names: Vec<_> = h
            .app
            .store
            .categories
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, vec!["B", "C", "A"]);
        assert!(h.app.status.contains("页面顺序"), "{}", h.app.status);

        // 按住 Ctrl 拖：复制源页面，插到目标位置。
        let a = h.get(Role::Button, "A").center();
        let b = h.get(Role::Button, "B").center();
        h.hold_command(true);
        h.drag_at(a, b);
        h.hold_command(false);
        assert_eq!(h.app.store.categories.len(), 4);
        assert_eq!(h.app.store.categories[1].name, "A 副本");
        assert!(h.app.status.contains("复制页面"), "{}", h.app.status);
    }

    #[test]
    fn section_header_drag_reorders_pages() {
        let base = temp_base("header-drag");
        let mut launcher = launcher_at(&base, false);
        launcher.store.add_category("B");
        launcher.store.add_category("C");
        launcher.store.rename_category(0, "A");
        for category in launcher.store.categories.iter_mut().take(3) {
            category.slots = vec![None];
        }
        let mut h = Harness::with(Setup::new().size(920, 640), launcher);
        h.frame();
        assert_eq!(h.app.frames.len(), 3);
        let y0 = TOP_BAR_H + h.app.frames[0].top + SECTION_HEAD_H / 2.0;
        let y1 = TOP_BAR_H + h.app.frames[1].top + SECTION_HEAD_H / 2.0;
        h.drag_at((300.0, y0), (300.0, y1));
        let names: Vec<_> = h
            .app
            .store
            .categories
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, vec!["B", "A", "C"]);
    }

    #[test]
    fn folder_entry_opens_a_panel_with_children() {
        let base = temp_base("folder-panel");
        let folder = base.join("Folder");
        std::fs::create_dir_all(folder.join("Sub")).expect("建子目录");
        std::fs::write(folder.join("Child.txt"), b"x").expect("写子文件");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, std::slice::from_ref(&folder));
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        let at = cell_center(&h, 0, 0);
        h.click_at(at);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
        h.key(Key::Enter);
        h.frame();
        assert!(h.app.folder.is_some(), "文件夹条目展开面板而不是直接启动");
        assert!(h.find(Role::Button, "Child.txt").is_some());
        assert!(h.find(Role::Button, "Sub").is_some());
        assert!(h.find(Role::Button, "在资源管理器中打开").is_some());
        h.click(Role::Button, "关闭");
        h.frame();
        assert!(h.app.folder.is_none());
        assert!(h.find(Role::Button, "Child.txt").is_none());
    }

    #[test]
    fn prefs_remember_layout_and_icon_size() {
        let base = temp_base("prefs-shape");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        h.click(Role::RadioButton, "分页");
        assert_eq!(h.app.mode, ViewMode::Paged);
        assert_eq!(Prefs::load(&base).layout, LayoutPref::Paged);
        h.click(Role::RadioButton, "大");
        assert_eq!(h.app.sizes, IconSize::Large);
        assert_eq!(Prefs::load(&base).icon_size, IconSize::Large);

        let mut restored = Launcher::with_store(Store::open(&base).store);
        restored.prefs = Prefs::load(&base);
        restored.apply_prefs_shape();
        assert_eq!(restored.mode, ViewMode::Paged);
        assert_eq!(restored.sizes, IconSize::Large);
    }

    #[test]
    fn settings_convert_paths_absolute_and_relative() {
        let base = temp_base("convert-paths");
        let file = make_file(&base, "tool.exe");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, std::slice::from_ref(&file));
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.app.persist = true;
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Link, "数据");
        h.click(Role::Switch, "保存绝对路径");
        assert!(!h.app.store.settings.absolute_paths);
        h.click(Role::Button, "全部转相对");
        let item = h.app.store.at(0, 0).expect("条目还在").clone();
        assert_eq!(item.path, "tool.exe", "相对路径只留相对基准目录的形式");
        assert!(!h.app.store.settings.absolute_paths);
        let reopened = Store::open(&base).store;
        assert!(!reopened.settings.absolute_paths);
        assert_eq!(reopened.at(0, 0).map(|i| i.path.as_str()), Some("tool.exe"));

        h.click(Role::Button, "全部转绝对");
        let item = h.app.store.at(0, 0).expect("条目还在").clone();
        assert_eq!(item.path, file.to_string_lossy());
        assert!(h.app.store.settings.absolute_paths);
    }

    #[test]
    fn settings_search_scope_switches_change_matching() {
        let base = temp_base("search-scope");
        let mut store = Store::empty(&base);
        store.categories.clear();
        let mut slots = Vec::new();
        let id = store::new_guid();
        store.apps.insert(
            id.clone(),
            AppItem {
                guid: id.clone(),
                name: String::from("Alpha"),
                path: String::from("C:\\Tools\\Notes.txt"),
                args: String::from("--secret-flag"),
                ..AppItem::default()
            },
        );
        slots.push(Some(id));
        store.categories.push(Category {
            guid: store::new_guid(),
            name: String::from("第一页"),
            slots,
        });
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.app.persist = true;
        h.frame();
        // 默认匹配路径，不匹配参数。
        h.click(Role::TextInput, "搜索");
        h.type_text("notes");
        assert_eq!(h.app.view_cells[0].len(), 1);
        h.click(Role::Button, "设置");
        h.click(Role::Link, "行为");
        h.click(Role::Switch, "搜索路径");
        assert!(!h.app.prefs.search.path);
        assert!(!Prefs::load(&base).search.path, "搜索范围进偏好");
        h.click(Role::Switch, "搜索参数");
        assert!(h.app.prefs.search.args);
        h.click(Role::Button, "关闭");
        h.frame();
        h.click(Role::TextInput, "搜索");
        h.shortcut(Shortcut::command('a'));
        h.type_text("notes");
        assert!(h.app.frames.is_empty(), "路径关闭后不再匹配路径");
        h.shortcut(Shortcut::command('a'));
        h.type_text("secret-flag");
        assert_eq!(h.app.frames.len(), 1, "参数开关打开后匹配参数");
        assert_eq!(h.app.view_cells[0].len(), 1);
    }

    #[test]
    fn search_highlight_spans_mark_matches() {
        let spans = highlight_spans("Alphabet", &[String::from("alpha")]);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0], (String::from("Alpha"), true));
        assert_eq!(spans[1], (String::from("bet"), false));
        let none = highlight_spans("Beta", &[String::from("zzz")]);
        assert_eq!(none, vec![(String::from("Beta"), false)]);
    }

    #[test]
    fn search_two_thousand_items_stays_fast() {
        let mut store = Store::empty(Path::new("."));
        store.categories.clear();
        for section in 0..4 {
            let mut slots = Vec::new();
            for index in 0..500 {
                let guid = store::new_guid();
                let name = format!("项目 {} {}", section, index);
                store.apps.insert(
                    guid.clone(),
                    AppItem {
                        guid: guid.clone(),
                        name,
                        path: format!("C:\\Tools\\app-{section}-{index}.exe"),
                        ..AppItem::default()
                    },
                );
                slots.push(Some(guid));
            }
            store.categories.push(Category {
                guid: store::new_guid(),
                name: format!("页 {section}"),
                slots,
            });
        }
        let mut app = Launcher::with_store(store);
        app.query = String::from("项目 3 499");
        let terms = app.search_terms();
        let start = Instant::now();
        let mut hits = 0;
        for section in 0..app.store.categories.len() {
            hits += app.matching_cells(section, &terms).len();
        }
        let elapsed = start.elapsed();
        eprintln!("2000 项搜索耗时: {elapsed:?}");
        assert_eq!(hits, 1);
        let limit = if cfg!(debug_assertions) { 50 } else { 5 };
        assert!(
            elapsed.as_millis() <= limit,
            "2000 项搜索耗时 {:?}（上限 {limit} ms）",
            elapsed
        );
    }

    #[test]
    fn ime_composition_commits_in_search_and_rename() {
        let base = temp_base("ime");
        let file = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[file]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.click(Role::TextInput, "搜索");
        h.compose("nihao");
        assert!(h.app.query.is_empty(), "组合中还没提交");
        h.type_text("你好");
        assert_eq!(h.app.query, "你好");
        h.shortcut(Shortcut::command('a'));
        h.key(Key::Backspace);
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "重命名…");
        h.click(Role::TextInput, "名称");
        h.shortcut(Shortcut::command('a'));
        h.compose("ming");
        h.type_text("名字");
        h.click(Role::Button, "保存");
        assert_eq!(h.app.store.at(0, 0).map(|i| i.name.as_str()), Some("名字"));
    }

    #[test]
    fn edit_dialog_imports_custom_icon_png() {
        let base = temp_base("custom-icon");
        let first = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let png_path = base.join("pick.png");
        let png = crate::icons::encode_png_rgba(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        std::fs::write(&png_path, png).expect("写图标");
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "编辑…");
        h.click(Role::TextInput, "图标");
        h.type_text(&png_path.to_string_lossy());
        h.click(Role::Button, "保存");
        let item = h.app.store.at(0, 0).expect("条目还在");
        assert!(item.icon.contains("custom-icons"), "{}", item.icon);
        let saved = h.app.store.resolve(&item.icon);
        assert!(saved.exists(), "{}", saved.display());
    }

    #[test]
    fn high_dpi_keeps_logical_geometry_and_hits() {
        let mut h = Harness::with(Setup::new().size(920, 640).scale(2.0), Launcher::demo());
        h.frame();
        let grid = Grid::new(920.0, IconSize::Medium);
        assert_eq!(h.app.grid.cols, grid.cols);
        let rect = grid.cell_rect(0, 0.0);
        let y = TOP_BAR_H + SECTION_HEAD_H + rect.y + 10.0;
        h.click_at((rect.x + 10.0, y));
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
    }

    #[test]
    fn cells_and_headers_are_named_for_assistive_tech() {
        let mut h = harness();
        h.frame();
        assert!(h.find(Role::Button, "常用 1").is_some(), "格子有读屏名称");
        assert!(
            h.find(Role::Button, "页面 常用，26 项").is_some(),
            "节标题有读屏名称与数量"
        );
        h.click(Role::Button, "常用 1");
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
    }

    #[test]
    fn window_state_is_saved_after_debounce() {
        let base = temp_base("window-debounce");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.resize(1040, 720);
        assert!(h.app.window_dirty_since.is_some());
        h.advance(Duration::from_millis(900));
        assert!(h.app.window_dirty_since.is_none());
        assert_eq!(Prefs::load(&base).window.width, 1040.0);
    }

    #[cfg(windows)]
    #[test]
    fn auto_hide_marks_window_after_successful_launch() {
        let base = temp_base("auto-hide");
        let cmd = std::env::var("SystemRoot")
            .map(|root| format!("{root}\\System32\\cmd.exe"))
            .unwrap_or_else(|_| String::from("cmd.exe"));
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[PathBuf::from(&cmd)]);
        let item = store.at(0, 0).expect("有条目").clone();
        let mut store = store.clone();
        if let Some(slot) = store.apps.get_mut(&item.guid) {
            slot.args = String::from("/c exit 0");
            slot.working_dir.clear();
        }
        store.settings.auto_hide = true;
        let mut app = Launcher::with_store(store);
        app.sel = Some(CellRef {
            section: 0,
            slot: 0,
        });
        app.launch();
        assert!(app.status.contains("已启动"), "{}", app.status);
        assert!(app.hide_after_launch);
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

    #[test]
    fn settings_sheet_layout() {
        let mut h = harness();
        h.click(Role::Button, "设置");
        h.frame();
        h.assert_snapshot("settings");
    }

    #[test]
    fn dark_selection_contrast() {
        let mut dark = cpui::Theme::dark();
        dark.motion = 0.0;
        let mut h = Harness::with(Setup::new().size(920, 640).theme(dark), Launcher::demo());
        h.frame();
        let grid = Grid::new(h.app.win.0, h.app.sizes);
        let rect = grid.cell_rect(0, 0.0);
        let y = TOP_BAR_H + SECTION_HEAD_H + rect.y + 10.0;
        h.click_at((rect.x + 10.0, y));
        h.assert_snapshot("dark");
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
