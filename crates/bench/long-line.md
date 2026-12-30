# Wrapped paragraph benchmark

Run the GPUI test in the editor crate. The headless `bench` package has no GPUI or editor dependency. The editor's test build includes [the suite](src/long_line.rs) so it can exercise private projection and input code without exporting a benchmark API.

```sh
cargo test --release --locked -p typeditor-editor --all-features --lib long_line::stress -- --ignored --nocapture --test-threads=1
```

## Scope

Each fixture repeats a Chinese paragraph containing inline Typst math. The mixed source has 10, 100, 512, 100 and 10 KiB paragraphs separated by blank lines. Each edit starts near the center of the document. The 840 × 540 GPUI test window uses soft wrapping, syntax spans from the real parser and the minimap. Each scroll sample advances one 240 Hz step at 1,440 logical px/s. Samples run back to back.

The timer covers the foreground command, rope edit and history where applicable, projected text layout and minimap geometry. Initial loading, background analysis, painting, GPU uploads and display presentation are outside the timer. The results measure CPU work against the frame budget. They do not establish end-to-end display or IME latency.

## Active find

The 1 MiB wrapped paragraph runs with both `位移|能量` and `\p{Han}` regex searches. A third 1 MiB fixture repeats `新` to exercise dense literal matches. Each fixture waits for the initial scan, verifies its hit count against a fresh search, and measures 20 bursts of 12 insert/backspace pairs at the midpoint. GPUI drains pending work between bursts. The test checks that the final count converges after every burst, foreground P99 stays below 1 ms for each command, no row-tree resets occur after warmup, and per-edit scroll drift stays below 0.5 px.

Windows release run with rustc 1.101.0, after compilation finished. All three fixtures recorded zero resets and 0.000 px maximum absolute scroll drift.

| Search | Hits | Insert P99 (µs) | Backspace P99 (µs) |
|---|---:|---:|---:|
| Regex `位移\|能量` | 8,630 | 590.6 | 569.6 |
| Regex `\p{Han}` | 293,430 | 606.0 | 578.2 |
| Literal `新` | 349,525 | 332.7 | 341.4 |

Run latency measurements separately from concurrent builds. During a parallel dependency build, the first regex fixture recorded 1,021.2 µs insertion P99 and tripped the same 1 ms gate.

## Results

Windows, Intel Core i7-13790F, rustc 1.101.0, release profile. Each cell gives **P50 / P95 / P99 in microseconds** for 240 samples per command. The nested row-tree timer collects all 1,440 edits per fixture, including the restoring undo. Timings vary with machine load.

| Operation | 10 KiB | 100 KiB | 512 KiB | 1 MiB | Mixed |
|---|---:|---:|---:|---:|---:|
| insert | 214.7 / 295.8 / 369.1 | 203.6 / 310.3 / 372.7 | 199.9 / 295.0 / 348.5 | 197.7 / 269.4 / 319.0 | 222.9 / 320.4 / 372.9 |
| backspace | 214.5 / 289.0 / 353.6 | 201.6 / 304.5 / 420.5 | 198.5 / 305.4 / 350.2 | 196.9 / 278.7 / 324.2 | 220.5 / 305.2 / 362.5 |
| delete | 218.5 / 301.0 / 364.3 | 202.4 / 278.2 / 318.0 | 199.8 / 291.7 / 358.6 | 196.6 / 279.8 / 375.4 | 219.1 / 310.4 / 389.2 |
| undo | 216.6 / 309.3 / 410.8 | 203.7 / 292.8 / 379.4 | 200.5 / 282.5 / 323.2 | 197.0 / 266.7 / 330.7 | 221.2 / 321.4 / 397.4 |
| redo | 215.5 / 291.8 / 346.6 | 201.1 / 298.3 / 333.0 | 198.1 / 303.2 / 340.1 | 195.9 / 266.7 / 345.7 | 218.1 / 323.1 / 400.3 |
| left | 4.3 / 9.5 / 15.2 | 7.9 / 12.6 / 19.3 | 8.0 / 16.1 / 28.0 | 7.5 / 12.7 / 19.4 | 25.5 / 40.3 / 55.7 |
| right | 3.5 / 5.1 / 12.3 | 7.0 / 10.1 / 12.0 | 7.3 / 10.7 / 12.2 | 7.2 / 9.7 / 12.6 | 24.7 / 35.7 / 48.0 |
| up | 3.4 / 4.7 / 6.5 | 7.0 / 9.9 / 12.5 | 7.3 / 10.6 / 12.8 | 7.1 / 9.5 / 19.4 | 24.7 / 35.6 / 54.3 |
| down | 3.3 / 7.2 / 11.0 | 6.8 / 10.1 / 13.8 | 7.2 / 13.5 / 22.3 | 7.1 / 13.3 / 17.1 | 24.5 / 35.2 / 47.2 |
| scroll | 2.1 / 217.4 / 246.1 | 5.8 / 210.9 / 267.5 | 6.2 / 215.1 / 285.7 | 6.2 / 231.8 / 257.9 | 23.8 / 225.5 / 274.3 |
| RowTree.edit | 0.2 / 0.4 / 0.5 | 0.2 / 0.4 / 0.6 | 0.3 / 0.4 / 0.7 | 0.3 / 0.4 / 0.6 | 0.5 / 0.9 / 1.3 |

All five fixtures measured zero resets after warmup and a maximum absolute scroll change of 0.000 px during edits. The suite enforces less than 0.5 px drift, zero post-warmup resets, a row-tree P99 below 1 ms and a foreground P99 at or below 3.5 ms.

A repeat run after the custom matcher test passed the same gates. Its highest foreground P99 was 421.9 µs for backspace on 1 MiB. On that fixture insertion P99 was 342.3 µs and scroll P99 was 256.8 µs.

## What changed

The old analysis window included every byte of a visible line plus ten adjacent lines on either side. On the 1 MiB fixture this left 90,616 syntax spans on the foreground edit path. Bounding the overscan with aligned 4 KiB blocks reduced the count to 1,408. The same release benchmark measured these insertion latencies before and after the change.

| Fixture | Spans before → after | Median µs before → after | P99 µs before → after |
|---|---:|---:|---:|
| 10 KiB | 883 → 883 | 196.0 → 214.7 | 329.1 → 369.1 |
| 100 KiB | 8,842 → 1,765 | 209.7 → 203.6 | 391.5 → 372.7 |
| 512 KiB | 45,298 → 1,417 | 232.3 → 199.9 | 413.5 → 348.5 |
| 1 MiB | 90,616 → 1,408 | 256.4 → 197.7 | 473.9 → 319.0 |
| Mixed | 64,744 → 1,765 | 280.4 → 222.9 | 586.8 → 372.9 |

A single logical line uses one treap node. A separate scaling check populates the tree with measured lines and edits 120 distributed positions, undoing each insertion. The growth in visited nodes is consistent with expected logarithmic split paths. This check covers local edits, which remove only a bounded number of lines.

| Initially measured lines | Peak split visits per insertion | RowTree.edit P50 / P95 / P99 µs |
|---:|---:|---:|
| 256 | 25 | 0.9 / 1.4 / 1.7 |
| 4,096 | 39 | 1.1 / 1.8 / 2.2 |
| 65,536 | 53 | 1.8 / 4.3 / 5.7 |
