# Rust Launcher · MVP 计划

状态：调研完成，未开始编码。日期：2026-12-14。

本文先回答两个选型问题（界面框架、参考哪支 mygo），再给出 MVP 的范围、数据模型、目录结构与里程碑。
写法与取舍照 MyGo Launcher 的 `AGENTS.md`：先给结论和可核对的数字，再给规则与理由。

## 结论

| 问题 | 结论 |
| --- | --- |
| 界面框架 | **CPUI 0.3**（`cpui` + `cpui-desktop`） |
| 布局 | **分页 / 长卷**两种，同一份数据：长卷把每一页连成纵向一节，页签吸顶（3.0 节） |
| 架构参考 | **0.x 的编程模型 + 1.0 的纪律**：立即模式的 `ui()`，但几何、缓存、状态与结构变化按 1.0 的规矩办 |
| MVP 规模 | 9 项 P0 功能，约 5.5 个工作日；12 项明确不做 |
| 参考实现 | `mygo-launcher` 的 `src/store.go`、`src/items.go`、`src/view_grid.go`、`src/view_search.go`、`src/launch_windows.go` |

参考项目已克隆到 `D:\Projects\test\`：`Argus`（GPUI）、`Winc`（CPUI）、`cpui`（框架源码，为核对平台能力额外克隆）。

## 一、调研

### 1.1 三个项目的实测规模

| 项目 | 界面技术 | 规模（Rust 行数） | 关键数字 |
| --- | --- | --- | --- |
| Argus | GPUI Kit 0.12 + `gpui-pre` 0.3.15（vendor 后打补丁） | `src-gpui` 146,962 行 / 265 文件；另有 core 65,311、service 34,994、app 18,637、view-logic 23,096 | 冷启动 739 ms；要求 DirectX 11 |
| Winc | CPUI 的渲染层 `cpui-render` 0.3 + winit，控件自写 | `winc-app` 303,122 行 / 875 文件；整仓 17 个 crate | macOS 冷启动 95 ms；打开 100 MB 文件占 35 MB |
| CPUI 本体 | 立即模式 + CPU 光栅化 | 40+ 控件、`cpui-desktop`（单实例/托盘/全局快捷键） | 800×600 空窗 28 MB、hello 2.97 MB、52–69 ms 出窗、全帧 0.093 ms |

### 1.2 GPUI 路线的真实成本

Argus 不是「加一个依赖」就能跑：`src-gpui/Cargo.toml` 固定 `gpui-kit = "=0.12.0"`、`gpui-pre = "=0.3.15"`，
并把 `gpui-pre`、`gpui-pre-windows` 快照进 `vendor/`，两份 `ARGUS-PATCHES.md` 共 308 行，新增
`scene_cache.rs`、`retained_frame.rs`、`scroll_copy.rs`、`batch_constants.rs` 等文件，才把 Windows 的
保留帧、滚动复制、批量常量、场景缓存补上。它还要求 Rust 1.100、edition 2024、Direct3D 11 /
DirectComposition / DirectWrite，关闭硬件加速才退回 WARP。

这对一个「任务管理器」是合理的——界面本身是卖点（30 天历史曲线、10 万行表格）。对启动器不是：
我们的界面只有页签、网格、搜索框和一个设置窗，却要背上 GPU 依赖、`=0.3.15` 这种按补丁对齐的版本锁，
以及一套自己维护的上游补丁。

### 1.3 CPUI 路线的能力核对

不是只看 README，直接读了 `D:\Projects\test\cpui` 的源码：

| 启动器需要 | CPUI 的落点 |
| --- | --- |
| 从资源管理器拖入文件 | `platform/windows/drop.rs`：实现 `IDropTarget`、`RegisterDragDrop`，`drag.rs` 还有 `DoDragDrop` 拖出 |
| 中文输入法 | `platform/windows/ime.rs`：`ImmSetCompositionWindow`，`Ui::set_ime_caret` 定位候选窗 |
| 图标/图片 | `Bitmap::from_rgba(w, h, rgba)`；`icons` 控件同时收 `IconName` 和 `&Bitmap` |
| 无边框、置顶、透明、不进任务栏 | `Options`：`decorations`、`always_on_top`、`transparent`、`skip_taskbar`、`integrated_title_bar` |
| 单实例 + 转发参数 | `cpui-desktop` 的 `SingleInstance`（Windows 走命名管道） |
| 全局快捷键 | `cpui-desktop` 的 `GlobalShortcuts` |
| 托盘图标 + 菜单 | `cpui-desktop` 的 `Tray`，`examples/tray.rs` 可直接跑 |
| 原生句柄（后续 Mica） | `cpui::raw_window_handle` 重导出；Windows 侧已有 `hwnd.get() as HWND` 的用法 |
| 网格布局与拖动换位 | `Container::grid_cols(n)` / `grid(column_min)`；`ui/reorderable.rs` 是拖动重排的现成实现（含插入位与抬起位置） |
| 无头测试 | `cpui-test`：不开窗口驱动应用、按 role/name 找控件、比对画面 |
| 许可 | Apache-2.0 |
| Windows 支持 | Windows 10 起标注 verified |

本机验证（Rust 1.100.0 / `x86_64-pc-windows-msvc`，release）：

| 最小工程 | 依赖树行数 | `cargo build --release` |
| --- | --- | --- |
| `cpui` 0.3.0 + `cpui-desktop` 0.3.0，800×600 窗口 + 按钮 | 182 | **1 分 35 秒** |
| `gpui-kit = "=0.12.0"`（仅引入，不写界面） | 933 | **5 分 50 秒** |

两者都能编译；差别在依赖体量与首次构建成本（5 倍依赖、3.7 倍时间）。增量迭代的真实差距留到 M0
实测：改一行 `ui()` 后的增量构建与重启时间，届时把数字补进本节。


### 1.4 对比

| 维度 | CPUI 0.3 | GPUI（gpui-kit 0.12 + gpui-pre 0.3.15） |
| --- | --- | --- |
| 渲染 | CPU 光栅化，只重画脏区；空闲不画帧 | GPU（DX11），整窗重绘；无 DX11 时退 WARP |
| 空窗内存 | 28 MB（官方 macOS 实测） | 52 MB（800×600）/ 138 MB（大窗），峰值 167–252 MB |
| 出窗时间 | 52–69 ms | Argus 冷启动 739 ms |
| 二进制 | hello 2.97 MB | 未单独公布（本次实测的桩程序未链接，不作数） |
| 依赖树 | 182 行 | 933 行 |
| 首次 release 构建 | 1 分 35 秒 | 5 分 50 秒（同一台机器） |
| 控件 | 40+ 内置（Grid、Table、Tabs、Popup、Toast、Dialog…） | gpui-kit 75+，但依赖搜版本对齐 |
| 平台层 | 拖放、IME、托盘、全局快捷键、单实例都在框架/桌面层内 | 拖放、Mica 有；托盘、全局快捷键、单实例要自己接 Win32 |
| 定制成本 | 中：控件样式链式 API，必要时自绘 Canvas | 高：Windows 侧要动 vendor 补丁才顺手 |
| 版本风险 | 0.3 年轻，API 可能变 | 上游 gpui 与 `gpui-pre` 快照两条线，还要跟 gpui-kit 的 pin 走 |
| 适合的场景 | 工具型、常驻、要「秒开」、界面简单 | 图表/富文本/超大表格/需要 120 fps 视觉表现 |
| 许可 | Apache-2.0 | Apache-2.0（gpui 与 kit 均是） |

上表 CPUI 与 GPUI 的数字都来自 CPUI 官方对照页（同一台 M4 Pro、macOS），Windows 上会有差异；
但量级差（28 MB vs 138 MB、0.4 ms vs 2.1 ms/帧）足以支撑选型。

### 1.5 结论与保留条件

选 CPUI，理由按权重排：

1. **启动器是常驻 + 热键唤出的程序**，用户对「按了键多久出现」和「后台占多少内存」敏感，这两项 CPU 渲染全面占优。
2. **不需要 GPU**。远程桌面、虚拟机、老核显上不会因为 DX11 不可用而降级或黑屏。
3. **平台层齐**。拖放、IME、托盘、快捷键、单实例这五件事恰好是启动器的全部「难活」，CPUI 都现成。
4. **界面简单**，用不上 GPUI 的 GPU 场景与 75+ 组件生态；为它维护一套 vendor 补丁不划算。

保留条件（M0 就会验，任一不通过就换）：

| 验什么 | 不通过时 |
| --- | --- |
| 无边框窗口 + 自绘标题栏的拖动/双击最大化 | 退回 `decorations: true` 的系统标题栏 |
| 从资源管理器拖入文件能收到路径 | 改接 `WM_DROPFILES`，仍不行则换 GPUI |
| 中文输入法在搜索框里能组合、候选窗跟光标 | 换 GPUI（其 IME 已在 Zed 上跑） |
| 常驻内存 ≤ 40 MB | 检查图标缓存是否泄漏；仍超标再评估 |

若必须换，依赖组合照 Argus：`gpui-kit = "=0.12.0"` + vendor 的 `gpui-pre = "=0.3.15"`，不要直接用上游 gpui。

## 二、参考 mygo 的哪一支

### 2.1 两支的差别

| | `master`（0.x） | `mygo-1.0`（1.0） |
| --- | --- | --- |
| 应用版本 | 0.2.10 | 0.3.0 |
| UI 框架 | MyGo `v0.11.1` | MyGo `v1.0.0-beta.9` |
| 构建模型 | **每帧重建**：`app.go:113` 的注释写明「a window rebuilds every frame」 | **保留式**：`view.view()` 只跑一次，之后只有绑了信号的属性更新 |
| 状态 | 存在 `view` 的普通字段，每帧重新读 | 住进 `view` 的 `Signal`，建一次 |
| 结构变化 | 不需要区分 | `v.refresh()` 只表示「有哪些元素变了」 |
| 代价 | 简单，但每次交互都重建整棵树 | 快（交互 0 重建、0 分配），但 `src/view*.go` 约 9k 行、测试约 3k 行要按 1.0 重写 |

1.0 的硬规则（`AGENTS.md` 与 `docs/MIGRATION-1.0-HANDOFF.md`）只有五条，值得原样搬过来当纪律：

1. 保留式窗口，只更新绑了信号的属性；
2. 集合用 `For`、条件用 `Show`、只隐藏用 `Hidden`，网格行的键取**槽位下标**（空白也占一格）；
3. 会变的状态只建一次；
4. 几何自己算，不从元素反读（`cellRect`）；
5. `build()` 里只订阅几处，别读一堆会变的值。

### 2.2 落到 CPUI 上

CPUI 是**立即模式**：`ui()` 在每次输入后重跑，界面是状态的函数。这天然对应 0.x 的编程模型，
而不是 1.0 的信号图——CPUI 里没有 Signal，硬造一套只会和框架的生命周期打架。

但要抄 1.0 的规矩，它们在立即模式里同样成立，只是落点不同：

| mygo 1.0 的规则 | 在 Rust / CPUI 里的落法 |
| --- | --- |
| 交互不该重建整棵树 | `ui()` 只声明屏幕上的元素；重活（图标解码、快捷方式解析）放后台线程，结果进 `Bitmap` 缓存 |
| 集合的键是槽位下标 | 网格行/格用 `slot` 做 key；页签用页面 GUID。CPUI 的 `list`/`table` 也要求 `row_key`，同一个道理 |
| 状态只建一次 | 立即模式里状态就是 `App` 的字段；搜索词、选中、悬停、滚动偏移全在 `App` 上，绝不放在临时结构里 |
| 几何自己算 | `cell_rect(slot, cols, track, scroll_y)`，命中测试、拖放落点、右键锚点都用它，不读控件回传的 bounds |
| 连续控件只重画 | CPUI 天然只重画脏区；拖动时只改偏移，不要重建列表数据 |
| 结构变化才重建 | 数据变了才换 `Vec<Slot>`；悬停/选中只改一个 `Option<CellRef>` |

一句话：**照 0.x 的写法写，按 1.0 的规矩审。**

### 2.3 不要照搬的

- 1.0 的信号/绑定 API：CPUI 没有对应物，照搬会得到一套双份状态。
- `ui.For` / `ui.Show` / `ui.Hidden`：这是 MyGo 的 DSL；CPUI 用普通 `if` 和循环，别造一层薄封装。
- MyGo 的主题对象：CPUI 有自己的 `Theme`（语义色 + 五档灰），只抄调色板的取色规则，不抄对象结构。
- mygo 的 `app.dispatch` / `win.Update` 帧模型：CPUI 用 `AppControl` 与 `Waker`，别模拟旧模型。

## 三、MVP 范围

### 3.0 长卷布局（主功能）

代号**长卷**（`ViewMode::Scroll`）：把全部页面纵向连成一条，每节一块「页签 + 网格」，页签像
CSS `position: sticky` 一样贴住内容区顶部；滚动不再切页，而是连续穿过所有页。

| | 分页（Paged） | 长卷（Scroll） |
| --- | --- | --- |
| 页是什么 | 顶部一枚页签 | 纵向一节 |
| 切换页 | 点页签、`1~9` | 点吸顶页签、`1~9`；滚到哪一节，哪一节就是当前页 |
| 内容 | 单页网格 | 每节一块网格，节间距 10 px |
| 滚动 | 只滚当前页 | 整卷连续滚动 |

几何与规则（数字在 `src/grid.rs`，硬规则另见 `docs/UI.md`）：

- 顶栏 50、分页页签行 40、节页签 38、节间距 10；网格留白上 8 / 左右 10 / 下 18。
- 吸顶位置按**窗口坐标**算，不依赖滚动区里的布局：

  ```text
  screen = 50 + 本节在内容坐标里的 top - offset
  stick  = clamp(screen, 50, max(50, screen + 本节高 - 38))
  ```

  下一节的标题从下方把上一节的推走；被推走之前，它一直贴住 50。
- 页签画在滚动区**之外**（滚动区之后声明，覆盖在上面）：偏移当帧读取，吸顶不慢一帧。
- 命中顺序：吸顶页签 → 网格格子，两者都用自己算的矩形；点页签跳到该节顶部（留 8 px 呼吸）。
- **只声明与视口相交的节**，其余声明同高的空块，整卷总高与滚动条长度不变；行级虚拟化留到 M2。
- 当前节由滚动位置回写：最后一节「已滚到内容区顶部」的就是当前页，`1~9` 从它算起。
- 预留：跨节拖动、节折叠、每节独立滚动位置、吸顶毛玻璃、行级虚拟化。

验收：滚轮连续滚过 5 节不跳帧；页签贴顶与推走之间没有 1 px 抖动；点第 3 节跳到第 3 节，
再滚回顶部时当前页回到第 1 节。

### 3.1 做（P0）

| # | 功能 | 参考 | 验收 |
| --- | --- | --- | --- |
| 1 | 主窗口：50 px 顶栏、页签胶囊、网格区、右下 `+` | `view_header.go`、`view_grid.go` | 720×520 开窗，缩放后列数重算，不出现半格 |
| 2 | 网格：三档图标（30/40/54），格子 72×78 / 86×92 / 108×112，名称两行截断，空白槽占位 | `icon_size.go`、`view_item.go` | 75 项页面滚动不掉帧；空白格可被选中/被投放 |
| 3 | 数据：读写 `go-launcher-data.json`（`version` / `apps` / `categories` / `settings`） | `store.go` | 能直接读 mygo 0.2.10 的文件；坏文件改名留底后以默认数据启动 |
| 4 | 添加：拖入文件、文件夹、`.lnk`、`.url`；提取图标；落到空槽或末尾 | `app.go` 的 `buildItems`、`icon_extract_windows.go` | 拖 3 个文件进窗口，3 个格子出现且图标正确 |
| 5 | 启动：`ShellExecuteExW`，`open` / `runas`、参数、工作目录；`.lnk` 按目标与参数启动 | `launch_windows.go`、`lnk_windows.go` | 单击启动记事本；勾选管理员后弹 UAC |
| 6 | 搜索：`Ctrl+F` 浮层，名称/路径 contains，五级排序，↑↓ 选择、回车启动 | `view_search.go` | 2,000 项里搜 `code`，结果顺序与 mygo 一致 |
| 7 | 页面：新建、重命名、删除、`1~9`/`Tab`/`PgUp`/`PgDn`/滚轮切换（两种布局都支持） | `view_tabs.go`、`view_keyboard.go` | 新建页、拖到页签切页、删页后数据一致 |
| 8 | 窗口行为：位置（cursor/center/last）、置顶、关闭到托盘、单实例、全局快捷键 | `main.go`、`docs/TOUCH.md` | 热键 100 ms 内出现；关窗后进程仍在托盘；二次启动只唤醒 |
| 9 | 长卷布局：纵向连页、页签吸顶、点页签跳节、滚动回写当前页、与分页一键切换 | mygo 的页签 + 网格几何 | 3.0 节的验收；只声明可见节 |

### 3.2 不做（P1/P2）

| 功能 | 为什么先不做 |
| --- | --- |
| 计时与停止进程 | 要跑后台采样线程与进程枚举，MVP 不涉及 |
| 特殊条目（回收站、此电脑、控制面板、网络） | 依赖 shell 命名空间与图标变更监听，单列一期 |
| 右键系统原生菜单、属性页 | 需要 `IContextMenu` + `SHBindToParent`，放到「条目操作」一期 |
| 图标选择器（图片 / `.ico` / exe 内某个图标） | 先固定用系统大图标；选择器是独立对话框 |
| CLaunch 迁移 | `docs/MIGRATION.md` 已有完整解析规格，但属于数据导入，不影响主流程 |
| Mica / 亚克力 / 窗口整体透明度 | CPUI 无 DWM 材质封装；先不透明，后续拿 HWND 调 `DwmSetWindowAttribute` |
| 多语言 | 先中文；文案集中在 `strings.rs`，后续接 Fluent |
| 自动更新、安装包 | 先出绿色版 zip；发版脚本最后再做 |
| 触屏长按菜单、双指手势 | P2；键盘与鼠标先行 |
| 文件夹展开、面包屑 | 条目类型扩展，P1 |
| 全局搜索窗口标题/运行中窗口添加 | 需要 `EnumWindows` 与窗口枚举，P1 |
| 截图对照测试 | 先用 `cpui-test` 做行为测试；像素测试等界面稳定 |

### 3.3 验收指标

| 指标 | 目标 | 依据 |
| --- | --- | --- |
| 启动到首帧 | ≤ 150 ms | CPUI 空窗 52–69 ms，我们多一层数据与图标 |
| 常驻内存（空数据） | ≤ 40 MB | CPUI idle 28 MB + 图标位图 |
| 常驻内存（5 页 × 75 项，全部缓存） | ≤ 60 MB | 图标按需 + LRU，见下 |
| 空闲帧数 | 5 秒 0 帧 | CPUI 的既有行为，别写 `request_repaint` |
| 页面滚动 p95 | ≤ 1 ms/帧 | CPUI 10 万行 0.202 ms，我们只有百格 |
| 长卷滚动 p95 | ≤ 2 ms/帧 | 两节同时可见也只有二百来格，0.1–0.2 ms 的量级 |
| 吸顶抖动 | 0 px | 偏移当帧读、覆盖层按窗口坐标画 |
| 搜索 2,000 项 | ≤ 5 ms | 纯字符串 contains + 一次排序 |
| 热键唤出 | ≤ 100 ms | 窗口常驻隐藏，只做 show/focus |

图标缓存：`Bitmap` 按 `(路径, 修改时间)` 缓存，LRU 上限 256 张。64×64 RGBA 一张 16 KB，
256 张约 4 MB；全部条目都缓存会到几十 MB，所以必须设上限。

## 四、数据模型

与 mygo 同构，`version = 1`，直接读它写出的文件：

```json
{
  "version": 1,
  "apps": {
    "3f0c…": {
      "guid": "3f0c…",
      "name": "记事本",
      "path": "C:\\Windows\\System32\\notepad.exe",
      "icon": "",
      "runtime_ms": 0,
      "args": "",
      "working_dir": "",
      "run_as_admin": false
    }
  },
  "categories": [
    { "guid": "p1", "name": "第一页", "slots": ["3f0c…", null, "8a2b…"] }
  ],
  "settings": {
    "absolute_paths": false,
    "auto_time": false,
    "auto_hide": false,
    "always_on_top": true,
    "background_on_close": true
  }
}
```

| 要点 | 说明 |
| --- | --- |
| `apps` 是全局池，按 GUID 引用 | 一个程序可以出现在多个页面；删条目只在没有页面引用时才删池 |
| `slots` 里的 `null` 是**空白格** | 空白是位置，不是缺失项；网格行键取槽位下标 |
| `settings` 字段全部可缺省 | 用 `Option<bool>` + `#[serde(default)]`，读旧文件不炸 |
| 保存 | 先写 `*.tmp` 再 `rename`；读失败先改名成 `.corrupt-<时间戳>` 再起默认数据 |
| 与 mygo 双写 | 不保证。同目录下两个程序同时改会互相覆盖，README 里写明 |

