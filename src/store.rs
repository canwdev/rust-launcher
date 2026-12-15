//! 数据：`launcher-data.json`，与 mygo 同构。
//!
//! 文件里 `apps` 是全局池（按 GUID 引用），`categories` 是页面，页面里的 `slots` 是槽位，
//! `null` 是**空白格**——空白是位置，不是缺失项。读写规则见 `docs/DATA.md`：
//!
//! - 读：坏文件先改名成 `<文件>.corrupt-<时间戳>` 留底，再以默认数据启动；
//! - 写：先写 `*.tmp` 再 `rename`，中途失败不会留下半个文件；
//! - 路径：`settings.absolute_paths` 为假时存相对路径或 `%VAR%\…`，内存里一律按基准目录解析。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::i18n;
use crate::platform;

/// 数据目录名：启动器自己的目录，不再直接写 mygo 的目录。
pub const DATA_DIR: &str = "rust-launcher-data";
/// 旧版 / mygo 共用的数据目录；按需读取与复制引用的资源。
pub const LEGACY_DATA_DIR: &str = "mygo-launcher-data";
/// 数据文件名。
pub const SAVE_FILE: &str = "launcher-data.json";
/// 旧数据文件名（mygo 与上一版 rust-launcher 共用）；只作为按需回退读取。
pub const LEGACY_SAVE_FILE: &str = "go-launcher-data.json";
/// 写进 `version` 的格式版本；字段含义变了才升。
pub const STORE_VERSION: i64 = 1;

/// 一条可启动的条目：程序、文件或文件夹。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppItem {
    #[serde(default)]
    pub guid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    /// 用户指定的图标文件；空表示用 `link` 或 `path` 自己的图标。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// 累计运行时长（毫秒），M5 才真正累加，先原样保留以免覆盖 mygo 写的数。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub runtime_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub args: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    /// 勾选「以管理员身份运行」：每次都走 `runas`，由系统弹 UAC。
    #[serde(default, skip_serializing_if = "is_false")]
    pub run_as_admin: bool,
    /// 条目是从哪个快捷方式加进来的，留着画它的图标。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub link: String,
}

/// 一个页面：一排槽位，`None` 是空白格。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    #[serde(default)]
    pub guid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slots: Vec<Option<String>>,
}

/// 设置。缺省的键按默认值走（见 [`StoredSettings`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub absolute_paths: bool,
    pub auto_time: bool,
    pub auto_hide: bool,
    pub always_on_top: bool,
    pub background_on_close: bool,
}

impl Default for Settings {
    /// 与 mygo 的 `storedSettings.settings()` 一致：老文件缺键时按这组值走。
    fn default() -> Settings {
        Settings {
            absolute_paths: false,
            auto_time: false,
            auto_hide: true,
            always_on_top: false,
            background_on_close: true,
        }
    }
}

/// 文件里的设置：每个键都可缺，缺了用默认值——这样旧文件不会被当成「用户关掉了它」。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
struct StoredSettings {
    #[serde(default)]
    absolute_paths: Option<bool>,
    #[serde(default)]
    auto_time: Option<bool>,
    #[serde(default)]
    auto_hide: Option<bool>,
    #[serde(default)]
    always_on_top: Option<bool>,
    #[serde(default)]
    background_on_close: Option<bool>,
}

impl StoredSettings {
    fn resolve(self) -> Settings {
        let d = Settings::default();
        Settings {
            absolute_paths: self.absolute_paths.unwrap_or(d.absolute_paths),
            auto_time: self.auto_time.unwrap_or(d.auto_time),
            auto_hide: self.auto_hide.unwrap_or(d.auto_hide),
            always_on_top: self.always_on_top.unwrap_or(d.always_on_top),
            background_on_close: self.background_on_close.unwrap_or(d.background_on_close),
        }
    }
}

/// 文件里的 store。读出来再补默认值，见 [`parse`]。
#[derive(Debug, Deserialize)]
struct StoreFile {
    #[serde(default)]
    version: i64,
    #[serde(default)]
    apps: BTreeMap<String, AppItem>,
    #[serde(default)]
    categories: Vec<Category>,
    #[serde(default)]
    settings: StoredSettings,
}

/// 写回文件时的形状：`settings` 的五个键全部写出，与 mygo 一致。
#[derive(Serialize)]
struct StoreOut<'a> {
    version: i64,
    apps: &'a BTreeMap<String, AppItem>,
    categories: &'a [Category],
    settings: SettingsOut,
}

#[derive(Serialize)]
struct SettingsOut {
    absolute_paths: bool,
    auto_time: bool,
    auto_hide: bool,
    always_on_top: bool,
    background_on_close: bool,
}

/// 启动器的全部数据，外加它从哪来、相对路径以哪为基准。
///
#[derive(Clone, Debug)]
pub struct Store {
    pub version: i64,
    pub apps: BTreeMap<String, AppItem>,
    pub categories: Vec<Category>,
    pub settings: Settings,
    /// 相对路径的基准目录（数据目录的上一级）。
    pub base: PathBuf,
    /// 数据文件的完整路径。
    pub path: PathBuf,
}

/// 读文件的结果：数据，外加一句要告诉用户的话（比如文件坏了已留底）。
pub struct Loaded {
    pub store: Store,
    pub note: Option<String>,
}

/// 把旧目录里的单个引用文件按需复制到新目录，并改写保存路径。
///
/// 只在真正需要（保存数据/偏好）时调用，不会整目录复制 `mygo-launcher-data`。
pub fn adopt_legacy_path(base: &Path, stored: &mut String) {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return;
    }
    let legacy_abs = base.join(LEGACY_DATA_DIR);
    let (rest, ansi_prefix) = if let Some(rest) = trimmed.strip_prefix("./mygo-launcher-data/") {
        (rest.to_string(), Some("./"))
    } else if let Some(rest) = trimmed.strip_prefix("mygo-launcher-data/") {
        (rest.to_string(), Some(""))
    } else if let Some(rest) = trimmed.strip_prefix("mygo-launcher-data\\") {
        (rest.to_string(), Some(""))
    } else {
        let path = Path::new(trimmed);
        if !path.is_absolute() {
            return;
        }
        let Ok(rel) = path.strip_prefix(&legacy_abs) else {
            return;
        };
        (rel.to_string_lossy().into_owned(), None)
    };
    let source = legacy_abs.join(&rest);
    if !source.is_file() {
        return;
    }
    let target = base.join(DATA_DIR).join(&rest);
    if !target.exists() {
        if let Some(dir) = target.parent()
            && fs::create_dir_all(dir).is_err()
        {
            return;
        }
        if fs::copy(&source, &target).is_err() {
            return;
        }
    }
    match ansi_prefix {
        Some(prefix) => {
            let rest = rest.replace('\\', "/");
            *stored = format!("{prefix}{DATA_DIR}/{rest}");
        }
        None => {
            *stored = target.to_string_lossy().into_owned();
        }
    }
}

