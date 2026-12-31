# Camerino

Application for real-time capture, composition, recording and streaming of video and audio.

## Language

**Camerino**:
The recording and streaming application described in this repository.

**Canvas**:
The global composition area, with configurable resolution and frame rate, shared by all scenes and used unchanged as the resolution and frame rate of every Output. Its Width and Height are normalized to encoder-compatible limits (160–7680 × 90–4320, rounded up to a multiple of 4) and its FPS to 1–240.

**Scene**:
An ordered set of Source Placements that is composed as a unit and can appear in Preview or Program. Scenes have unique names within the Profile. Audio-only Sources contribute audio only while their Scene is the active Program Scene.

**Source**:
A reusable element defined in a Profile, shared by every Source Placement that references it. Visual types: Monitor, Window, Camera, Image, Text, Solid Color, Media, Browser. Audio-only types: Microphone / Aux, System Audio.
_Avoid_: Input, audio source (for visual elements)

**Source Placement**:
The appearance of a Source in a Scene, with its own position, size, flip, crop, opacity, visibility, lock, bounds, scaling filter, fill, stroke, corner radius, shadows, video filters, backdrop filters and layer order.
_Avoid_: Scene item, source instance, clone

**Active Source**:
A visual Source that is currently needed for composition: it has a visible, non-zero-opacity Source Placement in the Program Scene or in the Preview Scene while Studio Mode is enabled, appears on either side of an active Transition, or is a Browser Source with an open Browser Interaction Window. Only Active Sources upload frames or trigger Preview/Program/web Preview updates; inactive Sources keep their runtime, capture session, page state, audio and Media video playback running while skipping frame uploads/composition, capture callback work and Browser frame copies. See ADR 0046.

**Shutdown When Not Visible**:
A per-Source Profile boolean (`shutdown_when_not_visible`, default `false`, omitted while `false`) available on Media, Browser, Camera, Monitor and Window Sources. When enabled, the Source is destroyed completely (decoders, WebView, capture and portal session, texture and audio) whenever no visual consumer needs it—visible placement in the Program/Preview Scene when the Preview pane is visible and enabled, active Recording/Stream, connected web Preview viewer, either side of an active Transition, or an open Browser Interaction Window—and recreated when visible again: Media restarts from the beginning while preserving a paused-at-first-frame state, Browser reloads its configured input, Camera recreates capture and controls, and Monitor/Window re-request the portal session with the restore token. See ADR 0047.

**Wait Until Loaded**:
A per-Source Profile boolean (`wait_until_loaded`, default `false`, omitted while `false`) available only while Shutdown When Not Visible is enabled. A Scene change that would show a Source with this option holds the outgoing Scene visible and its audio active while the target Scene's shut-down Sources preload in the background (Media frozen on its first frame with audio silent, Browser muted until load-finished plus first frame, Camera/Monitor/Window until their first captured frame); once all are ready, the selected Transition or Cut, Studio Preview selection, or Take/Cut applies. Requesting another Scene supersedes the wait, requesting the current Scene cancels it, errors cancel the wait and keep the current Scene, and Studio Take/Cut and the Studio Mode toggle are locked while pending. See ADR 0048.

**Scaling Filter**:
The sampling method used when a Source Placement scales its Source into a Scene (Nearest, Area, Bilinear or Bicubic). Outputs use the Canvas resolution directly, so there is no Canvas→Output scaling filter.
_Avoid_: Scale mode

**Flip**:
A per-Source-Placement pair of booleans (`flip_horizontal` and `flip_vertical`, default `false`) that mirrors the Source content horizontally and/or vertically within the visible content rectangle. Toggling an axis leaves crop, Bounds mode and box, Bounds alignment, Crop to Bounds and placement geometry intact; only the content orientation inside the current visible region changes. Flip applies to the final content sampling after Video Filters, Background Removal, crop and Bounds; it leaves Fill, Stroke, Corner Radius, analytic Shadows, Backdrop Filters, Lock, hit-testing, the selection overlay, snapping and the placement rectangle unchanged, while the Drop Shadow follows the flipped content alpha. It applies to every visual Source (Solid Color has no visible effect), belongs to the Placement rather than the Source, and renders identically in Preview, Program, Transitions, Outputs and web Preview. The Inspector exposes **Flip horizontal** and **Flip vertical** in **Transform** (disabled for Solid Color); the **Crop (px)** fields continue to store source-space crop edges.
_Avoid_: mirror source, rotate

