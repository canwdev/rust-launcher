//! Win32：图标提取、`.lnk` 解析、`ShellExecuteEx` 启动。
//!
//! 只有 M1 需要的这几样；托盘、单实例、全局快捷键属 M4（`cpui-desktop`）。

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, GetLastError, HWND, LPARAM, POINT, RECT,
};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW, HBITMAP, HDC,
    HMONITOR, MONITORINFO, ReleaseDC,
};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    CMF_NORMAL, CMINVOKECOMMANDINFO, ExtractIconExW, ILFree, PickIconDlg, SEE_MASK_INVOKEIDLIST,
    SEE_MASK_NOCLOSEPROCESS, SHBindToParent, SHDefExtractIconW, SHELLEXECUTEINFOW, SHFILEINFOW,
    SHGFI_ICON, SHGFI_LARGEICON, SHGFI_PIDL, SHGetFileInfoW, SHParseDisplayName, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DestroyIcon, DestroyMenu, DestroyWindow,
    EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetCursorPos, GetIconInfo, GetMenuItemCount, GetWindow,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HICON,
    ICON_BIG, ICON_SMALL, ICONINFO, IsWindowVisible, PostMessageW, SW_HIDE, SW_SHOWNA,
    SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL, WM_SETICON, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    WS_MAXIMIZEBOX, WS_POPUP,
};
use windows_sys::core::{BOOL, GUID};

use crate::i18n;

/// 图标里最长的一边；超过这个尺寸的按不认识的图标处理，别为一张怪图分配几百 MB。
const MAX_ICON_SIDE: i32 = 1024;
/// 快捷方式里读字符串用的缓冲区长度（字符）。
const LINK_BUF: usize = 1024;

/// 后台线程先用 STA 把 COM 叫起来：shell 的图标与快捷方式对象都按这个模型写。
/// 已经初始化过（S_FALSE）或别的模型先占了（MTA）都不影响抽图标，忽略结果。
pub fn init_worker_thread() {
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    }
}

/// 抽出 `path` 里第 `index` 个图标，返回 `(宽, 高, RGBA)`。
///
/// 程序/库与 `.ico` 按资源序号直接拆（想抽多大就抽多大）；快捷方式、文件夹、Shell 命名空间和
/// 普通文件交给 Shell 画它自己的图标（带快捷方式角标、命名空间图标等）。调用时自己初始化 COM，
/// 后台线程和界面线程都能用。
pub fn icon_rgba(path: &str, px: u32, index: i32) -> Option<(u32, u32, Vec<u8>)> {
    let _com = co_init();
    let trimmed = path.trim();
    let lower = trimmed.to_ascii_lowercase();
    let namespace = trimmed.starts_with("::") || lower.starts_with("shell:");
    let ext = Path::new(trimmed)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let resource = matches!(
        ext.as_str(),
        "ico" | "exe" | "dll" | "ocx" | "cpl" | "scr" | "icl" | "mun"
    ) || index != 0;
    let file = wide(trimmed);
    if !namespace && resource {
        let mut large: HICON = null_mut();
        let mut small: HICON = null_mut();
        let size = px | (16 << 16);
        let hr =
            unsafe { SHDefExtractIconW(file.as_ptr(), index, 0, &mut large, &mut small, size) };
        destroy(small);
        if hr < 0 || large.is_null() {
            let count = unsafe { ExtractIconExW(file.as_ptr(), index, &mut large, &mut small, 1) };
            destroy(small);
            if count != 0 && !large.is_null() {
                let pixels = hicon_rgba(large);
                destroy(large);
                if pixels.is_some() {
                    return pixels;
                }
            }
        } else {
            let pixels = hicon_rgba(large);
            destroy(large);
            if pixels.is_some() {
                return pixels;
            }
        }
    }
    shell_icon_rgba(&file)
}

/// 当前所有显示器里最高的缩放倍数对应的图标像素：64 逻辑像素在高 DPI 下也够清晰。
pub fn icon_pixels(dip: f32) -> u32 {
    let mut scale = 1.0f32;
    for screen in monitor_screens() {
        scale = scale.max(screen.scale);
    }
    ((dip * scale).ceil() as u32).clamp(32, 512)
}

/// 系统命名空间（回收站、此电脑、`shell:` 别名）和 .url 没有文件资源可拆，
/// 让 shell 按解析名给出它自己的图标。
fn shell_icon_rgba(file: &[u16]) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        // 先按解析名拿 PIDL，再交给 SHGetFileInfoW，shell 命名空间也能取到图标。
        let mut pidl: *mut ITEMIDLIST = null_mut();
        let mut attrs: u32 = 0;
        if SHParseDisplayName(file.as_ptr(), null_mut(), &mut pidl, 0, &mut attrs) >= 0
            && !pidl.is_null()
        {
            let mut info = std::mem::zeroed::<SHFILEINFOW>();
            let got = SHGetFileInfoW(
                pidl as *const u16,
                0,
                &mut info,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_PIDL | SHGFI_ICON | SHGFI_LARGEICON,
            );
            ILFree(pidl);
            if got != 0 && !info.hIcon.is_null() {
                let pixels = hicon_rgba(info.hIcon);
                destroy(info.hIcon);
                if pixels.is_some() {
                    return pixels;
                }
            }
        }
        let mut info = std::mem::zeroed::<SHFILEINFOW>();
        let got = SHGetFileInfoW(
            file.as_ptr(),
            0,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if got != 0 && !info.hIcon.is_null() {
            let pixels = hicon_rgba(info.hIcon);
            destroy(info.hIcon);
            return pixels;
        }
    }
    None
}

