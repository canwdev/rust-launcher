//! 启动器自己的偏好：窗口位置/大小/最大化、主题、强调色与外观行为选项。
//!
//! 另存在数据目录的 `rust-launcher-state.json`，不碰 mygo 的 `go-launcher-data.json` 格式。
//! 读不到或坏了就回到默认值；写盘先写 `.tmp` 再改名。

use std::fs;
use std::path::{Path, PathBuf};

use cpui::{Appearance, Color, Shortcut, Theme};
use serde::{Deserialize, Serialize};

use crate::grid::IconSize;
use crate::i18n::{self, Lang};
use crate::store::DATA_DIR;

pub const STATE_FILE: &str = "launcher-state.json";
pub const LEGACY_STATE_FILE: &str = "rust-launcher-state.json";
pub const DEFAULT_W: f32 = 920.0;
pub const DEFAULT_H: f32 = 640.0;
pub const MIN_W: f32 = 640.0;
pub const MIN_H: f32 = 420.0;
/// 用户没改窗口标题时显示的名字。
pub const APP_TITLE: &str = "Rust Launcher";

/// 主题偏好；`System` 跟随系统。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePref {
    pub fn appearance(self) -> Appearance {
        match self {
            ThemePref::System => Appearance::System,
            ThemePref::Light => Appearance::Light,
            ThemePref::Dark => Appearance::Dark,
        }
    }
}

/// 窗口出现的位置偏好；`Last` 用记住的位置（第一次居中）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowPosition {
    #[default]
    Last,
    Cursor,
    Center,
}

/// 界面语言偏好；默认跟随系统首选语言。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LanguagePref {
    #[default]
    System,
    Zh,
    En,
}

impl LanguagePref {
    pub fn resolve(self) -> Lang {
        match self {
            LanguagePref::System => i18n::system_language(),
            LanguagePref::Zh => Lang::Zh,
            LanguagePref::En => Lang::En,
        }
    }
}

/// 记住的窗口位置与大小（逻辑像素）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> WindowState {
        WindowState {
            x: None,
            y: None,
            width: DEFAULT_W,
            height: DEFAULT_H,
            maximized: false,
        }
    }
}

impl WindowState {
    fn sanitize(mut self) -> WindowState {
        if !self.width.is_finite() || self.width < MIN_W || self.width > 8000.0 {
            self.width = DEFAULT_W;
        }
        if !self.height.is_finite() || self.height < MIN_H || self.height > 8000.0 {
            self.height = DEFAULT_H;
        }
        if self.x.is_some_and(|x| !x.is_finite()) || self.y.is_some_and(|y| !y.is_finite()) {
            self.x = None;
            self.y = None;
        }
        if self.x.is_none() || self.y.is_none() {
            self.x = None;
            self.y = None;
        }
        self
    }
}

/// 界面布局偏好；与运行时 `ViewMode` 一一对应。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutPref {
    Paged,
    #[default]
    Scroll,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub window: WindowState,
    pub theme: ThemePref,
    /// 顶栏图标大小；分页/卷轴共用。
    pub icon_size: IconSize,
    /// 上次使用的布局；搜索时仍临时切到卷轴。
    pub layout: LayoutPref,
    /// 界面语言；默认跟随系统。
    pub language: LanguagePref,
    /// 强调色：空或预设 id（`bang-1`…`bang-5`），或自定义的 `#rrggbb`。
    pub accent: String,
    /// 滚轮切换页面（开启后 Shift+滚轮滚动，关闭时相反）。
    pub wheel_pages: bool,
    /// 不在任务栏显示（托盘专用，需要「关闭后在托盘运行」）。
    pub tray_only: bool,
    /// 全局快捷键的 CPUI 文本形式；空表示未设置。
    pub shortcut: String,
    /// 自定义窗口标题；空表示用应用名。
    pub title: String,
    /// 窗口出现的位置。
    pub window_position: WindowPosition,
    /// 用户选择的程序图标（custom-icons 下的 PNG）；空表示用内置图标。
    pub app_icon: String,
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs {
            window: WindowState::default(),
            theme: ThemePref::default(),
            icon_size: IconSize::default(),
            layout: LayoutPref::default(),
            language: LanguagePref::default(),
            accent: String::new(),
            wheel_pages: true,
            tray_only: false,
            shortcut: String::new(),
            title: String::new(),
            window_position: WindowPosition::default(),
            app_icon: String::new(),
        }
    }
}

