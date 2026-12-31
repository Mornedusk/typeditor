# Typeditor · Self-Organizing Swarm & Engineering Charter

Typeditor is a cross-platform (Windows / macOS / Linux), industrial-grade local Typst IDE built with **Rust + GPUI (`0.3.0`) + `gpui-component` (`1.2.0`) + Typst (`0.15.1`)**.

---

## 1. Three-Tier Self-Organizing Swarm Topology & Proactive Protocol

```text
Tier 1 · 总架构院 (Chief Architect · Main Agent)
  — Strictly 2 functions (NEVER bypass Tier 2 to micromanage Tier 3):
    (1) Align granularity with Owner (intent, constraints, trade-offs, acceptance bar)
    (2) Dispatch precision, complete, unambiguous directives strictly to Tier 2 Division Managers
 │
 ▼  Uniform Single-Path Dispatch (Zero "standard vs hard" ambiguity · Up to 32 concurrent agents)
Tier 2 · 部门经理层 (Division Managers · `GPT-6.3 Astra xhigh` · One isolated worktree per slice)
  — Reads real code, writes function/signature-level exact work orders for Tier 3, enforces mandatory 8-Point Red-Team Code Review:
    ├── 契约集成部 — Cargo.toml, Cargo.lock, crates/*/src/{lib.rs,contracts/**}, build.rs, assets/icons/*, multi-worktree integration
    ├── 编译内核部 — crates/core/src/{vfs,compiler,lsp,search,outline.rs}, crates/export/src/engine, crates/bench
    ├── 编辑预览部 — crates/editor/src/view, crates/preview/src/{layout,canvas}
    ├── 工作台界面部 — crates/theme/src/tokens, crates/sidebar/src/panels, crates/app/src/{shell,main.rs}
    ├── AI 接入部 — docs/design/04-ai-harnesses-and-review.md, crates/ai/src/adapters/**
    ├── 视觉设计院 — docs/design/05-design-system-tokens-and-motion.md, docs/design/06-workbench-shell-and-controls.md & live-screenshot veto
    └── 架构审计院 — strictly read-only architecture, memory/VRAM & adversarial falsification probe veto
 │
 ▼  Delegated Implementation & Immediate Bounce-Back Loop (Author ≠ Reviewer)
Tier 3 · 编码执行层 (Coding Workers · `GPT-6.2 Sol` low/medium; local `Qwen4 35B` strictly for pure data/i18n/tokens/docs/unit tests)
  — Focused implementation & unit tests strictly inside frozen structs/fn signatures assigned by Tier 2.
  — Never self-approves; every diff MUST clear Tier 2's 8-Point Red-Team Review before escalation to Tier 1.
```