impl Store {
    /// 空数据：一个空页面。
    pub fn empty(base: &Path) -> Store {
        let mut store = Store {
            version: STORE_VERSION,
            apps: BTreeMap::new(),
            categories: Vec::new(),
            // 新建的数据用绝对路径（与 mygo 的 defaultStore 一致）。
            settings: Settings {
                absolute_paths: true,
                ..Settings::default()
            },
            base: base.to_path_buf(),
            path: base.join(DATA_DIR).join(SAVE_FILE),
        };
        store.categories.push(Category {
            guid: new_guid(),
            name: i18n::pick("第一页", "Page 1").to_string(),
            slots: Vec::new(),
        });
        store
    }

    /// 演示数据：5 节 116 项，无路径（画占位图标）。测试与 `--demo` 用。
    pub fn demo() -> Store {
        let counts = [26usize, 33, 18, 24, 15];
        let names = [
            i18n::pick("常用", "Common"),
            i18n::pick("开发", "Development"),
            i18n::pick("设计", "Design"),
            i18n::pick("游戏", "Games"),
            i18n::pick("系统", "System"),
        ];
        let mut store = Store::empty(Path::new("."));
        store.categories.clear();
        for (section, (name, count)) in names.iter().zip(counts).enumerate() {
            let mut slots = Vec::with_capacity(count);
            for slot in 0..count {
                let guid = format!("demo-{section}-{slot}");
                let label = format!("{} {}", name, slot + 1);
                store.apps.insert(
                    guid.clone(),
                    AppItem {
                        guid: guid.clone(),
                        name: label,
                        ..AppItem::default()
                    },
                );
                slots.push(Some(guid));
            }
            store.categories.push(Category {
                guid: format!("demo-page-{section}"),
                name: (*name).to_string(),
                slots,
            });
        }
        store
    }

    /// 按 GUID 取条目。
    pub fn item(&self, guid: &str) -> Option<&AppItem> {
        self.apps.get(guid)
    }

    /// 某一页第 `slot` 格的条目；空白格与越界都返回 `None`。
    pub fn at(&self, section: usize, slot: usize) -> Option<&AppItem> {
        let guid = self.categories.get(section)?.slots.get(slot)?.as_deref()?;
        self.apps.get(guid)
    }

    /// 某一页的槽位数（含空白格）。
    pub fn slots_len(&self, section: usize) -> usize {
        self.categories
            .get(section)
            .map_or(0, |category| category.slots.len())
    }

    /// 从一条路径造条目：快捷方式解析出目标、参数与起始位置，`.url` 解析出网址，
    /// 名字取文件名。只改内存，不写盘、不碰图标线程。
    pub fn item_from_path(&self, raw: &Path) -> Option<AppItem> {
        let raw_text = raw.to_string_lossy().into_owned();
        if is_shell_target(&raw_text) {
            let name = default_title(&raw_text);
            return (!name.is_empty()).then(|| AppItem {
                guid: new_guid(),
                name,
                path: raw_text,
                ..AppItem::default()
            });
        }
        let abs = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.base.join(raw)
        };
        let path_text = abs.to_string_lossy().into_owned();
        if path_text.trim().is_empty() {
            return None;
        }
        let mut name = default_title(&path_text);
        if (is_url_file(&path_text) || crate::launch::is_shortcut(&path_text))
            && let Some(stem) = Path::new(&path_text).file_stem()
        {
            name = stem.to_string_lossy().into_owned();
        }
        if name.is_empty() {
            return None;
        }
        let mut target = path_text.clone();
        let mut args = String::new();
        let mut work_dir = String::new();
        let mut link = String::new();
        let mut page_url = false;
        if crate::launch::is_shortcut(&path_text)
            && let Ok(shortcut) = platform::resolve_shortcut(&path_text)
            && !shortcut.target.is_empty()
        {
            target = shortcut.target;
            args = shortcut.args;
            work_dir = shortcut.dir;
            link = self.stored(&abs);
        } else if is_url_file(&path_text)
            && let Ok(url) = resolve_internet_shortcut(&abs)
        {
            target = url;
            link = self.stored(&abs);
            page_url = true;
        }
        if work_dir.is_empty() && !page_url && !is_shell_target(&target) {
            work_dir = Path::new(&target)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        let stored_path = if is_shell_target(&target) {
            target
        } else {
            self.stored(Path::new(&target))
        };
        let stored_dir = if work_dir.is_empty() {
            String::new()
        } else if is_shell_target(&work_dir) {
            work_dir
        } else {
            self.stored(Path::new(&work_dir))
        };
        Some(AppItem {
            guid: new_guid(),
            name,
            path: stored_path,
            icon: String::new(),
            runtime_ms: 0,
            args,
            working_dir: stored_dir,
            run_as_admin: false,
            link,
        })
    }

    /// 把一条系统位置（回收站、此电脑等 Shell 命名空间）放进页面。
    pub fn add_location(
        &mut self,
        section: usize,
        at: usize,
        name: &str,
        path: &str,
    ) -> Option<String> {
        self.insert_item(
            section,
            at,
            AppItem {
                guid: new_guid(),
                name: name.to_string(),
                path: path.to_string(),
                ..AppItem::default()
            },
        )
    }

    /// 把已有条目里所有路径按新的 `absolute_paths` 设置重写一遍。
    pub fn convert_paths(&mut self, absolute: bool) {
        let rewrite = |text: &String, base: &Path| -> String {
            if text.is_empty() || is_shell_target(text) {
                return text.clone();
            }
            let expanded = expand_env(text);
            let candidate = Path::new(&expanded);
            let abs = if candidate.is_absolute() || is_drive_relative(&expanded) {
                candidate.to_path_buf()
            } else {
                base.join(candidate)
            };
            let abs_text = abs.to_string_lossy().into_owned();
            if absolute {
                abs_text
            } else if let Ok(rel) = abs.strip_prefix(base) {
                rel.to_string_lossy().into_owned()
            } else {
                env_form(&abs_text).unwrap_or(abs_text)
            }
        };
        let base = self.base.clone();
        for item in self.apps.values_mut() {
            item.path = rewrite(&item.path, &base);
            item.working_dir = rewrite(&item.working_dir, &base);
            item.icon = rewrite(&item.icon, &base);
            item.link = rewrite(&item.link, &base);
        }
        self.settings.absolute_paths = absolute;
    }

    /// 把条目放进池，再插进某一页的 `at` 位置（空白格不算槽位，先占位后挪都不改）。
    pub fn insert_item(&mut self, section: usize, at: usize, mut item: AppItem) -> Option<String> {
        if section >= self.categories.len() {
            return None;
        }
        if item.guid.is_empty() {
            item.guid = new_guid();
        }
        let guid = item.guid.clone();
        self.apps.insert(guid.clone(), item);
        let slots = &mut self.categories[section].slots;
        let at = at.min(slots.len());
        slots.insert(at, Some(guid.clone()));
        Some(guid)
    }

