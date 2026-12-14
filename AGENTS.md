# AGENTS.md

## 项目概览

面向 Windows 的桌面启动器，用 Rust 和 [CPUI](https://github.com/DEEIX-AI/cpui) 编写：窗口由 Rust
直接绘制，CPU 光栅化，没有 WebView、HTML 或前端构建。把程序、文件和文件夹连同图标列在页面里，
单击启动；界面提供两种布局——**分页**（顶部页签 + 单页网格）与**卷轴**（所有页纵向连成一条，页签吸顶）。

`README.md` 面向用户，选型、计划、现状与交接见 [`docs/MVP.md`](docs/MVP.md)，界面规则见 [`docs/UI.md`](docs/UI.md)，数据规则见 [`docs/DATA.md`](docs/DATA.md)。

当前是 MVP（M0–M5）代码完成：布局与几何、真实数据读写、图标抽取、启动、拖放与右键增删改、
顶栏搜索复用卷轴、`Tab`/`PgUp`/`PgDn`、单实例/全局快捷键/托盘/关闭到托盘/窗口位置、主题与空状态/
错误提示均已落地。真窗口已测首帧/内存/空闲、单实例与关闭到托盘；资源管理器真实 OLE 拖放、UAC 弹窗、
共用数据文件、中文输入法与全局热键实按待手工验收。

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

- 依赖：`cpui`（固定 `=0.3.0`）、`cpui-desktop`（固定 `=0.3.0`，单实例、托盘、全局快捷键）、
  `serde` + `serde_json`，仅 Windows 的 `windows-sys 0.61`（图标、`.lnk`、`ShellExecuteExW`）。
- 单 crate，模块见目录结构；拆 crate 等到编译超过 30 秒再说。

## 界面

界面是 CPUI 的**立即模式**：`ui()` 在每次输入后重跑，界面是状态的函数。这与 mygo 0.x 的
「每帧重建」同类，但 CPUI 只重画脏区，空闲不画帧。照 0.x 的写法写，按 mygo 1.0 的规矩审：

1. **几何自己算**：`grid.rs` 的 `cell_rect` / `slot_at` 是唯一真相，绘制与命中共用，不读控件 bounds。
2. **格子的键是槽位下标**，页面的键是节下标；空白也是槽位（`slots` 里的 `null`）。
3. **状态唯一且住在 `Launcher` 上**：选中、悬停、偏移、当前节、图标档位；不在 `ui()` 里造临时状态。
4. **结构变了才换数据**：悬停/选中只改一个 `Option<CellRef>`。
5. **覆盖层按窗口坐标画**：吸顶页签在滚动区之外声明，且在滚动区之后声明（后声明在上面）。

## 布局

- 分页：顶栏 50 + 页签行 40 + 网格；页签是按钮，选中项用 `primary()`。
- 卷轴：顶栏 50 + 每节「页签 38 + 网格」纵向排列，节间距 10，页签吸顶；顶栏常驻搜索框，输入即按卷轴布局过滤展示。
- 吸顶公式、绘制顺序、当前页回写、"只声明可见节" 见 `docs/UI.md`；数字只在 `grid.rs` 定义一次。

## 数据

读写与 mygo 同构的 `go-launcher-data.json`（`version` / `apps` / `categories` / `settings`，
`slots` 里的 `null` 是空白格），新页面统一叫「新页面」不带序号；规则与兼容策略见 [`docs/DATA.md`](docs/DATA.md)。
数据目录是 `<基准>/mygo-launcher-data/`，基准取 `RUST_LAUNCHER_DATA_HOME` → exe 目录 → 当前目录。
启动器偏好（窗口位置/大小/最大化、主题）另存同目录的 `rust-launcher-state.json`，不写进 mygo 数据文件。
坏文件先改名成 `.corrupt-<时间戳>` 留底再以默认数据启动；保存先写 `.tmp` 再 `rename`。
界面上任何"新建/删除"都改内存里的 `store`，由 store 统一落盘（`Launcher::persist`；`--demo` 与测试默认
不落盘），不各自写文件；动作先收集到 `Action`，布局后统一应用。
`--demo` 用内置演示数据（5 节 116 项、无路径），不读数据文件。

## 测试

- 行为测试用 `cpui-test` 的 `Harness`：不开窗口，按角色/文字找控件，也能 `click_at`、`scroll_at`、`key`。
- 54 个用例：26 个界面行为 + 4 张快照 + 3 个图标缓存 + 5 个启动计划 + 10 个数据读写 + 2 个偏好 +
  2 个桌面集成 + 2 个 Windows 平台（真抽 `shell32.dll` 图标、真 `ShellExecuteExW` 启动）。
  **吸顶、命中、跳转三者是一组**，改其中任何一个都要重跑。搜索是卷轴视图的过滤层，改 `view_cells` /
  `frame_sections` 也要重跑命中与右键测试。
- 快照按系统各存一份（`tests/snapshots/windows/`）：`scroll`、`scroll-sticky`、`paged`、`blank-slots`；
  只比像素，不比抗锯齿差异，换系统要重录。
- 改界面后先看 `.new.png` / `.diff.png` 再重录（`CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots`）；
  这两个文件不进版本库。

## 变更日志

`CHANGELOG.md`：面向用户的变化写在「界面」「修复」，工程变化单列在「工程」；一条一行说清
"以前怎样、现在怎样"，不写「优化了若干细节」。

## Git

- 不自动提交、不自动推送，改完停下汇报；用户明确要求时才 `git commit`。
- 提交信息用中文概述 + 一句影响面，例如 `卷轴布局：页签吸顶与跳节`。

## 目录结构

```text
src/main.rs      入口：窗口选项、--demo 与 cpui::run
src/app.rs       状态、App 实现、两种布局、命中、键盘、测试
src/grid.rs      几何与三档尺寸
src/store.rs     数据：mygo 同构 JSON 的读写、坏文件留底、路径解析
src/icons.rs     图标：LRU 位图缓存（按路径+修改时间）与后台线程
src/launch.rs    启动：条目 → 目标/参数/目录/提权
src/platform/    Win32 集中处（windows.rs），非 Windows 走 other.rs 桩
src/desktop.rs   单实例、全局快捷键、托盘、内置图标、窗口选项
src/prefs.rs     启动器偏好：窗口位置/大小/最大化与主题
scripts/         dev.cmd / build.cmd（.winc/run.json 调用它们）
.winc/run.json   dev 与 build 两个运行配置
docs/MVP.md      选型、里程碑、现状与交接
docs/UI.md       布局、几何、吸顶、测试
docs/DATA.md     数据文件字段、读写规则与兼容策略
tests/snapshots/ 界面参考图（按系统分目录）
```