/// 把 HICON 画成 RGBA：32 位图标的 alpha 在颜色位图的第四个字节，老图标在掩码里。
fn hicon_rgba(icon: HICON) -> Option<(u32, u32, Vec<u8>)> {
    let mut info = unsafe { std::mem::zeroed::<ICONINFO>() };
    if unsafe { GetIconInfo(icon, &mut info) } == 0 {
        return None;
    }
    // 两张位图都要还回去，否则每抽一个图标漏两份 GDI 对象。
    let _color = OwnedBitmap(info.hbmColor);
    let _mask = OwnedBitmap(info.hbmMask);

    let mono = info.hbmColor.is_null();
    let bitmap = if mono { info.hbmMask } else { info.hbmColor };
    let mut bm = unsafe { std::mem::zeroed::<BITMAP>() };
    let got = unsafe {
        GetObjectW(
            bitmap,
            size_of::<BITMAP>() as i32,
            (&raw mut bm).cast::<c_void>(),
        )
    };
    if got == 0 {
        return None;
    }
    let (w, mut h) = (bm.bmWidth, bm.bmHeight);
    if mono {
        h /= 2; // 单色图标的高是 AND 与 XOR 两份掩码合起来的
    }
    if w <= 0 || h <= 0 || w > MAX_ICON_SIDE || h > MAX_ICON_SIDE {
        return None;
    }

    let dc = unsafe { GetDC(null_mut()) };
    let _dc = OwnedDc(dc);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    if !mono {
        let mut header = dib_header(w, h, 32);
        let lines = unsafe {
            GetDIBits(
                dc,
                info.hbmColor,
                0,
                h as u32,
                pixels.as_mut_ptr().cast::<c_void>(),
                &raw mut header,
                DIB_RGB_COLORS,
            )
        };
        if lines == 0 {
            return None;
        }
    }

    let opaque = pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0);
    if (mono || !opaque) && !info.hbmMask.is_null() {
        let row = ((w + 31) / 32 * 4) as usize;
        let mut mask = vec![0u8; row * h as usize];
        let mut header = dib_header(w, h, 1);
        unsafe {
            GetDIBits(
                dc,
                info.hbmMask,
                0,
                h as u32,
                mask.as_mut_ptr().cast::<c_void>(),
                &raw mut header,
                DIB_RGB_COLORS,
            );
        }
        for y in 0..h as usize {
            for x in 0..w as usize {
                let bit = (mask[y * row + x / 8] >> (7 - (x % 8))) & 1;
                let at = (y * w as usize + x) * 4;
                if bit == 0 {
                    pixels[at + 3] = 255;
                    if mono {
                        pixels[at] = 255;
                        pixels[at + 1] = 255;
                        pixels[at + 2] = 255;
                    }
                } else {
                    pixels[at + 3] = 0;
                    if mono {
                        pixels[at] = 0;
                        pixels[at + 1] = 0;
                        pixels[at + 2] = 0;
                    }
                }
            }
        }
    }

    // DIB 是 BGRA，CPUI 的 Bitmap 要 RGBA（都不预乘）。
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((w as u32, h as u32, pixels))
}

/// 用 `ShellExecuteExW` 启动一个文件。
///
/// `elevated` 为真时固定用 `runas`（系统弹 UAC）；否则用 `open`，让系统按文件类型决定怎么开。
pub fn shell_execute(file: &str, args: &str, dir: &str, elevated: bool) -> Result<(), String> {
    // `shell:AppsFolder\包!App` 是打包应用：open 动词到不了，用激活管理器按 AUMID 启动。
    let lower = file.to_ascii_lowercase();
    if !elevated
        && let Some(aumid) = lower
            .strip_prefix("shell:appsfolder\\")
            .map(|_| &file["shell:AppsFolder\\".len()..])
        && activate_packaged_app(aumid).is_ok()
    {
        return Ok(());
    }
    let verb = wide(if elevated { "runas" } else { "open" });
    let file = wide(file);
    let params = (!args.is_empty()).then(|| wide(args));
    let dir = (!dir.is_empty()).then(|| wide(dir));
    let mut info = unsafe { std::mem::zeroed::<SHELLEXECUTEINFOW>() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ref().map_or(null(), |w| w.as_ptr());
    info.lpDirectory = dir.as_ref().map_or(null(), |w| w.as_ptr());
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&raw mut info) } == 0 {
        return Err(describe(unsafe { GetLastError() }));
    }
    // M1 不跟踪运行时长，进程句柄拿到就还回去，免得每个条目漏一个句柄。
    if !info.hProcess.is_null() {
        unsafe { CloseHandle(info.hProcess) };
    }
    Ok(())
}

fn activate_packaged_app(aumid: &str) -> Result<(), String> {
    let own_com = co_init();
    let mut raw: *mut c_void = null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_APP_ACTIVATION_MANAGER,
            null_mut(),
            CLSCTX_LOCAL_SERVER,
            &IID_IAPP_ACTIVATION_MANAGER,
            &mut raw,
        )
    };
    let result = if hr < 0 || raw.is_null() {
        Err(i18n::choose(
            format!("建不出应用激活管理器（0x{:08x}）", hr as u32),
            format!("Cannot create app activation manager (0x{:08x})", hr as u32),
        ))
    } else {
        let manager = ActivationManager(raw.cast());
        let app = wide(aumid);
        let mut pid: u32 = 0;
        let hr = unsafe {
            (manager.vtbl().activate_application)(manager.0, app.as_ptr(), null(), 0, &mut pid)
        };
        if hr < 0 {
            Err(i18n::choose(
                format!("启动打包应用失败（0x{:08x}）", hr as u32),
                format!("Failed to activate packaged app (0x{:08x})", hr as u32),
            ))
        } else {
            Ok(())
        }
    };
    drop(own_com);
    result
}

/// 打开文件所在文件夹；文件夹本身则直接打开。
pub fn open_containing(path: &str, _owner: isize) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(i18n::pick("没有路径", "No path").to_string());
    }
    let probe = Path::new(trimmed);
    if probe.is_dir() {
        return shell_execute(trimmed, "", "", false);
    }
    let explorer = std::env::var("SystemRoot")
        .map(|root| format!("{root}\\explorer.exe"))
        .unwrap_or_else(|_| String::from("explorer.exe"));
    let args = format!("/select,\"{trimmed}\"");
    shell_execute(&explorer, &args, "", false)
}

/// 显示 shell 属性页（不等待窗口关闭，由系统自己管）。
pub fn show_properties(path: &str, owner: isize) -> Result<(), String> {
    let verb = wide("properties");
    let file = wide(path);
    let mut info = unsafe { std::mem::zeroed::<SHELLEXECUTEINFOW>() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST;
    info.hwnd = owner as HWND;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&raw mut info) } == 0 {
        return Err(describe(unsafe { GetLastError() }));
    }
    Ok(())
}

// 系统右键菜单：自己建隐藏窗口、在后台线程弹出原生菜单，不阻塞界面帧。
pub fn show_system_menu(path: &str, _owner: isize) -> Result<(), String> {
    let path = path.to_string();
    let spawned = std::thread::Builder::new()
        .name(String::from("shell-menu"))
        .spawn(move || {
            let own_com = co_init();
            let _ = run_system_menu(&path);
            drop(own_com);
        });
    spawned.map(|_| ()).map_err(|e| {
        i18n::choose(
            format!("起不了菜单线程：{e}"),
            format!("Cannot start menu thread: {e}"),
        )
    })
}