后续 Rust 特有字段（窗口位置、图标大小、界面缩放）另存 `rust-launcher-prefs.json`，
不改 mygo 的数据文件格式，避免破坏兼容。

## 五、架构与目录

MVP 规模约 5–6 千行，先用**单 crate + 模块**，等编译超过 30 秒或需要独立测试时再拆 crate。

```text
src/
  main.rs            入口与窗口选项
  app.rs             App 实现：状态、分页/长卷两种布局、命中、键盘
  grid.rs            几何：三档尺寸、cols/track、cell_rect、slot_at
  model.rs           演示数据（M1 换成 store.rs：JSON 读写）
tests/snapshots/windows/   两种布局与吸顶的参考图（cpui-test 录制）
```

M1 起再加：`store.rs`（读写/原子保存）、`icons.rs`（LRU 缓存）、`launch.rs`（ShellExecuteEx）、
`platform/`（Win32 集中处，非 Windows 留桩）。当前单 crate 全量编译约 2 秒，还不到拆 crate 的时机。

线程模型：

- `ui()` 与 `App::update` 在主线程；所有界面状态都在 `App` 上，不加锁。
- 图标提取、`.lnk`/`.url` 解析、启动进程放后台线程；结果用 channel 回传，`Waker::wake` 唤醒界面。
- 保存数据在主线程做（文件小，几 KB），不做防抖，避免丢数据。

