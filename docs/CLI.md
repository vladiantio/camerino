# CLI

```text
camerino                                      Open or show the window (starts the GUI if needed)
camerino service start|stop|status|restart|run
camerino record [start|stop|toggle|pause|resume]
camerino stream [start|stop|toggle]
camerino scene <name|next|prev> [--cut]
camerino profile list|switch <name>
camerino models download modnet [--force]
camerino status [--json]
camerino quit [--force]                       Stop outputs gracefully and exit
camerino --help
```

- Commands that need the engine (`record`, `stream`, `scene`) automatically start a background headless instance if none is running, using the same path as `service start`. `status` and `quit` report when nothing is running without starting it.
- `camerino service start` starts a detached headless instance in the background if none is running (`Camerino service started (pid N)`). Any live instance, GUI or headless, counts as already running (`Camerino service is already running (pid N)`) and is not duplicated. `camerino service run` runs the headless service in the foreground; open the window with `camerino` or `camerino show`.
- `camerino service status` prints `running (pid N)` and exits 0, or `stopped` and exits 1. `camerino service stop [--force]` stops the running instance using the same confirmation rules as `quit` (`--force` skips confirmation); it prints `Camerino service is not running` and exits 0 when nothing is running, or `Camerino service stopped` on success. `camerino service restart [--force]` stops the running instance with those rules and then starts a background headless service (`Camerino service restarted (pid N)`, or `Camerino service started (pid N)` when none was running); a running GUI window closes and the service continues in the background, and `camerino` reopens the window. Running `camerino service` with no subcommand prints help to stderr and exits 2; unknown subcommands also exit 2, while `camerino service --help` exits 0.
- The GUI and CLI share one process over `$XDG_RUNTIME_DIR/camerino.sock`.
- Quitting from the Header Quit button, the Tray Icon Quit item, `on_window_close = "quit"` or `camerino quit` asks for confirmation whenever a Recording (including paused) or Stream (including reconnecting) is active. Without active outputs it exits immediately without a dialog. The dialog names what is running, defaults to Cancel, and its Quit button is destructive; cancelling (Cancel, Esc or closing the dialog) leaves the app, Recording and Stream running, and the CLI prints `Quit cancelled` and exits with status 1. If a streaming confirmation is already open when Quit arrives, it is cancelled (its CLI request gets the cancelled result) and replaced by the Quit confirmation; if a Quit confirmation is already open, it stays open and a second CLI `quit` request fails with `A confirmation dialog is already open`. Confirming stops both Outputs cleanly before exiting, and recording files are finalized.
- When the CLI triggers the Quit confirmation and no Camerino window is available (for example a headless instance without a display), it prompts in the terminal instead: `Recording is in progress. Quit anyway? [y/N] ` (mentioning streaming or both as applicable). The default is No: Enter, `n`, EOF or any answer other than `y`/`yes` prints `Quit cancelled` and exits with status 1 without touching the Outputs; `y`/`yes` re-sends the Quit as confirmed. When stdin is not a terminal (pipes, scripts, keybinds) the CLI cancels with `Quit cancelled` and exit 1; `camerino quit --force` skips the confirmation and stops any active Outputs immediately. For non-CLI Quit paths without an available window, the quit is rejected with an error and Outputs keep running.
- Starting a Stream (`stream start`, or `stream toggle` while idle) asks for confirmation in the Camerino window when `confirm_stream_start = true`; stopping one (`stream stop`, or `stream toggle` while streaming, including while reconnecting) asks for confirmation when `confirm_stream_stop = true`. In both cases the window is presented if the instance is hidden or headless, and the CLI waits for the answer. Confirming prints `Stream started` or `Stream stopped`; cancelling (Cancel, Esc, or closing/hiding the window) prints `Stream start cancelled` or `Stream stop cancelled` and exits with status 1 (for a cancelled stop, the Stream keeps running). While any confirmation dialog is open, another start, stop or `toggle` request fails immediately with `A confirmation dialog is already open`.
- `camerino scene <name|next|prev>` switches Scenes using the selected Transition both in Studio Mode and outside it; `--cut` forces an immediate Cut. `next`/`prev` are relative to the active Preview/Program Scene, or to the destination Scene while a Transition or pending Scene change is in flight. The command responds immediately after starting the Transition or wait. If the target Scene contains shut-down Sources with `wait_until_loaded`, the current Scene stays visible and active while they preload and the command prints `Scene change pending: <name>`; the selected Cut/Transition (or Studio Preview change) applies automatically once they are ready. Requesting a new Scene mid-transition or while pending finishes/supersedes the previous target and starts/waits from there; requesting the in-flight or pending destination again without `--cut` does nothing, requesting the current Scene cancels a pending wait, while `--cut` to an in-flight destination completes the cut immediately. A pending wait can be cancelled by requesting the current Scene; failures cancel the wait and keep the current Scene. `camerino status` prints `Pending:    <name>` when a Scene change is pending, and `--json` includes `pending_scene` and `pending_scene_id` (`null` when none).
- `camerino models download modnet [--force]` downloads the optional MODNet Background Removal model (~25.9 MB) to `~/.local/share/camerino/models/modnet.onnx` (honoring `XDG_DATA_HOME` and `CAMERINO_MODELS_DIR`) without requiring a running Camerino instance. It downloads through the system `curl` to a temporary `.part` file, verifies the pinned SHA-256 and renames atomically, then prints `MODNet model ready at <path>` and exits 0. When a valid file is already present it exits 0 without downloading; `--force` re-downloads and replaces it. A download, hash or filesystem failure prints `Failed to download MODNet model: …` to stderr and exits 1; `camerino models` with no valid subcommand or an unknown model prints help/error and exits 2, while `camerino models --help` exits 0.
- `camerino status --json` includes `pid`, `stream_state` (`idle`, `live` or `reconnecting`) and `stream_bitrate_kbps` (the current adaptive video bitrate, `0` while idle); while a Stream reconnects, `streaming` stays `true` and `stream_elapsed_ms` keeps counting.
- Starting a Recording while a Stream is active prints `Recording started (using stream encoder): <path>` when Stream Encoder Reuse applies. Resuming a paused shared Recording prints `Recording resumed: <path>` for the new segment file and notifies `Recording saved` when pausing finalized the previous file.

## niri keybind examples

Camerino never edits your niri configuration. Add binds you like, for example:

```kdl
binds {
    Mod+Shift+R { spawn-sh "camerino record toggle"; }
    Mod+Shift+P { spawn-sh "camerino record pause"; }
    Mod+Shift+S { spawn-sh "camerino stream toggle"; }
    Mod+Shift+N { spawn-sh "camerino scene next"; }
    Mod+Shift+C { spawn-sh "camerino scene next --cut"; }
}
```