fn run_system_menu(path: &str) -> Result<(), String> {
    let (hmenu, menu) = build_shell_menu(path)?;
    unsafe {
        let class = wide("STATIC");
        let title = wide("");
        let hmodule = GetModuleHandleW(null());
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hmodule,
            null(),
        );
        if hwnd.is_null() {
            destroy_menu(hmenu);
            return Err(i18n::pick(
                "建不出系统菜单的宿主窗口",
                "Cannot create system menu window",
            )
            .to_string());
        }
        SetForegroundWindow(hwnd);
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        let cmd = TrackPopupMenuEx(
            hmenu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        if cmd != 0 {
            let mut info = CMINVOKECOMMANDINFO {
                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                // CMIC_MASK_ASYNC_OK：让 shell 命令异步执行，别等它退出。
                fMask: 0x0000_0004,
                hwnd,
                lpVerb: (cmd - 1) as usize as *const u8,
                lpParameters: null(),
                lpDirectory: null(),
                nShow: SW_SHOWNORMAL,
                dwHotKey: 0,
                hIcon: null_mut(),
            };
            let hr = (menu.vtbl().invoke_command)(menu.0, &mut info);
            if hr < 0 {
                DestroyWindow(hwnd);
                destroy_menu(hmenu);
                return Err(i18n::choose(
                    format!("系统菜单命令执行失败（0x{:08x}）", hr as u32),
                    format!("System menu command failed (0x{:08x})", hr as u32),
                ));
            }
        }
        DestroyWindow(hwnd);
        destroy_menu(hmenu);
    }
    Ok(())
}

fn destroy_menu(menu: windows_sys::Win32::UI::WindowsAndMessaging::HMENU) {
    if !menu.is_null() {
        unsafe { DestroyMenu(menu) };
    }
}

/// 用 SHParseDisplayName → IShellFolder → IContextMenu 搭出资源管理器同款菜单。
fn build_shell_menu(
    path: &str,
) -> Result<
    (
        windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
        ContextMenu,
    ),
    String,
> {
    let name = wide(path);
    let mut pidl: *mut ITEMIDLIST = null_mut();
    let mut attrs: u32 = 0;
    let hr = unsafe { SHParseDisplayName(name.as_ptr(), null_mut(), &mut pidl, 0, &mut attrs) };
    if hr < 0 || pidl.is_null() {
        return Err(i18n::choose(
            format!("找不到这个 shell 对象（0x{:08x}）", hr as u32),
            format!("Cannot find shell object (0x{:08x})", hr as u32),
        ));
    }
    let _pidl = Pidl(pidl);
    let mut parent: *mut c_void = null_mut();
    let mut child: *mut ITEMIDLIST = null_mut();
    let hr = unsafe {
        SHBindToParent(
            pidl,
            &IID_ISHELL_FOLDER,
            &mut parent,
            &mut child as *mut *mut ITEMIDLIST,
        )
    };
    if hr < 0 || parent.is_null() {
        return Err(i18n::choose(
            format!("打不开所在 shell 文件夹（0x{:08x}）", hr as u32),
            format!("Cannot open shell folder (0x{:08x})", hr as u32),
        ));
    }
    let folder = ShellFolder(parent.cast());
    let item = [child as *const c_void];
    let mut ctx: *mut c_void = null_mut();
    let hr = unsafe {
        (folder.vtbl().get_ui_object_of)(
            folder.0,
            null_mut(),
            1,
            item.as_ptr(),
            &IID_ICONTEXT_MENU,
            null_mut(),
            &mut ctx,
        )
    };
    if hr < 0 || ctx.is_null() {
        return Err(i18n::choose(
            format!("取不到系统右键菜单（0x{:08x}）", hr as u32),
            format!("Cannot get system context menu (0x{:08x})", hr as u32),
        ));
    }
    let menu = ContextMenu(ctx.cast());
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return Err(i18n::pick("建不出系统菜单", "Cannot create system menu").to_string());
    }
    let hr = unsafe { (menu.vtbl().query_context_menu)(menu.0, hmenu, 0, 1, 0x7FFF, CMF_NORMAL) };
    if hr < 0 {
        destroy_menu(hmenu);
        return Err(i18n::choose(
            format!("填不出系统右键菜单（0x{:08x}）", hr as u32),
            format!("Cannot populate system context menu (0x{:08x})", hr as u32),
        ));
    }
    let count = unsafe { GetMenuItemCount(hmenu) };
    if count <= 0 {
        destroy_menu(hmenu);
        return Err(i18n::pick(
            "这个条目没有系统右键菜单",
            "No system context menu for this item",
        )
        .to_string());
    }
    Ok((hmenu, menu))
}

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(self.0) };
        }
    }
}

#[repr(C)]
struct ShellFolderVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // 3 ParseDisplayName … 9 GetAttributesOf
    unused_3_to_9: [*const c_void; 7],
    get_ui_object_of: unsafe extern "system" fn(
        *mut c_void,
        HWND,
        u32,
        *const *const c_void,
        *const GUID,
        *mut u32,
        *mut *mut c_void,
    ) -> i32,
}

#[repr(C)]
struct ShellFolder(*mut c_void);
impl ShellFolder {
    fn vtbl(&self) -> &ShellFolderVtbl {
        unsafe { &**self.0.cast::<*const ShellFolderVtbl>() }
    }
}
impl Drop for ShellFolder {
    fn drop(&mut self) {
        unsafe { (self.vtbl().release)(self.0) };
    }
}

#[repr(C)]
struct ContextMenuVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    query_context_menu: unsafe extern "system" fn(
        *mut c_void,
        windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
        u32,
        u32,
        u32,
        u32,
    ) -> i32,
    invoke_command: unsafe extern "system" fn(*mut c_void, *const CMINVOKECOMMANDINFO) -> i32,
}

#[repr(C)]
struct ContextMenu(*mut c_void);
impl ContextMenu {
    fn vtbl(&self) -> &ContextMenuVtbl {
        unsafe { &**self.0.cast::<*const ContextMenuVtbl>() }
    }
}
impl Drop for ContextMenu {
    fn drop(&mut self) {
        unsafe { (self.vtbl().release)(self.0) };
    }
}

#[repr(C)]
struct ActivationManagerVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    activate_application:
        unsafe extern "system" fn(*mut c_void, *const u16, *const u16, u32, *mut u32) -> i32,
}

