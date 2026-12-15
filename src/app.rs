//! 应用状态、两种布局与输入。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpui::accesskit::Role;
use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{
    Align, App, AppControl, Bitmap, Color, FileDialog, IconName, IconSource, Key, KeyCode, Place,
    Rect, Response, Shortcut, Side, Style, ToastPosition, Ui, Waker, Window,
};
use cpui_desktop::TrayEvent;

use crate::claunch;
use crate::desktop::{self, DesktopState};
use crate::grid::{
    CELL_GAP, Grid, IconSize, Metrics, PAD_BOTTOM, PAD_TOP, SECTION_GAP, SECTION_HEAD_H, TABS_H,
    TOP_BAR_H,
};
use crate::i18n::{self, choose as tf, pick as t};
use crate::icons::Icons;
use crate::launch;
use crate::platform;
use crate::prefs::{
    self, ACCENT_PRESETS, LanguagePref, LayoutPref, Prefs, ThemePref, WindowPosition,
};
use crate::store::{self, AppItem, Store};
use crate::updater::{self, UpdateState};

const DIALOG_EDIT: &str = "item-edit";
const DIALOG_EDIT_PATH: &str = "item-edit-path";
const DIALOG_RENAME: &str = "rename";
const DIALOG_CONFIRM: &str = "confirm-remove";
const DIALOG_ADD_FILES: &str = "add-files";
const DIALOG_ICON: &str = "pick-icon";
const DIALOG_TITLE: &str = "window-title";
const DIALOG_CLAUNCH: &str = "claunch-ini";
const DIALOG_APP_ICON: &str = "app-icon";
/// 窗口位置/大小变动后的落盘延迟。
const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(700);
/// 分页页签悬停切页的等待；拖着条目时更久，避免路过时误切页。
const TAB_HOVER_DELAY: Duration = Duration::from_millis(200);
const DRAG_TAB_HOVER_DELAY: Duration = Duration::from_millis(300);

/// 数据里的特殊 Shell 位置：中文名、英文名、解析名。
const SHELL_LOCATIONS: [(&str, &str, &str); 13] = [
    (
        "回收站",
        "Recycle Bin",
        "::{645FF040-5081-101B-9F08-00AA002F954E}",
    ),
    (
        "此电脑",
        "This PC",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
    ),
    (
        "控制面板",
        "Control Panel",
        "::{26EE0668-A00A-44D7-9371-BEB064C98683}",
    ),
    ("个人文件夹", "Profile", "shell:Profile"),
    (
        "网络",
        "Network",
        "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
    ),
    ("启动", "Startup", "shell:Startup"),
    ("最近", "Recent", "shell:Recent"),
    ("桌面", "Desktop", "shell:Desktop"),
    ("下载", "Downloads", "shell:Downloads"),
    ("文档", "Documents", "shell:Personal"),
    ("图片", "Pictures", "shell:My Pictures"),
    ("音乐", "Music", "shell:My Music"),
    ("视频", "Videos", "shell:My Video"),
];

