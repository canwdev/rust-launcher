# 数据

启动器的数据文件与 mygo 同构，文件名为 `launcher-data.json`，`version = 1`。
规则以 `src/store.rs` 为准，本文记字段、默认值、读写与兼容策略。

## 位置

数据目录是 `<基准>/rust-launcher-data/`，数据文件是 `launcher-data.json`，启动器偏好是 `launcher-state.json`。
读取时优先新文件；新文件不存在则按需回退读取旧的 `rust-launcher-data/go-launcher-data.json`（旧文件名） 或 `<基准>/mygo-launcher-data/go-launcher-data.json`（旧文件名），
不会在启动时整目录复制。首次保存时写出新文件，并只把被条目引用的旧目录图标/快捷方式文件按需复制到 `rust-launcher-data/` 后改写引用；
旧目录保持不动，mygo 与 rust-launcher 可以同时运行。
相对路径以「基准」为根。基准目录按顺序取：

1. 环境变量 `RUST_LAUNCHER_DATA_HOME`（设了就用它，测试与便携运行用）；
2. 可执行文件所在目录；
3. 当前工作目录（取不到 exe 目录时的兜底）。

文件不存在时以默认数据启动（一个空的「第一页」），不报错、不立刻写盘。
`--demo` 用内置演示数据开窗，**不读**数据文件，也不启动图标线程。