    /// 把几条路径变成条目，依次插进某一页的 `at` 位置；返回加进去的 GUID。
    pub fn add_paths_at(&mut self, section: usize, at: usize, paths: &[PathBuf]) -> Vec<String> {
        if section >= self.categories.len() {
            return Vec::new();
        }
        let mut at = at.min(self.categories[section].slots.len());
        let mut added = Vec::with_capacity(paths.len());
        for path in paths {
            let Some(item) = self.item_from_path(path) else {
                continue;
            };
            if let Some(guid) = self.insert_item(section, at, item) {
                added.push(guid);
                at += 1;
            }
        }
        added
    }

    /// 填进一个空白格；那一格不是空白或越界时返回 `false`。
    pub fn fill_blank(&mut self, section: usize, slot: usize, raw: &Path) -> Option<String> {
        let is_blank = self
            .categories
            .get(section)
            .and_then(|category| category.slots.get(slot))
            .is_some_and(Option::is_none);
        if !is_blank {
            return None;
        }
        let mut item = self.item_from_path(raw)?;
        if item.guid.is_empty() {
            item.guid = new_guid();
        }
        let guid = item.guid.clone();
        self.apps.insert(guid.clone(), item);
        self.categories[section].slots[slot] = Some(guid.clone());
        Some(guid)
    }

    /// 在一格里直接放一个条目（新建对话框填空白格用）。
    pub fn set_slot(&mut self, section: usize, slot: usize, item: AppItem) -> Option<String> {
        let slots = &mut self.categories.get_mut(section)?.slots;
        if slot >= slots.len() {
            return None;
        }
        let mut item = item;
        if item.guid.is_empty() {
            item.guid = new_guid();
        }
        let guid = item.guid.clone();
        self.apps.insert(guid.clone(), item);
        slots[slot] = Some(guid.clone());
        Some(guid)
    }

    /// 在某一页的槽位中间插一个空白格（`null`）。
    pub fn insert_blank(&mut self, section: usize, at: usize) -> bool {
        let Some(category) = self.categories.get_mut(section) else {
            return false;
        };
        let at = at.min(category.slots.len());
        category.slots.insert(at, None);
        true
    }

    /// 删掉一个空白格；有内容的格子不走这里。
    pub fn delete_blank(&mut self, section: usize, slot: usize) -> bool {
        let Some(category) = self.categories.get_mut(section) else {
            return false;
        };
        if category.slots.get(slot) != Some(&None) {
            return false;
        }
        category.slots.remove(slot);
        true
    }

    /// 把某一页的槽位从 `from` 挪到 `to`（`to` 是挪完后的下标）；空白格也照搬。
    pub fn move_slot(&mut self, section: usize, from: usize, to: usize) -> bool {
        let Some(category) = self.categories.get_mut(section) else {
            return false;
        };
        if from >= category.slots.len() || to >= category.slots.len() {
            return false;
        }
        if from == to {
            return false;
        }
        let value = category.slots.remove(from);
        category.slots.insert(to, value);
        true
    }

    /// 把一格（含空白）挪到另一页的 `at` 位置；同一页也可用。
    pub fn move_slot_to(
        &mut self,
        from_section: usize,
        from_slot: usize,
        to_section: usize,
        at: usize,
    ) -> bool {
        if from_section >= self.categories.len() || to_section >= self.categories.len() {
            return false;
        }
        if from_slot >= self.categories[from_section].slots.len() {
            return false;
        }
        let value = self.categories[from_section].slots.remove(from_slot);
        let slots = &mut self.categories[to_section].slots;
        let at = at.min(slots.len());
        slots.insert(at, value);
        true
    }

    /// 删除条目：所有页面里的引用一起去掉，再从条目池移除。
    pub fn remove_item(&mut self, guid: &str) -> bool {
        let mut removed = false;
        for category in &mut self.categories {
            let before = category.slots.len();
            category.slots.retain(|slot| slot.as_deref() != Some(guid));
            removed |= category.slots.len() != before;
        }
        if self.apps.remove(guid).is_some() {
            removed = true;
        }
        removed
    }

    /// 复制一格里的条目（新 GUID、名字加「副本」、时长归零），插在 `slot` 后面。
    pub fn duplicate_item(&mut self, section: usize, slot: usize) -> Option<String> {
        let guid = self.categories.get(section)?.slots.get(slot)?.as_deref()?;
        let source = self.apps.get(guid)?.clone();
        let mut copy = source;
        copy.guid = new_guid();
        copy.name = i18n::choose(format!("{} 副本", copy.name), format!("{} copy", copy.name));
        copy.runtime_ms = 0;
        let new_guid = copy.guid.clone();
        self.apps.insert(new_guid.clone(), copy);
        let slots = &mut self.categories[section].slots;
        let at = (slot + 1).min(slots.len());
        slots.insert(at, Some(new_guid.clone()));
        Some(new_guid)
    }

    /// 把一格里的条目复制一份放到另一页的 `at` 位置（新 GUID、名字加「副本/ copy」）。
    pub fn duplicate_item_to(
        &mut self,
        from_section: usize,
        from_slot: usize,
        to_section: usize,
        at: usize,
    ) -> Option<String> {
        if to_section >= self.categories.len() {
            return None;
        }
        let guid = self
            .categories
            .get(from_section)?
            .slots
            .get(from_slot)?
            .as_deref()?;
        let mut copy = self.apps.get(guid)?.clone();
        copy.guid = new_guid();
        copy.name = i18n::choose(format!("{} 副本", copy.name), format!("{} copy", copy.name));
        copy.runtime_ms = 0;
        let new_guid = copy.guid.clone();
        self.apps.insert(new_guid.clone(), copy);
        let slots = &mut self.categories[to_section].slots;
        let at = at.min(slots.len());
        slots.insert(at, Some(new_guid.clone()));
        Some(new_guid)
    }

    /// 去掉没有任何页面引用的条目，返回清掉的条数。
    pub fn prune_orphans(&mut self) -> usize {
        let mut referenced = std::collections::HashSet::new();
        for category in &self.categories {
            for slot in category.slots.iter().flatten() {
                referenced.insert(slot.as_str());
            }
        }
        let before = self.apps.len();
        self.apps
            .retain(|guid, _| referenced.contains(guid.as_str()));
        before - self.apps.len()
    }

    /// 新建一个空页面（名字由调用方给），返回它的下标。
    pub fn add_category(&mut self, name: &str) -> usize {
        self.categories.push(Category {
            guid: new_guid(),
            name: name.to_string(),
            slots: Vec::new(),
        });
        self.categories.len() - 1
    }

