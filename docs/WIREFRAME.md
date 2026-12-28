# Main Window Wireframe

## Overview

ASCII wireframe of Camerino's main window at the default desktop size (1280×800; minimum
960×620), depicting the **currently implemented** GTK4/libadwaita UI. Source of truth:
`crates/camerino-gui/src/lib.rs`, `crates/camerino-gui/src/inspector.rs`,
`crates/camerino-gui/src/lists.rs`, and `docs/GUI.md`.

Two drawings are included:

1. Base layout — no Studio Mode (single Canvas pane), Outputs idle.
2. Studio Mode layout — Preview and Program panes, with the Cut and Transition buttons.

The drawings are schematic, not pixel-accurate: panel widths are roughly proportional to the
real size requests (left panel 230 px, Inspector 310 px, center expands), and the vertical
rules between panels are added for readability (the app separates panels with spacing, not
lines). Three real properties shape the drawing: the Inspector is a vertical ScrolledWindow
(only its top is visible at 800 px height), the Audio Mixer scrolls horizontally, and the
status bar uses fixed-width slots that do not shift when values change. Bracketed labels such
as `[lock]`, `[eye]`, `[spk]`, `[+]`, `[Dup]`, `[Ren]`, `[x]`, `[Del]`, `[^]`, `[v]` stand for
icon-only buttons.

## Components

- **(1) Header bar** (`AdwHeaderBar`): Record/Stop, Pause/Resume (visible only while recording),
  Stream/Stop Stream on the left; centered `Profile: <name>` title; Undo, Redo, Studio Mode
  toggle, Canvas preview eye toggle, Preferences and Quit on the right.
- **(2) Scenes panel**: `Scenes` heading with add, duplicate, rename, remove, move up and move
  down buttons, then the scene list.
- **(3) Sources panel**: `Sources` heading with add-source menu, remove, move up and move down
  buttons, then the current scene's Source Placements (topmost layer first) with per-row lock
  and eye buttons, or a Speaker (mute in this scene) button for audio-only Sources.
- **(4) Canvas / Preview pane**: editable canvas showing the active scene (title
  `Canvas — <scene>`), or `Preview — <scene>` in Studio Mode.
- **(5) Program pane**: live output (`Program — <scene>`); present only in Studio Mode.
- **(6) Transition bar**: Transition selector, `Duration (ms)` spin button and `Stinger…`
  button always visible; `Cut` and `Transition` buttons only in Studio Mode.
- **(7) Inspector**: scrolling property sheet for the selected Source Placement (or Source).
- **(8) Audio Mixer**: heading, horizontal strip list of audio channels
  and the Master strip.
- **(9) Status bar**: Output status widgets on the left, process/render metrics on the right.
- **(10) Canvas selection overlay**: eight resize handles on the selected unlocked placement.

## Base Layout — 1280×800, no Studio Mode, idle

