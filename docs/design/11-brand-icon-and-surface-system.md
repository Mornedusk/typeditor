# 11 · Typeditor 折页标志与界面细则

本文更新 [10 号规范](10-openidea-visual-and-component-spec.md) 中的品牌标记、设置导航、大纲筛选、AI 输入区和性能浮层。界面尺寸用逻辑 px，颜色按深色／浅色排列。两个 XML 代码块分别是可独立嵌入的完整源文件。

## 1 · 展卷与丝带

青蓝玻璃底板上，一本半透明的书向左微倾。左页低垂，右页迎光扬起，冰蓝书签从书脊右侧滑出。两页的高低差表现翻页的动势。燕尾切口在小尺寸下标出读者停留的位置。

### `mark-brand.svg` · 桌面、欢迎页与标题栏

64 单位画布，底板 R14，四角外透明。内缘高光宽 0.85，中心线内缩 0.425，R13.575。青色封底、磨砂衬页和珠白书页依次叠放。左右页从 (28.45, 26.27) 合拢到 (37.36, 47.73)，倾角已写入路径。书签夹在封底和衬页之间，燕尾凹点为 (47.36, 50.27)。所有高光与柔影均由渐变绘制，外层保持透明，不额外旋转或加阴影。

```xml
<svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="64" height="64" viewBox="0 0 64 64">
  <defs>
    <linearGradient id="tile" gradientUnits="userSpaceOnUse" x1="10" y1="0" x2="53" y2="64">
      <stop offset="0" stop-color="#38E7E0"/>
      <stop offset="0.23" stop-color="#18BFD4"/>
      <stop offset="0.44" stop-color="#299CF2"/>
      <stop offset="0.86" stop-color="#294BE2"/>
      <stop offset="1" stop-color="#3B52EE"/>
    </linearGradient>
    <linearGradient id="rim" gradientUnits="userSpaceOnUse" x1="5" y1="4" x2="58" y2="61">
      <stop offset="0" stop-color="#D2FFFF" stop-opacity="0.65"/>
      <stop offset="0.5" stop-color="#79B6FF" stop-opacity="0.25"/>
      <stop offset="1" stop-color="#788DFF" stop-opacity="0.5"/>
    </linearGradient>
    <linearGradient id="cover" gradientUnits="userSpaceOnUse" x1="9" y1="36" x2="53" y2="32">
      <stop offset="0" stop-color="#80F9FE" stop-opacity="0.65"/>
      <stop offset="0.62" stop-color="#80C4FA" stop-opacity="0.15"/>
      <stop offset="1" stop-color="#B2C9FF" stop-opacity="0.41"/>
    </linearGradient>
    <linearGradient id="frost" gradientUnits="userSpaceOnUse" x1="13" y1="38" x2="51" y2="26">
      <stop offset="0" stop-color="#E2FBFF" stop-opacity="0.8"/>
      <stop offset="0.6" stop-color="#DEE7FF" stop-opacity="0.6"/>
      <stop offset="1" stop-color="#F7FCFF" stop-opacity="0.83"/>
    </linearGradient>
    <linearGradient id="verso" gradientUnits="userSpaceOnUse" x1="11.45" y1="33.35" x2="28.45" y2="26.27">
      <stop offset="0" stop-color="#FFF9FF"/>
      <stop offset="0.4" stop-color="#F2F6FF"/>
      <stop offset="0.73" stop-color="#D4E5F8"/>
      <stop offset="0.89" stop-color="#CCEFF9"/>
      <stop offset="1" stop-color="#99ACD3"/>
    </linearGradient>
    <linearGradient id="recto" gradientUnits="userSpaceOnUse" x1="28.45" y1="26.27" x2="46.45" y2="18.79">
      <stop offset="0" stop-color="#A6C2DF"/>
      <stop offset="0.11" stop-color="#BDDDF4"/>
      <stop offset="0.32" stop-color="#DBE8FA"/>
      <stop offset="0.65" stop-color="#F8FAFF"/>
      <stop offset="1" stop-color="#F5F9FF"/>
    </linearGradient>
    <linearGradient id="glaze" gradientUnits="userSpaceOnUse" x1="28" y1="19" x2="39" y2="45">
      <stop offset="0" stop-color="#97E0F2" stop-opacity="0.53"/>
      <stop offset="0.26" stop-color="#E7F8FF" stop-opacity="0.09"/>
      <stop offset="0.61" stop-color="#F3F7FF" stop-opacity="0"/>
      <stop offset="1" stop-color="#8190CC" stop-opacity="0.47"/>
    </linearGradient>
    <linearGradient id="edge" gradientUnits="userSpaceOnUse" x1="24" y1="15" x2="40" y2="49">
      <stop offset="0" stop-color="#FFFFFF" stop-opacity="0.95"/>
      <stop offset="0.5" stop-color="#FFFFFF" stop-opacity="0.89"/>
      <stop offset="1" stop-color="#E0E9FF" stop-opacity="0.52"/>
    </linearGradient>
    <linearGradient id="silk" gradientUnits="userSpaceOnUse" x1="42" y1="42" x2="47" y2="52">
      <stop offset="0" stop-color="#173EAC"/>
      <stop offset="0.16" stop-color="#1FA9E4"/>
      <stop offset="0.29" stop-color="#86F7FF"/>
      <stop offset="0.44" stop-color="#4EA7FF"/>
      <stop offset="0.68" stop-color="#5358F2"/>
      <stop offset="1" stop-color="#5AE8FC"/>
    </linearGradient>
    <linearGradient id="trim" gradientUnits="userSpaceOnUse" x1="41" y1="43" x2="48" y2="51">
      <stop offset="0" stop-color="#84DAFF" stop-opacity="0.33"/>
      <stop offset="0.35" stop-color="#EBFFFF" stop-opacity="0.94"/>
      <stop offset="1" stop-color="#ADF6FF" stop-opacity="0.68"/>
    </linearGradient>
    <radialGradient id="glow" cx="14" cy="14" r="14" gradientUnits="userSpaceOnUse">
      <stop offset=".557" stop-color="#FFFFFF" stop-opacity="0"/>
      <stop offset=".668" stop-color="#FFFFFF" stop-opacity=".11"/>
      <stop offset=".779" stop-color="#FFFFFF" stop-opacity=".34"/>
      <stop offset=".89" stop-color="#FFFFFF" stop-opacity=".11"/>
      <stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="glint" gradientUnits="userSpaceOnUse" gradientTransform="translate(14 3.1) scale(40 3.1)" cx="0" cy="0" r="1">
      <stop offset="0" stop-color="#FFFFFF" stop-opacity=".34"/>
      <stop offset=".5" stop-color="#FFFFFF" stop-opacity=".11"/>
      <stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="shade" gradientUnits="userSpaceOnUse" cx="0" cy="0" r="1">
      <stop offset="0" stop-color="#162D92" stop-opacity=".72"/>
      <stop offset=".6" stop-color="#1D3DA8" stop-opacity=".52"/>
      <stop offset="1" stop-color="#1D3DA8" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="cool" gradientUnits="userSpaceOnUse" x1="30" y1="19" x2="32.4" y2="24.5">
      <stop offset="0" stop-color="#58B9DE" stop-opacity="0.32"/>
      <stop offset="0.68" stop-color="#73CCE2" stop-opacity="0.16"/>
      <stop offset="1" stop-color="#D2EFFF" stop-opacity="0"/>
    </linearGradient>
  </defs>
  <rect width="64" height="64" rx="14" fill="url(#tile)"/>
  <path fill="url(#glow)" d="M0 14C0 6.27 6.27 0 14 0V14Z"/>
  <path fill="url(#glint)" d="M14 0H54V6.2H14Z"/>
  <path fill="url(#glint)" transform="matrix(0 1 1 0 0 0)" d="M14 0H54V6.2H14Z"/>
  <path fill="url(#glow)" opacity=".52" transform="rotate(180 32 32)" d="M0 14C0 6.27 6.27 0 14 0V14Z"/>
  <path fill="url(#glint)" opacity=".52" transform="rotate(180 32 32)" d="M14 0H54V6.2H14Z"/>
  <path fill="url(#glint)" opacity=".52" transform="matrix(0 -1 -1 0 64 64)" d="M14 0H54V6.2H14Z"/>
  <rect x=".425" y=".425" width="63.15" height="63.15" rx="13.575" fill="none" stroke="url(#rim)" stroke-width=".85"/>
  <path fill="url(#shade)" fill-opacity="0.88" transform="translate(23 48.6) rotate(-15) scale(12 8.5)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#shade)" fill-opacity="0.94" transform="translate(44 42.5) rotate(-24) scale(15.8 8)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#shade)" fill-opacity="0.64" transform="translate(14 40) rotate(-22) scale(6.5 15)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#shade)" fill-opacity="0.75" transform="translate(46 50) rotate(-26) scale(4.4 7.8)" d="M-1 -1H1V1H-1Z"/>
  <path fill="#6BE6FA" fill-opacity="0.44" transform="translate(0 .95)" d="M8.27 30.45C7.91 29.36 8.45 28.64 9.91 28.45C18.09 27.55 23.73 25.73 28.45 26.27C34.64 21.91 40.09 18.45 45.73 17.55C46.82 17.36 47.36 17.91 47.73 18.82L55.73 37.91C56.27 39.36 55.73 40.09 54.64 40.27C47.55 41 43 43 38.27 47.36C37.73 47.91 37.18 48.09 36.27 47.91C30.27 47 23.91 48.82 18.82 51.36C17.55 51.91 16.64 51.55 16.09 50.27Z"/>
  <path fill="url(#cover)" stroke="#ACFFFF" stroke-width="0.38" stroke-linejoin="round" stroke-opacity=".46" d="M8.27 30.45C7.91 29.36 8.45 28.64 9.91 28.45C18.09 27.55 23.73 25.73 28.45 26.27C34.64 21.91 40.09 18.45 45.73 17.55C46.82 17.36 47.36 17.91 47.73 18.82L55.73 37.91C56.27 39.36 55.73 40.09 54.64 40.27C47.55 41 43 43 38.27 47.36C37.73 47.91 37.18 48.09 36.27 47.91C30.27 47 23.91 48.82 18.82 51.36C17.55 51.91 16.64 51.55 16.09 50.27Z"/>
  <path fill="url(#shade)" fill-opacity="0.5" transform="translate(38 46) rotate(-18) scale(13 5)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#silk)" stroke="url(#trim)" stroke-width="0.3" stroke-linejoin="round" d="M41 43C44.09 45.55 42.27 50.82 47.18 53.55L47.36 50.27L50.64 51C46.27 48.64 47.91 44.27 44.45 41Z"/>
  <path fill="#D2FFFF" fill-opacity="0.25" d="M41.91 43.73C43.91 45.91 42.45 50.45 47.18 53.55C43 49.36 44.64 46.09 42.09 43.18Z"/>
  <path fill="url(#shade)" fill-opacity="0.58" transform="translate(23 45) rotate(-11) scale(13 4.6)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#shade)" fill-opacity="0.92" transform="translate(41 40) rotate(-28) scale(14 6)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#frost)" fill-opacity="0.94" stroke="url(#edge)" stroke-width="0.38" stroke-linejoin="round" d="M9.73 26.64C9.18 25.55 9.91 24.82 11 25C17.55 25.36 23 23.18 28.45 26.27C32.27 21.55 38.27 16.82 42.27 14.82C43.36 14.27 44.09 14.64 44.45 15.55L52.27 34.82C52.82 36.27 51.55 37 50.09 37.55C43.73 39.73 40.09 42.27 37.36 47.73C32.45 44.45 26.09 45.36 20.27 47C18.82 47.36 17.73 47.18 17.18 45.91Z"/>
  <path fill="url(#shade)" fill-opacity="0.56" transform="translate(26 42) rotate(-3) scale(11 5.9)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#shade)" fill-opacity="0.72" transform="translate(39 39) rotate(-45) scale(13 6)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#shade)" fill-opacity="0.44" transform="translate(17 35) rotate(-21) scale(5 12)" d="M-1 -1H1V1H-1Z"/>
  <path fill="url(#verso)" d="M28.45 26.27C23.91 19.55 18.45 22.82 12.09 20.09C11.55 19.73 11.18 20.09 11.55 20.82L19.36 41C19.73 41.91 21.36 42.64 24.09 43C29 43.36 32.64 42.45 37.36 47.73Z"/>
  <path fill="url(#recto)" fill-opacity="0.92" d="M28.45 26.27C29.18 17.73 35.73 17 38.27 11.36C38.64 10.64 39 10.82 39.36 11.73L47.55 31.18C48.64 34.09 44.09 36.45 41.91 38.45C39.18 41 37.91 44.09 37.36 47.73Z"/>
  <path fill="url(#glaze)" d="M28.45 26.27C23.91 19.55 18.45 22.82 12.09 20.09C11.55 19.73 11.18 20.09 11.55 20.82L19.36 41C19.73 41.91 21.36 42.64 24.09 43C29 43.36 32.64 42.45 37.36 47.73Z"/>
  <path fill="url(#glaze)" d="M28.45 26.27C29.18 17.73 35.73 17 38.27 11.36C38.64 10.64 39 10.82 39.36 11.73L47.55 31.18C48.64 34.09 44.09 36.45 41.91 38.45C39.18 41 37.91 44.09 37.36 47.73Z"/>
  <path fill="url(#cool)" d="M28.45 26.27C23.91 19.55 18.45 22.82 12.09 20.09C11.55 19.73 11.18 20.09 11.55 20.82L19.36 41C19.73 41.91 21.36 42.64 24.09 43C29 43.36 32.64 42.45 37.36 47.73Z"/>
  <path fill="url(#cool)" d="M28.45 26.27C29.18 17.73 35.73 17 38.27 11.36C38.64 10.64 39 10.82 39.36 11.73L47.55 31.18C48.64 34.09 44.09 36.45 41.91 38.45C39.18 41 37.91 44.09 37.36 47.73Z"/>
  <path fill="none" stroke="url(#edge)" stroke-width="0.41" stroke-linejoin="round" d="M28.45 26.27C23.91 19.55 18.45 22.82 12.09 20.09C11.55 19.73 11.18 20.09 11.55 20.82L19.36 41C19.73 41.91 21.36 42.64 24.09 43C29 43.36 32.64 42.45 37.36 47.73"/>
  <path fill="none" stroke="url(#edge)" stroke-width="0.45" stroke-linejoin="round" d="M28.45 26.27C29.18 17.73 35.73 17 38.27 11.36C38.64 10.64 39 10.82 39.36 11.73L47.55 31.18C48.64 34.09 44.09 36.45 41.91 38.45C39.18 41 37.91 44.09 37.36 47.73"/>
</svg>
```