    /// 复制页面：槽位排布照抄、条目共用（池里不复制条目），名字加「副本」。
    pub fn duplicate_category(&mut self, index: usize) -> Option<usize> {
        let source = self.categories.get(index)?.clone();
        self.categories.push(Category {
            guid: new_guid(),
            name: i18n::choose(
                format!("{} 副本", source.name),
                format!("{} copy", source.name),
            ),
            slots: source.slots,
        });
        Some(self.categories.len() - 1)
    }

    /// 删页面；最后一页不删（返回 `false`）。
    pub fn remove_category(&mut self, index: usize) -> bool {
        if self.categories.len() <= 1 || index >= self.categories.len() {
            return false;
        }
        self.categories.remove(index);
        self.prune_orphans();
        true
    }

    /// 给页面改名；空名字忽略。
    pub fn rename_category(&mut self, index: usize, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(category) = self.categories.get_mut(index) else {
            return false;
        };
        category.name = name.to_string();
        true
    }

    /// 图标来源：用户指定的图标 → 快捷方式 → 目标本身。
    ///
    /// 与 mygo 的 `updateIcon` 同序；它只存 PNG 缓存，这里直接存位图，先按同一顺序找来源。
    /// Shell 命名空间（回收站、此电脑）交给平台按解析名取图标。
    pub fn icon_source(&self, item: &AppItem) -> Option<PathBuf> {
        for (index, candidate) in [&item.icon, &item.link, &item.path].iter().enumerate() {
            if candidate.is_empty() {
                continue;
            }
            // 与 mygo 的 allowedIcon 一致：只有启动器目录里的图标（cached/custom）直接显示，
            // 外部路径等「更新图标」收进 custom-icons 后再显示。
            if index == 0 && !crate::icons::allowed_icon(candidate) {
                continue;
            }
            if let Some(shell) = shell_namespace_path(candidate) {
                return Some(PathBuf::from(shell));
            }
            if is_shell_target(candidate) {
                // 网址和 shell: 目标没有文件图标；快捷方式文件（link）在前面已经拦下。
                continue;
            }
            let path = self.resolve(candidate);
            if path.exists() {
                return Some(path);
            }
            // 没有扩展名的裸命令（`notepad`）按 PATH 找，找不到就当没有图标。
            if let Some(found) = which(candidate) {
                return Some(found);
            }
        }
        None
    }

    /// 启动用路径：没有扩展名的裸命令（`pwsh`、`notepad`）先按 PATH + PATHEXT 找，
    /// 其余照常解析基准目录与快捷方式。
    pub fn resolve_launch(&self, path: &str) -> PathBuf {
        if path.trim().is_empty() {
            return PathBuf::new();
        }
        if is_shell_target(path) {
            return PathBuf::from(expand_env(path));
        }
        if let Some(found) = which(path.trim()) {
            return found;
        }
        self.resolve(path)
    }

    /// 存盘形式 → 绝对路径：展开 `%VAR%`，相对路径接在基准目录后面。
    pub fn resolve(&self, path: &str) -> PathBuf {
        if path.is_empty() {
            return PathBuf::new();
        }
        if is_shell_target(path) {
            return PathBuf::from(expand_env(path));
        }
        let expanded = expand_env(path);
        let candidate = PathBuf::from(&expanded);
        if candidate.is_absolute() {
            return candidate;
        }
        // `C:foo` 这类盘符相对路径交给系统，别拿基准目录去拼。
        if is_drive_relative(&expanded) {
            return candidate;
        }
        self.base.join(candidate)
    }

    /// 绝对路径 → 存盘形式。`absolute_paths` 为真时原样返回。
    pub fn stored(&self, abs: &Path) -> String {
        let text = abs.to_string_lossy().into_owned();
        if self.settings.absolute_paths || text.is_empty() || is_shell_target(&text) {
            return text;
        }
        if let Ok(rel) = abs.strip_prefix(&self.base) {
            return rel.to_string_lossy().into_owned();
        }
        env_form(&text).unwrap_or(text)
    }

    /// 读数据文件；优先新目录的新文件，旧文件按需回退读取，不主动复制整个目录。
    pub fn open(base: &Path) -> Loaded {
        let path = base.join(DATA_DIR).join(SAVE_FILE);
        let read_path = if path.exists() {
            path.clone()
        } else {
            [
                base.join(DATA_DIR).join(LEGACY_SAVE_FILE),
                base.join(LEGACY_DATA_DIR).join(LEGACY_SAVE_FILE),
                base.join(LEGACY_DATA_DIR).join(SAVE_FILE),
            ]
            .into_iter()
            .find(|candidate| candidate.exists())
            .unwrap_or_else(|| path.clone())
        };
        if !read_path.exists() {
            return Loaded {
                store: Store::empty(base),
                note: None,
            };
        }
        let data = match fs::read(&read_path) {
            Ok(data) => data,
            Err(error) => {
                // 文件在但读不出来（被占、没权限、同名目录）：留底，别让下一次保存盖掉它。
                let note = quarantine(&read_path).map_or_else(
                    || {
                        i18n::choose(
                            format!("数据文件读不出来（{error}），先用默认数据启动"),
                            format!("Cannot read data file ({error}); starting with defaults"),
                        )
                    },
                    |kept| {
                        i18n::choose(
                            format!("数据文件读不出来（{error}），已留底到 {}", shown(&kept)),
                            format!(
                                "Cannot read data file ({error}); kept a copy at {}",
                                shown(&kept)
                            ),
                        )
                    },
                );
                return Loaded {
                    store: Store::empty(base),
                    note: Some(note),
                };
            }
        };
        match parse(&data, base, &path) {
            Ok(store) => Loaded { store, note: None },
            Err(reason) => {
                let note = quarantine(&read_path).map_or_else(
                    || {
                        i18n::choose(
                            format!("数据文件不是有效的 store（{reason}），先用默认数据启动"),
                            format!(
                                "Data file is not a valid store ({reason}); starting with defaults"
                            ),
                        )
                    },
                    |kept| {
                        i18n::choose(
                            format!(
                                "数据文件不是有效的 store（{reason}），已留底到 {}",
                                shown(&kept)
                            ),
                            format!(
                                "Data file is not a valid store ({reason}); kept a copy at {}",
                                shown(&kept)
                            ),
                        )
                    },
                );
                Loaded {
                    store: Store::empty(base),
                    note: Some(note),
                }
            }
        }
    }

