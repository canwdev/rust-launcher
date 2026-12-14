# Rust Launcher · 计划与交接

状态：M1 代码完成（真窗口待验）。日期：2026-12-14。

## 结论

| 项 | 结论 |
| --- | --- |
| 界面框架 | **CPUI 0.3**（`cpui = "=0.3.0"`，CPU 光栅化、立即模式），不要换成 gpui / iced / egui |
| 布局 | **分页 / 长卷**两种，同一份数据；长卷默认，每节「页签 + 网格」纵向相连，页签吸顶 |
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
7. 长卷只声明与视口相交的节，其余留同高空块，整卷总高与滚动条长度不变。
8. Win32 代码只在 `src/platform/windows.rs`，非 Windows 走 `src/platform/other.rs` 的桩。

## 里程碑

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| M0 | 两种布局、几何、命中、吸顶、行为与快照测试 | 已完成 |
| M1 | `store`（JSON 读写/坏文件留底/原子保存）、图标 LRU + 后台抽取、`ShellExecuteExW` / `.lnk` / UAC、`--demo` | **代码完成，真窗口待验** |
| M2 | OLE 拖入、落点、空白格投放、拖动换位、右键增删改，写侧接界面 | 未开始 |
| M3 | 搜索浮层（五级排序、方向键、回车）、`PgUp/PgDn`、`Tab` | 未开始 |
| M4 | 单实例、全局快捷键、托盘、关闭到托盘、窗口位置 | 未开始 |
| M5 | 主题（浅/深/跟随）、空状态、错误提示、文档定稿 | 未开始 |

P0 范围仍是 9 项：主窗口、三档网格、mygo JSON 数据、添加（拖入/图标/空槽）、启动、搜索、页面管理、
窗口行为（托盘/热键/单实例）、长卷。以下先不做：计时与停止进程、特殊条目（回收站/此电脑等）、
原生右键菜单/属性页、图标选择器、CLaunch 迁移、Mica/亚克力、多语言、自动更新与安装包、
触屏手势、文件夹展开、全局搜索窗口、截图对照测试。

验收指标：首帧 ≤ 150 ms；空数据常驻 ≤ 40 MB、5 页 × 75 项全缓存 ≤ 60 MB；空闲 5 秒 0 帧；
滚动 p95 ≤ 1–2 ms/帧；吸顶抖动 0 px；搜索 2,000 项 ≤ 5 ms；热键唤出 ≤ 100 ms。
图标缓存按「路径 + 修改时间」LRU，上限 256 张（64×64 约 4 MB）。

## 现状

- 无头测试：`cargo test` **28 个用例全部通过**（9 个界面行为 + 4 张快照 + 3 个图标 + 5 个启动 + 7 个数据）。
- `cargo clippy --all-targets` 无警告；`cargo build --release` 通过；`scripts\build.cmd` 产物
  `build\rust-launcher.exe` 为 **4,972,544 字节**。
- 快照在 `tests/snapshots/windows/`：`scroll.png`、`scroll-sticky.png`、`paged.png`、`blank-slots.png`。
- 仓库：`master`，HEAD 仍是 `d8636c9`（M0 初始提交）；M1 与文档改动均未提交、未推送。

代码结构：

```text
src/main.rs      入口、窗口选项、--demo
src/app.rs       状态、两种布局、命中、键盘、测试
src/grid.rs      几何与三档尺寸
src/store.rs     数据：mygo 同构 JSON、坏文件留底、路径解析
src/icons.rs     图标：LRU 位图缓存 + 后台线程
src/launch.rs    启动计划：目标 / 参数 / 工作目录 / 提权
src/platform/    Win32 集中处（windows.rs），非 Windows 走 other.rs 桩
docs/MVP.md      本文：结论、规则、里程碑、现状与交接
docs/UI.md       布局、几何、吸顶、键盘、测试
docs/DATA.md     数据位置、字段、读写规则与兼容策略
```

数据目录：`<基准>\mygo-launcher-data\go-launcher-data.json`，基准依次取 `RUST_LAUNCHER_DATA_HOME` →
exe 所在目录 → 当前目录。坏文件改名 `.corrupt-<时间戳>` 留底后以默认数据启动；保存先写 `.tmp` 再 `rename`。
`--demo` 用演示数据开窗，不读数据文件、不起图标线程。与 mygo **不要同时打开**同一份数据文件。

## 还没验的

| 项 | 现状 | 何时 |
| --- | --- | --- |
| 首帧时间、常驻内存 | 无头测试只验行为与像素 | 真窗口验收 |
| 图标抽取（exe / dll / `.lnk` / 文件夹 / 网络盘） | 只有无头测试，Win32 路径没跑过 | 真窗口验收；占位先显示、后台补 |
| 启动与 UAC（`open` / `runas`、参数、工作目录、`.lnk`） | 只有 `plan()` 纯函数测试 | 真窗口 + 真条目 |
| 与 mygo 共用数据文件 | 两边同时改会互相覆盖 | 真窗口验收：先复制数据 |
| 从资源管理器拖入（OLE） | 需真窗口与 `IDropTarget` | M2；不过就按选型退路换 GPUI |
| 中文输入法 | 搜索框还没做 | M3 |
| 自绘标题栏 + 拖放共存 | 未实装标题栏拖动/双击最大化 | M2 |

## 下一步（暂不推进）

当前先停下，不改代码。恢复推进时按顺序：

1. 做 M1 真窗口验收并记录数字（首帧、常驻内存、真实图标、启动/UAC、共用数据文件）。
2. **设计风格参考 `D:\Projects\test\Winc\`**，再进入 M2：OLE 拖入、落点、空白格投放、拖动换位、
   右键增删改，并把 `Store::save` / `stored` 的写侧接到界面。
3. 再按 M3 → M4 → M5 推进。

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
- `Store` 的写侧（`save` / `stored` / `version`）在 M2 接界面前靠 `#[allow(dead_code)]` 压着，别删。
- 后台线程只回传 RGBA 与 key，`Bitmap` 归 `App` 所有；起不了线程或抽不出图标都只画占位，不卡界面。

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
