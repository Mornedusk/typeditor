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
 │    Owns: docs/design/08,10–13 & UI/UX pixel-level visual/motion audits
 └── 架构审计院 (Architecture & Code Quality Audit Division · GPT-6.3-Astra Lead + Worker Pool)
      Owns: First-principles architecture & tree-hierarchy audits, pure-Rust time/space & multi-core/GPU bottleneck reviews, Code Complete 2 gates, and adversarial review before release
```

### Chief Architect & Engineering Discipline (Non-Negotiable)
- **First-Principles Concept → Architecture → Code**: Every UI, render, VFS, editor, and AI subsystem MUST form a clean, explicit tree hierarchy (`WindowFrame → ChromeStrips + WorkspacePaneGrid → Pane(IslandFrame + PaneHeader + PaneViewport)`, dynamic layout constraint solver, layered `AssetSource`, single-source `SurfaceTokens` / `MotionTokens`, ultra-thin AI CLI passthrough). Never assume an existing design is reasonable — every architectural audit MUST challenge tree hierarchy, cohesion, and abstraction boundaries FIRST before hunting line-level bugs.
- **Strict Review & Adversarial Adjudication Gate**: Chief Architect owns system architecture and ruthless code review, engaging in independent adversarial adjudication with the Architecture Audit Division (upholding every genuine architectural/performance/dead-code flaw and rejecting dogmatic over-engineering). Any substandard code MUST be **rejected and sent back for rewrite** — never merged out of convenience.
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

### Performance Philosophy: Hard Floor, Uncapped Ceiling · Multi-Core + GPU First · Space-for-Time (Non-Negotiable)
- **Hard Floor, Uncapped Ceiling Across Every Subsystem**: Performance applies equally to **Editor, IDE Core (VFS/Compiler/Index), Preview, AI Passthrough, and Shell UI**. Built from scratch in pure Rust with zero legacy baggage, Typeditor MUST guarantee a strict non-negotiable floor while continuously pushing the performance ceiling upward — if pure Rust doesn't feel dramatically faster than legacy IDEs, the design has failed.
- **Maximize Time & Space Efficiency; Trade Space for Time on Conflict**: Use rock-solid asymptotic data structures (`ropey::Rope`, `rpds::HashTrieMapSync`, `f64` prefix-sum `O(log N)` layout index, `O(1)` normalized-path hash maps, `O(1)` byte-budgeted LRU, BLAKE3 incremental `PageDigest`, `BinaryHeap` priority cancellation, and mature embedded stores such as SQLite if persistent indexing ever warrants it). Whenever time efficiency and memory footprint conflict, decisively **trade space for time** (generous RAM-scaled warm native-DPI preview caches, pre-rendered directional ahead-of-viewport native buffers, chunk-cached VS Code micro-glyph Minimap textures, incremental `comemo` memoization).
- **Multi-Core Parallelism & GPU-First Architecture (Typst-Grade)**: Design every compute-heavy stage from day one for **multi-core CPU parallelism** (adaptive hardware-core worker pools for preview tile rasterization, parallel page digesting/indexing/export, off-thread incremental analysis & vector math) and **GPU-first compositing** via GPUI (Metal / D3D11 / Vulkan GPU-resident `RenderImage` textures & vector paths composited at **240 Hz** with zero redundant CPU redraws).
- **240 Hz Smoothness on 3,000-Page Documents**: Frame period `4.16 ms`; GPUI foreground work P99 `<= 3.5 ms`; zero idle animation frames (`0%` idle CPU when motion settles); per-frame GPU texture upload throttled while always admitting visible HiDPI pages without stutter.
- **Razor-Sharp Native-DPI Preview & Zero Blurry-to-Sharp Flash**: Render AND prefetch adjacent pages at exact physical density `zoom * (96/72) * window_scale` across all integer and fractional scales (`1×`–`3×`, 4K/Retina) with bounded SVG/raster tile crops and aggressive off-viewport job cancellation — NEVER silently downscale visible or prefetched pages into blurry bucket thumbnails.
- **Viewport-Invariant Double-Buffered Rendering Law (Preview · Editor · Minimap — Non-Negotiable)**:
  - **NEVER** bind transient viewport/scroll/edit state (`scrubbing`, subpixel scroll `phase`, in-flight `BuildId`, `FileRev`) into paint lookup keys, and **NEVER** clear or skip existing visual buffers before replacement pixels/spans are ready on screen.
  - **Preview**: Atomic whole-page rendering up to `32 MiB` (`Grid::Whole`), `256 MiB` multi-core scratch, generous `1–2 GiB` warm RAM cache; dragging the scrollbar ALWAYS paints cached pages at 240 Hz and live-renders visible cold pages (zero white-skeleton freeze, zero 512px patchwork, zero `上次成功`/dim flash during normal typing).
  - **Editor**: In-place UTF-8 byte-range shifting for syntax spans, folds, inlay hints, and concealment atoms on edit (zero `.clear()` plain-text flash); `typst-render` 256-level analytic AA + physical-pixel snapping + perceptual stem darkening for crisp math.
  - **Minimap**: Viewport-invariant tile keys, generous `16,384`-row (`256`-chunk) warm cache with proactive pre-rendering, retain-until-replaced stale chunks on edit/refinement, and never discard finished tiles on scroll (zero black-hole pop-in).
- **Zero Main-Thread Blocking**: Compilation, rasterization, diffing, file I/O, font/package loading, PDF/PNG/SVG export, AI subprocess streaming, and dropping large `Arc<PagedDocument>` snapshots MUST run off the UI thread.

### Core IDE Capabilities
- **Production Bidirectional Jump**: Real `typst_ide::jump_from_click` & `jump_from_cursor` across `#include` chapters, math, headings, internal links, and 1×/2× DPI; exact logical-px ↔ pt mapping; anti-feedback sync lock; crisp 900 ms editor pulse & preview teal beacon.
- **Zero-Blank-Flash Error Recovery**: Compile errors preserve the last valid rendered snapshot with a subtle 6% dim overlay and non-blocking banner.
- **Layer-0 i18n**: Strongly typed `TextKey` + `I18nBundle` (`crates/theme`). v1 ships 100% Simplified Chinese with hot-switchable & JSON-extensible locales.
- **AI Writing Collaboration (Universal Persistent Harness UI Thin Layer — Non-Negotiable)**:
  - **Architecture Law**: Typeditor owns ONLY the ultra-thin native UI (Cursor-style floating selection pill, inline `@file`/selection tokens inside the composer text stream + file-tree drag-and-drop, `/` slash-command & skill popover, selectable/copyable rich Markdown + TeX/Typst math chat with collapsible thinking/tool timeline & approval/question cards, inline Diff review) and clean persistent subprocess-tree transport (Job Object / process group).
  - **Persistent Bidirectional Session Protocols FIRST (NEVER Stateless One-Shot CLI Hacks for Native Harnesses)**:
    1. **Standard ACP (`Agent Client Protocol` JSON-RPC over stdio)**: Single unified ACP client driving **`agy acp`**, **`dsh --profile acp`**, and all future ACP-compliant harnesses (OpenCode, Claude Code ACP, Gemini CLI, etc.).
    2. **Codex App-Server (`codex app-server` JSON-RPC 2.0 over stdio)**: Native persistent client driving Codex's full protocol (`model/list`, skills/commands, effort, fast mode, approvals, threads, context usage).
    3. **Raw CLI Fallback (`Custom` only)**: Retained strictly as an escape hatch for user-authored custom scripts.
  - **100% Faithful Passthrough & Zero Faking**: Every slash command (`/`), skill, model, reasoning effort, execution mode, permission/approval gate, interactive question, and context-usage readout MUST be driven live from the active Harness session. **Hardcoded fake model lists, artificial context caps, and Copilot-style top attachment shelves are strictly forbidden.**

