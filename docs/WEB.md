# Web Interface

Camerino serves a lightweight control panel and live Program preview over HTTP. It runs inside the same single process as the GUI/headless instance, so changes made from the browser appear immediately in the GUI and active Outputs.

## Configuration

Global settings live in `~/.config/camerino/config.toml` under `[web]`:

```toml
[web]
enabled = true             # serve the web interface at startup
bind = "127.0.0.1"         # literal IPv4 or IPv6 address; "0.0.0.0" exposes all interfaces
port = 8765                # 1-65535
preview_enabled = true     # serve /preview.mjpeg and encode preview frames
preview_fps = 15           # MJPEG preview cadence, 1-60
preview_max_width = 1280   # preview box width, up to 3840
preview_max_height = 720   # preview box height, up to 2160
preview_quality = 80       # JPEG quality, 1-100
max_viewers = 4            # simultaneous MJPEG viewers, 1-16
```

Out-of-range values are clamped; an invalid `bind` falls back to `127.0.0.1`. `enabled`, `bind`, `port` and preview settings apply after restarting Camerino. The default is loopback-only (`http://127.0.0.1:8765/`); set `bind = "0.0.0.0"` (or a specific LAN address) to reach it from other devices.

`preview_enabled` defaults to `true`. When set to `false`, the web preview pipeline is off: the engine does not create the preview target or encode JPEG frames, `/preview.mjpeg` responds `404` with the plain-text body `Preview disabled`, `/api/state` reports `"preview_enabled": false`, and `viewer_count` stays `0`.

If the configured address/port cannot be bound, Camerino keeps running without the web interface, logs the error, shows one notification, and displays the error under **Preferences → Web**. The web interface is available in GUI and headless instances alike and works with the window hidden and with `[preview] enabled = false`.

**Preferences → Web** shows the effective address, the web token with **Copy**, a **Regenerate** button that invalidates existing sessions, and controls for `enabled`, `preview_enabled` (**Enable web preview**), `bind` and `port`. Preview tuning keys (`preview_fps`, `preview_max_width`, `preview_max_height`, `preview_quality`, `max_viewers`) live only in `config.toml`.

## Security

The web interface uses plain HTTP; TLS termination is out of scope and can be provided by a local reverse proxy.

- When `bind` is a loopback address (`127.0.0.0/8` or `::1`), no authentication is required.
- When `bind` is non-loopback, API calls and `/preview.mjpeg` require a session. The token is stored in `~/.config/camerino/web-token` with `0600` permissions and generated automatically when needed; it is compared in constant time.
- `POST /api/login` accepts `{"token":"...","remember":true|false}` as JSON (`remember` defaults to `false`). The login form shows a **Remember this session** checkbox, checked by default, and sends its value. It is not marked `Secure` because the server is HTTP. Five failed attempts per minute per IP return `429`.
  - **Remembered session**: the random session id is persisted in `~/.config/camerino/web-sessions` (`0600`, atomic writes) so it survives Camerino restarts, and the cookie is `HttpOnly; SameSite=Strict; Path=/; Max-Age=34560000` (~400 days). On authenticated use after 30 days without refresh, the session lifetime and cookie are renewed automatically; it stays valid until logout, token regeneration or ~400 days without use, and expired entries are pruned. The file is tied to a fingerprint of the web token, so changing the token externally also discards remembered sessions.
  - **Unchecked**: an in-memory session with a 24 h server lifetime and a browser session cookie (no `Max-Age`, discarded when the browser closes); it is not written to disk and does not survive Camerino restarts.
  - **Logout** removes only the current session (memory and persisted file if remembered) and clears the cookie; **Preferences → Web → Regenerate** changes the token and invalidates all sessions, remembered or not.
- Every mutating POST requires `Content-Type: application/json`, `X-Camerino-Client: web` and, when present, a same-host `Origin`.

The static SPA assets are public; they contain no secrets.

## Page and behavior

The SPA is served in English, is responsive/mobile-first and follows the system light/dark scheme. From top to bottom it shows:

- The live **Program** preview over MJPEG with connection state, Recording status (elapsed, pause/resume, file path), Stream status (idle/live/reconnecting, elapsed, bitrate) and any web server startup error. Its header has an eye toggle to hide/show the preview locally in that browser: hiding replaces the image with a compact **Preview hidden** notice and unmounts `<img>` so no `/preview.mjpeg` connection is opened, keeps the header, toggle and status row, and persists the preference in `localStorage` (read on page load, without live sync between open tabs). When the server disables the preview, the toggle is hidden and a compact **Preview disabled** notice is shown regardless of the browser preference, which is preserved for when the server re-enables it.
- **Outputs**: Start/Stop Streaming, Start/Stop Recording, Pause/Resume.
- **Scenes**: Studio Mode toggle; in Studio Mode the current Preview/Program names plus **Take** and **Cut**; scene rows switch the Preview scene in Studio Mode or run the selected Transition otherwise, and each row has its own **Cut** button.
- **Audio**: mute and volume (0–100 %) per audio channel; volume changes are debounced and persisted.
- **Profile**: select and switch profiles (disabled and explained while Recording or Streaming is active).
- **Show window**, **Quit Camerino** and, when authentication is required, **Logout**.

