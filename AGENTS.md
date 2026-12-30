# AGENTS.md

Workspace rules for `browsr` — standalone, multi-process Rust browser serving AXP v1.0 natively with on-demand visual presentation.

## Module-Root Wiring Only

- `src/lib.rs` and `src/**/mod.rs` hold ONLY crate/module docs, `mod` declarations, and `pub use` re-exports.
- NEVER place `fn`, `struct`, `enum`, `trait`, `impl`, `const`, `static`, `type`, `union`, or `macro_rules!` in `lib.rs` or `mod.rs`. Put them in focused sibling files and re-export from the root.
- Keep `crates/browsr-bin/src/main.rs` at `<= 30` lines, delegating directly to `browsr_bin::run`.

## File & Function Size Caps

- Keep every non-test `.rs` source module under `crates/` at `<= 800` lines and every `.rs` file at `<= 1,500` total lines (excluding grandfathered shrink-only entries in `scripts/hygiene-baselines.toml`). Move large test suites into `tests/all.rs` subdirectories (`tests/<group>/mod.rs`).
- Keep every function at `<= 100` lines and cognitive complexity `<= 25` (enforced via `clippy.toml` and workspace lints).

## Crate Dependency DAG

Enforced automatically by `scripts/check-hygiene.sh` in lockstep with `Cargo.toml` and `crates/`. Never break these layer boundaries:

| Crate | Allowed workspace deps | Hard prohibitions |
| --- | --- | --- |
| `browsr-proto` | None | Zero engine, host, IPC, net, sandbox, or `axp-proto` `preview` deps |
| `browsr-sandbox` | None | Zero workspace deps; cross-OS renderer isolation only |
| `browsr-macos-events` | None | Zero workspace deps; minimal macOS `NSAppleEventManager` shim wired only from `browsr-bin` |
| `browsr-store` | None | Zero host, bin, engine, shell, present, projection, net, IPC, sandbox, or GUI deps |
| `browsr-ui` | `browsr-proto` | Zero `winit`, `wgpu`, `rendr`, `vello_cpu`, `skrifa`, `tokio`, `redb`, shell, host, or engine deps |
| `browsr-app` | `browsr-proto`, `browsr-ui` | Command DTOs, `AppDispatcher`, `PersistencePort` trait, and pure app policies only; zero `browsr-store`, `redb`, `browsr-host`, `browsr-shell`, `browsr-bin`, `winit`, `wgpu`, or `fs::write` deps |
| `browsr-compositor` | `browsr-proto`, `browsr-present`, `browsr-ui`, `rastr` | Zero `winit`, `wgpu`, `rendr`, shell, host, engine, net, IPC, sandbox, or store deps |
| `browsr-offscreen` | `browsr-proto`, `browsr-present`, `browsr-ui`, `browsr-compositor` | Zero `winit`, `wgpu`, `rendr`, shell, host, engine, net, IPC, sandbox, or store deps |
| `browsr-ipc` | `browsr-proto` | Wire framing, `rkyv`+`bytecheck`, `SCM_RIGHTS` only |
| `browsr-engine-dom` | `browsr-proto` | Zero style, layout, paint, webapi, `ecmar`, `vello_cpu`, `skrifa`, IPC, or host deps |
| `browsr-engine-style` | `browsr-proto`, `browsr-engine-dom`, `shapr`, `stylr` | Zero layout, paint, webapi, `ecmar`, `vello_cpu`, `skrifa`, `taffy`, IPC, or host deps |
| `browsr-engine-layout` | `browsr-proto`, `browsr-engine-dom`, `browsr-engine-style`, `shapr`, `stylr` | Zero paint, webapi, `ecmar`, `vello_cpu`, IPC, or host deps |
| `browsr-engine-paint` | `browsr-proto`, `browsr-engine-dom`, `browsr-engine-style`, `browsr-engine-layout`, `rastr`, `shapr`, `stylr` | Zero webapi, `ecmar`, `wasmtime`, IPC, host, or net deps |
| `browsr-engine-webapi` | `browsr-proto`, `browsr-engine-dom`, `browsr-engine-style`, `shapr`, `stylr`, `ecmar-wasm` | Zero `browsr-ipc`, `browsr-engine-layout`, `browsr-engine-paint`, `browsr-engine-core`, `rastr`, `vello_cpu`, `image`, `taffy`, host, net, `tokio`, or `wasmtime` deps |
| `browsr-engine-core` | `browsr-proto`, `browsr-ipc`, `browsr-engine-dom`, `browsr-engine-style`, `browsr-engine-layout`, `browsr-engine-paint`, `browsr-engine-webapi`, `shapr`, `rastr`, `stylr` | Zero host, net, sandbox, present, projection, Servo, V8/SpiderMonkey, or GPU/Skia/WebRender deps |
| `shapr` | None | Zero `browsr-*` deps; standalone typography, BiDi, line-break, WOFF1/2 decode, and OpenType shaping library |
| `ecmar-wasm` | None | Zero `browsr-*` deps; standalone ECMAScript WebAssembly API bindings over `ecmar` and `wasmtime` |
| `rastr` | None | Zero `browsr-*` deps; standalone 2D `DisplayList` IR, `OutlinePen`, and CPU/PDF rasterization backends |
| `stylr` | None | Zero `browsr-*` deps; standalone pure CSS syntax, color spaces, math/calc, and value primitives |
| `browsr-net` | `browsr-proto` | Zero engine, projection, present, or host deps; never parse HTML/CSS/JS/images |
| `browsr-projection` | `browsr-proto` | Zero JS, paint, Skia, WebRender, net, IPC, sandbox, or host deps |
| `browsr-present` | `browsr-proto`, `browsr-ipc`, `rastr` | Zero engine, host, or net deps |
| `browsr-sync` | `browsr-proto` | Zero host, engine, IPC, net, sandbox, present, projection, or GUI deps |
| `browsr-ai` | `browsr-proto`, `browsr-net` | Zero host, engine, shell, present, projection, sandbox, IPC, sync, client, or GUI deps |
| `browsr-ext` | `browsr-proto`, `browsr-ipc`, `browsr-sandbox`, `browsr-net` | Zero host, engine, shell, present, projection, AI, sync, client, or GUI deps |
| `browsr-media` | `browsr-proto`, `browsr-ipc`, `browsr-sandbox` | Zero host, engine, net, shell, present, projection, AI, sync, ext, or GUI deps |
| `browsr-shell` | `browsr-proto`, `browsr-present`, `browsr-ui`, `rastr` | Zero host, engine, net, sandbox, IPC, projection, HTML/CSS parser, or JS engine deps |
| `browsr-host` | `browsr-proto`, `browsr-ipc`, `browsr-sandbox`, `browsr-store`, `browsr-net`, `browsr-projection`, `browsr-present`, `browsr-ui`, `browsr-app`, `browsr-compositor`, `browsr-sync`, `browsr-ai`, `browsr-ext` | Sole crate depending on `browsr-store` and writing durable state; never parse untrusted HTML, CSS, JS, or image bytes in the host process |
| `browsr-client` | `browsr-proto` | Leaf SDK crate; zero engine, host, net, sandbox, IPC, projection, or present deps |
| `browsr-bin` | Any library crate | Leaf binary only; no library crate may depend on it |