**Rotation**:
A per-Source-Placement angle in degrees (`rotation`, default `0.0`, positive clockwise, quantized to 0.01° and normalized to `(-180, 180]` on edit and load) that rotates the Placement rigidly around the center of its Placement Frame (the Bounds box when Bounds is active, otherwise the direct position and size). `x/y/w/h` remain the unrotated local box; Bounds, alignment, Crop and geometry are computed locally and then rotated. Content, Fill, Stroke, Corner Radius, Drop Shadow, the Shadow stack and Backdrop Filters rotate together; Flip mirrors on the local axes, Drop Shadow and Shadow offsets are local vectors that rotate with the Placement, and blur and spread stay isotropic. It applies to every visual Source including Solid Color, belongs to the Placement, and renders identically in Preview, Program, Transitions, Outputs and web Preview. The canvas draws the outline, resize handles, rotate handle and hit-testing on the rotated Frame: dragging the rotate handle above the top edge rotates around the frame center, snaps to 15° increments while holding `Shift`, and is one Undo Step; resizing uses the local rotated axes with the opposite side/corner fixed in the canvas, while body dragging translates in canvas axes. Moving a rotated Placement snaps its visual AABB and rotated Placements act as snap targets through that AABB; resizing a rotated Placement does not snap. The Inspector exposes **Rotation** in **Transform** (`-180` to `180`, two decimals); no CLI command, keyboard shortcut or web placement control changes it.
_Avoid_: angle, tilt

**Lock**:
A Source Placement state that prevents selecting, dragging and resizing it on the Canvas while still allowing it to be selected and edited from the Sources list and Inspector. It does not affect rendering, snapping, visibility or Outputs.
_Avoid_: freeze, pin

**Bounds**:
The optional bounding box of a Source Placement. Its mode controls how the Source is scaled relative to the box (Auto, Stretch, Fit, Cover, Fill Width, Fill Height, Maximum size only); its alignment positions the scaled content inside the box, and Crop to Bounds optionally clips overflow in Cover, Fill Width and Fill Height. Auto disables Bounds and uses the direct position and size instead.

**Placement Frame**:
The rectangle painted by a Source Placement's Fill (where it applies) and Stroke: the Bounds box when Bounds is active, otherwise the direct position and size.

**Fill**:
The optional solid-color backdrop of a Source Placement painted behind its content within the Placement Frame, with its own color and alpha, multiplied by the Placement's Opacity. It does not apply to Solid Color Sources, whose content is its own uniform color; the Inspector hides it there and profiles do not store it for them.

**Stroke**:
The optional solid-color border of a Source Placement painted over its content along the Placement Frame, with its own color and alpha, thickness in canvas pixels and alignment (Inside, Center or Outside), multiplied by the Placement's Opacity.

**Corner Radius**:
The optional rounded-corner radius of a Source Placement, in canvas pixels, clamped to half the shorter side of each painted rectangle. It clips the Source content, Fill and Stroke with circular arcs; the same radius applies to the content's visible rectangle and to the Placement Frame, and `0` disables rounding.
_Avoid_: border radius, rounding

**Shadow**:
An optional analytic effect of a Source Placement that paints a rounded-rectangle shadow based on its silhouette (the Placement Frame when Stroke is enabled or Fill applies and is enabled, otherwise the visible content rectangle), following Corner Radius and multiplied by the Placement's Opacity. Each Shadow has a type (Outer, painted behind Fill and content; Inner, painted over Fill and content but below Stroke), color, offset, blur, spread and enabled state. A Source Placement can stack any number of Shadows in list order, with Outer Shadows and Inner Shadows each painted from bottom to top in that order; disabling one keeps its values. Shadows ignore the Source's alpha channel and render in Preview, Program, Transitions and Outputs without affecting Lock, hit-testing, the selection overlay, snapping or geometry.
_Avoid_: shadow filter, glow

**Drop Shadow**:
An optional effect of a Source Placement, distinct from Shadow, that casts a single alpha-derived shadow from the placed Source content. Its silhouette follows the content's alpha after Video Filters, crop, Bounds and Corner Radius, ignoring Fill, Stroke, Backdrop Filters and Shadows; it is painted behind Backdrop Filters, Fill, content and the Shadow stack, uses an enabled state, color, offset and blur, is multiplied by the Placement's Opacity, hides with the Placement and renders identically in Preview, Program, Transitions and Outputs without affecting Lock, hit-testing, the selection overlay, snapping or geometry.
_Avoid_: content shadow, alpha shadow, shadow filter

**Video Filter**:
A processing stage inside a Source Placement that transforms the Source's content before crop, Bounds, scaling, opacity, Fill, Stroke, Corners and Shadows, at the Source's native texture resolution. Types: Color Correction, Chroma Key and Blur; each filter can be enabled, disabled and reordered in the Placement's ordered chain. Filters are stored per Placement, so duplicating a Scene copies them while adding an existing Source to another Scene starts a new empty chain.
_Avoid_: Effect, source filter, Shadow

