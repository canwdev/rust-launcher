//! 从 CLaunch.ini 导入页面：best effort，把能认出的按钮变成新页面与条目。
//!
//! CLaunch 的 INI 是 UTF-16（可能带 BOM）写的，节名会重复（每个 `[Page###]` 后面是一串
//! `[Btn###]`，下一页又从 `[Btn000]` 开始），所以按顺序读节而不是压成一张表。

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::i18n;
use crate::store::{self, AppItem, Store};

const CL_URL: u32 = 0x0004;
const CL_SPECIAL: u32 = 0x0006;
const CL_STORE_APP: u32 = 0x0007;
const CL_SUBMENU: u32 = 0x0010;
const CL_POWER_OFF: u32 = 0x1000;
const CL_POWER_REBOOT: u32 = 0x1001;
const CL_CSIDL: u32 = 0x2000;
const CL_EXIT_APP: u32 = 0x4003;
const CL_RUN_AS_ADMIN: u32 = 0x0040_0000;

/// 导入结果：新增的页面、条目与被跳过的按钮数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub tabs: usize,
    pub items: usize,
    pub skipped: usize,
    /// 第一张新页面在 store 里的下标。
    pub first_section: Option<usize>,
}

/// 读一个 CLaunch.ini，把它能认出的页面追加到 store 里。
pub fn import_into(store: &mut Store, path: &Path) -> Result<ImportSummary, String> {
    let data = fs::read(path).map_err(|e| {
        i18n::choose(
            format!("读不出 CLaunch.ini：{e}"),
            format!("Cannot read CLaunch.ini: {e}"),
        )
    })?;
    let text = decode_ini_text(&data);
    let pages = read_c_launch_ini(&text);
    let base = c_launch_base(path);
    let (tabs, skipped) = build_import(&pages, &base, store);
    let mut summary = ImportSummary {
        tabs: 0,
        items: 0,
        skipped,
        first_section: None,
    };
    for (name, items) in tabs {
        if items.is_empty() {
            continue;
        }
        let mut slots = Vec::with_capacity(items.len());
        for item in items {
            let guid = item.guid.clone();
            store.apps.insert(guid.clone(), item);
            slots.push(Some(guid));
            summary.items += 1;
        }
        let index = store.categories.len();
        store.categories.push(store::Category {
            guid: store::new_guid(),
            name,
            slots,
        });
        summary.first_section.get_or_insert(index);
        summary.tabs += 1;
    }
    Ok(summary)
}

/// 读出的文本：UTF-16 带 BOM、无 BOM 的 UTF-16LE，或 UTF-8。
fn decode_ini_text(data: &[u8]) -> String {
    if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xFE {
        return decode_utf16(&data[2..], false);
    }
    if data.len() >= 2 && data[0] == 0xFE && data[1] == 0xFF {
        return decode_utf16(&data[2..], true);
    }
    if looks_utf16(data) {
        return decode_utf16(data, false);
    }
    String::from_utf8_lossy(data).into_owned()
}