关键结构：

```rust
pub struct Launcher {
    store: Store,                  // 唯一事实来源
    mode: ViewMode,                // Paged / Scroll
    section: usize,                // 当前页；长卷里由滚动位置回写
    sizes: IconSize,               // 小 / 中 / 大
    sel: Option<CellRef>,          // 选中格
    hover: Option<CellRef>,        // 悬停格
    grid: Grid,                    // 本帧几何，命中与绘制共用
    offset: f32,                   // 长卷滚动偏移（当帧）
    paged_offset: f32,             // 分页滚动偏移（当帧）
    frames: Vec<Frame>,            // 每节的内容坐标 top / height
    pending_scroll: Option<usize>, // 点页签后待应用的跳转
}

struct CellRef { section: usize, slot: usize }   // 与 mygo 的 cellRef 同构
```

## 六、里程碑

| 阶段 | 内容 | 验收 | 估时 |
| --- | --- | --- | --- |
| M0 骨架 · 已完成 | 窗口、顶栏、两种布局（分页/长卷）、假数据、命中与选中、行为与快照测试 | 9 个测试通过；长卷可滚、页签可点、当前页回写 | 0.75 天 |
| M1 数据与启动 | `store` / 图标提取 / `ShellExecuteEx` | 读 mygo 真实数据文件；单击启动；坏文件留底 | 1.5 天 |
| M2 添加与整理 | OLE 拖入、落点计算、空白格、拖动换位（两种布局都能放）、右键删除/重命名 | 拖 3 个文件进窗口顺序正确；拖到页签切页 | 1 天 |
| M3 搜索与键盘 | 搜索浮层、五级排序、方向键、`PgUp/PgDn` | 搜 `code` 结果与 mygo 一致；两种布局快捷键一致 | 0.5 天 |
| M4 常驻行为 | 单实例、全局快捷键、托盘、关闭到托盘、窗口位置 | 热键 ≤ 100 ms；关窗进程存活；二次启动只唤醒 | 1 天 |
| M5 收尾 | 主题（浅/深/跟随）、空状态、错误提示、README/AGENTS 定稿、`CHANGELOG` | 冷启动与内存达标；`cargo clippy` 无警告 | 0.5 天 |

