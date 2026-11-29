# Local Rust optimization wave (2026-11-29)

This is a measurement note, not a release note. The numbers were taken locally before the draft PR update. They record the optimization wave that followed the initial standalone Rust port, including the dependency-elimination pass, verification caching, and the independent A/B verification.

## Scope

- Direct dependencies: **11 → 3** (`ring`, `rustls`, `webpki-roots`; `rustix` remains Unix-only).
- `Cargo.lock`: **181 → 33** packages.
- Release binary: **9.15 MB → 4.65 MB** on Linux x86-64 (fat LTO, one codegen unit, symbols stripped). The macOS arm64 build is **3.8 MB**.
- Tests: **373 library** (5 ignored) and **94 binary** on the integrated branch. The earlier checkpoint had 369/90.
- The wave replaced `reqwest`/`tokio`/`serde_json`/`toml`/`base64`/`tempfile`/`fs2` with local modules, added a rustls HTTP client, ported OAuth/provider/container/MCP paths, and reduced redundant verification scans.

## Independent A/B (same harness, large disk, zero validation errors)

| Config | Baseline min | Optimized min | Delta | Baseline median | Optimized median |
| --- | ---: | ---: | ---: | ---: | ---: |
| large-c1 | 5,369 ms | **5,023 ms** | **−6.9%** | 6,128 ms | **5,225 ms** |
| large-c3 | 7,373 ms | **6,646 ms** | **−10.9%** | 8,048 ms | **6,758 ms** |

The c3 gain is larger because the per-check savings multiply. Both runs had zero validation errors.

Earlier measurements on a different disk gave a larger directional gain (large-c1 12,999 → ~4,400–5,000 ms; large-c3 19,560 → ~6,100–6,600 ms). Those are not directly comparable to the table above because the disk and baseline conditions differed.

## Python comparison

Linux x86-64, median of interleaved runs. Note that the `~95×` MCP figure below was measured on the legacy `serve --policy` **policy schema 1** path; the installed standalone Sky (`policy schema 2`, `benchmarks/standalone_task.py --runs 20`) measurements are shown alongside it:

| Path | Python `sky.py` | Rust `sky-rs` | Result |
| --- | ---: | ---: | ---: |
| Cold start `--version` (Linux) | 202.5 ms | **2.25 ms** | **~90×** |
| MCP stdio 4-RPC (legacy policy schema 1, Linux) | 244.3 ms | **2.56 ms** | **~95×** |
| MCP stdio 4-RPC (installed standalone schema 2, Linux, before this PR) | 244.3 ms* | 33.39 ms | ~7.3× |
| MCP stdio 4-RPC (installed standalone schema 2, Linux, this PR) | 244.3 ms* | **6.48 ms** | **~37.7×** |
| MCP stdio 4-RPC (installed standalone schema 2, macOS arm64, this PR) | — | **5.31 ms** | — |

*Python MCP baseline used the packaged schema-1 policy; the installed standalone Rust launcher uses schema-2 policy with installation pins, so treat the cross-schema ratio as approximate.

macOS arm64, native Seatbelt, deterministic mock model and the same verified task:

| Project | Python | Rust `sky-rs` | Faster |
| --- | ---: | ---: | --- |
| 1 file | **186.3 ms** | 217.7 ms | Python 1.17× |
| 601 files / 4.9 MB before fsync split | **3.74 s** | 6.90 s | Python 1.85× |
| 601 files / 31.2 MB before fsync split | **3.81 s** | 7.21 s | Python 1.89× |
| 601 files / 31.2 MB after fsync split | **3.95 s** | 4.08 s | Python 1.03× |
| 2,000 files / 30 MB, temporary no-fsync build | **11.18 s** | 12.96 s | Python 1.16× |

Both paths returned `ok:true` with `macos-seatbelt`. The Python launcher performs fewer launcher-side verification passes, so this is not a pure equal-assurance comparison. Rust wins the startup and MCP handshake by roughly two orders of magnitude.

The large gap before the fsync split was **not** model or check time. On a 601-file / 31.2 MB fixture the Rust snapshot phase took 3,283 ms, while Python's took 82 ms; after the snapshot-only fsync split the Rust snapshot fell to 185 ms and the whole task to 4.08 s. Attribution:

| Phase | Python | Rust before | Rust after |
| --- | ---: | ---: | ---: |
| snapshot | 82 ms | 3,283 ms | **185 ms** |
| seal | 26 ms | 49 ms | 49 ms |
| turn 2 | 655 ms | 728 ms | ~728 ms |
| check | 261 ms | 277 ms | ~277 ms |
| total | 3.5–3.8 s | 7.2 s | **4.08 s** |