impl Prefs {
    pub fn path(base: &Path) -> PathBuf {
        base.join(DATA_DIR).join(STATE_FILE)
    }

    /// 读偏好：优先新文件，其次旧目录/旧文件名按需回退，不主动复制整个目录。
    pub fn load(base: &Path) -> Prefs {
        let candidates = [
            Prefs::path(base),
            base.join(DATA_DIR).join(LEGACY_STATE_FILE),
            base.join(crate::store::LEGACY_DATA_DIR)
                .join(LEGACY_STATE_FILE),
            base.join(crate::store::LEGACY_DATA_DIR).join(STATE_FILE),
        ];
        for path in candidates {
            let Ok(data) = fs::read(path) else {
                continue;
            };
            if let Ok(prefs) = serde_json::from_slice::<Prefs>(&data) {
                return prefs.sanitize();
            }
        }
        Prefs::default()
    }

    /// 把读进来的异常值收回到默认值。
    fn sanitize(mut self) -> Prefs {
        self.window = self.window.sanitize();
        if !valid_accent(&self.accent) {
            self.accent.clear();
        }
        self.title = self.title.trim().to_string();
        self.app_icon = self.app_icon.trim().to_string();
        self.shortcut = self.shortcut.trim().to_string();
        if !self.shortcut.is_empty()
            && Shortcut::parse(&self.shortcut)
                .and_then(Shortcut::to_text)
                .is_none()
        {
            self.shortcut.clear();
        }
        self
    }

    /// 原子保存：先写 `.tmp` 再 `rename`；旧目录里的程序图标按需复制到新目录。
    pub fn save(&self, base: &Path) -> Result<(), String> {
        let path = Prefs::path(base);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| {
                i18n::choose(
                    format!("建目录失败：{e}"),
                    format!("Failed to create folder: {e}"),
                )
            })?;
        }
        let mut to_save = self.clone();
        crate::store::adopt_legacy_path(base, &mut to_save.app_icon);
        let data = serde_json::to_vec_pretty(&to_save).map_err(|e| {
            i18n::choose(
                format!("序列化失败：{e}"),
                format!("Serialization failed: {e}"),
            )
        })?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, data).map_err(|e| {
            i18n::choose(
                format!("写临时文件失败：{e}"),
                format!("Failed to write temporary file: {e}"),
            )
        })?;
        fs::rename(&tmp, &path).map_err(|e| {
            i18n::choose(
                format!("替换偏好文件失败：{e}"),
                format!("Failed to replace preferences file: {e}"),
            )
        })?;
        Ok(())
    }

    /// 窗口标题：用户设了就用用户的，否则用应用名。
    pub fn window_title(&self) -> String {
        let title = self.title.trim();
        if title.is_empty() {
            String::from(APP_TITLE)
        } else {
            title.to_string()
        }
    }

    /// 解析并套用强调色，得到某一明暗外观下的主题（Winc/MyGo 风格的中性底色与圆角）。
    pub fn theme_with_accent(&self, dark: bool, motion: f32) -> Theme {
        let mut theme = if dark { Theme::dark() } else { Theme::light() };
        if dark {
            theme.background = Color::hex(0x141416);
            theme.surface = Color::hex(0x1c1c1f);
            theme.foreground = Color::hex(0xf5f5f7);
            theme.muted = Color::hex(0x232326);
            theme.muted_foreground = Color::hex(0x9b9ba3);
            theme.border = Color::hex(0x2c2c30);
            theme.border_strong = Color::hex(0x45454b);
            theme.secondary = Color::hex(0x2a2a2e);
            theme.secondary_foreground = Color::hex(0xf5f5f7);
        } else {
            theme.background = Color::hex(0xffffff);
            theme.surface = Color::hex(0xffffff);
            theme.foreground = Color::hex(0x1d1d1f);
            theme.muted = Color::hex(0xf4f4f6);
            theme.muted_foreground = Color::hex(0x6c707e);
            theme.border = Color::hex(0xe4e4e7);
            theme.border_strong = Color::hex(0xc7c7ce);
            theme.secondary = Color::hex(0xececef);
            theme.secondary_foreground = Color::hex(0x1d1d1f);
        }
        theme.radius_sm = 6.0;
        theme.radius = 8.0;
        theme.radius_lg = 12.0;
        let accent = accent_color(&self.accent, dark);
        theme = theme.with_accent(accent);
        // 与 mygo 的 accentText 一致：足够亮的强调色上用深色字，其余用白字。
        theme.accent_foreground = if luminance(accent) > 0.35 {
            Color::hex(0x1d1d1f)
        } else {
            Color::hex(0xffffff)
        };
        theme.motion = motion;
        theme
    }
}