## 文件结构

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
    "auto_hide": true,
    "always_on_top": false,
    "background_on_close": true
  }
}
```

### `apps`

全局条目池，按 GUID 引用；同一个条目可以出现在多个页面。界面按 `slots` 里的 GUID 取条目，
删条目只在没有任何页面引用时才从池里删。

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `guid` | string | 条目 id；缺省时用 `apps` 的键补上 |
| `name` | string | 显示名；缺省时取路径的文件名（去掉 `.exe`） |
| `path` | string | 目标路径，可写相对路径或 `%VAR%\…`（见「路径」）；`.url` 加入时会解析成网址，Shell 命名空间保留 `::{CLSID}` / `shell:` 形式 |
| `icon` | string | 用户指定或生成的图标文件（通常为 `./rust-launcher-data/cached-icons/…png` / `custom-icons/…png`）；空串表示按来源顺序找 |
| `runtime_ms` | number | 累计运行时长（毫秒）；按用户要求不做计时/停止进程，原样保留，不覆盖 mygo 写的值 |
| `args` | string | 追加参数；原样交给 shell，不展开环境变量 |
| `working_dir` | string | 工作目录；空表示不指定 |
| `run_as_admin` | bool | 为真时固定用 `runas` 启动，由系统弹 UAC |
| `link` | string | 从哪个 `.lnk` / `.url` 加入的，留着取图标与解析；空表示没有 |

空字符串、`0`、`false` 默认不写回文件（`skip_serializing_if`），读旧文件不受影响。

### `categories`

页面数组，顺序就是页签顺序。每页 `slots` 是槽位数组：

- 字符串是 `apps` 里的 GUID；
- `null` 是**空白格**：空白是位置，不是缺失项，网格里照样占一格，后面的格子不往前挤；
- 槽位下标是格子的身份，不要按 GUID 重排或当行键。

### `settings`

五个键全部可缺省，缺了按默认值走（与 mygo 的 `storedSettings.settings()` 一致）：

| 键 | 默认 | 说明 |
| --- | --- | --- |
| `absolute_paths` | 新文件 `true`；老文件缺键 `false` | 存盘时是否写绝对路径 |
| `auto_time` | `false` | 自动计时；按用户要求不做，仅原样保留 |
| `auto_hide` | `true` | 启动条目成功后最小化窗口；设置对话框可改，界面已接线 |
| `always_on_top` | `false` | 窗口置顶；设置对话框可改，启动与切换时应用 |
| `background_on_close` | `true` | 关闭后留在托盘；设置对话框可改，界面已接线 |

## 读

`Store::open(base)` 读 `<base>/rust-launcher-data/launcher-data.json`（不存在时回退读旧文件）：

1. 文件不存在 → 默认数据，无提示。
2. 读不出来（被占用、没权限、同名目录等）→ 改名留底，以默认数据启动，状态栏说明原因。
3. 内容不是 JSON 或不认识的结构 → 改名留底，以默认数据启动，状态栏说明原因。
4. 能解析 → 补默认值后使用，不改写文件。

兼容与修补（`parse`）：

- 去掉 UTF-8 BOM 再解析；
- `apps` 与 `categories` 都为空 → 换成默认数据（一个空的「第一页」）；
- 条目的 `guid` 为空用池的键补上，`name` 为空用路径文件名补上；
- `categories` 为空补一个「第一页」，页面的 `guid` / `name` 为空分别补新 GUID /「未命名」；
- `settings` 缺的键按默认值补，写了的键保留；
- 未知字段忽略，不报错。

### 坏文件留底

读不出或解析失败时，原文件改名为 `<文件名>.corrupt-<秒级时间戳>`（同一秒撞名再加 `-序号`），
放在同目录。改名失败就复制一份到该名字；原位置留空，下次保存写新文件，不会盖掉旧数据。
状态栏会给出留底文件名。

## 写

`Store::save()`：

- 先把 `version` 写成当前的 `1`；
- 序列化为带缩进的 JSON；
- 必要时先创建数据目录；
- 先写 `launcher-data.json.tmp`，再 `rename` 替换正式文件，中途失败不会留下半个文件；
- `settings` 五个键全部写出（与 mygo 一致），条目与页面按当前内存状态写回。

M2 起写侧已经接到界面：拖入、新建、编辑、改名、复制、移动、删条目/空白格/页面都在内存里改 `Store`，
再由 `Store::save()` 原子落盘（`Launcher` 的持久标志为真时；`--demo` 与测试默认不写盘）。写不进去不
回滚内存，只在状态栏追加「保存失败：…」。

从 CLaunch.ini 迁移也通过 `Store` 追加新页面与条目（`claunch::import_into`）。界面用到的写操作都在 `Store` 上：`item_from_path`（解析 `.lnk` 与 `.url`、填名字/参数/工作目录/`link`）、
`add_paths_at`、`add_location`（Shell 命名空间）、`insert_item`、`set_slot`、`fill_blank`、`insert_blank`、
`delete_blank`、`move_slot`、`move_slot_to`、`duplicate_item`、`remove_item`、`prune_orphans`、`add_category`、
`duplicate_category`、`rename_category`、`remove_category`、`convert_paths`（批量重写 `path/working_dir/icon/link`）。删条目会去掉它在所有页面的引用；删页面或
清掉最后一个引用后由 `prune_orphans` 清掉池里没人引用的条目。页面至少留一张。

## 路径

内存里统一按基准目录解析（`Store::resolve`），存盘时按 `settings.absolute_paths` 决定形式
（`Store::stored`）：

- `resolve`：先展开 `%VAR%`（变量不存在时原样保留），是绝对路径就原样用；
  `C:foo` 这类盘符相对路径交给系统；网址、`shell:` URI 与 `::{CLSID}` 命名空间原样交给 shell，
  不拿基准目录去拼；其余相对路径接在基准目录后面。
- `stored`：`absolute_paths` 为真时写绝对路径；为假时优先写相对基准目录的路径，
  不在基准目录下就尝试写成 `%VAR%\…`，都不匹配就原样写绝对路径。
- 可写进 `%VAR%` 的根（最长匹配优先）：`APPDATA`、`LOCALAPPDATA`、`USERPROFILE`、
  `ProgramData`、`ProgramFiles`、`ProgramFiles(x86)`、`SystemRoot`、`PUBLIC`。
- `args` 不展开、不重写，原样交给 shell。

## 图标来源

`Store::icon_source` 按顺序找一个存在的路径：`icon`（用户指定/缓存）→ `link`（快捷方式/`.url`）→ `path`（目标）。
相对路径先按基准目录解析；没有扩展名的裸命令（如 `notepad`）按 `PATH` + `PATHEXT` 找。
`::{CLSID}` / `shell:` 命名空间原样交给平台抽取图标；网址本身没有文件图标，只有 `link` 的 `.url` 文件可取其图标。
找不到就画占位图标，不影响启动。

- 添加 `.url` 时解析 `[InternetShortcut]` 的 `URL=`（支持 UTF-8 / UTF-16LE），`path` 存网址、`link` 存 `.url`。
- 编辑对话框选自定义图标时，图片 / `.ico` / 程序或库的图标序号（`is_icon_index_target`）会被收成 PNG 放进
  `rust-launcher-data/custom-icons/`，`icon` 写 `./rust-launcher-data/custom-icons/<名字>-<时间>-<序号>.png`；
  与 mygo 同形，两边都能显示。
- 「更新图标」/「更新全部图标」按 mygo 的行为重做：`link` 优先于目标；图片与 `.ico` 取内容本身，
  其余交给 Shell（含 `::{CLSID}` / `shell:` 系统图标）；写成 PNG 放进 `rust-launcher-data/cached-icons/`，
  自定义图标不动。编辑条目里「清除」图标再点「更新图标」会从路径重新生成。
- 替换、删除条目/页面、清除程序图标或更新全部图标后，会清理 `cached-icons/` 与 `custom-icons/`
  里不再被任何条目或程序图标引用的文件（参考 mygo 的 `pruneIcons`，启动时也清理一次）。
- 图标抽取的像素尺寸跟随当前显示器最高缩放（64 DIP × 最大缩放），自定义图标最长边收在 256px；
  图片支持 PNG/JPEG/WebP（CPUI 能解的格式），SVG/GIF/BMP 走 Shell 图标兜底。

## 启动器偏好

rust-launcher 自己的偏好另存在同一数据目录的 `launcher-state.json`，不写进 mygo 的
`launcher-data.json`：

```json
{
  "window": { "x": 120.0, "y": 80.0, "width": 920.0, "height": 640.0, "maximized": false },
  "theme": "system",
  "icon_size": "medium",
  "layout": "scroll",
  "language": "system",
  "accent": "",
  "wheel_pages": true,
  "tray_only": false,
  "shortcut": "",
  "title": "",
  "window_position": "last",
  "app_icon": ""
}
```

- `window`：`x`/`y` 可为 `null`（没记过位置就居中打开）；宽高限制在 640×420 以上，异常值回到 920×640。
- `theme`：`system` / `light` / `dark`；`accent` 空（默认橙色）、Rust 调色盘预设 id（`rust-dark-blue` / `rust-orange` / `rust-blue` / `rust-silver` / `rust-green`，75% 颜色）或自定义 `#rrggbb`；旧的 `bang-1`…`bang-5` 按位置映射到新预设；旧偏好里的 `search` 字段会被忽略。
- `icon_size`（`small`/`medium`/`large`）、`layout`（`paged`/`scroll`）、`language`（`system`/`zh`/`en`，默认跟着系统首选语言）、
  `wheel_pages`（默认 `true`，仅分页布局生效）、`tray_only`（默认 `false`，需配合数据里的 `background_on_close`）、
  `window_position`（`last`/`cursor`/`center`，默认 `last`）。
