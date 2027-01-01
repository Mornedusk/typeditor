# Typeditor · Self-Organizing Swarm & Engineering Charter

Typeditor is a cross-platform (Windows / macOS / Linux), industrial-grade local Typst IDE built with **Rust + GPUI (`0.3.0`) + `gpui-component` (`1.2.0`) + Typst (`0.15.1`)**.

> **Charter Size Guard**: Keep `AGENTS.md` strictly **`<= 20,000` bytes** (leaving >= 4 KB headroom under host rule auto-injection limits) so zero lines are ever truncated on cold start. Edit by deleting/tightening first—never accrete.

---

## 1. Three-Tier Self-Organizing Swarm Topology & Cold-Start Protocol

```text
Tier 1 · 总架构院 (Chief Architect · Main Agent)
  — Strictly 2 functions (NEVER bypass Tier 2 to micromanage Tier 3):
    (1) Align granularity with Owner (intent, constraints, trade-offs, acceptance bar)
    (2) Dispatch precision, complete, unambiguous directives strictly to Tier 2 Division Managers
 │
 ▼  Uniform Single-Path Dispatch (Zero "standard vs hard" ambiguity · 8–32 concurrent agents)
Tier 2 · 部门经理层 (Division Managers · `GPT-6.3 Astra xhigh` · One isolated worktree per slice)
  — Reads real code, writes signature-level work orders for Tier 3, enforces mandatory 8-Point Red-Team Review:
    ├── 契约集成部 — Cargo.toml/lock, crates/*/src/{lib.rs,contracts/**}, build.rs, assets/icons/*, multi-worktree integration,全仓文档总编审与删改重写
    ├── 编译内核部 — crates/core/src/{vfs,compiler,lsp,search,outline.rs}, crates/export/src/engine, crates/bench
    ├── 编辑预览部 — crates/editor/src/view, crates/preview/src/{layout,canvas}
    ├── 工作台界面部 — crates/theme/src/tokens, crates/sidebar/src/panels, crates/app/src/{shell,main.rs}
    ├── AI 接入部 — docs/design/04-ai-harnesses-and-review.md, crates/ai/src/adapters/**
    ├── 视觉设计院 — docs/design/05-design-system-tokens-and-motion.md, docs/design/06-workbench-shell-and-controls.md & live-screenshot veto
    └── 架构审计院 — strictly read-only architecture, deep performance/memory/VRAM profiling, code-vs-doc consistency & adversarial falsification veto
 │
 ▼  Delegated Implementation & Immediate Bounce-Back Loop (Author ≠ Reviewer)
Tier 3 · 编码执行层 (Coding Workers · `GPT-6.2 Sol` low/medium; local `Qwen4 35B` strictly for pure data/i18n/tokens/docs/unit tests)
  — Focused implementation & unit tests inside frozen structs/fn signatures assigned by Tier 2. Never self-approves.
```

