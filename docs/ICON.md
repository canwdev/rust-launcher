# 应用图标

| 路径 | 说明 |
| --- | --- |
| `resources/icon.svg` | 图标矢量源（512×512）：圆角深蓝底 `#2B3256`，齿轮中间掏空换成箭头，前景 `#EBA883` |
| `resources/icon.png` | 由 `icon.svg` 生成的 512×512 透明 PNG，运行时用 `include_bytes!` 内嵌 |
| `docs/generate-icon.ps1` | 图标生成脚本（参考 MyGo Launcher）：Chrome/Edge 渲染 SVG，品红底键控还原透明 |

图标是静态的，不随强调色或明暗主题自动变色。改设计后运行：

```powershell
pwsh -NoProfile -File docs\generate-icon.ps1
```

脚本只生成 `resources/icon.png`；窗口/托盘/顶栏使用这张图。窗口图标按当前 DPI 现场缩放出
16 DIP / 32 DIP 两个尺寸，避免 Windows 缩放 64px 图标产生锯齿。
