# Workspace search benchmark

Run the core search tests from the repository root with no other builds running.

```sh
cargo test --locked -p typeditor-core --lib search::tests -- --nocapture --test-threads=1
```

## Scope

The [search tests](../core/src/search/tests.rs) create two temporary workspaces. Both timers exclude file creation. The test harness runs one test at a time, while the search itself uses ripgrep’s `grep-searcher` and a parallel directory walk.

- **Parallel scan.** `parallel_500_typst_files` searches 500 Typst files across 20 directories for `术语`. The timer starts before the search call and stops when the test receives the completion event and verifies 20 matches per file, 10,000 in total.
- **Cancellation.** `cancels_during_walk` creates 100 files with 200 lines of `find` each. After receiving the first file result, the test starts the timer, sets the cancellation flag and drains the stream. It checks that `Cancelled` was the last event before the stream closed. [Search workers](../core/src/search/mod.rs) can finish shutting down after the stream closes.

## Results

Windows 11 Pro (10.0.26300, x64), Intel Core i7-13790F, `rustc 1.101.0 (4fe83d837 2026-12-22)`. Each timing is a single observation in the default test profile (dev, unoptimized). Timings vary with system load.

```text
cancel to stream close: 28.4µs
500 Typst files, 10000 matches: 21.11 ms
```