### `mark.svg` · 单色工具栏与徽记

16 单位画布上保留低左页、高右页与燕尾。书脊留出约 1 单位的斜缝，书签略加宽，靠第二道留白与右页分开。三块实填轮廓共用黑色路径，作为 alpha 遮罩着色。

```xml
<svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="16" height="16" viewBox="0 0 16 16">
  <path fill="#000000" d="M1.1 5.5C3 6.2 4.7 5 6.2 6.75L8.55 12.25C6.3 11.5 5.35 12.15 3.85 12.55Z M7.25 6.3C7.55 4.2 9.4 3.7 10.45 1.8L12.9 7.35C12.35 8.7 10.3 9.1 9.55 11.7Z M10.75 11.25C11.3 10.4 11.7 10.05 12.45 9.65C13.15 10.8 13 12.3 14.85 13.15L12.9 12.85L12.6 14.65C11.1 13.7 11.6 12.3 10.75 11.25Z"/>
</svg>
```

### GPUI 0.3.0 接入与验收

| 位置 | 资源与尺寸 | 绘制规则 |
| --- | --- | --- |
| 欢迎页品牌区、紧凑角标、窗口标题栏 | `mark-brand.svg`，依次为 40、20、22 | `welcome.rs` 和 `title.rs` 改用彩色图像。通过 `cx.svg_renderer()` 的 `parse_svg`、`render_parsed` 与 `SvgSize::ExactSize` 生成 `RenderImage`，用 `img` 按逻辑边长显示 |
| 桌面图标 | 同一彩色源，16、20、22、32、40、48、64、128、256 物理 px | 每档直接从矢量光栅化，保留透明角。不要用 64 px 位图放大 |
| 单色徽记 | `mark.svg`，16 | `svg()` 读取 alpha 遮罩，按 `fg-strong` 着色。悬停只变所在按钮底色 |

