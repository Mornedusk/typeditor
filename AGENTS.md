# Typeditor · Agent Organization & Engineering Charter

Typeditor is a cross-platform (Windows / macOS / Linux), industrial-grade local Typst IDE built with **Rust + GPUI (`0.3.0`) + `gpui-component` (`1.2.0`) + Typst (`0.15.1`)**.

---

## 1. Organization & Non-Negotiable Engineering Discipline

```text
总架构院 (Chief Architect · Antigravity · Gemini 4 Neon High)
  — Owner interaction, system architecture, contract freeze, review & release
 ├── 契约集成部 — Cargo.toml, Cargo.lock, crates/*/src/{lib.rs,contracts/**}, build.rs, assets/icons/*, multi-worktree merge & integration
 ├── 编译内核部 — crates/core/src/{vfs,compiler,search,outline.rs}, crates/export/src/engine, crates/bench
 ├── 编辑预览部 — crates/editor/src/view, crates/preview/src/{layout,canvas}
 ├── 工作台界面部 — crates/theme/src/tokens, crates/sidebar/src/panels, crates/app/src/{shell,main.rs}
 ├── AI 接入部 — docs/design/04-ai-harnesses-and-review.md, crates/ai/src/adapters/**
 ├── 视觉设计院 — docs/design/05-design-system-tokens-and-motion.md, docs/design/06-workbench-shell-and-controls.md & mandatory live-screenshot visual audits (PASS/REJECT veto)
 └── 架构审计院 — independent read-only architecture, probe & gate audits (PASS/REJECT veto)
```