#[repr(C)]
struct ActivationManager(*mut c_void);
impl ActivationManager {
    fn vtbl(&self) -> &ActivationManagerVtbl {
        unsafe { &**self.0.cast::<*const ActivationManagerVtbl>() }
    }
}
impl Drop for ActivationManager {
    fn drop(&mut self) {
        unsafe { (self.vtbl().release)(self.0) };
    }
}

/// `.lnk` 解析出来的目标。
pub struct Shortcut {
    pub target: String,
    pub args: String,
    pub dir: String,
}

/// 通过 `IShellLinkW` 读快捷方式的目标、参数与起始位置。
///
/// 直接 `ShellExecuteExW` 一个 `.lnk` 也能启动，但拿不到目标与参数，也就没法把条目自己的
/// 参数接在后面；所以按 mygo 的做法解析。
pub fn resolve_shortcut(path: &str) -> Result<Shortcut, String> {
    let own_com = co_init();
    let result = read_shortcut(path);
    drop(own_com);
    result
}

fn read_shortcut(path: &str) -> Result<Shortcut, String> {
    let mut raw: *mut c_void = null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut raw,
        )
    };
    if hr < 0 || raw.is_null() {
        return Err(i18n::choose(
            format!("建不出 ShellLink 对象（0x{:08x}）", hr as u32),
            format!("Cannot create ShellLink object (0x{:08x})", hr as u32),
        ));
    }
    let link = ShellLink(raw.cast());

    let mut persist: *mut c_void = null_mut();
    let hr = unsafe { (link.vtbl().query_interface)(raw, &IID_IPERSIST_FILE, &mut persist) };
    if hr < 0 || persist.is_null() {
        return Err(i18n::choose(
            format!("快捷方式不支持 IPersistFile（0x{:08x}）", hr as u32),
            format!(
                "Shortcut does not support IPersistFile (0x{:08x})",
                hr as u32
            ),
        ));
    }
    let persist = PersistFile(persist.cast());
    let file = wide(path);
    let hr = unsafe { (persist.vtbl().load)(persist.0, file.as_ptr(), STGM_READ) };
    if hr < 0 {
        return Err(i18n::choose(
            format!("快捷方式读不出来（0x{:08x}）", hr as u32),
            format!("Cannot read shortcut (0x{:08x})", hr as u32),
        ));
    }
    // 目标被挪过时让 shell 自己找一遍，不弹窗。
    unsafe { (link.vtbl().resolve)(raw, null_mut::<c_void>() as HWND, SLR_NO_UI) };

    let mut buf = [0u16; LINK_BUF];
    let target =
        unsafe { (link.vtbl().get_path)(raw, buf.as_mut_ptr(), LINK_BUF as u32, null_mut(), 0) };
    let target = if target < 0 {
        String::new()
    } else {
        taken(&buf)
    };
    if target.is_empty() {
        return Err(i18n::pick("快捷方式没有文件目标", "Shortcut has no file target").to_string());
    }

    let mut buf = [0u16; LINK_BUF];
    let args = unsafe { (link.vtbl().get_arguments)(raw, buf.as_mut_ptr(), LINK_BUF as u32) };
    let args = if args < 0 { String::new() } else { taken(&buf) };

    let mut buf = [0u16; LINK_BUF];
    let dir =
        unsafe { (link.vtbl().get_working_directory)(raw, buf.as_mut_ptr(), LINK_BUF as u32) };
    let dir = if dir < 0 { String::new() } else { taken(&buf) };

    Ok(Shortcut { target, args, dir })
}

/// `GetLastError` 的说法；启动失败时给用户看的那一句话。
fn describe(code: u32) -> String {
    match code {
        2 | 3 => i18n::pick("找不到这个文件", "File not found").to_string(),
        5 => i18n::pick("拒绝访问", "Access denied").to_string(),
        31 => i18n::pick("没有能打开它的程序", "No application can open it").to_string(),
        1223 => i18n::pick("已取消提权", "Elevation cancelled").to_string(),
        other => i18n::choose(
            format!("ShellExecuteExW 失败（错误码 {other}）"),
            format!("ShellExecuteExW failed (error {other})"),
        ),
    }
}

fn destroy(icon: HICON) {
    if !icon.is_null() {
        unsafe { DestroyIcon(icon) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

/// 读走 UTF-16 缓冲区里第一个 NUL 之前的字符。
fn taken(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

fn dib_header(width: i32, height: i32, bits: u16) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // 负的高表示自上而下，行序与 RGBA 的排布一致。
            biHeight: -height,
            biPlanes: 1,
            biBitCount: bits,
            biCompression: BI_RGB,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    }
}

/// 从 `GetIconInfo` 拿到的位图，离开作用域就删掉。
struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DeleteObject(self.0) };
        }
    }
}

/// 设备上下文同样要还。
struct OwnedDc(HDC);

impl Drop for OwnedDc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ReleaseDC(null_mut(), self.0) };
        }
    }
}

/// COM 初始化：`S_OK` 表示这次是我们初始化的，离开作用域要 `CoUninitialize`；
/// `S_FALSE` 或别的错误码表示线程上已经初始化过（或已按别的模型初始化），这时什么都不用做。
struct OwnedCom(bool);

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn co_init() -> OwnedCom {
    let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    OwnedCom(hr == S_OK)
}

const S_OK: i32 = 0;
const STGM_READ: u32 = 0;
/// `SLR_NO_UI`：目标找不到时不弹「正在搜索…」的对话框。
const SLR_NO_UI: u32 = 0x0000_0001;