Confirmations happen in-page: starting/stopping a Stream follows `confirm_stream_start`/`confirm_stream_stop` and **Quit Camerino** always asks for confirmation (mentioning active Recording/Stream consequences when applicable). Confirmed actions are sent directly and never open GTK dialogs or wait on them; a GTK confirmation already open makes the request fail with `A confirmation dialog is already open`. Volume/mute changes use the same live-apply, autosave and Undo behaviour as the GUI mixer; toggling Studio Mode persists in the Profile without an Undo Step like the header toggle; scene and Studio preview/Take/Cut actions are runtime navigation.

## Program preview pipeline

The engine keeps a dedicated GL preview target sized by `[web] preview_max_width/preview_max_height` while preserving the Canvas aspect ratio. It is created only while at least one web viewer is connected and rendered at `preview_fps`; it is independent of the GUI `[preview]` target, window visibility and `preview.enabled`. A single render/JPEG encode per cadence tick is shared by all viewers; when the Program has not changed, the last encoded JPEG is re-sent without re-rendering or re-encoding. The first frame is delivered as soon as it is available, and frames are sent over `/preview.mjpeg` as `multipart/x-mixed-replace; boundary=camerino`.

With `[web] preview_enabled = false`, the engine never creates the target or encodes JPEG frames, `/preview.mjpeg` responds `404` with plain text `Preview disabled`, and no viewer slots are registered.

A viewer that does not accept data for about 2 seconds is disconnected and its slot freed. Requests beyond `max_viewers` receive `503` with a plain-text message; existing viewers continue normally. There is no audio stream in v1.

## HTTP API

State is polled from `GET /api/state` about every 500 ms; mutations are JSON POSTs. The state includes the CLI status fields plus `scenes`, `preview_scene_id`/`program_scene_id`, `pending_scene`/`pending_scene_id` (`null` when no Scene change is waiting), `profiles`, `audio_channels`, `transition_selected`/`transition_active`, confirmation flags, `auth_required`, `preview_enabled`, `web_error`, `viewer_count`/`max_viewers`, a `revision` counter and recent `events` with ids. Each entry in `scenes` also has a `pending` flag for the Scene waiting to load; while a Scene change is pending, `POST /api/scene`, `/api/studio/preview`, `/api/studio/take` and `/api/studio/cut` respond immediately with `Scene change pending: <name>` and the operation applies once the target's wait-enabled shut-down Sources are ready (another Scene request supersedes the wait, requesting the current Scene cancels it, and Take/Cut/Studio Mode changes are rejected while pending).

| Endpoint | Purpose |
|---|---|
| `GET /` and `/assets/{app.js,app.css}` | Embedded Svelte SPA |
| `GET /api/state` | Full state snapshot |
| `GET /preview.mjpeg` | Program MJPEG stream (`404` with `Preview disabled` when disabled) |
| `POST /api/login` | `{"token":"...","remember":false}` → session or 400-day remembered cookie |
| `POST /api/logout` | Clear session cookie |
| `POST /api/record` | `{"action":"start\|stop\|toggle\|pause\|resume"}` |
| `POST /api/stream` | `{"action":"start\|stop\|toggle"}` (confirmed actions) |
| `POST /api/scene` | `{"target":"<name\|id\|next\|prev>","cut":false}` |
| `POST /api/studio-mode` | `{"enabled":true\|false}` |
| `POST /api/studio/preview` | `{"scene":"<name\|id>"}` (Studio Mode only) |
| `POST /api/studio/take` | Take Preview to Program (Studio Mode only) |
| `POST /api/studio/cut` | Cut Preview to Program (Studio Mode only) |
| `POST /api/profile` | `{"name":"<profile>"}` |
| `POST /api/audio/channel` | `{"id":"...","muted":true}` or `{"id":"...","volume":0.0-1.0}` |
| `POST /api/show` | Present the GUI window |
| `POST /api/quit` | `{"confirmed":true}`; without it always returns `Quit confirmation required` |

Action responses use `{"ok":bool,"message":"...","data":...}` with HTTP 200 on success and 400 on action errors; 401/403/429 handle authentication and CSRF, and 503 means the viewer limit was reached.

## Frontend source and build

The SPA lives in `web/` (Svelte 5 + TypeScript + Vite, managed with pnpm) and uses vendored loseta CSS components and ESM behaviors (`web/loseta.json`, `web/src/styles/loseta/`, `web/behaviors/`) plus `@lucide/svelte` icons. `web/dist` is committed and embedded into `camerino-host` with `include_bytes!`, so `cargo build` never needs Node or pnpm. After changing files in `web/src` or `web/behaviors`:

```sh
cd web
pnpm install
pnpm build
pnpm check   # rebuilds in a temp dir and verifies committed web/dist matches
```

Runtime Web dependencies: Node and pnpm are only needed to rebuild the SPA, not to run Camerino.
