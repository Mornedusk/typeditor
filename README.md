<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>
<p align="center">
  <a href="#features">Features</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#build">Build</a> ·
  <a href="#tinymist-lsp">Tinymist LSP</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#design--credits">Design &amp; Credits</a> ·
  <a href="#license">License</a>
</p>

<h1 align="center">
  <img src="docs/assets/readme-hero.svg" width="960" alt="Typeditor — Pure Rust · GPU-Accelerated · Local-First Typst IDE">
</h1>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024-994522?style=flat-square&amp;labelColor=292B32" alt="Rust 2024">
  <img src="https://img.shields.io/badge/GPUI-0.3.0-285CB6?style=flat-square&amp;labelColor=292B32" alt="GPUI 0.3.0">
  <img src="https://img.shields.io/badge/Typst-0.15.1-006D78?style=flat-square&amp;labelColor=292B32" alt="Typst 0.15.1">
  <img src="https://img.shields.io/badge/Tinymist-0.15.14-285CB6?style=flat-square&amp;labelColor=292B32" alt="Tinymist 0.15.14">
  <img src="https://img.shields.io/badge/Platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-454C59?style=flat-square&amp;labelColor=292B32" alt="Platform Windows · macOS · Linux">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.1-454C59?style=flat-square&amp;labelColor=292B32" alt="License MITNC-1.1"></a>
</p>

**Typeditor** is a local-first Typst IDE for scientific papers, theses and books. Written in pure Rust, it pairs a GPU-accelerated **GPUI 0.3.0** desktop interface with the **Typst 0.15.1** compiler running in process. Its design target is a 3,000-page manuscript. Your work stays in ordinary `.typ` files. The app uses no Electron, WebView or browser DOM.

<p align="center">
  <img src="docs/assets/demo.gif" width="960" alt="Typeditor in action — editing a paper alongside its live preview">
</p>

## Features