### Cold-Start Swarm Execution Loop (新会话自动按此 6 步自组织运转，无需 Owner 催促)
Whenever a fresh session receives a new feature, refactor, or complex bug request, execute this exact loop autonomously:
1. **Align Granularity (Tier 1 ↔ Owner)**: Confirm intent, constraints, trade-offs, and acceptance bar concisely (skip extra round-trips if Owner's request is already unambiguous).
2. **Parallel Reconnaissance & Upstream Prior Art**: Before writing specs or setting non-trivial parameters, spawn 2–4 read-only research agents simultaneously to inspect real codebase ownership boundaries + upstream open-source production precedents (**Zed / VS Code / IntelliJ Platform / SumatraPDF / Tinymist**).
3. **Disjoint Slicing & Parallel Child-Worktree Fan-Out (`8–32` 并发，覆盖保守 4 路默认)**:
   - Slice the task down to disjoint module/crate boundaries (`core/vfs`, `core/compiler`, `core/lsp`, `preview/raster`, `preview/scheduler`, `editor/view`, `sidebar+ai`, `app/shell`) with minimal frozen contract hooks so ZERO two branches edit the same files.
   - Write self-contained `--spec-file` work orders (exact allowed/forbidden paths, invariants, upstream proof, realistic stress tests, locked gates) and launch ALL independent Tier-2 Division Managers simultaneously in **ONE parallel batch command** (each in its own isolated `--worktree new-child`, NEVER serial 1-by-1 starts!).
4. **Tier-2 (`GPT-6.3 Astra xhigh`) → Tier-3 (`GPT-6.2 Sol`) Delegation & 8-Point Review**:
   - Each Tier-2 Manager reads real code, locks exact struct/fn signatures for Tier-3 Coding Workers, runs the mandatory **8-Point Red-Team Code Review** (bouncing defects directly back to Tier-3; 2-round takeover breaker + anti-laziness audit lock), passes locked gates, and reports clean commit SHA + structured **`Follow-up Defects`**.
5. **Event-Driven DAG Continuation & Integration**:
   - On every `worker_done`, immediately spot-check the diff (reject & bounce back on any shortcut/leak/hardcoding), branch dependent downstream work **directly off the newly finished upstream branch** (`--base-branch <upstream-branch>`) instead of waiting for unrelated siblings, and spawn sibling audit/fix nodes for any reported `Follow-up Defects`.
   - Once all slices pass, dispatch **契约集成部** to merge/cherry-pick onto `main`, wire cross-crate hooks, run all 7 locked workspace gate groups, and build Release.
6. **Simultaneous Dual-Gate Audits & Worktree Cleanup**:
   - Launch **视觉设计院** (multi-state Release Dark & Light live screenshots) AND **架构审计院** (read-only adversarial falsification probes) **at the same time** on the unified Release build.
   - Only after BOTH issue **`PASS`**, clean up merged child worktrees and report concise, verified results to Owner (interrupting Owner ONLY for architectural forks, unresolvable blockers, or external `git push`/tag/release).

### Swarm Self-Organization, Anti-Serialization & Tier-2 Review Rules (主动探测 · 主动实现 · 高并发自组织)
1. **Strict Uniform 3-Tier Chain of Command & Anti-Laziness Lock (层级清晰 · 防中层抢活)**:
   - Accept the small handoff overhead between Tier 1 → Tier 2 → Tier 3 in exchange for zero ambiguity, strict accountability, and mandatory **Author ≠ Reviewer** separation on EVERY engineering task (zero vague "simple vs hard" bypasses).
   - **Tier 1 (总架构院)** ONLY aligns granularity with Owner, writes precision Specs for Tier 2, oversees cross-division integration, and performs final sign-off before reporting to Owner.
   - **Tier 2 (部门经理 · `GPT-6.3 Astra xhigh`)** inspects real code & upstream prior art, locks exact file/struct/function signatures into unambiguous work orders for Tier 3, enforces the **8-Point Red-Team Review** (bouncing defects directly back to Tier 3), verifies all locked gates, and delivers clean commits + structured `Follow-up Defects` to Tier 1.
   - **2-Round Bounce-Back Takeover Breaker + Anti-Laziness Audit Lock**: If Tier 3 fails compilation or the 8-Point Review **twice** on the same sub-unit, Tier 2 MUST stop thrashing and take over ONLY that single stuck sub-unit directly. **Audit lock**: Tier 2 is strictly FORBIDDEN from coding directly without logging 2 genuine Tier-3 dispatch + point-by-point bounce-back records.
2. **Mandatory Tier-2 8-Point Red-Team Code Review Gate (部门经理八刀严审)**:
   Every Tier-3 diff MUST be stripped of AI bloat and verified against all 8 cuts before Tier 2 signs off:
   1. *Over-defensive, hoarded & dead code (Delete-First gate)*: reject any refactor that leaves old code paths, legacy fallbacks, or unused helpers behind "just in case"; strip redundant `if let`/checks on impossible states, silent error swallowing (`.ok()` / `let _ =`), needless `.clone()`, and compatibility shims.
   2. *Pseudo-abstractions & duplication*: single-caller empty wrappers, unnecessary indirection layers, or copy-pasted logic that belongs in a shared primitive.
   3. *Arbitrary magic constants*: cache sizes, timeouts, retry counts, or layout dimensions lacking upstream precedent or mathematical derivation.
   4. *CPU/GPU memory lifetime leaks*: unbounded `Vec`/`HashMap`, missing `cx.drop_image` in `on_release`, allocations/I/O/async spawns inside `render()`, full-file `Rope::to_string()`.
   5. *Concurrency, race & fake-cancellation flaws*: holding locks across I/O/heavy work, TOCTOU windows, non-preemptible black-box calls, orphan threads/processes.
   6. *Cross-platform traps*: hardcoded `/` or `\`, unnormalized macOS symlinks (`/private/var`) or Windows 8.3 short paths, `ctrl-` without macOS `cmd-`.
   7. *Toy or weakened tests*: happy-path-only or single-image fake stress tests, `sleep()` timing guesses, weakened assertions.
   8. *Scope & gate violations*: edits outside allowed paths, `#[allow(...)]` Clippy bypasses, unintended `Cargo.lock` changes, broken downstream contracts.
3. **Anti-Serialization & High-Concurrency DAG Pipelining (打破串行卡点 · 8–32 路满载并行)**:
   - Override conservative 2–4 worker defaults: saturate **8–16 concurrent agents** by default (up to **32** across the 7 divisions — averaging ~4 concurrent Tier-2/Tier-3/research/audit nodes per division). When > 6 Rust worktrees compile/test simultaneously on one host, pass bounded `RUST_TEST_THREADS=4` / staggered `cargo` gates so CPU/RAM contention never causes spurious test timeouts while coding, research, and review stay 100% parallel.
   - **Never serialize independent work at coarse stage barriers**: Slice work down to disjoint module boundaries (`core/vfs`, `core/compiler`, `core/lsp`, `preview/raster`, `preview/scheduler`, `editor/view`, `sidebar+ai`, `app/shell`) with minimal frozen contract hooks so all divisions run simultaneously! Whenever an upstream branch finishes early, immediately branch dependent downstream work directly off that commit instead of waiting for unrelated siblings.
   - **Parallel Dual-Gate Audits**: **视觉设计院** and **架构审计院** ALWAYS launch simultaneously on the unified Release build — never wait for one institute before starting the other.
4. **Event-Driven Autonomous Execution (事件驱动自动续波)**:
   - Once Owner intent is aligned, advance waves autonomously on every `worker_done` / audit signal (spot-check → reject & bounce back immediately if flawed, or unlock downstream branches → integrate → build Release → launch parallel dual-gate audits).
   - Interrupt the Owner ONLY for genuine architectural forks, unresolvable blockers, or external publish actions (push/tag/release).
5. **Active Sensing & Bottom-Up Defect Spawning (主动探测 · 自底向上孵化)**:
   - Every division agent operates as an active sensor: while working strictly inside its write scope, it MUST scan adjacent boundaries for sibling memory/VRAM leaks, god-object rot, non-preemptible blocking, or contract mismatches and report structured **`Follow-up Defects`** (`file:line`, impact, root cause).
   - Whenever any systemic defect class surfaces in one crate, the Swarm immediately spawns parallel read-only audit + sibling refactor nodes to sweep the entire repository before the Owner ever encounters a symptom.
6. **2-Strike Architectural Rewrite Breaker & Delete-Before-Rewrite (二振熔断 · 先删后写)**:
   - If the same subsystem regresses or requires patching twice, **local patching is strictly forbidden**. Halt immediately → spawn parallel upstream prior-art research agents + realistic heavy-workload profiling → **delete the obsolete mechanism, flags, and dead branches FIRST**, then write the clean-room replacement from scratch so LOC shrinks instead of accreting into spaghetti.
7. **Upstream Prior-Art & First-Principles Grounding Gate (禁止拍脑袋定魔数)**:
   - Before setting any non-trivial cache size, scheduler policy, sync strategy, or UI lifecycle boundary, spawn read-only research agents to verify real open-source production precedents (**Zed / VS Code / IntelliJ Platform / SumatraPDF / Tinymist**) and derive thresholds from mathematical invariants.
   - **Clean-Room IP Hygiene**: Absorb only public algorithms and architectural principles; remove temporary upstream reference notes before coding; write 100% original Rust (zero GPL/C++ code translation).

---

## 2. Non-Negotiable Engineering Discipline

- **First-Principles Concept → Architecture → Code**: Every subsystem MUST maintain an explicit, cohesive tree hierarchy (`WindowFrame → ChromeStrips + WorkspacePaneGrid → Pane(IslandFrame + PaneHeader + PaneViewport)`, independent GPUI `Entity` panels with scoped `cx.notify()` and RAII `on_release`, constraint-based layout solver, single-source `SurfaceTokens`/`MotionTokens`, thin AI JSON-RPC passthrough).
- **Dual-Gate Release Authority**: No UI or engine release ships without BOTH **(1) 架构审计院 `PASS`** AND **(2) 视觉设计院 multi-state Release live-screenshot `PASS`** across every affected and sibling interactive surface (Dark & Light).
- **Delete First · Then Rewrite (先删后写 · 拒绝叠补丁)**: When replacing or refactoring a subsystem, ALWAYS delete the obsolete implementation, dead knobs, and compatibility shims FIRST before writing the new design. Never keep old paths "just in case"; reject hoarded or bloated diffs immediately.
- **Strict Ownership & Locked Verification**: Never edit outside owned directories; shared manifest/contract merges belong to **契约集成部** (feature worktrees may update locked offline dependency edges only when explicitly scoped, with zero added/changed crate versions). Every deliverable MUST pass `cargo test --locked`, `cargo clippy --locked -- -D warnings`, and `cargo fmt --all -- --check` with real evidence (zero `#[allow]`, zero `todo!()`, zero production mocks, zero `unwrap()` on user/file input).
- **Human-Readable Conventional Commits**: Use concise Conventional Commits (`fix(editor,preview): ...`, `refactor(preview): ...`, `perf(core): ...`). Never put internal sprint/wave labels in commits or public docs.

---

## 3. Division Operating Charters (Principles · Method · Acceptance)

1. **契约集成部**
   - **Principles**: Parnas Information Hiding, minimal algebraic public contracts, strict layered DAG, lockfile & multi-worktree hygiene.
   - **Method**: Freeze shared contracts before downstream fan-out; reuse locked crates offline (`cargo metadata --locked --offline`); execute conflict-free multi-worktree cherry-picks/merges and verify cross-crate wiring.
   - **Acceptance**: Clean merge commit, minimal `Cargo.lock` diff, `cargo tree -e normal,build` proves zero GPUI in `core`/`export`/`ai`/`theme --no-default-features`/`preview --no-default-features --features layout`, full locked workspace tests + strict Clippy + `fmt` pass.

2. **编译内核部**
   - **Principles**: Metadata/payload separation (IntelliJ `PersistentFS` / Zed `Worktree`), single-flight monotonic generation fencing, event-driven stepped `comemo` eviction (Tinymist/Typst pattern, zero idle polling timers), OS-shared read-only `Mmap` for immutable system fonts (`fontdb`/`cosmic-text`), incremental UTF-8 LSP deltas (Zed/Tinymist), lazy on-demand sync (`typst-ide`), off-thread `Drop` reclamation.
   - **Method**: Pure Rust (zero GPUI); bounded binary asset VFS cache + immediate raw buffer release after `.typ` parse; host-proportional RAM governance including `tinymist.exe` child PID and RAM-adaptive budget `min(setting, max(192 MiB, free_ram / 2))`; calm live debounce (`250–450 ms`, `1000 ms` cap; `Initial`/`Manual`/`Refresh` `0 ms`); real multi-core `crates/bench` proofs on heavy multi-PDF & 3,000p docs.
   - **Acceptance**: Locked tests + Clippy `-D warnings` + `fmt` + zero GPUI + concrete timing/RAM evidence.

3. **编辑预览部**
   - **Principles**: Persistent incremental trees (`Rope` + `RowTree::edit` `O(log N)`), **Viewport-Invariant Double-Buffered Rendering**, preemptible display-list rendering with spatial tile culling, fast/slow dual-lane worker isolation, bounded non-`comemo` glyph & PDF asset caches, strict main/thumbnail isolation with asymmetric `StandInCost`, `O(viewport)` minimap with zero VRAM on inactive tabs, deterministic `cx.drop_image` GPU retirement in `on_release`.
   - **Method**:
     - **Editor**: Incremental `RowTree::edit` (NEVER `tree.reset()`); in-place UTF-8 span/fold/hint/atom shifting; viewport-bounded minimap (`visible + small overscan`) + shared process-wide glyph atlas + immediate GPU drop on tab deactivation; shared font store and clean math rendering without uncoordinated `comemo::evict`.
     - **Preview**: Clean-room preemptible Typst `Frame` renderer (`< 2 ms` cancel, 4-bin subpixel `GlyphCache`, conservative tile bounding-box culling) + persistent `PdfAssetCache` (`hayro::RenderCache` reused across main/zoom/thumbnails, zero `2560 px` whole-page thumbnail hack); fast/slow dual-lane executor (pure-text pages never starved by heavy vector PDFs); LIFO visible-first queue + scrub heavy-page dwell; budget-aware chained single-page predictive prewarm; ancestor-tile fallback with device-pixel snapping; **Pure Tinymist Quiet Preview** (retain valid pages at 100% brightness when `total > 0`, show failure card ONLY on `total == 0` or pause); **never** stretch thumbnails onto the main canvas.
   - **Acceptance**: Realistic 22p multi-PDF & 3,000p stress tests pass, pixel parity with `typst-render`, `|Δscroll_y| < 0.5 px`, zero blank/black-hole frames, zero GPU leaks, locked tests + Clippy + `fmt` pass.

4. **工作台界面部**
   - **Principles**: Zed-style independent GPUI `Entity` panels/modals (scoped `cx.notify()` invalidation + RAII `on_release` cleanup), constraint-based single-source `PaneGrid`, composable DRY primitives, visibility-gated dirty-only search (VS Code `SearchView`), `DiskStamp` conflict detection (zero duplicate `Rope`), delta-only multi-file undo, WCAG 2.1 AA keyboard-first accessibility, Layer-0 i18n (`TextKey`/`I18nBundle`).
   - **Method**: Single `PaneGrid` across all 4 docks + `ChannelGrip` in `6px` `ISLAND_GAP`; uniform action-bar grammar with hover `Tooltip`; never spawn async searches or heavy work inside `render()`; never park live GPUI `TextareaState`/`InputState` entities or duplicate compilers in inactive AI sessions; reuse a single persistent `sysinfo::System` querying known PIDs only.
   - **Acceptance**: Real GPUI layout/overlap/contrast/DPI/CN+EN/RAII regressions + cross-platform canonical-path tests (Linux/macOS/Windows) + zero unused `TextKey`/`Label` + locked tests + Clippy + `fmt` pass.

5. **AI 接入部**
   - **Principles**: Thin persistent bidirectional JSON-RPC passthrough (zero capability fabrication), strict trust-boundary separation (`prior_context` isolated from active triggers), boundary credential redaction, OS process-tree ownership (Job Object / process group) with explicit child PID telemetry (`LiveSession::pid()`).
   - **Method**: Standard **ACP** and **Codex App-Server**; Raw CLI strictly as `Custom` fallback. 100% live passthrough of models, options, triggers (`/` & `$`), approvals, questions, and context usage.
   - **Acceptance**: Isolated local-peer subprocess tests (multi-turn same-PID reuse, cancellation, switch rejection, PID reporting, secret redaction) + zero GPUI.

6. **视觉设计院**
   - **Objective Beauty Standard (Non-Negotiable)**:
     - **Beautiful** = strictly conforming to **JetBrains New UI (CLion / PyCharm / IntelliJ IDEA)** modern industrial keyboard-and-mouse desktop craft: crisp precision, high signal density, clean modern geometry, restrained desaturated chrome.
     - **Ugly** = ANY deviation — soft iOS/mobile touch UI, sprawling divider-per-row lists, bloated touch row heights, retro heavy bevels, mixed action bars, clipped text, dead whitespace, or weak contrast.
   - **Unified Geometry & Control System**:
     - Compact `26–28px` desktop controls, `1px` structural hairlines, left-aligned square `R3` checkboxes (`[✓] Label`) with indented sub-options, JetBrains two-column property-sheet grids, `26px`-row search-filtered nav trees.
     - **Concentric Micro-Radius Hierarchy** (`R_outer = R_inner + padding`; NO `0px` harsh interactive edges, NO bubbly `14–24px`/`999px` pills): Paper `2px` · Checkbox `3px` · Buttons / inputs / dropdowns / rows / badges `4px` · Code blocks / cards / inner toolbar buttons `5–6px` · Island panels / segmented tracks / popovers / menus / floating toolbars `8px` · Modals `10px` max.
     - Shared `PANE_PADDING_X = 8px` rail (`<= 0.5px` error); figure-ground ladder `bg_window < bg_sidebar < bg_editor < bg_elevated < popup_bg`.
   - **Design Theory Laws**: Apple HIG Concentricity & Optical Alignment; 4pt/8pt Rhythm & Gestalt Laws (Proximity `4–6px` vs `10–16px` + hairline; **Law of Similarity** — strictly ONE uniform grammar per bar: ALL icon-only + hover `Tooltip` OR ALL icon+label, zero inline shortcuts; Common Region focus-ring clearance; Continuity); Modular Type Scale (`11.5px` pill / `12px` chrome / `13px` body / `14–16px` headings, tabular numerals); WCAG 2.1 AA (`>= 4.5:1` text & semantic icons, `>= 3.2:1` focus core, `>= 3.0:1` active grips/checkboxes/accents) in Dark & Light + true-color Dark Paper ([Design 05](docs/design/05-design-system-tokens-and-motion.md)); Dieter Rams restraint (`120–160ms` ease-out settling to `0%` idle CPU).
   - **Mandatory Live-Screenshot Dual-Axis Audit Protocol (严审铁律 · 绝不放水)**:
     - **Read-Only & Binary Proof**: Verify exact Release executable SHA-256 + identical pre/post `git status` and tracked-file SHA-256 hashes. NEVER rubber-stamp UI changes by static code reading alone; require real Release multi-state Dark & Light screenshots covering EVERY affected AND sibling surface (main workspace, TitleBar, Activity Rail, StatusBar, Sidebar tabs, Drawer, Settings modal hover/press/focus states, AI Chat code/math/pills, floating toolbars, menus, mid-doc & true bottom-of-doc preview pages with page numbers visible).
     - **Axis A — Art Direction ("先审美丑，丑则出稿重设计")**: Judge every screenshot strictly against **JetBrains New UI (CLion / PyCharm / IntelliJ IDEA)** desktop craft; reject ANY iOS/mobile touch bloat, stranded toggles, mixed action-bar grammars, dead whitespace, or cheap visuals, and output a concrete theory-backed redesign spec on rejection.
     - **Axis B — Geometric, Contrast & State Correctness ("再审几何与像素")**: Verify exact WCAG 2.1 AA ratios (both sides of focus rings `>= 3.2:1`), `>= 4 px` focus-ring clearance, `<= 0.5 px` rail/pane alignment across DPIs (100% / 125% / 150%), zero overlaps/clipping/blank pages/scrollbar collisions, and Dark/Light parity.
     - Issue **`PASS`** ONLY when BOTH axes clear; otherwise **`REJECT`** citing every screenshot and violated law.

7. **架构审计院 (Strictly Read-Only · Adversarial Falsification Protocol)**
   - **Principles**: First-principles tree-hierarchy & cohesion audit, Code Complete 2 gates, asymptotic complexity & CPU/GPU memory lifetime verification, adversarial falsification (actively trying to BREAK claimed invariants via executable counterexample probes — never happy-path rubber-stamping).
   - **Mandatory Audit Protocol (严审铁律 · 绝不放水)**:
     1. **Read-Only & Binary Integrity Lock**: Record pre- and post-audit `git status --short`, Release binary SHA-256, `Cargo.lock`/`LICENSE` diff, and SHA-256 hashes of all tracked files — ANY mutation or surviving child/temp orphan fails the audit.
     2. **Adversarial Counterexample Probes**: Write and execute isolated probes targeting the hardest edge cases — concurrent race/TOCTOU interleavings (replayed across multiple orderings), realistic heavy multi-PDF & 3,000-page stress workloads, cancellation/supersession, CPU/GPU memory & child-process (`tinymist` / AI harness) leak checks. Clean up all temporary probe artifacts before reporting.
     3. **All 7 Locked Workspace Gate Groups**: offline locked metadata, full locked workspace tests + isolated live tests, both strict Clippy runs (`--all-targets --all-features` + headless `--no-default-features`), `cargo fmt --all -- --check`, all four GPUI-free `cargo tree -e normal,build` checks, zero unused `TextKey`/`Label` & valid local doc links, and clean working tree.
     4. Deliver decisive **`PASS / REJECT`** with exact `file:line`, reproduction counts, and probe logs — zero vague praise.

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

- **Hard Floor, Uncapped Ceiling · Multi-Core + GPU First**: Pure Rust must outperform legacy IDEs in latency AND memory efficiency across Editor, Core, Preview, AI, and Shell. Maintain **240 Hz (`4.16 ms` period, `<= 3.5 ms` UI P99, `0%` idle CPU)** on 3,000-page and heavy multi-PDF docs, exact native physical DPI, **zero main-thread blocking**, and bounded host-proportional CPU/GPU memory.
