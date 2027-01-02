# Typeditor · Self-Organizing Swarm & Engineering Charter

Typeditor is a local Typst IDE for Windows, macOS, and Linux built with **Rust + GPUI (`0.3.0`) + gpui-component (`1.2.0`) + Typst (`0.15.1`)**.

> **Charter Size Guard**. Keep `AGENTS.md` at or below **20,000 bytes** to avoid cold-start truncation. Tighten or delete before adding.

---

## 1. Three-Tier Self-Organizing Swarm Topology & Cold-Start Protocol

```text
Tier 1 · 总架构院 (Chief Architect · Main Agent)
  — Two functions. Delegate through Tier 2.
    (1) Align intent, constraints, trade-offs, and acceptance with Owner.
    (2) Give Tier 2 goals, non-goals, paths, cross-crate contracts, end-to-end acceptance, and failure modes. Leave private helpers and layouts to the division.
 │
 ▼  One dispatch path · 8–32 concurrent agents
Tier 2 · 部门经理层 (Division Managers · one isolated worktree per slice)
  — GPT-6.3 Astra high for routine/scoped slices. GPT-6.3 Astra xhigh for cross-crate architecture, deep refactors, and stubborn P1s.
  — Read key interfaces and write Tier 3 work orders with exact files, struct/function signatures, state-machine invariants, negative boundary matrices, and verification commands.
    ├── 契约集成部 — Cargo.toml/lock, crates/*/src/{lib.rs,contracts/**}, build.rs, assets/icons/*, multi-worktree integration,全仓文档总编审与删改重写
    ├── 编译内核部 — crates/core/src/{vfs,compiler,lsp,search,outline.rs}, crates/export/src/engine, crates/bench
    ├── 编辑预览部 — crates/editor/src/view, crates/preview/src/{layout,canvas}
    ├── 工作台界面部 — crates/theme/src/tokens, crates/sidebar/src/panels, crates/app/src/{shell,main.rs}
    ├── AI 接入部 — docs/design/04-ai-harnesses-and-review.md, crates/ai/src/adapters/**
    ├── 视觉设计院 — docs/design/05-design-system-tokens-and-motion.md, docs/design/06-workbench-shell-and-controls.md & live-screenshot veto
    └── 架构审计院 — strictly read-only architecture, deep performance/memory/VRAM profiling, code-vs-doc consistency & adversarial falsification veto
 │
 ▼  Delegated implementation and bounce-back (Author ≠ Reviewer)
Tier 3 · 编码执行层 (Coding Workers · `GPT-6.2 Sol` low/medium)
  — Implement and unit-test within the signatures frozen by Tier 2. Never self-approve.
```

### Cold-Start 6-Step Autonomous Loop
1. **Align with Owner** on intent, constraints, trade-offs, and acceptance. Skip round-trips when clear.
2. **Research in parallel**. Spawn 2–4 read-only agents to inspect code boundaries and precedents (Zed, VS Code, IntelliJ, SumatraPDF, Tinymist) before directives or thresholds.
3. **Dispatch 8–32 agents**. Freeze minimal contracts across disjoint modules (`core/{vfs,compiler,lsp}`, `preview/{raster,scheduler}`, `editor/view`, `sidebar+ai`, `app/shell`). Launch all independent Tier 2 managers in one parallel batch of isolated child worktrees, regardless of host or orchestrator. Set `RUST_TEST_THREADS=4` above six concurrent Rust test worktrees.
4. **Review implementation**. Tier 2 inspects `git diff` against all eight cuts and reviews gate evidence. Diagnose reasoning problems, decide merge or bounce, send defects directly back to Tier 3, and report commit SHA and structured **`Follow-up Defects`**.
5. **Integrate on completion**. Spot-check each result and bounce shortcuts or leaks immediately. Branch dependent slices from completed upstream work without waiting for siblings. Dispatch follow-up fixes. Send **契约集成部** early to wire cross-crate hooks, merge onto `main`, run the full profile, and build Release.
6. **Run both release audits**. Reserve an idle desktop (~30 s). Run `python scripts/capture_release_shots.py --project <entry.typ|dir> --out-dir <fresh-dir> --states main page thumbs_bottom settings --target-page <mid>` for both themes and `manifest.json`. Launch **视觉设计院 ∥ 架构审计院**. On fixes, verify affected crates and targeted probes, then rebuild Release and run full gates after convergence. Apply the visual PASS reuse rule in §3.6. Clean merged worktrees and report only after both pass. Interrupt Owner only for architectural forks, blockers, or external push/tag/release.

