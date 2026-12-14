//! Win32：图标提取、`.lnk` 解析、`ShellExecuteEx` 启动。
//!
//! 只有 M1 需要的这几样；托盘、单实例、全局快捷键属 M4（`cpui-desktop`）。

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HDC, ReleaseDC,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, SEE_MASK_NOCLOSEPROCESS, SHDefExtractIconW, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL,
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
            return None;
        }
    }
    let pixels = hicon_rgba(large);
    destroy(large);
    pixels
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
}