const CLSID_SHELL_LINK: GUID = GUID {
    data1: 0x0002_1401,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_ISHELL_LINK_W: GUID = GUID {
    data1: 0x0002_14F9,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IPERSIST_FILE: GUID = GUID {
    data1: 0x0000_010B,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_ISHELL_FOLDER: GUID = GUID {
    data1: 0x0002_14E6,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_ICONTEXT_MENU: GUID = GUID {
    data1: 0x0002_14E4,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const CLSID_APP_ACTIVATION_MANAGER: GUID = GUID {
    data1: 0x45BA_127D,
    data2: 0x10A8,
    data3: 0x46EA,
    data4: [0x8A, 0xB7, 0x56, 0xEA, 0x90, 0x78, 0x94, 0x3C],
};
const IID_IAPP_ACTIVATION_MANAGER: GUID = GUID {
    data1: 0x2E94_1141,
    data2: 0x7F97,
    data3: 0x4756,
    data4: [0xBA, 0x1D, 0x9D, 0xEC, 0xDE, 0x89, 0x4A, 0x3D],
};

/// `IShellLinkW` 的虚表，共 21 项（IUnknown 3 + 18）。只有用到的写明签名，
/// 其余按指针占位——顺序对就行，反正不会调；顺序抄 mygo 的 `shellLinkWVtbl`。
#[repr(C)]
struct ShellLinkVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: *const c_void,
    release: *const c_void,
    get_path: unsafe extern "system" fn(*mut c_void, *mut u16, u32, *mut c_void, u32) -> i32,
    // 4 GetIDList / 5 SetIDList / 6 GetDescription / 7 SetDescription
    unused_4: [*const c_void; 4],
    // 8 GetWorkingDirectory
    get_working_directory: unsafe extern "system" fn(*mut c_void, *mut u16, u32) -> i32,
    // 9 SetWorkingDirectory
    set_working_directory: *const c_void,
    // 10 GetArguments
    get_arguments: unsafe extern "system" fn(*mut c_void, *mut u16, u32) -> i32,
    // 11 SetArguments … 18 SetRelativePath
    unused_11: [*const c_void; 8],
    // 19 Resolve
    resolve: unsafe extern "system" fn(*mut c_void, HWND, u32) -> i32,
    // 20 SetPath
    set_path: *const c_void,
}

#[repr(C)]
struct ShellLink(*mut c_void);

impl ShellLink {
    fn vtbl(&self) -> &ShellLinkVtbl {
        unsafe { &**self.0.cast::<*const ShellLinkVtbl>() }
    }
}

impl Drop for ShellLink {
    fn drop(&mut self) {
        let release = self.vtbl().release;
        if !release.is_null() {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                unsafe { std::mem::transmute(release) };
            unsafe { release(self.0) };
        }
    }
}

/// `IPersistFile`：IUnknown 3 + GetClassID、IsDirty、Load、Save、SaveCompleted、GetCurFile。
#[repr(C)]
struct PersistFileVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: *const c_void,
    release: *const c_void,
    get_class_id: *const c_void,
    is_dirty: *const c_void,
    load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32,
    rest: [*const c_void; 3],
}

#[repr(C)]
struct PersistFile(*mut c_void);

impl PersistFile {
    fn vtbl(&self) -> &PersistFileVtbl {
        unsafe { &**self.0.cast::<*const PersistFileVtbl>() }
    }
}

impl Drop for PersistFile {
    fn drop(&mut self) {
        let release = self.vtbl().release;
        if !release.is_null() {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                unsafe { std::mem::transmute(release) };
            unsafe { release(self.0) };
        }
    }
}

/// 把非预乘 RGBA 按面积平均缩到 `dw`×`dh`（带 alpha 加权，边缘不发黑）。
fn resize_rgba(sw: u32, sh: u32, rgba: &[u8], dw: u32, dh: u32) -> Vec<u8> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || rgba.len() < (sw * sh * 4) as usize {
        return Vec::new();
    }
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let sx = sw as f32 / dw as f32;
    let sy = sh as f32 / dh as f32;
    for y in 0..dh {
        let y0 = y as f32 * sy;
        let y1 = ((y + 1) as f32 * sy).min(sh as f32);
        let iy0 = y0.floor() as u32;
        let iy1 = y1.ceil().min(sh as f32) as u32;
        for x in 0..dw {
            let x0 = x as f32 * sx;
            let x1 = ((x + 1) as f32 * sx).min(sw as f32);
            let ix0 = x0.floor() as u32;
            let ix1 = x1.ceil().min(sw as f32) as u32;
            let (mut ar, mut ag, mut ab, mut aa, mut weight) = (0.0f32, 0.0, 0.0, 0.0, 0.0);
            for py in iy0..iy1 {
                let wy = ((py + 1) as f32).min(y1) - (py as f32).max(y0);
                if wy <= 0.0 {
                    continue;
                }
                for px in ix0..ix1 {
                    let wx = ((px + 1) as f32).min(x1) - (px as f32).max(x0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let at = ((py * sw + px) * 4) as usize;
                    let a = u32::from(rgba[at + 3]);
                    if a == 0 {
                        continue;
                    }
                    let af = a as f32;
                    ar += rgba[at] as f32 * af * w;
                    ag += rgba[at + 1] as f32 * af * w;
                    ab += rgba[at + 2] as f32 * af * w;
                    aa += af * w;
                    weight += w;
                }
            }
            let at = ((y * dw + x) * 4) as usize;
            if aa > 0.0 && weight > 0.0 {
                out[at] = (ar / aa).clamp(0.0, 255.0).round() as u8;
                out[at + 1] = (ag / aa).clamp(0.0, 255.0).round() as u8;
                out[at + 2] = (ab / aa).clamp(0.0, 255.0).round() as u8;
                out[at + 3] = (aa / weight).clamp(0.0, 255.0).round() as u8;
            }
        }
    }
    out
}

fn make_hicon(width: u32, height: u32, rgba: &[u8]) -> HICON {
    unsafe {
        let dc = GetDC(null_mut());
        let _dc = OwnedDc(dc);
        let header = dib_header(width as i32, height as i32, 32);
        let mut bits: *mut c_void = null_mut();
        let color = CreateDIBSection(dc, &header, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if color.is_null() || bits.is_null() {
            if !color.is_null() {
                DeleteObject(color);
            }
            return null_mut();
        }
        let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), rgba.len());
        for (src, out) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0)
        {
            let alpha = u32::from(src[3]);
            out[0] = ((u32::from(src[2]) * alpha) / 255) as u8;
            out[1] = ((u32::from(src[1]) * alpha) / 255) as u8;
            out[2] = ((u32::from(src[0]) * alpha) / 255) as u8;
            out[3] = src[3];
        }
        let mask = CreateBitmap(width as i32, height as i32, 1, 1, null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        if !mask.is_null() {
            DeleteObject(mask);
        }
        icon
    }
}

/// 把 RGBA 位图做成 HICON 换到窗口上（设置里改程序图标后立即生效）。
/// 按窗口 DPI 生成小图标（16 DIP）和大图标（32 DIP），避免 Windows 自己缩放 64px 图标产生锯齿。
pub fn set_window_icon(hwnd: isize, width: u32, height: u32, rgba: &[u8]) {
    if hwnd == 0 || width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
        return;
    }
    unsafe {
        let hwnd = hwnd as HWND;
        let dpi = GetDpiForWindow(hwnd);
        let dpi = if dpi == 0 {
            GetDpiForSystem().max(96)
        } else {
            dpi
        };
        let scale = dpi as f32 / 96.0;
        let sizes = [
            (((16.0 * scale).round() as u32).max(16), ICON_SMALL),
            (((32.0 * scale).round() as u32).max(32), ICON_BIG),
        ];
        for (px, slot) in sizes {
            let resized;
            let data = if width == px && height == px {
                rgba
            } else {
                resized = resize_rgba(width, height, rgba, px, px);
                &resized
            };
            if data.len() != (px * px * 4) as usize {
                continue;
            }
            let icon = make_hicon(px, px, data);
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, slot as usize, icon as isize);
            }
        }
    }
}