`crates/app/src/shell/assets.rs` 应直接返回两份完整 XML，通用描边模板会丢失实心填充。彩色版若走遮罩，底板和前景会合为实心方块。按资源与 `round(逻辑边长 × window_scale)` 的物理边长缓存，跨屏时重新选档，绘制循环内不解析 SVG。

**验收**　两版均用 resvg 0.49.0 从 SVG 直接渲染 16、20、22、32、40、128、256 px。256 px 单图保留透明四角。对照图上排为 `#26282C`、下排为 `#E9EAEE`。每排从左至右为 22、40、128 px 彩色版及 16、32 px 单色版。检查右页顶端高光、页间阴影、书脊与书签的分界。接入后再复核 Windows 125%／150% 下的缩放与着色。

## 2 · 四处界面细则

公共状态沿用 10 号规范。悬停底 `#FFFFFF17`／`#00000012`，选中底 `#2A4371`／`#E3EBFE`，选中文字 `#DFE1E5`／`#000000`，指示条和键盘焦点内环 `#71A1FE`／`#2F5EB9`。在选中底上，文字对比度为 7.50／17.58∶1，指示条为 3.85／5.14∶1。焦点环宽 2，不挤动内容。

### 设置左导航

- 每行高 30、R6，离导航栏左右各 8，行距 2。以行左上为原点，单色图标位于 (12, 7)，尺寸 16×16。标签从 x=36 起，13/18，右留 8，单行省略。
- 选中行铺柔和底色，在 (4, 7) 加 2×16、R1 的竖条。图标、文字不移位，失焦仍保留选中。悬停只作用于行内，禁止整栏齐边蓝条。