## ANAS 0.3.0 Engineering Standard

- Follow [ANAS Draft 0.3.0](https://github.com/axp-foundation/axp-native/blob/main/spec/anas/ANAS.md#163-mandatory-instructions-for-developers-and-coding-agents) (§16.3 mandatory instructions) and enforce [§16.2 Pull Request Checklist](https://github.com/axp-foundation/axp-native/blob/main/spec/anas/ANAS.md#162-pull-request-checklist-mandatory) in reviews and CI.
- Trace every user action to one authoritative owner, its state consumers, and an independent verification consumer before editing; never report success from a shadow store (`ANAS-04.01`, `ANAS-04.03`, `ANAS-05.04`, `ANAS-16.05`).
- **AXP-first common flow (GUI ≡ AXP):** NEVER add a visual page, control, or GUI mutation without first owning the capability in AXP; every GUI action MUST execute through the same authoritative host/AXP command path and re-render from authoritative host state (zero parallel UI-only logic or shadow stores).
- **Single durable state writer:** Only `browsr-host` (via `browsr-store`) may write durable browser state (settings, zoom, bookmarks, history, sessions, workspaces, tabs, permissions, downloads). `browsr-shell`, `browsr-ui`, and `browsr-bin` hold zero durable persistence writers and zero optimistic shadow-state mutations.
- Run acceptance, parity, and CI conformance against the compiled **release** binary with production grants and OS isolation active (never mock backends, synthetic artifacts, `--unsafe-disable-grants`, or `--allow-degraded-sandbox`); fault-injection tests must inject defective components into the real execution path (`ANAS-19.08`..`19.10`).
- Read engine inspection stages strictly through typed zero-raster `InspectRequest` / `InspectResponse` without triggering rasterization or mutating transitions.
- Keep root `axp.toml`, compact `coverage/*.toml`, and a real side-effect-free conformance tool (`ANAS-21.01`, `ANAS-21.02`, `ANAS-21.05`); give self-audit booleans zero credit and keep missing proof unverified (`ANAS-20.02`, `ANAS-20.04`).

## Safety & Error Discipline

- `unsafe_code = "deny"` applies workspace-wide. `#[allow(unsafe_code)]` is allowed ONLY inside `crates/browsr-ipc`, `crates/browsr-sandbox`, and `crates/browsr-macos-events`. Every `unsafe` block requires a `// SAFETY:` comment.
- NEVER use `unwrap()`, `expect()`, `panic!()`, `todo!()`, `unimplemented!()`, or `unreachable!()` in non-test library code. Return typed `thiserror` errors.
- Document every public item (`missing_docs = "warn"` with `-D warnings` in CI).
- Depend only on stable `axp-proto 1.0` capabilities (`default-features = false` on `axp-core` and `axp-transport`).

## Public Repo Hygiene

- Write `README.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, PR bodies, and commit messages in plain, public-readable English about user-facing behavior and impact.
- NEVER put internal file paths (`crates/...`, `src/...`), internal Rust symbol names, `.agents/`, `.claude/`, `CLAUDE.md`, `AGENTS.md`, or machine-local paths in public docs, `CHANGELOG.md`, PR bodies, or commit messages.
- NEVER commit `.cargo/config.toml` or a `Cargo.lock` generated with local `[patch.crates-io]` overrides.

## Build & Validation Gates

- Copy `.cargo/config.toml.example` to `.cargo/config.toml` so `target-dir` and `TMPDIR` live under `/mnt` (never `/`, `/tmp`, or `/data`).
- Keep at most one consolidated integration test binary per crate (`tests/all.rs`), with helper/topic modules in subdirectories (`tests/<group>/mod.rs`).
- Run gates in order before committing:
  1. `bash scripts/check-hygiene.sh`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo nextest run --workspace`
  4. `cargo test --workspace --doc`
  5. `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
  6. `cargo fmt --all -- --check`