/// 开机自启动的注册表位置与值名（当前用户的 Run 项）。
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Rust Launcher";

/// 读当前用户 Run 项里有没有本程序的自启动条目。
pub fn open_at_login() -> bool {
    unsafe {
        let mut key: HKEY = null_mut();
        let sub = wide(RUN_KEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return false;
        }
        let _key = RegKey(key);
        let name = wide(RUN_VALUE);
        let mut kind: u32 = 0;
        let mut size: u32 = 0;
        RegQueryValueExW(key, name.as_ptr(), null(), &mut kind, null_mut(), &mut size) == 0
            && size > 0
    }
}

/// 增加或删除开机自启动的 Run 条目；登录时用 `--background` 在后台启动。
pub fn set_open_at_login(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut key: HKEY = null_mut();
        let sub = wide(RUN_KEY);
        let error = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key);
        if error != 0 {
            return Err(i18n::choose(
                format!("打开启动项注册表失败（错误码 {error}）"),
                format!("Failed to open startup registry key (error {error})"),
            ));
        }
        let _key = RegKey(key);
        let name = wide(RUN_VALUE);
        if enabled {
            let exe = std::env::current_exe().map_err(|e| {
                i18n::choose(
                    format!("找不到程序路径：{e}"),
                    format!("Cannot locate executable: {e}"),
                )
            })?;
            let command = format!("\"{}\" --background", exe.display());
            let data: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
            let bytes = data.len() * 2;
            let error = RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                bytes as u32,
            );
            if error != 0 {
                return Err(i18n::choose(
                    format!("写启动项失败（错误码 {error}）"),
                    format!("Failed to write startup key (error {error})"),
                ));
            }
        } else {
            let error = RegDeleteValueW(key, name.as_ptr());
            if error != 0 && error != ERROR_FILE_NOT_FOUND {
                return Err(i18n::choose(
                    format!("删启动项失败（错误码 {error}）"),
                    format!("Failed to delete startup key (error {error})"),
                ));
            }
        }
    }
    Ok(())
}

/// Run 项的手柄，离开作用域就关掉。
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { RegCloseKey(self.0) };
        }
    }
}

/// 一个显示器：物理位置、工作区、缩放，以及与 CPUI 相同的逻辑布局坐标。
#[derive(Clone, Copy)]
struct ScreenInfo {
    phys: (f32, f32, f32, f32),
    work: RECT,
    scale: f32,
    primary: bool,
    logical: (f32, f32, f32, f32),
}

#[derive(Clone, Copy)]
struct LogicalRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl ScreenInfo {
    fn logical_point(&self, (x, y): (f32, f32)) -> (f32, f32) {
        (
            self.logical.0 + (x - self.phys.0) / self.scale,
            self.logical.1 + (y - self.phys.1) / self.scale,
        )
    }

    fn logical_area(&self, area: RECT) -> LogicalRect {
        let (x, y) = self.logical_point((area.left as f32, area.top as f32));
        LogicalRect {
            x,
            y,
            w: (area.right - area.left) as f32 / self.scale,
            h: (area.bottom - area.top) as f32 / self.scale,
        }
    }
}

unsafe extern "system" fn enum_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(data as *mut Vec<ScreenInfo>) };
    let mut info = unsafe { std::mem::zeroed::<MONITORINFO>() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return 1;
    }
    let mut dpi_x: u32 = 0;
    let mut dpi_y: u32 = 0;
    let dpi = if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        >= 0
        && dpi_x > 0
    {
        dpi_x
    } else {
        let dpi = unsafe { GetDpiForSystem() };
        if dpi == 0 { 96 } else { dpi }
    };
    let scale = dpi as f32 / 96.0;
    let r = info.rcMonitor;
    list.push(ScreenInfo {
        phys: (
            r.left as f32,
            r.top as f32,
            (r.right - r.left) as f32,
            (r.bottom - r.top) as f32,
        ),
        work: info.rcWork,
        scale,
        primary: info.dwFlags & 1 != 0,
        logical: (0.0, 0.0, 0.0, 0.0),
    });
    1
}

/// 按 CPUI 的方式把多个显示器排进同一套逻辑坐标：从主屏出发，相邻屏幕按接触边的偏移接上，
/// 而不是简单地拿绝对物理坐标除以各自缩放（主屏与副屏缩放不同时后者会错位）。
fn monitor_screens() -> Vec<ScreenInfo> {
    let mut screens: Vec<ScreenInfo> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(enum_monitor),
            (&mut screens as *mut Vec<ScreenInfo>) as LPARAM,
        );
    }
    for screen in &mut screens {
        let (x, y, w, h) = screen.phys;
        screen.logical = (
            x / screen.scale,
            y / screen.scale,
            w / screen.scale,
            h / screen.scale,
        );
    }
    if screens.is_empty() {
        return screens;
    }
    let root = screens
        .iter()
        .position(|screen| screen.primary)
        .unwrap_or(0);
    let mut placed = vec![false; screens.len()];
    placed[root] = true;
    let mut next = vec![root];
    while let Some(parent) = next.pop() {
        for child in 0..screens.len() {
            if placed[child] {
                continue;
            }
            if let Some((x, y)) = beside_screen(&screens[parent], &screens[child]) {
                screens[child].logical.0 = x;
                screens[child].logical.1 = y;
                placed[child] = true;
                next.push(child);
            }
        }
    }
    screens
}

