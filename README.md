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

## 功能（M1）

- 网格：小 / 中 / 大三档图标（30 / 40 / 54），名称最多两行，列数随窗口宽度重算
- 数据：读写与 mygo 同构的 `go-launcher-data.json`，`slots` 里的 `null` 是空白格；
  坏文件改名 `.corrupt-<时间戳>` 留底后以默认数据启动
- 图标：后台线程按「路径 + 修改时间」抽取并做 LRU 缓存（最多 256 张）；没抽好先显示
  名字首字的彩色占位方块
- 启动：单击选中、再点一次或 `Enter` 通过 `ShellExecuteExW` 启动；支持参数、工作目录、
  `.lnk` 快捷方式与「以管理员身份运行」（`runas`，弹 UAC）
- 选中与悬停、方向键在网格里移动、空白格占位且可被选中
- 状态栏提示当前操作与启动结果；顶栏显示节数与项数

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
scripts\dev.cmd                            # 开发运行（debug；scripts\dev.cmd release 测发布版）
scripts\build.cmd                          # 发布构建 → build\rust-launcher.exe
cargo run -- --demo                        # 用演示数据开窗，不读数据文件
build\rust-launcher.exe --demo            # 打包后的 exe 同样支持 --demo
cargo test                                 # 无头测试（不开窗口）
CPUI_UPDATE_SNAPSHOTS=1 cargo test snapshots  # 改了界面后重录参考图
```

`--demo` 是传给程序的参数，不是 `dev.cmd` 的参数。

## 数据位置

数据文件在 `<基准>\mygo-launcher-data\go-launcher-data.json`，格式与 mygo 相同：

- 基准目录依次取环境变量 `RUST_LAUNCHER_DATA_HOME` → exe 所在目录 → 当前目录；
- 文件格式、字段默认值、坏文件留底与路径规则见 [`docs/DATA.md`](docs/DATA.md)；
- 与 mygo 共用数据时**不要同时打开两个程序**，同时改会互相覆盖。

## 状态

M1 代码完成：两种布局、真实数据读写、后台图标抽取与启动已落地，无头测试与发布构建通过。
拖入与整理、搜索、托盘与全局快捷键在 M2–M4。真窗口的首帧与常驻内存、真实图标抽取、
启动与 UAC、拖放与中文输入法尚未验证。计划、现状与交接见 [`docs/MVP.md`](docs/MVP.md)。

## 许可

MIT
