//! 启动器自己的偏好：窗口位置/大小/最大化与主题。
//!
//! 另存在数据目录的 `rust-launcher-state.json`，不碰 mygo 的 `go-launcher-data.json` 格式。
//! 读不到或坏了就回到默认值；写盘先写 `.tmp` 再改名。

use std::fs;
use std::path::{Path, PathBuf};

use cpui::Appearance;
use serde::{Deserialize, Serialize};

use crate::grid::IconSize;
use crate::store::DATA_DIR;

pub const STATE_FILE: &str = "rust-launcher-state.json";
pub const DEFAULT_W: f32 = 920.0;
pub const DEFAULT_H: f32 = 640.0;
pub const MIN_W: f32 = 640.0;
pub const MIN_H: f32 = 420.0;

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

/// 搜索匹配范围；默认匹配名称与路径，参数可选。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchPrefs {
    pub path: bool,
    pub args: bool,
}

impl Default for SearchPrefs {
    /// 名称总是参与匹配；路径默认参与，参数默认不参与。
    fn default() -> SearchPrefs {
        SearchPrefs {
            path: true,
            args: false,
        }
    }
}

impl SearchPrefs {
    /// 新偏好默认：名称 + 路径参与匹配，参数不参与。
    pub fn standard() -> SearchPrefs {
        SearchPrefs::default()
    }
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
    /// 搜索范围。
    pub search: SearchPrefs,
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs {
            window: WindowState::default(),
            theme: ThemePref::default(),
            icon_size: IconSize::default(),
            layout: LayoutPref::default(),
            search: SearchPrefs::standard(),
        }
    }
}

impl Prefs {
    pub fn path(base: &Path) -> PathBuf {
        base.join(DATA_DIR).join(STATE_FILE)
    }

    /// 读偏好；文件不存在、读不出或不是有效 JSON 都回到默认值。
    pub fn load(base: &Path) -> Prefs {
        let data = match fs::read(Prefs::path(base)) {
            Ok(data) => data,
            Err(_) => return Prefs::default(),
        };
        match serde_json::from_slice::<Prefs>(&data) {
            Ok(prefs) => Prefs {
                window: prefs.window.sanitize(),
                ..prefs
            },
            Err(_) => Prefs::default(),
        }
    }

    /// 原子保存：先写 `.tmp` 再 `rename`。
    pub fn save(&self, base: &Path) -> Result<(), String> {
        let path = Prefs::path(base);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("建目录失败：{e}"))?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(|e| format!("序列化失败：{e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, data).map_err(|e| format!("写临时文件失败：{e}"))?;
        fs::rename(&tmp, &path).map_err(|e| format!("替换偏好文件失败：{e}"))?;
        Ok(())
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
            search: SearchPrefs {
                path: false,
                args: true,
            },
        };
        prefs.save(&base).expect("能保存");
        assert_eq!(Prefs::load(&base), prefs);
        assert!(!Prefs::path(&base).with_extension("json.tmp").exists());

        // 坏文件回到默认值。
        fs::write(Prefs::path(&base), b"{ broken").expect("写坏文件");
        assert_eq!(Prefs::load(&base), Prefs::default());

        // 不合理尺寸被收回到默认值。
        let bad = Prefs {
            window: WindowState {
                x: Some(f32::NAN),
                y: Some(1.0),
                width: -1.0,
                height: 10.0,
                maximized: false,
            },
            theme: ThemePref::Light,
            ..Prefs::default()
        };
        bad.save(&base).expect("能保存");
        let loaded = Prefs::load(&base);
        assert_eq!(loaded.window.width, DEFAULT_W);
        assert_eq!(loaded.window.height, DEFAULT_H);
        assert_eq!(loaded.window.x, None);
        assert_eq!(loaded.theme, ThemePref::Light);
        assert!(loaded.search.path, "缺键的旧偏好按默认搜索范围");
        assert_eq!(loaded.layout, LayoutPref::Scroll);
        assert_eq!(loaded.icon_size, IconSize::Medium);
    }
}
