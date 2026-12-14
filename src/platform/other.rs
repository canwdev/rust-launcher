//! 非 Windows 的桩：能编译、能跑测试，图标与启动都只能报「不支持」。

/// 线程用不到的 COM 初始化：桩里什么都不做。
pub fn init_worker_thread() {}

/// 抽图标：桩里没有图标。
pub fn icon_rgba(_path: &str, _px: u32, _index: i32) -> Option<(u32, u32, Vec<u8>)> {
    None
}

/// ShellExecuteExW 的替代：非 Windows 不启动程序。
pub fn shell_execute(_file: &str, _args: &str, _dir: &str, _elevated: bool) -> Result<(), String> {
    Err(String::from("这个平台还不能启动程序"))
}

/// `.lnk` 是 Windows 的格式，别处没有。
pub fn resolve_shortcut(_path: &str) -> Result<Shortcut, String> {
    Err(String::from("只有 Windows 才有 .lnk 快捷方式"))
}

/// 快捷方式解析出来的三样东西。
pub struct Shortcut {
    pub target: String,
    pub args: String,
    pub dir: String,
}

/// 打开所在文件夹：非 Windows 不支持。
pub fn open_containing(_path: &str, _owner: isize) -> Result<(), String> {
    Err(String::from("只有 Windows 支持打开所在文件夹"))
}

/// 显示文件/文件夹属性页。
pub fn show_properties(_path: &str, _owner: isize) -> Result<(), String> {
    Err(String::from("只有 Windows 支持属性"))
}

/// 弹出系统自带右键菜单。
pub fn show_system_menu(_path: &str, _owner: isize) -> Result<(), String> {
    Err(String::from("只有 Windows 支持系统右键菜单"))
}
