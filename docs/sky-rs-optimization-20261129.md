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

Linux x86-64, same package policy and payload, median of interleaved runs:

| Path | Python `sky.py` | Rust `sky-rs` | Result |
| --- | ---: | ---: | ---: |
| Cold start `--version` | 202.5 ms | **2.25 ms** | **~90×** |
| MCP stdio 4-RPC | 244.3 ms | **2.56 ms** | **~95×** |

macOS arm64, native Seatbelt, deterministic mock model and the same verified task:

| Project | Python | Rust `sky-rs` | Faster |
| --- | ---: | ---: | --- |
| 1 file | **186.3 ms** | 217.7 ms | Python 1.17× |
| 601 files / 4.9 MB | **3.74 s** | 6.90 s | Python 1.85× |
| 601 files / 31.2 MB | **3.81 s** | 7.21 s | Python 1.89× |

Both paths returned `ok:true` with `macos-seatbelt`. The Python launcher performs fewer launcher-side verification passes, so this is not a pure equal-assurance comparison; it shows that Rust's remaining task overhead is still larger than Python's on native macOS for this fixture. Rust wins the startup and MCP handshake by roughly two orders of magnitude.

## Platform status

- Linux x86-64: tests green; release build and large-tree matrix completed.
- macOS arm64: the current tree does **not compile** as written. `mcp_server.rs` and `util.rs` use `statfs.f_frsize`, which does not exist in Apple `libc`; the temporary benchmark build used `f_bsize` and was not committed. This must be fixed before a macOS build.
- Windows: not compiled in this wave. The `#![forbid(unsafe_code)]` launcher still conflicts with the Windows FFI blocks in `util.rs` and `oauth_store.rs`.
- Podman and the full macOS Seatbelt matrix remain unverified; Docker was exercised separately.

## Reproduction

```sh
cargo build --manifest-path crates/sky/Cargo.toml --release --locked \
  --features standalone-client --bin sky-rs
python3 -I -B benchmarks/standalone_task.py \
  --binary crates/sky/target/release/sky-rs --runs 20
```

The large-tree A/B and macOS native comparison used separate local harness copies with a deterministic loopback model fixture; no external project names, credentials or private paths are recorded here.
