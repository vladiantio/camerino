# Rewriting Camerino in Blood: feasibility

Date: 2026-12-30

Question: is it possible and feasible to rewrite Camerino — a Rust + GTK4/libadwaita
desktop capture, composition, recording and streaming application for CachyOS,
niri/Wayland, PipeWire and Intel UHD + NVIDIA GTX 1650 — in the Blood programming
language (https://blood-lang.org/, https://github.com/anomalyco/blood)?

## Bottom line

**A full idiomatic rewrite of Camerino in Blood is not feasible today.** Blood can
*express* most of what Camerino needs — memory-safe non-GC ownership, typed effects and
capabilities, structured concurrency, errors, generics/traits, a capable C ABI with C
shims, callbacks, variadic imports, `@repr(C)` layout and `staticlib`/`cdylib` export —
and its standard library and first-party packages cover file I/O, sockets, HTTP/JSON/TOML,
JPEG encoding, a native GPU UI toolkit and a large set of service APIs. However, Blood is
18 days old (repository created 2026-12-12; latest release `v0.0.28` on 2026-12-30), is
explicitly early pre-alpha with no backward compatibility before 1.0, and the ecosystem
and Linux desktop libraries that Camerino depends on do not exist in Blood:

- **No bindings/packages exist for** GTK4/libadwaita/GLib/GIO, PipeWire, xdg-desktop-portal
  ScreenCast/D-Bus (`ashpd`), WPE WebKit 2.54, EGL/GLES/GBM, V4L2, NVENC/CUDA, libx264,
  libfdk-aac, RNNoise, ONNX Runtime, Secret Service/keyring, or StatusNotifierItem/DBusMenu
  tray. Every one would need a hand-written Blood `extern service` binding or a C shim.
  Camerino already isolates most of the non-GTK C libraries behind ~6,200 lines of C
  shims, and Blood can compile those shims via `c_sources` — so the language/FFI side is
  real work but not the hardest blocker. The **GTK4/libadwaita GUI (12,234 Rust lines)**
  is different: it binds GTK directly through the `gtk4`/`libadwaita` Rust crates, and
  Blood has no GTK bindings and no `bindgen`/C-header importer.
- **Blood's own "native UI library" (`pkg/ui`) cannot replace GTK for Camerino on Linux
  today.** It is a custom wgpu-native/Vulkan-drawn widget toolkit, not GTK/libadwaita.
  On Linux it has no screen-reader/AT-SPI support (gated off), no input method under
  Wayland (text-input-v3 bindings absent), no native file dialogs, notifications,
  credential storage or file/PNG clipboard (`ui.desktop` Linux stub returns `Unsupported`),
  and **no external-texture/DMA-BUF/EGL import**: Linux `blood_ui_upload_external_pixels`
  is a stub returning 0; the only macOS/Windows external-texture path does not exist on
  Linux. Camerino's zero-copy preview (`GdkDmabufTexture` + GSK) would become a CPU
  readback + RGBA upload, or require new wgpu-native/Blood UI work (DMA-BUF import,
  adapter selection on the Intel+NVIDIA hybrid, sync). Blood's UI also requires
  `wgpu-native` v29 (not installed on this machine) and its official build reserves
  128 MiB device + 64 MiB CPU-visible GPU memory by default, against Camerino's 100 MB
  idle PSS budget.
- **Pre-alpha maturity and churn are a major risk.** Ten releases (`v0.0.19`–`v0.0.28`)
  shipped in nine days (2026-12-22 to 2026-12-30); one minor bump removed 4 and changed 3
  public signatures with an 8 KB migration sheet, and the prior bump changed 41 removed /
  297 changed / 757 added signatures with a 40 KB migration sheet. The ownership checker
  has known gaps, contracts (`requires`/`ensures`) are runtime-checked rather than proofs,
  crypto/TLS are explicitly unaudited, the project takes no outside pull requests, and
  ~65 % of its 6,813 commits come from one author. `blood lsp` lacks completion, rename,
  references and formatting, there is no formatter command, and the debugger is a
  limited LLDB/CodeLLDB setup on `--dev` builds.
- **Service gaps remain even outside UI:** no D-Bus/Secret Service/tray packages; no
  typed TOML struct serialization comparable to `serde` + `toml` (only document
  parse/edit/format plus a small flat `@derive(config.Config)`); no audited TLS/crypto
  (the sanctioned `tls.awslc`/`crypto.awslc` route statically links pinned AWS-LC
  archives and requires `allow_ffi`, with TLS 1.3 only); no async runtime/D-Bus stack
  comparable to `tokio`/`zbus`; compile-time asset embedding (`@include_bytes`) is only
  referenced in compiler comments, not documented (Camerino embeds the web SPA and the
  MediaPipe model); and the native binary size/runtime footprint of Blood applications
  is unmeasured here.

**The realistic paths are partial/hybrid, not a rewrite:**

1. **Best small prototype:** port one pure, low-rate component (for example snapping,
   undo/redo or transition/reconnect/adaptive-bitrate state machines from
   `camerino-model`/`camerino-engine`) to Blood as a library, expose it through a C ABI
   (`blood build --emit staticlib` or `cdylib --emit-header`) and call it from Rust.
   Blood's `needs`/`provide` services, deterministic test engine, property tests and
   `verify` model checker map unusually well to Camerino's existing `Clock`,
   `CaptureBackend`, `OutputBackend` and `GuiBridge` test seams. This avoids GTK,
   PipeWire, real-time frame paths and the single-process invariant.
2. **Keep Rust + GTK** for the GUI, engine, capture, encoders and desktop integration.
   Camerino's existing C shims (`gl_compositor.c`, `wpe_platform.c`, `video_encoder_shim.c`,
   `pw_capture.c`, `v4l2_camera.c`, `pulse.c`, `vision_shim.c`) remain the model for C
   interop; replacing Rust with Blood around those shims is technically possible but
   would still require rewriting D-Bus/keyring/tray/portal/GTK layers and has unknown
   binary-size/PSS/CPU effects.
3. **Reusing existing Rust crates from Blood is not direct.** Blood cannot import Rust
   crates. It can call Rust compiled to a C ABI (`extern "C"` staticlib/cdylib), or be
   called from Rust, but there is no Cargo integration, dual runtimes/panic-trap
   boundaries need care, and a Rust sidecar process would violate Camerino's
   single-process/single-instance design.
4. **The Svelte web SPA stays as-is** in any scenario: it is 76 KB of static assets
   served over HTTP, and Blood has suitable HTTP server/chunked streaming/JPEG packages.
   Only the asset-embedding mechanism needs verification.

If someone wants to explore Blood anyway, the recommended sequence is: measure a tiny
Blood-built binary's size/PSS/startup on this machine, port one pure state machine behind
a C ABI, prove one C-shim FFI boundary (including callbacks), and only then evaluate any
engine or UI subset. Do not plan a full rewrite until Blood is no longer pre-alpha and
the Linux desktop bindings/UI features above exist or have proven shims.

## Blood today: status, distribution and maturity

All Blood repository facts below were read from the `dev` branch at commit
`b636d01e51a1faaa2ab3efbf9a56324802f27ec7` (2026-12-31T00:15:54Z) and the GitHub
API on 2026-12-30. The Blood toolchain was **not installed or run**; `llms.txt` says to
ask before installing, and no `blood` binary exists on this machine.

### Verified status