fn decode_utf16(data: &[u8], big_endian: bool) -> String {
    let even = data.len() / 2 * 2;
    let units: Vec<u16> = data[..even]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if big_endian {
                u16::from_be_bytes(*pair)
            } else {
                u16::from_le_bytes(*pair)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn looks_utf16(data: &[u8]) -> bool {
    if data.len() < 8 {
        return false;
    }
    let limit = data.len().min(256);
    let (mut nuls, mut pairs) = (0usize, 0usize);
    for i in (1..limit).step_by(2) {
        pairs += 1;
        if data[i] == 0 {
            nuls += 1;
        }
    }
    pairs > 0 && nuls > pairs / 2
}

struct Section {
    name: String,
    keys: HashMap<String, String>,
}

impl Section {
    fn get(&self, key: &str) -> &str {
        self.keys.get(key).map_or("", String::as_str)
    }
}

fn parse_ini(text: &str) -> Vec<Section> {
    let text = text.trim_start_matches('\u{feff}');
    let mut sections: Vec<Section> = Vec::new();
    for raw in text.replace("\r\n", "\n").split('\n') {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[')
            && let Some(end) = rest.find(']')
        {
            sections.push(Section {
                name: rest[..end].trim().to_string(),
                keys: HashMap::new(),
            });
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(section) = sections.last_mut() else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if !key.is_empty() {
            section
                .keys
                .entry(key)
                .or_insert_with(|| value.trim().to_string());
        }
    }
    sections
}

fn numbered(name: &str, prefix: &str) -> Option<i32> {
    if name.len() <= prefix.len() || !name[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return None;
    }
    name[prefix.len()..].parse::<i32>().ok().filter(|n| *n >= 0)
}

fn parse_hex(text: &str) -> u32 {
    let text = text
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    u32::from_str_radix(text, 16).unwrap_or(0)
}

#[derive(Clone, Default)]
struct Button {
    kind: u32,
    name: String,
    file: String,
    parameter: String,
    directory: String,
    icon_file: String,
    menu: Vec<Button>,
}

struct Page {
    name: String,
    buttons: Vec<Button>,
}

fn read_button(section: &Section) -> Button {
    Button {
        kind: parse_hex(section.get("type")),
        name: section.get("name").to_string(),
        file: section.get("file").to_string(),
        parameter: section.get("parameter").to_string(),
        directory: section.get("directory").to_string(),
        icon_file: section.get("iconfile").to_string(),
        menu: Vec::new(),
    }
}

fn read_c_launch_ini(text: &str) -> Vec<Page> {
    let sections = parse_ini(text);
    let buttons_from = |mut i: usize| -> (Vec<Button>, usize) {
        let mut out = Vec::new();
        while i < sections.len() && numbered(&sections[i].name, "Btn").is_some() {
            out.push(read_button(&sections[i]));
            i += 1;
        }
        (out, i)
    };
    let mut pages: HashMap<i32, Page> = HashMap::new();
    let mut order: Vec<i32> = Vec::new();
    let mut submenus: Vec<(i32, i32, Vec<Button>)> = Vec::new();
    let mut i = 0usize;
    while i < sections.len() {
        let name = &sections[i].name;
        if numbered(name, "SubMenu").is_some() {
            let keys = &sections[i].keys;
            let page = keys
                .get("page")
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(0);
            let button = keys
                .get("button")
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(0);
            let (buttons, next) = buttons_from(i + 1);
            submenus.push((page, button, buttons));
            i = next;
            continue;
        }
        if let Some(idx) = numbered(name, "Page") {
            let (buttons, next) = buttons_from(i + 1);
            pages.insert(
                idx,
                Page {
                    name: sections[i].get("name").to_string(),
                    buttons,
                },
            );
            order.push(idx);
            i = next;
            continue;
        }
        i += 1;
    }
    for (page_idx, button_idx, buttons) in submenus {
        let Some(page) = pages.get_mut(&page_idx) else {
            continue;
        };
        if buttons.is_empty() {
            continue;
        }
        if button_idx >= 0 && (button_idx as usize) < page.buttons.len() {
            page.buttons[button_idx as usize].menu = buttons;
        } else {
            page.buttons.push(Button {
                kind: CL_SUBMENU,
                menu: buttons,
                ..Button::default()
            });
        }
    }
    order
        .into_iter()
        .filter_map(|idx| pages.remove(&idx))
        .collect()
}

/// CLaunch 解析相对路径的基准：CLaunch.exe 所在目录，Data 目录的上一级。
fn c_launch_base(ini: &Path) -> PathBuf {
    let dir = ini.parent().unwrap_or_else(|| Path::new("."));
    for d in [dir, dir.parent().unwrap_or(dir)] {
        if d.join("CLaunch.exe").is_file() {
            return d.to_path_buf();
        }
    }
    if let Some(name) = dir.file_name().and_then(|n| n.to_str())
        && name.eq_ignore_ascii_case("Data")
        && let Some(parent) = dir.parent()
    {
        return parent.to_path_buf();
    }
    dir.to_path_buf()
}

fn build_import(
    pages: &[Page],
    base: &Path,
    store: &Store,
) -> (Vec<(String, Vec<AppItem>)>, usize) {
    let mut tabs = Vec::new();
    let mut skipped = 0usize;
    for (index, page) in pages.iter().enumerate() {
        let mut name = page.name.trim().to_string();
        if name.is_empty() {
            name = i18n::choose(
                format!("CLaunch 页 {}", index + 1),
                format!("CLaunch page {}", index + 1),
            );
        }
        let mut items = Vec::new();
        for button in &page.buttons {
            skipped += collect_items(button, base, store, &mut items);
        }
        if !items.is_empty() {
            tabs.push((name, items));
        }
    }
    (tabs, skipped)
}

fn collect_items(button: &Button, base: &Path, store: &Store, out: &mut Vec<AppItem>) -> usize {
    if !button.menu.is_empty() {
        let mut skipped = 0;
        for child in &button.menu {
            skipped += collect_items(child, base, store, out);
        }
        return skipped;
    }
    match make_item(button, base, store) {
        Some(item) => {
            out.push(item);
            0
        }
        None => 1,
    }
}

fn make_item(button: &Button, base: &Path, store: &Store) -> Option<AppItem> {
    let (target, args) = c_launch_target(button, base)?;
    let mut name = button.name.trim().to_string();
    if name.is_empty() && !target.is_empty() && !store::is_shell_target(&target) {
        name = store::default_title(&target);
    }
    if name.is_empty() {
        name = i18n::pick("条目", "Item").to_string();
    }
    let working_dir = if button.directory.trim().is_empty() {
        String::new()
    } else {
        resolve_path(&button.directory, base)
    };
    let mut target = target;
    let mut args = args;
    let mut work_dir = working_dir;
    let mut link = String::new();
    if !target.is_empty()
        && !store::is_shell_target(&target)
        && crate::launch::is_shortcut(&target)
        && let Ok(shortcut) = crate::platform::resolve_shortcut(&target)
        && !shortcut.target.is_empty()
    {
        link = stored_if_path(store, &target);
        if args.is_empty() {
            args = shortcut.args;
        }
        if work_dir.is_empty() && !shortcut.dir.is_empty() {
            work_dir = stored_if_path(store, &shortcut.dir);
        }
        target = shortcut.target;
    }
    let path = stored_if_path(store, &target);
    let working_dir = if work_dir.is_empty() {
        String::new()
    } else if store::is_shell_target(&work_dir) {
        work_dir
    } else {
        stored_if_path(store, &work_dir)
    };
    let icon = {
        let raw = button.icon_file.trim();
        if raw.is_empty() {
            String::new()
        } else {
            let resolved = resolve_path(raw, base);
            if is_image_file(&resolved) && !store::is_shell_target(&resolved) {
                stored_if_path(store, &resolved)
            } else {
                String::new()
            }
        }
    };
    Some(AppItem {
        guid: store::new_guid(),
        name,
        path,
        icon,
        runtime_ms: 0,
        args,
        working_dir,
        run_as_admin: button.kind & CL_RUN_AS_ADMIN != 0,
        link,
    })
}

fn stored_if_path(store: &Store, text: &str) -> String {
    if text.is_empty() || store::is_shell_target(text) {
        return text.to_string();
    }
    store.stored(Path::new(text))
}

fn c_launch_target(button: &Button, base: &Path) -> Option<(String, String)> {
    let kind = button.kind & 0xffff;
    match kind {
        CL_SUBMENU | CL_EXIT_APP => return None,
        k if (CL_CSIDL..=CL_CSIDL + 0xff).contains(&k) => {
            let folder = c_launch_folder(k - CL_CSIDL)?;
            return Some((resolve_path(folder, base), button.parameter.clone()));
        }
        CL_POWER_OFF => {
            return Some((c_launch_shutdown_exe(), String::from("/s /t 0")));
        }
        CL_POWER_REBOOT => {
            return Some((c_launch_shutdown_exe(), String::from("/r /t 0")));
        }
        CL_STORE_APP => {
            let file = button.file.trim();
            if file.is_empty() {
                return None;
            }
            return Some((
                format!("shell:AppsFolder\\{file}"),
                button.parameter.clone(),
            ));
        }
        CL_URL => {
            let target = expand_env(button.file.trim());
            if target.is_empty() {
                return None;
            }
            return Some((target, button.parameter.clone()));
        }
        CL_SPECIAL if is_c_launch_id_list(&button.file) => return None,
        CL_SPECIAL => {}
        _ => {}
    }
    let file = expand_env(button.file.trim());
    if file.is_empty() || is_c_launch_id_list(&file) {
        return None;
    }
    Some((resolve_path(&file, base), button.parameter.clone()))
}

fn c_launch_folder(csidl: u32) -> Option<&'static str> {
    Some(match csidl {
        0x00 => "%USERPROFILE%\\Desktop",
        0x02 => "%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs",
        0x03 => "::{26EE0668-A00A-44D7-9371-BEB064C98683}",
        0x05 => "%USERPROFILE%\\Documents",
        0x06 => "%USERPROFILE%\\Favorites",
        0x07 => "%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup",
        0x0a => "::{645FF040-5081-101B-9F08-00AA002F954E}",
        0x0b => "%APPDATA%\\Microsoft\\Windows\\Start Menu",
        0x11 => "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        0x12 | 0x13 => "::{208D2C60-3AEA-1069-A2D7-08002B30309D}",
        0x1a => "%APPDATA%",
        0x1c => "%LOCALAPPDATA%",
        0x24 => "%SystemRoot%",
        0x25 => "%SystemRoot%\\System32",
        0x26 => "%ProgramFiles%",
        0x27 => "%USERPROFILE%\\Pictures",
        0x28 => "%USERPROFILE%",
        0x2a => "%ProgramFiles(x86)%",
        _ => return None,
    })
}

fn c_launch_shutdown_exe() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| String::from("C:\\Windows"));
    format!("{root}\\System32\\shutdown.exe")
}

fn is_image_file(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "ico" | "png" | "jpg" | "jpeg" | "bmp" | "gif" | "svg" | "webp"
    )
}