- `shortcut` 是 CPUI 快捷键文本（如 `mod-shift-space`），空表示未设置，默认不设置；`title` 为空时用应用名；
  `app_icon` 是用户选的程序图标（`./rust-launcher-data/custom-icons/…png`），空表示内置图标。
- 读不到、坏了或字段缺失都按默认值走（不写坏文件、不阻断启动）；异常强调色/快捷键收回默认；保存同样先写 `.tmp` 再 `rename`。
- 在关窗、隐藏到托盘、托盘退出、切换主题/强调色/布局/图标大小/快捷键/标题/窗口位置等时保存；
  窗口位置/大小变化后去抖 700 ms 落盘；`--demo` 与测试默认不写盘。
- 开机自启动不写在这里：它读写当前用户注册表 `Software\Microsoft\Windows\CurrentVersion\Run` 的
  `Rust Launcher` 值（登录时带 `--background`）。

## 与 mygo 的关系

rust-launcher 现在读写自己的 `rust-launcher-data/`，首次启动复制旧的 `mygo-launcher-data/` 作为初始数据，
之后两边各写各的目录，可以同时运行。图标格式与 mygo 同形（`cached-icons`/`custom-icons` 的 PNG）。
rust-launcher 自己的偏好（窗口位置、主题、强调色、图标大小、布局、快捷键、标题等）另存 `launcher-state.json`。
