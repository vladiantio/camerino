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
real size requests (center expands, Inspector 310 px, bottom dock columns Scenes 220 px and
Sources 260 px with the Audio Mixer taking the remaining width), and the rules between panels
are added for readability. Several real properties shape the drawing: the Inspector is a
vertical ScrolledWindow (only its top is visible at 800 px height); the bottom dock is above
the status bar and its height is user-resizable with a vertical `GtkPaned` handle (initial
~240 px, minimum 140 px); each dock column scrolls vertically on its own; the Audio Mixer
shows one stacked block per channel (header, full-width VU meter and full-width volume slider)
separated by horizontal rules, with the Output meter pinned at the bottom; and the status
bar uses fixed-width slots that do not shift when values change. Bracketed labels such as
`[lock]`, `[eye]`, `[spk]`, `[mute]`, `[mon]`, `[filters]`, `[+]`, `[Dup]`, `[Ren]`, `[x]`,
`[Del]`, `[^]`, `[v]` stand for icon-only buttons.

## Components

- **(1) Header bar** (`AdwHeaderBar`): Record/Stop, Pause/Resume (visible only while recording),
  Stream/Stop Stream on the left; centered `Profile: <name>` title; Undo, Redo, Studio Mode
  toggle, Canvas preview eye toggle, Preferences and Quit on the right.
- **(2) Scenes panel**: first column of the bottom dock; `Scenes` heading with add, duplicate,
  rename, remove, move up and move down buttons, then the scene list.
- **(3) Sources panel**: second column of the bottom dock; `Sources` heading with add-source
  button, remove, move up and move down buttons, then the current scene's Source Placements
  (topmost layer first) with per-row lock and eye buttons, or a Speaker (mute in this scene)
  button for audio-only Sources.
- **(4) Canvas / Preview pane**: editable canvas showing the active scene (title
  `Canvas — <scene>`), or `Preview — <scene>` in Studio Mode.
- **(5) Program pane**: live output (`Program — <scene>`); present only in Studio Mode.
- **(6) Transition bar**: Transition selector and `Duration (ms)` spin button always visible;
  `Stinger…` button only when the selected Transition is `Stinger` or `Random`; `Cut` and
  `Transition` buttons only in Studio Mode.
- **(7) Inspector**: scrolling property sheet for the selected Source Placement (or Source),
  on the right side of the main area above the dock.
- **(8) Audio Mixer**: third column of the bottom dock; heading, vertically scrolling list of
  stacked audio channel blocks separated by horizontal rules, and the Output meter pinned
  below a separator.
- **(9) Status bar**: Output status widgets on the left, process/render metrics on the right.
- **(10) Canvas selection overlay**: eight resize handles and a circular rotate handle above the top edge midpoint on the selected unlocked placement, following its rotation.
- **(11) Bottom dock**: full-width panel above the status bar, separated from the main area by
  a draggable vertical `GtkPaned` handle; contains the Scenes, Sources and Audio Mixer columns
  from left to right with independent vertical scrolling.

## Base Layout — 1280×800, no Studio Mode, idle