fn beside_screen(parent: &ScreenInfo, child: &ScreenInfo) -> Option<(f32, f32)> {
    let (p, c, l) = (parent.phys, child.phys, parent.logical);
    let (w, h) = (c.2 / child.scale, c.3 / child.scale);
    let (x, y) = parent.logical_point((c.0, c.1));
    if c.1 < p.1 + p.3 && p.1 < c.1 + c.3 {
        if c.0 == p.0 + p.2 {
            return Some((l.0 + l.2, y));
        }
        if c.0 + c.2 == p.0 {
            return Some((l.0 - w, y));
        }
    }
    if c.0 < p.0 + p.2 && p.0 < c.0 + c.2 {
        if c.1 == p.1 + p.3 {
            return Some((x, l.1 + l.3));
        }
        if c.1 + c.3 == p.1 {
            return Some((x, l.1 - h));
        }
    }
    None
}

fn nearest_screen(screens: &[ScreenInfo], x: f32, y: f32) -> Option<&ScreenInfo> {
    let distance = |screen: &ScreenInfo| {
        let (sx, sy, sw, sh) = screen.phys;
        let dx = (sx - x).max(x - (sx + sw)).max(0.0);
        let dy = (sy - y).max(y - (sy + sh)).max(0.0);
        dx * dx + dy * dy
    };
    screens
        .iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

/// 按窗口位置偏好算初始坐标（逻辑像素）：指针处或指针所在屏幕中央，并夹在工作区内。
pub fn place_window(width: f32, height: f32, at_cursor: bool) -> Option<(f32, f32)> {
    let screens = monitor_screens();
    if screens.is_empty() {
        return None;
    }
    let mut cursor = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return None;
    }
    let screen = nearest_screen(&screens, cursor.x as f32, cursor.y as f32)?;
    let (cursor_x, cursor_y) = screen.logical_point((cursor.x as f32, cursor.y as f32));
    let work = screen.logical_area(screen.work);
    let (x, y) = if at_cursor {
        (cursor_x - width / 2.0, cursor_y - height / 2.0)
    } else {
        (
            work.x + (work.w - width) / 2.0,
            work.y + (work.h - height) / 2.0,
        )
    };
    Some((
        clamp_axis(x, width, work.x, work.w),
        clamp_axis(y, height, work.y, work.h),
    ))
}

fn clamp_axis(pos: f32, size: f32, start: f32, span: f32) -> f32 {
    if size >= span {
        start
    } else {
        pos.max(start).min(start + span - size)
    }
}

/// 去掉自绘窗口的 WS_MAXIMIZEBOX：不影响程序自己最大化，但避免 MyGo Launcher 的
/// 同目录单实例查找把本窗口误认为它的主窗口。
pub fn clear_maximize_box(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = hwnd as HWND;
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if style & WS_MAXIMIZEBOX as isize != 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_MAXIMIZEBOX as isize));
        }
    }
}

/// 切换窗口是否从任务栏隐藏（托盘专用模式）。
pub fn set_skip_taskbar(hwnd: isize, on: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = hwnd as HWND;
        let visible = IsWindowVisible(hwnd) != 0;
        if visible {
            ShowWindow(hwnd, SW_HIDE);
        }
        let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if on {
            style = (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW;
        } else {
            style &= !WS_EX_TOOLWINDOW;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style as isize);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        if visible {
            ShowWindow(hwnd, SW_SHOWNA);
        }
    }
}

/// 一个开着可见窗口的程序，供 FAB「运行中的窗口」列出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningWindow {
    pub name: String,
    pub title: String,
    pub path: String,
}

thread_local! {
    static WINDOW_SCAN: RefCell<Option<Vec<RunningWindow>>> = const { RefCell::new(None) };
}
static WINDOW_SCAN_LOCK: Mutex<()> = Mutex::new(());

/// 列出有可见顶层窗口的程序（按可执行文件去重，当前进程与系统宿主跳过）。
pub fn running_windows() -> Vec<RunningWindow> {
    let _guard = WINDOW_SCAN_LOCK.lock();
    WINDOW_SCAN.with(|cell| *cell.borrow_mut() = Some(Vec::new()));
    unsafe {
        EnumWindows(Some(enum_window_proc), 0);
    }
    WINDOW_SCAN
        .with(|cell| cell.borrow_mut().take())
        .unwrap_or_default()
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_TOOLWINDOW != 0 {
            return 1;
        }
        // 有 owner 的窗口是对话框/弹出窗，程序由它的宿主窗口代表。
        if !GetWindow(hwnd, 4).is_null() {
            return 1;
        }
        let title = window_title(hwnd);
        if title.is_empty() || title == "Program Manager" {
            return 1;
        }
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            14,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        ) == 0
            && cloaked != 0
        {
            return 1;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == GetCurrentProcessId() {
            return 1;
        }
        let Some(path) = process_image(pid) else {
            return 1;
        };
        let base = Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            base.as_str(),
            "textinputhost.exe"
                | "shellexperiencehost.exe"
                | "startmenuexperiencehost.exe"
                | "searchhost.exe"
                | "lockapp.exe"
                | "applicationframehost.exe"
        ) {
            return 1;
        }
        let name = Path::new(&path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&base)
            .to_string();
        let lower = path.to_ascii_lowercase();
        let _ = WINDOW_SCAN.try_with(|cell| {
            if let Ok(mut scan) = cell.try_borrow_mut()
                && let Some(list) = scan.as_mut()
            {
                if list
                    .iter()
                    .any(|entry| entry.path.to_ascii_lowercase() == lower)
                {
                    return;
                }
                list.push(RunningWindow { name, title, path });
            }
        });
    }
    1
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize])
            .trim()
            .to_string()
    }
}

fn process_image(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// 默认的图标资源库：系统 shell32.dll，而不是当前程序路径。
pub fn default_icon_file() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| String::from("C:\\Windows"));
    format!("{}\\System32\\shell32.dll", root.trim_end_matches('\\'))
}

/// 退出前拉起一个短延迟的新进程，用于「重启」按钮。
pub fn restart_self() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| {
        i18n::choose(
            format!("找不到程序路径：{e}"),
            format!("Cannot locate executable: {e}"),
        )
    })?;
    let exe_text = exe.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Start-Sleep -Milliseconds 500; Start-Process -FilePath '{}'",
        exe_text
    );
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
        ])
        .arg(script)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| {
            i18n::choose(
                format!("启动重启进程失败：{e}"),
                format!("Failed to start restart process: {e}"),
            )
        })
}