```text
┌────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│ [Record] [Stream]                                         Profile: Podcast    [Undo] [Redo] [Studio Mode] [Eye] [Prefs] [Quit] │
├──────────────────────────────┬──────────────────────────────────────────────────────────────────────┬──────────────────────────┤
│Scenes [+][Dup][Ren][x][^][v] │ (4) Canvas - Interview                                               │ (7) Logo                 │
│ ┌───────────────────┐        │ ┌──────────────────────────────────────────────────────────────────┐ │ Used in 2 scenes         │
│ │ Intro             │        │ │                                                                  │ │ [ Logo              ]    │
│ │>Interview         │        │ │            o───────────────────o───────────────────o             │ │ Visible            [on]  │
│ │ BRB               │        │ │            │ [Logo]                                │             │ │ Locked           [off]   │
│ └───────────────────┘        │ │            │                                       │             │ │ Opacity                  │
│                              │ │            │          (Live camera image)          │             │ │ [======o-------------]   │
│ Sources[+][Del][^][v]        │ │            o                                       o             │ │ Transform                │
│ ┌───────────────────┐        │ │            │                                       │             │ │ X        [    40 ]       │
│ │>Logo   [lock][eye]│        │ │            │                                       │             │ │ Y        [    24 ]       │
│ │ Webcam [lock][eye]│        │ │            o───────────────────o───────────────────o             │ │ Width    [   320 ]       │
│ │ Mic: USB     [spk]│        │ │                                                                  │ │ Height   [   180 ]       │
│ │ Text   [lock][eye]│        │ │                     "Hello, world!"  (Text)                      │ │ Bounds                   │
│ │ BG     [lock][eye]│        │ │                                                                  │ │ Mode     [Auto   v]      │
│ └───────────────────┘        │ │  [BG] (Solid Color)                                              │ │ Alignment                │
│                              │ │                                                                  │ │   [ ][ ][ ]              │
│                              │ └──────────────────────────────────────────────────────────────────┘ │   [ ][o][ ]              │
│                              │                                                                      │   [ ][ ][ ]              │
│                              │                                                                      │ Width    [   320 ]       │
│                              │                                                                      │ Height   [   180 ]       │
│                              │                                                                      │ [ ] Crop to bounds       │
│                              │                                                                      │ Crop (px)                │
│                              │                                                                      │ Left     [     0 ]       │
│                              │                                                                      │ Top      [     0 ]       │
│                              │                                                                      │ Right    [     0 ]       │
│                              │                                                                      │ Bottom   [     0 ]       │
│                              │                                                                      │ Scaling filter [Bilinear]│
│                              │                                                                      │ Fill                     │
│                              │ Transition [Fade v] Duration (ms) [ 300 ] [Stinger…]                 │ Enabled          [off]   │
│                              │                                                                      │ Color [#000000] [pick]   │
├────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│ Audio Mixer                                                                                                                     │
│                                                                                                                                │
│ ┌───────────────────────┐ ┌───────────────────────┐ ┌───────────────────────┐ ┌───────────────────────┐                        │
│ │ Mic: USB              │ │ System Audio          │ │ Browser               │ │ Master                │                        │
│ │ VU [#######.........] │ │ VU [####............] │ │ VU [................] │ │ VU [######..........] │                        │
│ │ [=======o---------]   │ │ [=====o-----------]   │ │ [====o------------]   │ │ [======o----------]   │                        │
│ │ [Mute] [Mon] [Filters]│ │ [Mute] [Mon] [Filters]│ │ [Mute] [Mon] [Filters]│ │ [Mute]                │                        │
│ └───────────────────────┘ └───────────────────────┘ └───────────────────────┘ └───────────────────────┘                        │
│                                                                                                                                │
├────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│ Not streaming                                                                       FPS —/60.0   GPU 3%   CPU 3.4%   RAM 70 MB │
└────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

The Inspector is taller than the drawing: the visible portion ends at `Fill → Color`; `Stroke`,
`Corners`, `Shadows` and the type-specific settings (for the sample Image source, the path and
`Choose image…`) continue below the fold.

## Studio Mode Layout — 1280×800, idle

```text
┌────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│ [Record] [Stream]                                         Profile: Podcast   [Undo] [Redo] [Studio Mode*] [Eye] [Prefs] [Quit] │
├──────────────────────────────┬──────────────────────────────────────────────────────────────────────┬──────────────────────────┤
│Scenes [+][Dup][Ren][x][^][v] │  Preview - Interview                Program - Intro                  │ (7) Logo                 │
│ ┌───────────────────┐        │ ┌───────────────────────────────┐  ┌───────────────────────────────┐ │ Used in 2 scenes         │
│ │ Intro             │        │ │                               │  │                               │ │ [ Logo              ]    │
│ │>Interview         │        │ │  o────────────o────────────o  │  │         (Live output)         │ │ Visible            [on]  │
│ │ BRB               │        │ │  │ [Logo]                  │  │  │                               │ │ Locked           [off]   │
│ └───────────────────┘        │ │  │                         │  │  │        "Hello, world!"        │ │ Opacity                  │
│                              │ │  o                         o  │  │                               │ │ [======o-------------]   │
│ Sources[+][Del][^][v]        │ │  │     (camera image)      │  │  │             [BG]              │ │ Transform                │
│ ┌───────────────────┐        │ │  │                         │  │  │                               │ │ X        [    40 ]       │
│ │>Logo   [lock][eye]│        │ │  │                         │  │  │                               │ │ Y        [    24 ]       │
│ │ Webcam [lock][eye]│        │ │  o────────────o────────────o  │  │                               │ │ Width    [   320 ]       │
│ │ Mic: USB     [spk]│        │ │                               │  │                               │ │ Height   [   180 ]       │
│ │ Text   [lock][eye]│        │ │        "Hello, world!"        │  │                               │ │ Bounds                   │
│ │ BG     [lock][eye]│        │ │                               │  │                               │ │ Mode     [Auto   v]      │
│ └───────────────────┘        │ │                               │  │                               │ │ Alignment                │
│                              │ └───────────────────────────────┘  │                               │ │   [ ][ ][ ]              │
│                              │                                    └───────────────────────────────┘ │   [ ][o][ ]              │
│                              │                                                                      │   [ ][ ][ ]              │
│                              │                                                                      │ Width    [   320 ]       │
│                              │                                                                      │ Height   [   180 ]       │
│                              │                                                                      │ [ ] Crop to bounds       │
│                              │                                                                      │ Crop (px)                │
│                              │                                                                      │ Left     [     0 ]       │
│                              │                                                                      │ Top      [     0 ]       │
│                              │                                                                      │ Right    [     0 ]       │
│                              │                                                                      │ Bottom   [     0 ]       │
│                              │                                                                      │ Scaling filter [Bilinear]│
│                              │                                                                      │ Fill                     │
│                              │ Transition [Fade v] Duration (ms) [300] [Stinger…] [Cut] [Transition]│ Enabled          [off]   │
│                              │                                                                      │ Color [#000000] [pick]   │
├────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│ Audio Mixer                                                                                                                     │
│                                                                                                                                │
│ ┌───────────────────────┐ ┌───────────────────────┐ ┌───────────────────────┐ ┌───────────────────────┐                        │
│ │ Mic: USB              │ │ System Audio          │ │ Browser               │ │ Master                │                        │
│ │ VU [#######.........] │ │ VU [####............] │ │ VU [................] │ │ VU [######..........] │                        │
│ │ [=======o---------]   │ │ [=====o-----------]   │ │ [====o------------]   │ │ [======o----------]   │                        │
│ │ [Mute] [Mon] [Filters]│ │ [Mute] [Mon] [Filters]│ │ [Mute] [Mon] [Filters]│ │ [Mute]                │                        │
│ └───────────────────────┘ └───────────────────────┘ └───────────────────────┘ └───────────────────────┘                        │
│                                                                                                                                │
├────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│ Not streaming                                                                       FPS —/60.0   GPU 3%   CPU 3.4%   RAM 70 MB │
└────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

`*` marks the Studio Mode toggle as active. The two panes are equal-width (homogeneous row):
the left pane is the editable Preview, the right pane is the live Program output. In this
example the Scenes list and Inspector target the destination (Preview) scene `Interview`, while
Program shows `Intro`. The `Cut` and `Transition` buttons appear at the right end of the
transition bar.

## Compact Layout — 960×620

Camerino is a desktop-only GTK application, so no mobile or tablet breakpoints apply. At the
960×620 minimum window size:

- The left panel (230 px request) and Inspector (310 px request) keep their widths; the center
  column absorbs the loss and each canvas keeps its aspect ratio (snapped preview).
- The Scenes list is limited to 130–190 px height and the Sources list expands vertically; the
  Inspector scrolls further.
- The Audio Mixer keeps its 150–170 px height and scrolls horizontally; fewer strips are
  visible at once.
- Status-bar widgets keep their fixed reserved widths, so Recording/Streaming toggling does not
  shift the metrics.
- In Studio Mode, each pane has a 300×170 minimum request; together with both side panels this
  needs roughly 1160–1180 px, so Studio Mode effectively raises the minimum window width above
  960 px (see Improvement Notes).

## Interactions

### (1) Header bar

- `Record` toggles Recording and changes to `Stop` with the destructive-action style while
  active; `Pause` (between Record and Stream) swaps to a play icon while paused; `Stream`
  changes to `Stop Stream` with the destructive-action style while streaming.
- The centered title always reads `Profile: <name>` for the active profile.
- On the right, in visual order: Undo, Redo, Studio Mode, eye toggle, Preferences, Quit. Undo
  and Redo are insensitive when the corresponding stack is empty and their tooltips name the
  step. `Ctrl+Z` (Undo) and `Ctrl+Shift+Z` / `Ctrl+Y` (Redo) act on the Profile history in the
  main window even while a text field is focused; modal dialogs are unaffected.
- The Studio Mode toggle is disabled while any Transition is in flight and keeps its state until
  the Transition finishes or is cancelled.
- The eye toggle sets the same Canvas preview setting as Preferences.
- All icon-only buttons expose tooltips (Preferences, Quit, Undo/Redo step names).

### (2) Scenes panel

- Add, duplicate, rename and remove buttons open the corresponding text dialogs. **Add scene**
  defaults to the next free `Scene N`; **Duplicate scene** defaults to `<name> N` starting at 2,
  copies placements while sharing Sources, and inserts the copy after the original; **Rename**
  is prefilled with the current name. Names are trimmed, non-empty and unique; validation errors
  stay in the dialog and Cancel makes no change.
- Move up and down swap the selected scene with its neighbor in Profile order (the same order
  used by `scene next`/`prev`); they are no-ops at the ends, are each their own Undo Step, keep
  the moved scene selected and do not change Preview/Program.
- Selecting a scene outside Studio Mode applies the selected Transition live to the single
  Canvas and any active Output (with Transition `Cut`, it cuts instantly; selecting the active
  scene does nothing). In Studio Mode, selection drives the Preview pane; requesting the
  in-flight destination again does nothing, and another request mid-transition starts a new
  Transition after the current one finishes.

### (3) Sources panel

- The `+` button opens the Add source popover (see Popovers and Dialogs); remove, up and down
  act on the selected placement; layers are listed topmost first.
- Visual placement rows end with **lock** then **eye** buttons (each its own Undo Step; clicking
  them does not change the selected row). Audio-only rows have no lock and use a **Speaker**
  button that mutes/unmutes the Source in that scene. Hidden/muted rows use dimmed text.
- Shared Sources show `Used in N scenes` in the Inspector.
- Rows with locked or hidden placements still allow selection from this list.

### (4) Canvas / Preview pane

- Renders at the `[preview]` maximum box (default 480×300), scaled into the pane; title is
  `Canvas — <scene>` outside Studio Mode and `Preview — <scene>` inside it.
- Click selects, drag moves and the eight handles resize the selected unlocked placement; corners
  resize both axes, edge midpoints one, the opposite side/corner stays anchored. Dragging past
  the anchor flips geometrically; `Shift` preserves the starting aspect ratio on corners; `Ctrl`
  inverts snapping (Preferences → Snapping) with temporary alignment guides; minimum side 16 px.
- While Bounds is active, dragging moves the Bounds box and all handles resize it (including its
  position when dragging left/top edges); Transform Width/Height become read-only in the
  Inspector.
- Hidden and locked placements are skipped by hit-testing; locked placements can still be
  selected/edited from the Sources list and Inspector (outline without handles).
- When Canvas preview is disabled (eye toggle or Preferences), the pane shows a dimmed backdrop
  with `Preview disabled` and an `Enable preview` button; editing remains available.
- During a Transition the single Canvas shows the composited Transition without the selection
  overlay and ignores click/drag/resize gestures.

### (5) Program pane

- Shown only in Studio Mode, to the right of Preview, with equal width (`Program — <scene>`).
- Shows the live Program output; not directly editable. The Studio Mode transition composite is
  visible here.

### (6) Transition bar

- Always visible below the panes: `Transition` dropdown (`Cut`, `Fade`, `Slide Left`,
  `Slide Right`, `Slide Up`, `Slide Down`, `Random`, `Stinger`), `Duration (ms)` spin button and
  `Stinger…` button.
- `Cut` and `Transition` buttons are shown only in Studio Mode and move Preview to Program.
- Setting changes affect only the next Transition. A failed Stinger shows a toast and leaves the
  current Scene unchanged.

### (7) Inspector

- With no selection it shows `Select a source to edit its properties.`
- Top to bottom for a visual Source Placement: Source heading, optional `Used in N scenes`
  caption, Source name entry, `Visible`, `Locked`, `Opacity`, `Transform` (X, Y, Width, Height),
  `Bounds` (Mode, 3×3 Alignment, Width, Height, `Crop to bounds`), `Crop (px)` (Left, Top, Right,
  Bottom), `Scaling filter`, `Fill` (Enabled, Color), `Stroke` (Enabled, Color, Width,
  Alignment), `Corners` (Radius), `Shadows` (list plus `Add shadow`), and type-specific settings
  (Image/video path and picker buttons, Media transport and Loop, Browser URL/page size/CSS/JS/
  transparent background/Mute audio/Apply/Reload, Monitor/Window pickers, Camera selector,
  summary and `Camera Settings…`).
- Controls for disabled effects are insensitive while keeping their values; confirming a color
  in the picker is one Undo Step, valid hex applies live, invalid hex shows an error without
  changing the value.
- Audio-only Sources (Microphone / Aux, System Audio) show only the name, a `Device` selector
  and device status (or `Device unavailable`); they have no geometry, bounds, opacity, lock,
  fill, stroke or corners.
- The Inspector is a vertical ScrolledWindow; the drawn view ends at `Fill → Color`, and the
  remaining sections continue by scrolling.

### (8) Audio Mixer

- There is no `Add Channel` menu or `Remove channel` button; every channel belongs to its Source.
  Media, Microphone / Aux and System Audio channels are created and removed with their Source.
  The shared Browser channel is created with the first Browser Source and its strip is shown
  only while at least one Browser Source exists; otherwise it stays stored in the Profile,
  hidden, keeping its settings.
- Each strip (150 px wide): channel name, optional dimmed `Not in Program` caption for audio-only
  channels absent from the Program Scene (meters silent, controls still editable), optional
  `Device unavailable` error, VU meter, volume slider, and `Mute`, `Mon`, `Filters` buttons.
- The Master strip (rightmost) has a VU meter, volume slider and `Mute`. The strip row scrolls
  horizontally; VU meters refresh at about 10 fps.

### (9) Status bar

- Left, fixed primary slot: `Not streaming` with a gray idle icon while idle and no Recording;
  otherwise the Recording widget (`media-record-symbolic` red, or pause icon while paused) with
  its elapsed timer (`Recording 00:00:00` / `Recording (paused) 00:00:00`).
- Left, beside the primary slot: the Streaming widget appears only while streaming — purple
  `Streaming 00:00:00 · 60000 kbps` or amber `Reconnecting 00:00:00 · 60000 kbps` with its own
  timer and total Stream bitrate (video + audio). Recording and Streaming widgets sit side by
  side when both Outputs are active; the primary slot keeps its width so Streaming never shifts.
- Right: `FPS 59.9/60.0` (measured frames for active Outputs versus configured Canvas FPS;
  `FPS —/60.0` while idle), `GPU 3%` (NVML per-process SM utilization summed for Camerino plus
  its `ffmpeg` and WPE WebKit children; hidden without a gap when unavailable), `CPU 3.4%` and
  `RAM 70 MB` (same processes); sampled at 1 Hz only while the window is visible.

### (10) Canvas selection overlay

- Eight fixed 8 px square handles (four corners, four edge midpoints) on the selected unlocked
  placement, with hover highlight, directional resize cursors and a move cursor over the body.
- Handles take priority over placement bodies and other placements. A locked placement selected
  from the Sources list shows only a selection outline, no handles. Hidden and locked
  placements are skipped by canvas hit-testing.

## States (described, not drawn)

- **Recording active**: `Record` becomes `Stop`; the Pause button appears between Record and
  Stream; the status bar's primary slot switches from `Not streaming` to the red Recording
  widget with its timer.
- **Recording paused**: the Pause button and status icon become play icons; status text reads
  `Recording (paused) 00:00:00`.
- **Streaming active**: `Stream` becomes `Stop Stream`; the Streaming widget appears to the right
  of the primary slot. If only Streaming is active, the primary slot is empty but keeps its
  reserved width.
- **Recording + Streaming**: both status widgets appear side by side, each with its own timer.
- **Reconnecting**: Streaming icon becomes amber `network-offline-symbolic` with
  `Reconnecting 00:00:00 · N kbps`.
- **Preview disabled**: both panes (Canvas, or Preview and Program) show the dimmed placeholder
  with `Preview disabled` and `Enable preview`; the header eye toggle reflects the state.
- **Transition in flight**: in Studio Mode the Program pane shows the composite and the Studio
  Mode toggle is disabled until completion; in single-canvas mode the overlay disappears and
  gestures are ignored while Scenes, Sources, Inspector and Transition controls stay enabled and
  target the destination Scene.
- **Empty / selection states**: Inspector hint when no Source is selected; empty Sources list
  for a Scene without placements; inactive Audio Mixer channels dimmed with `Not in Program`;
  unavailable devices shown as `Device unavailable`.
- **No NVIDIA metrics**: the GPU widget is hidden without reserving a gap in the status bar.
- **Toasts**: `AdwToastOverlay` displays transient errors/success messages (for example a failed
  Stinger).

## Popovers and Dialogs (not drawn)

- **Add source popover** (`Sources → +`): Monitor, Window, Camera, Image, Text, Solid Color,
  Media, Browser, Microphone / Aux, System Audio, plus **Existing sources** to place a profile
  Source in the current Scene; entries in more than one Scene show `Used in N scenes`.
- **Scene name dialogs**: add (`Scene N`), duplicate (`<name> N`), rename; validation errors
  stay inline.
- **Preferences**: preview box/FPS, snapping, encoders, shared output color, Recording,
  Streaming, tray, and other profile/global options.
- **Stinger…**, **Camera Settings…**, **Audio Filters** (per-channel filter list), preview
  disabled controls, and confirmation dialogs (Quit with active Outputs, Stream start/stop
  confirmation).
- **Tray icon** (StatusNotifierItem): Open, Start/Stop Recording, Start/Stop Streaming, Quit —
  outside the main window.

## Data Requirements

State read by the main window:

- `profile_name`: string → header title.
- `studio_mode`, `preview.enabled`: booleans → header toggles and pane layout.
- `scenes[]` (`id`, `name`), active preview/program Scene ids; per-Scene `placements` (stored
  bottom-to-top, listed topmost first) with `visible` and `locked`.
- `sources[]` (`id`, `name`, `kind`) and per-placement properties: `x`, `y`, `w`, `h`,
  `bounds_mode`, bounds alignment and box size, crop edges, `scale_filter`, opacity, fill,
  stroke, corners, shadows; type-specific fields.
- Transition kind, duration and Stinger settings; undo/redo availability and step tooltips.
- `audio_channels[]` (name, volume, muted, monitor, kind, runtime active-in-Program/device
  status), `master_volume`, `master_muted`.
- Output runtime state: recording (`paused`, `elapsed`), stream (`reconnecting`, `elapsed`,
  `total_bitrate_kbps`).
- Metrics snapshot: measured/configured FPS, optional GPU percent, CPU percent, PSS RAM MB.

## Accessibility Notes

- Every icon-only button has a tooltip; Undo/Redo tooltips name the step they would undo/redo.
- Status icons are always paired with text (`Not streaming`, `Recording …`, `Streaming …`,
  `Reconnecting …`), and fixed reserved widths/positions prevent neighboring indicators from
  shifting when values or activation state change.
- Keyboard undo/redo works across the main window even when a text field is focused; modal
  dialogs keep their native behavior.
- Hidden or muted rows are marked by dimmed text as well as icon state; the selected row uses
  standard ListBox selection.
- Canvas handles are 8 px screen-space targets with hover highlight and directional resize
  cursors; all other controls are standard GTK widgets with libadwaita focus and contrast.
- Invalid hex color text shows `.field-error` without changing the stored value and restores the
  stored value on focus loss; Enter normalizes valid hex to lowercase `#rrggbb`/`#rrggbbaa`.

## Improvement Notes (not part of the faithful drawing)

These are suggestions only; the drawings above intentionally show the current UI unchanged.

- **Inspector depth**: at 800 px height, the single scrolling column reaches only through `Fill`;
  `Stroke`, `Corners`, `Shadows` and type-specific settings sit well below the fold. Collapsible
  groups or tabs would shorten the path to common controls.
- **Studio Mode at 960×620**: the two panes' 300×170 minimum requests plus the 230 px left panel
  and 310 px Inspector need roughly 1160–1180 px, so Studio Mode effectively raises the minimum
  window width. Collapsible side panels or smaller pane minimums would keep 960×620 usable.
- **Transition bar density**: label + dropdown + label + spin + button, plus Cut and Transition
  in Studio Mode, share one horizontal row; at narrower widths the controls compress or clip.
- **Mixer scrolling**: 150 px strips share one horizontal scroller, so when the row fills
  Master (the last strip) scrolls out of view with the rest; pinning Master or a narrower strip
  could help.
- **Header crowding**: at narrow widths, Record/Stream (plus Pause) and six right-side controls
  leave little room for the centered `Profile: <name>` title.