**Background Removal**:
A boolean-enabled Camera Source setting with a model (`mediapipe` default or `modnet`), **Edge feather** (`feather`, 0–100) and **Temporal smoothing** (`smoothing`, 0–100) that segments the person in the camera frames and makes the rest transparent without a green screen before the Placement's Video Filters, so Fill, lower Source Placements or the Canvas background show through like Chroma Key. It is shared by every Scene that uses the Camera Source and produces one mask for that Source through ONNX Runtime CPU inference on a background worker: MediaPipe Selfie Segmentation runs the embedded model every frame, while MODNet runs an external SHA-256-verified model (downloaded automatically or with `camerino models download modnet`) at 288×160 and up to 15 Hz per Source. While active, the Camera Source negotiates CPU capture frames; download, inference or model failures leave the Source unmodified and are reported in the Inspector and as an error without changing the Profile.
_Avoid_: Virtual background, background blur, green screen, chroma key, video filter

**Backdrop Filter**:
A processing stage inside a Source Placement that filters the already-composed Canvas behind the Placement (the Canvas background and lower Placements in the same Scene), painted within the Placement Frame clipped by Corner Radius after Outer Shadows and before Fill, content, Inner Shadows and Stroke, multiplied by the Placement's Opacity. Types: Color Correction and Blur (radius in canvas pixels, scaled with Preview); each filter can be enabled, disabled and reordered in the Placement's ordered `backdrop_filters` chain. Backdrop Filters are stored per Placement and do not blend the other Scene or a Transition composite; Preview, Program, Transitions and Outputs render them identically. Duplicating a Scene copies them while adding an existing Source to another Scene starts a new empty chain.
_Avoid_: Background filter, backdrop effect, source filter

**Snapping**:
The canvas editing aid that aligns a dragged or resized Source Placement to the edges and center of the Canvas and to the edges and centers of other visible Source Placements, within a configurable screen-pixel threshold. Controlled by the global `[snapping]` settings and inverted temporarily by holding `Ctrl` during a drag; it does not affect inspector fields.

**Monitor**:
A source that captures a whole display output.

**Window**:
A source that captures a single window.

**Camera**:
A source that captures a camera device. Its optional capture format and modified V4L2 controls are stored in the Source; changing the selected camera clears both.

**Image**:
A source that displays a static image file.

**Text**:
A source that displays editable text.

**Solid Color**:
A source that fills its area with a single color.

**Media**:
A source that plays a prerecorded video file, with play, pause, restart and loop controls. Its audio feeds a Media Audio Channel.
_Avoid_: Video source, clip

**Browser**:
A source that renders a web page from a URL, a local HTML file or inline HTML code, with optional custom CSS and JavaScript. Its audio feeds the shared Browser Audio Channel. All Browser Sources share one persistent web session (cookies, storage and cache) and can be controlled through an interaction window opened from the Inspector.
_Avoid_: Web source, webview

**Browser Interaction Window**:
The non-modal window opened by the Inspector's **Interact** button for a Browser Source. It mirrors the live page and forwards mouse, wheel and keyboard input (including IME text) to the same WPE WebView that renders the Source, so navigation and form input appear immediately in Canvas, Program and Outputs without changing the Profile's configured input (URL, HTML file or HTML code).
_Avoid_: Interact dialog, browser preview

## Web Interface
The optional embedded browser control panel served by Camerino on `[web] bind:port`, offering broadcast control (scenes, Studio Mode, Outputs, profiles, audio mute/volume, Quit) and an MJPEG Program preview. Loopback requires no authentication; non-loopback requires the Web Token. It is distinct from Browser Sources (page content inside a Scene) and from the GUI's Interact window.
_Avoid_: remote editor, web editor, admin panel

**Microphone / Aux**:
An audio-only Source that captures a PipeWire input device (microphone, line or auxiliary input) and feeds an Audio Channel. Its device can be the dynamic Default input or a specific device. It has no Canvas geometry; its Speaker button in a Scene controls whether it sounds in that Scene, and its device, volume, mute, monitoring and filters are shared across Scenes.
_Avoid_: Audio input source (for a Scene placement)

**System Audio**:
An audio-only Source that captures the monitor of a PipeWire output sink and feeds an Audio Channel. Its device can be the dynamic Default output or a specific sink monitor. It has no Canvas geometry; its Speaker button in a Scene controls whether it sounds in that Scene, and its device, volume, mute, monitoring and filters are shared across Scenes.
_Avoid_: Desktop audio, output capture (use System Audio)

**Preview**:
In Studio Mode, the scene being prepared or edited that is not yet on Program.

**Program**:
The composed signal currently being sent to the outputs.

**Studio Mode**:
Editing mode with separate Preview and Program canvases, where changes move from Preview to Program through an explicit Transition.

**Transition**:
Animation applied when Program changes from one scene to another, both in Studio Mode and when changing Scenes directly outside Studio Mode. Types: Cut, Fade, Slide, Random, Stinger. Fade and Slide crossfade Scene audio from Microphone / Aux and System Audio Sources (a Source present in both Scenes stays continuous), Stinger switches it at its transition point, and Cut switches instantly.