/// 一组强调色预设：取自 mygo 的五个预设（Oklch 值，亮/暗各一份）。
pub struct AccentPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub light: (f32, f32, f32),
    pub dark: (f32, f32, f32),
}

pub const ACCENT_PRESETS: [AccentPreset; 5] = [
    AccentPreset {
        id: "bang-1",
        label: "Tomori",
        light: (0.66, 0.084, 231.0),
        dark: (0.76, 0.084, 231.0),
    },
    AccentPreset {
        id: "bang-2",
        label: "Anon",
        light: (0.69, 0.145, 12.0),
        dark: (0.76, 0.145, 12.0),
    },
    AccentPreset {
        id: "bang-3",
        label: "Rāna",
        light: (0.65, 0.169, 144.0),
        dark: (0.81, 0.169, 144.0),
    },
    AccentPreset {
        id: "bang-4",
        label: "Soyo",
        light: (0.67, 0.111, 88.0),
        dark: (0.91, 0.111, 88.0),
    },
    AccentPreset {
        id: "bang-5",
        label: "Taki",
        light: (0.59, 0.078, 284.0),
        dark: (0.59, 0.078, 284.0),
    },
];

pub const DEFAULT_ACCENT: &str = "bang-1";

/// 预设 id 对应的颜色。
pub fn preset_color(id: &str, dark: bool) -> Option<Color> {
    ACCENT_PRESETS.iter().find(|p| p.id == id).map(|p| {
        let (l, c, h) = if dark { p.dark } else { p.light };
        oklch(l, c, h)
    })
}

/// 强调色的实际颜色：预设、自定义 `#rrggbb`，否则默认预设。
pub fn accent_color(pref: &str, dark: bool) -> Color {
    let pref = if pref.is_empty() {
        DEFAULT_ACCENT
    } else {
        pref
    };
    if let Some(color) = preset_color(pref, dark) {
        return color;
    }
    if let Some(color) = parse_accent_hex(pref) {
        return color;
    }
    preset_color(DEFAULT_ACCENT, dark).unwrap_or(Color::hex(0x2563eb))
}

/// 强调色是否合法：空、预设 id 或 `#rrggbb`。
pub fn valid_accent(pref: &str) -> bool {
    if pref.is_empty() {
        return true;
    }
    if ACCENT_PRESETS.iter().any(|p| p.id == pref) {
        return true;
    }
    parse_accent_hex(pref).is_some()
}

pub fn parse_accent_hex(text: &str) -> Option<Color> {
    let text = text.trim();
    if text.len() != 7 || !text.starts_with('#') {
        return None;
    }
    let rgb = u32::from_str_radix(&text[1..], 16).ok()?;
    Some(Color::hex(rgb))
}

/// 颜色写成 `#rrggbb`（偏好里保存的形式）。
pub fn accent_hex(color: Color) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!(
        "#{:02x}{:02x}{:02x}",
        byte(color.r),
        byte(color.g),
        byte(color.b)
    )
}

/// 相对亮度（sRGB 线性化后的加权和），用于选强调色上的文字颜色。
fn luminance(color: Color) -> f32 {
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(color.r) + 0.7152 * lin(color.g) + 0.0722 * lin(color.b)
}