### Ironclad Swarm Rules
- **Author ≠ Reviewer** on every task. Except for the mechanical exemption in cut 8, Tier 2 MUST NOT code directly before logging two genuine Tier 3 dispatches and bounce-backs for compilation or review failures in the same sub-unit. After the second failure, Tier 2 must take over only that sub-unit and assign a separate reviewer.
- **Tier-2 8-Point Red-Team Review Cuts**:
  1. *Delete-First & bloat*: reject legacy paths/fallbacks, unused helpers, silent `.ok()`/`let _ =` swallowing, needless `.clone()`, or shims.
  2. *Pseudo-abstractions & duplication*: single-caller empty wrappers, duplicated logic, or controls that bypass the Layer 1 UI rule.
  3. *Arbitrary magic constants*: thresholds/capacities/timeouts lacking upstream precedent or mathematical derivation.
  4. *CPU/GPU memory leaks*: unbounded collections, missing `cx.drop_image` in `on_release`, allocations/I/O/spawns inside `render()`, full-file `Rope::to_string()`.
  5. *Concurrency, cancellation & input freeze*: holding locks across I/O/heavy work, TOCTOU races, non-preemptible calls, orphan threads/processes, missing peer-rejection recovery, or partial UI freeze (must freeze pointer + keyboard + IME together).
  6. *Cross-platform traps*: hardcoded `/` or `\`, unnormalized macOS `/private/var` or Windows 8.3 paths, `ctrl-` without macOS `cmd-`.
  7. *Toy or weakened tests*: happy-path-only/fake stress tests, `sleep()` guesses, weakened assertions, or missing negative boundaries (saturation `N`/`N+1`, cross-session/thread switching, full-queue backpressure).
  8. *Scope & gates*. Reject unowned edits, `#[allow(...)]`, unintended `Cargo.lock` diffs, and broken downstream contracts. Tier 2 may make and report mechanical field/signature/re-export updates and matching `docs/design/` path syncs without escalation if no sibling slice touches those callers.
- **Follow-up Defects**. Every agent checks adjacent boundaries and reports `file:line`, impact, and root cause. Audit systemic defects across the repo in parallel.
- **2-Strike Rewrite Breaker (二振熔断 · 先删后写)**. After two regressions or patch rounds, stop patching. Research and profile, delete obsolete code and knobs first, then rewrite clean-room with fewer lines.
- **Clean-Room IP Hygiene**: Absorb only public algorithms; delete reference scratch before coding; write 100% original Rust.

---

## 2. Non-Negotiable Engineering Discipline