| Item | Verified fact | Source |
|---|---|---|
| Project | `anomalyco/blood`, created 2026-12-12T01:26:58Z; default branch `dev`; 4,273 open issues; 28,838 stars / 1,414 forks at query time | GitHub API repo metadata (2026-12-30) |
| Latest release / version | `v0.0.28`, published 2026-12-30T09:29:24Z; release notes say compiler archives built from `c3b7430d…` | GitHub Releases API; [releases/v0.0.28.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/releases/v0.0.28.md) |
| Release cadence | 10 releases total: `v0.0.19` (2026-12-22) through `v0.0.28` (2026-12-30), roughly daily | GitHub Releases API; repo `releases/` |
| Maturity warning | "Blood is early pre-alpha and will change a lot, with no backward compatibility before 1.0." Ownership checker has known gaps; crypto/TLS unaudited | [README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md), [SECURITY.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/.github/SECURITY.md), [llms.txt](https://blood-lang.org/llms.txt) |
| License | MIT, "Copyright (c) 2026 Anomaly"; compatible with Camerino's MIT | [LICENSE](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/LICENSE), Camerino `LICENSE` |
| Team / governance | 6,813 commits on `dev`; Kit Langton 4,399 (64.6 %), Adam Hearn 956, Gianmarco 347, Aiden Cline 324 — top 2 = 78.6 %, top 4 = 88.4 %. README/CONTRIBUTING: "We're not taking outside pull requests"; outside PRs may be auto-closed | `git log` at `b636d01e…`; [CONTRIBUTING.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/CONTRIBUTING.md) |
| Compiler | Self-hosting compiler written in Blood (6,930 `.blood` files, 4.85 M lines across compiler/std/pkg/tests), native codegen via LLVM/Clang; store-backed build cache in `~/.cache/blood` (since `v0.0.23`) | [compiler/README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/compiler/README.md), [docs/compiler-workflow.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/compiler-workflow.md), [docs/releasing.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/releasing.md) |
| Distribution | GitHub Releases archives plus `install.sh`/`blood update`/`blood toolchain`; official packages fetched from the repo tag matching the compiler (`.Blood` source); Git URLs for third-party packages; **no central package registry** | [README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md), [docs/guide/packages.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/packages.md), [tools/install/install.sh](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/tools/install/install.sh) |
| `llms.txt` freshness | Says "The examples run on Blood 0.0.19" while latest is `v0.0.28` — stale by 9 releases in 8 days | [llms.txt](https://blood-lang.org/llms.txt), GitHub Releases API |
| Platform support | macOS 15+ arm64; Linux x86-64 and arm64 (glibc 2.27+, Clang 16+, Intel Haswell/AMD Zen or newer); Windows 10/11 x86-64 experimental; wasm32 via `wasm-ld`. The compiler archive links against glibc 2.28 so it needs no symbol newer than 2.27; musl binaries are cross-compile only for `exe`/`staticlib`/`ir` | [README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md), [docs/targets.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/targets.md), [docs/releasing.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/releasing.md) |
| Prebuilt Linux x86-64 | `blood-0.0.28-linux-x86_64.tar.gz`, 149,681,457 bytes (~143 MiB); SHA-256 `6722f48e…`; contains `blood`, `blood-dev`, sealed `std-store/`, `share/`, README, licenses. Linux arm64 and macOS arm64 archives exist; Windows zip experimental | GitHub Releases API; `releases/v0.0.28.md` |
| Build prerequisites | Compiler needs Clang 16+ (`$BLOOD_CC`); `pkg/ui` on Linux needs Clang 19+, a Vulkan driver, `wgpu-native` v29 (in `/usr/local`, via pkg-config, or through a `BLOOD_CC` wrapper), and dev packages for Wayland, XCB, xkbcommon, FreeType, HarfBuzz, Fontconfig | [README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md), [pkg/ui/README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/pkg/ui/README.md) |
| First-party catalog | 128 packages at `v0.0.27` (release notes: 119 → 128); packages live in-repo and cover HTTP, TOML, TLS, image/JPEG, audio DSP, UI, SQL, etc. | [releases/v0.0.27.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/releases/v0.0.27.md), `pkg/` |
| Crypto/TLS warning | `llms.txt`: "Cryptography and TLS are unaudited. Do not use them in production." `pkg/http` README repeats this warning. README offers `tls.awslc`/`crypto.awslc` for real apps (audited upstream AWS-LC, new wrapper unaudited, `allow_ffi: true`) vs pure-Blood `*.Unaudited` for tests/experiments | [llms.txt](https://blood-lang.org/llms.txt), [README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md), [pkg/http/README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/pkg/http/README.md) |

### Release churn and compatibility (verified)

The pre-alpha label is not ceremonial. Attached release metadata shows large breaking
deltas between consecutive `0.0.x` versions:

| Upgrade | Evidence |
|---|---|
| `0.0.27` → `0.0.28` | `UPGRADE.md` 8,097 bytes; 4 removed, 3 changed, 46 added signatures; removes `crypto.openssl`/`tls.openssl` in favour of `crypto.awslc`/`tls.awslc`; source tree changes store/cache/wire versions only in `0.0.27` |
| `0.0.26` → `0.0.27` | `UPGRADE.md` 40,615 bytes; 41 removed, 297 changed, 757 added signatures; changes `CACHE_FORMAT` 43→47, BIR `WIRE_VERSION` 32→33, hot-reload ABI versions 1→2 / v13→v14 / v1→v2; requires root `Grant` entries to add `source:`; changes `tls`/`crypto` dependency model |
| `0.0.24` release | `api-diff.txt` is 706,651 bytes (asset list) |
| Migration tooling | `blood rewrite --to X.Y.Z` (preview; `--apply`) and per-version `releases/migrations/` rules exist, and `toolchain: "X.Y.Z"` pins a compiler; `blood pkg update` and `blood rewrite` are part of the official upgrade recipe | [docs/guide/packages.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/packages.md), [UPGRADE.md v0.0.28](https://github.com/anomalyco/blood/releases/download/v0.0.28/UPGRADE.md) |

**Assessment (inference):** This is a very fast-moving pre-1.0 language with an active
Anomaly-backed team and a large first-party standard library for its age, but a small
external ecosystem, a closed contribution model and one dominant author. A multi-month
Camerino port would chase a moving compiler/stdio/UI API; every Blood upgrade would need
`blood rewrite` and re-testing, and Blood's C ABI/runtime export surface is itself
pre-1.0. That is a governance/bus-factor and schedule risk independent of technical fit.

### Fit on this machine (verified local checks, 2026-12-30)

| Requirement | This machine | Blood requirement / status |
|---|---|---|
| CPU | Intel Core i5-11400H (Tiger Lake-H), AVX2, AVX-512, AVX-512 VNNI | Haswell/Zen or newer (x86-64-v3) — **met** |
| OS/glibc | CachyOS, x86-64, glibc 2.44 | Linux x86-64 glibc 2.27+ — **met** |
| C compiler | Clang 23.1.7 | Compiler Clang 16+; `pkg/ui` Clang 19+ — **met** |
| Display stack | niri 26.x / Wayland, PipeWire 1.6.12, GTK 4.24.2, libadwaita 1.10.0, WPE WebKit 2.54.6, EGL 1.5/GLES 3.2, ONNX Runtime 1.32.0, x264, fdk-aac 3.0.0, ffnvcodec 13.1.15.0.1, ffmpeg 9.1, librnnoise, NVIDIA libcuda/libnvidia-encode, Vulkan ICDs (Intel + NVIDIA) | Blood `pkg/ui` needs a Vulkan driver — present; Wayland xdg-shell supported |
| Blood compiler | **not installed** (`which blood` fails; no `~/.blood` or `~/.local/blood`) | Prebuilt linux-x86_64 archive exists; install not run per `llms.txt` |
| Blood `pkg/ui` native dependency | **`wgpu-native` v29 not installed** (no `wgpu-native.pc`, no `/usr/local/lib/libwgpu_native.so` or `/usr/local/include/webgpu/webgpu.h`) | Required to build/open a `pkg/ui` window; headless tests work without it |

## Language capabilities relevant to Camerino

Verified from the Blood docs/skills/source; all are capabilities of the language or
stdlib, not claims about ecosystem completeness.

| Area | Blood capability | Evidence / caveats |
|---|---|---|
| Memory model | Ownership/borrowing with `view`/`mut`/`move`, no GC, no lifetime parameters; affine by default, `linear` types (must consume once); `str`/`Vec` 24-byte header, `Box<T>` 8 bytes; explicit `.clone()`; no hidden refcounts except `Shared<T>`/`Channel<T>`/`Waker` atomic RC | [docs/guide/ownership.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/ownership.md), [SKILL.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/skills/blood/SKILL.md) |
| Safety gaps | Ownership checker is "early pre-alpha and still accepts some unsafe programs"; `std.Unsafe` is required for raw pointers/unsafe memory; only `std`, compiler and local packages declaring `ffi` may hold it; downloaded packages cannot | [SECURITY.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/.github/SECURITY.md), [std/ffi/cfn.blood](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/std/ffi/cfn.blood) |
| Effects / services | Functions declare `needs { S }` services and `fails { E }`; `main`/tests wire implementations with `provide { L }` and `layer`; manifests declare `caps` and `grants`; services are compile-time resolved and replaceable in tests | [docs/guide/effects.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/effects.md), [docs/guide/packages.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/packages.md) |
| Errors / cleanup | `fails { E }` error sets, `?`, `??`, `try`/`catch`, `fail E.V`, `defer`/`errdefer`; uncaught failure prints `blood failure:` and exits 1 | [docs/guide/effects.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/effects.md) |
| Verification / contracts | `requires`/`ensures` are **runtime-checked contracts, not proofs**; refinement types (`type Percent = u64 where self <= 100`) trap on violation; `pkg/verify` model-checks finite state models; property-based tests with seeded/shrunk inputs; `@budget(max_heap_allocs: 0)` test budgets | [SECURITY.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/.github/SECURITY.md), [README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md), [docs/guide/testing.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/testing.md) |
| Generics / traits | Generic `fn`/`struct`/`enum`/`impl`/`trait`, trait bounds, `@derive(...)` (Copy, Eq, Hash, Show, Json, config.Config, http.Api, sql.Row, abi.C, …); **no trait objects (`dyn` is unsupported: use enum, `<T: Trait>`, or `service` + `layer`)**; stored closures `fn(T) -> R` cannot capture | [docs/guide/language.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/language.md), [skills/blood/references/language.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/skills/blood/references/language.md) |
| Modules / packages | One `package.blood` per package, `workspace.blood` members; `namespace`/dot paths, no imports; `Dep { source: .Blood | .Path | .Git }`; `package.lock`; compiler `toolchain` pin; fetched packages need `caps`/`Grant`; no central registry (Git tags) | [docs/guide/packages.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/packages.md) |
| Concurrency | Structured concurrency: `scope`, `fork`, `all`, `race`, `race_ok`, `with_timeout`, cancellation tokens; `PoolTasks` OS threads (8 MiB stacks); `Mutex`/`Atomic`/`Shared`/`Channel`/`WaitFlag`; deterministic VM/fiber engine for tests; no `async`/`await` syntax — I/O reactors are ordinary tasks/poll loops (as in `pkg/http`). Workers can only reach `shareable` services and thread-safe `shareable extern service`s | [docs/guide/concurrency.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/concurrency.md), [pkg/http/README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/pkg/http/README.md) |
| Build / tooling | `blood check`, `test`, `build`, `run`, `bench`, `profile`, `lint`, `rewrite`, `pkg`, `toolchain`, `lsp`, `guide`, `map`, `show`; `--emit exe|cdylib|staticlib|dylib|ir`; `--target`; `--asan/--tsan/--ubsan` (UBSan covers C/Obj-C only); `--dev/--release`, LTO/PGO. LSP supports live errors, hover, go-to-definition, symbols, folding; **no completion, rename, find-references or formatting**; no built-in formatter; debugging via LLDB/CodeLLDB on `--dev` builds (macOS/Linux, limitations; not Windows) | [SKILL.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/skills/blood/SKILL.md), [editors/README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/editors/README.md), [editors/textmate/README.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/editors/textmate/README.md) |
| Testing | Incremental `blood test` skips unchanged tests; sibling `*_tests.blood`; deterministic VM engine with simulated clocks/fibers; property tests with seeds, shrinking, replay; `pkg/verify` model checking; service replacement with `provide`; headless UI tests (`ui.FakeShell`, `ui.OutlineText`) | [docs/compiler-workflow.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/compiler-workflow.md), [docs/guide/testing.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/testing.md), [docs/guide/ui.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/ui.md) |

**Fit with Camerino:** the language's typed services and test-time `provide` map well to
Camerino's existing ports (`Clock`/`ManualClock`, `CaptureBackend`/`FakeCaptureBackend`,
`OutputBackend`/`FakeOutputBackend`, `GuiBridge`, `SecretStore`). Its lack of trait
objects is manageable (Camerino uses trait objects for backends, but Blood enums/generics/
service layers can replace them), and its no-GC/linear ownership is attractive for the
real-time engine. Its lack of `async`/`await` is not itself a blocker because Camerino's
async use is concentrated in `ashpd`/`tokio` capture and `ksni`/`secret-service`; the
missing ecosystem is the blocker.

## Interoperability and FFI (the crux)

### Verified FFI surface

Blood's FFI documentation ([docs/guide/ffi.md](https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/ffi.md)) is unusually detailed for a pre-alpha language.

| Capability | Blood support | Concrete evidence / caveat |
|---|---|---|
| Call C ABI functions | `extern service S { fn op(p: T) -> R = "c_symbol" }`; `shareable extern service` for workers; slices as `(ptr, size_t)`; `@ptr` flat pointers; `mut` scalar out-params; `Option<Handle>` nullable handles; `std.ffi.CStr`; `fails { std.os.Errno }` maps negative returns | `docs/guide/ffi.md`; used throughout `std/os.blood`, `std/sys.blood`, `pkg/ui/**`, `pkg/tls/awslc/` |
| Symbol allowlist / trust | Package manifest `ffi: Ffi { symbols: [...] }` with exact names or trailing `*`; consumers need `Dep { allow_ffi: true }` or root `Grant { allow_ffi: true }`; fetched package definitions of `@export`/`@c_fn` need `allow_callbacks: [...]`; C code runs with full host privileges (not a sandbox) | `docs/guide/ffi.md`, `docs/blood-defaults.md` |
| Layout / types | `@repr(C)` structs/unions, `@repr(C, uN|iN)` payload enums, `@repr(transparent)` handles; `abi.C.c_decl`/`abi.c_header` generate C11 declarations; `@derive(abi.C)` on non-generic `fn`/`extern service`; hand-written declarations (no C-header importer/bindgen) | `docs/guide/ffi.md`; `pkg/abi/README.md`; parser's `.Header` mode reparses Blood declaration headers, not C headers |
| Variadic C functions | Supported in `extern service`: `...` marks the first variadic parameter, e.g. `fn ioctl(fd: i32, request: u64, ...mut value: std.os.SockValue) -> i32 = "ioctl"`; also `open`, `fcntl`, `syscall`, `printf` in std | `std/rt/term_exit/abi.blood`, `std/os.blood`, `std/sys/uring.blood`; parser `compiler/syntax/parse/item.blood` |
| Callbacks C → Blood | `@c_fn("sym")` / `@export("f")` export C ABI entry points; `@c_symbol("sym") fn ... -> std.ffi.CFn<F>` takes a C-callable function address; `CFn<F>` holds a checked function pointer for C tables; `signal_safe: true` for signal handlers; `@export` traps return 0 and set `blood_last_trap_code()` (same thread, check immediately) | `docs/guide/ffi.md`; `std/ffi/cfn.blood`; `std/rt/sync.blood`; `std/sys/signals*` |
| Link system libraries | `Ffi.{common,macos,linux,windows}.Link { c_sources, include_dirs, c_flags, libs, lib_dirs, frameworks, ld_flags }`; `Ffi.archives: [Archive { target, url, sha256 }]` for SHA-256-pinned prebuilt `.tar.gz`/`.zip` archives (auto-fetched into cache, supports `linux-x64`, `linux-arm64`, macOS, Windows, iOS, Android); C sources compiled by Clang via `BLOOD_CC` | `docs/guide/ffi.md`, `pkg/ui/package.blood`, `pkg/tls/awslc/package.blood`, `pkg/crypto/awslc/package.blood`; `docs/releasing.md` |
| Link-flag restrictions | `ld_flags` allowed: `-pthread`, `-L<dir>`, `-Wl,-rpath,<dir>` (system paths only on Linux, `$ORIGIN` refused), a few Windows flags; `-Wl,…`/`-Xlinker`/`-static`/GNU ld scripts/thin archives fail closed; `libs` + `lib_dirs` are the supported way to link named libraries; no `pkg-config` integration in the compiler | `docs/guide/ffi.md`; `compiler/emit/link_proof_tests.blood`; `grep` found no pkg-config in compiler (only a test harness script); `pkg/ui/package.blood` hardcodes include/lib paths |
| Dynamic loading (`dlopen`) | No public std `dlopen` API; std internally uses private `dlsym`/`dlopen` (`std/rt/libc.blood`, `std/sys/pal/watch/darwin.blood`, `std/sys/caps.blood`). User code can declare `dlopen`/`dlsym` as `extern service` functions, pass function addresses via `@indirect fn` or `CFn.from_raw` (requires `std.Unsafe` in a local `ffi` package), or put `dlopen` logic in a C shim via `c_sources` | `std/rt/libc.blood`, `std/ffi/cfn.blood`, `docs/guide/ffi.md` |
| Export Blood for C/Rust | `@export("f") pub fn f(...)` / `@c_fn`; `blood build PKG --emit cdylib --emit-header out.h -o lib.so` or `--emit staticlib` (Linux x86-64/arm64, Android, Apple); `--rt-prefix NAME`; generated header declares `blood_thread_enter`/`leave`, `blood_last_trap_code`/`msg`, `blood_cdylib_last_trap`; `@export` must be non-generic, cannot `fails`, needs only non-`@indirect` extern services; no mutable globals (use opaque `std.hot` boxes or caller-owned `mut` structs); traps return 0 on native staticlib/cdylib (not signal_safe) | `docs/guide/ffi.md`, `docs/targets.md`, `docs/compiler-workflow.md`; examples `pkg/bsqlite/cabi`, `pkg/image/cabi`, `pkg/watch/cabi` |
| Calling C shims / C++ / Rust | C/C++/Rust can expose `extern "C"` functions and data; Blood calls them as `extern service` or compiles `.c` in `c_sources`. Blood cannot import Rust/C++ ABI directly and cannot use Cargo. Rust could link a Blood `staticlib`/`cdylib` through the generated C ABI; Blood could link a Rust `staticlib`/`cdylib` via `libs`/`lib_dirs` (not tested here) | `docs/guide/ffi.md`; no Cargo integration/plugin exists in the Blood repo |
| Inline C? | No inline `asm`/inline C source in `.blood`; C lives in package `.c`/`.m` files listed in `Ffi.Link.c_sources` and is compiled into the package | `pkg/ui/package.blood`, `pkg/tls/awslc/tls_shim.c` |

### FFI gaps and practical caveats (verified limits + inference)

- **No bindgen / C header parser.** Bindings are hand-written `extern service` blocks.
  GTK4/libadwaita are macro-heavy GObject APIs (type registration, signal connection
  macros, inline accessors, GtkBuilder/expressions), so a direct Blood binding would be a
  large, fragile project; the practical route would be a C shim exposing a small API (as
  Camerino already does for WPE/PipeWire/GL) or keeping GTK in Rust. There is no
  `pkg-config` integration: include dirs, libs and flags must be declared manually
  (`pkg/ui` hardcodes `-I/usr/include/freetype2`, `-I/usr/include/harfbuzz`, etc.) or
  routed through a `BLOOD_CC` wrapper script.
- **Linking prebuilt Rust/C libraries is constrained by the link proof.** `ld_flags`
  explicitly rejects `-Wl,…` except a few documented forms, and GNU ld scripts/thin
  archives fail closed; `Ffi.archives` expects `.tar.gz`/`.zip` with `include/` and
  `lib/` and a pinned SHA-256. Linking a local Rust `.a`/`.so` may work through
  `libs`/`lib_dirs` (library names only; `foo.o` in `libs` is rejected) but was not tested
  in this investigation. C shims compiled from source via `c_sources` are the
  demonstrated path.
- **Callback/thread discipline.** C callbacks into Blood (`@c_fn`) are supported, and
  `shareable extern service` marks thread-safe C imports, but Blood's concurrency rules
  restrict what worker threads can touch (`shareable` services/state, `Mutex`/`Atomic`;
  most `std.sys` I/O lends slots; most `std.os` and C calls do not). PipeWire, Pulse,
  WPE and NVENC callbacks arrive on native threads and would need careful design around
  `@c_fn` entry points, `std.hot` boxes or C-side queues. `@export` entries check
  booleans/enum tags/NULL on entry and trap → 0 across C; C callers must handle that.
- **`dlopen` has no safe public wrapper.** For ONNX Runtime (`vision_shim.c` currently
  `dlopen`s `libonnxruntime.so`), the natural Blood port is to keep the 259-line C shim
  (compiled with `c_sources`) and declare its small C functions as an `extern service`,
  rather than reimplementing `dlsym`/`@indirect` dispatch in Blood with `std.Unsafe`.
  `std.Unsafe` is only available to `std`, the compiler and local packages declaring
  `ffi`; fetched packages cannot use it.
- **FFI cost:** calls are native C calls (LLVM codegen); the overhead is the same order
  as Rust FFI. No per-call GC. Crossing frame data through C shims is viable in
  principle, but real-time callbacks and ownership/lifetime transfer across C need
  explicit contracts (Blood has `defer`/`linear` but C does not).
- **No mutable globals** in Blood exported libraries; C-facing state must be passed in
  handles/`std.hot` boxes. This is manageable but changes the architecture of global
  state such as GTK application singletons (`OnceLock`/`RefCell` in
  `camerino-gui`).

### Camerino's dependency surface vs Blood bindings (verified from Camerino source)

| Camerino layer | Existing implementation | What Blood would need | Existing Blood binding/package? |
|---|---|---|---|
| GTK4/libadwaita GUI (12,234 LOC) | Rust `gtk4` 0.11 (v4_24), `libadwaita` 0.9 (v1_10), `gio`/`glib` 0.22; programmatic widgets (`adw::ApplicationWindow`, `HeaderBar`, `ToastOverlay`, `ToolbarView`, `AlertDialog`, etc.), ~182 signal/closure sites; DMA-BUF preview | Full GTK/GLib/GObject binding or large C shim, or replace with Blood `ui` (incomplete on Linux) | **None** (no gtk/gobject/glib binding in `std`/`pkg`) |
| Portal ScreenCast + PipeWire capture (946 LOC) | `ashpd` 0.14 + `tokio` (D-Bus portal, screencast), C shims `pw_capture.c` (527) and `v4l2_camera.c` (415) using libpipewire/libspa/V4L2 ioctls | D-Bus client + portal protocol + PipeWire fds (C shim via GDBus/libdbus + existing `pw_capture.c`); V4L2 ioctl shim already exists and `ioctl` variadics are supported | **None** for D-Bus/portal/PipeWire; C shim can be compiled via `c_sources` |
| Audio capture/mixer (1,500 LOC) | `pulse.c` (227) over libpulse-simple/pulse; RNNoise linked in `build.rs` | Compile `pulse.c` via `c_sources`, link rnnoise; callback into Blood or C-side ring buffer; rewrite mixer/filters | **None** for Pulse/RNNoise, but small C shim already exists |
| GL/EGL compositor (1,429 LOC + 2,272 C/H) | `gl_compositor.c` (2053), `render_util.c` (219) over EGL/GLESv2/GBM/Cairo/Pango/gdk-pixbuf/GLib; Rust `gl.rs` direct `extern "C"` | Compile C shims, link libs; callbacks from GL/GLib into Blood; rewrite scene renderer/orchestration | **None** for EGL/GLES/GBM/Cairo/Pango; shim exists |
| Encoders/muxers/RTMP(S) (7,173 LOC) | `video_encoder_shim.c` (1017) over NVENC/CUDA/x264; fdk-aac via Rust `#[link]`; own MP4/FLV/RTMP client; GIO TLS for RTMPS; `ffnvcodec` 13.1, libx264, libfdk-aac, libcuda, libnvidia-encode | Compile C shims, link libraries; rewrite AAC/MP4/FLV/RTMP in Blood; TLS via `pkg/tls` (unaudited) or `tls.awslc` (AWS-LC static archive, TLS 1.3 only) or C shim to GIO/OpenSSL | **None** for NVENC/x264/fdk-aac/RTMP; shim exists; TLS packages exist but pre-alpha/unaudited |
| Browser source (533 LOC + 1,106 C/H) | `wpe_platform.c` (1029) over WPE WebKit 2.54 + `wpe-platform-2.0` + EGL; callbacks into Rust; persistent WebKit session | Compile C shim as-is and declare its ~20 functions as `extern service`; rewrite browser orchestration/input/dialog callbacks | **None** for WPE; C shim exists |
| Vision/background removal (544 LOC + 259 C) | `vision_shim.c` (259) `dlopen`s ONNX Runtime 1.32; embedded MediaPipe model (`include_bytes!`, 450 KB); MODNet download via `curl` + SHA-256 (`sha2`) | Compile shim via `c_sources` + `dl` link; call extern service; embed model (C array or generated source; `@include_bytes` undocumented); SHA-256 via `std.crypto.sha256` (unaudited) or C | **None** for ONNX Runtime; shim exists; `std.crypto.sha256` exists |
| App/host services (5,993 + 703 LOC) | `tiny_http` + `jpeg-encoder` web server/MJPEG; `ksni` StatusNotifierItem tray; `secret-service` keyring; `serde`/`toml` profiles; `log` file rotation/filter/redaction; `notify-send`; NVML metrics via `dlopen` | `pkg/http` + `pkg/image` JPEG + `std.Json` (good fit); `std.sys.Unix` + JSON for CLI socket; D-Bus shim for tray/keyring; manual TOML mapping; `pkg/log` + `std.Log`; process spawn for `notify-send` | HTTP/JSON/JPEG/Unix/process/log **have packages**; **no** D-Bus/keyring/tray/typed-TOML-derive |
| Pure domain/model (8,035 LOC) | `serde`/`toml`/`log`; validation, bounds, snapping, undo/redo, `SecretStore` port, profiles | Straightforward Blood rewrite with structs/enums/services; TOML encode/decode needs manual mapping or new derives; JSON derive exists | **Language fit good**, TOML typed serialization gap |
| Web SPA (`web/`, 76 KB dist) | Svelte 5 + TS + Vite; `dist/` committed and embedded with `include_bytes!`; served by `tiny_http` | Keep SPA as-is; serve static bytes with `pkg/http`; embed assets (verify mechanism); JSON API; MJPEG via `jpeg_encode` + chunked response | Static serving/HTTP/JPEG **covered**; asset embedding **unverified** |

## Standard library and platform services

| Camerino need | Blood coverage (verified) | Gaps / caveats |
|---|---|---|
| File I/O, directories, atomic writes, `0600` profiles/tokens | `std.sys.Fs` with `read`/`write`/`read_text`/`list`/`exists`/`make_dir_all`/`open`/`close`; new files default to mode `0600` (masked by umask), `open_mode_os` for exact modes; `AtomicFile` staging+rename; directory ops, stat, locks, temp dirs; `std.runtime` test `TempDir` | Service-based (`needs { std.sys.Fs }`), mocks `MemFs`; no issue for Camerino |
| TOML profiles/config | `pkg/toml` pure Blood: parse/validate TOML 1.1 (strict 1.0 via `Spec.V1_0`), lookup, comment-preserving edit, canonical format, encode to JSON; `pkg/config` `@derive(config.Config)` for layered `.env`/TOML snapshots | `@derive(config.Config)` supports only `str`, `bool`, `u16`, `u64`, `i64`, `std.Redacted<str>`, `Option<T>` and dotted keys; Camerino `Profile` has enums, `f64`, `Vec`, nested structs/maps/floats — needs manual mapping or new derive code. No `serde`-compatible derive in `pkg/toml` |
| JSON (IPC, web API, status) | `std.json` with `@derive(std.Json)` encode/decode; `Cursor` streaming reader; pretty formatting; strict errors | Good fit; `serde_json` semantics may differ slightly (tagging/unknown fields) — check schema compatibility |
| HTTP server + web control panel | `pkg/http` pure Blood HTTP/1.1 and HTTP/2 client/server, router, `@derive(http.Api)`/`http.Route`, forms/cookies/SSE/WebSocket handshake, chunked responses (`begin_chunks`/`write_chunk`/`finish_chunks`), `serve`/`serve_with`/`serve_on`/`serve_on_signals`, `listen`/`listen_on`, `bind_unix` | `pkg/http` README warns its TLS/crypto are pre-alpha/unaudited; Camerino web UI is plain HTTP + reverse proxy, so TLS not needed there. Need verify multipart MJPEG headers/streaming behaviour and embedding assets |
| JPEG for MJPEG | `pkg/image/jpeg`: `jpeg_encode(src, quality)` (baseline 4:4:4) and `jpeg_encode_420(src, quality)` (quality 1–100), plus decoders | Good fit; performance vs `jpeg-encoder` crate should be measured |
| TCP sockets | `std.sys.Net`: IPv4/IPv6 sockets, listen/accept/connect/non-blocking, TCP_NODELAY, send/recv/send_vectored2/sendfile, bind, DNS (`std.sys.Dns`), `std.sys.Poll` (epoll) | Good; async style is task/poll reactor rather than `tokio` |
| Unix domain sockets / CLI socket | `std.sys.Unix`: `listen`, `listen_with_mode` (exact permissions), `connect`, `accept`, `pair`, `peer`; `pkg/http` has `bind_unix` | Good; `$XDG_RUNTIME_DIR` helper is not in `std.sys` (use `std.sys.Env` + `std.path`) |
| TLS client (RTMPS) | `pkg/tls` pure-Blood TLS 1.3 + X.509 sans-I/O (unaudited; no resumption/0-RTT/client cert/OCSP/CRL); `tls.Unaudited` for tests; `tls.awslc` official backend wrapping pinned AWS-LC static archives (`v5.19.0-1`) via C shim, `allow_ffi: true`, TLS 1.3 only, SHA-256-verified download; `std.sys.TlsRoots` | Camerino currently uses GIO TLS (`gio::TlsClientConnection`, system CA database, custom CA test). Blood would need explicit `TrustStore` setup and TLS 1.3; AWS-LC static archive size/binary budget unverified; wrapper itself unaudited |
| Process spawning (ffmpeg/ffprobe/curl/notify-send) | `std.sys.Process` (`run_status`, `spawn_io`, `spawn_stdin`, `run_bytes`, `kill`, `pid`, `exit`), shell helpers | Good fit; Camerino's rule "no output path spawns ffmpeg" is an architecture rule, not a language limit |
| Timers / clocks | `std.sys.Clock` (monotonic, wall, timezone, sleep), `std.time`, `std.tasks.sleep`/timeouts/`CancelToken`, `pkg/schedule` (cron/retry/backoff), UI `cmds.after` | Good fit; no issue |
| Threads / sync / channels | `std.tasks.PoolTasks` (OS threads), `scope`/`fork`/`all`/`race`/`with_timeout`, `std.sync.{Mutex, Atomic, Shared, Channel, WaitFlag}`, `std.sys.Threads`, deterministic VM test engine | No async/await; worker access restricted to `shareable` services; C callbacks/threads need explicit design |
| Logging | `std.Log` service + `pkg/log`: `Stderr`, `File` (JSONL append + rotation), `Ring`, `Filter`/`Filter.By`/`Env` spec, `With` context, spans; `std.Redacted` | Good base; Camerino has custom line format/filters/redaction — needs adaptation, not a blocker |
| Environment / XDG paths | `std.sys.Env` (`var`, `arg`, `hostname`); `std.sys.{home_dir,cache_dir,config_dir,state_dir,temp_dir}` following XDG base-dir rules (relative XDG values ignored) | `XDG_RUNTIME_DIR` not provided as helper (trivial with Env); Windows/macOS variants exist |
| Keyring / Secret Service | **None**: no D-Bus client package, no `org.freedesktop.secrets` binding; `pkg/ui/desktop` `CredentialHost` only has a Darwin Keychain Live layer and Unsupported elsewhere | Camerino uses `secret-service` 5.2 (zbus/tokio). Would need D-Bus C shim (libdbus/GIO GDBus) or a Blood D-Bus implementation |
| Tray / StatusNotifierItem + DBusMenu | **None**: no tray/StatusNotifierItem/DBusMenu package; UI kit has in-app menus only; search of `std`/`pkg` found no StatusNotifier/ksni/dbusmenu code | Camerino uses `ksni` 0.3.9; would need D-Bus C shim or reimplementation |
| Notifications | `ui.desktop` implements bundle-guarded notifications on macOS/Windows only; Linux `desktop_stub.c` returns `BLOOD_DESKTOP_ERR_UNSUPPORTED`. Camerino spawns `notify-send` (process spawn works) | `notify-send` path portable; native notifications otherwise unsupported on Linux |
| Crypto / SHA-256 | `std.crypto.sha256` (pure Blood, flagged unaudited), `pkg/crypto` ed25519/HMAC/etc.; `crypto.awslc`/`tls.awslc` official FFI wrappers over AWS-LC | Camerino uses `sha2` for MODNet verification; `std.crypto.sha256` is usable functionally but under the "unaudited" warning; AWS-LC FFI adds native archive/size |
| Video/audio codecs and muxers | Camerino's own MP4/FLV/RTMP/AAC/H.264/HEVC code is Rust and would be rewritten; C shims for NVENC/x264/fdk-aac exist and can be compiled; Blood has no RTMP/FLV/MP4/AAC package | Language can express it; ecosystem/libraries do not exist; effort large and real-time risk |
| D-Bus / portal ScreenCast / PipeWire | **None**: no D-Bus package, no portal/ashpd, no PipeWire binding; `std`/`pkg` search found 0 PipeWire files; `pkg/ui` Linux C shim only has optional `dbus-1` for disabled AT-SPI | Major gap; C shims via GDBus/libdbus + existing `pw_capture.c` are the practical path, or keep Rust |

## The native UI library (`pkg/ui`)

Blood's README advertises a "native UI library" with "layout, text, controls, keyboard and
screen reader support, and animation". Inspecting `pkg/ui` shows what it is: a
Blood-implemented retained/immediate-style UI (`draw`/`on` state loop, `ui.View<Msg>`,
`ui.Box`, `ui.Style`, `ui.kit` widgets, animation/motion, text editing, multi-window
`ui.app.Runner`) over **per-platform C shells**: Wayland/X11/Vulkan-wgpu on Linux,
AppKit/Metal on macOS, Win32/Direct3D 12/DirectWrite/UIA on Windows, plus iOS/Android/Web
(`ui.web`). It is not GTK, not libadwaita, and not part of Camerino.

| Aspect | Verified state | Implication for Camerino |
|---|---|---|
| Linux backends | Wayland (`xdg-shell`, optional `wlr-layer-shell` panels/HUDs, `xdg-decoration`, `cursor-shape`) with X11/XCB fallback; renderer is **wgpu-native v29 Vulkan only**; text via HarfBuzz + FreeType + Fontconfig; xkbcommon input | niri/Wayland is supported in principle; requires `wgpu-native` v29 (not installed here) and Vulkan drivers (Intel+NVIDIA ICDs present) |
| Build deps | Clang 19+; `wgpu-native` v29; dev packages for Wayland, XCB, xkbcommon, FreeType, HarfBuzz, Fontconfig; `pkg/ui` manifest links optional `wayland-client`, `xkbcommon`, `xcb`, `xcb-randr`, `wgpu_native`, `harfbuzz`, `fontconfig`, `freetype`, `dbus-1`; `BLOOD_CC` wrapper documented for `/usr/local` wgpu-native | Extra native dependency and GPU stack alongside Camerino's existing GTK/EGL stack; footprint increases |
| Widgets | `ui.kit`: switch, button, checkbox, radio, segments, select, slider, tabs, accordion, avatar, badge, cards, dialog, divider, drawer, menu, popover, progress/meter, skeleton, spinner, toast, tooltip, text fields/editor; layout rows/cols/grid/scroll/list/stack; animation/springs; headless `ui.FakeShell`/`OutlineText` tests | Enough primitives to build a control surface, but Camerino's 12k-line GTK/libadwaita UI (header bar, toasts, alerts, inspector, mixer, browser windows, drag overlays) would be a full UI rewrite and lose libadwaita styling/behavior |
| Linux feature limits | `pkg/ui/README.md` Limits: "On Linux there is no screen reader support, no input method under Wayland, and no horizontal scrolling. Triangle edges are not antialiased." Source confirms `UI_LINUX_A11Y_ENABLED = 0` (AT-SPI adapter gated off until `org.a11y.Bus` registration is wired), no `text-input-unstable-v3` protocol files present (`UI_LINUX_HAS_TEXT_INPUT = 0`), Linux `blood_ui_capabilities` only advertises `UI_CAP_UI_SCALE` (plus panel origin on X11) and no IME/A11Y; `v.editor` docs say IME/caret/2D selection are not fully wired | Fails Camerino's desktop expectations: Camerino currently relies on GTK's Wayland IME, accessibility, horizontal scrolling, and native text editing in forms |
| Native desktop services | Text clipboard works in the Linux window shell (Wayland `wl_data_device` / X11 `CLIPBOARD`), but `pkg/ui/desktop/README.md` covers file dialogs, notifications, dock badge, URL open, file reveal, clipboard files/PNG and credentials: **Linux uses `desktop_stub.c` returning `Unsupported` for all of these**; macOS and Windows have implementations; Darwin Keychain only for credentials | Camerino's GTK file dialogs, desktop notifications, clipboard images/files, keyring integration would be lost or need separate C shims |
| Menus / tray | In-window popovers/menus/dialogs in `ui.kit`; no StatusNotifierItem, DBusMenu, appindicator or tray API in `pkg/ui` (search found none) | Camerino's always-on tray icon/DBusMenu (`ksni`) would need a separate D-Bus implementation/shim |
| GPU / preview interop | Linux images are uploaded as RGBA8 pixels via `blood_linux_image`/`ui.image`; `blood_ui_upload_external_pixels` and `blood_ui_clear_external_texture` are stubs returning 0 on Linux ("This backend has no external texture leases"). External textures (`UI_IMAGE_EXTERNAL`, native metal/D3D12 handles) exist only on macOS/Windows; there is no EGL/GLES or DMA-BUF import in the Linux C shell. wgpu requests a compatible Vulkan adapter without an explicit GPU preference | **Cannot reproduce Camerino's zero-copy preview** (`GdkDmabufTexture` + GSK on the NVIDIA render node). Would force CPU readback + upload of every preview frame, or new wgpu-native/Blood UI DMA-BUF/EGL sync and adapter-selection work on the Intel+NVIDIA hybrid. This alone blocks replacing GTK for the live preview |
| Memory / footprint | `pkg/ui/README.md`: official wgpu-native v29 builds reserve "128 MiB on the device and 64 MiB visible to the CPU, however small the window"; can be reduced to 8/4 MiB blocks only by patching wgpu-native source and rebuilding. Blood app runtime/binary size unknown (not measured; toolchain not installed) | Risk against Camerino's 100 MB idle PSS (~70 MB current) and 10 MB binary budget; must measure a real `pkg/ui` app on this machine |
| Marketing vs source | README says "keyboard and screen reader support" and "native UI library"; Linux source/README says no screen reader and no Wayland IME, and Linux desktop integration is `Unsupported`. The UI is GPU-drawn with external platform shells, not native GTK/Win32 controls on Linux | Treat "native UI" claim as platform-shell + own renderer; verify each platform feature in source/docs before relying on it |
| Web SPA | Camerino's web control panel is a static Svelte 5 + TS + Vite build (`web/dist`: 64 KB JS, 6 KB CSS, 424 B HTML) embedded in `camerino-host` via `include_bytes!` and served by `tiny_http`; no rendering in the UI library | Stays as-is in any rewrite; Blood `pkg/http` + `pkg/image` JPEG can serve it and stream MJPEG, provided asset embedding is solved and streaming matches Camerino's multipart protocol |

## Camerino's scope and constraints

Verified from the repository on 2026-12-30; line counts are `wc -l` over checked-in
sources (Rust count excludes tests? no, includes all `.rs`; C count includes `.c`/`.h`).

| Crate | Rust LOC | Role / key dependencies and C shims |
|---|---:|---|
| `camerino-gui` | 12,234 | GTK4 0.11 (v4_24), libadwaita 0.9 (v1_10), gio/glib 0.22; programmatic `adw::ApplicationWindow`, `HeaderBar`, `ToastOverlay`, `ToolbarView`, `AlertDialog`; preview DMA-BUF presentation; ~182 matches for `connect_`/`closure_local`/`glib::clone` |
| `camerino-engine` | 9,723 | Scene graph, transitions, media/stinger, output sessions, tick scheduling; tokio `sync`, serde_json, libc; uses all platform crates; 48 tests |
| `camerino-model` | 8,035 | Pure domain: profiles/config schema (enums, nested structs, floats, vectors), normalization, bounds, snapping, undo/redo, `SecretStore` port; serde + toml + log; 97 tests; no FFI/build script |
| `camerino-output` | 7,173 | In-process NVENC/x264 (`video_encoder_shim.c`, 1,017 lines; ffnvcodec, libnvidia-encode, libcuda, libx264), fdk-aac (`#[link]`), fragmented MP4, FLV, own RTMP(S) client, GIO TLS; gio/glib |
| `camerino-host` | 5,993 | App state, IPC, tray (`ksni` 0.3.9), keyring (`secret-service` 5.2 with zbus/tokio crypto), web server (`tiny_http`, `jpeg-encoder`, JSON), metrics (NVML via `dlopen`), notifications; serde/serde_json |
| `camerino-audio` | 1,500 | Pulse capture/monitor (`pulse.c`, 227 lines; libpulse-simple/libpulse), mixer, filters, RNNoise (`-lrnnoise`) |
| `camerino-render` | 1,429 | OpenGL/EGL compositor; C shims `gl_compositor.c` (2,053) and `render_util.c` (219) over egl, glesv2, gbm, cairo, pangocairo, gdk-pixbuf, glib; direct Rust `extern "C"` |
| `camerino-capture` | 946 | xdg-desktop-portal ScreenCast via `ashpd` 0.14 + tokio; C shims `pw_capture.c` (527; libpipewire-0.3/libspa-0.2) and `v4l2_camera.c` (415; V4L2 ioctls) |
| `camerino-vision` | 544 | ONNX Runtime `dlopen` via `vision_shim.c` (259), embedded MediaPipe model (450 KB via `include_bytes!`), MODNet download (`curl`) + SHA-256 (`sha2`) |
| `camerino-web` | 533 | WPE WebKit 2.54 platform shim `wpe_platform.c` (1,029; wpe-webkit-2.0, wpe-platform-2.0, egl); callbacks for frames/cursor/dialogs/auth/file chooser |
| `camerino-app` | 1,054 | CLI parsing, single-instance dispatch, logger install, GTK/GLib/libadwaita wiring |
| `camerino-log` | 703 | `log::Log` file sink, size rotation, `CAMERINO_LOG` filters, UTC formatting, redaction |
| `camerino-contracts` | 324 | `VideoFrame`/`FramePool`, `GlAccess`, `Clock`/`SystemClock`/`ManualClock`, `CaptureBackend`/`OutputBackend` traits; no FFI |
| `camerino-testkit` | 567 | `FakeCaptureBackend`, `FakeOutputBackend`, `ManualClock` dev doubles |
| **Total** | **50,758 Rust + 6,182 C/H = 56,940** | 282 `#[test]` attributes (34 files have `#[cfg(test)]` modules; 3 integration test files); 186 package entries in `Cargo.lock` (including duplicate versions); release binary ~9.2 MiB / 9.61 MB |

**Invariants and budgets** (from `README.md`, `docs/ARCHITECTURE.md`, ADRs):

- Single machine/platform: CachyOS, niri/Wayland, PipeWire, Intel UHD + NVIDIA GTX 1650
  (`docs/adr/0001`); no X11/other-OS support.
- Rust + GTK4/libadwaita; own OpenGL ES 2.0/EGL compositor on the NVIDIA render node
  (`docs/adr/0002`, `0004`); no libav/OBS code.
- Single process; single instance over `$XDG_RUNTIME_DIR/camerino.sock`; close hides
  to background; StatusNotifierItem tray with DBusMenu; headless tray default
  (`docs/adr/0005`, `0012`).
- Self-contained TOML profiles under `~/.config/camerino/profiles/<name>.toml` (`0600`);
  Stream Keys in Secret Service keyring (`docs/adr/0008`); refuse profile switch while an
  Output is active.
- Output encoding/muxing/RTMP(S) in-process; no output path spawns `ffmpeg`; system
  `ffmpeg`/`ffprobe` only for Media/Stinger decoding, probes and tests (`docs/adr/0020`–
  `0024`).
- Browser sources via WPE WebKit 2.54 with app-owned WPE Platform (`docs/adr/0006`); preview
  via EGL DMA-BUF ring → `GdkDmabufTexture`/GSK with `glReadPixels` fallback (`docs/adr/0013`,
  `0026`, `0042`).
- Web control panel: single-process HTTP server, embedded Svelte SPA, JSON REST polling,
  MJPEG preview with per-viewer limits (`docs/adr/0044`).
- Background removal: MediaPipe Selfie Segmentation embedded, optional MODNet downloaded
  with SHA-256 verification, ONNX Runtime loaded dynamically (`docs/adr/0043`, `0045`).
- Footprint budgets: release binary ≤ 10 MB (current ~9.2 MiB), idle GUI RAM ≤ 100 MB
  without Browser/Media (current ~70 MB PSS), 1080p60 NVENC recording ≤ 15 % total CPU
  (current ~7 % on the 12-thread i5-11400H). Binary currently includes the ~450 KB
  embedded model and ~76 KB SPA.
- Testing seams: pure model tests without GTK/GL; engine tests with test doubles and
  injectable clock; platform integration tests; hardware-independent binary scenarios;
  vision tests load system ONNX Runtime and synthetic frames.

## Feasibility verdicts

### Verified facts vs assessment

**Verified facts** are the source/docs/release/local-inspection statements above. The
following verdicts distinguish what the language can *express* from whether the
*ecosystem/libraries exist today*.

### 1. Full rewrite of Camerino in idiomatic Blood

**Verdict: not feasible today.** The language is not the blocker in principle; the
blocker set is ecosystem, desktop/UI maturity, toolchain stability and unmeasured
footprint.

What blocks it today (ordered by severity):

1. **No GTK4/libadwaita or equivalent Linux desktop integration in Blood.** Camerino's
   12,234-line GUI depends on GTK4/libadwaita/libadwaita controls, Wayland IME,
   accessibility, native file dialogs, toasts/alerts, clipboard, and GTK's GSK/DMA-BUF
   preview path. Blood has no GTK bindings and no C-header importer; a hand-written GTK
   C shim/binding is a large project. Blood's `pkg/ui` is a different toolkit whose Linux
   backend lacks IME, screen-reader/AT-SPI, portal dialogs/notifications/credentials,
   tray and — critically — external-texture/DMA-BUF/EGL interop; replacing GTK today
   means losing those features and replacing zero-copy preview with CPU readback/upload.
2. **No Linux system bindings/packages for core capture, audio, browser and encoders.**
   PipeWire, xdg-desktop-portal/ashpd, V4L2, EGL/GLES/GBM, WPE WebKit 2.54, NVENC/CUDA,
   x264, fdk-aac, RNNoise, ONNX Runtime, Secret Service, StatusNotifierItem/DBusMenu —
   none are provided by `std` or `pkg`. The existing ~6,200-line C shim layer means the
   hard C work is partly isolated and can be compiled via Blood `c_sources`, but the
   integration code (portal negotiation, callbacks, threading, keyring/tray D-Bus) and
   the Rust-only crates (`ashpd`, `ksni`, `secret-service`, `gio` TLS, `serde`/`toml`,
   `tiny_http`) must be reimplemented or wrapped.
3. **Pre-alpha language/toolchain/project risk.** `v0.0.28`, 10 releases in 9 days, no
   backward compatibility before 1.0, large breaking API deltas per release, ownership
   checker known gaps, crypto/TLS unaudited, closed PR model, one main author, partial
   LSP/no formatter command/limited debugger, no central package ecosystem. A long-lived desktop
   app would need to pin toolchains and repeatedly migrate; the C ABI export/runtime is
   also pre-1.0.
4. **Standard-library/business-service gaps.** No D-Bus/Secret Service/tray packages;
   typed TOML struct serialization is limited; compile-time file embedding for the SPA
   and embedded model is unverified/undocumented; RTMPS TLS requires the unaudited pure
   Blood stack or statically linked AWS-LC via `allow_ffi` (TLS 1.3 only, binary-size
   impact unknown); no async/D-Bus ecosystem equivalent to `tokio`/`zbus`; no RTMP/FLV/
   MP4/AAC implementation in Blood packages.
5. **Footprint and real-time budget unverified.** Current binary has ~0.8 MB headroom
   under 10 MB; adding Blood runtime/std (and possibly AWS-LC static archives) while
   keeping C shims and embedded assets could exceed it. Idle GUI PSS is ~70 MB against a
   100 MB budget; a Blood `ui` app adds wgpu-native/Vulkan and at least the UI toolkit's
   own memory (official wgpu-native reserves 128 MiB device + 64 MiB CPU-visible GPU
   memory by default; PSS/VRAM effect unmeasured). Real-time 60 fps capture/compositing/
   encoding and C callbacks across threads are untested in Blood.
6. **Scale.** ~51k Rust lines + 6.2k C lines + 282 tests + 12k GTK UI lines; a full
   rewrite is a multi-month reimplementation with high regression risk on a single-machine
   application that already meets all three budgets and has extensive hardware integration
   tests.

What *can* be expressed in Blood (language capability, not ecosystem): ownership/no GC,
linear resources, typed effects/services/capabilities, structured concurrency,
errors/defer, generics/traits, C ABI/C shims/callbacks/variadics, `@repr(C)`, `abi.C`
headers, `staticlib`/`cdylib` export, service-oriented testing, property tests and model
checking. For pure model/state-machine logic, Blood is a plausible fit once stable.

### 2. Partial and hybrid options

| Option | Feasibility today | Pros | Cons / blockers |
|---|---|---|---|
| **A. Port pure logic to a Blood library called from Rust** (e.g., snapping, undo/redo, transitions, reconnect/ABR state machines, profile validation) | **Feasible prototype; low/medium risk** | No GTK/PipeWire/frame-path changes; Blood services/`provide` + deterministic tests + `verify` model checker fit Camerino's test seams; `--emit cdylib`/`staticlib` + `--emit-header` gives a C ABI; small surface to migrate | Blood pre-alpha ABI/churn; Cargo cannot build Blood — needs build script/Makefile/CI step; dual runtime (`blood_thread_enter/leave`, trap code checks) and error/ownership boundary; TOML/JSON crossing must be designed; binary growth unmeasured; `std.crypto`/TLS not needed here |
| **B. New Blood component/CLI helper** (not linked into Camerino) | Feasible as a standalone experiment, **not aligned** with Camerino's single-process/single-instance/tray design | Isolated failure domain; can use Blood `pkg/http`/`ui` freely | A sidecar adds a process and IPC, breaks single-instance/socket/tray/single-process invariant; extra RAM; doesn't advance Camerino rewrite unless used as a research spike |
| **C. Rewrite a slice of the engine/host in Blood while keeping Rust/GTK and C shims** | **High risk; not recommended now** | Reuses C shims, removes some Rust crates; typed effects/services help boundaries; LLVM native code, no GC | Engine touches GL/EGL, PipeWire/WPE callbacks, DMA-BUF frame pools, real-time threads, tokio/ashpd, 9.7k+7.2k+ lines; callback/thread rules, no `dyn` trait objects, no async; must preserve binary/PSS/CPU budgets; porting only a slice adds dual-runtime FFI complexity in the hottest path |
| **D. Reuse existing Rust crates from Blood** | **Not directly possible**; only via C ABI wrapper/staticlib/cdylib or sidecar | Could keep `serde`/`toml`/`gtk4`/`ashpd`/`ksni` in Rust behind C ABI | No Cargo integration; Rust wrapper for complex Rust types is huge; `ld_flags` restrictions for local libs; Rust `staticlib` pulls Rust runtime; unwind/panic vs Blood trap boundaries; linking staticlib into Blood unverified; sidecar violates single-process |
| **E. Replace GTK with Blood `pkg/ui`** | **Not feasible today** | One language; GPU-rendered UI; `ui.kit` controls; headless UI tests; layer-shell/Wayland support | Linux IME/AT-SPI/dialog/notification/credential/clipboard/tray gaps; zero-copy preview absent (CPU upload only); wgpu-native v29 + Vulkan external dependency; adapter selection on Intel+NVIDIA; memory reservation; full UI rewrite; libadwaita look/behavior lost; binary/PSS unknown |
| **F. Keep Svelte SPA as-is** | **Yes** (with verification) | Static assets; Blood `pkg/http` + `pkg/image/jpeg` can serve API and MJPEG | Asset embedding mechanism (`@include_bytes` undocumented) must be solved; multipart MJPEG streaming and cookie/auth/rate-limit logic rewritten in Blood |

### 3. Effort/risk estimate (inference)

- **Full rewrite:** very high effort and risk; blocked today by ecosystem/UI/toolchain
  gaps, not by the language grammar. Even if Blood were stable, porting ~57k lines +
  GTK UI + real-time pipeline + C shims + tests is a multi-month effort; doing it on
  pre-alpha releases would add continuous migration work. Not recommended.
- **Pure-model Blood library + C ABI prototype:** low-to-medium effort (days to a few
  weeks for one module) and low risk to Camerino if kept off the hot path; valuable to
  evaluate compiler/FFI/test ergonomics and measure binary/runtime overhead.
- **Host services (web server/CLI/TOML/log) in Blood:** medium effort; HTTP/JSON/JPEG/
  Unix-socket/process coverage is good in `pkg/http`/`std.sys`; D-Bus/keyring/tray and
  typed TOML are the hard parts. A standalone prototype could prove the web control
  panel/MJPEG path without touching GTK.
- **Engine/capture/encoders in Blood:** very high effort/risk (real-time, C callbacks,
  threading, fairness/latency, GL/EGL/DMA-BUF, WPE/ONNX dlopen, five C shims, 16k+ lines);
  needs performance and correctness evidence first.
- **UI replacement:** very high effort and currently blocked on missing Linux features
  and zero-copy preview; would also need footprint measurements against the 100 MB PSS
  budget.

**What would have to exist in Blood first (for a serious rewrite):**

1. Stability/1.0-ish compatibility and a clear C ABI/runtime story; tooling parity
   (formatter, LSP completion/navigation, usable debugger) and a real package ecosystem.
2. Linux desktop bindings or maintained C shims for GTK4/libadwaita (or a Blood UI with
   Wayland text-input-v3 IME, AT-SPI accessibility, portal file dialogs/notifications,
   Secret Service/keyring, StatusNotifierItem/DBusMenu tray, clipboard files/images).
3. GPU interop in `pkg/ui` (or a Camerino-specific Blood shell): EGL/GLES/DMA-BUF import
   with sync fences, explicit Vulkan adapter selection on hybrid Intel+NVIDIA, and
   configurable wgpu memory hints; measured PSS/VRAM/binary/CPU on this machine.
4. Linux system bindings or reusable C shims for PipeWire, xdg-desktop-portal ScreenCast,
   WPE WebKit 2.54, V4L2, NVENC/CUDA, x264, fdk-aac, RNNoise, ONNX Runtime, plus a D-Bus
   client and Secret Service/tray package.
5. Typed TOML serialization for nested schemas; documented compile-time asset embedding;
   an audited TLS story (or a clear lightweight C shim path) that fits the 10 MB binary
   budget; measured native binary size/runtime footprint.
6. Proven C callback/threading integration under real-time load (PipeWire, WPE, GL,
   encoder callbacks) and documented Rust↔Blood C ABI linking if hybridizing.

### 4. Recommended prototype sequence (if someone wants to try)

1. **Do not install/modify Camerino first.** On a scratch copy or separate directory,
   ask the user before installing the Blood toolchain (`llms.txt` asks), then build a
   minimal Blood binary and measure: binary size (stripped/release), idle RSS/PSS,
   startup, and `pkg/http` + `std.json` + `pkg/image/jpeg` basic throughput. Also check
   whether a `pkg/ui` window opens under niri with `wgpu-native` v29 built/installed and
   measure its PSS/VRAM.
2. **Port one pure module** (for example `camerino-model`'s snapping or history, or
   `camerino-engine`'s transition/reconnect/ABR state machine) to Blood with tests that
   exercise `provide` fakes, property tests and `pkg/verify`. Expose a small C ABI with
   `blood build --emit cdylib --emit-header` and call it from a throwaway Rust test
   harness; check trap handling, ABI pinning (`toolchain: "0.0.28"`), and binary growth.
3. **Prove one C-shim boundary**: compile an existing Camerino C shim (for example
   `v4l2_camera.c` or `vision_shim.c`) through Blood's `c_sources` + `Ffi.Link`, declare
   its functions as an `extern service`, exercise callbacks and threading, and confirm
   link flags/dependencies (no pkg-config; manual includes/libs).
4. **Only if those pass**, prototype a small Blood control/HTTP component (serve the
   existing SPA + JSON + MJPEG from a test snapshot) and measure CPU/RAM; leave the GTK
   UI and engine alone. Re-evaluate a rewrite only after Blood leaves pre-alpha and the
   Linux desktop/UI/D-Bus gaps above are filled and measured.

## Open questions / verification needed

- **Blood native binary size, startup and idle PSS/RSS** for a `std` app and a `pkg/ui`
  app on this CachyOS machine, including C shims and (if used) static AWS-LC archives.
  Not measured: Blood was not installed, per `llms.txt`.
- **Does `@include_bytes` exist as a supported user feature?** It appears only in two
  compiler comments (`compiler/eval/interp_const.blood`, `compiler/eval/audit_soundness_core_tests.blood`),
  not in docs/guides; Camerino embeds the web SPA and MediaPipe model. Verify the
  supported way to embed binary assets in a single executable.
- **Blood↔Rust C ABI linking on this machine:** Does a Blood `v0.0.28` `staticlib`/`cdylib`
  (with `--emit-header`, runtime hooks, trap code) link and run cleanly inside a Cargo
  Rust binary? Can Blood link a Rust `staticlib` through `libs`/`lib_dirs` (given
  `ld_flags` restrictions)? What are the allocator/panic/trap/thread-enter rules and
  binary-size overhead?
- **GTK4/libadwaita via C shim:** How large would a GTK C shim have to be for Camerino's
  programmatic UI (signals, `adw::ApplicationWindow`, `HeaderBar`, `ToastOverlay`,
  `ToolbarView`, `AlertDialog`, GtkBuilder/expressions)? No existing binding; unestimated.
- **`pkg/ui` on this exact niri + Intel UHD + NVIDIA GTX 1650 machine:** Which Vulkan
  adapter does it select; does wgpu-native v29 work with the installed NVIDIA/Mesa
  drivers? What is idle PSS/VRAM with default and patched memory hints? Do Wayland
  fractional scaling, IME, xkbcommon input and layer-shell work under niri?
- **Does `pkg/ui` Linux really lack IME and AT-SPI?** Source/README say yes
  (`UI_LINUX_HAS_TEXT_INPUT=0`, `UI_LINUX_A11Y_ENABLED=0`); verify whether any external
  protocol/branch provides them (optional text-input-v3 headers are absent from the
  repo).
- **C callback/threading correctness in Blood:** How do `@c_fn` callbacks behave when
  called from PipeWire/Pulse/WPE/RTX/CUDA/ONNX threads while the main thread holds Blood
  services? What is allowed in a callback (no `std.os`, `std.hot` boxes, `std.sys` I/O
  restrictions)? Needs a real-time prototype.
- **TLS for RTMPS:** Is `tls.awslc` (TLS 1.3 only, static AWS-LC archive, `allow_ffi`)
  acceptable for Camerino's RTMPS servers and binary-size budget, or is a GIO/OpenSSL C
  shim better? Does the pure-Blood `pkg/tls` (unaudited, no resumption) interoperate with
  typical RTMPS endpoints? How are system CA roots trusted?
- **Typed TOML schema mapping:** How much code is needed in Blood to round-trip
  Camerino's `Profile`/`GlobalConfig` enums/floats/vectors/nested tables with
  `pkg/toml` + `pkg/config` (or a new derive)? Are error messages/validation compatible?
- **D-Bus, portal, keyring and tray:** Is a libdbus/GDBus C shim sufficient for
  xdg-desktop-portal ScreenCast, Secret Service and StatusNotifierItem/DBusMenu? Does
  `std.sys.Unix` fd passing/SCM_RIGHTS exist or need C? (Search found no general D-Bus
  package.)
- **Blood project longevity/roadmap:** no published 1.0 timeline or roadmap document was
  found; issue triage auto-closes older issues; no outside PRs. Assess risk if depending
  on it long-term.
- **Marketing claims:** "stupidly fast", "25–27 % smaller than Rust" (WebAssembly
  benchmark only), "native UI library", and "keyboard and screen reader support" are not
  verified for native Linux apps; only the WASM benchmark README was inspected and the
  Linux screen-reader/IME limits contradict the broad phrasing. Independent benchmarks and
  `pkg/ui` feature tests are needed.

## Sources

All Blood repository files were read from the `dev` branch at commit
`b636d01e51a1faaa2ab3efbf9a56324802f27ec7` (2026-12-31T00:15:54Z), cloned to
`/tmp/opencode/blood-src` on 2026-12-30; the latest release metadata is `v0.0.28`
(2026-12-30). Blood was not installed or executed.

**Blood primary sources**

- https://blood-lang.org/ — site home and metadata (fetched 2026-12-30).
- https://blood-lang.org/llms.txt — fetched 2026-12-30; early pre-alpha warning,
  examples on `0.0.19`, crypto/TLS unaudited, install instructions.
- https://github.com/anomalyco/blood — repository, default branch `dev`, commit
  `b636d01e51a1faaa2ab3efbf9a56324802f27ec7`.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/README.md
  — feature/status/platform/build/UI/crypto/license statements.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/LICENSE
  — MIT, Copyright (c) 2026 Anomaly.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/CONTRIBUTING.md
  and `.github/SECURITY.md` — no outside PRs, pre-alpha/ownership gaps, unaudited
  crypto/TLS, runtime contracts, `allow_ffi` trust.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/skills/blood/SKILL.md
  (and `skills/blood/references/*.md`) — language rules, std signatures, CLI, ownership,
  crypto/TLS guidance.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/ffi.md
  — extern services, C ABI, callbacks, variadics, `@repr(C)`, `abi.C`, `Ffi.Link`,
  `Ffi.archives`, `--emit`, WebAssembly FFI, dlopen/`@indirect`.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/guide/ownership.md,
  `effects.md`, `concurrency.md`, `language.md`, `packages.md`, `ui.md`, `testing.md`
  — language/effects/concurrency/packages/UI/testing references.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/docs/targets.md,
  `docs/compiler-workflow.md`, `docs/releasing.md`, `docs/blood-defaults.md`
  — targets, toolchain/cache/debug/build options, release process, trust boundaries.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/skills/blood/references/language.md
  — no trait objects, closure restrictions, derives, ownership details.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/pkg/ui/README.md,
  `pkg/ui/package.blood`, `pkg/ui/linux/AGENTS.md`, `pkg/ui/linux/ui_linux.h`,
  `pkg/ui/linux/shell_linux.c`, `pkg/ui/linux/wgpu_linux.c`, `pkg/ui/desktop/README.md`,
  `pkg/ui/desktop/desktop_stub.c` — UI toolkit, Linux limits, wgpu/Vulkan/wgpu-native,
  external texture stubs, desktop Linux `Unsupported`.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/pkg/tls/README.md,
  `pkg/tls/awslc/package.blood`, `pkg/tls/awslc/README.md`, `pkg/crypto/awslc/package.blood`,
  `pkg/http/README.md`, `pkg/toml/README.md`, `pkg/config/README.md`, `pkg/log/README.md`,
  `pkg/image/README.md`, `pkg/abi/README.md`, `pkg/gpu/README.md` — packages and gaps.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/std/sys.blood,
  `std/sys/unix.blood`, `std/sys/net.blood`, `std/sys/host/dirs.blood`, `std/os.blood`,
  `std/os/unix.blood`, `std/ffi/cfn.blood`, `std/sys/fs.blood`, `std/crypto/sha256.blood`
  — stdlib services, FFI types, XDG helpers, file modes.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/editors/README.md
  and `editors/textmate/README.md` — LSP/debugger/editor support limits.
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/releases/v0.0.28.md,
  `releases/v0.0.27.md`, `releases/v0.0.26.md` — release notes, breaking changes,
  package catalog count, AWS-LC replacement.
- https://github.com/anomalyco/blood/releases/tag/v0.0.28 — `v0.0.28` assets
  (`blood-0.0.28-linux-x86_64.tar.gz` 149,681,457 B, `UPGRADE.md`, `api-diff.txt`,
  `SHA256SUMS.txt`); https://github.com/anomalyco/blood/releases/download/v0.0.28/UPGRADE.md
  (8,097 B) and https://github.com/anomalyco/blood/releases/download/v0.0.27/UPGRADE.md
  (40,615 B).
- https://api.github.com/repos/anomalyco/blood and
  https://api.github.com/repos/anomalyco/blood/releases?per_page=100 — repository
  metadata, creation date, stars/forks/issues, 10 releases `v0.0.19`–`v0.0.28` with
  dates/asset sizes (queried 2026-12-30).
- https://github.com/anomalyco/blood/blob/b636d01e51a1faaa2ab3efbf9a56324802f27ec7/tools/install/install.sh
  — installer behavior, SHA-256 verification, supported hosts.

**Camerino repository sources**

- `README.md`, `docs/ARCHITECTURE.md`, `Cargo.toml`, `Cargo.lock`, `crates/*/Cargo.toml`,
  `crates/*/build.rs`, `crates/*/src/*.h`, `crates/*/src/*.c`, `docs/CONFIGURATION.md`,
  `docs/WEB.md`, `docs/GUI.md`, `docs/CLI.md`, `docs/research/ui-toolkit-alternatives.md`,
  `docs/research/background-removal-camera.md`.
- `docs/adr/0001-single-platform-niri-wayland-pipewire.md`,
  `0002-rust-gtk4-external-ffmpeg.md`, `0004-own-gpu-compositor-opengl-egl-studio-mode.md`,
  `0005-single-instance-background-process-model.md`, `0006-browser-source-wpe-webkit.md`,
  `0008-stream-keys-in-desktop-keyring.md`, `0012-always-on-tray-icon.md`,
  `0013-dmabuf-preview-presentation.md`, `0020`–`0024` (RTMP/AAC/MP4/NVENC/x264/own
  recording), `0026-graphics-offload-for-preview.md`, `0031`–`0033` (workspace/engine-host-
  GUI contracts and test doubles), `0036-browser-interaction-window.md`,
  `0043-background-removal-without-green-screen.md`, `0044-web-control-interface.md`,
  `0045-modnet-background-removal-model.md`.
- `web/package.json`, `web/src/`, `web/dist/` — Svelte 5 + TS + Vite SPA and committed
  76 KB build; `crates/camerino-host/src/web.rs` `include_bytes!` embedding.
- Local line/test counts from `find`/`wc`/`grep` in `/home/vladi/Projects/camerino` on
  2026-12-30: 50,758 Rust lines, 6,182 C/H lines, 282 `#[test]` attributes, 186
  `Cargo.lock` package entries.

**Local machine verification (2026-12-30)**

- `clang --version` → Clang 23.1.7; `ldd --version` → glibc 2.44; `/proc/cpuinfo` →
  Intel i5-11400H with `avx2`, `avx512f`, `avx512_vnni`; `pkg-config --modversion` →
  gtk4 4.24.2, libadwaita-1 1.10.0, libpipewire-0.3 1.6.12, wpe-webkit-2.0 2.54.6,
  glesv2 3.2, egl 1.5, libonnxruntime 1.32.0, x264 0.165.3222, fdk-aac 3.0.0,
  ffnvcodec 13.1.15.0.1; `ffmpeg` 9.1; Vulkan ICDs present for Intel and NVIDIA.
- `which blood` → not found; `pkg-config --modversion wgpu-native` → not found;
  `/usr/local/lib/libwgpu_native.so` and `/usr/local/include/webgpu/webgpu.h` absent.