The remaining architectural difference is the number of disk-authoritative verification passes. Python captures selected content and compares snapshots in memory; Rust still performs several `workspace_revision`/`Prepared::verify` passes per check. That cost was small at 601 files after the fsync fix, but appears at 2,000 files: Python 11.18 s versus Rust 12.96 s, with Rust's snapshot at 604 ms. The next optimization should reduce pass count, not just syscall cost.

Assumptions and limits for these measurements:

- Deterministic loopback SSE fixture; no live model, network or real project. Both arms used the same task, check and `macos-seatbelt` backend.
- The Python base was assembled from the same beta sources and core binary; it needed an explicit `SKY_STANDALONE_PYTHON` environment entry because it had no bundled Python runtime. An installed package may differ slightly.
- The 601-file Rust result uses the committed snapshot-only fsync split; the 2,000-file result uses a temporary build with fsync disabled globally to isolate pass cost. The committed build syncs control files and skips fsync only for disposable snapshots.
- The APFS syscall multiplier is inferred from phase data, not measured with a kernel tracer (none was available on the host). The 2,000-file comparison is a single run and is directional.
- No Linux task comparison is possible on the host path: the Python launcher cannot complete the OCI-wrapper check there.

## Task-parity follow-up (2026-11-29)

The release measurements above still had Rust slightly behind Python on native tasks. A follow-up branch removed the remaining duplicate work:

- deferred the worker-binary digest from MCP server startup to job admission;
- wrote disposable snapshots directly with `O_EXCL` instead of staging plus hard-link, and removed the redundant readback/hash;
- reused the already-verified revision for capture and the first check, and removed the duplicate post-check revision after the last check had already proved the state.

Mac arm64 native Seatbelt, deterministic mock model, same task/check:

| Project | Python | Rust follow-up |
| --- | ---: | ---: |
| 1 file (~0 MB) | 193.3 ms | **150.3 ms** (1.29×) |
| 601 files / 31.2 MB | 3.95 s | **1.53 s** (2.58×) |
| 2,000 files / 30 MB | 12.42 s | **4.70 s** (2.64×) |

Additional follow-up changes that closed the remaining macOS gap:

- skipped `sync_all()` (`F_FULLFSYNC` on macOS) for disposable workspace copies in `native_create::copy_selected()` while preserving `sync_all()` on durable `Root::create()` (`prepare_copy_ms`: 2,063 ms → 143 ms on 601 files);
- parallelized disposable snapshot writes across up to 8 threads, skipped `sync_all()` on disposable per-run input files (keeping `RESULT.json`, policy, receipts and config durable), and replaced the fixed 50 ms worker wait poll with adaptive polling (2 → 25 ms);
- parallelized candidate delivery file reads and stability re-reads across up to 8 threads while keeping all three verification passes intact.

Official macOS arm64 harness (`benchmarks/standalone_task.py --runs 20`, 40/40 accepted): cold `--version` **4.85 ms** (Python 59.46 ms), MCP 4-RPC **5.68 ms**, direct verified task **138.76 ms** (min 113.94 ms), MCP verified task **157.67 ms** (down from 222.47 ms). Linux official-harness MCP 4-RPC fell from 33.39 ms to **6.48 ms**; direct task stays at 174 ms; 40/40 accepted. Tests: 405 library (7 ignored) and 95 binary on macOS; 375 library (5 ignored) and 96 binary on Linux.

Caveats: 3 runs per Mac fixture row, deterministic mock fixture only; the snapshot direct-create and unsynced-copy paths are restricted to disposable run trees; control files, receipts and policy still use the durable atomic writer. Windows and the full live-provider matrix were not exercised here.

## Platform status

- Linux x86-64: tests green; release build and large-tree matrix completed.
- macOS arm64: compiles after the committed `f_bsize` change for Apple `statfs`. The full macOS Seatbelt matrix and a packaged install still need a run.
- Windows: not compiled in this wave. Win32 FFI now lives in the library `winffi` module behind safe wrappers, so `#![forbid(unsafe_code)]` is no longer the blocker, but the target has not been built or tested.
- Podman and the full macOS Seatbelt matrix remain unverified; Docker was exercised separately.

## Reproduction

```sh
cargo build --manifest-path crates/sky/Cargo.toml --release --locked \
  --features standalone-client --bin sky-rs
python3 -I -B benchmarks/standalone_task.py \
  --binary crates/sky/target/release/sky-rs --runs 20
```

The large-tree A/B and macOS native comparison used separate local harness copies with a deterministic loopback model fixture; no external project names, credentials or private paths are recorded here.