```text
┌────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│ [Record] [Stream]                                         Profile: Podcast    [Undo] [Redo] [Studio Mode] [Eye] [Prefs] [Quit] │
├──────────────────────────────────────────────────────────────────┬─────────────────────────────────────────────────────────────┤
│ (4) Canvas - Interview                                           │ (7) Logo                                                    │
│ ┌──────────────────────────────────────────────────────────────┐ │ Used in 2 scenes                                            │
│ │                                                              │ │ [ Logo              ]                                       │
│ │            o───────────────────o───────────────────o         │ │ Visible            [on]                                     │
│ │            │ [Logo]                                │         │ │ Locked           [off]                                      │
│ │            │          (Live camera image)          │         │ │ Opacity                                                     │
│ │            o                                       o         │ │ [======o-------------]                                      │
│ │            │                                       │         │ │ Transform                                                   │
│ │            o───────────────────o───────────────────o         │ │ X        [    40 ]                                          │
│ │                     "Hello, world!"  (Text)                  │ │ Y        [    24 ]                                          │
│ │  [BG] (Solid Color)                                          │ │ Width    [   320 ]                                          │
│ └──────────────────────────────────────────────────────────────┘ │ ... (Inspector scrolls)                                     │
│ Transition [Fade v] Duration (ms) [ 300 ]                        │                                                             │
├──────────────────────────────┬───────────────────────────────┬───────────────────────────────────────────────────────────────┤
│Scenes [+][Dup][Ren][x][^][v] │Sources[+][Del][^][v]          │ Audio Mixer                                                   │
│ ┌───────────────────┐        │ ┌───────────────────────────┐ │ Mic: USB                                 [mute][mon][filters] │
│ │ Intro             │        │ │>Logo   [lock][eye]        │ │ [###################........................................] │
│ │>Interview         │        │ │ Webcam [lock][eye]        │ │ [======================o------------------------------------] │
│ │ BRB               │        │ │ Mic: USB     [spk]        │ │ ───────────────────────────────────────────────────────────── │
│ └───────────────────┘        │ │ Text   [lock][eye]        │ │ System                                   [mute][mon][filters] │
│                              │ │ BG     [lock][eye]        │ │ [#########..................................................] │
│                              │ │                           │ │ [============o----------------------------------------------] │
│                              │ │                           │ │ ───────────────────────────────────────────────────────────── │
│                              │ │                           │ │ Browser                                  [mute][mon][filters] │
│                              │ │                           │ │ [...........................................................] │
│                              │ │                           │ │ [=============o---------------------------------------------] │
│                              │ │                           │ ├───────────────────────────────────────────────────────────────┤
│                              │ │                           │ │ Output                                                        │
│                              │ │                           │ │ [############...............................................] │
├──────────────────────────────┴───────────────────────────────┴───────────────────────────────────────────────────────────────┤
│ Not streaming                                                         FPS —/60.0   GPU 3%   VRAM 420 MB   CPU 3.4%   RAM 70 MB │
└────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

The Inspector is taller than the drawing: the visible portion ends at `Width`; `Height`,
`Bounds`, `Crop`, `Fill`, `Stroke`, `Corners`, `Drop Shadow`, `Shadows` and the type-specific settings (for
the sample Image source, the path and `Choose image…`) continue below the fold. The bottom
dock columns scroll vertically on their own when their content exceeds the dock height.

## Studio Mode Layout — 1280×800, idle

```text
┌────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│ [Record] [Stream]                                         Profile: Podcast   [Undo] [Redo] [Studio Mode*] [Eye] [Prefs] [Quit] │
├──────────────────────────────────────────────────────────────────┬─────────────────────────────────────────────────────────────┤
│ Preview - Interview              Program - Intro                 │ (7) Logo                                                    │
│ ┌───────────────────────────┐  ┌───────────────────────────┐     │ Used in 2 scenes                                            │
│ │                           │  │                           │     │ [ Logo              ]                                       │
│ │  o────────o───────o       │  │         (Live output)     │     │ Visible            [on]                                     │
│ │  │ [Logo]           │     │  │                           │     │ Locked           [off]                                      │
│ │  │  (camera image)  │     │  │      "Hello, world!"      │     │ Opacity                                                     │
│ │  o                  o     │  │                           │     │ [======o-------------]                                      │
│ │                           │  │            [BG]           │     │ Transform                                                   │
│ │      "Hello, world!"      │  │                           │     │ X        [    40 ]                                          │
│ └───────────────────────────┘  └───────────────────────────┘     │ Y        [    24 ]                                          │
│ Transition [Fade v] Duration (ms) [300]            [Cut] [Transition]│ ... (Inspector scrolls)                                  │
├──────────────────────────────┬───────────────────────────────┬───────────────────────────────────────────────────────────────┤
│Scenes [+][Dup][Ren][x][^][v] │Sources[+][Del][^][v]          │ Audio Mixer                                                   │
│ ┌───────────────────┐        │ ┌───────────────────────────┐ │ Mic: USB                                 [mute][mon][filters] │
│ │ Intro             │        │ │>Logo   [lock][eye]        │ │ [###################........................................] │
│ │>Interview         │        │ │ Webcam [lock][eye]        │ │ [======================o------------------------------------] │
│ │ BRB               │        │ │ Mic: USB     [spk]        │ │ ───────────────────────────────────────────────────────────── │
│ └───────────────────┘        │ │ Text   [lock][eye]        │ │ System                                   [mute][mon][filters] │
│                              │ │ BG     [lock][eye]        │ │ [#########..................................................] │
│                              │ │                           │ │ [============o----------------------------------------------] │
│                              │ │                           │ │ ───────────────────────────────────────────────────────────── │
│                              │ │                           │ │ Browser                                  [mute][mon][filters] │
│                              │ │                           │ │ [...........................................................] │
│                              │ │                           │ │ [=============o---------------------------------------------] │
│                              │ │                           │ ├───────────────────────────────────────────────────────────────┤
│                              │ │                           │ │ Output                                                        │
│                              │ │                           │ │ [############...............................................] │
├──────────────────────────────┴───────────────────────────────┴───────────────────────────────────────────────────────────────┤
│ Not streaming                                                         FPS —/60.0   GPU 3%   VRAM 420 MB   CPU 3.4%   RAM 70 MB │
└────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

`*` marks the Studio Mode toggle as active. The two panes are equal-width (homogeneous row):
the left pane is the editable Preview, the right pane is the live Program output. In this
example the Scenes list and Inspector target the destination (Preview) scene `Interview`, while
Program shows `Intro`. The `Cut` and `Transition` buttons appear at the right end of the
transition bar. The bottom dock keeps the same three columns in Studio Mode.

## Compact Layout — 960×620

Camerino is a desktop-only GTK application, so no mobile or tablet breakpoints apply. At the
960×620 minimum window size:

- The Inspector (310 px request) keeps its width and the center column absorbs the loss, with
  each canvas keeping its aspect ratio (snapped preview).
- The bottom dock cannot shrink below 140 px height; the `GtkPaned` handle clamps dragging so
  the main area keeps its minimum and the dock stays usable. Inside the dock, Scenes (220 px)
  and Sources (260 px) keep their widths and each column scrolls vertically; the Audio Mixer
  takes the remaining width.
- The Audio Mixer channel blocks fill the available width and scroll vertically; the Output
  meter stays pinned at the bottom.
- Status-bar widgets keep their fixed reserved widths, so Recording/Streaming toggling does not
  shift the metrics.
- In Studio Mode, each pane has a 300×170 minimum request; with the Inspector this fits within
  the 960 px width now that the Scenes/Sources column no longer sits on the left.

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

- First column of the bottom dock; the scene list fills the column height and scrolls
  vertically when the dock is short or there are many scenes.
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

- Second column of the bottom dock; the placement list fills the column height and scrolls
  vertically on its own.
- The `+` button opens the Add source dialog (see Popovers and Dialogs); remove, up and down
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
  the anchor flips geometrically without mirroring content; `Shift` preserves the starting aspect
  ratio on corners; `Ctrl` inverts snapping (Preferences → Snapping) with temporary alignment
  guides; minimum side 16 px. The selection outline, handles and hit-testing follow a rotated
  placement's frame; the circular rotate handle above the top edge midpoint rotates around the
  center (snapping to 15° with `Shift`), resizing works in local rotated axes with the opposite
  side/corner fixed in the canvas and does not snap, and moving snaps the visual AABB with
  rotated placements as snap targets through their AABB.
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
  `Slide Right`, `Slide Up`, `Slide Down`, `Random`, `Stinger`) and `Duration (ms)` spin button.
- `Stinger…` button is shown only when the selected Transition is `Stinger` or `Random`.
- `Cut` and `Transition` buttons are shown only in Studio Mode and move Preview to Program.
- Setting changes affect only the next Transition. A failed Stinger shows a toast and leaves the
  current Scene unchanged.

### (7) Inspector

- With no selection it shows `Select a source to edit its properties.`
- Top to bottom for a visual Source Placement: Source heading, optional `Used in N scenes`
  caption, Source name entry, `Visible`, `Locked`, optional `Shutdown when not visible` (Media,
  Browser, Camera, Monitor and Window only), optional `Wait until loaded before scene change`
  (shown while shutdown is enabled), `Opacity`, `Transform` (X, Y, Width, Height, `Rotation`),
  `Flip horizontal` and `Flip vertical` toggles (disabled for Solid Color),
  `Bounds` (Mode, 3×3 Alignment, Width, Height, `Crop to bounds`), `Crop (px)` (Left, Top, Right,
  Bottom), `Scaling filter`, `Fill` (Enabled, Color), `Stroke` (Enabled, Color, Width,
  Alignment), `Corners` (Radius), `Drop Shadow` (Enabled, Color, Offset X, Offset Y, Blur), `Shadows` (list plus `Add shadow`), `Video Filters…`, `Backdrop Filters…`, and type-specific settings
  (Image/video path and picker buttons, Media transport and Loop, Browser `Input` selector
  (URL/HTML file/HTML code) with its field and `Choose HTML file…` picker plus page size/CSS/JS/
  transparent background/Mute audio/Apply/Reload/Interact, Monitor/Window pickers, Camera
  selector, summary, `Camera Settings…` and `Background Removal` (Enabled, Model, Edge feather,
  Temporal smoothing, status/error label)).
- Controls for disabled effects are insensitive while keeping their values; confirming a color
  in the picker is one Undo Step, valid hex applies live, invalid hex shows an error without
  changing the value.
- Audio-only Sources (Microphone / Aux, System Audio) show only the name, a `Device` selector
  and device status (or `Device unavailable`); they have no geometry, bounds, opacity, lock,
  fill, stroke, corners, video filters or backdrop filters.
- The Inspector is a vertical ScrolledWindow; the drawn view ends at `Width`, and the remaining
  sections continue by scrolling.

### (8) Audio Mixer

- Third column of the bottom dock, taking the remaining width; channel blocks fill that width
  and scroll vertically above the pinned Output block.
- There is no `Add Channel` menu or `Remove channel` button; every channel belongs to its Source.
  Media, Microphone / Aux and System Audio channels are created and removed with their Source.
  The shared Browser channel is created with the first Browser Source and its block is shown
  only while at least one Browser Source exists; otherwise it stays stored in the Profile,
  hidden, keeping its settings.
- Each channel is a stacked block of three rows: a header with the channel name (and optional
  parenthetical status) on the left and icon-only `Mute`, `Mon` and `Filters` buttons on the
  right; a full-width VU meter row; and a full-width volume slider row. Horizontal separators
  divide consecutive channel blocks, and blocks keep a 20 px right margin for the overlay
  scrollbar. `Mute` (`audio-volume-high-symbolic` / `audio-volume-muted-symbolic`, tooltips
  `Mute` / `Unmute`) and `Mon` (`audio-headphones-symbolic`, tooltips `Enable monitoring` /
  `Disable monitoring`) are toggle buttons with the standard GTK checked highlight; `Filters`
  (`emblem-system-symbolic`, tooltip `Open audio filters`) opens the Audio Filters dialog.
- Audio-only channels absent from the current Program Scene show `(Not in Program)` next to the
  name and the whole block is dimmed (meters silent, controls still editable); an unavailable
  device shows `(Device unavailable)`. When both apply, the single parenthetical reads
  `(Not in Program, Device unavailable)`. A long name ellipsizes while the parenthetical stays
  visible; both expose full-text tooltips.
- The Output block is pinned below a horizontal separator at the bottom of the mixer column and
  stays visible while channels scroll; it has only the `Output` heading and a full-width VU
  meter (no volume slider or Mute button). VU meters refresh at about 10 fps.

### (9) Status bar

- Left, fixed primary slot: `Not streaming` with a gray idle icon while idle and no Recording;
  otherwise the Recording widget (`media-record-symbolic` red, or pause icon while paused) with
  its elapsed timer (`Recording 00:00:00` / `Recording (paused) 00:00:00`).
- Left, beside the primary slot: the Streaming widget appears only while streaming — purple
  `Streaming 00:00:00 · 60000 kbps` or amber `Reconnecting 00:00:00 · 60000 kbps` with its own
  timer and total Stream bitrate (video + audio). Recording and Streaming widgets sit side by
  side when both Outputs are active; the primary slot keeps its width so Streaming never shifts.
- Left, after the Streaming widget: `Waiting for <scene>…` appears while a Scene change is
  pending the loading of shut-down Sources; the target Scene row is highlighted in amber in the
  Scenes list.
- Right: `FPS 59.9/60.0` (measured frames for active Outputs versus configured Canvas FPS;
  `FPS —/60.0` while idle), `GPU 3%` (NVML per-process SM utilization summed for Camerino plus
  all its descendant processes; hidden without a gap when unavailable), `VRAM 420 MB`
  (NVML per-process dedicated GPU memory summed for those same processes; hidden without a gap
  when unavailable, `VRAM —` while pending), `CPU 3.4%` and `RAM 70 MB` (same processes);
  sampled at 1 Hz only while the window is visible.

### (10) Canvas selection overlay

- Eight fixed 8 px square resize handles (four corners, four edge midpoints) and a circular
  ~10 px rotate handle above the top edge midpoint with a short stem, all positioned on the
  rotated frame of the selected unlocked placement, with hover highlight, directional resize
  cursors (nearest of the 8 directions) and a move cursor over the body.
- Handles (including the rotate handle) take priority over placement bodies and other
  placements. A locked placement selected from the Sources list shows only a selection outline,
  no handles. Hidden and locked placements are skipped by canvas hit-testing.

### (11) Bottom dock

- Spans the full window width above the status bar and below the main area (Canvas or
  Preview/Program + transition bar, with the Inspector at the right).
- A draggable vertical `GtkPaned` handle between the main area and the dock resizes its height;
  initial height is about 240 px at the default 800 px window height, minimum 140 px, no
  collapse control. The main area keeps its own minimum height and the window minimum stays
  960×620. The dock height is not persisted across restarts.
- Columns are fixed in order from left to right: Scenes (220 px), Sources (260 px), Audio Mixer
  (expands). There are no draggable splitters between columns; each column scrolls vertically
  independently.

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
- **No NVIDIA metrics**: the GPU and VRAM widgets are hidden without reserving a gap in the status bar.
- **Toasts**: `AdwToastOverlay` displays transient errors/success messages (for example a failed
  Stinger).

## Popovers and Dialogs (not drawn)

- **Add source dialog** (`Sources → +`): modal `Add Source` window, non-resizable and ~360 px
  wide, with an `Add new source` heading listing Monitor, Window, Camera, Image, Text, Solid Color, Media, Browser,
  Microphone / Aux and System Audio, then **Existing sources** to place a profile Source in the
  current Scene (scrolling when long, with `No other sources in this profile` when empty), and
  a **Close** button. Every row shows its source-kind icon; a click adds it to the current Scene
  and closes the dialog, and `Close` or `Esc` dismisses it without changes.
- **Scene name dialogs**: add (`Scene N`), duplicate (`<name> N`), rename; validation errors
  stay inline.
- **Preferences**: preview box/FPS, web interface (enabled, web preview, bind/port, address, token), snapping, encoders, shared output color, Recording,
  Streaming, tray, **Browser** (shared persistent session directory and **Clear browser
  data…** with destructive confirmation), and other profile/global options.
- **Browser interaction window** (`Interact` in the Browser Inspector): independent resizable
  window titled `Interact — <source name>`, no toolbar, live page fitted with neutral
  letterbox bands over a checkerboard backdrop for transparent pages; one window per Browser
  Source, reopened by pressing `Interact` again and closed on Source removal or Profile
  switch.
- **Browser page dialogs**: native modal GTK dialogs for `alert`/`confirm`/`prompt`,
  before-unload confirmation, HTTP authentication (username/password) and `<input
  type="file">` selection.
- **Stinger…**, **Camera Settings…**, **Audio Filters** (per-channel filter list), **Video
  Filters** (`Video Filters — <source name> (<scene name>)`, per-Placement filter list with
  `Add filter`, Enabled, reorder, remove and inline parameters), **Backdrop Filters**
  (`Backdrop Filters — <source name> (<scene name>)`, per-Placement filter list with the same
  controls for Color Correction and Blur), preview
  disabled controls, and confirmation dialogs (Quit with active Outputs, Stream start/stop
  confirmation, Clear browser data).
- **Tray icon** (StatusNotifierItem): Open, Start/Stop Recording, Start/Stop Streaming, Quit —
  outside the main window.

## Data Requirements

State read by the main window:

- `profile_name`: string → header title.
- `studio_mode`, `preview.enabled`: booleans → header toggles and pane layout.
- `scenes[]` (`id`, `name`), active preview/program Scene ids; per-Scene `placements` (stored
  bottom-to-top, listed topmost first) with `visible` and `locked`.
- `sources[]` (`id`, `name`, `kind`) and per-placement properties: `x`, `y`, `w`, `h`,
  `rotation`, `flip_horizontal`, `flip_vertical`, `bounds_mode`, bounds alignment and box size, crop edges,
  `scale_filter`, opacity, fill, stroke, corners, drop shadow, shadows, video filters;
  type-specific fields.
- Transition kind, duration and Stinger settings; undo/redo availability and step tooltips.
- `audio_channels[]` (name, volume, muted, monitor, kind, runtime active-in-Program/device
  status).
- Output runtime state: recording (`paused`, `elapsed`), stream (`reconnecting`, `elapsed`,
  `total_bitrate_kbps`).
- Metrics snapshot: measured/configured FPS, optional GPU percent and VRAM MB, CPU percent, PSS RAM MB.

## Accessibility Notes

- Every icon-only button has a tooltip; the mixer's icon-only buttons also set explicit
  accessible labels (`Mute channel`, `Monitor channel`, `Audio filters`).
  Undo/Redo tooltips name the step they would undo/redo.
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
  `Stroke`, `Corners`, `Drop Shadow`, `Shadows` and type-specific settings sit well below the fold. Collapsible
  groups or tabs would shorten the path to common controls.
- **Transition bar density**: label + dropdown + label + spin + button, plus Cut and Transition
  in Studio Mode, share one horizontal row; at narrower widths the controls compress or clip.
- **Header crowding**: at narrow widths, Record/Stream (plus Pause) and six right-side controls
  leave little room for the centered `Profile: <name>` title.
