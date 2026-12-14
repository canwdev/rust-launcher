//! 平台层：Win32 全在 [`windows`](self) 里，别的平台走桩。
//!
//! 平台层只做三件事：抽图标、解析 `.lnk`、启动程序。界面、数据与几何都不在这里。

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(not(windows))]
mod other;
#[cfg(not(windows))]
pub use self::other::*;