### 大纲筛选与页码

- 筛选带高 32，左右各 8。五键依次为标题、图、表、公式、标签，对应 `heading.svg`、`figure.svg`、`table.svg`、`equation.svg`、`tag.svg`。每键 24×24、R6，图 16 居中，间距 2，五键共宽 128。首次仅开启标题，五项可独立切换。开启时用选中底与指示色图标。悬停 400 ms 或键盘聚焦显示名称及开关状态，提示框 R6、内距上下 6 左右 10。
- 大纲行高 24，标题可收缩，页码列右对齐并距右缘 8，中间至少留 8。页码使用 11/16 等宽数字（`tnum`），底高 16、R4、横内距 5，底色 `bg-elev`，文字 `#8C8F95`／`#6C707E`。按总页数位宽预留整列，先省略标题。点标题定位源码，点页码热区跳预览；未解析显示“—”并禁用跳转。

### AI 对话与输入卡

上部线程和上下文独立滚动。输入卡固定在底部，外距 8、R10、1 px `border-popup`、`bg-elev`，聚焦显示蓝色内环。总高 72…200，含上下边各 1、上下内距各 6、输入区 24…152、间隔 4 和底条 30。输入文字 13/20，行内 `@文件` 标签高 18、R4，随文字换行。达到上限仅滚动输入区，底条常驻。

