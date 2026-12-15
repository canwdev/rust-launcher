//! 启动：把一条数据算成一次 `ShellExecuteExW`。
//!
//! 规则照 mygo 的 `startProcess` / `lnk_windows.go`：
//!
//! - `.lnk` 先解析出目标、参数与起始位置，再把条目自己的参数接在后面；
//! - 解析不了就直接开 `.lnk`，shell 自己会解析，只是接不上参数；
//! - 勾了「以管理员身份运行」固定走 `runas`，由系统弹 UAC。

use std::path::Path;

use crate::i18n;
use crate::platform;
use crate::store::{AppItem, Store};

/// 一次启动的最终形态：启动什么、带什么参数、在哪个目录、要不要提权。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub file: String,
    pub args: String,
    pub dir: String,
    pub elevated: bool,
}

/// 按条目算出启动目标；`Err` 里是给状态栏的一句话。
pub fn plan(store: &Store, item: &AppItem) -> Result<Target, String> {
    let dir = working_dir(store, &item.working_dir);
    if item.path.trim().is_empty() {
        // 没有路径的文件夹条目：打开它的工作目录，和 mygo 的文件夹条目一致。
        if !dir.is_empty() {
            return Ok(Target {
                file: dir,
                args: String::new(),
                dir: String::new(),
                elevated: false,
            });
        }
        return Err(i18n::pick("这一格还没有路径", "This item has no path").to_string());
    }
    if crate::store::is_shell_target(&item.path) {
        // 网址、shell: URI 与 ::{CLSID} 命名空间原样交给 shell，不当文件路径拼接。
        return Ok(Target {
            file: item.path.clone(),
            args: item.args.clone(),
            dir,
            elevated: false,
        });
    }
    let file = store
        .resolve_launch(&item.path)
        .to_string_lossy()
        .into_owned();
    let elevated = item.run_as_admin;
    if !is_shortcut(&file) {
        return Ok(Target {
            file,
            args: item.args.clone(),
            dir,
            elevated,
        });
    }
    match platform::resolve_shortcut(&file) {
        Ok(shortcut) => Ok(Target {
            file: shortcut.target,
            // 快捷方式自己的参数在前，条目补的参数在后。
            args: join_args(&shortcut.args, &item.args),
            dir: if dir.is_empty() { shortcut.dir } else { dir },
            elevated,
        }),
        Err(_) => Ok(Target {
            file,
            args: String::new(),
            dir,
            elevated,
        }),
    }
}

/// 按条目启动；`Err` 里是给状态栏的一句话。
pub fn start(store: &Store, item: &AppItem) -> Result<(), String> {
    let target = plan(store, item)?;
    platform::shell_execute(&target.file, &target.args, &target.dir, target.elevated)
}

/// 直接启动一条路径（文件夹面板里的子项）：路径已解析好。
pub fn start_path(path: &str, args: &str, dir: &str) -> Result<(), String> {
    platform::shell_execute(path, args, dir, false)
}

/// `.lnk` 是 Windows 的快捷方式；扩展名大小写不敏感。
pub fn is_shortcut(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

/// 工作目录：存盘形式按基准目录解析。
fn working_dir(store: &Store, stored: &str) -> String {
    if stored.trim().is_empty() {
        return String::new();
    }
    store.resolve(stored).to_string_lossy().into_owned()
}

/// 两段参数拼一段：空的不留空格。
fn join_args(first: &str, second: &str) -> String {
    match (first.trim(), second.trim()) {
        ("", "") => String::new(),
        ("", other) => other.to_string(),
        (head, "") => head.to_string(),
        (head, tail) => format!("{head} {tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn store() -> Store {
        let mut store = Store::empty(Path::new("C:\\base"));
        store.settings.absolute_paths = false;
        store
    }

    #[test]
    fn shortcuts_are_recognised_by_extension() {
        assert!(is_shortcut("C:\\a\\b.lnk"));
        assert!(is_shortcut("C:\\a\\b.LNK"));
        assert!(!is_shortcut("C:\\a\\b.exe"));
        assert!(!is_shortcut("C:\\a\\lnk"));
        assert!(!is_shortcut(""));
    }

    #[test]
    fn an_item_without_a_path_cannot_start() {
        let item = AppItem::default();
        assert_eq!(plan(&store(), &item).unwrap_err(), "这一格还没有路径");
    }

    #[test]
    fn arguments_and_working_dir_travel_with_the_item() {
        let store = store();
        let item = AppItem {
            name: String::from("记事本"),
            path: String::from("C:\\Windows\\notepad.exe"),
            args: String::from("%WINDIR%\\win.ini"),
            working_dir: String::from("docs"),
            ..AppItem::default()
        };
        let target = plan(&store, &item).expect("能算出来");
        assert_eq!(target.file, "C:\\Windows\\notepad.exe");
        assert_eq!(target.args, "%WINDIR%\\win.ini", "参数原样交给 shell");
        assert_eq!(
            target.dir,
            PathBuf::from("C:\\base").join("docs").to_string_lossy()
        );
        assert!(!target.elevated);
    }

    #[test]
    fn run_as_admin_asks_the_shell_for_runas() {
        let item = AppItem {
            path: String::from("C:\\Windows\\notepad.exe"),
            run_as_admin: true,
            ..AppItem::default()
        };
        assert!(plan(&store(), &item).expect("能算出来").elevated);
    }

    #[test]
    fn urls_and_shell_namespaces_go_to_the_shell_as_written() {
        let store = store();
        for path in [
            "https://example.com/a?b=1",
            "shell:AppsFolder\\Some.App_123!App",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        ] {
            let item = AppItem {
                path: String::from(path),
                ..AppItem::default()
            };
            let target = plan(&store, &item).expect("能算出来");
            assert_eq!(target.file, path, "shell 目标不按基准目录拼接");
            assert!(!target.elevated);
        }
    }

    #[test]
    fn a_folder_item_without_path_opens_its_working_dir() {
        let item = AppItem {
            working_dir: String::from("docs"),
            ..AppItem::default()
        };
        let target = plan(&store(), &item).expect("能算出来");
        assert_eq!(
            target.file,
            PathBuf::from("C:\\base").join("docs").to_string_lossy()
        );
    }

    #[test]
    fn args_join_without_extra_spaces() {
        assert_eq!(join_args("", ""), "");
        assert_eq!(join_args("--a", ""), "--a");
        assert_eq!(join_args("", "--b"), "--b");
        assert_eq!(join_args("--a", "--b"), "--a --b");
    }
}