/// Oklch → sRGB 的 Color。
fn oklch(l: f32, c: f32, h: f32) -> Color {
    let rad = h.to_radians();
    let (a, b) = (c * rad.cos(), c * rad.sin());
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let bl = -0.004_196_086 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    let encode = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    Color {
        r: encode(r),
        g: encode(g),
        b: encode(bl),
        a: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rust-launcher-prefs-{tag}-{}-{}",
            std::process::id(),
            store::new_guid()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn missing_file_gives_defaults() {
        let base = temp_dir("missing");
        let prefs = Prefs::load(&base);
        assert_eq!(prefs.theme, ThemePref::System);
        assert_eq!(prefs.window.width, DEFAULT_W);
        assert_eq!(prefs.window.height, DEFAULT_H);
        assert_eq!(prefs.window.x, None);
        assert_eq!(prefs.shortcut, "", "全局快捷键默认不设置");
        assert!(prefs.wheel_pages, "滚轮切页默认开启");
        assert!(!prefs.tray_only);
        assert_eq!(prefs.window_position, WindowPosition::Last);
        assert_eq!(prefs.window_title(), APP_TITLE);
        assert_eq!(prefs.language, LanguagePref::System);
    }

    #[test]
    fn prefs_round_trip_and_sanitize() {
        let base = temp_dir("roundtrip");
        let prefs = Prefs {
            window: WindowState {
                x: Some(120.0),
                y: Some(80.0),
                width: 1024.0,
                height: 700.0,
                maximized: true,
            },
            theme: ThemePref::Dark,
            icon_size: IconSize::Large,
            layout: LayoutPref::Paged,
            language: LanguagePref::En,
            accent: String::from("#112233"),
            wheel_pages: false,
            tray_only: true,
            shortcut: String::from("mod-shift-space"),
            title: String::from("我的启动器"),
            window_position: WindowPosition::Cursor,
            app_icon: String::from("./rust-launcher-data/custom-icons/my.png"),
        };
        prefs.save(&base).expect("能保存");
        assert_eq!(Prefs::load(&base), prefs);
        assert!(!Prefs::path(&base).with_extension("json.tmp").exists());

        // 坏文件回到默认值。
        fs::write(Prefs::path(&base), b"{ broken").expect("写坏文件");
        assert_eq!(Prefs::load(&base), Prefs::default());

        // 不合理尺寸与奇怪的强调色/快捷键被收回到默认值。
        let bad = Prefs {
            window: WindowState {
                x: Some(f32::NAN),
                y: Some(1.0),
                width: -1.0,
                height: 10.0,
                maximized: false,
            },
            theme: ThemePref::Light,
            accent: String::from("not-a-color"),
            shortcut: String::from("hyper-x"),
            ..Prefs::default()
        };
        bad.save(&base).expect("能保存");
        let loaded = Prefs::load(&base);
        assert_eq!(loaded.window.width, DEFAULT_W);
        assert_eq!(loaded.window.height, DEFAULT_H);
        assert_eq!(loaded.window.x, None);
        assert_eq!(loaded.theme, ThemePref::Light);
        assert_eq!(loaded.accent, "");
        assert_eq!(loaded.shortcut, "");
        assert_eq!(loaded.layout, LayoutPref::Scroll);
        assert_eq!(loaded.icon_size, IconSize::Medium);
    }

    #[test]
    fn legacy_state_is_read_lazily_and_saved_with_new_name() {
        let base = temp_dir("lazy-state");
        let legacy_dir = base.join(crate::store::LEGACY_DATA_DIR);
        fs::create_dir_all(&legacy_dir).expect("建旧目录");
        fs::write(
            legacy_dir.join(LEGACY_STATE_FILE),
            br#"{"theme":"dark","language":"en"}"#,
        )
        .expect("写旧偏好");
        let prefs = Prefs::load(&base);
        assert_eq!(prefs.theme, ThemePref::Dark);
        assert_eq!(prefs.language, LanguagePref::En);
        assert!(!base.join(DATA_DIR).exists(), "读取旧偏好不复制目录");
        prefs.save(&base).expect("保存新偏好");
        assert!(Prefs::path(&base).exists(), "保存为 launcher-state.json");
        assert!(legacy_dir.join(LEGACY_STATE_FILE).exists(), "旧偏好保留");
    }

    #[test]
    fn accent_presets_and_hex_colors_parse() {
        assert!(valid_accent(""));
        assert!(valid_accent("bang-2"));
        assert!(valid_accent("#a1b2c3"));
        assert!(!valid_accent("#a1b2c"));
        assert!(preset_color("bang-1", false).is_some());
        let custom = accent_color("#112233", false);
        assert_eq!(accent_hex(custom), "#112233");
        assert_eq!(accent_hex(accent_color("#112233", true)), "#112233");
    }
}