### Visual Craft & Geometry Standard
- **Unified Pane Alignment Grid & Single `ChannelGrip` Law**: Every `IslandFrame` (`R_outer = 10px`) enforces ONE shared horizontal rail `PANE_PADDING_X = 8px` across header, search, filter, level, and list bands (`R_outer = R_inner + padding`, verified in window coordinates `<= 0.5px`). All inter-island resize seams share ONE `ChannelGrip` component centered at `(a + b) / 2` of the `6px` `ISLAND_GAP` (`8px` transparent hit strip + centered `2px R1` ink bar).
- **3-Layer Zero-Flicker Editor Concealment**: Separate (A) content-addressed math cache + monotonically retained `SemanticLabelTable` from (B) edit-shifted, content-verified `AtomStore` and (C) read-only `visible_atoms` filter — typing, transient syntax errors, and `set_preview_snapshot` MUST NEVER wipe untouched rendered math or citation atoms.
- **Restrained Micro-Radius System** (NO harsh `0px` right angles on interactive surfaces, NO bubbly `14–24px` / `999px` pills; strictly `R_outer = R_inner + padding`):
  - Paper edge: `2px` · List rows / badges / close buttons: `4px` · Floating tabs / buttons / inputs: `6px` · Island panels / segmented tracks / menus / popovers: `8px` · Modals / dialogs: `10px` max.
- **Modern Chrome**: Floating pill tabs across editor files and bottom drawer; redesigned TitleBar with framed `Ctrl+K` command/search bar and first-class `▶ Compile` / `■ Stop` controls; Floating ↔ Pinned rounded island sidebar + Bottom-Left `⚙` Settings modal; WCAG `>= 4.5:1` text & `>= 3:1` control contrast, Dual Dark/Light themes + true-color-preserving Dark Paper mode.