    /// 原子保存：先写 `.tmp` 再 `rename`，并写上当前的 `version`；旧目录引用到的图标按需复制过来。
    pub fn save(&mut self) -> Result<usize, String> {
        self.version = STORE_VERSION;
        let base = self.base.clone();
        for item in self.apps.values_mut() {
            adopt_legacy_path(&base, &mut item.icon);
            adopt_legacy_path(&base, &mut item.link);
        }
        let out = StoreOut {
            version: self.version,
            apps: &self.apps,
            categories: &self.categories,
            settings: SettingsOut {
                absolute_paths: self.settings.absolute_paths,
                auto_time: self.settings.auto_time,
                auto_hide: self.settings.auto_hide,
                always_on_top: self.settings.always_on_top,
                background_on_close: self.settings.background_on_close,
            },
        };
        let data = serde_json::to_vec_pretty(&out).map_err(|e| {
            i18n::choose(
                format!("序列化失败：{e}"),
                format!("Serialization failed: {e}"),
            )
        })?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| {
                i18n::choose(
                    format!("建目录失败：{e}"),
                    format!("Failed to create folder: {e}"),
                )
            })?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, &data).map_err(|e| {
            i18n::choose(
                format!("写临时文件失败：{e}"),
                format!("Failed to write temporary file: {e}"),
            )
        })?;
        fs::rename(&tmp, &self.path).map_err(|e| {
            i18n::choose(
                format!("替换数据文件失败：{e}"),
                format!("Failed to replace data file: {e}"),
            )
        })?;
        Ok(data.len())
    }
}

/// 解析文件内容并补齐默认值：缺的 GUID / 名字 / 页面都补上，空的 store 换成默认数据。
///
/// 与 mygo 的 `parseStore` 同规矩：内容不是 JSON 才算失败，其余一律修好继续。
pub fn parse(data: &[u8], base: &Path, path: &Path) -> Result<Store, String> {
    let text = strip_bom(data);
    let raw: StoreFile = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    if raw.apps.is_empty() && raw.categories.is_empty() {
        let mut store = Store::empty(base);
        store.path = path.to_path_buf();
        return Ok(store);
    }
    let mut store = Store {
        version: raw.version,
        apps: raw.apps,
        categories: raw.categories,
        settings: raw.settings.resolve(),
        base: base.to_path_buf(),
        path: path.to_path_buf(),
    };
    for (guid, item) in &mut store.apps {
        if item.guid.is_empty() {
            item.guid = guid.clone();
        }
        if item.name.is_empty() {
            item.name = default_title(&item.path);
        }
    }
    if store.categories.is_empty() {
        store.categories.push(Category {
            guid: new_guid(),
            name: i18n::pick("第一页", "Page 1").to_string(),
            slots: Vec::new(),
        });
    }
    for category in &mut store.categories {
        if category.guid.is_empty() {
            category.guid = new_guid();
        }
        if category.name.is_empty() {
            category.name = i18n::pick("未命名", "Untitled").to_string();
        }
    }
    Ok(store)
}

/// 网址、`shell:` URI 与 `::{CLSID}` 命名空间：原样交给系统，不当文件路径解析。
///
/// 注意 `C:\foo` 和 `C:foo` 是盘符路径，不是 URI。
pub fn is_shell_target(path: &str) -> bool {
    let text = path.trim();
    if text.is_empty() {
        return false;
    }
    if text.starts_with("::") {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("shell:") {
        return true;
    }
    // 协议头：`http://`、`https://`、`mailto:` 等；盘符只有一个字母加冒号。
    if let Some(colon) = text.find(':') {
        let scheme = &text[..colon];
        let looks_drive = scheme.len() == 1 && scheme.as_bytes()[0].is_ascii_alphabetic();
        if !looks_drive
            && !scheme.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return true;
        }
    }
    false
}

/// 只有 Shell 命名空间（`::{}` 与 `shell:`）才按解析名取图标；网址不取。
pub fn is_shell_namespace(path: &str) -> bool {
    let text = path.trim();
    let lower = text.to_ascii_lowercase();
    text.starts_with("::") || lower.starts_with("shell:")
}

fn shell_namespace_path(path: &str) -> Option<String> {
    is_shell_namespace(path).then(|| path.trim().to_string())
}

/// 可以按序号从里面取图标的文件：`.ico` 与程序/库的图标资源。
pub fn is_icon_index_target(path: &str) -> bool {
    let trimmed = path.trim();
    let ext = Path::new(trimmed)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "ico" | "exe" | "dll" | "ocx" | "cpl" | "scr" | "icl" | "mun"
    )
}

/// `.url` 互联网快捷方式，大小写不敏感。
pub fn is_url_file(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("url"))
}

/// 读 `.url` 文件 `[InternetShortcut]` 里的 `URL=`。
///
/// 文件是 Explorer 写的 INI，可能是 UTF-8（带或不带 BOM），也可能是 UTF-16LE。
pub fn resolve_internet_shortcut(path: &Path) -> Result<String, String> {
    let data = fs::read(path).map_err(|e| {
        i18n::choose(
            format!("读不出网址快捷方式：{e}"),
            format!("Cannot read URL shortcut: {e}"),
        )
    })?;
    if data.len() > 1 << 20 {
        return Err(i18n::pick("网址快捷方式太大", "URL shortcut is too large").to_string());
    }
    let text = decode_ini_text(&data);
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            in_section = rest
                .find(']')
                .is_some_and(|end| rest[..end].trim().eq_ignore_ascii_case("InternetShortcut"));
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("URL") {
            continue;
        }
        let url = value.trim().trim_matches('"').trim();
        if url.is_empty() {
            break;
        }
        return Ok(url.to_string());
    }
    Err(i18n::pick(".url 文件里没有 URL", "No URL in .url file").to_string())
}