/// QWERTY 顺序的前 26 个槽位键（与 mygo 一致）。
const ITEM_KEYS: [char; 26] = [
    'q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p', 'a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l',
    'z', 'x', 'c', 'v', 'b', 'n', 'm',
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

/// Toast 语气：成功用绿色，失败用红色，普通提示用中性色。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ToastTone {
    Success,
    Danger,
    Info,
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
    AddLocation {
        section: usize,
        slot: Option<usize>,
        name: &'static str,
        path: &'static str,
    },
    /// FAB「运行中的窗口」：把程序加到当前页末尾。
    AddRunningWindow {
        name: String,
        path: String,
    },
    /// 当前页已有这个路径：选中并滚到它。
    LocatePath {
        path: String,
    },
    /// 把一格拖到某一页的空白处/末尾（卷轴空白区、分页空白区）。
    DropCellToSection {
        from: DragCell,
        section: usize,
    },
    /// 把一格拖到页签上：默认移到该页末尾，Ctrl 复制一份。
    DropCellOnTab {
        from: DragCell,
        section: usize,
        copy: bool,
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
    guid: String,
    title: String,
    root: PathBuf,
    path: PathBuf,
    anchor: (f32, f32),
    entries: Vec<FolderEntry>,
    error: Option<String>,
    loading: bool,
    rx: Option<Receiver<Result<Vec<FolderEntry>, String>>>,
}

/// 后台线程回传的结果；`ui()` 开头收下，再改状态/报错。
type AsyncResult = Result<(), String>;

#[derive(Clone, Debug)]
struct IconJob {
    guid: String,
    path: PathBuf,
    custom: bool,
}

enum AsyncMessage {
    Status(AsyncResult),
    /// 批量更新图标的结果：`(条目 GUID, 新的 cached-icons 路径)`。
    Icons(Vec<(String, String)>),
    UpdateChecked(Result<Option<updater::UpdateInfo>, String>),
    UpdateDownloaded(Result<updater::Downloaded, String>),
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

/// 窗口标题对话框的草稿。
#[derive(Clone, Debug)]
struct TitleState {
    draft: String,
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
    /// 键盘导航中：选中格显示主色边框；鼠标悬停/单击不点亮选中。
    keyboard_nav: bool,
    /// 上一帧的指针位置，用来判断鼠标是否移动过（移动就退出键盘导航）。
    last_pointer: Option<(f32, f32)>,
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
    /// 搜索框展开并激活；未激活时顶栏只显示搜索图标。
    search_active: bool,
    /// 搜索词刚改过，下一帧把滚动区拉回顶部。
    scroll_top: bool,
    /// 滚轮累计量（滚轮切页时满一步翻一页）。
    wheel_sum: f32,
    /// 这一帧的滚轮已被翻页吃掉，滚动区要把偏移还原。
    suppress_scroll: bool,
    /// 键盘导航选中后，下一帧把它滚进可见区域。
    reveal_sel: bool,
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
    /// FAB 弹出层这一帧是否打开（滚轮优先滚菜单而不是切页）。
    fab_popover_open: bool,
    /// 当前帧是否有格子的右键菜单打开。
    context_menu_open: Cell<bool>,
    /// 覆层关闭的这一次按下/松开不应穿透到背后的格子。
    click_block: bool,
    /// 分页页签悬停切页的计时（页面下标 + 开始时间）。
    tab_hover: Option<(usize, Duration)>,
    /// 拖条目悬停到页签上切页的计时（页面下标 + 开始时间）。
    drag_tab_hover: Option<(usize, Duration)>,
    /// 滚轮切页时指针所在的页签：停在它上面不再触发悬停切页（参考 MyGo）。
    hover_ignored_tab: Option<usize>,
    /// 分页页签上一帧的矩形，用于判断滚轮切页时指针在哪个页签。
    tab_rects: Vec<Rect>,
    /// 卷轴里拖动条目时，指针落在哪一节的空白处。
    drag_section: Option<usize>,
    /// 顶栏左侧显示的应用图标（随偏好即时更新）。
    window_icon: Bitmap,
    /// 打开着的条目对话框。
    edit: Option<EditState>,
    /// 打开着的改名对话框。
    rename: Option<RenameState>,
    /// 打开着的窗口标题对话框。
    title_dialog: Option<TitleState>,
    /// FAB 菜单里「运行中的窗口」读取到的列表与是否已读取。
    fab_windows: Vec<platform::RunningWindow>,
    fab_windows_loaded: bool,
    /// 等着确认的删除。
    confirm: Option<Confirm>,
    /// 桌面集成：单实例、全局热键、托盘。
    desktop: DesktopState,
    /// 自己的偏好（窗口位置、主题），与 mygo 数据文件分开存。
    prefs: Prefs,
    /// 上一次真正发给 CPUI 的主题 / 强调色 / 置顶设置。
    applied_theme: Option<ThemePref>,
    applied_accent: Option<String>,
    applied_always_on_top: Option<bool>,
    applied_skip_taskbar: Option<bool>,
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
    /// 召唤窗口时按偏好（指针处/屏幕中央）重新放置。
    place_window: bool,
    /// 一次性提示（toast），报完就清。
    toast: Option<(String, ToastTone)>,
    /// 设置面板是否打开。
    settings_open: bool,
    /// 设置面板当前分类。
    settings_page: SettingsPage,
    /// 开机自启动状态（打开设置时从系统读一次）。
    open_at_login: bool,
    open_at_login_loaded: bool,
    /// 全局快捷键正在录制。
    shortcut_recording: bool,
    /// 上一次 CLaunch 迁移的结果，显示在设置行说明里。
    migrate_status: Option<String>,
    /// 检查可用性时发现缺失的条目 GUID；画格子时置灰。
    missing: HashSet<String>,
    /// 设置里程序图标预览的缓存（偏好路径 → 位图）。
    app_icon_preview: RefCell<Option<(String, Option<Bitmap>)>>,
    /// 下一帧最小化窗口（Esc 与托盘关闭之外的收起方式）。
    minimize_requested: bool,
    /// 主窗口 HWND，用来即时换窗口图标。
    window_hwnd: isize,
    window_icon_hwnd: isize,
    /// 自动更新状态与是否已提示过新版本。
    update_state: UpdateState,
    update_notified: bool,
    updater_started: bool,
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
            launcher.report_error(note);
        }
        launcher.prefs = prefs;
        launcher.apply_prefs_shape();
        launcher.prefetch = true;
        launcher.persist = true;
        launcher.prune_icons();
        launcher
    }

    /// 接上桌面集成（`main` 在单实例与热键就绪后调用）；`--demo` 也走这里但不写盘。
    pub fn attach_desktop(&mut self, prefs: Prefs, mut desktop: DesktopState) {
        self.prefs = prefs;
        self.sanitize_tray_only();
        if !self.prefs.shortcut.is_empty()
            && let Some(shortcut) = desktop::parse_shortcut(&self.prefs.shortcut)
            && let Err(error) = desktop.set_shortcut(Some(shortcut))
        {
            self.report_error(tf(
                format!("全局快捷键注册失败：{error}"),
                format!("Failed to register global hotkey: {error}"),
            ));
        }
        self.applied_skip_taskbar = Some(self.prefs.tray_only);
        self.desktop = desktop;
        self.desktop.set_title(&self.window_title());
        self.window_icon = desktop::app_icon_for(&self.prefs, &self.store.base);
        self.desktop.set_app_icon(self.window_icon.clone());
        self.apply_prefs_shape();
    }

    /// 把偏好的布局与图标档位套到当前状态上。
    fn apply_prefs_shape(&mut self) {
        self.mode = ViewMode::from_pref(self.prefs.layout);
        self.sizes = self.prefs.icon_size;
        self.grid = Grid::new(900.0, self.sizes);
        self.update_content_top();
    }

    /// 没开「关闭后在托盘运行」时，托盘专用模式无法把窗口叫回来，直接关掉。
    fn sanitize_tray_only(&mut self) {
        if self.prefs.tray_only && !self.store.settings.background_on_close {
            self.prefs.tray_only = false;
        }
    }

    fn window_title(&self) -> String {
        self.prefs.window_title()
    }

    /// 用户选择的程序图标预览（设置里的 22px 小图）；没选或读不出返回 None。
    fn app_icon_preview(&self) -> Option<Bitmap> {
        let key = self.prefs.app_icon.clone();
        if key.is_empty() {
            return None;
        }
        let mut cache = self.app_icon_preview.borrow_mut();
        if let Some((cached_key, bitmap)) = cache.as_ref()
            && *cached_key == key
        {
            return bitmap.clone();
        }
        let path = desktop::resolve_pref_path(&self.store.base, &key);
        let bitmap = std::fs::read(path)
            .ok()
            .and_then(|data| Bitmap::from_png(&data).ok());
        *cache = Some((key, bitmap.clone()));
        bitmap
    }

    /// 换一套程序图标：窗口、托盘与预览一起更新。
    fn apply_app_icon(&mut self) {
        let bitmap = desktop::app_icon_for(&self.prefs, &self.store.base);
        let (w, h) = bitmap.size();
        platform::set_window_icon(self.window_hwnd, w, h, bitmap.rgba());
        self.window_icon = bitmap.clone();
        self.desktop.set_app_icon(bitmap);
        self.app_icon_preview.borrow_mut().take();
    }

    /// 换上用户选的程序图标（custom-icons PNG），保存并刷新窗口/托盘/预览。
    fn set_app_icon(&mut self, stored: String) {
        self.prefs.app_icon = stored;
        self.save_prefs();
        self.prune_icons();
        self.apply_app_icon();
        self.status = t("已更新程序图标", "App icon updated").to_string();
    }

    fn set_app_icon_from_file(&mut self, path: &Path, index: i32) {
        match crate::icons::import_custom_icon(&self.store.base, path, index) {
            Ok(stored) => self.set_app_icon(stored),
            Err(reason) => self.report_error(tf(
                format!("程序图标设置失败：{reason}"),
                format!("Failed to update app icon: {reason}"),
            )),
        }
    }

    fn clear_app_icon(&mut self) {
        self.prefs.app_icon.clear();
        self.save_prefs();
        self.prune_icons();
        self.apply_app_icon();
        self.status = t("已恢复默认程序图标", "Restored default app icon").to_string();
    }

    /// 删除两个图标目录里不再被任何条目或程序图标引用的文件，并清掉内存里的对应项。
    fn prune_icons(&mut self) {
        let mut referenced = HashSet::new();
        for item in self.store.apps.values() {
            if !item.icon.trim().is_empty()
                && let Some(name) = self.store.resolve(&item.icon).file_name()
            {
                referenced.insert(name.to_string_lossy().into_owned());
            }
        }
        if !self.prefs.app_icon.trim().is_empty()
            && let Some(name) = self.store.resolve(&self.prefs.app_icon).file_name()
        {
            referenced.insert(name.to_string_lossy().into_owned());
        }
        for path in crate::icons::prune_icons(&self.store.base, &referenced) {
            self.icons.forget(&path);
        }
    }

    /// 只删数据目录里自动生成/自定义的图标文件；不碰用户自己的文件。
    fn remove_icon_file(&self, stored: &str) {
        if stored.trim().is_empty()
            || !(crate::icons::is_auto_icon(stored) || crate::icons::is_custom_icon(stored))
        {
            return;
        }
        let path = self.store.resolve(stored);
        let data_dir = self.store.base.join(store::DATA_DIR);
        if path.starts_with(data_dir) {
            let _ = std::fs::remove_file(path);
        }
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
            keyboard_nav: false,
            last_pointer: None,
            grid: Grid::new(900.0, IconSize::Medium),
            offset: 0.0,
            paged_offset: 0.0,
            frames: Vec::new(),
            pending_scroll: None,
            content_top: TOP_BAR_H + TABS_H,
            win: (900.0, 640.0),
            query: String::new(),
            search_active: false,
            scroll_top: false,
            wheel_sum: 0.0,
            suppress_scroll: false,
            reveal_sel: false,
            page_scroll: 0.0,
            frame_sections: Vec::new(),
            view_cells: Vec::new(),
            persist: false,
            file_over: None,
            drag_mark: None,
            fab_popover_open: false,
            context_menu_open: Cell::new(false),
            click_block: false,
            tab_hover: None,
            drag_tab_hover: None,
            hover_ignored_tab: None,
            tab_rects: Vec::new(),
            drag_section: None,
            window_icon: desktop::app_icon(),
            edit: None,
            rename: None,
            title_dialog: None,
            fab_windows: Vec::new(),
            fab_windows_loaded: false,
            confirm: None,
            desktop: DesktopState::headless(),
            prefs: Prefs::default(),
            applied_theme: None,
            applied_accent: None,
            applied_always_on_top: None,
            applied_skip_taskbar: None,
            waker: None,
            hide_requested: false,
            summon_requested: false,
            toggle_requested: false,
            background_ready: false,
            focus_search: false,
            place_window: false,
            toast: None,
            settings_open: false,
            settings_page: SettingsPage::default(),
            open_at_login: false,
            open_at_login_loaded: false,
            shortcut_recording: false,
            migrate_status: None,
            missing: HashSet::new(),
            app_icon_preview: RefCell::new(None),
            minimize_requested: false,
            window_hwnd: 0,
            window_icon_hwnd: 0,
            update_state: UpdateState::Idle,
            update_notified: false,
            updater_started: false,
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
            self.report_error(tf(
                format!("{status}；保存失败：{reason}"),
                format!("{status}; save failed: {reason}"),
            ));
            return;
        }
        self.prune_icons();
        self.status = status;
    }

    /// 数据面板操作：成功弹成功 toast，落盘失败弹错误 toast。
    fn persist_toast(&mut self, status: String) {
        if self.persist
            && let Err(reason) = self.store.save()
        {
            self.report_error(tf(
                format!("{status}；保存失败：{reason}"),
                format!("{status}; save failed: {reason}"),
            ));
            return;
        }
        self.prune_icons();
        self.notify_success(status);
    }

    /// 设置开关这类不需要状态文案的保存；出错才报。
    fn save_store_quiet(&mut self) {
        if self.persist
            && let Err(reason) = self.store.save()
        {
            self.report_error(tf(
                format!("保存失败：{reason}"),
                format!("Save failed: {reason}"),
            ));
            return;
        }
        self.prune_icons();
    }

    fn save_prefs(&mut self) {
        if self.persist
            && let Err(reason) = self.prefs.save(&self.store.base)
        {
            self.report_error(tf(
                format!("保存设置失败：{reason}"),
                format!("Failed to save settings: {reason}"),
            ));
        }
    }

    /// 成功提示：状态与成功 toast。
    fn notify_success(&mut self, message: String) {
        self.toast = Some((message.clone(), ToastTone::Success));
        self.status = message;
    }

    /// 普通提示。
    fn notify_info(&mut self, message: String) {
        self.toast = Some((message.clone(), ToastTone::Info));
        self.status = message;
    }

    /// 报错：状态栏与一次性 toast 都显示，测试也能读到 `status`。
    fn report_error(&mut self, message: String) {
        self.toast = Some((message.clone(), ToastTone::Danger));
        self.status = message;
    }

    /// 展开搜索框并准备把焦点放进去。
    fn activate_search(&mut self) {
        self.search_active = true;
        self.focus_search = true;
    }

    /// 从系统读一次开机自启动状态（打开设置时用）。
    fn refresh_open_at_login(&mut self) {
        self.open_at_login = platform::open_at_login();
        self.open_at_login_loaded = true;
    }

    /// 换全局快捷键；系统拒绝时保留旧的，并把原因报出来。
    fn change_shortcut(&mut self, text: String) {
        let text = text.trim().to_string();
        let parsed = if text.is_empty() {
            None
        } else {
            match desktop::parse_shortcut(&text) {
                Some(shortcut) => Some(shortcut),
                None => {
                    self.report_error(t("快捷键格式无效", "Invalid shortcut").to_string());
                    return;
                }
            }
        };
        match self.desktop.set_shortcut(parsed) {
            Ok(()) => {
                self.prefs.shortcut = text;
                self.save_prefs();
                self.status = if self.prefs.shortcut.is_empty() {
                    t("已清除全局快捷键", "Global hotkey cleared").to_string()
                } else {
                    tf(
                        format!(
                            "已设置全局快捷键 {}",
                            shortcut_label_text(&self.prefs.shortcut)
                        ),
                        format!(
                            "Global hotkey set to {}",
                            shortcut_label_text(&self.prefs.shortcut)
                        ),
                    )
                };
            }
            Err(reason) => self.report_error(tf(
                format!("这个快捷键用不了：{reason}"),
                format!("This shortcut cannot be used: {reason}"),
            )),
        }
    }

    /// 重新从磁盘读数据文件手工改动（设置里的「刷新」）。
    fn refresh_data(&mut self) {
        if !self.store.path.exists() {
            self.report_error(t("数据文件不存在", "Data file does not exist").to_string());
            return;
        }
        let loaded = Store::open(&self.store.base);
        self.store = loaded.store;
        self.sources.borrow_mut().clear();
        self.missing.clear();
        self.fix_selection();
        if let Some(note) = loaded.note {
            self.report_error(note);
        } else {
            self.notify_success(t("已刷新数据", "Data reloaded").to_string());
        }
    }

    /// 检查所有条目的路径是否存在，缺失的格子置灰。
    fn check_availability(&mut self) {
        let mut missing = HashSet::new();
        for (guid, item) in &self.store.apps {
            if store::is_shell_target(&item.path) {
                continue;
            }
            let present = if item.path.trim().is_empty() {
                !item.working_dir.trim().is_empty()
                    && self.store.resolve(&item.working_dir).exists()
            } else {
                self.store.resolve_launch(&item.path).exists()
            };
            if !present {
                missing.insert(guid.clone());
            }
        }
        let count = missing.len();
        self.missing = missing;
        if count == 0 {
            self.notify_success(t("所有条目都可用", "All items are available").to_string());
        } else {
            self.notify_info(tf(
                format!("{count} 个条目不可用（已置灰）"),
                format!("{count} unavailable items (dimmed)"),
            ));
        }
    }

    /// 从 CLaunch.ini 迁移：把新页面追加到 store 末尾并保存。
    fn migrate_claunch(&mut self, path: PathBuf) {
        match claunch::import_into(&mut self.store, &path) {
            Ok(summary) => {
                if summary.tabs == 0 {
                    let message = t("没有可导入的页面", "No pages to import").to_string();
                    self.migrate_status = Some(message.clone());
                    self.notify_info(message);
                    return;
                }
                if let Some(first) = summary.first_section {
                    self.goto(first);
                }
                self.sources.borrow_mut().clear();
                self.missing.clear();
                self.fix_selection();
                let message = if summary.skipped > 0 {
                    tf(
                        format!(
                            "已从 CLaunch 导入 {} 页 {} 项（跳过 {} 项）",
                            summary.tabs, summary.items, summary.skipped
                        ),
                        format!(
                            "Imported {} pages, {} items from CLaunch ({} skipped)",
                            summary.tabs, summary.items, summary.skipped
                        ),
                    )
                } else {
                    tf(
                        format!("已从 CLaunch 导入 {} 页 {} 项", summary.tabs, summary.items),
                        format!(
                            "Imported {} pages, {} items from CLaunch",
                            summary.tabs, summary.items
                        ),
                    )
                };
                self.migrate_status = Some(message.clone());
                self.persist_toast(message);
            }
            Err(reason) => {
                let message = tf(
                    format!("CLaunch 迁移失败：{reason}"),
                    format!("CLaunch migration failed: {reason}"),
                );
                self.migrate_status = Some(message.clone());
                self.report_error(message);
            }
        }
    }

    /// 启动后台自动更新检查：启动 5 秒后查一次，之后每 24 小时一次。
    fn spawn_update_loop(&mut self, waker: Waker) {
        let results = Arc::clone(&self.async_results);
        let _ = std::thread::Builder::new()
            .name(String::from("updater"))
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(5));
                loop {
                    let result = updater::check();
                    if let Ok(mut list) = results.lock() {
                        list.push(AsyncMessage::UpdateChecked(result));
                    }
                    waker.wake();
                    let start = std::time::Instant::now();
                    while start.elapsed() < Duration::from_secs(86_400) {
                        std::thread::sleep(Duration::from_secs(600));
                    }
                }
            });
    }

    /// 手动检查更新。
    fn start_update_check(&mut self, ui: &Ui) {
        if matches!(
            self.update_state,
            UpdateState::Checking | UpdateState::Downloading { .. }
        ) {
            return;
        }
        self.update_state = UpdateState::Checking;
        let results = Arc::clone(&self.async_results);
        let waker = ui.waker();
        let _ = std::thread::Builder::new()
            .name(String::from("update-check"))
            .spawn(move || {
                let result = updater::check();
                if let Ok(mut list) = results.lock() {
                    list.push(AsyncMessage::UpdateChecked(result));
                }
                waker.wake();
            });
    }

    /// 下载已发现的更新并核对校验和。
    fn start_update_download(&mut self, ui: &Ui) {
        let UpdateState::Found(info) = self.update_state.clone() else {
            return;
        };
        self.update_state = UpdateState::Downloading {
            version: info.version.clone(),
        };
        let results = Arc::clone(&self.async_results);
        let waker = ui.waker();
        let _ = std::thread::Builder::new()
            .name(String::from("update-download"))
            .spawn(move || {
                let result = updater::download(&info);
                if let Ok(mut list) = results.lock() {
                    list.push(AsyncMessage::UpdateDownloaded(result));
                }
                waker.wake();
            });
    }

    /// 交给独立 PowerShell 进程等退出后替换 exe 并重启，然后退出当前程序。
    fn install_update(&mut self, ui: &mut Ui<'_>) {
        let UpdateState::Ready(downloaded) = self.update_state.clone() else {
            return;
        };
        match updater::install_after_exit(&downloaded) {
            Ok(()) => ui.quit(),
            Err(reason) => self.report_error(tf(
                format!("更新安装失败：{reason}"),
                format!("Failed to install update: {reason}"),
            )),
        }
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
        self.tab_hover = None;
        self.drag_tab_hover = None;
        self.hover_ignored_tab = None;
        self.tab_rects.clear();
        self.update_content_top();
        if self.mode == ViewMode::Scroll && old != ViewMode::Scroll {
            self.pending_scroll = Some(self.section);
        }
    }

    fn on_query_changed(&mut self) {
        self.tab_hover = None;
        self.drag_tab_hover = None;
        self.hover_ignored_tab = None;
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
        self.tab_hover = None;
        self.drag_tab_hover = None;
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

    fn is_selectable(&self, cell: CellRef) -> bool {
        self.item_at(cell).is_some()
    }

    /// 键盘导航用的页面列表：正常布局是 store 的每一页；搜索时是命中的显示节。
    fn nav_list(&self) -> Vec<(usize, Vec<CellRef>)> {
        if self.searching() {
            self.frame_sections
                .iter()
                .enumerate()
                .filter_map(|(display, &section)| {
                    self.view_cells
                        .get(display)
                        .map(|cells| (section, cells.clone()))
                })
                .collect()
        } else {
            (0..self.store.categories.len())
                .map(|section| (section, self.all_cells(section)))
                .collect()
        }
    }

    fn choose_cell(&mut self, cell: CellRef, reveal: bool) {
        self.section = cell.section;
        self.sel = Some(cell);
        if reveal {
            self.reveal_sel = true;
        }
    }

    /// 键盘方向键：在网格里走，越过行/列边界自动切到下一/上一页或卷轴节。
    /// 空白格跳过；搜索结果的显示节同样适用。
    fn move_sel(&mut self, dx: isize, dy: isize) {
        if dx == 0 && dy == 0 {
            return;
        }
        self.keyboard_nav = true;
        let list = self.nav_list();
        if list.is_empty() {
            return;
        }
        let cols = self.grid.cols.max(1) as isize;
        let current = self.sel.and_then(|sel| {
            list.iter()
                .enumerate()
                .find_map(|(display, (section, cells))| {
                    if *section != sel.section {
                        return None;
                    }
                    cells
                        .iter()
                        .position(|cell| *cell == sel)
                        .map(|index| (display, index))
                })
        });
        let Some((display, index)) = current else {
            // 没有选中或旧的选中不在了：先选当前节第一格，再选第一个有条目的节。
            let start = list
                .iter()
                .position(|(section, _)| *section == self.section)
                .unwrap_or(0);
            for step in 0..list.len() {
                let d = (start + step) % list.len();
                let cells = &list[d].1;
                if let Some(i) = cells.iter().position(|cell| self.is_selectable(*cell)) {
                    self.choose_cell(cells[i], true);
                    return;
                }
            }
            return;
        };
        let cells = &list[display].1;
        if dy != 0 {
            let len = cells.len();
            let rows = len.div_ceil(cols as usize) as isize;
            let row = index as isize / cols;
            let col = index as isize % cols;
            if (dy < 0 && row == 0) || (dy > 0 && row >= rows - 1) {
                self.cross_section(display, if dy > 0 { 1 } else { -1 }, &list);
                return;
            }
            let mut target_row = row + dy;
            while target_row >= 0 && target_row < rows {
                let start = (target_row * cols) as usize;
                let end = (((target_row + 1) * cols) as usize).min(len);
                let mut best: Option<(usize, isize)> = None;
                for (offset, cell) in cells[start..end].iter().enumerate() {
                    if !self.is_selectable(*cell) {
                        continue;
                    }
                    let distance = (offset as isize - col).abs();
                    if best.is_none_or(|(_, old)| distance < old) {
                        best = Some((start + offset, distance));
                    }
                }
                if let Some((i, _)) = best {
                    self.choose_cell(cells[i], true);
                    return;
                }
                target_row += dy;
            }
            self.cross_section(display, if dy > 0 { 1 } else { -1 }, &list);
            return;
        }
        let step = if dx > 0 { 1 } else { -1 };
        let mut index = index as isize + step;
        while index >= 0 && (index as usize) < cells.len() {
            let i = index as usize;
            if self.is_selectable(cells[i]) {
                self.choose_cell(cells[i], true);
                return;
            }
            index += step;
        }
        self.cross_section(display, step, &list);
    }

    /// 越过节的边界：跳到相邻节（到头绕回），选那一节第一格可选项。
    fn cross_section(&mut self, display: usize, delta: isize, list: &[(usize, Vec<CellRef>)]) {
        let count = list.len();
        if count < 2 {
            return;
        }
        for step in 1..=count {
            let next =
                (display as isize + delta * step as isize).rem_euclid(count as isize) as usize;
            let cells = &list[next].1;
            if let Some(i) = cells.iter().position(|cell| self.is_selectable(*cell)) {
                self.choose_cell(cells[i], true);
                return;
            }
        }
    }

    /// 启动一格里的条目；文件夹条目改为展开文件夹面板。
    fn launch_cell(&mut self, cell: CellRef) {
        let Some(item) = self.item_at(cell) else {
            self.status = t("这一格是空的，没有可启动的条目", "This cell is empty").to_string();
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
                self.missing.remove(&guid);
                self.status = tf(format!("已启动 {name}"), format!("Launched {name}"));
                if self.store.settings.auto_hide {
                    self.hide_after_launch = true;
                }
            }
            Err(reason) => {
                self.report_error(tf(
                    format!("{name} 启动不了：{reason}"),
                    format!("Could not launch {name}: {reason}"),
                ));
            }
        }
    }

    /// 启动选中的那一格。
    fn launch(&mut self) {
        if let Some(cell) = self.sel {
            self.launch_cell(cell);
        }
    }

    /// 跳到某一页并选它的第一格（Home/End、数字键用）。
    fn goto_keyboard(&mut self, index: usize) {
        self.keyboard_nav = true;
        self.goto(index);
        let section = self
            .section
            .min(self.store.categories.len().saturating_sub(1));
        let first =
            (0..self.store.slots_len(section)).find(|&slot| self.store.at(section, slot).is_some());
        match first {
            Some(slot) => self.choose_cell(CellRef { section, slot }, true),
            None => self.sel = None,
        }
    }

    /// QWERTY 键直接选当前页对应槽位的条目（空白格跳过）。
    fn select_slot(&mut self, index: usize) {
        let section = self
            .section
            .min(self.store.categories.len().saturating_sub(1));
        let cell = CellRef {
            section,
            slot: index,
        };
        if index < self.store.slots_len(section) && self.item_at(cell).is_some() {
            self.keyboard_nav = true;
            self.choose_cell(cell, true);
        }
    }

    /// Esc：开托盘时藏到托盘，否则最小化（与关闭窗口的规则一致）。
    fn put_away(&mut self, ui: &mut Ui<'_>) {
        if self.store.settings.background_on_close
            && (self.background_ready || self.desktop.can_background())
            && self.waker.is_some()
        {
            self.hide_requested = true;
            if let Some(waker) = self.waker.clone() {
                waker.wake();
            }
        } else {
            self.minimize_requested = true;
            ui.request_repaint();
        }
    }

    /// 展开文件夹面板：`prefetch` 为真时后台读目录，测试/演示同步读。
    fn open_folder_panel(&mut self, guid: &str) {
        let Some(item) = self.store.item(guid) else {
            return;
        };
        let Some(path) = folder_path_of(&self.store, item) else {
            self.status = t("这条目不是文件夹", "This item is not a folder").to_string();
            return;
        };
        let anchor = self
            .last_pointer
            .unwrap_or((self.win.0 / 2.0, self.win.1 / 2.0));
        let mut panel = FolderPanel {
            guid: guid.to_string(),
            title: item.name.clone(),
            root: path.clone(),
            path: path.clone(),
            anchor,
            entries: Vec::new(),
            error: None,
            loading: true,
            rx: None,
        };
        load_folder_into(&mut panel, path, self.prefetch, self.waker.clone());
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

    /// 后台执行一个可能阻塞的 Shell 动作；成功不再弹提示，失败才报错。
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
    fn run_async_icons(&self, ui: &Ui, jobs: Vec<IconJob>) {
        let results = Arc::clone(&self.async_results);
        let waker = ui.waker();
        let base = self.store.base.clone();
        let _ = std::thread::Builder::new()
            .name(String::from("icons-refresh"))
            .spawn(move || {
                platform::init_worker_thread();
                let mut updated = Vec::new();
                for job in jobs {
                    let stored = if job.custom {
                        crate::icons::import_custom_icon(&base, &job.path, 0)
                    } else {
                        crate::icons::export_cached_icon(&base, &job.path)
                    };
                    if let Ok(stored) = stored {
                        updated.push((job.guid, stored));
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
        let path = self.store.resolve_launch(&item.path);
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

    /// 当前页是否已有这条路径（比较解析后的路径，避免相对/绝对写法漏认）。
    fn current_section_has_path(&self, path: &str) -> bool {
        let section = self
            .section
            .min(self.store.categories.len().saturating_sub(1));
        (0..self.store.slots_len(section)).any(|slot| {
            self.store.at(section, slot).is_some_and(|item| {
                if item.path.eq_ignore_ascii_case(path) {
                    return true;
                }
                if store::is_shell_target(&item.path) || store::is_shell_target(path) {
                    return false;
                }
                self.store
                    .resolve(&item.path)
                    .to_string_lossy()
                    .eq_ignore_ascii_case(path)
            })
        })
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
            if y >= stick && y <= stick + SECTION_HEAD_H && x >= 0.0 && x < self.win.0 {
                return Some(self.frame_sections.get(display).copied().unwrap_or(display));
            }
        }
        None
    }

    /// 指针、悬停、拖放目标都从同一份几何来，状态只写一遍。
    /// 菜单或设置打开时，图标不响应悬停。
    fn update_hover(&mut self, ui: &Ui, allow: bool) {
        if !allow {
            self.hover = None;
            self.file_over = None;
            self.drag_mark = None;
            return;
        }
        let pointer = ui.input().pointer;
        self.hover = pointer.and_then(|(x, y)| self.hit(x, y));
        self.file_over = if ui.files_hovering() {
            pointer.and_then(|(x, y)| self.hit(x, y))
        } else {
            None
        };
        let drag_from = ui.drag_payload::<DragCell>().copied();
        self.drag_mark = if ui.is_dragging() && drag_from.is_some() {
            pointer.and_then(|(x, y)| {
                let cell = self.hit(x, y)?;
                let from = drag_from?;
                if from.section == cell.section && from.slot == cell.slot {
                    return None;
                }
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
            self.status = t("没有可添加的文件", "No files to add").to_string();
            return;
        }
        self.fix_selection();
        if let Some(cell) = first_cell {
            self.sel = Some(cell);
        }
        self.persist_status(tf(
            format!("已添加 {added} 项"),
            format!("Added {added} items"),
        ));
    }

    fn add_files_at_current(&mut self, paths: Vec<PathBuf>) {
        let section = self
            .section
            .min(self.store.categories.len().saturating_sub(1));
        let at = self.store.slots_len(section);
        let added = self.store.add_paths_at(section, at, &paths);
        if added.is_empty() {
            self.status = t("没有可添加的文件", "No files to add").to_string();
            return;
        }
        self.sel = Some(CellRef { section, slot: at });
        self.persist_status(tf(
            format!("已添加 {} 项", added.len()),
            format!("Added {} items", added.len()),
        ));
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
        if self.persist && !self.updater_started {
            self.updater_started = true;
            self.spawn_update_loop(waker.clone());
        }
        let events = self
            .desktop
            .poll(waker, self.store.settings.background_on_close);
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
        let now = ui.elapsed();
        ui.set_locale(i18n::locale());
        ui.set_toast_position(ToastPosition::BottomLeft);
        let context_menu_was_open = self.context_menu_open.replace(false);
        let settings_was_open = self.settings_open;
        let dialogs_were_open = ui.is_dialog_open(DIALOG_EDIT)
            || ui.is_dialog_open(DIALOG_RENAME)
            || ui.is_dialog_open(DIALOG_CONFIRM)
            || ui.is_dialog_open(DIALOG_TITLE);
        let folder_was_open = self.folder.is_some();
        let fab_was_open = self.fab_popover_open;
        let overlay_was_open = context_menu_was_open
            || settings_was_open
            || dialogs_were_open
            || folder_was_open
            || fab_was_open;
        if overlay_was_open && (ui.input().pressed || ui.input().released) {
            self.click_block = true;
        }
        if std::mem::take(&mut self.hide_after_launch)
            || std::mem::take(&mut self.minimize_requested)
        {
            ui.minimize_window();
        }
        // Esc 先关最上层的覆层，不继续触发「Esc 收起窗口」。
        if settings_was_open && ui.take_key(Key::Escape) {
            self.settings_open = false;
            ui.clear_focus();
            ui.request_repaint();
        }
        if self.folder.is_some() && ui.take_key(Key::Escape) {
            self.folder = None;
            ui.request_repaint();
        }
        self.poll_folder();
        let inbox: Vec<AsyncMessage> = self
            .async_results
            .lock()
            .map(|mut list| std::mem::take(&mut *list))
            .unwrap_or_default();
        for message in inbox {
            match message {
                AsyncMessage::Status(Ok(())) => {}
                AsyncMessage::Status(Err(reason)) => self.report_error(reason),
                AsyncMessage::Icons(updated) => {
                    let count = updated.len();
                    for (guid, stored) in updated {
                        let old = self
                            .store
                            .apps
                            .get_mut(&guid)
                            .map(|item| std::mem::replace(&mut item.icon, stored.clone()));
                        if let Some(old) = old {
                            if old != stored {
                                self.remove_icon_file(&old);
                                if !old.trim().is_empty() {
                                    self.icons.forget(&self.store.resolve(&old));
                                }
                            }
                            self.sources.borrow_mut().remove(&guid);
                        }
                    }
                    if count > 0 {
                        self.persist_toast(tf(
                            format!("已更新 {count} 个图标"),
                            format!("Updated {count} icons"),
                        ));
                    } else {
                        self.notify_info(t("没有可更新的图标", "No icons to update").to_string());
                    }
                }
                AsyncMessage::UpdateChecked(result) => match result {
                    Ok(Some(info)) => {
                        if !self.update_notified {
                            self.update_notified = true;
                            self.notify_info(tf(
                                format!("发现新版本 v{}", info.version),
                                format!("New version v{} available", info.version),
                            ));
                        }
                        self.update_state = UpdateState::Found(info);
                    }
                    Ok(None) => {
                        if !matches!(
                            self.update_state,
                            UpdateState::Found(_)
                                | UpdateState::Downloading { .. }
                                | UpdateState::Ready(_)
                        ) {
                            self.update_state = UpdateState::Latest;
                        }
                    }
                    Err(reason) => {
                        if !matches!(
                            self.update_state,
                            UpdateState::Found(_)
                                | UpdateState::Downloading { .. }
                                | UpdateState::Ready(_)
                        ) {
                            self.update_state = UpdateState::Failed(reason);
                        }
                    }
                },
                AsyncMessage::UpdateDownloaded(result) => match result {
                    Ok(downloaded) => self.update_state = UpdateState::Ready(downloaded),
                    Err(reason) => {
                        self.update_state = UpdateState::Failed(reason.clone());
                        self.report_error(tf(
                            format!("更新下载失败：{reason}"),
                            format!("Failed to download update: {reason}"),
                        ));
                    }
                },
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
        if let Some((message, tone)) = self.toast.take() {
            match tone {
                ToastTone::Success => {
                    ui.toast(message).success();
                }
                ToastTone::Danger => {
                    ui.toast(message).danger();
                }
                ToastTone::Info => {
                    ui.toast(message);
                }
            }
        }
        self.window_hwnd = Self::owner_hwnd(ui);
        platform::clear_maximize_box(self.window_hwnd);
        if self.window_hwnd != 0 && self.window_icon_hwnd != self.window_hwnd {
            self.window_icon_hwnd = self.window_hwnd;
            let (w, h) = self.window_icon.size();
            platform::set_window_icon(self.window_hwnd, w, h, self.window_icon.rgba());
        }
        let title = self.window_title();
        ui.set_title(&title);
        self.desktop.set_title(&title);
        let accent_changed = self.applied_accent.as_deref() != Some(self.prefs.accent.as_str());
        let theme_changed = self.applied_theme != Some(self.prefs.theme);
        if accent_changed {
            let motion = ui.theme().motion;
            let light = self.prefs.theme_with_accent(false, motion);
            let dark = self.prefs.theme_with_accent(true, motion);
            ui.set_themes(light, dark);
            self.applied_accent = Some(self.prefs.accent.clone());
        }
        if theme_changed || accent_changed {
            self.applied_theme = Some(self.prefs.theme);
            ui.set_appearance(self.prefs.theme.appearance());
        }
        if self.applied_always_on_top != Some(self.store.settings.always_on_top) {
            self.applied_always_on_top = Some(self.store.settings.always_on_top);
            ui.set_always_on_top(self.store.settings.always_on_top);
        }
        if self.applied_skip_taskbar != Some(self.prefs.tray_only) {
            self.applied_skip_taskbar = Some(self.prefs.tray_only);
            platform::set_skip_taskbar(Self::owner_hwnd(ui), self.prefs.tray_only);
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
        if let Some(paths) = ui
            .file_dialog_result(DIALOG_EDIT_PATH)
            .map(<[PathBuf]>::to_vec)
            && let Some(path) = paths.into_iter().next()
            && let Some(edit) = self.edit.as_mut()
        {
            edit.path = path.to_string_lossy().into_owned();
        }
        if let Some(paths) = ui
            .file_dialog_result(DIALOG_CLAUNCH)
            .map(<[PathBuf]>::to_vec)
            && let Some(path) = paths.into_iter().next()
        {
            self.migrate_claunch(path);
        }
        if let Some(paths) = ui
            .file_dialog_result(DIALOG_APP_ICON)
            .map(<[PathBuf]>::to_vec)
            && let Some(path) = paths.into_iter().next()
        {
            self.set_app_icon_from_file(&path, 0);
        }
        let dropped = ui.dropped_files().to_vec();
        if !dropped.is_empty() {
            let pointer = ui.input().pointer;
            self.add_dropped_files(dropped, pointer);
        }

        self.fix_selection();
        self.win = ui.window_size();
        if self.place_window {
            self.place_window = false;
            let at_cursor = self.prefs.window_position == WindowPosition::Cursor;
            let reposition = matches!(
                self.prefs.window_position,
                WindowPosition::Cursor | WindowPosition::Center
            );
            if reposition
                && let Some((x, y)) = platform::place_window(self.win.0, self.win.1, at_cursor)
            {
                ui.set_window_position(x, y);
            }
        }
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
        let pointer = ui.input().pointer;
        if pointer != self.last_pointer {
            self.last_pointer = pointer;
            self.keyboard_nav = false;
        }
        let overlays_open = overlay_was_open;
        let block_main = overlay_was_open || self.click_block;
        self.update_hover(ui, !overlays_open);
        if !self.keyboard_nav && !overlays_open {
            if let Some(cell) = self.hover {
                if self.item_at(cell).is_some() {
                    self.section = cell.section;
                    self.sel = Some(cell);
                } else {
                    self.sel = None;
                }
            } else if pointer.is_some() {
                self.sel = None;
            }
        }
        self.suppress_scroll = !overlays_open && self.handle_wheel(ui);

        let mut actions = Vec::new();
        let mut search_response = None;
        let block_fab = context_menu_was_open
            || settings_was_open
            || dialogs_were_open
            || folder_was_open
            || (self.click_block && !fab_was_open);
        ui.column().fill().children(|ui| {
            let search = top_bar(self, ui, &c, &mut actions, block_main);
            if let Some(response) = &search
                && self.focus_search
            {
                self.focus_search = false;
                ui.focus(response);
            }
            search_response = search;
            hairline(ui, &c, TOP_BAR_H - 1.0);
            if self.effective_scroll() {
                scroll_view(self, ui, &c, &mut actions, block_main);
            } else {
                paged(self, ui, &c, &mut actions, block_main);
            }
            floating_add(self, ui, &c, &mut actions, block_fab);
        });

        dialogs(self, ui, settings_was_open);
        folder_panel(self, ui);
        keys(self, ui, search_response.as_ref(), overlay_was_open);
        self.apply_actions(ui, actions);
        if ui.input().released || (!ui.input().down && !ui.input().pressed) {
            self.click_block = false;
        }
        if self.hide_after_launch || self.minimize_requested {
            ui.request_repaint();
        }

        // 拖动时跟着指针的小卡片：图标 + 名称（页面拖动显示页名）。
        if let Some(drag) = ui.drag_payload::<DragCell>().copied() {
            let item = self.store.at(drag.section, drag.slot);
            let label = item.map_or_else(
                || t("空白格", "Empty slot").to_string(),
                |item| item.name.clone(),
            );
            let icon = item.and_then(|item| self.icon_of(item));
            let run_as_admin = item.is_some_and(|item| item.run_as_admin);
            ui.drag_preview(|ui| {
                ui.row().gap(8.0).items_center().children(|ui| {
                    match icon.as_ref() {
                        Some(bitmap) => {
                            ui.image(bitmap).size(24.0, 24.0);
                        }
                        None => {
                            ui.container(
                                Style::row()
                                    .size(24.0, 24.0)
                                    .items_center()
                                    .justify_center()
                                    .bg(placeholder_color(&label))
                                    .rounded(7.0),
                            )
                            .children(|ui| {
                                let initial = label.chars().next().unwrap_or('?');
                                ui.text(format_args!("{initial}"))
                                    .text_size(12.0)
                                    .text_color(Color::hex(0xffffff));
                            });
                        }
                    }
                    ui.column().gap(2.0).children(|ui| {
                        ui.text(label.as_str()).text_size(12.5).font_medium();
                        if run_as_admin {
                            ui.text(t("以管理员身份运行", "Run as administrator"))
                                .text_size(10.5)
                                .muted();
                        }
                    });
                });
            });
        } else if let Some(drag) = ui.drag_payload::<PageDrag>().copied() {
            let label = self
                .store
                .categories
                .get(drag.index)
                .map(|category| category.name.clone())
                .unwrap_or_default();
            ui.drag_preview(|ui| {
                ui.row().gap(8.0).items_center().children(|ui| {
                    ui.icon(IconName::Folder).size(18.0);
                    ui.text(label.as_str()).text_size(12.5).font_medium();
                });
            });
        }
    }
}

impl Launcher {
    fn show_main(&mut self, app: &mut AppControl<'_>) {
        if app.windows().contains(&Window::MAIN) {
            app.focus_window(Window::MAIN);
            self.place_window = true;
        } else {
            app.open_window(
                Window::MAIN,
                desktop::window_options(&self.prefs, &self.store.base),
            );
        }
    }

    /// 滚轮翻页（只用于分页布局）：返回是否吃掉了这次滚轮（吃了就还原滚动区偏移）。
    fn handle_wheel(&mut self, ui: &Ui) -> bool {
        if self.searching() || self.mode != ViewMode::Paged || self.fab_popover_open {
            self.wheel_sum = 0.0;
            return false;
        }
        let input = ui.input();
        if input.scroll != 0.0 {
            self.keyboard_nav = false;
        }
        if input.command || input.touch_scroll || input.scroll == 0.0 {
            self.wheel_sum = 0.0;
            return false;
        }
        let shift = input.shift;
        let wants_pages = if shift {
            !self.prefs.wheel_pages
        } else {
            self.prefs.wheel_pages
        };
        if !wants_pages {
            self.wheel_sum = 0.0;
            return false;
        }
        let delta = input.scroll;
        let sign = if delta > 0.0 { 1.0 } else { -1.0 };
        if self.wheel_sum.signum() != sign {
            self.wheel_sum = 0.0;
        }
        self.wheel_sum += delta;
        if self.wheel_sum.abs() < 40.0 {
            return true;
        }
        self.wheel_sum = 0.0;
        let count = self.store.categories.len();
        if count < 2 {
            return true;
        }
        let delta = sign as isize;
        let next = ((self.section as isize + delta).rem_euclid(count as isize)) as usize;
        if self.mode == ViewMode::Paged {
            self.paged_offset = 0.0;
            if let Some((x, y)) = input.pointer
                && let Some(index) = self.tab_rects.iter().position(|rect| rect.contains(x, y))
            {
                self.hover_ignored_tab = Some(index);
            }
        }
        self.goto(next);
        true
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
                self.persist_status(t("已移动条目", "Item moved").to_string());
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
                self.persist_status(tf(
                    format!("已移到「{dest_name}」"),
                    format!("Moved to “{dest_name}”"),
                ));
            }
        }
    }

    /// 把一格拖到某一页末尾（拖到页签、节标题或空白区域）。
    fn drop_cell_to_section(&mut self, from: DragCell, section: usize) {
        if section >= self.store.categories.len() {
            return;
        }
        if from.section == section && from.slot + 1 == self.store.slots_len(section) {
            return;
        }
        let at = self.store.slots_len(section);
        let dest_name = self.store.categories[section].name.clone();
        if self
            .store
            .move_slot_to(from.section, from.slot, section, at)
        {
            let slot = at.min(self.store.slots_len(section).saturating_sub(1));
            self.sel = Some(CellRef { section, slot });
            self.fix_selection();
            self.persist_status(tf(
                format!("已移到「{dest_name}」"),
                format!("Moved to “{dest_name}”"),
            ));
        }
    }

    /// 把一格拖到页签上：移到目标页末尾；按住 Ctrl 复制，落在当前页默认不动。
    fn drop_cell_on_tab(&mut self, from: DragCell, section: usize, copy: bool) {
        if section >= self.store.categories.len() {
            return;
        }
        let dest_name = self.store.categories[section].name.clone();
        if copy {
            let at = self.store.slots_len(section);
            if self
                .store
                .duplicate_item_to(from.section, from.slot, section, at)
                .is_some()
            {
                let slot = at.min(self.store.slots_len(section).saturating_sub(1));
                self.sel = Some(CellRef { section, slot });
                self.fix_selection();
                self.persist_status(tf(
                    format!("已复制到「{dest_name}」"),
                    format!("Copied to “{dest_name}”"),
                ));
            }
            return;
        }
        if from.section == section {
            return;
        }
        self.drop_cell_to_section(from, section);
    }

    fn apply_actions(&mut self, ui: &mut Ui<'_>, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Activate(cell) => activate(self, cell),
                Action::Launch(cell) => self.launch_cell(cell),
                Action::DropCell { from, to, after } => self.drop_cell(from, to, after),
                Action::DropCellToSection { from, section } => {
                    self.drop_cell_to_section(from, section)
                }
                Action::DropCellOnTab {
                    from,
                    section,
                    copy,
                } => self.drop_cell_on_tab(from, section, copy),
                Action::PickFiles => {
                    ui.show_file_dialog(
                        DIALOG_ADD_FILES,
                        FileDialog::open_files().title(t("添加文件", "Add files")),
                    );
                }
                Action::NewCategory => {
                    let name = t("新页面", "New page").to_string();
                    let index = self.store.add_category(&name);
                    self.goto(index);
                    self.persist_status(tf(
                        format!("已新建页面「{name}」"),
                        format!("Created page “{name}”"),
                    ));
                }
                Action::DuplicateCategory { index } => {
                    if let Some(new_index) = self.store.duplicate_category(index) {
                        let name = self.store.categories[new_index].name.clone();
                        self.goto(new_index);
                        self.persist_status(tf(
                            format!("已复制页面「{name}」"),
                            format!("Duplicated page “{name}”"),
                        ));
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
                            self.persist_status(tf(
                                format!("已删除页面「{name}」"),
                                format!("Deleted page “{name}”"),
                            ));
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
                        self.persist_status(t("已创建副本", "Copy created").to_string());
                    }
                }
                Action::InsertBlank { cell } => {
                    if self.store.insert_blank(cell.section, cell.slot) {
                        self.sel = Some(cell);
                        self.persist_status(t("已插入空白格", "Inserted empty slot").to_string());
                    }
                }
                Action::DeleteBlank { cell } => {
                    if self.store.delete_blank(cell.section, cell.slot) {
                        self.fix_selection();
                        self.persist_status(t("已删除空白格", "Removed empty slot").to_string());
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
                    self.run_async(ui, move || platform::open_containing(&target, 0));
                }
                Action::SystemMenu { path } => {
                    let owner = Self::owner_hwnd(ui);
                    let target = path.clone();
                    self.run_async(ui, move || platform::show_system_menu(&target, owner));
                }
                Action::ShowProperties { path } => {
                    let owner = Self::owner_hwnd(ui);
                    let target = path.clone();
                    self.run_async(ui, move || platform::show_properties(&target, owner));
                }
                Action::OpenFolderPanel { guid } => self.open_folder_panel(&guid),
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
                                self.persist_status(tf(
                                    format!("已添加 {name}"),
                                    format!("Added {name}"),
                                ));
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
                        self.persist_status(tf(format!("已添加 {name}"), format!("Added {name}")));
                    }
                }
                Action::LocatePath { path } => {
                    let section = self
                        .section
                        .min(self.store.categories.len().saturating_sub(1));
                    if let Some(slot) = (0..self.store.slots_len(section)).find(|&slot| {
                        self.store
                            .at(section, slot)
                            .is_some_and(|item| item.path.eq_ignore_ascii_case(&path))
                    }) {
                        self.keyboard_nav = true;
                        self.choose_cell(CellRef { section, slot }, true);
                    }
                }
                Action::AddRunningWindow { name, path } => {
                    let section = self
                        .section
                        .min(self.store.categories.len().saturating_sub(1));
                    if let Some(slot) = (0..self.store.slots_len(section)).find(|&slot| {
                        self.store
                            .at(section, slot)
                            .is_some_and(|item| item.path.eq_ignore_ascii_case(&path))
                    }) {
                        self.choose_cell(CellRef { section, slot }, true);
                        self.status = tf(
                            format!("已在当前页：{name}"),
                            format!("Already on this page: {name}"),
                        );
                    } else {
                        let stored_path = if store::is_shell_target(&path) {
                            path.clone()
                        } else {
                            self.store.stored(Path::new(&path))
                        };
                        let working_dir = Path::new(&path)
                            .parent()
                            .filter(|_| !store::is_shell_target(&path))
                            .map(|dir| self.store.stored(dir))
                            .unwrap_or_default();
                        let item = AppItem {
                            guid: store::new_guid(),
                            name: name.clone(),
                            path: stored_path,
                            working_dir,
                            ..AppItem::default()
                        };
                        let at = self.store.slots_len(section);
                        if self.store.insert_item(section, at, item).is_some() {
                            self.choose_cell(CellRef { section, slot: at }, true);
                            self.persist_status(tf(
                                format!("已添加 {name}"),
                                format!("Added {name}"),
                            ));
                        }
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
            self.persist_status(tf(
                format!("已复制页面「{name}」"),
                format!("Duplicated page “{name}”"),
            ));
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
        self.persist_status(t("已调整页面顺序", "Page order updated").to_string());
    }

    fn update_all_icons(&mut self, ui: &Ui) {
        let mut jobs = Vec::new();
        for (guid, item) in &self.store.apps {
            if !item.icon.trim().is_empty() && !crate::icons::allowed_icon(&item.icon) {
                let path = self.store.resolve(&item.icon);
                jobs.push(IconJob {
                    guid: guid.clone(),
                    path,
                    custom: true,
                });
            } else if crate::icons::is_auto_icon(&item.icon) {
                let path = if !item.link.trim().is_empty() {
                    self.store.resolve(&item.link)
                } else if !item.path.trim().is_empty() {
                    if store::is_shell_namespace(&item.path) {
                        PathBuf::from(&item.path)
                    } else {
                        self.store.resolve_launch(&item.path)
                    }
                } else {
                    PathBuf::new()
                };
                if !path.as_os_str().is_empty() {
                    jobs.push(IconJob {
                        guid: guid.clone(),
                        path,
                        custom: false,
                    });
                }
            }
        }
        if jobs.is_empty() {
            self.notify_info(t("没有可更新的图标", "No icons to update").to_string());
            return;
        }
        self.run_async_icons(ui, jobs);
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
    let path = store.resolve_launch(&raw);
    path.is_dir().then_some(path)
}

/// 读文件夹面板的一层子项：目录在前，名字不区分大小写排序，最多 500 项。
fn read_folder_entries(path: &Path) -> Result<Vec<FolderEntry>, String> {
    let reader = std::fs::read_dir(path).map_err(|e| {
        tf(
            format!("读不出文件夹：{e}"),
            format!("Cannot read folder: {e}"),
        )
    })?;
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

/// 重新读某个目录进文件夹面板（后台线程；测试/演示同步读）。
fn load_folder_into(panel: &mut FolderPanel, dir: PathBuf, prefetch: bool, waker: Option<Waker>) {
    panel.path = dir;
    panel.entries.clear();
    panel.error = None;
    panel.loading = true;
    panel.rx = None;
    let path = panel.path.clone();
    if prefetch {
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
            panel.error = Some(t("起不了读目录线程", "Could not start folder reader").to_string());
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
}

/// 文件夹浮层（参考 MyGo Launcher）：以指针为中心弹出，可进入子目录、返回上级、打开文件或
/// 在资源管理器中打开；点击外面或 Esc 关闭。子项用异步图标，右键弹系统菜单。
fn folder_panel(app: &mut Launcher, ui: &mut Ui<'_>) {
    let Some(mut panel) = app.folder.take() else {
        return;
    };
    let c = colors(ui);
    let (win_w, win_h) = app.win;
    let margin = 8.0;
    let panel_w = 320.0f32.min((win_w - 2.0 * margin).max(0.0));
    let row_h = 32.0;
    let chrome = 56.0;
    let rows_cap = ((win_h - 2.0 * margin - chrome) / row_h).floor().max(1.0) as usize;
    let rows = rows_cap.min(panel.entries.len().max(1)).min(10);
    let list_h = rows as f32 * row_h;
    let panel_h = chrome + list_h;
    let left =
        (panel.anchor.0 - panel_w / 2.0).clamp(margin, (win_w - panel_w - margin).max(margin));
    let top =
        (panel.anchor.1 - panel_h / 2.0).clamp(margin, (win_h - panel_h - margin).max(margin));
    let rect = Rect::new(left, top, panel_w, panel_h);
    let close = ui.input().pressed
        && ui
            .input()
            .pointer
            .is_some_and(|(x, y)| !rect.contains(x, y));
    let mut navigate: Option<PathBuf> = None;
    let mut open_path: Option<PathBuf> = None;
    let mut open_dir: Option<PathBuf> = None;
    let is_root = panel.path == panel.root;
    let title = if is_root {
        panel.title.clone()
    } else {
        panel
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| panel.path.to_string_lossy().into_owned())
    };
    let root_icon = if is_root {
        app.store
            .item(&panel.guid)
            .and_then(|item| app.icon_of(item))
    } else {
        None
    };
    let entries = panel.entries.clone();
    let entry_icons: Vec<Option<Bitmap>> = entries
        .iter()
        .map(|entry| app.icons.get(&entry.path))
        .collect();
    let mut sys_menu: Option<PathBuf> = None;
    if !close {
        ui.overlay(Place::At(left, top)).children(|ui| {
            ui.container(
                Style::column()
                    .w(panel_w)
                    .h(panel_h)
                    .p(6.0)
                    .gap(4.0)
                    .bg(c.bg)
                    .border(1.0, c.border)
                    .rounded(12.0)
                    .shadow(
                        30.0,
                        12.0,
                        Color::hex(0x000000).alpha(if c.dark { 0.5 } else { 0.22 }),
                    ),
            )
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .h(32.0)
                    .gap(4.0)
                    .items_center()
                    .children(|ui| {
                        if !is_root {
                            if ui
                                .button("")
                                .icon(IconName::ArrowLeft)
                                .small()
                                .ghost()
                                .icon_only()
                                .aria_label(t("上级文件夹", "Parent folder"))
                                .tooltip(t("上级文件夹", "Parent folder"))
                                .clicked()
                                && let Some(parent) = panel.path.parent()
                            {
                                navigate = Some(parent.to_path_buf());
                            }
                        } else {
                            ui.container(
                                Style::row().w(22.0).h(22.0).items_center().justify_center(),
                            )
                            .children(|ui| match root_icon.as_ref() {
                                Some(bitmap) => {
                                    ui.image(bitmap).size(18.0, 18.0);
                                }
                                None => {
                                    ui.icon(IconName::Folder).size(16.0).text_color(c.muted_fg);
                                }
                            });
                        }
                        ui.text(title.as_str())
                            .text_size(13.0)
                            .font_semibold()
                            .line_clamp(1)
                            .w_fill();
                        if ui
                            .button("")
                            .icon(IconName::ExternalLink)
                            .small()
                            .ghost()
                            .icon_only()
                            .aria_label(t("在资源管理器中打开", "Open in Explorer"))
                            .tooltip(t("在资源管理器中打开", "Open in Explorer"))
                            .clicked()
                        {
                            open_dir = Some(panel.path.clone());
                        }
                    });
                ui.container(Style::row().w_fill().h(1.0).mx(4.0).bg(c.border));
                if panel.loading {
                    ui.row()
                        .h(row_h)
                        .px(8.0)
                        .gap(8.0)
                        .items_center()
                        .children(|ui| {
                            ui.spinner();
                            ui.text(t("正在读取…", "Reading…")).text_sm().muted();
                        });
                } else if let Some(error) = panel.error.as_deref() {
                    ui.row().h(row_h).px(8.0).items_center().children(|ui| {
                        ui.text(t("无法读取这个文件夹", "Cannot read this folder"))
                            .text_sm()
                            .muted()
                            .tooltip(error);
                    });
                } else if entries.is_empty() {
                    ui.row().h(row_h).px(8.0).items_center().children(|ui| {
                        ui.text(t("这个文件夹是空的", "This folder is empty"))
                            .text_sm()
                            .muted();
                    });
                } else {
                    ui.scroll().w_fill().h(list_h).children(|ui| {
                        ui.column().w_fill().gap(0.0).children(|ui| {
                            for (index, entry) in entries.iter().enumerate() {
                                let icon: IconSource =
                                    match entry_icons.get(index).and_then(|bitmap| bitmap.as_ref())
                                    {
                                        Some(bitmap) => IconSource::from(bitmap),
                                        None if entry.is_dir => IconName::Folder.into(),
                                        None => IconName::File.into(),
                                    };
                                let response = ui
                                    .button(entry.name.as_str())
                                    .ghost()
                                    .small()
                                    .w_fill()
                                    .icon(icon)
                                    .tooltip(entry.path.to_string_lossy())
                                    .response();
                                if response.clicked() {
                                    if entry.is_dir {
                                        navigate = Some(entry.path.clone());
                                    } else {
                                        open_path = Some(entry.path.clone());
                                    }
                                }
                                if response.secondary_clicked() {
                                    sys_menu = Some(entry.path.clone());
                                }
                            }
                        });
                    });
                }
            });
        });
    }
    if close {
        app.folder = None;
        return;
    }
    if let Some(dir) = navigate {
        load_folder_into(&mut panel, dir, app.prefetch, app.waker.clone());
        app.folder = Some(panel);
        ui.request_repaint();
        return;
    }
    if let Some(dir) = open_dir {
        let target = dir.to_string_lossy().into_owned();
        app.run_async(ui, move || platform::open_containing(&target, 0));
        app.folder = None;
        return;
    }
    if let Some(path) = sys_menu {
        let target = path.to_string_lossy().into_owned();
        app.run_async(ui, move || platform::show_system_menu(&target, 0));
    }
    if let Some(path) = open_path {
        let target = path.to_string_lossy().into_owned();
        if let Err(reason) = launch::start_path(&target, "", "") {
            app.report_error(tf(
                format!("启动不了：{reason}"),
                format!("Could not launch: {reason}"),
            ));
        } else if app.store.settings.auto_hide {
            app.hide_after_launch = true;
        }
        app.folder = None;
        return;
    }
    app.folder = Some(panel);
}

/// 右下角的圆形添加按钮（FAB）：系统常用位置、当前运行中的窗口、添加文件、新建条目/页面。
/// 弹出菜单与右键菜单同一套紧凑样式，右键二级列表可显示系统位置与运行窗口的程序图标。
fn floating_add(
    app: &mut Launcher,
    ui: &mut Ui<'_>,
    c: &Colors,
    actions: &mut Vec<Action>,
    block: bool,
) {
    let accent_fg = ui.theme().accent_foreground;
    let mut open_now = false;
    ui.container(
        Style::row()
            .absolute()
            .right(12.0)
            .bottom(12.0)
            .size(62.0, 62.0),
    )
    .children(|ui| {
        let response = ui
            .canvas(62.0, 62.0)
            .focusable()
            .aria_role(Role::Button)
            .aria_label(t("添加", "Add"))
            .paint(|p| {
                let response = p.response();
                let hovered = response.hovered() || response.focused();
                let pressed = response.pressed();
                let base = c.accent;
                let fill = if pressed {
                    base.mix(Color::hex(0x000000), 0.18)
                } else if hovered {
                    base.mix(Color::hex(0xffffff), 0.14)
                } else {
                    base
                };
                // 轻微阴影留在 62×62 画布内，不会被裁剪。
                let black = Color::hex(0x000000);
                for (spread, dy, alpha) in [(3.0, 4.0, 0.025), (1.0, 3.0, 0.04)] {
                    p.rounded(
                        Rect::new(
                            8.0 - spread,
                            4.0 + dy - 1.0,
                            46.0 + spread * 2.0,
                            46.0 + spread * 2.0,
                        ),
                        23.0 + spread,
                        black.alpha(alpha),
                    );
                }
                p.rounded(Rect::new(8.0, 4.0, 46.0, 46.0), 23.0, fill);
                p.icon(IconName::Plus, Rect::new(21.0, 17.0, 20.0, 20.0), accent_fg);
            });
        let shown = if block {
            None
        } else {
            ui.dropdown_menu(&response)
                .side(Side::Top)
                .align(Align::End)
                .children(|ui| {
                    if app.mode == ViewMode::Scroll
                        && ui
                            .menu_item(t("新建页面", "New page"))
                            .icon(IconName::FolderPlus)
                            .clicked()
                    {
                        actions.push(Action::NewCategory);
                    }
                    ui.submenu(t("系统常用", "System places"))
                        .icon(IconName::Folder)
                        .children(|ui| {
                            for (name_zh, name_en, path) in SHELL_LOCATIONS {
                                let name = t(name_zh, name_en);
                                let existing = app.current_section_has_path(path);
                                let icon = if existing {
                                    IconName::Check
                                } else {
                                    IconName::Folder
                                };
                                if ui.menu_item(name).icon(icon).clicked() {
                                    if existing {
                                        actions.push(Action::LocatePath {
                                            path: path.to_string(),
                                        });
                                    } else {
                                        actions.push(Action::AddLocation {
                                            section: app.section,
                                            slot: None,
                                            name,
                                            path,
                                        });
                                    }
                                }
                            }
                        });
                    ui.submenu(t("运行中的窗口", "Running windows"))
                        .icon(IconName::WindowMaximize)
                        .children(|ui| {
                            if !app.fab_windows_loaded {
                                app.fab_windows = platform::running_windows();
                                app.fab_windows_loaded = true;
                            }
                            if app.fab_windows.is_empty() {
                                ui.menu_label(t("没有运行中的窗口", "No running windows"));
                            } else {
                                let windows = app.fab_windows.clone();
                                for win in windows {
                                    let existing = app.current_section_has_path(&win.path);
                                    let description = if existing {
                                        format!(
                                            "{} · {}",
                                            win.title,
                                            t("已在当前页", "Already on this page")
                                        )
                                    } else {
                                        win.title.clone()
                                    };
                                    let icon = app.icons.get(Path::new(&win.path));
                                    let item =
                                        ui.menu_item(win.name.as_str()).description(description);
                                    let item = match icon.as_ref() {
                                        Some(bitmap) => item.icon(bitmap),
                                        None => item.icon(IconName::WindowMaximize),
                                    };
                                    if item.clicked() {
                                        if existing {
                                            actions.push(Action::LocatePath { path: win.path });
                                        } else {
                                            actions.push(Action::AddRunningWindow {
                                                name: win.name,
                                                path: win.path,
                                            });
                                        }
                                    }
                                }
                            }
                        });
                    ui.menu_separator();
                    if ui
                        .menu_item(t("添加文件", "Add files"))
                        .icon(IconName::FilePlus)
                        .clicked()
                    {
                        actions.push(Action::PickFiles);
                    }
                    if ui
                        .menu_item(t("新建条目", "New item"))
                        .icon(IconName::Plus)
                        .clicked()
                    {
                        actions.push(Action::OpenCreate {
                            section: app.section,
                            slot: None,
                        });
                    }
                })
        };
        open_now = shown.is_some();
        if !open_now {
            app.fab_windows.clear();
            app.fab_windows_loaded = false;
        }
    });
    app.fab_popover_open = open_now;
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
        .py(6.0)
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

/// 设置面板的一组（Winc 风格）：小标题 + 圆角浅底分组，组内各行分隔。
fn setting_group(ui: &mut Ui<'_>, title: Option<&str>, rows: impl FnOnce(&mut Ui<'_>)) {
    if let Some(title) = title {
        ui.container(Style::row().w_fill().pt(10.0).pb(2.0).pl(4.0))
            .children(|ui| {
                ui.text(title).text_size(12.0).font_semibold().muted();
            });
    }
    let c = colors(ui);
    let group_bg = if c.dark {
        c.bg.mix(c.fg, 0.045)
    } else {
        c.bg.mix(c.fg, 0.03)
    };
    ui.container(
        Style::column()
            .w_fill()
            .bg(group_bg)
            .rounded(10.0)
            .px(14.0)
            .py(2.0),
    )
    .children(|ui| {
        ui.column().w_fill().gap(0.0).children(rows);
    });
}

/// 设置里的开关：不画重复的右边文字，读屏名称仍保留。
fn switch_row(ui: &mut Ui<'_>, value: &mut bool, label: &str, disabled: bool) -> bool {
    let switch = ui.switch(value, "").aria_label(label);
    let switch = if disabled {
        switch.disabled(true)
    } else {
        switch
    };
    switch.changed()
}

/// 对话框：打开状态由 CPUI 按键保存，草稿与目标留在 `Launcher` 上。
fn dialogs(app: &mut Launcher, ui: &mut Ui<'_>, settings_was_open: bool) {
    let owner_hwnd = Launcher::owner_hwnd(ui);
    let base = app.store.base.clone();
    let mut close_edit = false;
    let mut save_edit = false;
    let mut edit_refresh_icon = false;
    let mut edit_outcome = None;
    if let Some(edit) = app.edit.as_mut() {
        let title = match edit.target {
            EditTarget::New { .. } => t("添加条目", "Add item"),
            EditTarget::Edit { .. } => t("编辑条目", "Edit item"),
        };
        edit_outcome = ui.dialog(DIALOG_EDIT).title(title).children(|ui| {
            let mut cancel = false;
            let mut save = false;
            let mut error = edit.error.clone();
            ui.field(t("名称", "Name")).children(|ui| {
                ui.text_input(&mut edit.name)
                    .placeholder(t("留空则用文件名", "Defaults to file name"))
                    .autofocus();
            });
            ui.field(t("路径", "Path"))
                .required()
                .when_some(error.take(), |f, e| f.error(e))
                .children(|ui| {
                    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                        ui.text_input(&mut edit.path)
                            .placeholder(t(
                                "程序、文件、文件夹或命令",
                                "Program, file, folder or command",
                            ))
                            .w_fill();
                        if ui
                            .button(t("选择…", "Browse…"))
                            .outline()
                            .small()
                            .aria_label(t("选择文件", "Choose file"))
                            .clicked()
                        {
                            ui.show_file_dialog(
                                DIALOG_EDIT_PATH,
                                FileDialog::open_file().title(t("选择文件", "Choose file")),
                            );
                        }
                    });
                });
            ui.field(t("参数", "Arguments")).children(|ui| {
                ui.text_input(&mut edit.args);
            });
            ui.field(t("工作目录", "Working directory")).children(|ui| {
                ui.text_input(&mut edit.working_dir)
                    .placeholder(t("留空则不指定", "Optional"));
            });
            ui.field(t("图标", "Icon")).children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text_input(&mut edit.icon)
                        .placeholder(t("留空则自动取图标", "Automatic if empty"))
                        .w_fill();
                    let takes_index = store::is_icon_index_target(&edit.icon);
                    if takes_index {
                        ui.text(t("序号", "Index")).text_sm().muted();
                        ui.text_input(&mut edit.icon_index)
                            .small()
                            .w(52.0)
                            .aria_label(t("图标序号", "Icon index"));
                    }
                    if ui
                        .button(t("选择…", "Browse…"))
                        .outline()
                        .small()
                        .aria_label(t("选择图标", "Choose icon"))
                        .clicked()
                    {
                        ui.show_file_dialog(
                            DIALOG_ICON,
                            FileDialog::open_file()
                                .title(t("选择图标", "Choose icon"))
                                .filter(
                                    t("图片与图标", "Images and icons"),
                                    &["png", "ico", "exe", "dll", "cpl", "scr"],
                                ),
                        );
                    }
                    if ui
                        .button(t("系统图标…", "System icon…"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let index = edit.icon_index.trim().parse().unwrap_or(0);
                        let (start, index) = icon_picker_start(&base, &edit.icon, index);
                        if let Some((path, picked)) =
                            platform::pick_icon_dialog(owner_hwnd, &start, index)
                        {
                            edit.icon = path;
                            edit.icon_index = picked.to_string();
                        }
                    }
                    if ui.button(t("清除", "Clear")).outline().small().clicked() {
                        edit.icon.clear();
                        edit.icon_index = String::from("0");
                    }
                    if ui
                        .button(t("更新图标", "Refresh icon"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        edit_refresh_icon = true;
                    }
                });
            });
            ui.checkbox(
                &mut edit.run_as_admin,
                t("以管理员身份运行", "Run as administrator"),
            );
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(t("取消", "Cancel")).outline().clicked() {
                    cancel = true;
                }
                if ui.button(t("保存", "Save")).primary().clicked() {
                    save = true;
                }
            });
            (cancel, save)
        });
    }
    if edit_refresh_icon {
        refresh_edit_icon(app);
    }
    if let Some((cancel, save)) = edit_outcome {
        if cancel {
            close_edit = true;
            app.edit = None;
            app.prune_icons();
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
        app.prune_icons();
    }

    let mut close_rename = false;
    let mut save_rename = false;
    let mut rename_outcome = None;
    if let Some(rename) = app.rename.as_mut() {
        let title = match rename.target {
            RenameTarget::Item { .. } => t("重命名条目", "Rename item"),
            RenameTarget::Category { .. } => t("重命名页面", "Rename page"),
        };
        rename_outcome = ui.dialog(DIALOG_RENAME).title(title).children(|ui| {
            let mut cancel = false;
            let mut save = false;
            let mut error = rename.error.clone();
            match rename.target {
                RenameTarget::Category { .. } => {
                    // 页面改名保持极简：只有输入框，不要「名称」标签和必填星号。
                    let submitted = ui
                        .text_input(&mut rename.name)
                        .aria_label(t("页面名称", "Page name"))
                        .autofocus()
                        .w_fill()
                        .submitted();
                    if submitted {
                        save = true;
                    }
                    if let Some(e) = error.take() {
                        let danger = ui.theme().danger;
                        ui.text(e).text_sm().text_color(danger);
                    }
                }
                RenameTarget::Item { .. } => {
                    // 条目改名和页面改名一样：只有输入框，不要「名称」标签与星号。
                    let submitted = ui
                        .text_input(&mut rename.name)
                        .aria_label(t("名称", "Name"))
                        .autofocus()
                        .w_fill()
                        .submitted();
                    if submitted {
                        save = true;
                    }
                    if let Some(e) = error.take() {
                        let danger = ui.theme().danger;
                        ui.text(e).text_sm().text_color(danger);
                    }
                }
            }
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button(t("取消", "Cancel")).outline().clicked() {
                    cancel = true;
                }
                if ui.button(t("保存", "Save")).primary().clicked() {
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

    if app.settings_open && !app.open_at_login_loaded {
        app.refresh_open_at_login();
    }
    let window_title = app.window_title();
    let data_dir = app
        .store
        .base
        .join(store::DATA_DIR)
        .to_string_lossy()
        .into_owned();
    let migrate_hint = app.migrate_status.clone().unwrap_or_else(|| {
        t(
            "从 CLaunch.ini 创建新页面",
            "Create new pages from CLaunch.ini",
        )
        .to_string()
    });
    let mut settings_close = false;
    let mut theme_changed = false;
    let mut prefs_changed = false;
    let mut store_changed = false;
    let mut top_changed = false;
    let mut absolute_changed = false;
    let mut convert_paths: Option<bool> = None;
    let mut update_all_icons = false;
    let mut open_data_dir = false;
    let mut refresh_data = false;
    let mut check_availability = false;
    let mut claunch_pick = false;
    let mut title_open = false;
    let mut shortcut_clear = false;
    let mut check_update = false;
    let mut download_update = false;
    let mut install_update = false;
    let mut open_project = false;
    let mut restart_app = false;
    let mut exit_app = false;
    let update_hint = update_status_text(&app.update_state);
    let mut open_at_login_change: Option<bool> = None;
    let mut accent_value = app.prefs.accent.clone();
    let mut accent_clicked = false;
    let mut app_icon_pick_system = false;
    let mut app_icon_pick_file = false;
    let mut app_icon_clear = false;
    let app_icon_preview = app
        .app_icon_preview()
        .or_else(|| Some(app.window_icon.clone()));
    let has_app_icon = !app.prefs.app_icon.is_empty();
    let mut open_at_login_value = app.open_at_login;
    let mut background_value = app.store.settings.background_on_close;
    let mut tray_only_value = app.prefs.tray_only;
    let old_mode = app.mode;
    let old_sizes = app.sizes;
    let mut settings_outcome: Option<bool> = None;
    if app.settings_open {
        let win_w = app.win.0;
        let win_h = app.win.1;
        let card_w = (win_w - 48.0).clamp(520.0, 820.0);
        let card_h = (win_h - 48.0).clamp(360.0, 660.0);
        let card_left = ((win_w - card_w) / 2.0).max(0.0);
        let card_top = ((win_h - card_h) / 2.0).max(0.0);
        let mut render = |ui: &mut Ui<'_>| -> bool {
            let mut close = false;
            let c = colors(ui);
            let dark = ui.theme().is_dark();
            let page = app.settings_page;
            let page_title = match page {
                SettingsPage::Appearance => t("外观", "Appearance"),
                SettingsPage::Behavior => t("行为", "Behavior"),
                SettingsPage::Data => t("数据", "Data"),
                SettingsPage::About => t("关于", "About"),
            };
            let scrim_clicked = ui.overlay(Place::Fill).children(|ui| {
                ui.canvas(win_w, win_h)
                    .paint(|p| {
                        p.rect(Rect::new(0.0, 0.0, win_w, win_h), p.theme().scrim);
                    })
                    .clicked()
            });
            let outside = ui.input().pressed
                && ui.input().pointer.is_some_and(|(x, y)| {
                    !(x >= card_left
                        && x <= card_left + card_w
                        && y >= card_top
                        && y <= card_top + card_h)
                });
            if settings_was_open && (scrim_clicked || outside) {
                close = true;
            }
            ui.overlay(Place::At(card_left, card_top)).children(|ui| {
                ui.container(
                    Style::row()
                        .w(card_w)
                        .h(card_h)
                        .overflow_hidden()
                        .bg(c.bg)
                        .border(1.0, c.border)
                        .rounded(12.0)
                        .shadow(
                            32.0,
                            10.0,
                            Color::hex(0x000000).alpha(if c.dark { 0.45 } else { 0.16 }),
                        ),
                )
                .children(|ui| {
                    ui.container(
                        Style::column()
                            .w(176.0)
                            .h_fill()
                            .bg(c.muted)
                            .p(12.0)
                            .gap(2.0),
                    )
                    .children(|ui| {
                        ui.sidebar_item(
                            &mut app.settings_page,
                            SettingsPage::Appearance,
                            t("外观", "Appearance"),
                        )
                        .icon(IconName::Palette);
                        ui.sidebar_item(
                            &mut app.settings_page,
                            SettingsPage::Behavior,
                            t("行为", "Behavior"),
                        )
                        .icon(IconName::Settings);
                        ui.sidebar_item(
                            &mut app.settings_page,
                            SettingsPage::Data,
                            t("数据", "Data"),
                        )
                        .icon(IconName::Database);
                        ui.sidebar_item(
                            &mut app.settings_page,
                            SettingsPage::About,
                            t("关于", "About"),
                        )
                        .icon(IconName::Info);
                    });
                    ui.column().w_fill().h_fill().gap(0.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .h(46.0)
                            .px(20.0)
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                ui.row().gap(6.0).items_center().children(|ui| {
                                    ui.text(t("设置", "Settings")).text_sm().muted();
                                    ui.icon(IconName::ChevronRight)
                                        .size(11.0)
                                        .text_color(c.muted_fg);
                                    ui.text(page_title).font_semibold();
                                });
                                if ui
                                    .button("")
                                    .icon(IconName::Close)
                                    .small()
                                    .ghost()
                                    .icon_only()
                                    .aria_label(t("关闭", "Close"))
                                    .tooltip(t("关闭", "Close"))
                                    .clicked()
                                {
                                    close = true;
                                }
                            });
                        ui.scroll().w_fill().fill().px(20.0).pb(16.0).children(|ui| {
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                match page {
                                    SettingsPage::Appearance => {
                                        setting_group(ui, None, |ui| {
                                            setting_row(ui, t("语言", "Language"), None, |ui| {
                                                let options = [
                                                    (
                                                        LanguagePref::System,
                                                        t("跟随系统", "System"),
                                                    ),
                                                    (LanguagePref::Zh, "中文"),
                                                    (LanguagePref::En, "English"),
                                                ];
                                                if ui
                                                    .select(
                                                        &mut app.prefs.language,
                                                        &options,
                                                    )
                                                    .small()
                                                    .aria_label(t("语言", "Language"))
                                                    .changed()
                                                {
                                                    prefs_changed = true;
                                                }
                                            });
                                            setting_row(ui, t("主题", "Theme"), None, |ui| {
                                                if ui
                                                    .segmented(&mut app.prefs.theme)
                                                    .small()
                                                    .aria_label(t("主题", "Theme"))
                                                    .children(|group| {
                                                        group.item(
                                                            ThemePref::System,
                                                            t("跟随系统", "System"),
                                                        );
                                                        group.item(ThemePref::Light, t("浅色", "Light"));
                                                        group.item(ThemePref::Dark, t("深色", "Dark"));
                                                    })
                                                {
                                                    theme_changed = true;
                                                }
                                            });
                                            setting_row(
                                                ui,
                                                t("强调色", "Accent color"),
                                                None,
                                                |ui| {
                                                    ui.row().gap(6.0).items_center().children(|ui| {
                                                        for preset in &ACCENT_PRESETS {
                                                            let Some(color) =
                                                                prefs::preset_color(preset.id, dark)
                                                            else {
                                                                continue;
                                                            };
                                                            let accent_canon =
                                                                prefs::canonical_accent(&accent_value);
                                                            let chosen = accent_canon == preset.id
                                                                || (accent_value.is_empty()
                                                                    && preset.id == prefs::DEFAULT_ACCENT);
                                                            let response = ui
                                                                .canvas(20.0, 20.0)
                                                                .focusable()
                                                                .aria_role(Role::Button)
                                                                .aria_label(tf(
                                                                    format!(
                                                                        "强调色 {}",
                                                                        preset.label
                                                                    ),
                                                                    format!(
                                                                        "Accent {}",
                                                                        preset.label
                                                                    ),
                                                                ));
                                                            let response = response.paint(|p| {
                                                                let hovered =
                                                                    p.response().hovered()
                                                                        || p.response().focused();
                                                                p.rounded(
                                                                    Rect::new(0.0, 0.0, 20.0, 20.0),
                                                                    10.0,
                                                                    color,
                                                                );
                                                                if chosen || hovered {
                                                                    p.circle(
                                                                        (10.0, 10.0),
                                                                        9.0,
                                                                        2.0,
                                                                        if chosen {
                                                                            c.fg
                                                                        } else {
                                                                            c.border_strong
                                                                        },
                                                                    );
                                                                }
                                                            });
                                                            if response.clicked() {
                                                                accent_value =
                                                                    preset.id.to_string();
                                                                accent_clicked = true;
                                                            }
                                                        }
                                                        let mut custom =
                                                            prefs::accent_color(&accent_value, dark);
                                                        if ui
                                                            .color_picker(&mut custom)
                                                            .changed()
                                                        {
                                                            accent_value =
                                                                prefs::accent_hex(custom);
                                                            accent_clicked = true;
                                                        }
                                                    });
                                                },
                                            );
                                        });
                                        setting_group(ui, Some(t("自定义", "Custom")), |ui| {
                                            setting_row(ui, t("布局", "Layout"), None, |ui| {
                                                if ui
                                                    .segmented(&mut app.prefs.layout)
                                                    .small()
                                                    .aria_label(t("布局", "Layout"))
                                                    .children(|group| {
                                                        group.item(
                                                            LayoutPref::Paged,
                                                            t("分页", "Paged"),
                                                        );
                                                        group.item(
                                                            LayoutPref::Scroll,
                                                            t("卷轴", "Scroll"),
                                                        );
                                                    })
                                                {
                                                    prefs_changed = true;
                                                }
                                            });
                                            setting_row(
                                                ui,
                                                t("图标大小", "Icon size"),
                                                Some(t(
                                                    "网格中图标与单元格的大小",
                                                    "Size of icons and cells in the grid",
                                                )),
                                                |ui| {
                                                    if ui
                                                        .segmented(&mut app.prefs.icon_size)
                                                        .small()
                                                        .aria_label(t("图标大小", "Icon size"))
                                                        .children(|group| {
                                                            group.item(IconSize::Small, t("小", "Small"));
                                                            group.item(
                                                                IconSize::Medium,
                                                                t("中", "Medium"),
                                                            );
                                                            group.item(IconSize::Large, t("大", "Large"));
                                                        })
                                                    {
                                                        prefs_changed = true;
                                                    }
                                                },
                                            );
                                            setting_row(ui, t("程序图标", "App icon"), None, |ui| {
                                                ui.row().gap(8.0).items_center().children(
                                                    |ui| {
                                                        if let Some(bitmap) = &app_icon_preview {
                                                            ui.image(bitmap).size(22.0, 22.0);
                                                        }
                                                        if ui
                                                            .button(t("系统图标", "System icon"))
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            app_icon_pick_system = true;
                                                        }
                                                        if ui
                                                            .button(t(
                                                                "选择图标…",
                                                                "Choose icon…",
                                                            ))
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            app_icon_pick_file = true;
                                                        }
                                                        if has_app_icon
                                                            && ui
                                                                .button(t("清除", "Clear"))
                                                                .outline()
                                                                .small()
                                                                .clicked()
                                                        {
                                                            app_icon_clear = true;
                                                        }
                                                    },
                                                );
                                            });
                                            setting_row(
                                                ui,
                                                t("窗口标题", "Window title"),
                                                Some(&window_title),
                                                |ui| {
                                                    if ui
                                                        .button(t("编辑", "Edit"))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        title_open = true;
                                                    }
                                                },
                                            );
                                        });
                                    }
                                    SettingsPage::Behavior => {
                                        setting_group(
                                            ui,
                                            Some(t("启动与窗口", "Startup & window")),
                                            |ui| {
                                                setting_row(
                                                    ui,
                                                    t("开机自启动", "Launch at login"),
                                                    Some(t(
                                                        "登录 Windows 后在后台启动",
                                                        "Start in background when you sign in",
                                                    )),
                                                    |ui| {
                                                        if switch_row(
                                                            ui,
                                                            &mut open_at_login_value,
                                                            t("开机自启动", "Launch at login"),
                                                            false,
                                                        ) {
                                                            open_at_login_change =
                                                                Some(open_at_login_value);
                                                        }
                                                    },
                                                );
                                                setting_row(
                                                    ui,
                                                    t("全局快捷键", "Global hotkey"),
                                                    None,
                                                    |ui| {
                                                        if app.shortcut_recording {
                                                            ui.text(t(
                                                                "按下快捷键…（Esc 取消，退格清除）",
                                                                "Press a shortcut… (Esc cancels, Backspace clears)",
                                                            ))
                                                            .text_sm()
                                                            .muted();
                                                        } else {
                                                            ui.row().gap(6.0).items_center().children(
                                                                |ui| {
                                                                    let label = shortcut_label_text(
                                                                        &app.prefs.shortcut,
                                                                    );
                                                                    if ui
                                                                        .button(label)
                                                                        .outline()
                                                                        .small()
                                                                        .clicked()
                                                                    {
                                                                        app.shortcut_recording = true;
                                                                    }
                                                                    if !app.prefs.shortcut.is_empty()
                                                                        && ui
                                                                            .button(t(
                                                                                "清除",
                                                                                "Clear",
                                                                            ))
                                                                            .outline()
                                                                            .small()
                                                                            .clicked()
                                                                    {
                                                                        shortcut_clear = true;
                                                                    }
                                                                },
                                                            );
                                                        }
                                                    },
                                                );
                                                setting_row(
                                                    ui,
                                                    t("窗口位置", "Window placement"),
                                                    Some(t(
                                                        "启动时窗口出现的位置",
                                                        "Where the window appears on startup",
                                                    )),
                                                    |ui| {
                                                        if ui
                                                            .segmented(&mut app.prefs.window_position)
                                                            .small()
                                                            .aria_label(t(
                                                                "窗口位置",
                                                                "Window placement",
                                                            ))
                                                            .children(|group| {
                                                                group.item(
                                                                    WindowPosition::Last,
                                                                    t("上次位置", "Last position"),
                                                                );
                                                                group.item(
                                                                    WindowPosition::Cursor,
                                                                    t("指针处", "At cursor"),
                                                                );
                                                                group.item(
                                                                    WindowPosition::Center,
                                                                    t("屏幕中央", "Screen center"),
                                                                );
                                                            })
                                                        {
                                                            prefs_changed = true;
                                                        }
                                                    },
                                                );
                                                setting_row(
                                                    ui,
                                                    t("窗口置顶", "Always on top"),
                                                    None,
                                                    |ui| {
                                                        if switch_row(
                                                            ui,
                                                            &mut app.store.settings.always_on_top,
                                                            t("窗口置顶", "Always on top"),
                                                            false,
                                                        ) {
                                                            top_changed = true;
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                        setting_group(ui, Some(t("操作", "Actions")), |ui| {
                                            setting_row(
                                                ui,
                                                t(
                                                    "启动条目后最小化窗口",
                                                    "Minimize after launch",
                                                ),
                                                None,
                                                |ui| {
                                                    if switch_row(
                                                        ui,
                                                        &mut app.store.settings.auto_hide,
                                                        t(
                                                            "启动条目后最小化窗口",
                                                            "Minimize after launch",
                                                        ),
                                                        false,
                                                    ) {
                                                        store_changed = true;
                                                    }
                                                },
                                            );
                                            setting_row(
                                                ui,
                                                t("滚轮切换页面", "Wheel switches pages"),
                                                Some(t(
                                                    "仅分页布局：开启后滚轮切页，Shift+滚轮滚动；关闭时相反",
                                                    "Paged layout only: wheel switches pages, Shift+wheel scrolls; reversed when off",
                                                )),
                                                |ui| {
                                                    let disabled =
                                                        app.prefs.layout == LayoutPref::Scroll;
                                                    if switch_row(
                                                        ui,
                                                        &mut app.prefs.wheel_pages,
                                                        t(
                                                            "滚轮切换页面",
                                                            "Wheel switches pages",
                                                        ),
                                                        disabled,
                                                    ) {
                                                        prefs_changed = true;
                                                    }
                                                },
                                            );
                                        });
                                        setting_group(
                                            ui,
                                            Some(t("后台与性能", "Background & performance")),
                                            |ui| {
                                                setting_row(
                                                    ui,
                                                    t("关闭后在托盘运行", "Run in tray on close"),
                                                    None,
                                                    |ui| {
                                                        if switch_row(
                                                            ui,
                                                            &mut background_value,
                                                            t(
                                                                "关闭后在托盘运行",
                                                                "Run in tray on close",
                                                            ),
                                                            false,
                                                        ) && !background_value
                                                        {
                                                            tray_only_value = false;
                                                        }
                                                    },
                                                );
                                                setting_row(
                                                    ui,
                                                    t("不在任务栏显示", "Hide from taskbar"),
                                                    None,
                                                    |ui| {
                                                        let disabled = !background_value;
                                                        if switch_row(
                                                            ui,
                                                            &mut tray_only_value,
                                                            t(
                                                                "不在任务栏显示",
                                                                "Hide from taskbar",
                                                            ),
                                                            disabled,
                                                        ) {}
                                                    },
                                                );
                                            },
                                        );
                                    }
                                    SettingsPage::Data => {
                                        setting_group(ui, Some(t("路径", "Paths")), |ui| {
                                            setting_row(
                                                ui,
                                                t(
                                                    "新条目使用绝对路径",
                                                    "Use absolute paths for new items",
                                                ),
                                                Some(t(
                                                    "新条目保存完整路径，而不是相对于启动器的路径",
                                                    "Store full paths for new items instead of paths relative to the launcher",
                                                )),
                                                |ui| {
                                                    if switch_row(
                                                        ui,
                                                        &mut app.store.settings.absolute_paths,
                                                        t(
                                                            "新条目使用绝对路径",
                                                            "Use absolute paths for new items",
                                                        ),
                                                        false,
                                                    ) {
                                                        store_changed = true;
                                                        absolute_changed = true;
                                                    }
                                                },
                                            );
                                            setting_row(
                                                ui,
                                                t("转换所有路径", "Convert all paths"),
                                                None,
                                                |ui| {
                                                    ui.row().gap(8.0).children(|ui| {
                                                        if ui
                                                            .button(t("转为绝对", "To absolute"))
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            convert_paths = Some(true);
                                                        }
                                                        if ui
                                                            .button(t("转为便携", "To portable"))
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            convert_paths = Some(false);
                                                        }
                                                    });
                                                },
                                            );
                                        });
                                        setting_group(ui, Some(t("数据", "Data")), |ui| {
                                            setting_row(
                                                ui,
                                                t("刷新", "Reload"),
                                                Some(t(
                                                    "应用对数据文件的手工修改",
                                                    "Apply manual edits to the data file",
                                                )),
                                                |ui| {
                                                    if ui
                                                        .button(t("刷新", "Reload"))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        refresh_data = true;
                                                    }
                                                },
                                            );
                                            setting_row(
                                                ui,
                                                t("数据目录", "Data folder"),
                                                Some(&data_dir),
                                                |ui| {
                                                    if ui
                                                        .button(t(
                                                            "打开所在文件夹…",
                                                            "Open folder…",
                                                        ))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        open_data_dir = true;
                                                    }
                                                },
                                            );
                                            setting_row(
                                                ui,
                                                t("图标", "Icons"),
                                                Some(t(
                                                    "重新从文件提取每个自动生成的图标",
                                                    "Re-extract every generated icon from its file",
                                                )),
                                                |ui| {
                                                    if ui
                                                        .button(t("更新图标", "Update icons"))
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
                                                t("检查可用性", "Check availability"),
                                                Some(t(
                                                    "检查所有条目的文件或文件夹是否存在",
                                                    "Check that every item's file or folder exists",
                                                )),
                                                |ui| {
                                                    if ui
                                                        .button(t(
                                                            "检查可用性",
                                                            "Check availability",
                                                        ))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        check_availability = true;
                                                    }
                                                },
                                            );
                                            setting_row(
                                                ui,
                                                t("从 CLaunch 迁移", "Migrate from CLaunch"),
                                                Some(&migrate_hint),
                                                |ui| {
                                                    if ui
                                                        .button(t(
                                                            "选择 CLaunch.ini…",
                                                            "Choose CLaunch.ini…",
                                                        ))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        claunch_pick = true;
                                                    }
                                                },
                                            );
                                        });
                                    }
                                    SettingsPage::About => {
                                        setting_group(ui, None, |ui| {
                                            setting_row(
                                                ui,
                                                "Rust Launcher",
                                                Some(&tf(
                                                    format!("版本 {}", env!("CARGO_PKG_VERSION")),
                                                    format!("Version {}", env!("CARGO_PKG_VERSION")),
                                                )),
                                                |ui| {
                                                    if ui
                                                        .button("github.com/canwdev/rust-launcher")
                                                        .link()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        open_project = true;
                                                    }
                                                },
                                            );
                                            setting_row(
                                                ui,
                                                t("更新", "Updates"),
                                                Some(&update_hint),
                                                |ui| match &app.update_state {
                                                    UpdateState::Found(info) => {
                                                        if ui
                                                            .button(tf(
                                                                format!("下载 v{}", info.version),
                                                                format!("Download v{}", info.version),
                                                            ))
                                                            .primary()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            download_update = true;
                                                        }
                                                    }
                                                    UpdateState::Ready(_) => {
                                                        if ui
                                                            .button(t(
                                                                "重启并更新",
                                                                "Restart & update",
                                                            ))
                                                            .primary()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            install_update = true;
                                                        }
                                                    }
                                                    UpdateState::Checking => {
                                                        let _ = ui
                                                            .button(t("检查中…", "Checking…"))
                                                            .outline()
                                                            .small()
                                                            .disabled(true);
                                                    }
                                                    UpdateState::Downloading { version } => {
                                                        let _ = ui
                                                            .button(tf(
                                                                format!("下载中 v{version}…"),
                                                                format!("Downloading v{version}…"),
                                                            ))
                                                            .outline()
                                                            .small()
                                                            .disabled(true);
                                                    }
                                                    UpdateState::Idle
                                                    | UpdateState::Latest
                                                    | UpdateState::Failed(_) => {
                                                        if ui
                                                            .button(t(
                                                                "检查更新",
                                                                "Check for updates",
                                                            ))
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            check_update = true;
                                                        }
                                                    }
                                                },
                                            );
                                            ui.row()
                                                .w_fill()
                                                .gap(8.0)
                                                .py(8.0)
                                                .children(|ui| {
                                                    if ui
                                                        .button(t("重启", "Restart"))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        restart_app = true;
                                                    }
                                                    if ui
                                                        .button(t("退出", "Exit"))
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        exit_app = true;
                                                    }
                                                });
                                        });
                                    }
                                }
                            });
                        });
                    });
                });
            });
            close
        };
        if render(ui) {
            settings_outcome = Some(true);
        }
    }
    if settings_outcome == Some(true) {
        settings_close = true;
    }
    if settings_close {
        app.settings_open = false;
        ui.clear_focus();
    }
    if accent_clicked {
        app.prefs.accent = accent_value;
        prefs_changed = true;
    }
    if open_at_login_change != Some(app.open_at_login)
        && let Some(on) = open_at_login_change
    {
        match platform::set_open_at_login(on) {
            Ok(()) => {
                app.open_at_login = on;
                app.status = t("开机自启动已更新", "Launch at login updated").to_string();
            }
            Err(reason) => app.report_error(tf(
                format!("开机自启动设置失败：{reason}"),
                format!("Failed to update launch at login: {reason}"),
            )),
        }
    }
    if background_value != app.store.settings.background_on_close {
        app.store.settings.background_on_close = background_value;
        store_changed = true;
        if !background_value {
            tray_only_value = false;
        }
    }
    if tray_only_value != app.prefs.tray_only {
        if tray_only_value && !app.store.settings.background_on_close {
            tray_only_value = false;
        }
        app.prefs.tray_only = tray_only_value;
        prefs_changed = true;
    }
    if shortcut_clear {
        app.change_shortcut(String::new());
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
        i18n::set(app.prefs.language.resolve());
        app.save_prefs();
        ui.request_repaint();
    }
    if absolute_changed {
        if app.persist
            && let Err(reason) = app.store.save()
        {
            app.report_error(tf(
                format!("保存失败：{reason}"),
                format!("Save failed: {reason}"),
            ));
        } else {
            app.status = t("已保存设置", "Settings saved").to_string();
        }
    }
    if let Some(absolute) = convert_paths {
        app.store.convert_paths(absolute);
        app.sources.borrow_mut().clear();
        let message = if absolute {
            t("已把路径转换为绝对路径", "Converted paths to absolute").to_string()
        } else {
            t("已把路径转换为便携路径", "Converted paths to portable").to_string()
        };
        app.persist_toast(message);
    }
    if refresh_data {
        app.refresh_data();
    }
    if check_availability {
        app.check_availability();
    }
    if update_all_icons {
        app.update_all_icons(ui);
    }
    if open_data_dir {
        let dir = app.store.base.join(store::DATA_DIR);
        let open_dir = std::fs::create_dir_all(&dir);
        if let Err(error) = open_dir {
            app.report_error(tf(
                format!("打开数据目录失败：{error}"),
                format!("Failed to open data folder: {error}"),
            ));
        } else {
            let target = dir.to_string_lossy().into_owned();
            app.run_async(ui, move || platform::open_containing(&target, 0));
        }
    }
    if check_update {
        app.start_update_check(ui);
    }
    if download_update {
        app.start_update_download(ui);
    }
    if install_update {
        app.install_update(ui);
    }
    if claunch_pick {
        ui.show_file_dialog(
            DIALOG_CLAUNCH,
            FileDialog::open_file()
                .title(t("选择 CLaunch.ini", "Choose CLaunch.ini"))
                .filter(t("CLaunch 配置", "CLaunch configuration"), &["ini"]),
        );
    }
    if app_icon_clear {
        app.clear_app_icon();
    }
    if app_icon_pick_file {
        ui.show_file_dialog(
            DIALOG_APP_ICON,
            FileDialog::open_file()
                .title(t("选择程序图标", "Choose app icon"))
                .filter(
                    t("图片与图标", "Images and icons"),
                    &["png", "ico", "exe", "dll", "cpl", "scr"],
                ),
        );
    }
    if app_icon_pick_system {
        let (start, index) = icon_picker_start(&app.store.base, &app.prefs.app_icon, 0);
        if let Some((path, picked)) = platform::pick_icon_dialog(owner_hwnd, &start, index) {
            app.set_app_icon_from_file(Path::new(&path), picked);
        }
    }
    if open_project {
        let url = format!("https://github.com/{}", updater::REPO);
        app.run_async(ui, move || launch::start_path(&url, "", ""));
    }
    if restart_app {
        app.save_prefs();
        match platform::restart_self() {
            Ok(()) => ui.quit(),
            Err(reason) => app.report_error(reason),
        }
    }
    if exit_app {
        app.save_prefs();
        ui.quit();
    }
    if title_open {
        app.title_dialog = Some(TitleState {
            draft: app.prefs.title.clone(),
        });
        ui.open_dialog(DIALOG_TITLE);
    }
    if top_changed {
        app.applied_always_on_top = None;
    }
    if store_changed || top_changed {
        app.save_store_quiet();
    }

    let mut close_title = false;
    let mut save_title = false;
    let mut title_outcome = None;
    if let Some(title) = app.title_dialog.as_mut() {
        title_outcome = ui
            .dialog(DIALOG_TITLE)
            .title(t("窗口标题", "Window title"))
            .children(|ui| {
                let mut cancel = false;
                let mut ok = false;
                ui.field(t("标题", "Title")).children(|ui| {
                    if ui
                        .text_input(&mut title.draft)
                        .placeholder(prefs::APP_TITLE)
                        .autofocus()
                        .submitted()
                    {
                        ok = true;
                    }
                });
                ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                    if ui.button(t("取消", "Cancel")).outline().clicked() {
                        cancel = true;
                    }
                    if ui.button(t("确定", "OK")).primary().clicked() {
                        ok = true;
                    }
                });
                (cancel, ok)
            });
    }
    if let Some((cancel, ok)) = title_outcome {
        if cancel {
            close_title = true;
            app.title_dialog = None;
        } else if ok {
            save_title = true;
        }
    }
    if save_title {
        if let Some(dialog) = app.title_dialog.take() {
            app.prefs.title = dialog.draft.trim().to_string();
            app.save_prefs();
            let title = app.window_title();
            app.desktop.set_title(&title);
        }
        close_title = true;
    }
    if close_title {
        ui.close_dialog(DIALOG_TITLE);
    }
    if app.title_dialog.is_some() && ui.dialog_dismissed(DIALOG_TITLE) {
        app.title_dialog = None;
    }

    let mut confirmed = false;
    if let Some(confirm) = &app.confirm {
        let (title, description) = match confirm {
            Confirm::Item { name, .. } => (
                t("删除条目？", "Delete item?").to_string(),
                tf(
                    format!("「{name}」会从所有页面移除，磁盘上的文件不会删除。"),
                    format!("“{name}” will be removed from all pages. Files on disk are kept."),
                ),
            ),
            Confirm::Category { name, .. } => (
                t("删除页面？", "Delete page?").to_string(),
                tf(
                    format!("「{name}」和它里面的条目会一并移除，磁盘上的文件不会删除。"),
                    format!("“{name}” and its items will be removed. Files on disk are kept."),
                ),
            ),
        };
        confirmed = ui
            .alert_dialog(DIALOG_CONFIRM, title)
            .description(description)
            .confirm(t("删除", "Delete"))
            .danger()
            .confirmed();
    }
    if confirmed {
        match app.confirm.take() {
            Some(Confirm::Item { guid, name }) if app.store.remove_item(&guid) => {
                app.sources.borrow_mut().remove(&guid);
                app.fix_selection();
                app.persist_status(tf(format!("已删除「{name}」"), format!("Deleted “{name}”")));
            }
            Some(Confirm::Category { index, name }) if app.store.remove_category(index) => {
                app.fix_selection();
                app.persist_status(tf(
                    format!("已删除页面「{name}」"),
                    format!("Deleted page “{name}”"),
                ));
            }
            _ => {}
        }
    } else if app.confirm.is_some() && !ui.is_dialog_open(DIALOG_CONFIRM) {
        app.confirm = None;
    }
}