fn is_c_launch_id_list(text: &str) -> bool {
    let text = text.trim();
    text.len() >= 16 && text.len().is_multiple_of(2) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn expand_env(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '%'
            && let Some(rel) = bytes[i + 1..].iter().position(|c| *c == '%')
        {
            let end = i + 1 + rel;
            if end > i + 1 {
                let name: String = bytes[i + 1..end].iter().collect();
                out.push_str(&std::env::var(&name).unwrap_or_default());
                i = end + 1;
                continue;
            }
        }
        if bytes[i] == '$'
            && i + 1 < bytes.len()
            && (bytes[i + 1] == '{' || bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == '_')
        {
            if bytes[i + 1] == '{' {
                if let Some(rel) = bytes[i + 2..].iter().position(|c| *c == '}') {
                    let end = i + 2 + rel;
                    let name: String = bytes[i + 2..end].iter().collect();
                    out.push_str(&std::env::var(&name).unwrap_or_default());
                    i = end + 1;
                    continue;
                }
            } else {
                let mut end = i + 1;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == '_')
                {
                    end += 1;
                }
                let name: String = bytes[i + 1..end].iter().collect();
                out.push_str(&std::env::var(&name).unwrap_or_default());
                i = end;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn resolve_path(text: &str, base: &Path) -> String {
    let text = expand_env(text.trim());
    if text.is_empty() {
        return String::new();
    }
    if store::is_shell_target(&text) {
        return text;
    }
    let path = Path::new(&text);
    if path.is_absolute() {
        return normalize_path(path).to_string_lossy().into_owned();
    }
    normalize_path(&base.join(path))
        .to_string_lossy()
        .into_owned()
}

/// 把路径里多余的 `.`、`..` 和重复分隔符收掉（不访问磁盘）。
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rust-launcher-claunch-{tag}-{}-{}",
            std::process::id(),
            store::new_guid()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn sample_ini() -> String {
        String::from(
            r#"[Page000]
Name=常用
[Btn000]
Type=0004
Name=网址
File=https://example.com
Parameter=--x
[Btn001]
Type=200A
Name=回收站
[Btn002]
Type=0000
Name=工具
File=tools\a.exe
Directory=tools
[Page001]
Name=第二页
[Btn000]
Type=00400000
Name=提权
File=bin\b.exe
[SubMenu000]
Page=1
Button=0
[Btn000]
Type=0004
Name=子项
File=https://example.org
"#,
        )
    }

    #[test]
    fn imports_pages_buttons_urls_csidl_and_submenus() {
        let dir = temp_dir("import");
        let ini = dir.join("CLaunch.ini");
        fs::write(&ini, sample_ini()).expect("写 ini");
        let mut store = Store::empty(&dir);
        store.settings.absolute_paths = true;
        let summary = import_into(&mut store, &ini).expect("能导入");
        assert_eq!(summary.tabs, 2);
        assert_eq!(summary.items, 4);
        assert_eq!(summary.skipped, 0);
        assert_eq!(store.categories.len(), 3);
        let first = &store.categories[1];
        assert_eq!(first.name, "常用");
        assert_eq!(first.slots.len(), 3);
        let url = store.at(1, 0).expect("网址");
        assert_eq!(url.name, "网址");
        assert_eq!(url.path, "https://example.com");
        assert_eq!(url.args, "--x");
        let bin = store.at(1, 1).expect("回收站");
        assert_eq!(bin.path, "::{645FF040-5081-101B-9F08-00AA002F954E}");
        let tool = store.at(1, 2).expect("工具");
        assert_eq!(tool.path, dir.join("tools\\a.exe").to_string_lossy());
        assert_eq!(tool.working_dir, dir.join("tools").to_string_lossy());
        // 第二页第一个按钮被 SubMenu 取代，只剩子项。
        let second = &store.categories[2];
        assert_eq!(second.name, "第二页");
        assert_eq!(second.slots.len(), 1);
        let sub = store.at(2, 0).expect("子项");
        assert_eq!(sub.name, "子项");
    }

    #[test]
    fn decodes_utf16_le_with_bom_and_skips_unknown_buttons() {
        let dir = temp_dir("utf16");
        let ini = dir.join("CLaunch.ini");
        let text = "[Page000]\r\nName=页\r\n[Btn000]\r\nType=4003\r\nName=退出\r\n[Btn001]\r\nType=0004\r\nName=好\r\nFile=https://ok\r\n";
        let mut data = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&ini, data).expect("写 utf16 ini");
        let mut store = Store::empty(&dir);
        let summary = import_into(&mut store, &ini).expect("能导入");
        assert_eq!(summary.tabs, 1);
        assert_eq!(summary.items, 1);
        assert_eq!(summary.skipped, 1);
        assert_eq!(store.categories[1].name, "页");
        assert_eq!(store.at(1, 0).expect("好").name, "好");
    }
}