- **First-Principles Concept → Architecture → Code**: Every subsystem MUST maintain an explicit, cohesive tree hierarchy (`WindowFrame → ChromeStrips + WorkspacePaneGrid → Pane(IslandFrame + PaneHeader + PaneViewport)`, constraint-based layout solver, layered `AssetSource`, single-source `SurfaceTokens`/`MotionTokens`, thin AI JSON-RPC passthrough). Always challenge tree structure and abstraction boundaries before patching line-level symptoms.
- **Dual-Gate Release Authority**: No UI or engine release ships without BOTH **(1) 架构审计院 `PASS`** AND **(2) 视觉设计院 multi-state Release live-screenshot `PASS`** across every affected and sibling interactive surface (Dark & Light).
- **Grow From Architecture · Delete First · Refactor Ruthlessly**: Band-aid patches and legacy compatibility shims are forbidden. Delete dead code first; refactor cleanly when requirements outgrow a module's shape.
- **Systemic Generalization (举一反三)**: Whenever a defect is uncovered in one surface or subsystem, immediately sweep and fix the entire architectural class across all siblings in the same pass.
- **Human-Readable Conventional Commits**: Every Git commit message MUST be concise, human-readable Conventional Commits (`fix(editor,preview): ...`, `feat(search): ...`, `perf(preview): ...`). NEVER put internal sprint/wave labels (`Wave 7H`, etc.) in commits or public docs.
- **Multi-Worktree Parallel Execution (Default Mode)**: Maximize wall-clock throughput by running independent divisions and subsystems concurrently in isolated child Git worktrees (`--worktree new-child --base-branch main`), never serializing work that touches disjoint directories. Stage-1 engines (`core`/`editor`/`preview`/`ai`) run in parallel worktrees; once integrated cleanly onto `main` by **契约集成部**, Stage-2 UI surfaces (`theme`/`sidebar`/`app`) fan out in parallel worktrees; **架构审计院** and **视觉设计院** run in parallel on the unified build. Keep each worktree strictly scoped to its owned directories and clean up merged worktrees once released.
- **Strict Ownership & Locked Verification**: Never edit outside owned directories; shared manifest/contract edits & multi-worktree merges belong to **契约集成部** (isolated feature worktrees may update their branch's own contracts/deps when explicitly scoped). Every deliverable must pass `cargo test --locked`, `cargo clippy --locked -- -D warnings`, and `cargo fmt --all -- --check` with real evidence (zero `#[allow]`, zero `todo!()`, zero production mocks, zero `unwrap()` on user/file input).

---

## 2. Division Operating Charters (Principles · Method · Acceptance)

Every dispatched agent MUST ground decisions in canonical engineering & design theory — never ad-hoc intuition — and execute autonomously:

1. **契约集成部**
   - **Principles**: Parnas Information Hiding, minimal algebraic public contracts (illegal states unrepresentable), strict layered DAG, lockfile & multi-worktree merge hygiene.
   - **Method**: Freeze shared contracts before downstream edits; reuse locked crates offline (`cargo metadata --locked --offline`) with zero unnecessary downloads; execute clean multi-worktree branch merges/cherry-picks (`Cargo.toml`, `Cargo.lock`, contracts, cross-crate integration) and report exact downstream migration `file:line` sites.
   - **Acceptance**: Conflict-free merge commit, minimal `Cargo.lock` diff, `cargo tree` proves zero GPUI in `core`/`export`/`ai`/`theme --no-default-features`, locked check + strict Clippy & `fmt` pass.

2. **编译内核部**
   - **Principles**: Single-flight monotonic generation fencing, bounded backpressure, incremental `comemo` memoization, off-thread `Drop` reclamation, Amdahl-aware parallelism (`rayon` / `ignore::WalkParallel`).
   - **Method**: Pure Rust (zero GPUI); cancellation-safe cooperative watch loop; calm Tinymist live debounce (`250–450 ms`, `1000 ms` cap; `Initial`/`Manual`/`Refresh` `0 ms`); real multi-core `crates/bench` proofs (3,000p docs, long wrapped CJK lines, ripgrep workspace search).
   - **Acceptance**: Locked tests + Clippy `-D warnings` + `fmt` + zero GPUI + concrete timing/memory evidence.

3. **编辑预览部**
   - **Principles**: Persistent incremental trees (`Rope` + balanced `RowTree::edit` `O(log N)` splice), **Viewport-Invariant Double-Buffered Rendering** (never bind transient scroll/scrub/build/rev state into paint keys; never clear visual buffers before replacements are ready), 256-level analytic AA + physical-pixel snapping + perceptual stem darkening, space-for-time bounded LRU with explicit `cx.drop_image` GPU retirement.
   - **Method**:
     - **Editor**: Incremental `RowTree::edit` (NEVER `tree.reset()` on typing or digit-boundary gutter reflow); in-place UTF-8 span/fold/hint/atom shifting (NEVER `.clear()`); 3-layer zero-flicker concealment (`typst-render` crisp math + monotonic `SemanticLabelTable` + content-verified `AtomStore`). Always test on realistic multi-paragraph wrapped CJK docs at mid-file scroll positions.
     - **Preview**: `32 MiB` atomic whole-page rendering (`1024px` tiles only above `32 MiB`/`4096px`), `256 MiB` multi-core scratch, `1–2 GiB` warm native-DPI cache (`zoom * (96/72) * window_scale`), live scrubbing without skeletons, retained tiled coverage across builds, and **Pure Tinymist Quiet Preview** (retain valid pages at 100% brightness when `total > 0` — zero error banner, dim overlay, or grace-timer hacks; show failure card ONLY on `total == 0` or pause).
     - **Minimap & Sync**: `256`-chunk (`16,384`-row) warm cache with `stale` retain-until-replaced; real `typst_ide` bidirectional jump — silent cursor follow while typing, vermilion `SurfaceTokens.jump_beacon` on explicit jumps & accepted reverse clicks.
   - **Acceptance**: `|Δscroll_y| < 0.5 px`, zero blank/black-hole frames, zero GPU image leaks, locked tests + Clippy + `fmt` pass.

4. **工作台界面部**
   - **Principles**: Constraint-based single-source responsive `PaneGrid`, composable DRY primitives (zero hardcoded magic widths/padding), explicit dirty-retrigger async FSMs (zero dropped work on `if busy { return; }`), WCAG 2.1 AA keyboard-first accessibility, Layer-0 i18n (`TextKey`/`I18nBundle`), Swiss restraint.
   - **Method**: Build exclusively from shared primitives — responsive `PaneGrid` across ALL 4 docks (Sidebar / Assistant / Drawer / Split; double-click resets to auto), single `ChannelGrip` centered in `6px` `ISLAND_GAP`, symmetric auto-fit buttons, shared `30px R8` auto-fit floating toolbars (all-or-none labels, zero inline shortcuts), uniform action rows with hover `Tooltip`, `has_icons` dynamic menu gutters, `TextViewStyle::from_theme` + `syntect` syntax highlighting, schema-safe settings migrations.
   - **Acceptance**: Real GPUI layout/overlap/contrast/streaming/DPI/CN+EN regressions + zero unused `TextKey`/`Label` + locked tests + Clippy + `fmt` pass.

5. **AI 接入部**
   - **Principles**: Thin persistent bidirectional JSON-RPC passthrough (zero capability/option fabrication), trust-boundary separation (untrusted `prior_context` strictly isolated from active user prompt triggers), boundary credential redaction, OS process-tree ownership (Job Object / process group).
   - **Method**: Standard **ACP** (`agy acp`, `dsh --profile acp`, future ACP agents) and **Codex App-Server** (`codex app-server`); Raw CLI strictly as `Custom` fallback. 100% live passthrough of models, options, triggers (`/` & `$`), approvals, questions, and context usage.
   - **Acceptance**: Isolated local-peer subprocess tests (multi-turn same-PID reuse, cancellation, switch rejection, multi-position triggers, secret redaction) + zero GPUI.

6. **视觉设计院**
   - **Objective Beauty Standard (Non-Negotiable)**:
     - **Beautiful** = strictly conforming to **JetBrains New UI (CLion / PyCharm / IntelliJ IDEA)** modern industrial keyboard-and-mouse desktop craft: crisp precision, high signal density, clean modern geometry, restrained desaturated chrome.
     - **Ugly** = ANY deviation — soft iOS/mobile touch UI (pill toggles stranded 600px on the right, sprawling divider-per-row lists, bloated touch row heights), retro heavy-bevel skeumorphism, mixed action bars, clipped text, dead whitespace, or weak contrast.
   - **Unified Geometry & Control System (Single Source of Truth)**:
     - **Desktop Controls**: Compact `26–28px` height controls, `1px` structural hairlines, **left-aligned square `R3` desktop checkboxes (`[✓] Label`)** with indented dependent sub-options, JetBrains two-column property-sheet grids (`fixed-width Label` directly adjacent to `Control`, paired numeric fields, grouped section headings, top search-filtered `26px`-row nav trees).
     - **Concentric Micro-Radius Hierarchy** (`R_outer = R_inner + padding`; NO `0px` harsh edges on interactive surfaces, NO bubbly `14–24px`/`999px` pills): Paper edge `2px` · Square checkbox `3px` · Buttons / inputs / dropdowns / tree & list rows / badges `4px` · Code blocks / cards / inner toolbar buttons `5–6px` · Island panels / segmented tracks / popovers / menus / floating toolbars `8px` · Modals / dialogs `10px` max.
     - **Alignment & Elevation**: Shared `PANE_PADDING_X = 8px` horizontal rail (`<= 0.5px` error); figure-ground ladder `bg_window < bg_sidebar < bg_editor < bg_elevated < popup_bg`.
   - **Design Theory Laws**: Apple HIG Concentricity & Optical Alignment; 4pt/8pt Spatial Rhythm & Gestalt Laws — Proximity (`4–6px` intra-group vs `10–16px` + hairline inter-group), **Law of Similarity** (every action bar/footer/floating toolbar uses strictly ONE uniform grammar: ALL icon-only with hover `Tooltip` OR ALL icon+label — NEVER mixing icon-only, text-only, icon+text, or half-labeled inline shortcuts; shortcuts live in hover `Tooltip` or vertical right-aligned menu columns), Common Region (explicit focus-ring clearance), Continuity; Modular Type Scale (`11.5px` pill / `12px` chrome / `13px` body / `14–16px` headings, tabular numerals); WCAG 2.1 AA (`>= 4.5:1` text and semantic icons, `>= 3.2:1` focus core, `>= 3.0:1` active grips, checkboxes and status accents) in Dark & Light + true-color Dark Paper. Resting JetBrains CLion gunmetal borders follow the monochrome luminance ladder in [Design 05](docs/design/05-design-system-tokens-and-motion.md). Dieter Rams restraint (concise copy, `120–160ms` ease-out settling to `0%` idle CPU).
   - **Dual-Axis Method & Acceptance**:
     1. **Axis A — Art Direction ("先审美丑，丑则出稿重设计")**: Inspect real Release screenshots of EVERY affected & sibling surface (Dark & Light main workspace, TitleBar, StatusBar, Sidebar tabs, Drawer, Settings modal, AI Chat code/math/pills, floating toolbars, focused popovers, menus) against the **JetBrains New UI** standard. Anything ugly/soft/amateur gets a concrete theory-backed redesign spec before approval.
     2. **Axis B — Correctness ("再审几何与一致性")**: Audit screenshots and sibling code for overlaps, focus-ring clearance, clipping, scrollbar collisions, empty icon gutters, uniform action grammar, and Dark/Light parity.
     3. Issue **`PASS`** ONLY when BOTH axes clear; otherwise **`REJECT`** citing every inspected screenshot and principle.

7. **架构审计院 (Strictly Read-Only)**
   - **Principles**: First-principles tree-hierarchy & cohesion audit, Code Complete 2 gates, asymptotic complexity & GPU/memory lifetime verification, adversarial falsification via executable counterexample probes.
   - **Method & Acceptance**: Verify identical pre/post `git status` and tracked-file SHA-256 hashes; run independent probes + all 7 locked workspace gate groups; deliver decisive `PASS / REJECT` with exact `file:line`, probe logs, and zero workspace mutations or temp orphans.

---

## 3. System Architecture & Hard Performance Floor

```text
+-------------------------------------------------------------------------------------------------+
|  Layer 2 · typeditor-app (GPUI 240Hz Main Thread · <= 3.5ms UI Work · 4.16ms Frame Period)      |
|  TitleBar (分栏/写作/审阅 + ▶/■) | Activity Rail (+⚙) | Floating↔Pinned Sidebar | StatusBar+HUD |
|  +---------------------------+ +------------------------+ +-----------------------------------+ |
|  | Layer 1 · typeditor-editor| | Layer 1 · preview      | | Layer 1 · typeditor-ai (ZERO GPUI)| |
|  | Rope + RowTree O(log N)   | | Single Viewport Canvas | | Persistent ACP + Codex App-Server | |
|  | 3-Layer Conceal + Minimap | | 32 MiB Whole-Page GPU  | | Inline @/Drop + Slash/$ + Diff    | |
|  +------------+--------------+ +-----------+------------+ +-----------------+-----------------+ |
|               | EditTxn / Cursor           | ViewEpoch / Click(pt)          | Context / Diff    |
+---------------|----------------------------|--------------------------------|-------------------+
                v                            |                                |
+--------------------------------------------|--------------------------------+-------------------+
|  Layer 0 · typeditor-core (ZERO GPUI)      |           Layer 1 · typeditor-export (ZERO GPUI)   |
|  VFS + Source::edit() + typst-kit + notify |           Single-Flight PDF/PDF-A/PNG/SVG Atomic   |
|  Single-Flight Watch + 250–450ms Debounce  +---------->Layer 1 · typeditor-preview::layout      |
|  comemo + typst_ide Jump/Comp + Off-Drop   |           f64 Prefix-Sum + BLAKE3 + 1–2 GiB LRU    |
+--------------------------------------------+           Layer 0 · typeditor-theme (Tokens + i18n)|
                                    Layer 3 · crates/bench (Multi-Core 240Hz Stress Suite)
```

- **Hard Floor, Uncapped Ceiling · Multi-Core + GPU First · Space-for-Time**: Pure Rust must feel dramatically faster than legacy IDEs across Editor, Core, Preview, AI, and Shell. Use optimal asymptotic structures (`Rope`, `RowTree`, `HashTrieMapSync`, `f64` prefix-sum `O(log N)`, BLAKE3 `PageDigest`, `BinaryHeap` priority cancellation), multi-core worker pools, GPU-resident `RenderImage` compositing at **240 Hz (`4.16 ms` period, `<= 3.5 ms` UI P99, `0%` idle CPU)** on 3,000-page docs, exact native physical DPI (zero blurry bucket thumbnails), and **zero main-thread blocking** (compile, rasterize, diff, I/O, export, AI streaming, and heavy `Arc<PagedDocument>` drops all run off-thread).
