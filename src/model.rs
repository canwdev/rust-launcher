//! 演示数据。
//!
//! M1 会换成 `go-launcher-data.json` 的同构模型（`apps` / `categories` / `settings`），
//! 这里先用固定数据，让两种布局都能被真窗口验证。

/// 一条可启动的条目。`hue` 只用于占位图标的上色，等接上图标提取就删掉。
pub struct Item {
    pub name: &'static str,
    pub hue: f32,
}

/// 一个页面。分页布局里它是顶部一个页签，长卷布局里它是纵向一节。
pub struct Section {
    pub name: &'static str,
    pub items: Vec<Item>,
}

pub struct Store {
    pub sections: Vec<Section>,
}

impl Store {
    pub fn demo() -> Store {
        let sections = [
            ("常用", 26, 200.0),
            ("开发", 33, 150.0),
            ("设计", 18, 275.0),
            ("游戏", 24, 25.0),
            ("系统", 15, 95.0),
        ]
        .into_iter()
        .map(|(name, count, hue)| Section {
            name,
            items: (0..count)
                .map(|i| Item {
                    name: NAME_POOL[i % NAME_POOL.len()],
                    hue: (hue + i as f32 * 11.0) % 360.0,
                })
                .collect(),
        })
        .collect();
        Store { sections }
    }

    pub fn get(&self, section: usize) -> Option<&Section> {
        self.sections.get(section)
    }

    pub fn total_items(&self) -> usize {
        self.sections.iter().map(|s| s.items.len()).sum()
    }
}

/// 演示名字，循环取用；真数据接进来之后整张表删掉。
const NAME_POOL: [&str; 18] = [
    "Notepad",
    "VS Code",
    "Terminal",
    "Figma",
    "Obsidian",
    "Calculator",
    "Steam",
    "Photoshop",
    "Explorer",
    "Spotify",
    "Blender",
    "Docker",
    "Firefox",
    "OBS",
    "Krita",
    "PowerShell",
    "7-Zip",
    "VLC",
];
