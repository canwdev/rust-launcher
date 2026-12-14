//! 桌面集成：单实例、全局快捷键、托盘，以及桌面集成用到的图标/窗口选项。
//!
//! 无头测试用 [`DesktopState::headless`]，不碰系统托盘与热键。

use std::path::{Path, PathBuf};

use cpui::{Bitmap, Options, Shortcut, Waker};
use cpui_desktop::{
    Event as ShortcutEvent, GlobalShortcuts, SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu,
};

use crate::i18n;
use crate::platform;
use crate::prefs::{APP_TITLE, Prefs, WindowPosition};

/// 应用 id：单实例、热键与托盘共用同一个名字。
pub const APP_ID: &str = "dev.rust-launcher.app";

/// 一次 `update` 从系统收到的东西。
pub struct DesktopEvents {
    /// 每次第二实例转交来的参数（按启动分组）。
    pub activations: Vec<Vec<PathBuf>>,
    pub tray_events: Vec<TrayEvent>,
    pub hotkey_pressed: bool,
    /// 当前有没有托盘或快捷键可以在窗口关掉后把窗口叫回来。
    pub background_ready: bool,
}

pub struct DesktopState {
    instance: Option<SingleInstance>,
    shortcuts: Option<GlobalShortcuts>,
    /// 当前在系统里注册着的全局快捷键。
    registered: Option<Shortcut>,
    tray: Option<Tray>,
    tray_tried: bool,
    title: String,
    app_icon: Bitmap,
}

impl DesktopState {
    pub fn new(
        instance: Option<SingleInstance>,
        shortcuts: Option<GlobalShortcuts>,
    ) -> DesktopState {
        DesktopState {
            instance,
            shortcuts,
            registered: None,
            tray: None,
            tray_tried: false,
            title: String::from(APP_TITLE),
            app_icon: app_icon(),
        }
    }

    /// 测试与 `--demo` 用：不连接托盘、热键和单实例。
    pub fn headless() -> DesktopState {
        DesktopState {
            instance: None,
            shortcuts: None,
            registered: None,
            tray: None,
            tray_tried: true,
            title: String::from(APP_TITLE),
            app_icon: app_icon(),
        }
    }

    pub fn can_background(&self) -> bool {
        self.tray.is_some() || self.registered.is_some()
    }

    /// 换一个全局快捷键：空会清掉；新键被系统拒绝时把旧的装回去。
    pub fn set_shortcut(&mut self, shortcut: Option<Shortcut>) -> Result<(), String> {
        if self.registered == shortcut {
            return Ok(());
        }
        let old = self.registered;
        let Some(api) = &self.shortcuts else {
            self.registered = shortcut;
            return Ok(());
        };
        if let Some(old) = old {
            api.unregister(old);
        }
        if let Some(new) = shortcut
            && let Err(error) =
                api.register(new, i18n::pick("显示或隐藏启动器", "Show or hide launcher"))
        {
            if let Some(old) = old
                && api
                    .register(old, i18n::pick("显示或隐藏启动器", "Show or hide launcher"))
                    .is_ok()
            {
                self.registered = Some(old);
            }
            return Err(error.to_string());
        }
        self.registered = shortcut;
        Ok(())
    }

    /// 更换程序图标（窗口与托盘）：用户选了图标时用那张图，空则回到内置图标。
    pub fn set_app_icon(&mut self, icon: Bitmap) {
        self.app_icon = icon;
        if let Some(tray) = &self.tray {
            tray.set_icon(&self.app_icon);
        }
    }

    /// 更新托盘提示的窗口标题。
    pub fn set_title(&mut self, title: &str) {
        if self.title == title {
            return;
        }
        self.title = title.to_string();
        if let Some(tray) = &self.tray {
            tray.set_tooltip(&self.title);
        }
    }

