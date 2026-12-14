#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Rust Launcher：Windows 桌面启动器。
//!
//! 界面用 CPUI（立即模式、CPU 光栅化）：`ui()` 是状态的函数，每次输入重跑；
//! 几何、命中与缓存照 mygo 1.0 的规矩自己算，不从控件反读。

mod app;
mod claunch;
mod desktop;
mod grid;
mod i18n;
mod icons;
mod launch;
mod platform;
mod prefs;
mod store;
mod updater;

use app::Launcher;

fn main() -> Result<(), cpui::Error> {
    i18n::init();
    let base = store::data_base();
    let prefs = prefs::Prefs::load(&base);
    i18n::set(prefs.language.resolve());
    // 单实例要最先占住名字：被拒绝的那次启动不该留下窗口或托盘。
    let instance_id = desktop::instance_id();
    let instance = match cpui_desktop::SingleInstance::acquire(&instance_id) {
        Ok(cpui_desktop::Acquired::Held(instance)) => Some(instance),
        Ok(cpui_desktop::Acquired::Forwarded) => return Ok(()),
        Err(error) => {
            eprintln!("rust-launcher: 单实例检查失败：{error}");
            None
        }
    };
    let shortcuts = desktop::acquire_shortcuts();
    let mut options = desktop::window_options(&prefs, &base);
    // 开机自启动的条目带 `--background`：先在后台藏着，等托盘或快捷键唤出。
    let background = std::env::args().any(|arg| arg == "--background");
    if background {
        options = options.visible(false);
    }
    // `--demo`：用演示数据开窗，不读真实数据文件（截图与手工验证用）。
    let demo = std::env::args().any(|arg| arg == "--demo");
    let mut launcher = if demo {
        Launcher::demo()
    } else {
        Launcher::open_with(prefs.clone())
    };
    launcher.attach_desktop(prefs, desktop::DesktopState::new(instance, shortcuts));
    cpui::run(options, launcher)
}