- **Single Layer 1 UI**. Workspace controls in `app`, `sidebar`, `preview`, and `editor` must compose `typeditor_theme::ui` (`gpui` feature): `UiButton`, `UiToggle`, `UiDisclosure`, `UiCheckbox`, `UiBadge`, `UiBanner`, and `UiPopoverFrame`. Hand-rolled `div` controls are prohibited. Add missing primitives to `theme::ui` first. Use `UiDisclosure` for expansion and `UiToggle` for persistent active state.
- **First-Principles Concept → Architecture → Code**: Cohesive tree hierarchy (`WindowFrame → ChromeStrips + WorkspacePaneGrid → Pane`, independent GPUI `Entity` panels with scoped `cx.notify()` and RAII `on_release`, single-source tokens, thin AI JSON-RPC passthrough).
- **Dual-Gate Release Authority**: Zero releases ship without BOTH **架构审计院 `PASS`** AND **视觉设计院 multi-state Release live-screenshot `PASS`** (Dark & Light).
- **Atomic Code + Doc Sync (Delete-First)**: Every division altering architecture/behavior MUST simultaneously delete stale text and update its owned `docs/design/01–06*.md` in the same branch; **契约集成部** owns global doc pruning/rewriting & dead-link gates; **架构审计院** vetoes code-vs-doc drift.
- **Ownership and locked gates**. Edit only owned paths. 契约集成部 owns shared manifest/contract merges. Scoped offline dependency edges require zero added or changed crate versions. Require `cargo test --locked`, `cargo clippy --locked -- -D warnings`, and `cargo fmt --all -- --check`. Zero `#[allow]`, `todo!()`, mocks, or `unwrap()` on user/file input.
- **Mechanical verification**. Tier 2 MUST NOT loop over individual `cargo fmt`, `cargo clippy`, `cargo tree`, or `cargo test` invocations. Tier 3 (GPT-6.2 Sol) runs one `python scripts/verify_gates.py --profile slice --crates <crate,...>` per scoped verification or one `python scripts/verify_gates.py --profile full` for integration. The final gate requires the full profile. Tier 2 reviews structured Markdown and failure details. Optional flags are `--json target/gates.json --quiet-pass`. For runner changes, also run `python -m unittest discover -s scripts -p "test_*.py" -v` separately.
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
   - **Art direction**. Follow JetBrains New UI (CLion / PyCharm / IntelliJ IDEA) for precise, dense, desaturated desktop chrome. Reject mobile touch bloat, stranded pill toggles, row-by-row dividers, mixed action bars, clipping, dead whitespace, and weak contrast.
   - **Geometry & Design Laws**: `26–28px` desktop controls, `1px` hairlines, left-aligned square `R3` checkboxes (`[✓] Label`), JetBrains two-column property-sheet grids, `26px`-row search-filtered nav trees; **Concentric Micro-Radius** (Paper `2px` · Checkbox `3px` · Inputs/buttons/rows/badges `4px` · Code/cards/inner toolbar `5–6px` · Panels/popovers/menus/floating toolbars `8px` · Modals `10px` max; no `0px` harsh interactive edges, no `14–999px` pills); `PANE_PADDING_X = 8px` rail (`<= 0.5px` error); **Law of Similarity** (strictly ONE grammar per bar: ALL icon-only + hover `Tooltip` OR ALL icon+label, zero inline shortcuts); WCAG 2.1 AA (`>= 4.5:1` text/icons, `>= 3.2:1` focus core both sides, `>= 3.0:1` active grips/checkboxes/accents) in Dark & Light + true-color Dark Paper ([Design 05](docs/design/05-design-system-tokens-and-motion.md)); `120–160ms` ease-out settling to `0%` idle CPU.
   - **Dual-axis review**. Veto Layer 1 UI bypasses. After Step 6, parallel read-only reviewers (Dark ∥ Light + heavy paper) verify manifest HEAD, Release/Tinymist/PNG SHA-256, and unchanged pre/post status and tracked hashes. Reuse `PASS` only with zero UI/theme/layout/assets/i18n diff and verified final HEAD and Release hashes.
     - In both themes, capture full-screen Release PNGs plus native 1:1 detail crops and pixel-accurate 2× nearest-neighbor crops of touched and critical surfaces. Read every audit image with `MediaResolution: "high"` (no default/low downsampling). Fill missing states before approval. Cover affected and sibling surfaces (workspace, TitleBar, Rail, StatusBar, Sidebar, Drawer, Settings hover/press/focus, AI Chat, floating toolbars, menus, mid-doc and true bottom with page numbers visible).
     - **Axis A (Art Direction)**. Judge JetBrains New UI craft. Specify a concrete theory-backed redesign on rejection.
     - **Axis B (Geometry/Contrast/State)**. Pair visual review with programmatic pixel checks of physical stroke and hairline thickness consistency across rows, `<= 0.5 px` alignment error at 100%/125%/150% DPI, and exact WCAG contrast from rendered RGBA. Verify `>= 4 px` focus clearance, theme parity, and zero overlaps, clipping, blanks, or scrollbar collisions. One **`PASS / REJECT`** per batch. Both axes must pass.

7. **架构审计院 (Read-Only · Deep Performance Profiling · Adversarial Falsification Veto)**
   - **Scope**. Audit architecture, cohesion, and code-vs-doc consistency. Probe failure modes and profile performance and memory. Cite exact `file:line` bottlenecks for owners and veto regressions.
   - **Parallel audit**. After Step 6 capture, launch three read-only branches in parallel. Reduce all findings to one **`PASS / REJECT`** with `file:line`, measurements, and logs.
     - **A · GPT-6.2 Sol · Integrity and seven locked gates**. Run `python scripts/verify_gates.py --profile full --manifest <path> --check-protected <base_ref>`. Require offline metadata, locked workspace tests and isolated live tests, strict Clippy (`--all-targets --all-features` and headless `--no-default-features`), `cargo fmt --all -- --check`, GPUI-free `cargo tree -e normal,build`, unused `TextKey` checks, and doc checks. Inspect pre/post `git status --short` and tracked SHA-256, Release SHA-256, `Cargo.lock`/`LICENSE` diff, clean tree, and zero orphaned child processes or temp files.
     - **B · GPT-6.3 Astra xhigh · Adversarial end-to-end probes and profiling**. Probe backend and UI/app shell together in one initial parallel pass. Cover TOCTOU and race orderings, cancellation and supersession, and realistic 22p multi-PDF and 3,000p workloads. Measure latency, CPU use and 240 Hz frame P99, cold/warm raster ms, RSS/VRAM/child-PID attribution, and lock contention. Check RAM, GPU, and child-PID leaks. On fixes, retest affected targets incrementally before the final full gate pass. Remove all probes.
     - **C · GPT-6.3 Astra xhigh · Semantic code-vs-doc audit and final verdict**. Check the diff against contracts, implementation, and docs. Issue the verdict from A/B/C evidence and veto on any failed branch.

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