/// 系统图标对话框的初始文件：当前图标是可取序号的资源且存在就用它，否则用系统 shell32.dll。
fn icon_picker_start(base: &Path, icon: &str, index: i32) -> (String, i32) {
    let trimmed = icon.trim();
    if !trimmed.is_empty() && store::is_icon_index_target(trimmed) {
        let path = desktop::resolve_pref_path(base, trimmed);
        if path.is_file() {
            return (path.to_string_lossy().into_owned(), index);
        }
    }
    (platform::default_icon_file(), 0)
}

/// 编辑条目对话框里的「更新图标」：从当前草稿路径（或快捷方式）重新生成图标，
/// 写进 cached-icons 并填回图标字段；清空图标后再点也能重新生成。
fn refresh_edit_icon(app: &mut Launcher) {
    let Some(edit) = app.edit.as_ref() else {
        return;
    };
    let draft_path = edit.path.trim().to_string();
    let link = match &edit.target {
        EditTarget::Edit { guid } => app.store.item(guid).and_then(|item| {
            if draft_path == item.path.trim() {
                (!item.link.trim().is_empty()).then(|| item.link.clone())
            } else {
                None
            }
        }),
        EditTarget::New { .. } => None,
    }
    .unwrap_or_default();
    let link_path = (!link.is_empty())
        .then(|| app.store.resolve(&link))
        .filter(|path| path.exists());
    let mut source = link_path.map(|path| (path, false));
    if source.is_none() && !draft_path.is_empty() {
        if store::is_shell_namespace(&draft_path) {
            source = Some((PathBuf::from(&draft_path), true));
        } else {
            let path = app.store.resolve_launch(&draft_path);
            if path.exists() {
                source = Some((path, false));
            }
        }
    }
    let Some((source, shell_namespace)) = source else {
        app.report_error(
            t("这个条目没有可取图标的来源", "No icon source for this item").to_string(),
        );
        return;
    };
    let generated = if shell_namespace {
        crate::icons::write_shell_icon(&app.store.base, &source)
    } else {
        crate::icons::export_cached_icon(&app.store.base, &source)
    };
    match generated {
        Ok(stored) => {
            if let Some(edit) = app.edit.as_mut() {
                edit.icon = stored;
                edit.icon_index = String::from("0");
            }
            app.status = t("已更新图标", "Icon updated").to_string();
        }
        Err(reason) => app.report_error(tf(
            format!("更新图标失败：{reason}"),
            format!("Failed to update icon: {reason}"),
        )),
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
        retry.error = Some(t("请填写路径", "Please enter a path").to_string());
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
    let icon_index: i32 = match index_text.parse() {
        Ok(index) => index,
        Err(_) if !index_text.is_empty() => {
            let mut retry = edit;
            retry.error =
                Some(t("图标序号必须是整数", "Icon index must be an integer").to_string());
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
    } else if raw_icon == old_icon && icon_index == 0 && crate::icons::allowed_icon(&raw_icon) {
        // 没改过图标字段就原样保留（包括 mygo 生成的 cached-icons 路径）。
        raw_icon.clone()
    } else if crate::icons::is_auto_icon(&raw_icon) || crate::icons::is_custom_icon(&raw_icon) {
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
                app.status = t("这个条目已经不在了", "This item no longer exists").to_string();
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
            app.missing.remove(&guid);
            app.persist_status(tf(format!("已更新 {name}"), format!("Updated {name}")));
        }
        EditTarget::New { section, slot } => {
            let section = *section;
            if section >= app.store.categories.len() {
                app.status = t("目标页面已经不在了", "Target page no longer exists").to_string();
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
                app.persist_status(tf(format!("已添加 {name}"), format!("Added {name}")));
            } else {
                app.prune_icons();
                app.status = t(
                    "添加失败：目标位置不可用",
                    "Add failed: target is unavailable",
                )
                .to_string();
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
        retry.error = Some(t("名称不能为空", "Name cannot be empty").to_string());
        app.rename = Some(retry);
        return false;
    }
    match rename.target {
        RenameTarget::Item { guid } => {
            let Some(item) = app.store.apps.get_mut(&guid) else {
                app.status = t("这个条目已经不在了", "This item no longer exists").to_string();
                return true;
            };
            item.name = name.clone();
            app.persist_status(tf(format!("已重命名 {name}"), format!("Renamed to {name}")));
        }
        RenameTarget::Category { index } => {
            if app.store.rename_category(index, &name) {
                app.persist_status(tf(
                    format!("已重命名页面「{name}」"),
                    format!("Renamed page to “{name}”"),
                ));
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
    border_strong: Color,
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
        border_strong: t.border_strong,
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

fn top_bar(
    app: &mut Launcher,
    ui: &mut Ui<'_>,
    c: &Colors,
    _actions: &mut Vec<Action>,
    blocked: bool,
) -> Option<Response> {
    let mut query_changed = false;
    let mut search_response = None;
    let show_input = app.search_active || !app.query.is_empty();
    let search_w = (app.win.0 * 0.28).clamp(150.0, 280.0);
    let title = app.window_title();
    let icon = app.window_icon.clone();
    let mut toggled = false;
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
    .drag_window()
    .children(|ui| {
        ui.row().gap(9.0).items_center().children(|ui| {
            if ui
                .button(t("切换布局", "Switch layout"))
                .icon(&icon)
                .ghost()
                .icon_only()
                .aria_label(t("切换布局", "Switch layout"))
                .tooltip(t("切换布局 (Ctrl+L)", "Switch layout (Ctrl+L)"))
                .clicked()
            {
                toggled = true;
            }
            ui.text(title.as_str())
                .text_size(13.5)
                .font_medium()
                .text_color(c.fg);
        });
        ui.row().gap(8.0).items_center().children(|ui| {
            if show_input {
                let response = ui
                    .text_input(&mut app.query)
                    .small()
                    .w(search_w)
                    .icon(IconName::Search)
                    .placeholder(t("搜索", "Search"))
                    .clearable()
                    .aria_label(t("搜索", "Search"))
                    .response();
                if response.changed() && !blocked {
                    query_changed = true;
                }
                if app.search_active
                    && app.query.trim().is_empty()
                    && !app.focus_search
                    && response.lost_focus()
                {
                    app.search_active = false;
                }
                search_response = Some(response);
            } else {
                let icon = ui
                    .button(t("搜索", "Search"))
                    .icon(IconName::Search)
                    .small()
                    .ghost()
                    .icon_only()
                    .aria_label(t("搜索", "Search"))
                    .tooltip(t("搜索 (Ctrl+F)", "Search (Ctrl+F)"))
                    .response();
                if icon.clicked() && !blocked {
                    app.activate_search();
                    ui.request_repaint();
                }
            }
            let gear = ui
                .button(t("设置", "Settings"))
                .icon(IconName::Settings)
                .small()
                .ghost()
                .icon_only()
                .tooltip(t("设置", "Settings"))
                .response();
            if gear.clicked() && !blocked {
                app.refresh_open_at_login();
                app.settings_open = true;
            }
            // 自绘窗口的控制按钮（参考 Winc 的标题栏）。
            if !app.prefs.tray_only
                && ui
                    .button(t("最小化窗口", "Minimize"))
                    .icon(IconName::Minus)
                    .small()
                    .ghost()
                    .icon_only()
                    .aria_label(t("最小化窗口", "Minimize"))
                    .tooltip(t("最小化", "Minimize"))
                    .clicked()
                && !blocked
            {
                ui.minimize_window();
            }
            let maximized = ui.window_maximized();
            let maximize_label = if maximized {
                t("还原窗口", "Restore")
            } else {
                t("最大化窗口", "Maximize")
            };
            let maximize_tip = if maximized {
                t("还原", "Restore")
            } else {
                t("最大化", "Maximize")
            };
            if ui
                .button(maximize_label)
                .icon(IconName::WindowMaximize)
                .small()
                .ghost()
                .icon_only()
                .aria_label(maximize_label)
                .tooltip(maximize_tip)
                .maximize_button()
                .clicked()
                && !blocked
            {
                ui.set_window_maximized(!maximized);
            }
            if ui
                .button(t("关闭窗口", "Close"))
                .icon(IconName::Close)
                .small()
                .ghost()
                .icon_only()
                .aria_label(t("关闭窗口", "Close"))
                .tooltip(t("关闭", "Close"))
                .clicked()
                && !blocked
            {
                ui.request_close();
            }
        });
    });
    if toggled && !blocked {
        app.toggle();
        app.prefs.layout = app.mode.pref();
        app.save_prefs();
    }
    if query_changed {
        app.on_query_changed();
    }
    search_response
}

fn page_menu(ui: &mut Ui<'_>, app: &Launcher, actions: &mut Vec<Action>, index: usize, name: &str) {
    if ui.menu_item(t("重命名…", "Rename…")).clicked() {
        actions.push(Action::RenameCategory {
            index,
            name: name.to_string(),
        });
    }
    if ui.menu_item(t("复制页面", "Duplicate page")).clicked() {
        actions.push(Action::DuplicateCategory { index });
    }
    ui.menu_separator();
    let removable = app.store.categories.len() > 1;
    if ui
        .menu_item(t("删除页面", "Delete page"))
        .disabled(!removable)
        .clicked()
    {
        actions.push(Action::RequestDeleteCategory {
            index,
            name: name.to_string(),
        });
    }
}

fn paged(
    app: &mut Launcher,
    ui: &mut Ui<'_>,
    c: &Colors,
    actions: &mut Vec<Action>,
    blocked: bool,
) {
    let names: Vec<String> = app
        .store
        .categories
        .iter()
        .map(|category| category.name.clone())
        .collect();
    let active = app.section.min(names.len().saturating_sub(1));
    let now = ui.elapsed();
    let mut pick = None;
    let mut add_page = false;
    let mut hovered_tab = None;
    let mut drag_over_tab = None;
    let mut tab_take_rect: Option<Rect> = None;
    let mut page_drop_mark: Option<(Rect, bool)> = None;
    let mut tab_rects = Vec::with_capacity(names.len());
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
            tab_rects.push(response.rect());
            if !blocked {
                if response.hovered() {
                    if app.hover_ignored_tab.is_some_and(|ignored| ignored != i) {
                        app.hover_ignored_tab = None;
                    }
                    if app.hover_ignored_tab != Some(i) {
                        hovered_tab = Some(i);
                    }
                }
                if response.clicked() {
                    pick = Some(i);
                }
                ui.drag_source(&response, move || PageDrag { index: i });
                let copy = ui.input().command;
                let (dropped, page_hovered, page_after) = {
                    let mut target = ui.drop_target::<PageDrag>(&response);
                    let relative = target.pointer_relative();
                    let hovered = target.hovered();
                    let dropped = target
                        .drop()
                        .map(|from| (from, relative.is_some_and(|(rx, _)| rx >= 0.5)));
                    (dropped, hovered, relative.is_some_and(|(rx, _)| rx >= 0.5))
                };
                if page_hovered {
                    page_drop_mark = Some((response.rect(), page_after));
                }
                if let Some((from, after)) = dropped {
                    actions.push(Action::MovePage {
                        from: from.index,
                        to: i,
                        after,
                        copy,
                    });
                }
                // 拖条目到页签：有高亮边框、停顿切页；松手移到该页，Ctrl 复制。
                let (cell_hovered, cell_dropped) = {
                    let mut target = ui.drop_target::<DragCell>(&response);
                    let hovered = target.hovered();
                    let dropped = target.drop();
                    (hovered, dropped)
                };
                if cell_hovered {
                    drag_over_tab = Some(i);
                    tab_take_rect = Some(response.rect());
                }
                if let Some(from) = cell_dropped {
                    actions.push(Action::DropCellOnTab {
                        from,
                        section: i,
                        copy,
                    });
                }
            }
            if ui
                .context_menu(&response)
                .children(|ui| {
                    page_menu(ui, app, actions, i, name);
                })
                .is_some()
            {
                app.context_menu_open.set(true);
            }
        }
        if !blocked && ui.button("+").small().clicked() {
            add_page = true;
        }
    });

    app.tab_rects = tab_rects;
    // 普通悬停切页：停留 200ms；拖条目时 300ms，避免路过页签就切页。
    let dragging_item = !blocked && ui.drag_payload::<DragCell>().is_some();
    if blocked {
        app.tab_hover = None;
        app.drag_tab_hover = None;
    } else if dragging_item {
        app.tab_hover = None;
        if let Some(i) = drag_over_tab {
            if i != active {
                match app.drag_tab_hover {
                    Some((index, since)) if index == i => {
                        if now >= since + DRAG_TAB_HOVER_DELAY {
                            pick = Some(i);
                            app.drag_tab_hover = None;
                        } else {
                            ui.request_repaint_after(since + DRAG_TAB_HOVER_DELAY - now);
                        }
                    }
                    _ => {
                        app.drag_tab_hover = Some((i, now));
                        ui.request_repaint_after(DRAG_TAB_HOVER_DELAY);
                    }
                }
            } else {
                app.drag_tab_hover = None;
            }
        } else {
            app.drag_tab_hover = None;
        }
    } else {
        app.drag_tab_hover = None;
        if !app.keyboard_nav
            && !ui.is_dragging()
            && let Some(i) = hovered_tab
            && i != active
        {
            match app.tab_hover {
                Some((index, since)) if index == i => {
                    if now >= since + TAB_HOVER_DELAY {
                        pick = Some(i);
                        app.tab_hover = None;
                    } else {
                        ui.request_repaint_after(since + TAB_HOVER_DELAY - now);
                    }
                }
                _ => {
                    app.tab_hover = Some((i, now));
                    ui.request_repaint_after(TAB_HOVER_DELAY);
                }
            }
        } else {
            app.tab_hover = None;
        }
    }

    if let Some(rect) = tab_take_rect {
        ui.container(
            Style::row()
                .absolute()
                .left(rect.x)
                .top(rect.y)
                .size(rect.w, rect.h)
                .border(2.0, c.accent)
                .rounded(7.0),
        )
        .children(|_| {});
    }
    if let Some((rect, after)) = page_drop_mark {
        let center = if after {
            rect.x + rect.w + 3.0
        } else {
            rect.x - 3.0
        };
        ui.container(
            Style::row()
                .absolute()
                .left(center - 1.25)
                .top(rect.y + (rect.h - 20.0) / 2.0)
                .w(2.5)
                .h(20.0)
                .rounded(1.25)
                .bg(c.accent),
        );
    }
    if let Some(index) = pick {
        app.section = index;
        app.tab_hover = None;
        app.drag_tab_hover = None;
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
    app.frame_sections = vec![section];
    if cells.is_empty() {
        app.paged_offset = 0.0;
        app.frames.clear();
        app.view_cells.clear();
        app.page_scroll = 0.0;
        let empty_store = app
            .store
            .categories
            .iter()
            .all(|category| category.slots.is_empty());
        let title = if empty_store {
            t("还没有条目", "No items yet")
        } else {
            t("这一页是空的", "This page is empty")
        };
        ui.empty(title).icon(IconName::Folder);
        return;
    }
    let old_offset = app.paged_offset;
    let paged_drag_blank = !blocked
        && ui.drag_payload::<DragCell>().is_some()
        && ui
            .input()
            .pointer
            .is_some_and(|(x, y)| app.hit(x, y).is_none());
    let (_, resp) = ui.scroll().fill().children_with_response(|ui| {
        let (_, section_resp) = ui
            .container(
                Style::column()
                    .w_fill()
                    .when(paged_drag_blank, |s| s.bg(c.accent.alpha(0.04))),
            )
            .children_with_response(|ui| {
                grid_cells(ui, c, app, &cells, &grid, true, actions, blocked);
            });
        if !blocked && let Some(from) = ui.drop_target::<DragCell>(&section_resp).drop() {
            actions.push(Action::DropCellToSection { from, section });
        }
    });
    if app.suppress_scroll {
        ui.set_scroll_offset(&resp, old_offset);
        app.paged_offset = old_offset;
    } else {
        app.paged_offset = ui.scroll_offset(&resp);
    }
    if app.page_scroll != 0.0 {
        if let Some(metrics) = ui.scroll_metrics(&resp) {
            let delta = app.page_scroll.signum() * metrics.viewport * 0.8;
            let target = (metrics.offset + delta).clamp(0.0, metrics.max_offset());
            ui.set_scroll_offset(&resp, target);
            app.paged_offset = target;
        }
        app.page_scroll = 0.0;
    }
    if app.reveal_sel && !app.suppress_scroll {
        app.reveal_sel = false;
        if let Some(cell) = app.sel
            && cell.section == section
            && let Some(slot) = cells.iter().position(|c| *c == cell)
            && let Some(metrics) = ui.scroll_metrics(&resp)
        {
            let local = grid.cell_rect(slot, 0.0);
            let screen_top = app.content_top + local.y - app.paged_offset;
            let screen_bottom = screen_top + local.h;
            let mut target = app.paged_offset;
            if screen_top < app.content_top {
                target -= app.content_top - screen_top;
            } else if screen_bottom > app.win.1 {
                target += screen_bottom - app.win.1;
            }
            let target = target.clamp(0.0, metrics.max_offset());
            if (target - app.paged_offset).abs() > 0.5 {
                ui.set_scroll_offset(&resp, target);
                app.paged_offset = target;
            }
        }
    } else {
        app.reveal_sel = false;
    }
    app.frames.clear();
    app.view_cells = vec![cells];
}

fn scroll_view(
    app: &mut Launcher,
    ui: &mut Ui<'_>,
    c: &Colors,
    actions: &mut Vec<Action>,
    blocked: bool,
) {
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
        let height = SECTION_HEAD_H + grid.content_height(cells.len());
        frames.push(Frame { top, height });
        frame_sections.push(section);
        view_cells.push(cells);
        top += height + SECTION_GAP;
    }
    let frame_count = frames.len();
    app.frames = frames.clone();
    app.frame_sections = frame_sections.clone();
    app.view_cells = view_cells.clone();
    // 拖条目时指针落在哪一节的空白处（不是格子）：整节成为投放区。
    app.drag_section = if !blocked && !searching && ui.drag_payload::<DragCell>().is_some() {
        ui.input().pointer.and_then(|(x, y)| {
            for (display, frame) in frames.iter().enumerate() {
                let section_top = TOP_BAR_H + frame.top - app.offset;
                if y < section_top || y >= section_top + frame.height {
                    continue;
                }
                let grid_top = section_top + SECTION_HEAD_H;
                let cells = &view_cells[display];
                if y >= grid_top && app.grid.slot_at(x, y - grid_top, cells.len()).is_some() {
                    return None;
                }
                return frame_sections.get(display).copied();
            }
            None
        })
    } else {
        None
    };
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
            ui.empty(t("没有匹配", "No matches")).icon(IconName::Search);
        } else {
            ui.empty(t("还没有条目", "No items yet"))
                .icon(IconName::Folder);
        }
        return;
    }

    let win_h = app.win.1;
    let win_w = app.win.0;
    let offset = app.offset;
    let old_offset = app.offset;
    let suppress = app.suppress_scroll;
    let mut header_jump: Option<(usize, f32)> = None;
    let (_, scroll_resp) = ui.scroll().fill().children_with_response(|ui| {
        // 外层容器不设内边距：吸顶页签与内容一起在滚动区里声明，画在网格之后、滚动条之前，
        // 所以滚动条会覆盖在吸顶条上；滚动区的裁剪也让吸顶条不会盖住顶栏底部的横线。
        ui.container(Style::column().w_fill()).children(|ui| {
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
                    let section = frame_sections[index];
                    let drop_highlight = app.drag_section == Some(section);
                    let (_, section_resp) = ui
                        .container(
                            Style::column()
                                .w_fill()
                                .h(frame.height)
                                .pt(SECTION_HEAD_H)
                                .when(drop_highlight, |s| s.bg(c.accent.alpha(0.05))),
                        )
                        .children_with_response(|ui| {
                            grid_cells(
                                ui,
                                c,
                                app,
                                &view_cells[index],
                                &grid,
                                false,
                                actions,
                                blocked,
                            );
                        });
                    if !blocked
                        && !searching
                        && let Some(from) = ui.drop_target::<DragCell>(&section_resp).drop()
                    {
                        actions.push(Action::DropCellToSection { from, section });
                    }
                }
            });
            // 吸顶页签：在内容之后、滚动区裁剪之内声明，按内容坐标换算到窗口位置。
            let mut page_drop_mark: Option<(f32, bool)> = None;
            for (display, frame) in frames.iter().enumerate() {
                let screen = TOP_BAR_H + frame.top - offset;
                let bottom = screen + frame.height;
                if bottom <= TOP_BAR_H + 1.0 || screen >= win_h {
                    continue;
                }
                let stick = sticky_y(screen, bottom, TOP_BAR_H);
                let stuck = stick > screen + 0.5;
                let local_y = stick - TOP_BAR_H + offset;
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
                        y: local_y,
                        stuck,
                        width: win_w,
                        searching,
                    },
                );
                let in_scrollbar = ui.input().pointer.is_some_and(|(x, _)| x >= win_w - 14.0);
                if response.clicked() && !blocked && !in_scrollbar {
                    header_jump = Some((section, (frame.top - PAD_TOP).max(0.0)));
                }
                if !blocked {
                    ui.drag_source(&response, move || PageDrag { index: section });
                    let copy = ui.input().command;
                    let (dropped, page_hovered, page_after) = {
                        let mut target = ui.drop_target::<PageDrag>(&response);
                        let relative = target.pointer_relative();
                        let hovered = target.hovered();
                        let dropped = target
                            .drop()
                            .map(|from| (from, relative.is_some_and(|(_, ry)| ry >= 0.5)));
                        (dropped, hovered, relative.is_some_and(|(_, ry)| ry >= 0.5))
                    };
                    if page_hovered {
                        page_drop_mark = Some((stick, page_after));
                    }
                    if let Some((from, after)) = dropped {
                        actions.push(Action::MovePage {
                            from: from.index,
                            to: section,
                            after,
                            copy,
                        });
                    }
                }
                if ui
                    .context_menu(&response)
                    .children(|ui| {
                        page_menu(ui, app, actions, section, &name);
                    })
                    .is_some()
                {
                    app.context_menu_open.set(true);
                }
            }
            if let Some((y, after)) = page_drop_mark {
                let line_y = y + if after { SECTION_HEAD_H } else { 0.0 };
                let local = line_y - TOP_BAR_H + offset;
                ui.container(
                    Style::row()
                        .absolute()
                        .left(0.0)
                        .top(local - 1.25)
                        .size(win_w, 2.5)
                        .rounded(1.25)
                        .bg(c.accent),
                );
            }
        });
    });

    if suppress {
        ui.set_scroll_offset(&scroll_resp, old_offset);
        app.offset = old_offset;
    } else {
        app.offset = ui.scroll_offset(&scroll_resp);
    }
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
            let target = (frame.top - PAD_TOP).max(0.0);
            ui.set_scroll_offset(&scroll_resp, target);
            app.offset = target;
        }
    }
    if app.reveal_sel && !suppress && !resetting {
        app.reveal_sel = false;
        if let Some(cell) = app.sel
            && let Some(display) = frame_sections.iter().position(|s| *s == cell.section)
            && let Some(slot) = view_cells[display].iter().position(|c| *c == cell)
            && let Some(frame) = frames.get(display)
            && let Some(metrics) = ui.scroll_metrics(&scroll_resp)
        {
            let local = grid.cell_rect(slot, 0.0);
            let content_y = frame.top + SECTION_HEAD_H + local.y;
            let screen_top = TOP_BAR_H + content_y - app.offset;
            let screen_bottom = screen_top + local.h;
            let min_top = TOP_BAR_H + SECTION_HEAD_H;
            let mut target = app.offset;
            if screen_top < min_top {
                target = content_y - SECTION_HEAD_H;
            } else if screen_bottom > win_h {
                target = TOP_BAR_H + content_y + local.h - win_h;
            }
            let target = target.clamp(0.0, metrics.max_offset());
            if (target - app.offset).abs() > 0.5 {
                ui.set_scroll_offset(&scroll_resp, target);
                app.offset = target;
            }
        }
    } else if !suppress {
        app.reveal_sel = false;
    }
    if !jumping && !frames.is_empty() {
        if app.keyboard_nav
            && let Some(cell) = app.sel
            && frame_sections.contains(&cell.section)
        {
            app.section = cell.section;
        } else {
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
    }
    if let Some((section, target)) = header_jump {
        app.section = section;
        ui.set_scroll_offset(&scroll_resp, target);
        app.offset = target;
    }
}

