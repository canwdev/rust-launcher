# AGENTS.md

## 项目概览

面向 Windows 的桌面启动器，用 Rust 和 [CPUI](https://github.com/DEEIX-AI/cpui) 编写：窗口由 Rust
直接绘制，CPU 光栅化，没有 WebView、HTML 或前端构建。把程序、文件和文件夹连同图标列在页面里，
单击启动；界面提供两种布局——**分页**（顶部页签 + 单页网格）与**长卷**（所有页纵向连成一条，页签吸顶）。

`README.md` 面向用户，选型与范围见 [`docs/MVP.md`](docs/MVP.md)，界面规则见 [`docs/UI.md`](docs/UI.md)。

当前是 M0：两种布局与几何已跑通，数据是演示数据；真实数据、图标、启动在 M1。

## 语言

- 仓库文档一律中文（`README.md`、`CHANGELOG.md`、`AGENTS.md`、`docs/`），命令、标识符和
  API 名称保持原文。
- 代码注释不限语言，同一文件内保持一致；界面文案目前直接写在 `app.rs`，中文化。

## 工具链

Rust 1.100+（`edition 2024`），CPUI 固定小版本，不要写成浮动版本。

```sh
scripts\dev.cmd                       # 开发运行（debug；加 release 用发布构建）
scripts\build.cmd                     # 发布构建 → build\rust-launcher.exe，打印大小
cargo test                             # 无头界面测试 + 快照
cargo clippy --all-targets             # 门禁：无警告
CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots   # 改了界面后重录参考图
```

`.winc/run.json` 里的 dev / build 两个配置就是前两条，命令转发到 `scripts/`，别在两处各写一份构建步骤。
自动重启没有内置：`cargo install cargo-watch` 后用 `cargo watch -x run`。

- 依赖只有 `cpui`；`cpui-desktop`（单实例、托盘、全局快捷键）在 M4 接入，别提前加。
- 单 crate、四个模块，全量编译约 2 秒；拆 crate 等到编译超过 30 秒再说。

## 界面

界面是 CPUI 的**立即模式**：`ui()` 在每次输入后重跑，界面是状态的函数。这与 mygo 0.x 的
「每帧重建」同类，但 CPUI 只重画脏区，空闲不画帧。照 0.x 的写法写，按 mygo 1.0 的规矩审：

1. **几何自己算**：`grid.rs` 的 `cell_rect` / `slot_at` 是唯一真相，绘制与命中共用，不读控件 bounds。
2. **格子的键是槽位下标**，页面的键是节下标；空白也是槽位（M1 接 mygo 数据后）。
3. **状态唯一且住在 `Launcher` 上**：选中、悬停、偏移、当前节、图标档位；不在 `ui()` 里造临时状态。
4. **结构变了才换数据**：悬停/选中只改一个 `Option<CellRef>`。
5. **覆盖层按窗口坐标画**：吸顶页签在滚动区之外声明，且在滚动区之后声明（后声明在上面）。

## 布局

- 分页：顶栏 50 + 页签行 40 + 网格；页签是按钮，选中项用 `primary()`。
- 长卷：顶栏 50 + 每节「页签 38 + 网格」纵向排列，节间距 10，页签吸顶。
- 吸顶公式、绘制顺序、当前页回写、"只声明可见节" 见 `docs/UI.md`；数字只在 `grid.rs` 定义一次。

## 数据

M0 用 `model.rs` 的演示数据（5 节 116 项）。M1 换成与 mygo 同构的
`go-launcher-data.json`（`version` / `apps` / `categories` / `settings`，`slots` 里的 `null` 是空白格），
读写规则与兼容策略见 `docs/DATA.md`（M1 补）。界面上任何"新建/删除"都改内存里的 store，
由 store 统一落盘，不各自写文件。

## 测试

- 行为测试用 `cpui-test` 的 `Harness`：不开窗口，按角色/文字找控件，也能 `click_at`、`scroll_at`、`key`。
- 5 个行为用例 + 3 张快照；**吸顶、命中、跳转三者是一组**，改其中任何一个都要重跑。
- 快照按系统各存一份（`tests/snapshots/windows/`）；只比像素，不比抗锯齿差异，换系统要重录。
- 改界面后先看 `.new.png` / `.diff.png` 再重录；这两个文件不进版本库。

## 变更日志

`CHANGELOG.md`：面向用户的变化写在「界面」「修复」，工程变化单列在「工程」；一条一行说清
"以前怎样、现在怎样"，不写「优化了若干细节」。

## Git

- 不自动提交、不自动推送，改完停下汇报；用户明确要求时才 `git commit`。
- 提交信息用中文概述 + 一句影响面，例如 `长卷布局：页签吸顶与跳节`。

## 目录结构

```text
src/main.rs      入口：窗口选项与 cpui::run
src/app.rs       状态、App 实现、两种布局、命中、键盘、测试
src/grid.rs      几何与三档尺寸
src/model.rs     演示数据（M1 → store.rs）
scripts/         dev.cmd / build.cmd（.winc/run.json 调用它们）
.winc/run.json   dev 与 build 两个运行配置
docs/MVP.md      选型与 MVP 计划
docs/UI.md       布局、几何、吸顶、测试
tests/snapshots/ 界面参考图（按系统分目录）
```
