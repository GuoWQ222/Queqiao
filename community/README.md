# 社区键位 · Community layouts

用手机给电脑上的演示文稿翻页，或在平板上滚动阅读文档。以下两个原创示例使用鹊桥 0.4.0 的按键方案格式。

Control a presentation or scroll through a document on your computer. These two original examples use Queqiao 0.4.0’s mobile layout format.

| [演示翻页 · Slides](https://raw.githubusercontent.com/GuoWQ222/Queqiao/main/community/slides.json) | [文档阅读 · Reading](https://raw.githubusercontent.com/GuoWQ222/Queqiao/main/community/reading.json) |
| --- | --- |
| ![Slides](slides.svg) | ![Reading](reading.svg) |
| F5 开始、Esc 退出、上下翻页 | 首页、末页、滚轮上滑与下滑 |

**使用方法**　将上面的链接另存为 `.json`，在手机或平板的键位方案页面选择「导入」。先看预览，再在电脑上打开对应应用并切换到前台。实际效果由前台应用的快捷键决定。

**Use a layout**　Save a link above as a `.json` file. Choose Import in the mobile layout browser and review the preview. Bring your presentation or document to the foreground on the computer. Shortcuts depend on the active app.

## 制作方案 · Make a layout

复制 [slides.json](slides.json)，修改 `id`、`name` 和 `keys`。每一行使用六个值，依次为显示名、按键、中心横坐标、中心纵坐标、宽度、高度。位置和尺寸按横屏画布比例填写，左上角为原点。

Copy [slides.json](slides.json) and edit `id`, `name` and `keys`. Each row is an array of six values. Coordinates and sizes are fractions of a landscape canvas, measured from the upper left.

~~~json
["下一页", "PgDn", 0.81, 0.72, 0.26, 0.32]
~~~

| 字段 · Field | 说明 · Meaning |
| --- | --- |
| 1–2 | 按钮文字和动作 · Label and action |
| 3–4 | 按钮中心 · Center X and Y |
| 5–6 | 宽度和高度 · Width and height |

在仓库根目录用 Node.js 22+ 检查并生成预览。用浏览器打开生成的 SVG。此工具只接受两个示例所用的简单桌面模式，不支持宏、组合面板和手柄。最多 256 个按键、256 KiB，每个按键应在画布内。

Run the following from the repository root with Node.js 22+ and open the SVG in a browser. The previewer supports a simple desktop subset with up to 256 buttons and 256 KiB. Buttons must fit on the canvas. Macros, grouped controls and gamepads are outside this subset.

~~~sh
node tools/layout.mjs community/slides.json > preview.svg
node --test tools/public.test.mjs
~~~

可用动作 · Supported actions

`A–Z` · `0–9` · `F1–F12` · `Esc` · `Enter` · `Space` · `Tab` · `Home` · `End` · `PgUp` · `PgDn` · `← ↑ ↓ →` · `WheelUp` · `WheelDown` · `MouseLeft` · `MouseRight`

[分享原创方案 · Share a layout](https://github.com/GuoWQ222/Queqiao/issues/new?template=layout.yml) · [反馈问题 · Report a problem](https://github.com/GuoWQ222/Queqiao/issues/new?template=bug.yml)