M0 是选型的验收点：拖放、IME、无边框、内存任一项不过，就按 1.5 节的退路换 GPUI，
不要带着问题往下写。M0 的窗口与布局已用无头测试验过；拖放与 IME 要等 M1、M2 用真窗口验。

## 七、风险

| 风险 | 影响 | 缓解 | 何时验 |
| --- | --- | --- | --- |
| CPUI 0.3 年轻，API 变动 | 升级即改代码 | `cpui = "=0.3.x"` 锁小版本；界面调用集中在 `ui/` | 每次升级前跑 `cpui-test` |
| 无 DWM 材质 | 视觉不如 mygo | MVP 不透明；后续 `raw_window_handle` 拿 HWND 调 DWMWA | M5 后单开一项 spike |
| 自绘标题栏与 OLE 拖放抢消息 | 拖入时窗口不响应 | 先验 `integrated_title_bar` + `IDropTarget` 共存 | M0 |
| 后台线程更新 Bitmap 的生命周期 | 悬垂/重复解码 | `Bitmap` 归 `App` 所有，线程只回传 RGBA 与 key | M1 |
| 与 mygo 共用数据文件互相覆盖 | 数据丢失 | 复制一份再迁移；README 写明不要同时开 | M1 |
| 图标提取慢（网络盘/大 exe） | 开窗卡顿 | 先显示占位图标，后台补；超时 2 秒放弃 | M1 |
| 立即模式每次输入重跑 `ui()` | 大页面输入卡 | `ui.list` 只声明可见行；搜索在 `update()` 里过滤一次 | M3 |
| 吸顶页签与网格抢点击 | 点标题变成选格 | 先判页签矩形再判格子；`clicking_a_section_header_jumps_to_it` | 已验 |
| 跳转当帧被滚动回写覆盖 | 当前页被打回第 1 节 | 跳转那一帧跳过回写，下一帧由偏移决定 | 已验（9 个测试） |
| 长卷每帧声明所有节 | 页数一多就慢 | 只声明与视口相交的节，其余同高空块 | M0 已做，行级虚拟化留 M2 |