/// 系统自带的「更改图标」对话框（PickIconDlg），返回选中的文件与图标序号。
pub fn pick_icon_dialog(owner: isize, start_path: &str, start_index: i32) -> Option<(String, i32)> {
    let default_path = default_icon_file();
    let start_path = if start_path.trim().is_empty() {
        default_path.as_str()
    } else {
        start_path
    };
    let mut buf = vec![0u16; 1024];
    let start: Vec<u16> = start_path.encode_utf16().collect();
    let len = start.len().min(buf.len() - 1);
    buf[..len].copy_from_slice(&start[..len]);
    let mut index: i32 = start_index;
    let ok = unsafe {
        PickIconDlg(
            owner as HWND,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut index,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..len]);
    (!path.is_empty()).then_some((path, index))
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// 最小的 HTTPS GET：用于检查 GitHub release 与下载更新包；最多跟 5 次重定向。
pub fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let mut current = url.to_string();
    for _ in 0..6 {
        let (status, location, body) = http_get_once(&current, headers)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) && !location.is_empty() {
            current = resolve_redirect(&current, &location)?;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        return Ok(body);
    }
    Err(String::from("重定向次数过多"))
}

fn http_get_once(url: &str, headers: &[(&str, &str)]) -> Result<(u32, String, Vec<u8>), String> {
    let (host, port, path, secure) = parse_url(url)?;
    let agent = wide("rust-launcher");
    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(String::from("打不开 WinHTTP 会话"));
    }
    unsafe {
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 30_000);
    }
    let host_w = wide(&host);
    let connection = WinHttpHandle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) });
    if connection.0.is_null() {
        return Err(i18n::choose(
            format!("连不上 {host}"),
            format!("Cannot connect to {host}"),
        ));
    }
    let verb = wide("GET");
    let object = wide(&path);
    let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
    let request = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            connection.0,
            verb.as_ptr(),
            object.as_ptr(),
            null(),
            null(),
            null(),
            flags,
        )
    });
    if request.0.is_null() {
        return Err(String::from("建不出 HTTP 请求"));
    }
    let mut header_text = String::from("Accept: */*\r\nUser-Agent: rust-launcher\r\n");
    for (name, value) in headers {
        header_text.push_str(name);
        header_text.push_str(": ");
        header_text.push_str(value);
        header_text.push_str("\r\n");
    }
    let header_w: Vec<u16> = header_text.encode_utf16().collect();
    let sent = unsafe {
        WinHttpSendRequest(
            request.0,
            header_w.as_ptr(),
            header_w.len() as u32,
            null(),
            0,
            0,
            0,
        )
    };
    if sent == 0 {
        return Err(format!("HTTP 请求失败（{}）", unsafe {
            GetLastError()
        }));
    }
    if unsafe { WinHttpReceiveResponse(request.0, null_mut()) } == 0 {
        return Err(format!("收不到 HTTP 响应（{}）", unsafe {
            GetLastError()
        }));
    }
    let mut status: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let status_ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast::<c_void>(),
            &mut size,
            null_mut(),
        )
    };
    if status_ok == 0 {
        return Err(String::from("读不到 HTTP 状态码"));
    }
    let mut location = String::new();
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let mut buf = vec![0u16; 2048];
        let mut bytes = (buf.len() * 2) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                buf.as_mut_ptr().cast::<c_void>(),
                &mut bytes,
                null_mut(),
            )
        };
        if ok != 0 {
            let len = (bytes as usize / 2).min(buf.len());
            location = String::from_utf16_lossy(&buf[..len]);
        }
    }
    let mut body = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut available: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut available) } == 0 {
            return Err(format!("读取 HTTP 响应失败（{}）", unsafe {
                GetLastError()
            }));
        }
        if available == 0 {
            break;
        }
        let want = usize::try_from(available)
            .unwrap_or(chunk.len())
            .min(chunk.len());
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                want as u32,
                &mut read,
            )
        } == 0
        {
            return Err(format!("读取 HTTP 响应失败（{}）", unsafe {
                GetLastError()
            }));
        }
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read as usize]);
    }
    Ok((status, location, body))
}

fn parse_url(url: &str) -> Result<(String, u16, String, bool), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| String::from("更新地址不是 http/https URL"))?;
    let secure = if scheme.eq_ignore_ascii_case("https") {
        true
    } else if scheme.eq_ignore_ascii_case("http") {
        false
    } else {
        return Err(String::from("更新地址不是 http/https URL"));
    };
    let slash = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..slash];
    let path = if slash < rest.len() {
        rest[slash..].to_string()
    } else {
        String::from("/")
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => (
            host.to_string(),
            port.parse::<u16>().map_err(|e| e.to_string())?,
        ),
        _ => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err(String::from("更新地址缺少主机名"));
    }
    Ok((host, port, path, secure))
}

fn resolve_redirect(base: &str, location: &str) -> Result<String, String> {
    let location = location.trim();
    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(location.to_string());
    }
    let (scheme, rest) = base
        .split_once("://")
        .ok_or_else(|| String::from("更新地址无效"))?;
    let slash = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..slash];
    if location.starts_with('/') {
        Ok(format!("{scheme}://{authority}{location}"))
    } else {
        Ok(format!("{scheme}://{authority}/{location}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system_exe(name: &str) -> Option<String> {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| String::from("C:\\Windows"));
        let path = format!("{root}\\System32\\{name}");
        std::path::Path::new(&path).exists().then_some(path)
    }

    #[test]
    fn extracts_a_real_system_icon() {
        init_worker_thread();
        let Some(dll) = system_exe("shell32.dll") else {
            return;
        };
        let (w, h, rgba) = icon_rgba(&dll, 64, 0).expect("shell32.dll 能抽出图标");
        assert!(w > 0 && h > 0, "{w}x{h}");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert!(
            rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0),
            "抽出来的图标有可见像素"
        );
    }

    #[test]
    fn launches_a_harmless_process() {
        let Some(cmd) = system_exe("cmd.exe") else {
            return;
        };
        shell_execute(&cmd, "/c exit 0", "", false).expect("ShellExecuteExW 能启动");
    }
    #[test]
    fn extracts_an_icon_for_a_shell_namespace() {
        init_worker_thread();
        let (w, h, rgba) = icon_rgba("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", 64, 0)
            .expect("此电脑的 shell 命名空间能取到图标");
        assert!(w > 0 && h > 0, "{w}x{h}");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }

    #[test]
    fn system_menu_builds_for_the_recycle_bin_without_showing() {
        init_worker_thread();
        let (hmenu, menu) = build_shell_menu("::{645FF040-5081-101B-9F08-00AA002F954E}")
            .expect("回收站的 shell 菜单能建出来");
        drop(menu);
        destroy_menu(hmenu);
    }
}
