//! 桌面集成：单实例、全局快捷键、托盘，以及桌面集成用到的图标/窗口选项。
//!
//! 无头测试用 [`DesktopState::headless`]，不碰系统托盘与热键。

use std::path::PathBuf;

use cpui::{Bitmap, Options, Shortcut, Waker};
use cpui_desktop::{
    Event as ShortcutEvent, GlobalShortcuts, SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu,
};

use crate::prefs::Prefs;

/// 应用 id：单实例、热键与托盘共用同一个名字。
pub const APP_ID: &str = "dev.rust-launcher.app";
/// 全局唤出/收起快捷键。
pub const HOTKEY: &str = "mod-shift-space";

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
    tray: Option<Tray>,
    tray_tried: bool,
}

impl DesktopState {
    pub fn new(
        instance: Option<SingleInstance>,
        shortcuts: Option<GlobalShortcuts>,
    ) -> DesktopState {
        DesktopState {
            instance,
            shortcuts,
            tray: None,
            tray_tried: false,
        }
    }

    /// 测试与 `--demo` 用：不连接托盘、热键和单实例。
    pub fn headless() -> DesktopState {
        DesktopState {
            instance: None,
            shortcuts: None,
            tray: None,
            tray_tried: true,
        }
    }

    pub fn can_background(&self) -> bool {
        self.tray.is_some() || self.shortcuts.is_some()
    }

    /// 注册唤醒器、收集第二实例参数 / 托盘事件 / 热键，并在首次调用时创建托盘。
    pub fn poll(&mut self, waker: Waker) -> DesktopEvents {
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

        if !self.tray_tried {
            self.tray_tried = true;
            if let Ok(tray) = Tray::new(APP_ID, &app_icon()) {
                tray.wake_with(waker);
                tray.set_tooltip("Rust Launcher");
                tray.set_menu(
                    &TrayMenu::new()
                        .item(TrayItem::new("open", "打开"))
                        .separator()
                        .item(TrayItem::new("quit", "退出")),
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

/// 主窗口选项：套用记住的位置/大小/最大化与主题，并用内置图标。
pub fn window_options(prefs: &Prefs) -> Options {
    let mut options = Options::new("Rust Launcher")
        .size(prefs.window.width, prefs.window.height)
        .min_size(crate::prefs::MIN_W, crate::prefs::MIN_H)
        .app_id(APP_ID)
        .appearance(prefs.theme.appearance())
        .icon(app_icon());
    if let (Some(x), Some(y)) = (prefs.window.x, prefs.window.y) {
        options = options.position(x, y);
    } else {
        options = options.centered();
    }
    if prefs.window.maximized {
        options = options.maximized(true);
    }
    options
}

pub fn parse_hotkey() -> Option<Shortcut> {
    Shortcut::parse(HOTKEY)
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

/// 创建热键对象并注册唤出键；失败（没有桌面会话或被别的程序占了）返回 `None`。
pub fn acquire_shortcuts() -> Option<GlobalShortcuts> {
    let shortcuts = GlobalShortcuts::new(APP_ID).ok()?;
    let summon = parse_hotkey()?;
    shortcuts
        .register(summon, "显示或隐藏 Rust Launcher")
        .ok()?;
    Some(shortcuts)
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
            ..Prefs::default()
        };
        let options = window_options(&prefs);
        assert_eq!(options.size, (1024.0, 700.0));
        assert_eq!(options.position, Some((40.0, 60.0)));
        assert!(options.maximized);
        assert!(options.icon.is_some());
        assert!(parse_hotkey().is_some());
    }
}
