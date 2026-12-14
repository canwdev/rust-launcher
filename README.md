# Rust Launcher

用 Rust 和 [CPUI](https://github.com/DEEIX-AI/cpui) 写的 Windows 桌面启动器，原生界面、CPU 渲染，无 WebView。

<p align="center">
  <img src="docs/screenshot.png" alt="长卷布局：页签吸顶，下面是各页网格" width="920" />
</p>

## 两种布局

- **分页**：顶部一排页签，下面一页网格；点页签或按 `1~9` 切页。
- **长卷**：所有页纵向连成一条，每节「页签 + 网格」，页签滚到顶部就吸住（像 CSS sticky），
  滚过一节就进入下一节；点吸顶页签跳到那一节。适合页多、想一路滚过去找东西。

同一份数据，顶栏按钮或 `Ctrl+L` 随时切换，不迁移、不改文件。

## 功能（M0）

- 网格：小 / 中 / 大三档图标（30 / 40 / 54），名称最多两行，列数随窗口宽度重算
- 选中与悬停、方向键在网格里移动、`Enter` 启动（M1 接 `ShellExecuteEx`）
- 状态栏提示当前操作；顶栏显示节数与项数

## 快捷键

| 键 | 作用 |
| --- | --- |
| `Ctrl+L` | 切换分页 / 长卷 |
| `1~9` | 分页切页；长卷跳到第 n 节 |
| 方向键 | 移动选中 |
| `Enter` | 启动选中项 |

## 构建

需要 Rust 1.100+。

```sh
scripts\dev.cmd            # 开发运行（debug；scripts\dev.cmd release 测发布版）
scripts\build.cmd          # 发布构建 → build\rust-launcher.exe
cargo test                 # 无头界面测试（不开窗口）
```

## 状态

M0：两种布局、几何、命中与吸顶已跑通，数据是演示数据。真实数据（读 mygo 的
`go-launcher-data.json`）、图标提取、启动、拖入、搜索、托盘与全局快捷键在 M1–M4。
计划与选型依据见 [`docs/MVP.md`](docs/MVP.md)。

## 许可

MIT
