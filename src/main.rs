//! Rust Launcher：Windows 桌面启动器。
//!
//! 界面用 CPUI（立即模式、CPU 光栅化）：`ui()` 是状态的函数，每次输入重跑；
//! 几何、命中与缓存照 mygo 1.0 的规矩自己算，不从控件反读。

mod app;
mod grid;
mod icons;
mod launch;
mod platform;
mod store;

use app::Launcher;

fn main() -> Result<(), cpui::Error> {
    let options = cpui::Options::new("Rust Launcher")
        .size(920.0, 640.0)
        .min_size(640.0, 420.0);
    // `--demo`：用演示数据开窗，不读真实数据文件（截图与手工验证用）。
    if std::env::args().any(|arg| arg == "--demo") {
        return cpui::run(options, Launcher::demo());
    }
    cpui::run(options, Launcher::open())
}