### Cold-Start 6-Step Autonomous Loop (新会话自动按此运转，无需 Owner 催促)
1. **Align Granularity (Tier 1 ↔ Owner)**: Confirm intent, constraints, trade-offs, and acceptance bar concisely (skip extra round-trips if unambiguous).
2. **Parallel Reconnaissance & Upstream Prior Art**: Spawn 2–4 read-only research agents simultaneously to inspect real codebase boundaries + open-source production precedents (**Zed / VS Code / IntelliJ Platform / SumatraPDF / Tinymist**) BEFORE writing specs or choosing non-trivial thresholds.
3. **Disjoint Slicing & Parallel Worktree Fan-Out (`8–32` 并发，覆盖 4 路保守默认)**: Slice down to disjoint module boundaries (`core/vfs`, `core/compiler`, `core/lsp`, `preview/raster`, `preview/scheduler`, `editor/view`, `sidebar+ai`, `app/shell`) with minimal frozen contract hooks; write self-contained `--spec-file`s and launch ALL independent Tier-2 Managers in **ONE parallel batch command** (`--worktree new-child`, NEVER serial 1-by-1). When `> 6` Rust worktrees test concurrently on one host, pass `RUST_TEST_THREADS=4` to prevent CPU-contention timeouts while coding/research/review stay 100% parallel.
4. **Tier-2 → Tier-3 Delegation & Mandatory 8-Point Red-Team Review**: Each Tier-2 Manager (`GPT-6.3 Astra xhigh`) locks exact file/struct/fn signatures for Tier-3 (`GPT-6.2 Sol`), enforces all 8 review cuts (bouncing defects directly back to Tier-3), verifies locked gates, and reports clean commit SHA + structured **`Follow-up Defects`**.
5. **Event-Driven DAG Continuation & Integration**: On every `worker_done`, spot-check immediately (bounce back on any shortcut/leak/hardcoding), branch dependent downstream slices **directly off the finished upstream branch** (`--base-branch <upstream>`) without waiting for unrelated siblings, and spawn sibling audit/fix nodes for reported `Follow-up Defects`. Dispatch **契约集成部** early when upstream slices finish to merge onto `main`, wire cross-crate hooks, run all 7 locked gate groups, and build Release.
6. **Tree-Reduce Parallel Dual-Gate Audits**. Reserve an idle desktop FIRST (~30 s, no competing CPU work). Run `python scripts/capture_release_shots.py --project <entry.typ|dir> --out-dir <fresh-dir> --states main page thumbs_bottom settings --target-page <mid>` for both Release themes and `manifest.json` (`--dry-run` checks paths/hashes without GUI). Then launch **视觉设计院 ∥ 架构审计院** simultaneously. Each reduces parallel read-only findings once. **Fast Re-Audit Protocol**: on bounce-back fix rounds, run incremental verification (affected crates + targeted adversarial probes only; defer Release rebuild & full locked gates until all fixes converge), and if commits after a verified Visual `PASS` have zero UI/theme/layout/assets/i18n diff, reuse that Visual `PASS` with final HEAD & Release hash verification instead of re-capturing. Only after BOTH `PASS`, clean merged child worktrees and report verified results. Interrupt Owner only for architectural forks, blockers or external push/tag/release.

### Ironclad Swarm Rules (主动探测 · 先删后写 · 防偷懒锁)
- **Strict 3-Tier Chain + Anti-Laziness Lock**: Accept small handoff overhead for zero "simple vs hard" ambiguity and mandatory **Author ≠ Reviewer** on every task. **2-Round Takeover Breaker**: if Tier 3 fails compilation or 8-Point Review **twice** on the same sub-unit, Tier 2 takes over ONLY that single stuck sub-unit. **Audit lock**: Tier 2 is strictly FORBIDDEN from coding directly without logging 2 genuine Tier-3 dispatch + point-by-point bounce-back records.
- **Tier-2 8-Point Red-Team Review Cuts**:
  1. *Delete-First & dead/defensive bloat*: reject any refactor leaving old code paths, legacy fallbacks, unused helpers, silent `.ok()`/`let _ =` swallowing, needless `.clone()`, or shims.
  2. *Pseudo-abstractions & duplication*: single-caller empty wrappers or copy-pasted logic needing a shared primitive.
  3. *Arbitrary magic constants*: cache sizes, timeouts, retries, or dimensions lacking upstream precedent or mathematical derivation.
  4. *CPU/GPU memory leaks*: unbounded `Vec`/`HashMap`, missing `cx.drop_image` in `on_release`, allocations/I/O/async spawns inside `render()`, full-file `Rope::to_string()`.
  5. *Concurrency & fake cancellation*: holding locks across I/O/heavy work, TOCTOU windows, non-preemptible black-box calls, orphan threads/processes.
  6. *Cross-platform traps*: hardcoded `/` or `\`, unnormalized macOS `/private/var` symlinks or Windows 8.3 short paths, `ctrl-` without macOS `cmd-`.
  7. *Toy or weakened tests*: happy-path-only or single-image fake stress tests, `sleep()` guesses, weakened assertions.
  8. *Scope & gate violations*: edits outside allowed paths, `#[allow(...)]` Clippy bypasses, unintended `Cargo.lock` diffs, broken downstream contracts.
- **Active Sensing & Horizontal Sweep**: Every agent scans adjacent boundaries for sibling leaks, god-object rot, or contract mismatches and reports `Follow-up Defects` (`file:line`, impact, root cause); systemic defects trigger immediate repo-wide parallel audits.
- **2-Strike Rewrite Breaker & Delete-Before-Rewrite (二振熔断 · 先删后写)**: If any subsystem regresses or needs patching twice, **local patching is strictly forbidden**. Halt → parallel upstream research + realistic heavy-doc profiling → **DELETE obsolete code, knobs, and dead branches FIRST**, then clean-room rewrite so LOC shrinks instead of accreting.
- **Clean-Room IP Hygiene**: Absorb only public algorithms/principles from upstream repos; delete temporary reference scratch before coding; write 100% original Rust (zero GPL/C++ translation).

