//! Win32：图标提取、`.lnk` 解析、`ShellExecuteEx` 启动。
//!
//! 只有 M1 需要的这几样；托盘、单实例、全局快捷键属 M4（`cpui-desktop`）。

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HDC, ReleaseDC,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    CMF_NORMAL, CMINVOKECOMMANDINFO, ExtractIconExW, ILFree, SEE_MASK_INVOKEIDLIST,
    SEE_MASK_NOCLOSEPROCESS, SHBindToParent, SHDefExtractIconW, SHELLEXECUTEINFOW, SHFILEINFOW,
    SHGFI_ICON, SHGFI_LARGEICON, SHGFI_PIDL, SHGetFileInfoW, SHParseDisplayName, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DestroyIcon, DestroyMenu, DestroyWindow, GetCursorPos,
    GetIconInfo, GetMenuItemCount, HICON, ICONINFO, PostMessageW, SW_SHOWNORMAL,
    SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL, WS_POPUP,
};
use windows_sys::core::GUID;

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
/// `px` 是想要的大图尺寸：`SHDefExtractIconW` 的低字是它，高字给 16 像素的小图（丢掉）。
/// 它抽不出来时退回 `ExtractIconExW` 给系统自己的尺寸——`.ico` 里没有 `px` 这个规格时就是这样。
pub fn icon_rgba(path: &str, px: u32, index: i32) -> Option<(u32, u32, Vec<u8>)> {
    let file = wide(path);
    let mut large: HICON = null_mut();
    let mut small: HICON = null_mut();
    let size = px | (16 << 16);
    let hr = unsafe { SHDefExtractIconW(file.as_ptr(), index, 0, &mut large, &mut small, size) };
    destroy(small);
    if hr < 0 || large.is_null() {
        let count = unsafe { ExtractIconExW(file.as_ptr(), index, &mut large, &mut small, 1) };
        destroy(small);
        if count == 0 || large.is_null() {
            return shell_icon_rgba(&file);
        }
    }
    let pixels = hicon_rgba(large);
    destroy(large);
    pixels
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
        Err(format!("建不出应用激活管理器（0x{:08x}）", hr as u32))
    } else {
        let manager = ActivationManager(raw.cast());
        let app = wide(aumid);
        let mut pid: u32 = 0;
        let hr = unsafe {
            (manager.vtbl().activate_application)(manager.0, app.as_ptr(), null(), 0, &mut pid)
        };
        if hr < 0 {
            Err(format!("启动打包应用失败（0x{:08x}）", hr as u32))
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
        return Err(String::from("没有路径"));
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
    spawned
        .map(|_| ())
        .map_err(|e| format!("起不了菜单线程：{e}"))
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
            return Err(String::from("建不出系统菜单的宿主窗口"));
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
                return Err(format!("系统菜单命令执行失败（0x{:08x}）", hr as u32));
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
        return Err(format!("找不到这个 shell 对象（0x{:08x}）", hr as u32));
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
        return Err(format!("打不开所在 shell 文件夹（0x{:08x}）", hr as u32));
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
        return Err(format!("取不到系统右键菜单（0x{:08x}）", hr as u32));
    }
    let menu = ContextMenu(ctx.cast());
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return Err(String::from("建不出系统菜单"));
    }
    let hr = unsafe { (menu.vtbl().query_context_menu)(menu.0, hmenu, 0, 1, 0x7FFF, CMF_NORMAL) };
    if hr < 0 {
        destroy_menu(hmenu);
        return Err(format!("填不出系统右键菜单（0x{:08x}）", hr as u32));
    }
    let count = unsafe { GetMenuItemCount(hmenu) };
    if count <= 0 {
        destroy_menu(hmenu);
        return Err(String::from("这个条目没有系统右键菜单"));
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
        return Err(format!("建不出 ShellLink 对象（0x{:08x}）", hr as u32));
    }
    let link = ShellLink(raw.cast());

    let mut persist: *mut c_void = null_mut();
    let hr = unsafe { (link.vtbl().query_interface)(raw, &IID_IPERSIST_FILE, &mut persist) };
    if hr < 0 || persist.is_null() {
        return Err(format!(
            "快捷方式不支持 IPersistFile（0x{:08x}）",
            hr as u32
        ));
    }
    let persist = PersistFile(persist.cast());
    let file = wide(path);
    let hr = unsafe { (persist.vtbl().load)(persist.0, file.as_ptr(), STGM_READ) };
    if hr < 0 {
        return Err(format!("快捷方式读不出来（0x{:08x}）", hr as u32));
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
        return Err(String::from("快捷方式没有文件目标"));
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
        2 | 3 => String::from("找不到这个文件"),
        5 => String::from("拒绝访问"),
        31 => String::from("没有能打开它的程序"),
        1223 => String::from("已取消提权"),
        other => format!("ShellExecuteExW 失败（错误码 {other}）"),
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
