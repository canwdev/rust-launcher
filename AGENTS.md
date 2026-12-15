# AGENTS.md

## 项目概览

面向 Windows 的桌面启动器，用 Rust 和 [CPUI](https://github.com/DEEIX-AI/cpui) 编写：窗口由 Rust
直接绘制，CPU 光栅化，没有 WebView、HTML 或前端构建。把程序、文件和文件夹连同图标列在页面里，
单击启动；界面提供两种布局——**分页**（顶部页签 + 单页网格）与**卷轴**（所有页纵向连成一条，页签吸顶）。

`README.md` 面向用户，界面规则见 [`docs/UI.md`](docs/UI.md)，数据规则见 [`docs/DATA.md`](docs/DATA.md)。

当前 MVP、P1（按用户要求不做运行时长/停止进程）与 R0 真窗口验收中的多数项已完成；设置已按 mygo 红框
功能补齐（强调色、程序图标、窗口标题、开机自启动、可配置全局快捷键、窗口位置、滚轮切页、托盘专用、
检查可用性、CLaunch 迁移等），FAB 提供系统常用与运行中的窗口，窗口改为自绘顶栏，条目单击直接启动，
并接入 GitHub 公开 release 自动更新与 Actions 自动构建。真窗口已测首帧/内存/空闲、单实例与关闭到托盘；
资源管理器真实 OLE 拖放、UAC 弹窗、共用数据文件、中文输入法、全局热键实按、多屏高 DPI 仍待手工验收；
打包发布待做。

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

- 分页：顶栏 50（左应用图标+标题，右搜索/设置/窗口按钮）+ 页签行 40 + 网格；页签是按钮，选中项用 `primary()`。
- 卷轴：顶栏 50 + 每节「页签 38 + 网格」纵向排列，节间距 10，页签吸顶；搜索按卷轴布局过滤展示，滚轮自然滚动。
- 吸顶公式、绘制顺序、当前页回写、"只声明可见节" 见 `docs/UI.md`；数字只在 `grid.rs` 定义一次。

## 数据

读写与 mygo 同构的 `launcher-data.json`（`version` / `apps` / `categories` / `settings`，
`slots` 里的 `null` 是空白格），新页面统一叫「新页面」不带序号；规则与兼容策略见 [`docs/DATA.md`](docs/DATA.md)。
数据目录是 `<基准>/rust-launcher-data/`（`launcher-data.json`/`launcher-state.json`；旧 `mygo-launcher-data/` 按需回退读取、保存时只复制引用文件），基准取 `RUST_LAUNCHER_DATA_HOME` → exe 目录 → 当前目录。
启动器偏好（窗口位置/大小/最大化、主题、图标大小、布局）另存同目录的 `launcher-state.json`，
不写进 mygo 数据文件。
坏文件先改名成 `.corrupt-<时间戳>` 留底再以默认数据启动；保存先写 `.tmp` 再 `rename`。
界面上任何"新建/删除"都改内存里的 `store`，由 store 统一落盘（`Launcher::persist`；`--demo` 与测试默认
不落盘），不各自写文件；动作先收集到 `Action`，布局后统一应用。
`--demo` 用内置演示数据（5 节 116 项、无路径），不读数据文件。

## 测试

- 行为测试用 `cpui-test` 的 `Harness`：不开窗口，按角色/文字找控件，也能 `click_at`、`scroll_at`、`key`。
- 128 个离线用例（另 2 个联网更新用例默认忽略）：界面行为 + 6 张快照 + CLaunch 导入 + 图标缓存 + 启动计划 +
  数据读写与旧目录迁移 + 偏好 + 更新 + 桌面集成 + Windows 平台（真抽 `shell32.dll` / Shell 命名空间图标、
  建回收站系统菜单、真 `ShellExecuteExW` 启动）。
  **吸顶、命中、跳转三者是一组**，改其中任何一个都要重跑。搜索是卷轴视图的过滤层，改 `view_cells` /
  `frame_sections` 也要重跑命中与右键测试。
- 快照按系统各存一份（`tests/snapshots/windows/`）：`scroll`、`scroll-sticky`、`paged`、`blank-slots`、
  `dark`、`settings`；
  只比像素，不比抗锯齿差异，换系统要重录。
- 改界面后先看 `.new.png` / `.diff.png` 再重录（`CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots`）；
  这两个文件不进版本库。

## 经验与坑

都是 MVP 期间踩过、值得下次避开的：

- **几何/状态**：格子几何只从 `grid.rs` 的 `cell_rect` / `slot_at` 算；新造控件的 `Bounds()` 是零或上一帧，
  不能用来命中。选中/悬停/偏移/当前节/搜索词/对话框草稿都住在 `Launcher` 上。
- **吸顶与跳转**：吸顶页签必须在滚动区之外、之后声明并按窗口坐标画；偏移在 `children_with_response`
  之后同帧读。点页签跳转的那一帧跳过滚动回写（`pending_scroll` / `jumping`），否则当前页被打回第 1 节。
  先判吸顶页签矩形再判格子；隐藏节留同高空块，整卷总高与滚动条长度才不跳。
- **点击与拖动**：格子的点击用 `Response::clicked()`，不要用原始 `input.pressed`，否则按下准备拖动时
  会先误选中/误启动。外部文件与 `file_dialog_result` 只在每帧第一遍 pass 有值，必须在 `ui()` 开头收下。
- **搜索是视图过滤**：不另做浮层；`view_cells` 存显示顺序、`frame_sections` 记录显示节对应的原页面，
  `CellRef` 始终是原始 `(section, slot)`，这样右键/编辑/删除/换位不用写第二套逻辑。搜索框聚焦时
  CPUI 把上下/回车算输入框按键，`ui.key_pressed` 读不到，要读 `ui.input().keys` 且只在搜索框
  `Response::focused()` 且搜索中时走结果导航。
- **动作与落盘**：菜单/对话框动作先收集进 `Action`，布局后统一改 `store` 再原子保存，不在画格子的
  闭包里改集合。`Launcher::persist` 为假时（`--demo`、测试）绝不写盘；写失败或启动失败走
  `report_error`（状态栏 + toast），不回滚内存。
- **桌面集成**：单实例按安装目录哈希划分（同目录单实例、不同目录可多开，参考 MyGo），必须在创建窗口前 `SingleInstance::acquire`，被转发的启动直接退出；窗口去掉 `WS_MAXIMIZEBOX` 避免 MyGo 窗口查找误认。关闭到托盘时
  `close_requested` 里不能直接隐藏，先设 `hide_requested` 用保存的 `Waker::wake()` 叫醒 `update` 再
  `app.hide_window(Window::MAIN)`；返回 `false` 才能留住窗口。再次显示窗口统一走
  `desktop::window_options(&prefs)`。
- **偏好与数据分开**：窗口位置/大小/最大化、主题、强调色、图标大小、布局、滚轮切页（仅分页布局）、托盘专用、
  全局快捷键、窗口标题、窗口位置偏好只写 `launcher-state.json`；不要把启动器私有字段加进 mygo 的
  `launcher-data.json`。主数据里的 `background_on_close` / `always_on_top` / `auto_hide` / `absolute_paths`
  由设置面板改并随主数据保存；开户自启动读写注册表 Run 项。`--demo` 不写偏好。
- **Shell 与图标**：Shell 菜单/属性/打开所在文件夹全在后台线程（界面只发 `Action`）；`IContextMenu`/`IShellFolder`
  等 vtable 手写按顺序抄 mygo；自定义图标收进 `custom-icons/`、自动更新写 `cached-icons/`，都是和 mygo 同形的 PNG。
  网址/`shell:`/`::{CLSID}` 不按基准目录解析。
- **CPUI 测试细节**：测试里若自己 `ctx.set_themes(Theme::light(), Theme::dark())`，记得也把主题
  `motion` 设 0，否则对话框/菜单淡入需要推进时间才出现；按角色找控件前先确认它在模态层内。
- **图标与平台**：`Key::of()` 会 stat 真实文件，图标测试用确定路径或不存在路径；后台线程只回传
  RGBA 与 key，`Bitmap` 归 `App` 所有，抽不出就画占位不卡界面。Win32 集中在 `platform/windows.rs`，
  非 Windows 保留 `other.rs` 桩。`windows-sys 0.61` 的 `CoInitializeEx` 第二参要显式转 `u32`，
  `SHELLEXECUTEINFOW` 用 `zeroed` 再填 `cbSize`，`IShellLinkW`/`IPersistFile` 手写 vtable 要配 RAII。
- **文案**：布局统一叫「卷轴」（不是长卷），新页面统一叫「新页面」不带序号；顶栏不写品牌/统计/
  「切到…布局」等解释性文案，操作结果只在有结果时出现。搜索实现不参考 mygo launcher。
- **快照与门禁**：改界面后先看 `.new.png` / `.diff.png` 再 `CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots`，
  `.new.png` / `.diff.png` 不进库；`cargo clippy --all-targets` 必须无警告；`cargo fmt` 后注意别把无关文件
  的旧格式带进 diff。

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
src/prefs.rs     启动器偏好：窗口、主题/强调色、程序图标、快捷键、标题、滚轮切页等
src/claunch.rs   从 CLaunch.ini 导入页面
src/updater.rs   GitHub 公开 release 自动更新（检查/下载/校验/退出后替换重启）
src/updater/update.ps1  退出后替换 exe 并重启的 PowerShell 脚本
.github/workflows CI 与 tag 自动构建/发布
scripts/         dev.cmd / build.cmd（.winc/run.json 调用它们）
.winc/run.json   dev 与 build 两个运行配置
docs/UI.md       布局、几何、吸顶、测试
docs/DATA.md     数据文件字段、读写规则与兼容策略
tests/snapshots/ 界面参考图（按系统分目录）
```