---

## 2. Non-Negotiable Engineering Discipline

- **First-Principles Concept → Architecture → Code**: Cohesive tree hierarchy (`WindowFrame → ChromeStrips + WorkspacePaneGrid → Pane`, independent GPUI `Entity` panels with scoped `cx.notify()` and RAII `on_release`, single-source tokens, thin AI JSON-RPC passthrough).
- **Dual-Gate Release Authority**: Zero releases ship without BOTH **架构审计院 `PASS`** AND **视觉设计院 multi-state Release live-screenshot `PASS`** (Dark & Light).
- **Atomic Code + Doc Sync (Delete-First)**: Every division altering architecture/behavior MUST simultaneously delete stale text and update its owned `docs/design/01–06*.md` in the same branch; **契约集成部** owns global doc pruning/rewriting & dead-link gates; **架构审计院** vetoes code-vs-doc drift.
- **Strict Ownership & Locked Gates**: Never edit outside owned paths; shared manifest/contract merges belong to **契约集成部** (scoped offline dependency edges allowed only with zero added/changed crate versions). Mandatory gates: `cargo test --locked`, `cargo clippy --locked -- -D warnings`, `cargo fmt --all -- --check` (zero `#[allow]`, `todo!()`, mocks, or `unwrap()` on user/file input).
- **Human-Readable Conventional Commits**: Concise Conventional Commits (`fix(editor,preview): ...`, `refactor(preview): ...`); never put internal sprint/wave labels in commits or public docs.

---

## 3. Division Charters (Principles · Method · Acceptance)

1. **契约集成部 (Integration · Contracts · Documentation Editor-in-Chief)**
   - **Scope**: Shared manifests/contracts, offline lockfile hygiene, multi-worktree merges, cross-crate wiring, AND **global documentation stewardship** (`README.md`, `docs/design/**` review, ruthless pruning/rewriting of redundant or stale docs, cross-doc consistency, zero dead links/anchors/internal tags).
   - **Acceptance**: Conflict-free merges, minimal `Cargo.lock` diff (zero unintended version changes), `cargo tree -e normal,build` proves zero GPUI in `process`/`core`/`export`/`ai`/`theme --no-default-features`/`preview --no-default-features --features layout`, zero dead local doc links, full locked workspace tests + strict Clippy + `fmt`.

2. **编译内核部 (Core · Export · Bench Infrastructure)**
   - **Scope**: Metadata/payload VFS separation (IntelliJ `PersistentFS`/Zed `Worktree`), bounded binary asset LRU + immediate raw release after `.typ` parse, OS-shared read-only `Mmap` for immutable system fonts (`fontdb`/`cosmic-text`), event-driven stepped `comemo` eviction (Tinymist/Typst, zero idle timers), host-proportional RAM governance including `tinymist.exe` PID + RAM-adaptive budget `min(setting, max(192 MiB, free_ram / 2))`, incremental UTF-8 LSP deltas (Zed/Tinymist), lazy on-demand sync (`typst-ide`), off-thread `Drop`, `crates/bench` multi-core stress harness.
   - **Acceptance**: Zero GPUI + locked tests + strict Clippy + `fmt` + concrete timing/RAM proofs on heavy multi-PDF & 3,000p docs.

3. **编辑预览部 (Editor · Preview)**
   - **Editor**: Incremental `RowTree::edit` `O(log N)` (never `tree.reset()`); in-place UTF-8 span/fold/hint/atom shifting; `O(viewport)` minimap (`visible + small overscan`) + shared process-wide glyph atlas + immediate `cx.drop_image` on tab deactivation; shared font store, deterministic `on_release` GPU drops, clean math without uncoordinated `comemo::evict`.
   - **Preview**: Clean-room preemptible Typst `Frame` renderer (`< 2 ms` cancel, 4-bin subpixel `GlyphCache`, conservative tile bounding-box culling) + persistent `PdfAssetCache` (`hayro::RenderCache` reused across main/zoom/thumbnails, zero `2560 px` hack); fast/slow dual-lane isolation (pure-text pages never starved by heavy PDFs); LIFO visible-first queue + scrub heavy-page dwell; budget-aware chained single-page predictive prewarm; ancestor-tile fallback with device-pixel snapping; **Pure Tinymist Quiet Preview**; **never** stretch thumbnails onto the main canvas (`StandInCost` main-only).
   - **Acceptance**: 22p multi-PDF & 3,000p stress tests, pixel parity vs `typst-render`, `|Δscroll_y| < 0.5 px`, zero blank/black-hole frames, zero GPU leaks, locked tests + Clippy + `fmt`.