## 八、文档计划

照 mygo 的文档分层，不写「架构大图」，写能照做的规则：

| 文件 | 内容 |
| --- | --- |
| `README.md` | 用户向：功能、安装、命令行、构建、数据位置 |
| `AGENTS.md` | 开发向：概览、语言、工具链、界面硬规则、数据、测试、变更日志、Git、目录结构 |
| `CHANGELOG.md` | Keep a Changelog 风格；条目写用户可见的变化，工程变化单列 |
| `docs/MVP.md` | 本文：选型依据与范围 |
| `docs/DATA.md` | 数据文件字段、兼容策略、损坏处理 |
| `docs/UI.md` | 网格几何、三档尺寸、配色与两行截断规则 |

语言规则同 mygo：仓库文档一律中文，命令、标识符、API 名保持原文。

## 九、当前进度

2026-12-14：M0 落地，`cargo test` 9 个用例通过（6 个行为 + 3 张快照），`cargo clippy` 无警告。

- 两种布局一键切换（顶栏按钮、`Ctrl+L`），演示数据 5 节 116 项。
- 长卷：页签吸顶、点页签跳节、`1~9` 跳节、滚动回写当前页、只声明可见节。
- 分页：页签行、单击选中、细分隔线与状态提示。
- 快照在 `tests/snapshots/windows/`：`scroll.png`、`scroll-sticky.png`、`paged.png`；
  改界面后重录：`CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots`。
- 未做：真实数据、图标提取、启动、拖入、搜索、托盘与热键（对应 M1–M4）。
- 待补：真窗口的首帧时间与常驻内存（3.3 节的两条要开窗口才测得准；无头测试只验行为与像素）。

## 附：参考资料

- `D:\Projects\test\Argus`：`docs/architecture/tech-stack.md`、`docs/development/gpui/vendor.md`、`src-gpui/Cargo.toml`
- `D:\Projects\test\Winc`：`README.zh-CN.md`、`crates/winc-app/src`
- `D:\Projects\test\cpui`：`crates/cpui/src/platform/windows/{drop,ime,drag}.rs`、`crates/cpui-desktop/src`、`crates/cpui/src/app.rs` 的 `Options`
- `D:\Projects\dev\mygo-launcher`：`AGENTS.md`、`docs/MIGRATION-1.0-HANDOFF.md`、`src/icon_size.go`、`src/view_grid.go`、`src/view_search.go`、`src/launch_windows.go`
- <https://cpui.io/guides/performance/>（CPUI 与 GPUI/iced/egui 的同机对照）
