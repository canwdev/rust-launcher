//! 应用状态、两种布局与输入。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpui::accesskit::Role;
use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{
    Align, App, AppControl, Bitmap, Color, FileDialog, Font, IconName, IconSource, Key, KeyCode,
    Rect, Response, Shortcut, Side, Style, Ui, Waker, Window,
};
use cpui_desktop::TrayEvent;

use crate::claunch;
use crate::desktop::{self, DesktopState};
use crate::grid::{
    CELL_GAP, Grid, IconSize, Metrics, PAD_BOTTOM, PAD_TOP, SCROLLBAR_ROOM, SECTION_GAP,
    SECTION_HEAD_H, TABS_H, TOP_BAR_H,
};
use crate::icons::Icons;
use crate::launch;
use crate::platform;
use crate::prefs::{self, ACCENT_PRESETS, LayoutPref, Prefs, ThemePref, WindowPosition};
use crate::store::{self, AppItem, Store};
use crate::updater::{self, UpdateState};

const DIALOG_EDIT: &str = "item-edit";
const DIALOG_RENAME: &str = "rename";
const DIALOG_CONFIRM: &str = "confirm-remove";
const DIALOG_ADD_FILES: &str = "add-files";
const DIALOG_ICON: &str = "pick-icon";
const DIALOG_SETTINGS: &str = "settings";
const DIALOG_FOLDER: &str = "folder-panel";
const DIALOG_TITLE: &str = "window-title";
const DIALOG_CLAUNCH: &str = "claunch-ini";
const DIALOG_APP_ICON: &str = "app-icon";
/// 窗口位置/大小变动后的落盘延迟。
const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(700);