4. **工作台界面部 (Theme · Sidebar · App Shell)**
   - **Scope**: Zed-style independent GPUI `Entity` panels/modals (scoped `cx.notify()` + RAII `on_release`), single `PaneGrid` across 4 docks + `ChannelGrip` in `6px` `ISLAND_GAP`, visibility-gated dirty-only search (VS Code `SearchView`), `DiskStamp` conflict detection (zero duplicate `Rope`), delta-only multi-file undo, zero live GPUI entities/compilers in parked AI sessions, single persistent `sysinfo::System` querying known PIDs only, WCAG 2.1 AA, Layer-0 i18n (`TextKey`/`I18nBundle`).
   - **Acceptance**: GPUI layout/overlap/contrast/DPI/CN+EN/RAII + cross-platform canonical-path tests + zero unused `TextKey` + locked tests + Clippy + `fmt`.

5. **AI 接入部**
   - **Scope**: Thin persistent bidirectional JSON-RPC passthrough (**ACP** & **Codex App-Server**; Raw CLI strictly `Custom` fallback), zero capability fabrication, `prior_context` trust-boundary isolation, secret redaction, OS process-tree ownership (Job Object/process group) + `LiveSession::pid()`.
   - **Acceptance**: Isolated local-peer subprocess tests (multi-turn same-PID reuse, cancel, switch rejection, PID telemetry, redaction) + zero GPUI.

6. **视觉设计院 (Art Direction & Live-Screenshot Veto)**
   - **Objective Beauty Standard**: Strictly **JetBrains New UI (CLion / PyCharm / IntelliJ IDEA)** desktop craft—crisp precision, high signal density, restrained desaturated chrome. Reject ANY iOS/mobile touch bloat, stranded pill toggles, divider-per-row sprawl, mixed action bars, clipped text, dead whitespace, or weak contrast.
   - **Geometry & Design Laws**: `26–28px` desktop controls, `1px` hairlines, left-aligned square `R3` checkboxes (`[✓] Label`), JetBrains two-column property-sheet grids, `26px`-row search-filtered nav trees; **Concentric Micro-Radius** (Paper `2px` · Checkbox `3px` · Inputs/buttons/rows/badges `4px` · Code/cards/inner toolbar `5–6px` · Panels/popovers/menus/floating toolbars `8px` · Modals `10px` max; no `0px` harsh interactive edges, no `14–999px` pills); `PANE_PADDING_X = 8px` rail (`<= 0.5px` error); **Law of Similarity** (strictly ONE grammar per bar: ALL icon-only + hover `Tooltip` OR ALL icon+label, zero inline shortcuts); WCAG 2.1 AA (`>= 4.5:1` text/icons, `>= 3.2:1` focus core both sides, `>= 3.0:1` active grips/checkboxes/accents) in Dark & Light + true-color Dark Paper ([Design 05](docs/design/05-design-system-tokens-and-motion.md)); `120–160ms` ease-out settling to `0%` idle CPU.
   - **Dual-Axis Tree-Reduce**. After Step 6 capture, parallel read-only reviewers (Dark ∥ Light + heavy paper) verify manifest HEAD, Release/Tinymist/PNG SHA-256 and unchanged pre/post status & tracked hashes. If later fix commits after a verified `PASS` touch zero UI/theme/layout/assets/i18n files, reuse that `PASS` after confirming zero UI diff and final Release hashes.
     - Inspect live Release shots in both themes. Supplement missing states before approval. Cover all affected and sibling surfaces (workspace, TitleBar, Rail, StatusBar, Sidebar, Drawer, Settings hover/press/focus, AI Chat, floating toolbars, menus, mid-doc and true bottom with page numbers visible).
     - **Axis A (Art Direction)**: JetBrains New UI craft; on rejection output a concrete theory-backed redesign spec.
     - **Axis B (Geometry/Contrast/State)**. Exact WCAG math, `>= 4 px` focus clearance, `<= 0.5 px` alignment at 100%/125%/150% DPI, no overlaps/clipping/blanks/scrollbar collisions, theme parity. Reduce to one **`PASS / REJECT`**. Both axes must pass every batch.

