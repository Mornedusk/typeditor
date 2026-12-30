# Typeditor · Agent Organization & Engineering Charter

Typeditor is a cross-platform (Windows / macOS / Linux), industrial-grade local Typst IDE built with **Rust + GPUI (`0.3.0`) + `gpui-component` (`1.2.0`) + Typst (`0.15.1`)**.

---

## 1. Organization Architecture (3-Tier Self-Organizing)

```text
总架构院 (Chief Architect · Antigravity · Gemini 4 Neon High)
  — Owner interaction, system architecture, contract freeze, strict code review & release
 ├── 引擎内核部 (Core Engine Division · GPT-6.3-Astra Lead + Worker Pool)
 │    Owns: crates/core/src/{vfs,compiler}, crates/export/src/engine, crates/bench
 ├── 编辑渲染引擎部 (Editor & Render Engine Division · GPT-6.3-Astra Lead + Worker Pool)
 │    Owns: crates/preview/src/{layout,canvas}, crates/editor/src/view
 ├── 工作台体验部 (Workbench Division · GPT-6.3-Astra Lead + Worker Pool)
 │    Owns: crates/theme/src/tokens, crates/sidebar/src/panels, crates/app/src/{shell,main.rs}
 ├── 智写产品部 (AI Writing Product Studio · GPT-6.3-Astra Lead + Worker Pool)
 │    Owns: docs/design/06–07 & crates/ai (thin multi-harness plugin sockets)
 ├── 美学规范院 (Visual Craft & Design Studio · GPT-6.3-Astra Lead + Worker Pool)
 │    Owns: docs/design/08,10,11 & UI/UX pixel-level visual audits
 └── 架构审计院 (Architecture & Code Quality Audit Division · GPT-6.3-Astra Lead + Worker Pool)
      Owns: Independent Code Complete 2 structural audits, coupling/cohesion gates, and adversarial review before release
```

### Chief Architect & Engineering Discipline (Non-Negotiable)
- **Strict Review & Rejection Gate**: Chief Architect owns system architecture and ruthless code review. Any code that violates architectural boundaries, performance budgets, or quality bars MUST be **rejected and sent back for rewrite** — never merged out of convenience.
- **Grow From Architecture, Never Patch Around**: Every feature must grow cleanly from the layered architecture. **Band-aid patches are strictly forbidden.**
- **Delete First, Then Build**: Before modifying existing logic, aggressively delete dead code, obsolete paths, and unused shims. Zero legacy compatibility layers.
- **Root-Cause Bug Fixing**: Never treat symptoms in isolation. Synthesize all observed failure signals to isolate the true root cause, then deliver a fundamental fix.
- **Ruthless Refactoring**: When requirements outgrow a module's shape, the Chief Architect periodically audits and triggers decisive structural refactoring — no hesitation, no sunk-cost compromise.
- **Strict Ownership & Verification**: Never edit outside your owned directories; manifest/contract changes (`Cargo.toml`, `Cargo.lock`, `src/lib.rs`, `src/contracts/**`) escalate to Chief Architect / `W01`. Every deliverable must pass `cargo test --locked` and `cargo clippy --locked -- -D warnings` with real evidence (zero `todo!()`, zero mocks in production paths, zero `unwrap()` on user/file input).

---

## 2. System Architecture

```text
+-------------------------------------------------------------------------------------------------+
|  Layer 2 · typeditor-app (GPUI 240Hz Main Thread · <= 3.5ms UI Work · 4.16ms Frame Period)      |
|  TitleBar (分栏/专注写作/审阅) | Activity Rail (+⚙设置) | Floating↔Pinned Sidebar | StatusBar+HUD |
|  +---------------------------+ +------------------------+ +-----------------------------------+ |
|  | Layer 1 · typeditor-editor| | Layer 1 · preview      | | Future · crates/ai (Thin Harness) | |
|  | Rope + EditorState + IME  | | Single Viewport Canvas | | Implicit Selection + Drop Context | |
|  | 3-Mode Viewport Highlight | | 2 MiB/0.6ms GPU Upload | | Inline Diff + Pluggable Adapters  | |
|  | typstyle + 600ms Pulse    | | cx.drop_image + Beacon | | (ACP / AGY / Codex / DSH / OpenC) | |
|  +------------+--------------+ +-----------+------------+ +-----------------+-----------------+ |
|               | EditTxn / Cursor           | ViewEpoch / Click(pt)          | Context / Diff    |
+---------------|----------------------------|--------------------------------|-------------------+
                v                            |                                | (isolated bridge)
+--------------------------------------------|--------------------------------+-------------------+
|  Layer 0 · typeditor-core (ZERO GPUI)      |           Layer 1 · typeditor-export (ZERO GPUI)   |
|  +-----------------------+    ArcSwapOption|           +--------------------------------------+ |
|  | VFS + Source::edit()  |----PreviewSnapshot--------->| Single-Flight PDF / PDF-A / PNG / SVG| |
|  | typst-kit Fonts/Pkgs  |                 |           | Streaming Pages + Atomic Write       | |
|  | notify 30ms + Deps    |                 |           +--------------------------------------+ |
|  +-----------+-----------+                 |                                                    |
|              v                             |           Layer 1 · typeditor-preview::layout      |
|  +-----------------------+                 +---------->+--------------------------------------+ |
|  | Single-Flight Watch   |                             | f64 Prefix-Sum Virtual Layout        | |
|  | Adaptive EWMA Debounce|                             | BLAKE3 PageDigest (0 Unchanged Rstr) | |
|  | comemo::evict (5/2/0) |                             | 256 MiB Byte LRU + 64-Item Heap      | |
|  | typst_ide Jump/Comp   |                             +--------------------------------------+ |
|  | Off-Thread Drop Retire|                                                                      |
|  +-----------------------+           Layer 0 · typeditor-theme (Dark/Light Tokens + Layer-0 i18n)|
+-------------------------------------------------------------------------------------------------+
                 Layer 3 · crates/bench (3,000p Mixed & 300-Chapter 240Hz Stress Suite)
```

