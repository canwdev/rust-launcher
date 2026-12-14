# Rust Launcher · 计划与交接

状态：M0–M5 代码完成，MVP 收尾；真窗口已测首帧/内存/空闲/图标/启动/单实例/关闭到托盘，其余手工验收见下表。日期：2026-12-14。

## 结论

| 项 | 结论 |
| --- | --- |
| 界面框架 | **CPUI 0.3**（`cpui = "=0.3.0"`，CPU 光栅化、立即模式），不要换成 gpui / iced / egui |
| 布局 | **分页 / 卷轴**两种，同一份数据；卷轴默认，每节「页签 + 网格」纵向相连，页签吸顶 |
| 搜索 | **顶栏常驻输入框**，输入即用卷轴布局按节过滤结果（不另做浮层），复用格子的点击/右键/键盘 |
| 桌面集成 | `cpui-desktop`：单实例、`Ctrl+Shift+Space` 全局快捷键、托盘、关闭到托盘；偏好另存 `rust-launcher-state.json` |
| 架构 | **mygo 0.x 的写法 + mygo 1.0 的纪律**：`ui()` 每次输入重跑，但几何、状态、缓存按硬规则办 |
| 后续界面风格 | 参考 `D:\Projects\test\Winc\`（CPUI + 自绘控件），先读其界面与主题实现 |
| 数据 | 与 mygo 同构的 `go-launcher-data.json`，字段与规则见 [`DATA.md`](DATA.md) |

选型依据：CPUI 空窗 28 MB / 52–69 ms 出窗 / 全帧 0.093 ms，依赖树 182 行、本机首次 release 1 分 35 秒；
GPUI（Argus 路线）空窗 52 MB（大窗 138 MB）、2.0 ms/帧、依赖树 933 行、首次 release 5 分 50 秒，
还需要 vendor `gpui-pre` 并维护补丁。启动器是常驻、热键唤出的工具，不需要 GPU 图表与重型控件生态。

## 硬规则

完整版见 [`UI.md`](UI.md) 与 [`DATA.md`](DATA.md)，改动时守住这些：

1. 几何只在 `src/grid.rs` 算（`cell_rect` / `slot_at`），绘制与命中共用，不读控件 bounds。
2. 格子的键是**槽位下标**，空白也占槽位（`slots` 里的 `null`）；页面按节下标。
3. 选中、悬停、偏移、当前节、图标档位都住在 `Launcher` 上，不在 `ui()` 里造临时状态。
4. 结构变了才换数据；悬停/选中只改一个 `Option<CellRef>`。
5. 吸顶页签画在滚动区之外、在滚动区之后声明；偏移在同一帧 `children_with_response` 之后读。
6. 点页签跳转的那一帧跳过滚动回写（`pending_scroll` / `jumping`），否则当前页被打回第 1 节。
7. 卷轴只声明与视口相交的节，其余留同高空块，整卷总高与滚动条长度不变。
8. Win32 代码只在 `src/platform/windows.rs`，非 Windows 走 `src/platform/other.rs` 的桩。
9. 改 `store` 的动作先收集、布局结束后统一应用（`Action`），再由 store 原子落盘；不在画格子的闭包里改集合。
10. 搜索是同一套卷轴视图的过滤视图：`view_cells` / `frame_sections` 把显示位置映射回原来的 `CellRef`，
    点击、右键、编辑、删除仍落到真实槽位；清空搜索回到原来的分页或卷轴布局。
11. 顶栏不写解释性文案（不显示品牌、节数项数、「切到…布局」之类）；控件自解释，操作结果只在需要时出现。
12. 启动器偏好（窗口位置/大小/最大化、主题）另存 `rust-launcher-state.json`，不写入 mygo 的 `go-launcher-data.json`；
    `mygo` 数据文件里的 `background_on_close` / `always_on_top` 只由设置对话框改并随主数据保存。

## 里程碑

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| M0 | 两种布局、几何、命中、吸顶、行为与快照测试 | 已完成 |
| M1 | `store`（JSON 读写/坏文件留底/原子保存）、图标 LRU + 后台抽取、`ShellExecuteExW` / `.lnk` / UAC、`--demo` | **真窗口已测；UAC 弹窗待手验** |
| M2 | OLE 拖入、落点、空白格投放、拖动换位、右键增删改，写侧接界面 | **代码完成；真窗口拖放待手验** |
| M3 | 顶栏输入框 + 卷轴结果复用（名称/路径过滤、方向键、回车）；`PgUp/PgDn`、`Tab` | 已完成 |
| M4 | 单实例、全局快捷键、托盘、关闭到托盘、窗口位置 | 已完成（真窗口验了单实例与关闭到托盘） |
| M5 | 主题（浅/深/跟随）、空状态、错误提示、文档定稿 | 已完成 |

P0 范围仍是 9 项：主窗口、三档网格、mygo JSON 数据、添加（拖入/图标/空槽）、启动、搜索、页面管理、
窗口行为（托盘/热键/单实例）、卷轴。以下先不做：计时与停止进程、特殊条目（回收站/此电脑等）、
原生右键菜单/属性页、图标选择器、CLaunch 迁移、Mica/亚克力、多语言、自动更新与安装包、
触屏手势、文件夹展开、全局搜索窗口、截图对照测试。

验收指标：首帧 ≤ 150 ms；空数据常驻 ≤ 40 MB、5 页 × 75 项全缓存 ≤ 60 MB；空闲 5 秒 0 帧；
滚动 p95 ≤ 1–2 ms/帧；吸顶抖动 0 px；搜索 2,000 项 ≤ 5 ms；热键唤出 ≤ 100 ms。
图标缓存按「路径 + 修改时间」LRU，上限 256 张（64×64 约 4 MB）。

## 现状

- 无头测试：`cargo test` **54 个用例全部通过**（26 个界面行为 + 4 张快照 + 3 个图标 + 5 个启动 +
  10 个数据 + 2 个偏好 + 2 个桌面 + 2 个 Windows 平台）。平台用例真的抽 `shell32.dll` 的图标、
  真的用 `ShellExecuteExW` 启动一次 `cmd /c exit 0`。
- `cargo clippy --all-targets` 无警告；`cargo build --release` 通过；`scripts\build.cmd` 产物
  `build\rust-launcher.exe` 为 **5,642,752 字节**。
- 快照在 `tests/snapshots/windows/`：`scroll.png`、`scroll-sticky.png`、`paged.png`、`blank-slots.png`。
- 真窗口（release）已测：`--demo` 出窗 139–150 ms（CPUI trace：首帧 47 ms / 出窗 70 ms），常驻
  **19.9 MB**（启动 1 秒时 26.8 MB，之后收回），空闲 5 秒 CPU 0 ms；真实数据 5 页 × 75 项（11 个
  去重图标，375 槽位）常驻 **22.7 MB**（1 秒时 29.6 MB），空闲 5 秒 CPU 0 ms，读取不产生留底文件。
- 真窗口（release）另测：单实例第二次启动立即退出且把已有窗口叫到前面；关闭主窗口后进程留在托盘、
  主窗口 `IsWindowVisible=false` 且写入 `rust-launcher-state.json`，再次启动把窗口恢复可见。
- 仓库：`master`，M1 提交 `85baa2d`，M2/M3 提交 `77f97f7` / `ef600e8`；M4/M5 与文档改动未推送。

代码结构：

```text
src/main.rs      入口、窗口选项、--demo
src/app.rs       状态、两种布局、命中、键盘、测试
src/grid.rs      几何与三档尺寸
src/store.rs     数据：mygo 同构 JSON、坏文件留底、路径解析
src/icons.rs     图标：LRU 位图缓存 + 后台线程
src/launch.rs    启动计划：目标 / 参数 / 工作目录 / 提权
src/platform/    Win32 集中处（windows.rs），非 Windows 走 other.rs 桩
src/desktop.rs   桌面集成：单实例、全局快捷键、托盘、内置图标、窗口选项
src/prefs.rs     启动器偏好：窗口位置/大小/最大化与主题（rust-launcher-state.json）
docs/MVP.md      本文：结论、规则、里程碑、现状与交接
docs/UI.md       布局、几何、吸顶、键盘、测试
docs/DATA.md     数据位置、字段、读写规则与兼容策略
```

数据目录：`<基准>\mygo-launcher-data\go-launcher-data.json`，基准依次取 `RUST_LAUNCHER_DATA_HOME` →
exe 所在目录 → 当前目录。坏文件改名 `.corrupt-<时间戳>` 留底后以默认数据启动；保存先写 `.tmp` 再 `rename`。
`--demo` 用演示数据开窗，不读数据文件、不起图标线程。与 mygo **不要同时打开**同一份数据文件。
启动器自己的窗口位置/大小/最大化与主题另存同目录的 `rust-launcher-state.json`，不修改 mygo 数据格式。

## 还没验的

| 项 | 现状 | 何时 |
| --- | --- | --- |
| UAC 提权弹窗与 `.lnk` 真条目 | 平台单测验了 `open` 与图标抽取；`runas` 弹窗未自动点 | 手工真窗口验收 |
| 与 mygo 共用数据文件 | 两边同时改会互相覆盖，先复制数据 | 手工真窗口验收 |
| 从资源管理器真实拖入（OLE） | 界面接的是 CPUI `dropped_files` / `files_hovering`；无头测试注入了落点与文件，真 OLE 鼠标拖放未做 | 手工真窗口验收 |
| 中文输入法 | 搜索框与对话框输入框都走 CPUI 的 IME，还未真机试 | 手工真窗口验收 |
| 全局热键实际按键 | 已注册 `Ctrl+Shift+Space` 并有错误兜底，未在真桌面手动按一次 | 手工真窗口验收 |
| 自绘标题栏 / Mica 材质 | 保持系统标题栏；材质强化不在 MVP 范围 | 后续 |

## 下一步

MVP（M0–M5）代码与文档已收尾，后续工作是手工真窗口验收（UAC、资源管理器真实 OLE 拖放、与 mygo 共用
数据文件、中文输入法、全局热键按键），再按需要做 MVP 外的增强。

## 踩过的坑

- 点页签跳转那一帧偏移还没生效，若当帧回写当前节会打回第 1 节：跳转帧跳过回写。
- 吸顶偏移必须在 `children_with_response` 之后同一帧读，且页签要画在滚动区之外。
- 先判吸顶页签矩形再判格子，否则点标题会选中下面的格子。
- 隐藏节要留同高空块，否则整卷高度与滚动条长度会跳。
- 改界面后用 `CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots` 重录（先看 `.new.png` / `.diff.png`，
  这两个文件不进版本库）。
- `Key::of()` 会 stat 真实文件；图标测试要么用 `Key::of(path)`，要么用确定不存在的路径。
- `windows-sys 0.61` 的 `CoInitializeEx` 第二参是 `u32`，要显式转换；`SHELLEXECUTEINFOW` 用 `zeroed`
  再填 `cbSize`；`IShellLinkW` / `IPersistFile` 的手写 vtable 与 RAII 包装在 `platform/windows.rs`。
- 写侧已在 M2 接到界面；`--demo` 与测试用 `Launcher::persist = false`，别让测试写到当前目录。
- 后台线程只回传 RGBA 与 key，`Bitmap` 归 `App` 所有；起不了线程或抽不出图标都只画占位，不卡界面。
- CPUI 的 `dropped_files` / `file_dialog_result` 只在第一遍 pass 有值，后面的 pass 已清空；要在 `ui()`
  开头收下，别等布局完再读。
- 单元格点击用 `Response::clicked()`，不要用原始 `input.pressed`：否则按下开始拖动时会先误启动/误选中。
- 菜单、对话框的动作（增删改、开框）先放进 `Action`，布局完统一改 `store` 再落盘；避免在画格子的
  闭包里改集合，也让「保存失败」只在状态栏说一句。
- 搜索框聚焦时 CPUI 把上下、回车都算输入框按键，`ui.key_pressed` 读不到；读 `ui.input().keys` 并只在
  搜索框 `Response::focused()` 且搜索中时走结果导航，鼠标点开后仍走普通键盘分支。
- 搜索只换显示层：`view_cells` 存显示顺序、`frame_sections` 记它属于哪个页面，`CellRef` 仍是原始槽位，
  所以右键/编辑/删除不用为搜索写第二套逻辑。
- 关窗口到托盘：`close_requested` 不能当场隐藏（当天没有 `AppControl`），先设 `hide_requested` 再用
  `Waker::wake()` 叫醒 `update` 去 `app.hide_window(Window::MAIN)`；返回 `false` 才能真正留住窗口。
- 设置的测试里改过主题要先给测试 `Theme` 也把 `motion` 设 0，否则对话框淡入要求推进时间。
- 重启/再次打开窗口用 `desktop::window_options(&prefs)`，不要在 `ui()` 里另写一份默认窗口选项。

## 验证与参考

```sh
scripts\dev.cmd                            # 开发运行（debug）
scripts\build.cmd                          # 发布构建 → build\rust-launcher.exe
cargo run -- --demo                        # 演示数据开窗，不读数据文件
cargo test                                 # 无头测试（不开窗口）
cargo clippy --all-targets                 # 门禁：无警告
CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots  # 重录参考图
```

参考仓库：`D:\Projects\test\Winc`（后续界面设计风格参考）、`D:\Projects\test\cpui`（框架源码）、
`D:\Projects\test\Argus`（GPUI 对照）、`D:\Projects\dev\mygo-launcher`（数据与启动参考）。