**Cut**:
An instantaneous Transition with no animation.

**Fade**:
A Transition that blends the outgoing scene into the incoming one, with configurable duration.

**Slide**:
A Transition that moves the incoming scene in from one of four directions.

**Random**:
A Transition that picks at random among the enabled transitions, without repeating the previous one.

**Stinger**:
Transition played as a video animation with a configurable transition point at which Program switches scenes; its audio is optional.

**Audio Channel**:
An input of the Audio Mixer coming from a Microphone / Aux Source, a System Audio Source, a Media source or Browser audio. Audio-only Sources own one channel each with shared device, volume, mute, monitoring and filters; Media owns its channel and Browser Sources share one global channel that exists while any Browser Source exists.
_Avoid_: Audio source, track (for a mixer input)

**Audio Mixer**:
The part of Camerino that combines audio channels, applies volume, mute and a reorderable chain of audio filters, and produces the mix sent to the outputs. Channels belonging to audio-only Sources are gated by the active Program Scene, crossfaded during Fade and Slide Transitions, still listed when inactive (dimmed and silent) and recorded as silent on their separate recording tracks. Its pinned Output block meters the final mix at unity gain.

**Monitoring**:
Sending a channel's post-filter, post-volume signal to the default audio output for listening.

**Audio Filter**:
A processing stage inside an Audio Channel. Types: Noise Gate, Noise Suppression, Compressor; each can be enabled and reordered.

**Profile**:
A named configuration: Canvas, Scenes, Sources, Audio Channels, filters, Outputs and their settings. A Profile does not contain its Stream Keys. Switching Profiles is only allowed while no Output is active.

**Undo Step**:
A single intentional edit to the active Profile that Undo reverts and Redo reapplies. A continuous gesture (dragging a Source Placement, dragging a slider, typing in a field) or a composite operation (adding a Media source, removing the last Source Placement of a Source, removing, duplicating or renaming a Scene) counts as one Undo Step. Navigation, Take/Cut, Outputs, Profile management, Preferences and Studio Mode are not Undo Steps.
_Avoid_: action, transaction, change

**Undo History**:
The per-Profile, in-memory, linear sequence of Undo Steps available during a Camerino session. Switching Profiles or quitting discards it, and a new Undo Step after an Undo discards the redo branch.

**Tray Icon**:
The system tray entry offered by a running instance, with quick actions and a tooltip reflecting its Output state. By default it stays visible for the whole lifetime of the process, regardless of window visibility or headless mode; when `tray.always` is disabled, hidden GUI instances show it in background mode and headless instances show it when enabled in the global settings.

**Output**:
A destination for the composed signal: a Recording or a Stream. Every Output uses the Canvas resolution and frame rate. In the Audio Mixer, the pinned **Output** block shows the level of the final mix sent to the Outputs.

**Recording**:
Output that stores the composed signal in a local fragmented MP4 file.

**Stream**:
Output that sends the composed signal to a remote server over RTMP(S).

**Output Color**:
The Color Space and Color Range shared by every Output of a Profile, used when converting Canvas frames to YUV and tagging the encoded bitstream. Configured once at the Profile level and shown in Preferences under **Output color**.
_Avoid_: per-Output color settings

**Stream Reconnection**:
The automatic recovery of a Stream after its remote server connection is lost, during which the Stream stays active until stopped.
_Avoid_: auto-reconnect, stream retry

**Adaptive Bitrate**:
The automatic adjustment of a Stream's video bitrate along a ladder derived from its configured ceiling when upload pressure, connection loss or failed reconnect attempts occur, recovering toward the ceiling after a stable period. Each adjustment restarts the Stream encoder and reattaches its sink at a keyframe.
_Avoid_: ABR, dynamic bitrate

**Stream Encoder Reuse**:
A Recording behavior where, while a Stream is active, the Recording reuses the Stream's encoded video and follows its video settings instead of encoding the video again. Adaptive Bitrate adjustments are suspended during reuse unless the Recording is configured to split files on bitrate changes.
_Avoid_: Shared output, double recording

**Automatic Stream Recording**:
A Recording started automatically when a Stream starts, configured per Profile. It stops with an explicit Stream stop, including while paused, unless the Profile is configured to keep recording after the Stream stops; Stream Reconnection does not end it, and a Recording already active when the Stream starts is never adopted.
_Avoid_: auto-record, mirrored recording

**Stream Key**:
Secret credential that authorizes publishing to a Stream's remote server.
_Avoid_: Stream token, broadcast key

**Fragmented MP4**:
The Recording container format: an MP4 written in fragments so it stays playable if recording is interrupted, and remains fragmented after stopping.
_Avoid_: Hybrid MP4