fn decode_ini_text(data: &[u8]) -> String {
    if data.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = data[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    String::from_utf8_lossy(data).into_owned()
}

/// 条目没有名字时用文件名顶上（`notepad.exe` → `notepad`）。
pub fn default_title(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let trimmed = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let trimmed = trimmed.trim_end_matches(['\\', '/']);
    let name = trimmed
        .rsplit(['\\', '/', ':'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE");
    name.to_string()
}

/// 读数据用的基准目录：`RUST_LAUNCHER_DATA_HOME` → exe 所在目录 → 当前目录。
pub fn data_base() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUST_LAUNCHER_DATA_HOME") {
        return PathBuf::from(dir);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 把读不出或解析不了的数据文件挪到 `<文件>.corrupt-<时间戳>`；挪不动就复制一份。
fn quarantine(path: &Path) -> Option<PathBuf> {
    let stamp = timestamp();
    let mut target = PathBuf::from(format!("{}.corrupt-{stamp}", path.display()));
    if target.exists() {
        target = PathBuf::from(format!("{}.corrupt-{stamp}-{}", path.display(), counter()));
    }
    if fs::rename(path, &target).is_ok() {
        return Some(target);
    }
    let data = fs::read(path).ok()?;
    fs::write(&target, data).ok()?;
    Some(target)
}

fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // 2026-12-14 这类可读时间不必自己算：文件名只要求不撞，秒级时间戳够用。
    format!("{secs}")
}

fn counter() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn shown(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data)
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 新 GUID：v4 的形状，时间是种子——只要求不撞，不做密码学随机。
pub fn new_guid() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nano = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let mut seed = nano
        ^ NEXT
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ ((std::process::id() as u64) << 32);
    let mut next = || {
        // xorshift64*
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    let (a, b) = (next(), next());
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xFFFF,
        a & 0x0FFF,
        // 变体位：8..b
        0x8000 | ((b >> 48) & 0x3FFF),
        b & 0xFFFF_FFFF_FFFF
    )
}

/// 允许在存盘路径里出现的环境变量，最长的匹配优先（`%APPDATA%` 胜过包含它的 `%USERPROFILE%`）。
const ENV_ROOTS: [&str; 8] = [
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "SystemRoot",
    "PUBLIC",
];

/// 展开路径里的 `%VAR%`；变量不存在时原样留着。
fn expand_env(path: &str) -> String {
    if !path.contains('%') {
        return path.to_string();
    }
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match std::env::var(name) {
            Ok(value) if !value.is_empty() => out.push_str(&value),
            _ => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// 绝对路径 → `%VAR%\…`；不在任何一个已知根下时返回 `None`。
fn env_form(path: &str) -> Option<String> {
    let mut best: Option<(usize, &str, String)> = None;
    for name in ENV_ROOTS {
        let Ok(root) = std::env::var(name) else {
            continue;
        };
        if root.is_empty() || !has_path_prefix(path, &root) {
            continue;
        }
        if best.as_ref().is_none_or(|(len, _, _)| root.len() > *len) {
            best = Some((root.len(), name, root.clone()));
        }
    }
    let (len, name, _) = best?;
    Some(format!("%{name}%{}", &path[len..]))
}

/// `path` 是不是 `root` 或它里面的路径，大小写不敏感（与 Windows 一致）。
fn has_path_prefix(path: &str, root: &str) -> bool {
    if path.len() < root.len() {
        return false;
    }
    let (head, tail) = path.split_at(root.len());
    if !head.eq_ignore_ascii_case(root) {
        return false;
    }
    tail.is_empty() || tail.starts_with('\\') || tail.starts_with('/')
}

/// `C:foo`：盘符相对路径，不能拿基准目录去拼。
fn is_drive_relative(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !path.starts_with("\\\\")
}

/// 裸命令名（没有分隔符、没有盘符）按 PATH 找。
fn which(command: &str) -> Option<PathBuf> {
    if command.is_empty() || command.contains(['\\', '/']) || is_drive_relative(command) {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    let exts = std::env::var_os("PATHEXT").unwrap_or_else(|| ".EXE;.CMD;.BAT;.COM".into());
    let exts: Vec<String> = exts
        .to_string_lossy()
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect();
    let names: Vec<String> = if Path::new(command).extension().is_some() {
        vec![command.to_string()]
    } else {
        exts.iter()
            .map(|ext| format!("{command}{ext}"))
            .chain(std::iter::once(command.to_string()))
            .collect()
    };
    for dir in std::env::split_paths(&path) {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rust-launcher-test-{tag}-{}-{}",
            std::process::id(),
            counter()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 空数据是用绝对路径 store 的，测试里先把设置调成「相对路径」才好在临时目录里跑。
    fn relative(base: &Path) -> Store {
        let mut store = Store::empty(base);
        store.settings.absolute_paths = false;
        store
    }

    #[test]
    fn legacy_data_is_read_lazily_and_assets_copy_on_save() {
        let base = std::env::temp_dir().join(format!(
            "rust-launcher-migrate-{}-{}",
            std::process::id(),
            new_guid()
        ));
        let legacy = base.join(LEGACY_DATA_DIR);
        fs::create_dir_all(legacy.join("custom-icons")).expect("建旧目录");
        fs::write(
            legacy.join(LEGACY_SAVE_FILE),
            br#"{"version":1,"apps":{"g":{"guid":"g","name":"Tool","path":"C:\\x\\tool.exe","icon":"./mygo-launcher-data/custom-icons/a.png"}},"categories":[{"guid":"p","name":"P","slots":["g"]}]}"#,
        )
        .expect("写旧数据");
        fs::write(legacy.join("custom-icons").join("a.png"), b"png").expect("写旧图标");
        fs::write(legacy.join("custom-icons").join("unused.png"), b"unused").expect("写未引用图标");

        let mut store = Store::open(&base).store;
        assert_eq!(
            store.apps.get("g").map(|i| i.name.as_str()),
            Some("Tool"),
            "新文件不存在时按需读取旧数据"
        );
        assert!(
            !base.join(DATA_DIR).exists(),
            "打开时不会直接复制整个旧目录"
        );
        assert_eq!(store.path, base.join(DATA_DIR).join(SAVE_FILE));

        store.save().expect("保存到新文件");
        let target = base.join(DATA_DIR);
        assert!(
            target.join(SAVE_FILE).exists(),
            "保存时写出 launcher-data.json"
        );
        assert!(!target.join("cached-icons").exists());
        assert!(
            target.join("custom-icons").join("a.png").exists(),
            "引用的图标按需复制"
        );
        assert!(
            !target.join("custom-icons").join("unused.png").exists(),
            "未引用的旧文件不复制"
        );
        assert_eq!(
            store.apps.get("g").map(|i| i.icon.as_str()),
            Some("./rust-launcher-data/custom-icons/a.png"),
            "引用路径改到新目录"
        );
        assert!(
            legacy.join(LEGACY_SAVE_FILE).exists(),
            "旧目录保留给 mygo 继续用"
        );
        let reopened = Store::open(&base).store;
        assert!(reopened.apps.contains_key("g"));
        assert_eq!(
            reopened.apps.get("g").map(|i| i.icon.as_str()),
            Some("./rust-launcher-data/custom-icons/a.png")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reads_a_mygo_file() {
        let data = r#"{
            "version": 1,
            "apps": {
                "3f0c": { "guid": "3f0c", "name": "记事本", "path": "C:\\Windows\\notepad.exe" },
                "8a2b": { "path": "C:\\tools\\tool.exe", "args": "-n" }
            },
            "categories": [
                { "guid": "p1", "name": "第一页", "slots": ["3f0c", null, "8a2b"] }
            ],
            "settings": { "always_on_top": true }
        }"#;
        let base = Path::new("C:\\base");
        let store = parse(data.as_bytes(), base, &base.join("s.json")).expect("能解析");

        assert_eq!(store.version, 1);
        assert_eq!(store.categories.len(), 1);
        let slots = &store.categories[0].slots;
        assert_eq!(slots.len(), 3, "空白格占位置");
        assert_eq!(slots[1], None, "null 就是空白格");
        assert!(store.at(0, 1).is_none());

        // 缺 guid / 名字的条目补齐，池的键就是它的 guid。
        let second = store.at(0, 2).expect("第三格有条目");
        assert_eq!(second.guid, "8a2b");
        assert_eq!(second.name, "tool", "没有名字时用文件名顶上");

        // 缺的键按默认值走，写了的键保留。
        assert!(store.settings.always_on_top);
        assert!(store.settings.auto_hide, "老文件缺 auto_hide 时按默认开启");
        assert!(!store.settings.absolute_paths);
    }

    #[test]
    fn a_broken_file_is_kept_beside_the_new_data() {
        let base = temp_dir("corrupt");
        let dir = base.join(DATA_DIR);
        fs::create_dir_all(&dir).expect("建数据目录");
        fs::write(dir.join(SAVE_FILE), b"{ not json").expect("写坏文件");

        let loaded = Store::open(&base);
        assert_eq!(loaded.store.categories.len(), 1, "以默认数据启动");
        assert!(loaded.store.categories[0].slots.is_empty());
        let note = loaded.note.expect("要说一句文件坏了");
        assert!(note.contains(".corrupt-"), "提示里给出留底文件名：{note}");

        let kept: Vec<_> = fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(kept.len(), 1, "坏文件留了一份底");
        assert!(
            !dir.join(SAVE_FILE).exists(),
            "原位置留空，下次保存写新文件"
        );
    }

    #[test]
    fn saving_is_atomic_and_keeps_the_version() {
        let base = temp_dir("save");
        let mut store = relative(&base);
        store.version = 0;
        let guid = new_guid();
        store.apps.insert(
            guid.clone(),
            AppItem {
                guid: guid.clone(),
                name: String::from("记事本"),
                path: String::from("C:\\Windows\\notepad.exe"),
                ..AppItem::default()
            },
        );
        store.categories[0].slots = vec![Some(guid.clone()), None];
        let written = store.save().expect("保存成功");

        let path = store.path.clone();
        let bytes = fs::read(&path).expect("读回文件");
        assert_eq!(bytes.len(), written);
        assert!(!path.with_extension("json.tmp").exists(), "临时文件已改名");
        let text = String::from_utf8(bytes).expect("是 UTF-8");
        assert!(text.contains("\"version\": 1"), "写回了当前版本");

        let again = Store::open(&base).store;
        assert_eq!(again.categories[0].slots, store.categories[0].slots);
        assert_eq!(again.version, STORE_VERSION);
        assert_eq!(again.item(&guid).map(|i| i.name.as_str()), Some("记事本"));
    }

    #[test]
    fn stored_paths_follow_the_setting() {
        let base = temp_dir("paths");
        let mut store = relative(&base);
        let inside = base.join("icons").join("a.png");
        assert_eq!(
            store.stored(&inside),
            Path::new("icons")
                .join("a.png")
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(store.resolve("icons\\a.png"), inside);

        store.settings.absolute_paths = true;
        assert_eq!(store.stored(&inside), inside.to_string_lossy());

        // 存着绝对路径的条目，读的时候原样用。
        assert_eq!(store.resolve(&inside.to_string_lossy()), inside);
    }

    #[test]
    fn environment_form_wins_for_known_roots() {
        // 不知道这台机器装了什么，只验规则本身：前缀必须落在分隔符上。
        assert!(has_path_prefix("C:\\apps", "C:\\apps"));
        assert!(has_path_prefix("C:\\apps\\x", "C:\\apps"));
        assert!(!has_path_prefix("C:\\apps-old", "C:\\apps"));
        assert!(!has_path_prefix("C:\\app", "C:\\apps"));

        if let Ok(root) = std::env::var("USERPROFILE") {
            let path = format!("{root}\\Documents");
            assert_eq!(
                env_form(&path),
                Some(String::from("%USERPROFILE%\\Documents"))
            );
            assert_eq!(expand_env("%USERPROFILE%\\Documents"), path);
        }
    }

    #[test]
    fn demo_data_has_five_sections_and_no_paths() {
        let store = Store::demo();
        assert_eq!(store.categories.len(), 5);
        assert_eq!(store.apps.len(), 116);
        assert!(
            store
                .categories
                .iter()
                .all(|c| c.slots.iter().all(Option::is_some))
        );
        assert!(store.apps.values().all(|item| item.path.is_empty()));
    }

    #[test]
    fn new_guids_look_like_uuids_and_do_not_repeat() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let guid = new_guid();
            assert_eq!(guid.len(), 36, "{guid}");
            assert_eq!(guid.as_bytes()[14], b'4', "版本位：{guid}");
            assert!(seen.insert(guid), "撞了");
        }
    }

    #[test]
    fn paths_become_items_and_fill_a_blank_slot() {
        let base = temp_dir("paths-items");
        let tools = base.join("tools");
        fs::create_dir_all(&tools).expect("建目录");
        let note = tools.join("note.exe");
        fs::write(&note, b"").expect("写文件");
        let second = base.join("second.txt");
        fs::write(&second, b"").expect("写文件");
        let mut store = relative(&base);

        let added = store.add_paths_at(0, 0, std::slice::from_ref(&note));
        assert_eq!(added.len(), 1);
        let item = store.at(0, 0).expect("有条目");
        assert_eq!(item.name, "note", "名字取文件名，去掉 .exe");
        assert_eq!(item.path, store.stored(&note));
        assert_eq!(item.working_dir, store.stored(&tools));
        assert_eq!(store.slots_len(0), 1);

        assert!(store.insert_blank(0, 1), "插一个空白格");
        assert_eq!(store.categories[0].slots[1], None);
        assert_eq!(store.slots_len(0), 2);
        assert!(store.fill_blank(0, 1, &second).is_some());
        assert!(store.fill_blank(0, 1, &second).is_none(), "已占用不能再填");
        assert_eq!(store.at(0, 1).map(|i| i.name.as_str()), Some("second.txt"));
        assert_eq!(store.slots_len(0), 2);
    }

    #[test]
    fn slots_reorder_duplicate_and_remove() {
        let base = temp_dir("slots-edit");
        let mut store = relative(&base);
        let files: Vec<PathBuf> = ["a", "b", "c"]
            .iter()
            .map(|name| {
                let path = base.join(name);
                fs::write(&path, b"").expect("写文件");
                path
            })
            .collect();
        let guids = store.add_paths_at(0, 0, &files);
        assert_eq!(guids.len(), 3);

        assert!(store.move_slot(0, 0, 2), "a 挪到末尾");
        let order: Vec<_> = store.categories[0].slots.clone();
        assert_eq!(
            order,
            vec![
                Some(guids[1].clone()),
                Some(guids[2].clone()),
                Some(guids[0].clone())
            ]
        );

        let copy = store.duplicate_item(0, 1).expect("能复制");
        assert_eq!(store.slots_len(0), 4);
        assert_eq!(store.at(0, 2).map(|i| i.name.as_str()), Some("c 副本"));
        assert_eq!(store.at(0, 2).map(|i| i.guid.as_str()), Some(copy.as_str()));

        assert!(store.remove_item(&guids[1]));
        assert_eq!(store.slots_len(0), 3, "引用跟着删，不留空位");
        assert!(!store.apps.contains_key(&guids[1]));
        assert!(store.prune_orphans() <= 1);

        assert!(store.insert_blank(0, 1));
        assert!(store.delete_blank(0, 1));
        assert_eq!(store.slots_len(0), 3);
        assert!(!store.delete_blank(0, 1), "有内容的格子不能当空白删");

        // 挪到另一页，槽位连值一起过去。
        store.add_category("第二页");
        assert!(store.move_slot_to(0, 0, 1, 0));
        assert_eq!(store.slots_len(0), 2);
        assert_eq!(store.slots_len(1), 1);
        assert_eq!(
            store.at(1, 0).map(|i| i.guid.as_str()),
            Some(guids[2].as_str())
        );
    }

    #[test]
    fn categories_add_duplicate_rename_and_prune() {
        let base = temp_dir("categories");
        let mut store = relative(&base);
        let a = base.join("a");
        let b = base.join("b");
        fs::write(&a, b"").expect("写文件");
        fs::write(&b, b"").expect("写文件");
        let ga = store.add_paths_at(0, 0, &[a])[0].clone();

        let second = store.add_category("第二页");
        assert_eq!(second, 1);
        let gb = store.add_paths_at(1, 0, &[b])[0].clone();

        let copy = store.duplicate_category(1).expect("能复制");
        assert_eq!(store.categories[copy].name, "第二页 副本");
        assert_eq!(
            store.categories[copy].slots, store.categories[1].slots,
            "槽位排布照抄"
        );

        assert!(store.remove_category(0), "能删第一页");
        assert!(!store.apps.contains_key(&ga), "只属于被删页面的条目被清掉");
        assert!(store.apps.contains_key(&gb), "别的页面还引用着就留着");

        assert!(store.rename_category(0, "工作"));
        assert_eq!(store.categories[0].name, "工作");
        assert!(!store.rename_category(0, "  "), "空名字忽略");
        assert!(store.remove_category(0));
        assert!(!store.remove_category(0), "最后一页留着");
    }
    #[test]
    fn url_files_become_web_items() {
        let base = temp_dir("url-items");
        let plain = base.join("Sunshine.url");
        fs::write(
            &plain,
            "[InternetShortcut]\r\nURL=https://192.168.0.100:4790/\r\nIconFile=C:\\x.ico\r\n",
        )
        .expect("写 .url");
        let wide = base.join("宽.url");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "[internetshortcut]\nurl = \"https://example.com/页面\"\n".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        fs::write(&wide, bytes).expect("写 UTF-16 .url");

        let mut store = relative(&base);
        let item = store.item_from_path(&plain).expect("能造出网页条目");
        assert_eq!(item.name, "Sunshine");
        assert_eq!(item.path, "https://192.168.0.100:4790/", "path 存网址");
        assert_eq!(item.working_dir, "", "网页条目没有工作目录");
        assert_eq!(item.args, "");
        assert!(item.link.ends_with("Sunshine.url"), "{}", item.link);
        let guid = store.insert_item(0, 0, item).expect("能插进页面");
        let stored = store.item(&guid).expect("在池里");
        let target = crate::launch::plan(&store, stored).expect("能启动");
        assert_eq!(target.file, "https://192.168.0.100:4790/");

        let second = store.item_from_path(&wide).expect("UTF-16 .url 也能读");
        assert_eq!(second.path, "https://example.com/页面");
    }

    #[test]
    fn shell_targets_do_not_eat_drive_paths() {
        assert!(is_shell_target("https://example.com/"));
        assert!(is_shell_target("mailto:a@b.c"));
        assert!(is_shell_target("shell:AppsFolder"));
        assert!(is_shell_target("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"));
        assert!(!is_shell_target("C:\\Windows\\notepad.exe"));
        assert!(!is_shell_target("C:foo"));
        assert!(!is_shell_target("notepad.exe"));
        assert!(!is_shell_target(""));

        let base = temp_dir("shell-icon");
        let mut store = relative(&base);
        let recycled = AppItem {
            path: String::from("::{645FF040-5081-101B-9F08-00AA002F954E}"),
            ..AppItem::default()
        };
        assert_eq!(
            store.icon_source(&recycled),
            Some(PathBuf::from("::{645FF040-5081-101B-9F08-00AA002F954E}")),
            "Shell 命名空间原样交给平台取图标"
        );
        let web = AppItem {
            path: String::from("https://example.com/"),
            ..AppItem::default()
        };
        assert_eq!(store.icon_source(&web), None, "没有快捷方式的网址不取图标");
        // 网址不接基准目录。
        store.settings.absolute_paths = false;
        assert_eq!(
            store.stored(Path::new("https://example.com/")),
            "https://example.com/"
        );
    }

    #[test]
    fn convert_paths_rewrites_all_fields() {
        let base = temp_dir("convert-paths");
        let tools = base.join("tools");
        fs::create_dir_all(&tools).expect("建目录");
        let exe = tools.join("note.exe");
        fs::write(&exe, b"").expect("写文件");
        let mut store = relative(&base);
        let guid = store.add_paths_at(0, 0, std::slice::from_ref(&exe))[0].clone();
        {
            let stored = store.stored(&exe);
            let item = store.apps.get_mut(&guid).expect("有条目");
            item.icon = stored.clone();
            item.link = stored;
        }
        assert_eq!(
            store.at(0, 0).map(|i| i.path.clone()),
            Some(String::from("tools\\note.exe"))
        );

        store.convert_paths(true);
        let item = store.item(&guid).expect("有条目");
        assert!(store.settings.absolute_paths);
        assert_eq!(item.path, exe.to_string_lossy());
        assert_eq!(item.working_dir, tools.to_string_lossy());
        assert_eq!(item.icon, exe.to_string_lossy());
        assert_eq!(item.link, exe.to_string_lossy());

        store.convert_paths(false);
        let item = store.item(&guid).expect("有条目");
        assert!(!store.settings.absolute_paths);
        assert_eq!(
            item.path,
            Path::new("tools").join("note.exe").to_string_lossy()
        );
        assert_eq!(item.working_dir, "tools");
        assert_eq!(
            item.icon,
            Path::new("tools").join("note.exe").to_string_lossy()
        );
    }

    #[cfg(windows)]
    #[test]
    fn bare_commands_resolve_through_path_and_pathext() {
        let store = Store::empty(Path::new("C:\\base"));
        let resolved = store.resolve_launch("cmd");
        assert!(
            resolved
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("cmd.exe"),
            "{}",
            resolved.display()
        );
    }
}