    /// 注册唤醒器、收集第二实例参数 / 托盘事件 / 热键；`want_tray` 为真时维持托盘图标，
    /// 关掉「关闭后在托盘运行」时撤掉它。
    pub fn poll(&mut self, waker: Waker, want_tray: bool) -> DesktopEvents {
        let mut activations = Vec::new();
        if let Some(instance) = &self.instance {
            instance.wake_with(waker.clone());
            for activation in instance.activations() {
                let cwd = activation.cwd();
                let paths: Vec<PathBuf> = activation
                    .args()
                    .iter()
                    .map(|arg| {
                        let path = PathBuf::from(arg);
                        if path.is_absolute() {
                            path
                        } else {
                            cwd.join(path)
                        }
                    })
                    .collect();
                activations.push(paths);
            }
        }

        let mut hotkey_pressed = false;
        if let Some(shortcuts) = &self.shortcuts {
            shortcuts.wake_with(waker.clone());
            for event in shortcuts.events() {
                if matches!(event, ShortcutEvent::Pressed(_)) {
                    hotkey_pressed = true;
                }
            }
        }

        if !want_tray && self.tray.is_some() {
            self.tray = None;
            self.tray_tried = false;
        }
        if want_tray && !self.tray_tried {
            self.tray_tried = true;
            if let Ok(tray) = Tray::new(APP_ID, &self.app_icon) {
                tray.wake_with(waker);
                tray.set_tooltip(&self.title);
                tray.set_menu(
                    &TrayMenu::new()
                        .item(TrayItem::new("open", i18n::pick("打开", "Open")))
                        .separator()
                        .item(TrayItem::new("quit", i18n::pick("退出", "Exit"))),
                );
                self.tray = Some(tray);
            }
        }
        let mut tray_events = Vec::new();
        if let Some(tray) = &self.tray {
            tray_events.extend(tray.events());
        }

        DesktopEvents {
            activations,
            tray_events,
            hotkey_pressed,
            background_ready: self.can_background(),
        }
    }
}

/// 单实例按安装目录划分：同一目录只跑一个，不同目录可同时运行（参考 Mygo Launcher）。
pub fn instance_id() -> String {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .and_then(|dir| std::fs::canonicalize(&dir).ok().or(Some(dir)))
        .unwrap_or_else(|| PathBuf::from("."));
    let mut text = dir.to_string_lossy().replace('/', "\\");
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        text = rest.to_string();
    }
    if text.len() > 3 {
        text = text.trim_end_matches('\\').to_string();
    }
    let text = text.to_ascii_lowercase();
    format!("{}.{}", APP_ID, crate::updater::sha256_hex(text.as_bytes()))
}

/// 主窗口选项：自绘窗口（无系统标题栏），套用记住的位置/大小/最大化、主题与标题。
pub fn window_options(prefs: &Prefs, base: &Path) -> Options {
    let (width, height) = (prefs.window.width, prefs.window.height);
    let mut options = Options::new(prefs.window_title())
        .size(width, height)
        .min_size(crate::prefs::MIN_W, crate::prefs::MIN_H)
        .app_id(APP_ID)
        .appearance(prefs.theme.appearance())
        .decorations(false)
        .skip_taskbar(prefs.tray_only)
        .icon(app_icon_for(prefs, base));
    let placed = match prefs.window_position {
        WindowPosition::Last => prefs.window.x.zip(prefs.window.y),
        WindowPosition::Center => platform::place_window(width, height, false),
        WindowPosition::Cursor => platform::place_window(width, height, true),
    };
    if let Some((x, y)) = placed {
        options = options.position(x, y);
    } else {
        options = options.centered();
    }
    if prefs.window.maximized {
        options = options.maximized(true);
    }
    options
}

pub fn parse_shortcut(text: &str) -> Option<Shortcut> {
    Shortcut::parse(text)
}

/// 程序图标：用户选的 PNG（custom-icons 下的相对路径或绝对路径），否则内置图标。
pub fn app_icon_for(prefs: &Prefs, base: &Path) -> Bitmap {
    if !prefs.app_icon.trim().is_empty() {
        let path = resolve_pref_path(base, &prefs.app_icon);
        if let Ok(data) = std::fs::read(path)
            && let Ok(bitmap) = Bitmap::from_png(&data)
        {
            return bitmap;
        }
    }
    app_icon()
}

