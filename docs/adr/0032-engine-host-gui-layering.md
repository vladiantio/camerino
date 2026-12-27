# Engine orchestrates platform crates; host and GUI split behind a bridge

Extracting `camerino-engine` showed that wrapping every capture, audio, output and browser backend in traits would add indirection without a second implementation: the engine is the only consumer and there is one machine-specific stack (ADR 0001, ADR 0004). `camerino-engine` therefore depends directly on the platform service crates (`capture`, `audio`, `render`, `output`, `web`) plus `camerino-model` and `camerino-contracts`. Platform crates still never depend on each other.

Extracting the GTK UI exposed a UI ↔ application cycle: `App` stored `gui::Ui` and called `gui::build_ui`, while `gui.rs` accessed `App` fields directly. The application state and host services move to a new `camerino-host` library crate (`App`, session orchestration, IPC, tray, metrics, secrets, notifications, profile wrappers). `camerino-gui` depends on `camerino-host` and owns the concrete `Ui` in its own thread-local state; `camerino-host` depends on the GUI only through the `GuiBridge` trait (build/present/hide/toast/window). The `camerino-app` package becomes the binary composition root: `main.rs` installs `camerino_gui::gui_bridge()` into `App` and runs the event loop. No crate depends on `camerino-app`.

Consequences:

- `camerino-host` and `camerino-gui` are separate crates with a one-way dependency; the UI cycle is gone and headless/CLI paths do not require building UI state.
- Follow-up completed: `camerino-host` no longer depends on GTK/GLib/libadwaita at all. `camerino-gui` owns the `Application`, `MainLoop` and stream-confirmation dialog; `GuiBridge` carries GTK-free operations (`confirm_stream`, `cancel_confirmation`, `confirmation_open`, `quit`, `toast`, `present`, `hide`).
- Boundary rules in `docs/ARCHITECTURE.md` and `scripts/check-boundaries.py` encode this layering. This amends ADR 0031's statement that the engine and UI depend only on contracts.