| 单行底条从左到右 | 尺寸与行为 |
| --- | --- |
| 回形针 → Harness 图标 + 模型 ▾ → 脑形图标 + 思考强度 ▾ → 闪电 + Fast | 高 24、R6、图 16，键距 4。回形针宽 24，其余横内距 6。模型名超长先省略；能力由当前 Harness 提供，未支持的选项禁用并说明原因 |
| 弹性空白 → 预览差异 → 发送／复制 | 空白最小 8，预览键高 24，主键高 28、R6、底 `#3871E1` 配白字。可发送时显示发送，手动转交模式显示复制。预览进入逐块审阅，保留原文删除线与独立 ± 列 |

底条左右内距各 6。宽度不足依次收起 Fast、思考强度、预览、主键和模型的文字，保留图标、菜单箭头、提示及无障碍名称。最窄模式六键宽 24、36、36、24、24、28，另有四处 4 间距和 8 弹性空白，卡片最小外宽 210。禁止换行或把发送键挤出视口。

### 性能 HUD

以窗口客户区右下角为锚。性能触发项固定在状态栏最右，右缘距窗口 10。浮层 `right=10`、`bottom=38`，与高 32 的状态栏相隔 6。宽 `min(360, 窗宽 − 20)`，R10，`bg-popup` 为 `#26282C`／`#FFFFFF`，1 px `border-popup` 为 `#33353B`／`#D1D3D9`，黑影偏移 (0, 8)、模糊 24、透明度 45%／14%。

内距 12，标准宽度正好容纳 **142 标签 + 12 间隔 + 180 数值**。每行高 24、12/18，左列放编译耗时、UI 帧耗时 P99、GPU 上传量及缓存占用，右列用等宽数字并将单位与数值一起右对齐。缺值用“—”。窄窗按 142∶180 缩列，长值先换算单位，再省略并提供完整提示。最大高为窗高减 48，仅表体纵向滚动。展开最多刷新 4 Hz，收起停止采样。