/// 偏好里保存的相对路径（形如 `./rust-launcher-data/custom-icons/x.png`）解析成磁盘路径。
pub fn resolve_pref_path(base: &Path, stored: &str) -> PathBuf {
    let trimmed = stored.trim();
    let rel = trimmed.strip_prefix("./").unwrap_or(trimmed);
    let path = Path::new(rel);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// 内置应用图标：圆角方块里四格，和启动器的网格对应。
pub fn app_icon() -> Bitmap {
    draw_icon(64)
}

fn draw_icon(size: u32) -> Bitmap {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let radius = s * 0.22;
    let dot = s * 0.24;
    let gap = s * 0.06;
    let origin = (s - (dot * 2.0 + gap)) / 2.0;
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let corner = |dx: f32, dy: f32| (dx * dx + dy * dy).sqrt();
            let inside = if px < radius + 1.0 && py < radius + 1.0 {
                corner(radius + 1.0 - px, radius + 1.0 - py) <= radius
            } else if px > s - radius - 1.0 && py < radius + 1.0 {
                corner(px - (s - radius - 1.0), radius + 1.0 - py) <= radius
            } else if px < radius + 1.0 && py > s - radius - 1.0 {
                corner(radius + 1.0 - px, py - (s - radius - 1.0)) <= radius
            } else if px > s - radius - 1.0 && py > s - radius - 1.0 {
                corner(px - (s - radius - 1.0), py - (s - radius - 1.0)) <= radius
            } else {
                true
            };
            let at = ((y * size + x) * 4) as usize;
            if !inside {
                continue;
            }
            let cell = |v: f32| v >= origin && v <= origin + dot * 2.0 + gap;
            let grid = cell(px) && cell(py);
            let in_dot = |v: f32, start: f32| {
                let local = v - start;
                local >= 0.0 && local <= dot
            };
            let start = |v: f32| {
                if v < origin + dot + gap / 2.0 {
                    origin
                } else {
                    origin + dot + gap
                }
            };
            let white = grid && in_dot(px, start(px)) && in_dot(py, start(py));
            let (r, g, b) = if white {
                (255, 255, 255)
            } else {
                (37, 99, 235)
            };
            rgba[at] = r;
            rgba[at + 1] = g;
            rgba[at + 2] = b;
            rgba[at + 3] = 255;
        }
    }
    Bitmap::from_rgba(size, size, rgba).expect("内置图标尺寸正确")
}

/// 创建全局快捷键对象；具体注册由设置决定（默认不设置）。
pub fn acquire_shortcuts() -> Option<GlobalShortcuts> {
    GlobalShortcuts::new(APP_ID).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::{ThemePref, WindowState};

    #[test]
    fn app_icon_is_a_square_bitmap() {
        assert_eq!(app_icon().size(), (64, 64));
    }

    #[test]
    fn window_options_follow_prefs() {
        let prefs = Prefs {
            window: WindowState {
                x: Some(40.0),
                y: Some(60.0),
                width: 1024.0,
                height: 700.0,
                maximized: true,
            },
            theme: ThemePref::Dark,
            title: String::from("My Launcher"),
            tray_only: true,
            ..Prefs::default()
        };
        let options = window_options(&prefs, Path::new("."));
        assert_eq!(options.size, (1024.0, 700.0));
        assert_eq!(options.position, Some((40.0, 60.0)));
        assert_eq!(options.title, "My Launcher");
        assert!(options.maximized);
        assert!(!options.decorations, "窗口自绘，不用系统标题栏");
        assert!(options.skip_taskbar, "不在任务栏显示交给窗口创建选项");
        assert!(options.icon.is_some());
        assert!(parse_shortcut("ctrl-alt-space").is_some());
    }
}