fn activate(app: &mut Launcher, cell: CellRef) {
    // 鼠标单击直接启动条目（文件夹展开面板）；不留下「已选」高亮，空白格点一下也不动作。
    app.sel = None;
    if app.item_at(cell).is_some() {
        app.launch_cell(cell);
    }
}

/// 一节的网格：外层容器定高，格子全部按自己算的矩形绝对定位。
#[allow(clippy::too_many_arguments)]
fn grid_cells(
    ui: &mut Ui<'_>,
    c: &Colors,
    app: &Launcher,
    cells: &[CellRef],
    grid: &Grid,
    bottom_pad: bool,
    actions: &mut Vec<Action>,
    blocked: bool,
) {
    let slots = cells.len();
    let height = if bottom_pad {
        grid.height(slots)
    } else {
        grid.content_height(slots)
    };
    let searching = app.searching();
    let terms = if searching {
        app.search_terms()
    } else {
        Vec::new()
    };
    ui.container(Style::column().w_fill().h(height))
        .children(|ui| {
            for (index, cell) in cells.iter().copied().enumerate() {
                let rect = grid.cell_rect(index, 0.0);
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
                let missing = item.is_some_and(|item| app.missing.contains(&item.guid));
                let response = cell_view(
                    ui,
                    c,
                    CellDraw {
                        item,
                        icon: icon.as_ref(),
                        rect,
                        m: grid.m,
                        selected: app.keyboard_nav && app.sel == Some(cell),
                        hovered: app.hover == Some(cell),
                        file_over: app.file_over == Some(cell),
                        drag_mark: mark.map(|mark| mark.after),
                        highlight: searching.then_some(terms.as_slice()),
                        missing,
                    },
                );

                // 按下拖走 = 换位（空白格也能拖），松在另一格 = 移过去；搜索时结果经过过滤，不拖。
                if !searching && !blocked {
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

                if response.clicked() && !blocked {
                    actions.push(Action::Activate(cell));
                }

                match info {
                    Some((guid, name, shell_path, is_folder, has_icon)) => {
                        if ui
                            .context_menu(&response)
                            .children(|ui| {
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
                            })
                            .is_some()
                        {
                            app.context_menu_open.set(true);
                        }
                    }
                    None => {
                        if ui
                            .context_menu(&response)
                            .children(|ui| {
                                blank_menu(ui, actions, cell);
                            })
                            .is_some()
                        {
                            app.context_menu_open.set(true);
                        }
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
    if ui.menu_item(t("启动", "Launch")).clicked() {
        actions.push(Action::Launch(cell));
    }
    if is_folder
        && ui
            .menu_item(t("打开文件夹面板", "Open folder panel"))
            .clicked()
    {
        actions.push(Action::OpenFolderPanel {
            guid: guid.to_string(),
        });
    }
    if ui.menu_item(t("编辑…", "Edit…")).clicked() {
        actions.push(Action::OpenEdit {
            guid: guid.to_string(),
        });
    }
    if ui.menu_item(t("重命名…", "Rename…")).clicked() {
        actions.push(Action::RenameItem {
            guid: guid.to_string(),
            name: name.to_string(),
        });
    }
    if ui.menu_item(t("创建副本", "Create copy")).clicked() {
        actions.push(Action::DuplicateItem { cell });
    }
    if ui.menu_item(t("插入空白格", "Insert empty slot")).clicked() {
        actions.push(Action::InsertBlank { cell });
    }
    ui.menu_separator();
    let can_reveal = shell_path.as_deref().is_some_and(|path| {
        !path.starts_with("::") && !path.to_ascii_lowercase().starts_with("shell:")
    });
    if ui
        .menu_item(t("打开所在文件夹", "Open containing folder"))
        .disabled(!can_reveal)
        .clicked()
        && let Some(path) = shell_path.clone()
    {
        actions.push(Action::RevealInFolder { path });
    }
    let _ = has_icon;
    let shell_actions = shell_path.is_some();
    if shell_actions {
        if ui
            .menu_item(t("系统右键菜单", "System context menu"))
            .clicked()
            && let Some(path) = shell_path.clone()
        {
            actions.push(Action::SystemMenu { path });
        }
        if ui.menu_item(t("属性", "Properties")).clicked()
            && let Some(path) = shell_path.clone()
        {
            actions.push(Action::ShowProperties { path });
        }
    }
    ui.menu_separator();
    if ui.menu_item(t("删除…", "Delete…")).danger().clicked() {
        actions.push(Action::RequestDeleteItem {
            guid: guid.to_string(),
            name: name.to_string(),
        });
    }
}

fn blank_menu(ui: &mut Ui<'_>, actions: &mut Vec<Action>, cell: CellRef) {
    if ui.menu_item(t("在此添加…", "Add here…")).clicked() {
        actions.push(Action::OpenCreate {
            section: cell.section,
            slot: Some(cell.slot),
        });
    }
    ui.submenu(t("添加系统位置", "Add system place"))
        .children(|ui| {
            for (name_zh, name_en, path) in SHELL_LOCATIONS {
                let name = t(name_zh, name_en);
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
    if ui.menu_item(t("插入空白格", "Insert empty slot")).clicked() {
        actions.push(Action::InsertBlank { cell });
    }
    if ui.menu_item(t("删除空白格", "Remove empty slot")).clicked() {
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
    /// 可用性检查发现缺失，格子置灰。
    missing: bool,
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
        missing,
    } = cell;
    let background = if file_over {
        c.selection_strong()
    } else if drag_mark.is_some() {
        c.accent.alpha(if c.dark { 0.10 } else { 0.06 })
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
        .bg(background)
        .rounded(8.0);
    if missing {
        style = style.opacity(0.45);
    }
    if file_over || selected {
        style = style.border(1.5, c.accent);
    }
    let line_h = (m.font * 1.35).ceil();
    let title_h = line_h * 2.0;
    // 参考 MyGo Launcher 的 titleTop：图标按单行标题视觉居中，同时给两行标题留出底部空间。
    let centered = (rect.h - m.icon - CELL_GAP - title_h / 2.0) / 2.0;
    let icon_top = centered.min(rect.h - m.icon - CELL_GAP - title_h).max(0.0);
    let icon_x = ((rect.w - m.icon) / 2.0).max(0.0);
    let label_w = (rect.w - 12.0).max(0.0);
    let label_x = ((rect.w - label_w) / 2.0).max(0.0);
    ui.container(style).children(|ui| {
        if let Some(after) = drag_mark {
            // 统一插入指示：一条圆头竖线落在两格/两页签的边界中间。
            let x = if after { rect.w - 1.25 } else { -1.25 };
            ui.container(
                Style::column()
                    .absolute()
                    .left(x)
                    .top(10.0)
                    .w(2.5)
                    .h((rect.h - 20.0).max(12.0))
                    .bg(c.accent)
                    .rounded(1.25),
            );
        }
        let Some(item) = item else {
            return;
        };
        ui.container(
            Style::column()
                .absolute()
                .left(icon_x)
                .top(icon_top)
                .size(m.icon, m.icon)
                .items_center()
                .justify_center(),
        )
        .children(|ui| {
            match icon {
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
            }
            if item.run_as_admin {
                // 管理员条目在图标左下角叠一个小盾牌。
                ui.container(
                    Style::column()
                        .absolute()
                        .left(-3.0)
                        .top((m.icon - 13.0).max(0.0))
                        .size(16.0, 16.0),
                )
                .children(|ui| {
                    ui.canvas(16.0, 16.0).paint(|p| {
                        p.rounded(Rect::new(0.5, 0.5, 15.0, 15.0), 7.5, Color::hex(0x1f2937));
                        p.icon(
                            IconName::Shield,
                            Rect::new(3.0, 2.5, 10.0, 11.0),
                            Color::hex(0xffffff),
                        );
                    });
                });
            }
        });
        ui.container(
            Style::column()
                .absolute()
                .left(label_x)
                .top(icon_top + m.icon + CELL_GAP)
                .w(label_w)
                .h(title_h)
                .items_center()
                .justify_center(),
        )
        .children(|ui| match highlight {
            None => {
                ui.text(item.name.as_str())
                    .text_size(m.font)
                    .line_height(line_h)
                    .line_clamp(2)
                    .text_align(Align::Center)
                    .text_color(c.fg)
                    .w(label_w);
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
                .line_height(line_h)
                .line_clamp(2)
                .text_align(Align::Center)
                .text_color(c.fg)
                .w(label_w);
            }
        });
    });
    let label = item.map_or_else(
        || t("空白格", "Empty slot").to_string(),
        |item| item.name.clone(),
    );
    let description = item.map(|item| {
        if item.path.is_empty() {
            t("留空条目", "Item without a path").to_string()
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
        .left(0.0)
        .w(width)
        .top(y)
        .h(SECTION_HEAD_H)
        .px(16.0)
        .items_center()
        .justify_between()
        .bg(c.bg);
    if stuck {
        style = style.border(0.0, c.border);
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
                .aria_label(tf(
                    format!("页面 {title}，{count} 项"),
                    format!("Page {title}, {count} items"),
                ))
                .paint(|_| {}),
        );
    });
    overlay.expect("节标题的交互层已声明")
}

fn keys(app: &mut Launcher, ui: &mut Ui<'_>, search: Option<&Response>, overlay_was_open: bool) {
    // 录制全局快捷键：下一组按键归它，Esc 取消，退格/Delete 清除。
    if app.shortcut_recording {
        if ui.take_key(Key::Escape) {
            app.shortcut_recording = false;
            ui.request_repaint();
            return;
        }
        if ui.take_key(Key::Backspace) || ui.take_key(Key::Delete) {
            app.shortcut_recording = false;
            app.change_shortcut(String::new());
            ui.request_repaint();
            return;
        }
        let pressed = ui.input().shortcuts.iter().copied().next();
        if let Some(shortcut) = pressed {
            if valid_global_shortcut(shortcut) {
                app.shortcut_recording = false;
                if let Some(text) = shortcut.to_text() {
                    app.change_shortcut(text);
                }
            } else {
                app.status = t(
                    "快捷键需要 Ctrl/Alt 或功能键",
                    "Shortcut needs Ctrl/Alt or a function key",
                )
                .to_string();
            }
            ui.request_repaint();
        }
        return;
    }
    // 本帧开始时只要开着覆层（设置/编辑/文件夹/菜单），Esc 只归覆层关闭用，
    // 不再继续触发「Esc 收起窗口」，也不让快捷键穿透到背后的格子。
    if overlay_was_open
        || app.settings_open
        || ui.is_dialog_open(DIALOG_EDIT)
        || ui.is_dialog_open(DIALOG_RENAME)
        || ui.is_dialog_open(DIALOG_CONFIRM)
        || ui.is_dialog_open(DIALOG_TITLE)
        || app.folder.is_some()
        || app.fab_popover_open
        || app.context_menu_open.get()
    {
        return;
    }
    let search_focus = search.is_some_and(Response::focused);
    if ui.shortcut_pressed(Shortcut::command(',')) {
        app.refresh_open_at_login();
        app.settings_open = true;
    }
    if ui.shortcut_pressed(Shortcut::command('f')) {
        app.activate_search();
        ui.request_repaint();
    }
    if ui.shortcut_pressed(Shortcut::parse("mod-l").expect("mod-l")) {
        app.toggle();
        app.prefs.layout = app.mode.pref();
        app.save_prefs();
    }
    // Esc 清空/收起搜索框（没有搜索时不影响别的）。
    if app.search_active && ui.take_key(Key::Escape) {
        app.query.clear();
        app.on_query_changed();
        app.search_active = false;
        app.focus_search = false;
        ui.clear_focus();
        ui.request_repaint();
        return;
    }
    if !search_focus {
        let mut navigated = false;
        for n in 1..=9u8 {
            let key = Shortcut::parse(&n.to_string()).expect("digit");
            if ui.shortcut_pressed(key) {
                app.goto_keyboard((n - 1) as usize);
                navigated = true;
            }
        }
        if ui.key_pressed(Key::Home) {
            app.goto_keyboard(0);
            navigated = true;
        }
        if ui.key_pressed(Key::End) {
            let last = app.store.categories.len().saturating_sub(1);
            app.goto_keyboard(last);
            navigated = true;
        }
        for (index, ch) in ITEM_KEYS.iter().enumerate() {
            if ui.shortcut_pressed(Shortcut::new(*ch)) {
                app.select_slot(index);
                navigated = true;
            }
        }
        if navigated {
            ui.clear_focus();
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
    if search_focus && app.searching() {
        let keys = ui.input().keys.clone();
        if keys.contains(&Key::Down) {
            app.move_sel(0, 1);
            ui.clear_focus();
            return;
        }
        if keys.contains(&Key::Up) {
            app.move_sel(0, -1);
            ui.clear_focus();
            return;
        }
        if keys.contains(&Key::Enter) {
            app.launch();
        }
        return;
    }
    if !search_focus {
        let mut arrows = false;
        if ui.key_pressed(Key::Left) {
            app.move_sel(-1, 0);
            arrows = true;
        }
        if ui.key_pressed(Key::Right) {
            app.move_sel(1, 0);
            arrows = true;
        }
        if ui.key_pressed(Key::Up) {
            app.move_sel(0, -1);
            arrows = true;
        }
        if ui.key_pressed(Key::Down) {
            app.move_sel(0, 1);
            arrows = true;
        }
        if arrows {
            ui.clear_focus();
        }
        if ui.key_pressed(Key::Enter) {
            app.launch();
        }
    }
    if ui.take_key(Key::Escape) {
        app.put_away(ui);
    }
}

/// 录像得到的组合键能否当全局快捷键：需要 Ctrl/Alt，或单独的功能键。
fn valid_global_shortcut(shortcut: Shortcut) -> bool {
    let key_ok = match shortcut.key {
        KeyCode::Char(c) => c.is_ascii_alphanumeric() || "`-=[]\\;',./".contains(c),
        KeyCode::Named(key) => matches!(
            key,
            Key::Backspace
                | Key::Delete
                | Key::Insert
                | Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::Enter
                | Key::Tab
                | Key::Space
                | Key::Escape
                | Key::PageUp
                | Key::PageDown
                | Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        ),
    };
    let function = matches!(
        shortcut.key,
        KeyCode::Named(
            Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        )
    );
    key_ok && (function || shortcut.mods.ctrl || shortcut.mods.alt)
}

/// 设置「关于」里更新状态的一行说明。
fn update_status_text(state: &UpdateState) -> String {
    match state {
        UpdateState::Idle => tf(
            format!("尚未检查（当前 v{}）", updater::VERSION),
            format!("Not checked yet (current v{})", updater::VERSION),
        ),
        UpdateState::Checking => t("正在检查更新…", "Checking for updates…").to_string(),
        UpdateState::Latest => t("已是最新版本", "Up to date").to_string(),
        UpdateState::Found(info) => tf(
            format!("发现新版本 v{}", info.version),
            format!("New version v{} available", info.version),
        ),
        UpdateState::Downloading { version } => tf(
            format!("正在下载 v{version}…"),
            format!("Downloading v{version}…"),
        ),
        UpdateState::Ready(downloaded) => tf(
            format!("v{} 已下载，重启后生效", downloaded.version),
            format!("v{} downloaded; restart to apply", downloaded.version),
        ),
        UpdateState::Failed(reason) => tf(
            format!("检查失败：{reason}"),
            format!("Check failed: {reason}"),
        ),
    }
}

/// 偏好里存的快捷键文本显示成 `Ctrl+Shift+Space` 这样的标签。
fn shortcut_label_text(stored: &str) -> String {
    if stored.trim().is_empty() {
        return t("未设置", "Not set").to_string();
    }
    match desktop::parse_shortcut(stored) {
        Some(shortcut) => shortcut.to_string(),
        None => stored.to_string(),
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

    /// Ctrl+F 展开搜索框并把它聚焦。
    fn open_search(h: &mut Harness<Launcher>) {
        h.shortcut(Shortcut::command('f'));
        h.frame();
        h.frame();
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
        h.click(Role::Button, "设置");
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
        // 默认滚轮切页：按住 Shift 才滚动网格。
        h.hold_shift(true);
        h.scroll_at((400.0, 400.0), 0.0, 500.0);
        h.hold_shift(false);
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

        // 空白格仍能命中；单击空白格不选中也不启动。
        let rect = grid.cell_rect(1, 0.0);
        let y = TOP_BAR_H + SECTION_HEAD_H + rect.y + 10.0;
        assert_eq!(
            h.app.hit(rect.x + 10.0, y),
            Some(CellRef {
                section: 0,
                slot: 1
            })
        );
        h.click_at((rect.x + 10.0, y));
        assert_eq!(h.app.sel, None);
        assert!(h.app.status.is_empty(), "{}", h.app.status);
    }

    #[test]
    fn single_click_launches_the_item() {
        let mut h = harness();
        h.frame();
        let grid = Grid::new(h.app.win.0, h.app.sizes);
        let rect = grid.cell_rect(0, 0.0);
        let x = rect.x + 10.0;
        let y = TOP_BAR_H + SECTION_HEAD_H + rect.y + 10.0;

        // 演示数据没有路径：单击直接尝试启动并停下来说清楚，不进入「已选」。
        h.click_at((x, y));
        assert!(h.app.status.contains("没有路径"), "{}", h.app.status);
        assert!(!h.app.status.contains("已选"));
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
    fn fab_adds_a_page_in_scroll_mode_and_tab_menu_renames_and_removes_it() {
        let base = temp_base("pages");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        // 卷轴模式没有顶栏新建按钮，改成 FAB 菜单。
        assert!(h.find(Role::Button, "新建页面").is_none());
        h.click(Role::Button, "添加");
        h.click(Role::MenuItem, "新建页面");
        assert_eq!(h.app.store.categories.len(), 2);
        assert_eq!(h.app.section, 1);
        assert_eq!(h.app.store.categories[1].name, "新页面");
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.frame();
        h.secondary_click(Role::Button, "新页面");
        h.click(Role::MenuItem, "重命名…");
        // 页面改名弹窗极简：没有「名称」标签，用读屏名页面名称找到输入框。
        assert!(h.find(Role::Label, "名称").is_none());
        h.click(Role::TextInput, "页面名称");
        h.shortcut(Shortcut::command('a'));
        h.type_text("Work");
        h.click(Role::Button, "保存");
        assert_eq!(h.app.store.categories[1].name, "Work");

        // 分页页签行的 + 还能新建页面。
        h.click(Role::Button, "+");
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
        h.click(Role::Switch, "关闭后在托盘运行");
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
        open_search(&mut h);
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
        open_search(&mut h);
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
        assert!(h.app.status.contains("没有路径"), "{}", h.app.status);

        // 路径也参与匹配，且大小写不敏感。
        open_search(&mut h);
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
    fn search_matches_name_and_path_but_not_arguments() {
        let base = temp_base("search-default");
        let mut store = Store::empty(&base);
        store.categories.clear();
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
        store.categories.push(Category {
            guid: store::new_guid(),
            name: String::from("第一页"),
            slots: vec![Some(id)],
        });
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        open_search(&mut h);
        h.type_text("notes");
        assert_eq!(h.app.frames.len(), 1, "默认匹配路径");
        h.shortcut(Shortcut::command('a'));
        h.type_text("secret-flag");
        assert!(h.app.frames.is_empty(), "参数不参与默认搜索");
    }

    #[test]
    fn search_arrow_keys_walk_results_and_enter_launches() {
        let mut h = Harness::with(
            Setup::new().size(920, 640),
            Launcher::with_store(search_store()),
        );
        h.frame();
        open_search(&mut h);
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
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        assert_eq!(h.app.mode, ViewMode::Paged);
        open_search(&mut h);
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
    fn context_menu_offers_shell_actions_and_edit_refreshes_icon() {
        let base = temp_base("shell-menu");
        let first = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        assert!(h.find(Role::MenuItem, "打开所在文件夹").is_some());
        assert!(
            h.find(Role::MenuItem, "更新图标").is_none(),
            "更新图标移到编辑对话框"
        );
        assert!(h.find(Role::MenuItem, "创建副本").is_some());
        assert!(h.find(Role::MenuItem, "系统右键菜单").is_some());
        assert!(h.find(Role::MenuItem, "属性").is_some());
        h.click(Role::MenuItem, "编辑…");
        assert!(h.find(Role::Button, "更新图标").is_some());
        h.click(Role::Button, "更新图标");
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
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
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
        h.frame();
        assert!(
            h.app.folder.is_some(),
            "单击文件夹条目展开面板而不是直接启动"
        );
        assert!(h.find(Role::Button, "Child.txt").is_some());
        assert!(h.find(Role::Button, "Sub").is_some());
        assert!(h.find(Role::Button, "在资源管理器中打开").is_some());
        // Esc 先关文件夹浮层，不收起窗口。
        let output = h.key(Key::Escape);
        h.frame();
        assert!(!output.minimize_window, "Esc 只关文件夹浮层");
        assert!(h.app.folder.is_none());
        assert!(h.find(Role::Button, "Child.txt").is_none());
    }

    #[test]
    fn prefs_remember_layout_and_icon_size() {
        let base = temp_base("prefs-shape");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        h.click(Role::Button, "设置");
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
        h.click(Role::Switch, "新条目使用绝对路径");
        assert!(!h.app.store.settings.absolute_paths);
        h.click(Role::Button, "转为便携");
        let item = h.app.store.at(0, 0).expect("条目还在").clone();
        assert_eq!(item.path, "tool.exe", "相对路径只留相对基准目录的形式");
        assert!(!h.app.store.settings.absolute_paths);
        let reopened = Store::open(&base).store;
        assert!(!reopened.settings.absolute_paths);
        assert_eq!(reopened.at(0, 0).map(|i| i.path.as_str()), Some("tool.exe"));

        h.click(Role::Button, "转为绝对");
        let item = h.app.store.at(0, 0).expect("条目还在").clone();
        assert_eq!(item.path, file.to_string_lossy());
        assert!(h.app.store.settings.absolute_paths);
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
        open_search(&mut h);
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
        assert_eq!(
            h.app.hit(rect.x + 10.0, y),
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
        h.key(Key::Down);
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

    #[test]
    fn search_icon_collapses_and_ctrl_f_focuses_the_input() {
        let mut h = harness();
        h.frame();
        assert!(
            h.find(Role::TextInput, "搜索").is_none(),
            "未激活时只显示搜索图标"
        );
        let icon = h.find(Role::Button, "搜索").expect("搜索图标按钮");
        h.click_at(icon.center());
        h.frame();
        h.frame();
        assert!(h.find(Role::TextInput, "搜索").is_some());
        h.type_text("abc");
        assert_eq!(h.app.query, "abc");
        h.key(Key::Escape);
        h.frame();
        assert!(!h.app.search_active && h.app.query.is_empty());
        assert!(h.find(Role::TextInput, "搜索").is_none(), "Esc 收起回图标");

        open_search(&mut h);
        assert!(h.find(Role::TextInput, "搜索").is_some());
        h.type_text("x");
        assert_eq!(h.app.query, "x", "Ctrl+F 自动聚焦输入框");
    }

    #[test]
    fn keyboard_navigation_crosses_pages_and_scroll_sections() {
        let mut store = Store::empty(Path::new("."));
        store.categories.clear();
        let mut add_page = |name: &str, count: usize| {
            let mut slots = Vec::new();
            for i in 0..count {
                let guid = store::new_guid();
                store.apps.insert(
                    guid.clone(),
                    AppItem {
                        guid: guid.clone(),
                        name: format!("{name} {i}"),
                        ..AppItem::default()
                    },
                );
                slots.push(Some(guid));
            }
            store.categories.push(Category {
                guid: store::new_guid(),
                name: name.to_string(),
                slots,
            });
        };
        add_page("A", 1);
        add_page("B", 1);
        add_page("C", 1);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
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
                slot: 0
            }),
            "卷轴里向下越过一节自动到下一节"
        );
        h.key(Key::Down);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 2,
                slot: 0
            })
        );
        h.key(Key::Right);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            }),
            "最后一格向右回到第一节"
        );

        // 分页模式同样自动翻页。
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.frame();
        h.key(Key::Right);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 1,
                slot: 0
            }),
            "分页最后一格向右翻到下一页"
        );
    }

    #[test]
    fn keyboard_navigation_scrolls_the_chosen_cell_into_view() {
        let mut store = Store::empty(Path::new("."));
        store.categories.clear();
        for (page, count) in [("A", 60usize), ("B", 1usize)] {
            let mut slots = Vec::new();
            for i in 0..count {
                let guid = store::new_guid();
                store.apps.insert(
                    guid.clone(),
                    AppItem {
                        guid: guid.clone(),
                        name: format!("{page} {i}"),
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
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.app.sel = Some(CellRef {
            section: 0,
            slot: 59,
        });
        h.frame();
        h.key(Key::Down);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 1,
                slot: 0
            })
        );
        h.frame();
        assert!(h.app.offset > 0.0, "键盘选到视野外的格子会自动滚过去");
    }

    #[test]
    fn wheel_switches_sections_in_paged_layout_only() {
        let mut h = harness();
        h.frame();
        // 卷轴布局：滚轮是自然滚动，不切页。
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.frame();
        assert_eq!(h.app.section, 0, "卷轴布局滚轮不切页");
        assert!(h.app.offset > 0.0, "卷轴布局滚轮自然滚动");

        h.app.offset = 0.0;
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.frame();
        assert_eq!(h.app.mode, ViewMode::Paged);
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.frame();
        assert_eq!(h.app.section, 1, "分页布局滚轮切到下一节");

        let before = h.app.paged_offset;
        h.hold_shift(true);
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.hold_shift(false);
        h.frame();
        assert_eq!(h.app.section, 1, "Shift+滚轮不切页");
        assert!(h.app.paged_offset >= before, "Shift+滚轮滚动网格");

        h.app.prefs.wheel_pages = false;
        h.app.paged_offset = 0.0;
        h.frame();
        let before = h.app.section;
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.frame();
        assert_eq!(h.app.section, before, "关闭后普通滚轮只滚动");
        h.hold_shift(true);
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.hold_shift(false);
        h.frame();
        assert_ne!(h.app.section, before, "关闭后 Shift+滚轮切页");
    }

    #[test]
    fn settings_appearance_picks_accent_and_window_title() {
        let base = temp_base("appearance-settings");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Button, "强调色 Rust Blue");
        assert_eq!(h.app.prefs.accent, "rust-blue");
        assert_eq!(Prefs::load(&base).accent, "rust-blue", "强调色进偏好");
        h.click(Role::Button, "编辑");
        h.frame();
        h.click(Role::TextInput, "标题");
        h.type_text("My Launcher");
        h.click(Role::Button, "确定");
        assert_eq!(h.app.prefs.title, "My Launcher");
        assert_eq!(Prefs::load(&base).title, "My Launcher");
        assert_eq!(h.app.window_title(), "My Launcher");
    }

    #[test]
    fn settings_shortcut_is_unset_by_default_and_records_or_clears() {
        let base = temp_base("shortcut-settings");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        assert_eq!(h.app.prefs.shortcut, "", "全局快捷键默认不设置");
        h.click(Role::Button, "设置");
        h.click(Role::Link, "行为");
        h.click(Role::Button, "未设置");
        assert!(h.app.shortcut_recording);
        h.shortcut(Shortcut::parse("ctrl-alt-space").expect("shortcut"));
        assert!(!h.app.shortcut_recording);
        assert!(!h.app.prefs.shortcut.is_empty());
        assert_eq!(Prefs::load(&base).shortcut, h.app.prefs.shortcut);
        assert!(
            h.find(Role::Button, "Ctrl+Alt+Space").is_some(),
            "设置里显示录到的快捷键"
        );
        h.click(Role::Button, "清除");
        assert!(h.app.prefs.shortcut.is_empty());
        assert!(h.find(Role::Button, "未设置").is_some());
    }

    #[test]
    fn settings_check_availability_marks_missing_items() {
        let base = temp_base("availability");
        let file = make_file(&base, "ok.exe");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[file]);
        let gone = AppItem {
            guid: store::new_guid(),
            name: String::from("Gone"),
            path: base.join("gone.exe").to_string_lossy().into_owned(),
            ..AppItem::default()
        };
        let gone_guid = gone.guid.clone();
        store.categories[0].slots.push(Some(gone_guid.clone()));
        store.apps.insert(gone_guid.clone(), gone);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Link, "数据");
        h.click(Role::Button, "检查可用性");
        assert!(h.app.missing.contains(&gone_guid));
        assert_eq!(h.app.missing.len(), 1);
        assert!(h.app.status.contains("不可用"), "{}", h.app.status);
        let ok_guid = h.app.store.categories[0].slots[0]
            .clone()
            .expect("第一个槽位");
        assert!(!h.app.missing.contains(&ok_guid));
    }

    #[test]
    fn settings_refresh_reloads_manual_data_edit() {
        let base = temp_base("refresh-data");
        let file = make_file(&base, "a.exe");
        let mut disk = Store::open(&base).store;
        disk.add_paths_at(0, 0, &[file]);
        disk.save().expect("写数据文件");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        assert_eq!(h.app.store.at(0, 0).map(|i| i.name.as_str()), Some("a"));
        let mut edited = Store::open(&base).store;
        if let Some(item) = edited.apps.values_mut().next() {
            item.name = String::from("Edited");
        }
        edited.save().expect("写手工修改");
        h.click(Role::Button, "设置");
        h.click(Role::Link, "数据");
        h.click(Role::Button, "刷新");
        assert_eq!(
            h.app.store.at(0, 0).map(|i| i.name.as_str()),
            Some("Edited")
        );
        assert!(h.app.status.contains("已刷新"), "{}", h.app.status);
    }

    #[test]
    fn fab_adds_system_location_and_running_window() {
        let base = temp_base("fab");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "添加");
        h.frame();
        assert!(h.find(Role::MenuItem, "系统常用").is_some());
        assert!(h.find(Role::MenuItem, "运行中的窗口").is_some());
        h.click(Role::MenuItem, "系统常用");
        h.frame();
        h.click(Role::MenuItem, "回收站");
        h.frame();
        let item = h.app.store.at(0, 0).expect("回收站加到当前页");
        assert_eq!(item.name, "回收站");
        assert!(h.app.status.contains("已添加"), "{}", h.app.status);

        // 运行中的窗口列表由平台读取；测试里直接放入一条并走同一菜单。
        let exe = make_file(&base, "demo-app.exe");
        h.click(Role::Button, "添加");
        h.frame();
        h.app.fab_windows = vec![platform::RunningWindow {
            name: String::from("Demo App"),
            title: String::from("Demo Window"),
            path: exe.to_string_lossy().into_owned(),
        }];
        h.app.fab_windows_loaded = true;
        h.click(Role::MenuItem, "运行中的窗口");
        h.frame();
        h.click(Role::MenuItem, "Demo App");
        h.frame();
        let at = h.app.store.slots_len(0) - 1;
        let added = h.app.store.at(0, at).expect("运行中的窗口加进来了");
        assert_eq!(added.name, "Demo App");
        assert_eq!(added.path, exe.to_string_lossy());
        assert!(!added.working_dir.is_empty());
    }

    #[test]
    fn app_icon_import_clear_and_preview() {
        let base = temp_base("app-icon");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        let png = base.join("pick.png");
        let data = crate::icons::encode_png_rgba(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        std::fs::write(&png, data).expect("写图标");
        h.app.set_app_icon_from_file(&png, 0);
        assert!(h.app.prefs.app_icon.contains("custom-icons"));
        assert_eq!(Prefs::load(&base).app_icon, h.app.prefs.app_icon);
        assert!(h.app.app_icon_preview().is_some());
        let options = desktop::window_options(&Prefs::load(&base), &base);
        assert_eq!(options.icon.expect("窗口图标").size(), (2, 2));

        let custom_full = base.join(h.app.prefs.app_icon.trim_start_matches("./"));
        assert!(custom_full.exists());
        h.app.clear_app_icon();
        assert!(!custom_full.exists(), "清除程序图标后旧自定义文件应删除");
        assert!(h.app.prefs.app_icon.is_empty());
        assert!(Prefs::load(&base).app_icon.is_empty());
        assert!(h.app.app_icon_preview().is_none());
        assert_eq!(
            desktop::window_options(&Prefs::load(&base), &base)
                .icon
                .expect("内置图标")
                .size(),
            (512, 512)
        );
    }

    #[test]
    fn settings_shows_program_icon_and_system_picker_controls() {
        let base = temp_base("icon-controls");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        h.click(Role::Button, "设置");
        assert!(h.find(Role::Button, "系统图标").is_some());
        assert!(h.find(Role::Button, "选择图标…").is_some());
        h.click(Role::Button, "关闭");
        h.frame();
        let first = make_file(&base, "a.exe");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "编辑…");
        assert!(h.find(Role::Button, "系统图标…").is_some());
    }

    #[test]
    fn keyboard_letters_home_end_and_hover_selection() {
        let mut h = harness();
        h.frame();
        h.shortcut(Shortcut::parse("q").expect("q"));
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
        assert!(h.app.keyboard_nav);
        h.shortcut(Shortcut::parse("e").expect("e"));
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 2
            })
        );
        h.key(Key::End);
        assert_eq!(h.app.section, 4);
        h.key(Key::Home);
        assert_eq!(h.app.section, 0);

        // 指针移进一格会选中它供方向键继续，但不算键盘高亮。
        let at = cell_center(&h, 0, 1);
        h.move_to(at);
        h.frame();
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 1
            })
        );
        assert!(!h.app.keyboard_nav);
        h.key(Key::Right);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 2
            })
        );
    }

    #[test]
    fn escape_puts_the_window_away() {
        let mut h = harness();
        h.frame();
        h.app.background_ready = true;
        h.app.waker = Some(Waker::new(|| {}));
        h.key(Key::Escape);
        assert!(h.app.hide_requested, "开托盘时 Esc 藏到托盘");
        h.app.hide_requested = false;
        h.app.store.settings.background_on_close = false;
        let output = h.key(Key::Escape);
        assert!(output.minimize_window, "关掉托盘后 Esc 最小化，且同帧生效");
    }

    #[test]
    fn escape_closes_settings_instead_of_hiding_window() {
        let base = temp_base("settings-esc");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "设置");
        h.frame();
        assert!(h.find(Role::Link, "行为").is_some());
        let output = h.key(Key::Escape);
        h.frame();
        assert!(!output.minimize_window, "Esc 只关设置");
        assert!(!h.app.hide_requested, "Esc 不隐藏窗口");
        assert!(h.find(Role::Link, "行为").is_none(), "设置已关闭");
    }

    #[test]
    fn settings_data_actions_show_toast() {
        let base = temp_base("data-toast");
        let mut store = Store::open(&base).store;
        store.save().expect("写数据文件");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, true));
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Link, "数据");
        h.click(Role::Button, "刷新");
        h.frame();
        assert!(h.app.status.contains("已刷新"), "{}", h.app.status);
        assert!(
            h.find(Role::Status, "已刷新数据").is_some(),
            "成功 toast 在设置顶层显示"
        );
        std::fs::remove_file(Store::open(&base).store.path).expect("删数据文件");
        h.click(Role::Button, "刷新");
        h.frame();
        assert!(
            h.find(Role::Status, "数据文件不存在").is_some(),
            "失败也有 toast"
        );
    }

    #[test]
    fn paged_drag_cell_to_another_page_tab() {
        let base = temp_base("paged-drag");
        let a = make_file(&base, "a");
        let b = make_file(&base, "b");
        let mut store = Store::empty(&base);
        store.add_paths_at(0, 0, &[a]);
        let second = store.add_category("B");
        store.add_paths_at(second, 0, &[b]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.frame();
        let from = cell_center(&h, 0, 0);
        let tab = h.get(Role::Button, "B").center();
        h.drag_at(from, tab);
        h.frame();
        assert_eq!(h.app.store.slots_len(0), 0, "源页不再有这一格");
        let names: Vec<_> = (0..h.app.store.slots_len(second))
            .filter_map(|slot| h.app.store.at(second, slot).map(|i| i.name.clone()))
            .collect();
        assert_eq!(names, vec![String::from("b"), String::from("a")]);
    }

    #[test]
    fn scroll_drop_on_blank_area_appends_to_that_section() {
        let base = temp_base("scroll-blank-drop");
        let a = make_file(&base, "a");
        let b = make_file(&base, "b");
        let mut store = Store::empty(&base);
        store.add_paths_at(0, 0, &[a]);
        let second = store.add_category("B");
        store.add_paths_at(second, 0, &[b]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        let from = cell_center(&h, 0, 0);
        let frame = h.app.frames[1];
        let blank = (600.0, TOP_BAR_H + frame.top + SECTION_HEAD_H + 30.0);
        assert!(h.app.hit(blank.0, blank.1).is_none(), "落点在空白处");
        h.drag_at(from, blank);
        h.frame();
        assert_eq!(h.app.store.slots_len(0), 0);
        let names: Vec<_> = (0..h.app.store.slots_len(second))
            .filter_map(|slot| h.app.store.at(second, slot).map(|i| i.name.clone()))
            .collect();
        assert_eq!(names, vec![String::from("b"), String::from("a")]);
    }

    #[test]
    fn system_icon_picker_defaults_to_shell32() {
        let (start, index) = icon_picker_start(Path::new("."), "", 0);
        assert!(
            start.to_ascii_lowercase().ends_with("shell32.dll"),
            "{start}"
        );
        assert_eq!(index, 0);
        let (start, _) =
            icon_picker_start(Path::new("."), "./rust-launcher-data/custom-icons/a.png", 0);
        assert!(
            start.to_ascii_lowercase().ends_with("shell32.dll"),
            "{start}"
        );
    }

    #[test]
    fn settings_about_offers_update_check() {
        let base = temp_base("update-ui");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Link, "关于");
        assert!(h.find(Role::Button, "检查更新").is_some());
        assert!(h.find(Role::Label, "更新").is_some());
        assert!(
            h.find(Role::Button, "github.com/canwdev/rust-launcher")
                .is_some()
        );
        assert!(h.find(Role::Button, "重启").is_some());
        assert!(h.find(Role::Button, "退出").is_some());
        assert!(h.find(Role::Label, "MIT").is_none(), "MIT 改成 GitHub 链接");
        assert!(h.find(Role::Label, "界面").is_none(), "去掉界面与数据介绍");
    }

    #[test]
    fn fab_menu_wheel_does_not_switch_paged_sections() {
        let base = temp_base("fab-wheel");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.frame();
        h.click(Role::Button, "添加");
        h.frame();
        h.click(Role::MenuItem, "系统常用");
        h.frame();
        assert!(h.app.fab_popover_open);
        h.scroll_at((760.0, 360.0), 0.0, 120.0);
        h.frame();
        assert_eq!(h.app.section, 0, "菜单里的滚轮不切页");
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
    #[test]
    fn search_down_key_unfocuses_input_for_arrow_navigation() {
        let base = temp_base("search-down-blur");
        let mut store = Store::empty(&base);
        store.categories[0].slots = Vec::new();
        for name in ["Alpha", "Alpaca"] {
            let guid = store::new_guid();
            store.apps.insert(
                guid.clone(),
                AppItem {
                    guid: guid.clone(),
                    name: name.to_string(),
                    ..AppItem::default()
                },
            );
            store.categories[0].slots.push(Some(guid));
        }
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        open_search(&mut h);
        h.type_text("al");
        h.key(Key::Down);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
        h.key(Key::Right);
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 1
            }),
            "按下键选结果后取消输入框聚焦，左右键可以移动选中"
        );
    }

    #[test]
    fn open_menu_or_settings_blocks_grid_hover_and_keys() {
        let base = temp_base("overlay-blocks-grid");
        let files = [make_file(&base, "a"), make_file(&base, "b")];
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &files);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        let first = cell_center(&h, 0, 0);
        let second = cell_center(&h, 0, 1);
        h.secondary_click_at(first);
        h.frame();
        assert!(h.app.context_menu_open.get());
        h.move_to(second);
        h.frame();
        assert!(h.app.hover.is_none(), "菜单打开时格子不响应悬停");
        let before = h.app.sel;
        h.key(Key::Right);
        assert_eq!(h.app.sel, before, "菜单打开时键盘不操作格子");

        // Esc 先关菜单，不收起窗口；再打开设置：同样不响应悬停/键盘。
        let output = h.key(Key::Escape);
        h.frame();
        assert!(!output.minimize_window, "Esc 只关右键菜单");
        assert!(!h.app.hide_requested, "Esc 不隐藏窗口");
        assert!(h.find(Role::MenuItem, "启动").is_none(), "右键菜单已关闭");
        h.click(Role::Button, "设置");
        h.frame();
        h.move_to(first);
        h.frame();
        assert!(h.app.hover.is_none(), "设置打开时格子不响应悬停");
        let before = h.app.sel;
        h.key(Key::Right);
        assert_eq!(h.app.sel, before, "设置打开时键盘不操作格子");
    }

    #[test]
    fn keyboard_selection_after_settings_does_not_reopen_settings_on_enter() {
        let mut h = harness();
        h.frame();
        h.click(Role::Button, "设置");
        h.frame();
        h.key(Key::Escape);
        h.frame();
        assert!(h.find(Role::Link, "行为").is_none());
        h.shortcut(Shortcut::parse("q").expect("q"));
        assert_eq!(
            h.app.sel,
            Some(CellRef {
                section: 0,
                slot: 0
            })
        );
        h.key(Key::Enter);
        h.frame();
        assert!(
            h.find(Role::Link, "行为").is_none(),
            "键盘选中条目后回车启动条目，不应重新打开设置"
        );
    }

    #[test]
    fn enter_confirms_title_and_rename_dialogs() {
        let base = temp_base("enter-confirm");
        let file = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[file]);
        let mut h = Harness::with(
            Setup::new().size(920, 640),
            Launcher::with_store(store.clone()),
        );
        h.app.persist = true;
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Button, "编辑");
        h.frame();
        h.click(Role::TextInput, "标题");
        h.type_text("Enter Title");
        h.key(Key::Enter);
        h.frame();
        assert_eq!(h.app.prefs.title, "Enter Title");
        assert!(
            h.find(Role::TextInput, "标题").is_none(),
            "回车确认后关闭标题框"
        );
        h.key(Key::Escape);
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "重命名…");
        h.click(Role::TextInput, "名称");
        h.shortcut(Shortcut::command('a'));
        h.type_text("Renamed");
        h.key(Key::Enter);
        h.frame();
        assert_eq!(
            h.app.store.at(0, 0).map(|i| i.name.as_str()),
            Some("Renamed")
        );
        assert!(h.app.rename.is_none(), "回车确认后关闭改名框");
    }

    #[test]
    fn tab_hover_switches_page_and_drag_onto_tab_copies_or_moves() {
        let base = temp_base("tab-hover-drag");
        let a = make_file(&base, "a");
        let b = make_file(&base, "b");
        let mut store = Store::empty(&base);
        store.add_paths_at(0, 0, &[a]);
        let second = store.add_category("B");
        store.add_paths_at(second, 0, &[b]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.frame();
        let tab = h.get(Role::Button, "B").center();
        h.move_to(tab);
        h.advance(Duration::from_millis(260));
        assert_eq!(h.app.section, second, "悬停页签 200ms 后切到该页");

        // 回到第一页，按 Ctrl 把条目拖到 B 页签：复制一份到 B 页末尾。
        h.click(Role::Button, "第一页");
        h.frame();
        let from = cell_center(&h, 0, 0);
        let tab = h.get(Role::Button, "B").center();
        h.hold_command(true);
        h.drag_at(from, tab);
        h.hold_command(false);
        h.frame();
        assert_eq!(h.app.store.slots_len(0), 1, "复制时源页保留");
        let names: Vec<_> = (0..h.app.store.slots_len(second))
            .filter_map(|slot| h.app.store.at(second, slot).map(|i| i.name.clone()))
            .collect();
        assert_eq!(names, vec![String::from("b"), String::from("a 副本")]);
    }

    #[test]
    fn settings_appearance_has_language_selector_and_compact_edges() {
        let base = temp_base("language-selector");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "设置");
        assert!(h.find(Role::ComboBox, "语言").is_some());
        h.click(Role::ComboBox, "语言");
        h.frame();
        assert!(h.find(Role::ListBoxOption, "English").is_some());
        assert!(h.find(Role::ListBoxOption, "中文").is_some());
        h.key(Key::Escape);
        h.frame();
        assert_eq!(h.app.prefs.language, LanguagePref::System);
    }

    #[test]
    fn clicking_top_left_icon_switches_layout() {
        let mut h = harness();
        h.frame();
        h.click(Role::Button, "切换布局");
        h.frame();
        assert_eq!(h.app.mode, ViewMode::Paged);
        h.click(Role::Button, "切换布局");
        h.frame();
        assert_eq!(h.app.mode, ViewMode::Scroll);
    }

    #[test]
    fn wheel_pages_switch_is_disabled_in_scroll_layout() {
        let base = temp_base("wheel-disabled");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Link, "行为");
        h.click(Role::Switch, "滚轮切换页面");
        h.frame();
        assert!(h.app.prefs.wheel_pages, "卷轴布局下开关禁用，不应被切换");
        h.click(Role::Link, "外观");
        h.click(Role::RadioButton, "分页");
        h.frame();
        h.click(Role::Link, "行为");
        h.frame();
        h.click(Role::Switch, "滚轮切换页面");
        assert!(!h.app.prefs.wheel_pages, "分页布局下可以切换");
    }

    #[test]
    fn rename_item_dialog_is_minimal_and_edit_path_has_file_picker() {
        let base = temp_base("minimal-dialogs");
        let file = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[file]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "重命名…");
        h.frame();
        assert!(
            h.find(Role::Label, "名称").is_none(),
            "条目改名不要名称标签"
        );
        assert!(h.find(Role::TextInput, "名称").is_some());
        h.key(Key::Escape);
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "编辑…");
        h.frame();
        assert!(h.find(Role::Button, "选择文件").is_some());
    }

    #[test]
    fn clicking_outside_context_menu_does_not_activate_the_cell() {
        let mut h = harness();
        h.frame();
        let first = cell_center(&h, 0, 0);
        let second = cell_center(&h, 0, 9);
        h.secondary_click_at(first);
        h.frame();
        assert!(h.app.context_menu_open.get());
        h.click_at(second);
        h.frame();
        assert!(!h.app.context_menu_open.get(), "点到菜单外面会关掉菜单");
        assert!(
            h.app.status.is_empty(),
            "菜单外的点击不应启动/操作格子：{}",
            h.app.status
        );
    }

    #[test]
    fn escape_closes_edit_dialog_without_hiding_window() {
        let base = temp_base("edit-esc");
        let file = make_file(&base, "a");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[file]);
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "编辑…");
        h.frame();
        assert!(h.app.edit.is_some());
        let output = h.key(Key::Escape);
        h.frame();
        assert!(h.app.edit.is_none(), "Esc 关掉编辑弹窗");
        assert!(!output.minimize_window, "Esc 不应最小化窗口");
        assert!(!h.app.hide_requested, "Esc 不应藏到托盘");
    }

    #[test]
    fn folder_panel_navigates_and_closes_outside_without_activating_grid() {
        let base = temp_base("folder-nav");
        let folder = base.join("Folder");
        std::fs::create_dir_all(folder.join("Sub")).expect("建子目录");
        std::fs::write(folder.join("Child.txt"), b"x").expect("写子文件");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, std::slice::from_ref(&folder));
        let folder_guid = store.categories[0].slots[0].clone().expect("文件夹条目");
        while store.categories[0].slots.len() < 5 {
            store.categories[0].slots.push(None);
        }
        let empty_guid = store::new_guid();
        store.apps.insert(
            empty_guid.clone(),
            AppItem {
                guid: empty_guid.clone(),
                name: String::from("Empty"),
                ..AppItem::default()
            },
        );
        store.categories[0].slots.push(Some(empty_guid));
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.frame();
        h.click_at(cell_center(&h, 0, 0));
        h.frame();
        assert!(h.app.folder.is_some());
        h.click(Role::Button, "Sub");
        h.frame();
        assert_eq!(
            h.app.folder.as_ref().map(|panel| panel.path.clone()),
            Some(folder.join("Sub"))
        );
        h.click(Role::Button, "上级文件夹");
        h.frame();
        assert_eq!(
            h.app.folder.as_ref().map(|panel| panel.path.clone()),
            Some(folder.clone())
        );
        // 点浮层外面：关掉浮层，也不启动下面的空白路径条目。
        h.click_at(cell_center(&h, 0, 5));
        h.frame();
        assert!(h.app.folder.is_none());
        assert!(h.app.status.is_empty(), "{}", h.app.status);
        let _ = folder_guid;
    }

    #[cfg(windows)]
    #[test]
    fn edit_clear_then_update_icon_regenerates_and_prunes_old_custom_icon() {
        let base = temp_base("edit-icon-refresh");
        let first = make_file(&base, "a.txt");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let png = base.join("pick.png");
        let data = crate::icons::encode_png_rgba(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        std::fs::write(&png, data).expect("写图标");
        let stored = crate::icons::import_custom_icon(&base, &png, 0).expect("收自定义图标");
        let guid = store.categories[0].slots[0].clone().expect("条目");
        store.apps.get_mut(&guid).expect("有条目").icon = stored.clone();
        let old_full = base.join(stored.trim_start_matches("./"));
        assert!(old_full.exists());
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.app.persist = true;
        h.frame();
        h.secondary_click_at(cell_center(&h, 0, 0));
        h.click(Role::MenuItem, "编辑…");
        h.click(Role::Button, "清除");
        h.frame();
        h.click(Role::Button, "更新图标");
        h.frame();
        let draft = h
            .app
            .edit
            .as_ref()
            .map(|edit| edit.icon.clone())
            .unwrap_or_default();
        assert!(draft.contains("cached-icons"), "{draft}");
        h.click(Role::Button, "保存");
        h.frame();
        let item = h.app.store.at(0, 0).expect("条目还在");
        assert!(item.icon.contains("cached-icons"), "{}", item.icon);
        assert!(h.app.store.resolve(&item.icon).exists());
        assert!(!old_full.exists(), "旧自定义图标文件应随保存删除");
    }

    #[cfg(windows)]
    #[test]
    fn update_all_icons_replaces_cache_and_deletes_old_file() {
        let base = temp_base("update-all-icons");
        let first = make_file(&base, "a.txt");
        let mut store = Store::open(&base).store;
        store.add_paths_at(0, 0, &[first]);
        let dir = base.join(store::DATA_DIR).join("cached-icons");
        std::fs::create_dir_all(&dir).expect("建缓存目录");
        let old_file = dir.join("old-icon.png");
        let png = crate::icons::encode_png_rgba(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        std::fs::write(&old_file, png).expect("写旧缓存");
        let old_rel = format!("./{}/cached-icons/old-icon.png", store::DATA_DIR);
        let guid = store.categories[0].slots[0].clone().expect("条目");
        store.apps.get_mut(&guid).expect("有条目").icon = old_rel.clone();
        let mut h = Harness::with(Setup::new().size(920, 640), Launcher::with_store(store));
        h.app.persist = true;
        h.frame();
        h.click(Role::Button, "设置");
        h.click(Role::Link, "数据");
        h.click(Role::Button, "更新图标");
        let mut updated = false;
        for _ in 0..300 {
            h.frame();
            if h.app
                .store
                .at(0, 0)
                .is_some_and(|item| item.icon != old_rel)
                && h.app.status.contains("已更新")
            {
                updated = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(updated, "异步更新图标未完成：status={}", h.app.status);
        let item = h.app.store.at(0, 0).expect("条目还在");
        assert!(item.icon.contains("cached-icons"), "{}", item.icon);
        assert!(h.app.store.resolve(&item.icon).exists());
        assert!(!old_file.exists(), "旧缓存图标文件应被删除");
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
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
        h.assert_snapshot("paged");
    }

    #[test]
    fn scroll_layout_sticky_second_header() {
        let mut h = harness();
        h.hold_shift(true);
        h.scroll_at((400.0, 400.0), 0.0, 500.0);
        h.hold_shift(false);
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
        let mut app = Launcher::demo();
        app.prefs.theme = ThemePref::Dark;
        let mut h = Harness::with(Setup::new().size(920, 640), app);
        h.frame();
        h.key(Key::Down);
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