/// 数据里的特殊 Shell 位置：回收站、此电脑等，`path` 直接用解析名。
const SHELL_LOCATIONS: [(&str, &str); 13] = [
    ("回收站", "::{645FF040-5081-101B-9F08-00AA002F954E}"),
    ("此电脑", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
    ("控制面板", "::{26EE0668-A00A-44D7-9371-BEB064C98683}"),
    ("个人文件夹", "shell:Profile"),
    ("网络", "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}"),
    ("启动", "shell:Startup"),
    ("最近", "shell:Recent"),
    ("桌面", "shell:Desktop"),
    ("下载", "shell:Downloads"),
    ("文档", "shell:Personal"),
    ("图片", "shell:My Pictures"),
    ("音乐", "shell:My Music"),
    ("视频", "shell:My Video"),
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

/// FAB 添加面板的二级列表。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FabMode {
    Locations,
    Windows,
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
    /// FAB「运行中的窗口」：把程序加到当前页末尾。
    AddRunningWindow {
        name: String,
        path: String,
    },
    /// 当前页已有这个路径：选中并滚到它。
    LocatePath {
        path: String,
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
    /// 打开着的条目对话框。
    edit: Option<EditState>,
    /// 打开着的改名对话框。
    rename: Option<RenameState>,
    /// 打开着的窗口标题对话框。
    title_dialog: Option<TitleState>,
    /// FAB 添加面板当前二级列表、运行中的窗口与是否已读取。
    fab_mode: Option<FabMode>,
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
    /// 一次性错误提示（toast），报完就清。
    toast: Option<String>,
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
    pub fn attach_desktop(&mut self, prefs: Prefs, mut desktop: DesktopState) {
        self.prefs = prefs;
        self.sanitize_tray_only();
        if !self.prefs.shortcut.is_empty()
            && let Some(shortcut) = desktop::parse_shortcut(&self.prefs.shortcut)
            && let Err(error) = desktop.set_shortcut(Some(shortcut))
        {
            self.report_error(format!("全局快捷键注册失败：{error}"));
        }
        self.applied_skip_taskbar = Some(self.prefs.tray_only);
        self.desktop = desktop;
        self.desktop.set_title(&self.window_title());
        self.desktop
            .set_app_icon(desktop::app_icon_for(&self.prefs, &self.store.base));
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
        self.desktop.set_app_icon(bitmap);
        self.app_icon_preview.borrow_mut().take();
    }

    /// 换上用户选的程序图标（custom-icons PNG），保存并刷新窗口/托盘/预览。
    fn set_app_icon(&mut self, stored: String) {
        self.prefs.app_icon = stored;
        self.save_prefs();
        self.apply_app_icon();
    }

    fn set_app_icon_from_file(&mut self, path: &Path, index: i32) {
        match crate::icons::import_custom_icon(&self.store.base, path, index) {
            Ok(stored) => self.set_app_icon(stored),
            Err(reason) => self.report_error(format!("程序图标设置失败：{reason}")),
        }
    }

    fn clear_app_icon(&mut self) {
        self.prefs.app_icon.clear();
        self.save_prefs();
        self.apply_app_icon();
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
            edit: None,
            rename: None,
            title_dialog: None,
            fab_mode: None,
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
            settings_page: SettingsPage::default(),
            open_at_login: false,
            open_at_login_loaded: false,
            shortcut_recording: false,
            migrate_status: None,
            missing: HashSet::new(),
            app_icon_preview: RefCell::new(None),
            minimize_requested: false,
            window_hwnd: 0,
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
                    self.report_error(String::from("快捷键格式无效"));
                    return;
                }
            }
        };
        match self.desktop.set_shortcut(parsed) {
            Ok(()) => {
                self.prefs.shortcut = text;
                self.save_prefs();
                self.status = if self.prefs.shortcut.is_empty() {
                    String::from("已清除全局快捷键")
                } else {
                    format!(
                        "已设置全局快捷键 {}",
                        shortcut_label_text(&self.prefs.shortcut)
                    )
                };
            }
            Err(reason) => self.report_error(format!("这个快捷键用不了：{reason}")),
        }
    }

    /// 重新从磁盘读数据文件手工改动（设置里的「刷新」）。
    fn refresh_data(&mut self) {
        if !self.store.path.exists() {
            self.status = String::from("数据文件不存在");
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
            self.status = String::from("已刷新数据");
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
                self.store.resolve(&item.path).exists()
            };
            if !present {
                missing.insert(guid.clone());
            }
        }
        let count = missing.len();
        self.missing = missing;
        if count == 0 {
            self.status = String::from("所有条目都可用");
        } else {
            self.status = format!("{count} 个条目不可用（已置灰）");
        }
    }

    /// 从 CLaunch.ini 迁移：把新页面追加到 store 末尾并保存。
    fn migrate_claunch(&mut self, path: PathBuf) {
        match claunch::import_into(&mut self.store, &path) {
            Ok(summary) => {
                if summary.tabs == 0 {
                    let message = String::from("没有可导入的页面");
                    self.migrate_status = Some(message.clone());
                    self.status = message;
                    return;
                }
                if let Some(first) = summary.first_section {
                    self.goto(first);
                }
                self.sources.borrow_mut().clear();
                self.missing.clear();
                self.fix_selection();
                let message = if summary.skipped > 0 {
                    format!(
                        "已从 CLaunch 导入 {} 页 {} 项（跳过 {} 项）",
                        summary.tabs, summary.items, summary.skipped
                    )
                } else {
                    format!("已从 CLaunch 导入 {} 页 {} 项", summary.tabs, summary.items)
                };
                self.migrate_status = Some(message.clone());
                self.persist_status(message);
            }
            Err(reason) => {
                let message = format!("CLaunch 迁移失败：{reason}");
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
            Err(reason) => self.report_error(format!("更新安装失败：{reason}")),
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
                self.missing.remove(&guid);
                self.status = format!("已启动 {name}");
                if self.store.settings.auto_hide {
                    self.hide_after_launch = true;
                }
            }
            Err(reason) => self.report_error(format!("{name} 启动不了：{reason}")),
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
            if y >= stick
                && y <= stick + SECTION_HEAD_H
                && x >= 0.0
                && x < (self.win.0 - SCROLLBAR_ROOM).max(0.0)
            {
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
        if std::mem::take(&mut self.hide_after_launch)
            || std::mem::take(&mut self.minimize_requested)
        {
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
                AsyncMessage::UpdateChecked(result) => match result {
                    Ok(Some(info)) => {
                        if !self.update_notified {
                            self.update_notified = true;
                            self.toast = Some(format!("发现新版本 v{}", info.version));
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
                        self.report_error(format!("更新下载失败：{reason}"));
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
        if let Some(message) = self.toast.take() {
            ui.toast(message).danger();
        }
        self.window_hwnd = Self::owner_hwnd(ui);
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
        self.update_hover(ui);
        if !self.keyboard_nav {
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
        let dialogs_open = ui.is_dialog_open(DIALOG_EDIT)
            || ui.is_dialog_open(DIALOG_RENAME)
            || ui.is_dialog_open(DIALOG_CONFIRM)
            || ui.is_dialog_open(DIALOG_SETTINGS)
            || ui.is_dialog_open(DIALOG_FOLDER)
            || ui.is_dialog_open(DIALOG_TITLE);
        self.suppress_scroll = !dialogs_open && self.handle_wheel(ui);

        let mut actions = Vec::new();
        let mut search_response = None;
        ui.column().fill().children(|ui| {
            let search = top_bar(self, ui, &c, &mut actions);
            if let Some(response) = &search
                && self.focus_search
            {
                self.focus_search = false;
                ui.focus(response);
            }
            search_response = search;
            hairline(ui, &c, TOP_BAR_H - 1.0);
            if self.effective_scroll() {
                scroll_view(self, ui, &c, &mut actions);
            } else {
                paged(self, ui, &c, &mut actions);
            }
            floating_add(self, ui, &c, &mut actions);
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
            self.place_window = true;
        } else {
            app.open_window(
                Window::MAIN,
                desktop::window_options(&self.prefs, &self.store.base),
            );
        }
    }

    /// 滚轮翻页：返回是否吃掉了这次滚轮（吃了就还原滚动区偏移）。
    fn handle_wheel(&mut self, ui: &Ui) -> bool {
        if self.searching() {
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
                Action::Launch(cell) => self.launch_cell(cell),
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
                        self.status = format!("已在当前页：{name}");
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
                            self.persist_status(format!("已添加 {name}"));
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

/// FAB 菜单/列表里的一行：左对齐图标、名称、可选说明与尾部图标；点击可用。
fn fab_row(
    ui: &mut Ui<'_>,
    c: &Colors,
    label: &str,
    description: Option<&str>,
    icon: IconName,
    trailing: Option<IconName>,
) -> Response {
    let height = if description.is_some() { 46.0 } else { 34.0 };
    ui.canvas(cpui::Sizing::FILL, height)
        .focusable()
        .aria_role(Role::Button)
        .aria_label(label)
        .paint(|p| {
            let (w, h) = p.size();
            let response = p.response();
            if response.hovered() || response.focused() || response.pressed() {
                let fill = if response.pressed() {
                    c.muted.mix(c.fg, 0.08)
                } else {
                    c.muted
                };
                p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, fill);
            }
            p.icon(
                icon,
                Rect::new(8.0, (h - 16.0) / 2.0, 16.0, 16.0),
                c.muted_fg,
            );
            match description {
                Some(desc) => {
                    p.text(Font::ui(13.0), (32.0, 6.0), label, c.fg);
                    p.text(Font::ui(11.0), (32.0, 24.0), desc, c.muted_fg);
                }
                None => {
                    p.text(Font::ui(13.0), (32.0, (h - 17.0) / 2.0), label, c.fg);
                }
            }
            if let Some(trailing) = trailing {
                p.icon(
                    trailing,
                    Rect::new(w - 24.0, (h - 14.0) / 2.0, 14.0, 14.0),
                    c.muted_fg,
                );
            }
        })
}

/// 右下角的圆形添加按钮（FAB）：系统常用位置、当前运行中的窗口、添加文件、新建条目。
fn floating_add(app: &mut Launcher, ui: &mut Ui<'_>, c: &Colors, actions: &mut Vec<Action>) {
    let accent_fg = ui.theme().accent_foreground;
    ui.container(
        Style::row()
            .absolute()
            .right(20.0)
            .bottom(20.0)
            .size(46.0, 46.0),
    )
    .children(|ui| {
        let response = ui
            .canvas(46.0, 46.0)
            .focusable()
            .aria_role(Role::Button)
            .aria_label("添加")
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
                p.rounded(
                    Rect::new(0.0, 5.0, 46.0, 46.0),
                    23.0,
                    Color::hex(0x000000).alpha(0.16),
                );
                p.rounded(Rect::new(0.0, 0.0, 46.0, 46.0), 23.0, fill);
                p.icon(IconName::Plus, Rect::new(13.0, 13.0, 20.0, 20.0), accent_fg);
            });
        let shown = ui
            .popover(&response)
            .side(Side::Top)
            .align(Align::End)
            .w(240.0)
            .children(|ui| match app.fab_mode {
                None => {
                    if fab_row(
                        ui,
                        c,
                        "系统常用",
                        None,
                        IconName::Folder,
                        Some(IconName::ChevronRight),
                    )
                    .clicked()
                    {
                        app.fab_mode = Some(FabMode::Locations);
                        ui.request_repaint();
                    }
                    if fab_row(
                        ui,
                        c,
                        "运行中的窗口",
                        None,
                        IconName::WindowMaximize,
                        Some(IconName::ChevronRight),
                    )
                    .clicked()
                    {
                        if !app.fab_windows_loaded {
                            app.fab_windows = platform::running_windows();
                            app.fab_windows_loaded = true;
                        }
                        app.fab_mode = Some(FabMode::Windows);
                        ui.request_repaint();
                    }
                    ui.container(Style::row().w_fill().h(1.0).my(4.0).bg(c.border));
                    if fab_row(ui, c, "添加文件", None, IconName::FilePlus, None).clicked() {
                        actions.push(Action::PickFiles);
                        ui.close_popover();
                    }
                    if fab_row(ui, c, "新建条目", None, IconName::Plus, None).clicked() {
                        actions.push(Action::OpenCreate {
                            section: app.section,
                            slot: None,
                        });
                        ui.close_popover();
                    }
                }
                Some(FabMode::Locations) => {
                    if fab_row(ui, c, "返回", None, IconName::ChevronLeft, None).clicked() {
                        app.fab_mode = None;
                        ui.request_repaint();
                    }
                    for (name, path) in SHELL_LOCATIONS {
                        let existing = app.current_section_has_path(path);
                        let trailing = existing.then_some(IconName::Check);
                        if fab_row(ui, c, name, None, IconName::Folder, trailing).clicked() {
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
                            ui.close_popover();
                        }
                    }
                }
                Some(FabMode::Windows) => {
                    if fab_row(ui, c, "返回", None, IconName::ChevronLeft, None).clicked() {
                        app.fab_mode = None;
                        ui.request_repaint();
                    }
                    if app.fab_windows.is_empty() {
                        ui.container(Style::row().w_fill().px(8.0).py(10.0))
                            .children(|ui| {
                                ui.text("没有运行中的窗口").text_sm().muted();
                            });
                    } else {
                        let windows = app.fab_windows.clone();
                        for win in windows {
                            let existing = app.current_section_has_path(&win.path);
                            let trailing = existing.then_some(IconName::Check);
                            if fab_row(
                                ui,
                                c,
                                &win.name,
                                Some(&win.title),
                                IconName::WindowMaximize,
                                trailing,
                            )
                            .clicked()
                            {
                                if existing {
                                    actions.push(Action::LocatePath { path: win.path });
                                } else {
                                    actions.push(Action::AddRunningWindow {
                                        name: win.name,
                                        path: win.path,
                                    });
                                }
                                ui.close_popover();
                            }
                        }
                    }
                }
            });
        if shown.is_none() {
            app.fab_mode = None;
            app.fab_windows.clear();
            app.fab_windows_loaded = false;
        }
    });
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

/// 设置面板的一组：可选的小标题 + 圆角边框卡片。
fn setting_group(ui: &mut Ui<'_>, title: Option<&str>, rows: impl FnOnce(&mut Ui<'_>)) {
    if let Some(title) = title {
        ui.container(Style::row().w_fill().pt(8.0).pb(2.0))
            .children(|ui| {
                ui.text(title).text_size(12.0).font_semibold().muted();
            });
    }
    let c = colors(ui);
    ui.container(
        Style::column()
            .w_fill()
            .border(1.0, c.border)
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
fn dialogs(app: &mut Launcher, ui: &mut Ui<'_>) {
    let owner_hwnd = Launcher::owner_hwnd(ui);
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
                        if ui.button("系统图标…").outline().small().clicked() {
                            let start = edit.icon.clone();
                            let index = edit.icon_index.trim().parse().unwrap_or(0);
                            if let Some((path, picked)) =
                                platform::pick_icon_dialog(owner_hwnd, &start, index)
                            {
                                edit.icon = path;
                                edit.icon_index = picked.to_string();
                            }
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

    if ui.is_dialog_open(DIALOG_SETTINGS) && !app.open_at_login_loaded {
        app.refresh_open_at_login();
    }
    let window_title = app.window_title();
    let data_dir = app
        .store
        .base
        .join(store::DATA_DIR)
        .to_string_lossy()
        .into_owned();
    let migrate_hint = app
        .migrate_status
        .clone()
        .unwrap_or_else(|| String::from("从 CLaunch.ini 创建新页面"));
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
    let mut search_changed = false;
    let mut title_open = false;
    let mut shortcut_clear = false;
    let mut check_update = false;
    let mut download_update = false;
    let mut install_update = false;
    let update_hint = update_status_text(&app.update_state);
    let mut open_at_login_change: Option<bool> = None;
    let mut accent_value = app.prefs.accent.clone();
    let mut accent_clicked = false;
    let mut app_icon_pick_system = false;
    let mut app_icon_pick_file = false;
    let mut app_icon_clear = false;
    let app_icon_preview = app.app_icon_preview();
    let has_app_icon = !app.prefs.app_icon.is_empty();
    let mut open_at_login_value = app.open_at_login;
    let mut background_value = app.store.settings.background_on_close;
    let mut tray_only_value = app.prefs.tray_only;
    let old_mode = app.mode;
    let old_sizes = app.sizes;
    let settings_outcome = ui
        .sheet(DIALOG_SETTINGS)
        .title("设置")
        .side(Side::Right)
        .size(680.0)
        .children(|ui| {
            let mut close = false;
            let c = colors(ui);
            let dark = ui.theme().is_dark();
            ui.row()
                .w_fill()
                .h_fill()
                .gap(20.0)
                .items_start()
                .children(|ui| {
                    ui.column().w(140.0).gap(4.0).pt(8.0).children(|ui| {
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
                            ui.column().w_fill().gap(4.0).children(|ui| {
                                let heading = match page {
                                    SettingsPage::Appearance => "外观",
                                    SettingsPage::Behavior => "行为",
                                    SettingsPage::Data => "数据",
                                    SettingsPage::About => "关于",
                                };
                                ui.heading(heading);
                                match page {
                                    SettingsPage::Appearance => {
                                        setting_group(ui, None, |ui| {
                                            setting_row(ui, "主题", None, |ui| {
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
                                            });
                                            setting_row(
                                                ui,
                                                "强调色",
                                                Some("界面按钮与选中项的颜色"),
                                                |ui| {
                                                    ui.row().gap(6.0).items_center().children(|ui| {
                                                        for preset in &ACCENT_PRESETS {
                                                            let Some(color) =
                                                                prefs::preset_color(preset.id, dark)
                                                            else {
                                                                continue;
                                                            };
                                                            let chosen = accent_value == preset.id
                                                                || (accent_value.is_empty()
                                                                    && preset.id == prefs::DEFAULT_ACCENT);
                                                            let response = ui
                                                                .canvas(20.0, 20.0)
                                                                .focusable()
                                                                .aria_role(Role::Button)
                                                                .aria_label(format!(
                                                                    "强调色 {}",
                                                                    preset.label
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
                                        setting_group(ui, Some("自定义"), |ui| {
                                            setting_row(ui, "布局", None, |ui| {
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
                                            });
                                            setting_row(
                                                ui,
                                                "图标大小",
                                                Some("网格中图标与单元格的大小"),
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
                                            setting_row(ui, "程序图标", None, |ui| {
                                                ui.row().gap(8.0).items_center().children(
                                                    |ui| {
                                                        if let Some(bitmap) = &app_icon_preview {
                                                            ui.image(bitmap).size(22.0, 22.0);
                                                        }
                                                        if ui
                                                            .button("系统图标")
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            app_icon_pick_system = true;
                                                        }
                                                        if ui
                                                            .button("选择图标…")
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            app_icon_pick_file = true;
                                                        }
                                                        if has_app_icon
                                                            && ui
                                                                .button("清除")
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
                                                "窗口标题",
                                                Some(&window_title),
                                                |ui| {
                                                    if ui.button("编辑").outline().small().clicked()
                                                    {
                                                        title_open = true;
                                                    }
                                                },
                                            );
                                        });
                                    }
                                    SettingsPage::Behavior => {
                                        setting_group(ui, Some("启动与窗口"), |ui| {
                                            setting_row(
                                                ui,
                                                "开机自启动",
                                                Some("登录 Windows 后在后台启动"),
                                                |ui| {
                                                    if switch_row(
                                                        ui,
                                                        &mut open_at_login_value,
                                                        "开机自启动",
                                                        false,
                                                    ) {
                                                        open_at_login_change =
                                                            Some(open_at_login_value);
                                                    }
                                                },
                                            );
                                            setting_row(ui, "全局快捷键", None, |ui| {
                                                if app.shortcut_recording {
                                                    ui.text("按下快捷键…（Esc 取消，退格清除）")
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
                                                                    .button("清除")
                                                                    .outline()
                                                                    .small()
                                                                    .clicked()
                                                            {
                                                                shortcut_clear = true;
                                                            }
                                                        },
                                                    );
                                                }
                                            });
                                            setting_row(
                                                ui,
                                                "窗口位置",
                                                Some("启动时窗口出现的位置"),
                                                |ui| {
                                                    if ui
                                                        .segmented(&mut app.prefs.window_position)
                                                        .small()
                                                        .aria_label("窗口位置")
                                                        .children(|group| {
                                                            group.item(
                                                                WindowPosition::Last,
                                                                "上次位置",
                                                            );
                                                            group.item(
                                                                WindowPosition::Cursor,
                                                                "指针处",
                                                            );
                                                            group.item(
                                                                WindowPosition::Center,
                                                                "屏幕中央",
                                                            );
                                                        })
                                                    {
                                                        prefs_changed = true;
                                                    }
                                                },
                                            );
                                            setting_row(ui, "窗口置顶", None, |ui| {
                                                if switch_row(
                                                    ui,
                                                    &mut app.store.settings.always_on_top,
                                                    "窗口置顶",
                                                    false,
                                                ) {
                                                    top_changed = true;
                                                }
                                            });
                                        });
                                        setting_group(ui, Some("操作"), |ui| {
                                            setting_row(ui, "启动条目后最小化窗口", None, |ui| {
                                                if switch_row(
                                                    ui,
                                                    &mut app.store.settings.auto_hide,
                                                    "启动条目后最小化窗口",
                                                    false,
                                                ) {
                                                    store_changed = true;
                                                }
                                            });
                                            setting_row(
                                                ui,
                                                "滚轮切换页面",
                                                Some("开启后滚轮切页，Shift+滚轮滚动；关闭时相反"),
                                                |ui| {
                                                    if switch_row(
                                                        ui,
                                                        &mut app.prefs.wheel_pages,
                                                        "滚轮切换页面",
                                                        false,
                                                    ) {
                                                        prefs_changed = true;
                                                    }
                                                },
                                            );
                                        });
                                        setting_group(ui, Some("后台与性能"), |ui| {
                                            setting_row(ui, "关闭后在托盘运行", None, |ui| {
                                                if switch_row(
                                                    ui,
                                                    &mut background_value,
                                                    "关闭后在托盘运行",
                                                    false,
                                                ) && !background_value
                                                {
                                                    tray_only_value = false;
                                                }
                                            });
                                            setting_row(ui, "不在任务栏显示", None, |ui| {
                                                let disabled = !background_value;
                                                if switch_row(
                                                    ui,
                                                    &mut tray_only_value,
                                                    "不在任务栏显示",
                                                    disabled,
                                                ) {
                                                    // 值已经写进 tray_only_value。
                                                }
                                            });
                                        });
                                        setting_group(ui, Some("搜索"), |ui| {
                                            setting_row(
                                                ui,
                                                "搜索路径",
                                                Some("匹配名称之外的保存路径"),
                                                |ui| {
                                                    if switch_row(
                                                        ui,
                                                        &mut app.prefs.search.path,
                                                        "搜索路径",
                                                        false,
                                                    ) {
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
                                                    if switch_row(
                                                        ui,
                                                        &mut app.prefs.search.args,
                                                        "搜索参数",
                                                        false,
                                                    ) {
                                                        prefs_changed = true;
                                                        search_changed = true;
                                                    }
                                                },
                                            );
                                        });
                                    }
                                    SettingsPage::Data => {
                                        setting_group(ui, Some("路径"), |ui| {
                                            setting_row(
                                                ui,
                                                "新条目使用绝对路径",
                                                Some("新条目保存完整路径，而不是相对于启动器的路径"),
                                                |ui| {
                                                    if switch_row(
                                                        ui,
                                                        &mut app.store.settings.absolute_paths,
                                                        "新条目使用绝对路径",
                                                        false,
                                                    ) {
                                                        store_changed = true;
                                                        absolute_changed = true;
                                                    }
                                                },
                                            );
                                            setting_row(ui, "转换所有路径", None, |ui| {
                                                ui.row().gap(8.0).children(|ui| {
                                                    if ui
                                                        .button("转为绝对")
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        convert_paths = Some(true);
                                                    }
                                                    if ui
                                                        .button("转为便携")
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        convert_paths = Some(false);
                                                    }
                                                });
                                            });
                                        });
                                        setting_group(ui, Some("数据"), |ui| {
                                            setting_row(
                                                ui,
                                                "刷新",
                                                Some("应用对数据文件的手工修改"),
                                                |ui| {
                                                    if ui
                                                        .button("刷新")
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
                                                "数据目录",
                                                Some(&data_dir),
                                                |ui| {
                                                    if ui
                                                        .button("打开所在文件夹…")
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
                                                "图标",
                                                Some("重新从文件提取每个自动生成的图标"),
                                                |ui| {
                                                    if ui
                                                        .button("更新图标")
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
                                                "检查可用性",
                                                Some("检查所有条目的文件或文件夹是否存在"),
                                                |ui| {
                                                    if ui
                                                        .button("检查可用性")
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
                                                "从 CLaunch 迁移",
                                                Some(&migrate_hint),
                                                |ui| {
                                                    if ui
                                                        .button("选择 CLaunch.ini…")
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
                                                Some(&format!("版本 {}", env!("CARGO_PKG_VERSION"))),
                                                |ui| {
                                                    ui.badge("MIT");
                                                },
                                            );
                                            setting_row(ui, "更新", Some(&update_hint), |ui| {
                                                match &app.update_state {
                                                    UpdateState::Found(info) => {
                                                        if ui
                                                            .button(format!("下载 v{}", info.version))
                                                            .primary()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            download_update = true;
                                                        }
                                                    }
                                                    UpdateState::Ready(_) => {
                                                        if ui
                                                            .button("重启并更新")
                                                            .primary()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            install_update = true;
                                                        }
                                                    }
                                                    UpdateState::Checking => {
                                                        let _ = ui
                                                            .button("检查中…")
                                                            .outline()
                                                            .small()
                                                            .disabled(true);
                                                    }
                                                    UpdateState::Downloading { version } => {
                                                        let _ = ui
                                                            .button(format!("下载中 v{version}…"))
                                                            .outline()
                                                            .small()
                                                            .disabled(true);
                                                    }
                                                    UpdateState::Idle
                                                    | UpdateState::Latest
                                                    | UpdateState::Failed(_) => {
                                                        if ui
                                                            .button("检查更新")
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            check_update = true;
                                                        }
                                                    }
                                                }
                                            });
                                            setting_row(
                                                ui,
                                                "界面",
                                                Some("Rust + CPUI，CPU 光栅化，无 WebView"),
                                                |_ui| {},
                                            );
                                            setting_row(ui, "数据", Some(&data_dir), |_ui| {});
                                        });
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
    if accent_clicked {
        app.prefs.accent = accent_value;
        prefs_changed = true;
    }
    if open_at_login_change != Some(app.open_at_login)
        && let Some(on) = open_at_login_change
    {
        match platform::set_open_at_login(on) {
            Ok(()) => app.open_at_login = on,
            Err(reason) => app.report_error(format!("开机自启动设置失败：{reason}")),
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
            String::from("已把路径转换为便携路径")
        });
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
        let _ = std::fs::create_dir_all(&dir);
        let target = dir.to_string_lossy().into_owned();
        app.run_async(ui, move || {
            platform::open_containing(&target, 0).map(|()| String::from("已打开数据目录"))
        });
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
                .title("选择 CLaunch.ini")
                .filter("CLaunch 配置", &["ini"]),
        );
    }
    if app_icon_clear {
        app.clear_app_icon();
    }
    if app_icon_pick_file {
        ui.show_file_dialog(
            DIALOG_APP_ICON,
            FileDialog::open_file()
                .title("选择程序图标")
                .filter("图片与图标", &["png", "ico", "exe", "dll", "cpl", "scr"]),
        );
    }
    if app_icon_pick_system {
        let start = desktop::resolve_pref_path(&app.store.base, &app.prefs.app_icon);
        let start = start.to_string_lossy().into_owned();
        if let Some((path, index)) = platform::pick_icon_dialog(owner_hwnd, &start, 0) {
            app.set_app_icon_from_file(Path::new(&path), index);
        }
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
        title_outcome = ui.dialog(DIALOG_TITLE).title("窗口标题").children(|ui| {
            let mut cancel = false;
            let mut ok = false;
            ui.field("标题").children(|ui| {
                ui.text_input(&mut title.draft)
                    .placeholder(prefs::APP_TITLE)
                    .autofocus();
            });
            ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                if ui.button("取消").outline().clicked() {
                    cancel = true;
                }
                if ui.button("确定").primary().clicked() {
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
    let icon_index: i32 = match index_text.parse() {
        Ok(index) => index,
        Err(_) if !index_text.is_empty() => {
            let mut retry = edit;
            retry.error = Some(String::from("图标序号必须是整数"));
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
            app.missing.remove(&guid);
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
    actions: &mut Vec<Action>,
) -> Option<Response> {
    let mut add_page = false;
    let mut query_changed = false;
    let mut search_response = None;
    let show_input = app.search_active || !app.query.is_empty();
    let search_w = (app.win.0 * 0.34).clamp(180.0, 320.0);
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
        ui.row().gap(10.0).items_center().children(|ui| {
            if show_input {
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
                    .button("搜索")
                    .icon(IconName::Search)
                    .small()
                    .ghost()
                    .icon_only()
                    .aria_label("搜索")
                    .tooltip("搜索 (Ctrl+F)")
                    .response();
                if icon.clicked() {
                    app.activate_search();
                    ui.request_repaint();
                }
            }
            if !app.status.is_empty() {
                let base = if show_input { search_w } else { 44.0 };
                let status_w = (app.win.0 - base - 360.0).max(0.0);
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
                app.refresh_open_at_login();
                ui.open_dialog(DIALOG_SETTINGS);
            }
            // 自绘窗口的控制按钮（参考 Winc 的标题栏）。
            if !app.prefs.tray_only
                && ui
                    .button("最小化窗口")
                    .icon(IconName::Minus)
                    .small()
                    .ghost()
                    .icon_only()
                    .aria_label("最小化窗口")
                    .tooltip("最小化")
                    .clicked()
            {
                ui.minimize_window();
            }
            let maximized = ui.window_maximized();
            let maximize_label = if maximized {
                "还原窗口"
            } else {
                "最大化窗口"
            };
            let maximize_tip = if maximized { "还原" } else { "最大化" };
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
            {
                ui.set_window_maximized(!maximized);
            }
            if ui
                .button("关闭窗口")
                .icon(IconName::Close)
                .small()
                .ghost()
                .icon_only()
                .aria_label("关闭窗口")
                .tooltip("关闭")
                .clicked()
            {
                ui.request_close();
            }
        });
    });
    if query_changed {
        app.on_query_changed();
    }
    if add_page {
        actions.push(Action::NewCategory);
    }
    search_response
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
            "还没有条目"
        } else {
            "这一页是空的"
        };
        ui.empty(title).icon(IconName::Folder);
        return;
    }
    let old_offset = app.paged_offset;
    let (_, resp) = ui.scroll().fill().children_with_response(|ui| {
        grid_cells(ui, c, app, &cells, &grid, 0.0, actions);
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
    let old_offset = app.offset;
    let suppress = app.suppress_scroll;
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
                width: (app.win.0 - SCROLLBAR_ROOM).max(0.0),
                searching,
            },
        );
        if response.clicked() {
            app.section = section;
            let target = (frame.top - PAD_TOP).max(0.0);
            ui.set_scroll_offset(&scroll_resp, target);
            app.offset = target;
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
    // 鼠标单击直接启动条目（文件夹展开面板）；不留下「已选」高亮，空白格点一下也不动作。
    app.sel = None;
    if app.item_at(cell).is_some() {
        app.launch_cell(cell);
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
        .justify_center()
        .bg(background)
        .rounded(8.0);
    if missing {
        style = style.opacity(0.45);
    }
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
        let label_w = rect.w - 12.0;
        let title_h = (m.font * 3.0).ceil();
        ui.container(
            Style::column()
                .w(label_w)
                .h(title_h)
                .mt(CELL_GAP)
                .items_center()
                .justify_center(),
        )
        .children(|ui| match highlight {
            None => {
                ui.text(item.name.as_str())
                    .text_size(m.font)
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
                .line_clamp(2)
                .text_align(Align::Center)
                .text_color(c.fg)
                .w(label_w);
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
        .left(0.0)
        .w(width)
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
                app.status = String::from("快捷键需要 Ctrl/Alt 或功能键");
            }
            ui.request_repaint();
        }
        return;
    }
    // 对话框里的按键归输入框与按钮管，别同时触发上层捷径。
    if ui.is_dialog_open(DIALOG_EDIT)
        || ui.is_dialog_open(DIALOG_RENAME)
        || ui.is_dialog_open(DIALOG_CONFIRM)
        || ui.is_dialog_open(DIALOG_SETTINGS)
        || ui.is_dialog_open(DIALOG_TITLE)
    {
        return;
    }
    let search_focus = search.is_some_and(Response::focused);
    if ui.shortcut_pressed(Shortcut::command(',')) {
        app.refresh_open_at_login();
        ui.open_dialog(DIALOG_SETTINGS);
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
        for n in 1..=9u8 {
            let key = Shortcut::parse(&n.to_string()).expect("digit");
            if ui.shortcut_pressed(key) {
                app.goto_keyboard((n - 1) as usize);
            }
        }
        if ui.key_pressed(Key::Home) {
            app.goto_keyboard(0);
        }
        if ui.key_pressed(Key::End) {
            let last = app.store.categories.len().saturating_sub(1);
            app.goto_keyboard(last);
        }
        for (index, ch) in ITEM_KEYS.iter().enumerate() {
            if ui.shortcut_pressed(Shortcut::new(*ch)) {
                app.select_slot(index);
            }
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
        }
        if keys.contains(&Key::Up) {
            app.move_sel(0, -1);
        }
        if keys.contains(&Key::Enter) {
            app.launch();
        }
        return;
    }
    if !search_focus {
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
        UpdateState::Idle => format!("尚未检查（当前 v{}）", updater::VERSION),
        UpdateState::Checking => String::from("正在检查更新…"),
        UpdateState::Latest => String::from("已是最新版本"),
        UpdateState::Found(info) => format!("发现新版本 v{}", info.version),
        UpdateState::Downloading { version } => format!("正在下载 v{version}…"),
        UpdateState::Ready(downloaded) => {
            format!("v{} 已下载，重启后生效", downloaded.version)
        }
        UpdateState::Failed(reason) => format!("检查失败：{reason}"),
    }
}

/// 偏好里存的快捷键文本显示成 `Ctrl+Shift+Space` 这样的标签。
fn shortcut_label_text(stored: &str) -> String {
    if stored.trim().is_empty() {
        return String::from("未设置");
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
    fn top_bar_adds_a_page_and_the_tab_menu_renames_and_removes_it() {
        let base = temp_base("pages");
        let mut h = Harness::with(Setup::new().size(920, 640), launcher_at(&base, false));
        h.frame();
        h.click(Role::Button, "新建页面");
        assert_eq!(h.app.store.categories.len(), 2);
        assert_eq!(h.app.section, 1);
        assert_eq!(h.app.store.categories[1].name, "新页面");
        h.shortcut(Shortcut::parse("mod-l").expect("mod-l"));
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
        open_search(&mut h);
        h.type_text("notes");
        assert_eq!(h.app.view_cells[0].len(), 1);
        h.click(Role::Button, "设置");
        h.click(Role::Link, "行为");
        // 「搜索」分组在行为页底部，先把设置内容滚下来。
        h.scroll_at((760.0, 400.0), 0.0, 300.0);
        h.frame();
        h.click(Role::Switch, "搜索路径");
        assert!(!h.app.prefs.search.path);
        assert!(!Prefs::load(&base).search.path, "搜索范围进偏好");
        h.click(Role::Switch, "搜索参数");
        assert!(h.app.prefs.search.args);
        h.click(Role::Button, "关闭");
        h.frame();
        open_search(&mut h);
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
    fn wheel_switches_sections_unless_shifted_or_disabled() {
        let mut h = harness();
        h.frame();
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.frame();
        assert_eq!(h.app.section, 1, "默认滚轮切到下一节");

        let before = h.app.offset;
        h.hold_shift(true);
        h.scroll_at((400.0, 400.0), 0.0, 120.0);
        h.hold_shift(false);
        h.frame();
        assert_eq!(h.app.section, 1, "Shift+滚轮不切页");
        assert!(h.app.offset >= before, "Shift+滚轮滚动网格");

        h.app.prefs.wheel_pages = false;
        h.app.offset = 0.0;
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
        h.click(Role::Button, "强调色 Anon");
        assert_eq!(h.app.prefs.accent, "bang-2");
        assert_eq!(Prefs::load(&base).accent, "bang-2", "强调色进偏好");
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
        assert!(h.find(Role::Button, "系统常用").is_some());
        assert!(h.find(Role::Button, "运行中的窗口").is_some());
        h.click(Role::Button, "系统常用");
        h.frame();
        h.click(Role::Button, "回收站");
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
        h.click(Role::Button, "运行中的窗口");
        h.frame();
        h.click(Role::Button, "Demo App");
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

        h.app.clear_app_icon();
        assert!(h.app.prefs.app_icon.is_empty());
        assert!(Prefs::load(&base).app_icon.is_empty());
        assert!(h.app.app_icon_preview().is_none());
        assert_eq!(
            desktop::window_options(&Prefs::load(&base), &base)
                .icon
                .expect("内置图标")
                .size(),
            (64, 64)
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
        h.key(Key::Escape);
        assert!(h.app.minimize_requested, "关掉托盘后 Esc 最小化");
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
