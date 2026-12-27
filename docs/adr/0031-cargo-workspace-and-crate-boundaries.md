# Cargo workspace with explicit crate boundaries

Camerino starts as a single binary crate with all modules under `src/`. As the codebase grows, `gui.rs`, `engine/mod.rs` and `config.rs` concentrate most of the logic, the UI and the application form a dependency cycle, all C shims compile in one `build.rs`, and no pure logic can be tested without GTK/GL/PipeWire/WPE installed.

The repository becomes a virtual Cargo workspace. The binary package moves to `crates/camerino-app` (still producing the `camerino` binary), and logic is extracted incrementally into crates with one-directional boundaries: a pure domain crate (`camerino-model`), a contracts crate for traits and shared types, platform service crates (render, capture, audio, output, web), an orchestration engine crate, a GUI crate and the app crate as the only composition root. `camerino-model` defines the `SecretStore` port; the desktop keyring adapter stays in the app.

Consequences:

- `cargo test -p camerino-model` runs without system UI or hardware libraries.
- Services never depend on each other laterally; the engine and UI depend on contracts, and wiring happens only in `camerino-app`.
- Each platform crate carries its own C sources and `build.rs` when extracted.
- Optional Cargo features are not introduced; everything compiles for this machine's stack.
- Boundaries are verified by `scripts/check-boundaries.py` and documented in `docs/ARCHITECTURE.md`. Extraction happens crate by crate with a green build and tests after each step.

This preserves ADR 0002's single small binary and ADR 0004's own GPU compositor; it changes only how the source tree is organized.