---

## 3. Core Product & Engineering Mandates

### Performance (Non-Negotiable)
- **240 Hz Smoothness on 3,000-Page Documents**: Frame period `4.16 ms`; GPUI foreground work P99 `<= 3.5 ms`; per-frame GPU texture upload throttled (`<= 2 MiB` / `<= 0.6 ms` for batching, while always admitting the first crisp HiDPI visible page per frame).
- **Razor-Sharp HiDPI Preview Without Performance Sacrifice**: Preview rendering MUST deliver crisp, native-DPI quality across all integer and fractional display scales (`1×`, `1.25×`, `1.5×`, `1.75×`, `2×`, `2.25×`, `3×`, 4K/Retina — any `window_scale`) and zoom levels (`实际大小`, `适合页宽`, `适合整页`, presets, arbitrary %, `Ctrl+wheel`) — NEVER silently downscale visible pages into blurry thumbnails to satisfy a low byte cap.
- **Zero Main-Thread Blocking**: Compilation, rasterization, diffing, file I/O, font/package loading, PDF/PNG/SVG export, and dropping large `Arc<PagedDocument>` snapshots MUST run off the UI thread.
- **Real Algorithms Only**: `ropey::Rope` + `typst-syntax` incremental `Source::edit()` + viewport-bounded 3-mode highlighting; in-process real-time Watch with single-flight coalescing, adaptive EWMA debounce, `comemo::evict`, and `notify` reverse-index; `f64` prefix-sum virtual layout (`O(log N)`), BLAKE3 `PageDigest` diffing, 256 MiB byte-budget LRU + `cx.drop_image`, 64-item priority cancellation heap.

### Core IDE Capabilities
- **Production Bidirectional Jump**: Real `typst_ide::jump_from_click` & `jump_from_cursor` across `#include` chapters, math, headings, internal links, and 1×/2× DPI; exact logical-px ↔ pt mapping; anti-feedback sync lock; 600 ms editor pulse & 700 ms preview teal beacon.
- **Zero-Blank-Flash Error Recovery**: Compile errors preserve the last valid rendered snapshot with a subtle 6% dim overlay and non-blocking banner.
- **Layer-0 i18n**: Strongly typed `TextKey` + `I18nBundle` (`crates/theme`). v1 ships 100% Simplified Chinese (`分栏` / `专注写作` / `审阅`, `文件` / `大纲` / `宏包` / `符号`, `问题` / `构建日志` / `耗时`) with hot-switchable & JSON-extensible locales.
- **AI Writing Collaboration (Thin Harness Model)**: Zero-action implicit selection context (`Ctrl+L` for multi-selection stacking), drag-and-drop files/chapters into chat footer, preview/diagnostic quick-ask, Inline Diff accept/partial/reject, ultra-thin pluggable `HarnessAdapter` (`ACP`, JSON-RPC/NDJSON, CLI) for **AGY, Codex, DSH, OpenCode, Claude Code**, and future agents.

### Visual Craft & Geometry Standard
- **Restrained Micro-Radius System** (NO harsh `0px` right angles on interactive surfaces, NO bubbly `14–24px` / `999px` pills; strictly `R_outer = R_inner + padding`):
  - Paper edge: `2px` · List rows / badges / close buttons: `4px` · Floating tabs / buttons / inputs: `6px` · Island panels / segmented tracks / menus / popovers: `8px` · Modals / dialogs: `10px` max.
- **Modern Chrome**: Floating pill tabs across editor files, bottom drawer, and titlebar layout switcher; Floating ↔ Pinned rounded island sidebar + Bottom-Left `⚙` Settings modal; optical 4px list insets, WCAG `>= 4.5:1` text & `>= 3:1` control contrast, Dual Dark/Light themes + true-color-preserving Dark Paper mode.