- **Read equations and references in place.** See inline vector math, `@cite` bibliography badges, `@label` references and `#footnote` chips. Move the caret into a chip to edit its source. Typst-aware pairing inserts both dollar signs (`$|$`). During Chinese and English input, IME preedit keeps highlighting, hints and folds aligned.
- **Navigate a long manuscript.** Click in the editor or press **F4** to locate the caret on the page with a 950 ms vermilion marker. Click the preview to jump back to the source. Typing moves the preview without flashing a marker. Tinymist-inspired Quiet Preview keeps the last valid pages at full brightness while you fix a compilation error.
- **Refactor across chapters.** [Tinymist](#tinymist-lsp) supplies completion, documentation, inferred hints and cross-file navigation. Rename a symbol across multiple files and undo the change in one step.
- **Search unsaved changes.** VS Code–style workspace search uses ripgrep’s `grep-searcher` and `ignore::WalkParallel` across CPU cores. Open buffers take precedence over disk. Review regex captures, apply Preserve Case (`AB`) and replace selected matches. BLAKE3 checks reject stale results before writing. Each file replacement is atomic.
- **Review AI suggestions.** Attach an `@file` or selection as an inline chip. Antigravity (AGY) and DSH use ACP, Codex uses App-Server, and Custom supports a CLI fallback. Persistent bidirectional JSON-RPC sessions relay tool calls and approvals. Read streaming math, Markdown reasoning and code with Syntect’s 75 bundled syntaxes, expand tool cards and review individual diff hunks.
- **Diagnose and export.** Click a Build Log diagnostic to jump to its source, read `[ERROR]` and `↳ hint:` together, or request an AI fix with up to two lines of context on either side. The segmented Performance Overview HUD shows compilation, memory, workers and cache use. Format in process with `typstyle-core` and export PDF, PDF/A, PNG or SVG with atomic writes per output file.

## Architecture

The editor owns the writable text. Typst compiles a frozen project snapshot, the preview requests visible pages, and export uses the selected successful build. Tinymist runs alongside the app for language services.

```text
Layer 0   core · theme
             │
Layer 1   editor · preview · sidebar · export · ai
             │
Layer 2   app (GPUI) ── core LSP client ⇄ Tinymist v0.15.14
```

| Path | How the work is divided |
| --- | --- |
| [Editing](crates/editor/src/view/projection/tree.rs) | A persistent Rope holds the text. A balanced row tree maps source lines to wrapped rows. Local `RowTree::edit` splices take expected O(log N) time. |
| [Inline rendering](docs/design/09-inline-vector-math-architecture.md) | Three layers prevent flicker during edits. The editor retains valid math rendered with `typst-render`, tracks semantic labels and checks each concealed span against the source. MiTeX converts LaTeX math to Typst. |
| [Compilation](crates/core/src/compiler/) | One build runs at a time. Increasing generation numbers keep stale results out of the preview. Typst reuses work through `comemo`. Live edits debounce for 250–450 ms. A worker retires old `Arc<PagedDocument>` values. |
| [Preview](crates/preview/src/layout/) | Workers rasterize at native DPI for GPU composition. Pages up to 32 MiB and 4,096 px per edge swap in whole. Larger pages use tiles. The LRU cache defaults to 1 GiB and can grow to 2 GiB. |

**240 Hz** is the design target. A frame lasts about 4.17 ms, with a 3.5 ms P99 foreground budget. See the [benchmarks](#benchmarks) for measured CPU times and the [documentation index](docs/README.md) for architecture, visual specs and contributor entry points.

## Build

From the repository root, use Git, current stable Rust (2024 edition) and your platform’s native build tools. On Windows use x64 MSVC, Visual Studio 2022 C++ Build Tools and a Windows SDK with `rc.exe` and `fxc.exe`. If GPUI cannot locate the shader compiler, set `GPUI_FXC_PATH` to the full path of `fxc.exe`.

**Windows · PowerShell**

```powershell
.\scripts\build-tinymist.ps1 -OutDir .\target\release
cargo build --release --locked -p typeditor-app --all-features
.\target\release\typeditor.exe
```

**macOS · Linux**

```sh
sh scripts/build-tinymist.sh --out-dir target/release
cargo build --release --locked -p typeditor-app --all-features
./target/release/typeditor
```

Open a `.typ` file or project folder in the welcome screen. You can also pass a path at launch or specify an entry point with `--root ./book --main chapters/main.typ`. The interface defaults to Simplified Chinese.

Run the workspace tests with all features enabled.

```sh
cargo test --locked --workspace --all-features
```

## Tinymist LSP

The [PowerShell](scripts/build-tinymist.ps1) and [shell](scripts/build-tinymist.sh) scripts build **v0.15.14** from pinned upstream commit `6675f020fad3` with its lockfile. They record the binary’s SHA-256 in `tinymist.version` and check it before reusing a cached build. The output option above places the server beside the Release executable. If you set `CARGO_TARGET_DIR`, adjust both paths accordingly.

Typeditor checks the bundled server version at startup and owns its process tree through a Windows Job Object or Unix process group. Check the **Tinymist LSP** drawer for live logs. If the server is missing, check **Settings → Toolchains & Tinymist LSP**. Leave the path blank for the bundled binary or select an absolute path to a compatible 0.15.x build.

| Action | Shortcut |
| --- | --- |
| IntelliJ-style Lookup completion with `InsertReplaceEdit` | Ctrl+Space |
| QuickDoc | Hover or Ctrl+Q |
| Parameter Info | Ctrl+Shift+Space |
| Go to Definition / Find References | F12 / Shift+F12 |
| Rename / Undo multi-file rename | F2 / Ctrl+Z |
| Code Actions | Alt+Enter |

Inlay hints show inferred types and parameter names. Multi-file rename verifies BLAKE3 digests before staging changes, replaces files atomically and groups the edits into one undo transaction.

## Benchmarks

The [wrapped paragraph report](crates/bench/long-line.md) measures edits near the middle of a single **1 MiB** Chinese paragraph with inline math, soft wrapping and a minimap. Windows Release, Intel Core i7-13790F, rustc 1.101.0, 240 samples per command.

| Foreground P99 | Insert | Backspace | Scroll |
| --- | ---: | ---: | ---: |
| Initial run | 319.0 µs | 324.2 µs | 257.9 µs |
| Repeat run | 342.3 µs | 421.9 µs | 256.8 µs |

Insertion and backspace took **0.32–0.42 ms** at P99 across the two runs. All five original fixtures recorded **0** row-tree resets after warmup and **0.000 px** maximum absolute scroll drift. The timer covers foreground CPU work including layout and minimap geometry. Painting, GPU uploads, presentation and end-to-end IME latency are outside its scope.

The [workspace search tests](crates/core/src/search/tests.rs) use separate fixtures for throughput and cancellation. Each cell is a single elapsed time.

| Search operation | Reported baseline | Windows debug run |
| --- | ---: | ---: |
| 500 Typst files, 10,000 matches | **22.47 ms** | 18.27 ms |
| Cancel to stream close, 100 files | **8.9 µs** | 9.3 µs |

Run the editor benchmark in Release and the search tests in the default test profile. Avoid concurrent builds when comparing timings.

```sh
cargo test --release --locked -p typeditor-editor --all-features --lib long_line::stress -- --ignored --nocapture --test-threads=1
cargo test --locked -p typeditor-core --lib search::tests -- --nocapture --test-threads=1
```

## Design & Credits

Typeditor models its desktop controls directly on **JetBrains New UI** in **CLion** and **IntelliJ IDEA**. The Obsidian Dark palette runs from `#111215` to `#292B32` with calm gunmetal resting borders (`#4E525B`). The design keeps over 95% of the chrome neutral and reserves color for balanced four-corner accents (deterministic project avatars, hollow-to-solid emerald compile button, status bar diagnostic and latency signals), 6 px activity-rail status dots, full-color AI provider icons, and the geometric [Te_ badge](crates/app/assets/icons/mark-brand.svg). The ☰ menu collapses into a cascading flyout to save space, and a searchable collapsible tree groups related settings.

Editing and search draw on **VS Code**. **Zed / GPUI** inspired the GPU-native architecture, and **Orca** inspired the resource HUD.

### Open-source acknowledgments

The [About dialog](crates/app/src/shell/about.rs) credits these projects. Versions follow [Cargo.lock](Cargo.lock) and the pinned sidecar scripts.

| Project | Version | Role | License |
| --- | --- | --- | --- |
| [Typst](https://github.com/typst/typst) | 0.15.1 | Typesetting and export | Apache-2.0 |
| [GPUI (Zed)](https://github.com/zed-industries/gpui) | 0.3.0 | Native GPU interface | Apache-2.0 |
| [gpui-component](https://github.com/longbridge/gpui-kit) | 1.2.0 | Desktop controls | Apache-2.0 |
| [Typstyle](https://github.com/typstyle-rs/typstyle) | 0.15.4 | Source formatting | Apache-2.0 |
| [MiTeX](https://github.com/mitex-rs/mitex) | 0.2.4 | LaTeX math to Typst | Apache-2.0 |
| [Tinymist](https://github.com/Myriad-Dreamin/tinymist) | 0.15.14 | Language server | Apache-2.0 |
| [ripgrep](https://github.com/BurntSushi/ripgrep) | grep-searcher 0.1.18, grep-regex 0.1.15, grep-matcher 0.1.10, ignore 0.4.35, globset 0.4.22 | Parallel search | Unlicense / MIT |
| [Ropey](https://github.com/cessen/ropey) | 2.0.0-beta.1 | Text buffer | MIT / Apache-2.0 |
| [Syntect](https://github.com/trishume/syntect) | 5.3.0 | Code highlighting | MIT |
| [Rayon](https://github.com/rayon-rs/rayon) | 1.12.0 | Parallel processing | Apache-2.0 / MIT |
| [BLAKE3](https://github.com/BLAKE3-team/BLAKE3) | 1.8.9 | Content hashes | CC0-1.0 / Apache-2.0 |
| [Notify](https://github.com/notify-rs/notify) | 8.2.2 | File watching | CC0-1.0 |
| [ttf-parser](https://github.com/harfbuzz/ttf-parser) | 0.25.1 | Font metrics | Apache-2.0 / MIT |
| [Lucide](https://github.com/lucide-icons/lucide) & [Codicons](https://github.com/microsoft/vscode-codicons) | — | Icon design references | ISC / MIT / CC BY 4.0 |

## License

[MIT + No Capture License (MITNC-1.1)](LICENSE) · `LicenseRef-MITNC-1.1`. This source-available license is outside the OSI open-source definition. It permits use, modification and redistribution subject to its notice, attribution and downstream terms. Section 2 excludes specified parties. Read the full license for the definitions and exceptions.