7. **架构审计院 (Read-Only · Deep Performance Profiling · Adversarial Falsification Veto)**
   - **Scope**: First-principles architecture/cohesion audit, **deep performance & memory profiling** (CPU/240Hz frame P99, cold/warm raster ms, RSS/VRAM/child-PID attribution, lock contention, realistic 22p multi-PDF & 3,000p workloads — diagnosing exact `file:line` bottlenecks for owning divisions to optimize and vetoing regressions), **code-vs-doc consistency audit**, and adversarial falsification.
   - **Tree-Reduce**. After Step 6 capture, launch three concurrent read-only nodes. Reduce all three into one **`PASS / REJECT`** with `file:line`, measurements and logs.
     - **A · Integrity + all 7 gates**. Verify pre/post `git status --short`, Release and tracked SHA-256, `Cargo.lock`/`LICENSE` diff, zero child/temp orphans. Run offline metadata, locked workspace + isolated live tests, strict Clippy (`--all-targets --all-features` and headless `--no-default-features`), `cargo fmt --all -- --check`, GPUI-free `cargo tree -e normal,build`, unused `TextKey` and doc checks, clean tree.
     - **B · End-to-end adversarial probes**. On initial audit, probe backend AND UI/app shell integration together in one parallel pass (TOCTOU/race orderings, cancellation/supersession, heavy multi-PDF & 3,000p latency, RAM, GPU and child-PID leaks) so layered defects never trigger serial re-audit loops. On fix re-audits, verify fixed targets incrementally before one final full locked gate pass. Remove all probes.
     - **C · Code-vs-doc consistency**. Audit the diff against contracts, implementation and docs.

---

## 4. System Architecture & Hard Performance Floor

```text
+-------------------------------------------------------------------------------------------------+
|  Layer 2 · typeditor-app (GPUI 240Hz Main Thread · <= 3.5ms UI Work · 4.16ms Frame Period)      |
|  TitleBar | Activity Rail | Sidebar Entity | SettingsModal Entity | Drawer & AI | StatusBar+HUD |
|  +---------------------------+ +------------------------+ +-----------------------------------+ |
|  | Layer 1 · typeditor-editor| | Layer 1 · preview      | | Layer 1 · typeditor-ai (ZERO GPUI)| |
|  | Rope + RowTree O(log N)   | | Preemptible Frame+Pdf  | | Persistent ACP + Codex App-Server | |
|  | O(viewport) Minimap       | | Fast/Slow Dual-Lane    | | Inline @/Drop + Slash/$ + PID     | |
|  +------------+--------------+ +-----------+------------+ +-----------------+-----------------+ |
|               | EditTxn / Cursor           | ViewEpoch / Click(pt)          | Context / Diff    |
+---------------|----------------------------|--------------------------------|-------------------+
                v                            |                                |
+--------------------------------------------|--------------------------------+-------------------+
|  Layer 0 · typeditor-core (ZERO GPUI)      |           Layer 1 · typeditor-export (ZERO GPUI)   |
|  Bounded VFS + Mmap SysFonts + Incremental |           Single-Flight PDF/PDF-A/PNG/SVG Atomic   |
|  LSP UTF-8 + Lazy Sync + Stepped comemo    +---------->Layer 1 · typeditor-preview::layout      |
|  Off-Thread Drop + Host-Proportional RAM   |           f64 Prefix-Sum + BLAKE3 + Adaptive LRU   |
+--------------------------------------------+           Layer 0 · typeditor-theme (Tokens + i18n)|
                                    Layer 3 · crates/bench (Multi-Core 240Hz Stress Suite)
```

- **Hard Floor, Uncapped Ceiling**: Pure Rust must outperform legacy IDEs in latency AND memory efficiency across every crate—maintaining **240 Hz (`4.16 ms` period, `<= 3.5 ms` UI P99, `0%` idle CPU)** on 3,000-page & heavy multi-PDF docs, exact native DPI, zero main-thread blocking, and bounded host-proportional CPU/GPU RAM.
