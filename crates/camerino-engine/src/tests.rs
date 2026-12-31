use super::*;
use camerino_contracts::clock::ManualClock;
use camerino_contracts::output::OutputBackend;
use camerino_model::config::{
    BackdropFilterConfig, BackgroundRemovalConfig, BoundsMode, ColorRange, ColorSpace, ScaleFilter,
    ShadowConfig, ShadowKind, SourcePlacement, StrokeAlign, TransitionsConfig, VideoFilterConfig,
};
use camerino_model::history::{History, COALESCE_WINDOW};

// GPU tests create independent EGL contexts and DMA-BUF exports; running them
// concurrently on the same render node makes driver operations flaky.
static GL_TEST_LOCK: Mutex<()> = Mutex::new(());

fn gl_test_lock() -> std::sync::MutexGuard<'static, ()> {
    GL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn preview_dims_fits_box_and_caps_to_canvas() {
    let default = PreviewConfig::default();
    assert_eq!(preview_dims(1920, 1080, &default), (480, 270));
    assert_eq!(preview_dims(1280, 720, &default), (480, 270));
    assert_eq!(preview_dims(1440, 1080, &default), (400, 300));
    assert_eq!(preview_dims(640, 360, &default), (480, 270));
    assert_eq!(preview_dims(160, 90, &default), (160, 90));

    let high = PreviewConfig {
        enabled: true,
        max_width: 1920,
        max_height: 1080,
        fps: 30,
    };
    assert_eq!(preview_dims(1920, 1080, &high), (1920, 1080));
    assert_eq!(preview_dims(3840, 2160, &high), (1920, 1080));
    assert_eq!(preview_dims(1080, 1920, &high), (608, 1080));

    let clamped = PreviewConfig {
        enabled: true,
        max_width: 0,
        max_height: 99999,
        fps: 0,
    };
    assert_eq!(preview_dims(1920, 1080, &clamped), (160, 90));
}

#[test]
fn tick_without_outputs_invalidates_program_target_reuse() {
    let _gl_guard = gl_test_lock();
    let Some(mut engine) = transition_test_engine(false) else {
        return;
    };
    engine.program_target_fresh = true;
    engine.tick(Instant::now());
    assert!(!engine.program_target_fresh);
}

#[test]
fn hidden_scene_capture_source_drops_frames_until_it_is_needed() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    profile.scenes[0].name = "Colors".to_string();
    let bg_kind = SourceKind::SolidColor {
        color: "#112233".into(),
    };
    let cam_kind = SourceKind::Camera {
        node_id: 1,
        node_name: "fake-camera".into(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig::default(),
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("cam", "Camera", cam_kind.clone()));
    profile.scenes[0]
        .placements
        .push(SourcePlacement::new("bg", &bg_kind, 160, 90));
    let mut camera_scene = SceneConfig::new("scene-2", "Camera");
    camera_scene
        .placements
        .push(SourcePlacement::new("cam", &cam_kind, 160, 90));
    profile.scenes.push(camera_scene);

    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        Arc::new(ManualClock::new(Instant::now())),
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    assert_eq!(
        engine.active_video_sources(),
        HashSet::from(["bg".to_string()])
    );
    capture.emit_rgba_frame(4, 4, [255, 0, 0, 255]);
    let camera_generation = |engine: &Engine| {
        engine
            .sources
            .get("cam")
            .and_then(|rt| rt.capture.as_ref())
            .map(|cap| cap.latest.lock().unwrap().generation)
            .unwrap_or(0)
    };
    assert_eq!(
        camera_generation(&engine),
        0,
        "frames from a source hidden in an inactive scene must be dropped before upload"
    );
    assert!(!engine.has_pending_frames());

    // Both sides of an active Transition are active so the incoming Camera
    // starts producing frames before the fade finishes.
    engine.select_scene_preview("scene-2").unwrap();
    assert!(engine.transition_active());
    assert_eq!(
        engine.active_video_sources(),
        HashSet::from(["bg".to_string(), "cam".to_string()])
    );
    capture.emit_rgba_frame(4, 4, [0, 255, 0, 255]);
    assert_eq!(camera_generation(&engine), 1);

    engine.cut_to("scene-2");
    assert_eq!(
        engine.active_video_sources(),
        HashSet::from(["cam".to_string()])
    );
    capture.emit_rgba_frame(4, 4, [0, 255, 0, 255]);
    assert_eq!(camera_generation(&engine), 2);
    assert!(engine.has_pending_frames());
    engine.gl.make_current();
    assert!(engine.upload_pending_frames());
    assert!(!engine.has_pending_frames());

    // The Camera appears visibly in the scene, but a hidden placement in the
    // active scene does not keep it active.
    let mut edited = engine.profile.clone();
    edited.scene_mut("scene-2").unwrap().placements[0].visible = false;
    engine.apply_profile(&edited);
    assert!(engine.active_video_sources().is_empty());
    capture.emit_rgba_frame(4, 4, [0, 0, 255, 255]);
    assert_eq!(camera_generation(&engine), 2);
}

#[test]
fn shutdown_when_not_visible_destroys_and_recreates_capture_runtime() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    let bg_kind = SourceKind::SolidColor {
        color: "#112233".into(),
    };
    let cam_kind = SourceKind::Camera {
        node_id: 1,
        node_name: "fake-camera".into(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig::default(),
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    let mut camera = SourceConfig::new("cam", "Camera", cam_kind.clone());
    camera.shutdown_when_not_visible = true;
    profile.sources.push(camera);
    profile.scenes[0]
        .placements
        .push(SourcePlacement::new("bg", &bg_kind, 160, 90));
    let mut camera_scene = SceneConfig::new("scene-2", "Camera");
    camera_scene
        .placements
        .push(SourcePlacement::new("cam", &cam_kind, 160, 90));
    profile.scenes.push(camera_scene);

    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let clock = Arc::new(ManualClock::new(Instant::now()));
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        clock,
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    let cam_running = |engine: &Engine| engine.sources.contains_key("cam");
    // No visual consumer yet: the opt-in Camera is not created at all.
    assert_eq!(capture.starts(), 0);
    assert!(!cam_running(&engine));
    assert_eq!(
        engine.capture_status("cam").as_deref(),
        Some("Off (not visible)")
    );

    // Showing the GUI Preview does not start a Source from an inactive Scene.
    engine.set_preview_active(true);
    assert_eq!(capture.starts(), 0);
    assert!(!cam_running(&engine));

    // Cutting to its Scene creates the runtime and captures frames.
    engine.cut_to("scene-2");
    assert_eq!(capture.starts(), 1);
    assert!(cam_running(&engine));
    capture.emit_rgba_frame(4, 4, [0, 255, 0, 255]);
    assert!(engine.has_pending_frames());
    engine.gl.make_current();
    assert!(engine.upload_pending_frames());
    assert!(!engine.has_pending_frames());

    // Hiding the Preview with no Outputs or web viewers shuts the Source down.
    engine.set_preview_active(false);
    assert_eq!(capture.stops(), 1);
    assert!(!cam_running(&engine));
    assert!(!engine.has_pending_frames());

    // A connected web Preview viewer is a visual consumer and brings it back.
    let _ = engine.render_web_preview(true);
    assert_eq!(capture.starts(), 2);
    assert!(cam_running(&engine));
    engine.render_web_preview(false);
    assert_eq!(capture.stops(), 2);
    assert!(!cam_running(&engine));

    // Preview active again keeps the Camera alive during the whole Transition
    // and shuts it down as soon as the transition ends on a Scene without it.
    engine.set_preview_active(true);
    assert_eq!(capture.starts(), 3);
    assert!(cam_running(&engine));
    engine.select_scene_preview("scene-1").unwrap();
    assert!(engine.transition_active());
    assert!(cam_running(&engine));
    assert_eq!(capture.stops(), 2);
    let started = engine.transition.as_ref().unwrap().started;
    engine.tick(started + Duration::from_millis(301));
    assert!(!engine.transition_active());
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(capture.stops(), 3);
    assert!(!cam_running(&engine));
    assert_eq!(
        engine.capture_status("cam").as_deref(),
        Some("Off (not visible)")
    );
}

fn wait_scene_profile(studio_mode: bool) -> Profile {
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = studio_mode;
    let bg_kind = SourceKind::SolidColor {
        color: "#112233".into(),
    };
    let cam_kind = SourceKind::Camera {
        node_id: 1,
        node_name: "fake-camera".into(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig::default(),
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    let mut camera = SourceConfig::new("cam", "Camera", cam_kind.clone());
    camera.shutdown_when_not_visible = true;
    camera.wait_until_loaded = true;
    profile.sources.push(camera);
    profile.scenes[0]
        .placements
        .push(SourcePlacement::new("bg", &bg_kind, 160, 90));
    let mut camera_scene = SceneConfig::new("scene-2", "Camera");
    camera_scene
        .placements
        .push(SourcePlacement::new("cam", &cam_kind, 160, 90));
    profile.scenes.push(camera_scene);
    profile
}

#[test]
fn wait_until_loaded_holds_scene_change_until_preloaded_source_has_frame() {
    let _gl_guard = gl_test_lock();
    let profile = wait_scene_profile(false);
    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        Arc::new(ManualClock::new(Instant::now())),
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    engine.set_preview_active(true);
    let now = Instant::now();
    let name = engine.scene_change("scene-2", true).unwrap();
    assert_eq!(name, "Camera");
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(engine.preview_scene_id, "scene-1");
    assert_eq!(capture.starts(), 1, "pending target source preloads");
    engine.tick(now + Duration::from_millis(16));
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));

    capture.emit_rgba_frame(4, 4, [0, 255, 0, 255]);
    engine.tick(now + Duration::from_millis(32));
    assert!(!engine.scene_change_pending());
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(engine.preview_scene_id, "scene-2");
    assert!(engine.sources.contains_key("cam"));

    engine.cut_to("scene-1");
    assert!(!engine.sources.contains_key("cam"));
    assert_eq!(capture.stops(), 1);

    // Requesting the current Scene while another target is pending cancels
    // the wait and shuts down what was only preloaded for that target.
    engine.scene_change("scene-2", true).unwrap();
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));
    assert_eq!(capture.starts(), 2);
    engine.scene_change("scene-1", true).unwrap();
    assert!(!engine.scene_change_pending());
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(capture.stops(), 2);
    assert!(!engine.sources.contains_key("cam"));
}

#[test]
fn wait_until_loaded_scene_selection_runs_selected_transition_after_preload() {
    let _gl_guard = gl_test_lock();
    let profile = wait_scene_profile(false);
    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        Arc::new(ManualClock::new(Instant::now())),
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    engine.set_preview_active(true);
    engine.select_scene_preview("scene-2").unwrap();
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(capture.starts(), 1);
    capture.emit_rgba_frame(4, 4, [0, 255, 0, 255]);
    let now = Instant::now();
    engine.tick(now);
    assert!(!engine.scene_change_pending());
    assert!(engine.transition_active());
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(engine.preview_scene_id, "scene-2");
    let started = engine.transition.as_ref().unwrap().started;
    engine.tick(started + Duration::from_millis(301));
    assert!(!engine.transition_active());
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(engine.preview_scene_id, "scene-2");
    assert!(engine.sources.contains_key("cam"));
}

#[test]
fn wait_until_loaded_blocks_studio_take_cut_and_applies_preview_when_ready() {
    let _gl_guard = gl_test_lock();
    let profile = wait_scene_profile(true);
    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        Arc::new(ManualClock::new(Instant::now())),
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    engine.set_preview_active(true);
    engine.select_scene_preview("scene-2").unwrap();
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));
    assert_eq!(engine.preview_scene_id, "scene-1");
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(capture.starts(), 1);
    assert!(engine.take_transition().unwrap_err().contains("pending"));
    assert!(engine.cut_to_preview().unwrap_err().contains("pending"));

    capture.emit_rgba_frame(4, 4, [0, 255, 0, 255]);
    engine.tick(Instant::now() + Duration::from_millis(16));
    assert!(!engine.scene_change_pending());
    assert_eq!(engine.preview_scene_id, "scene-2");
    assert_eq!(engine.program_scene_id, "scene-1");
    assert!(!engine.transition_active());
    assert!(engine.sources.contains_key("cam"));
}

#[test]
fn wait_until_loaded_rejects_unconfigured_sources_and_cancels_failed_media() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    let bg_kind = SourceKind::SolidColor {
        color: "#112233".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    profile.scenes[0]
        .placements
        .push(SourcePlacement::new("bg", &bg_kind, 160, 90));
    let empty_cam_kind = SourceKind::Camera {
        node_id: 0,
        node_name: String::new(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig::default(),
    };
    let mut empty_cam = SourceConfig::new("empty-cam", "Empty Camera", empty_cam_kind.clone());
    empty_cam.shutdown_when_not_visible = true;
    empty_cam.wait_until_loaded = true;
    profile.sources.push(empty_cam);
    let mut empty_scene = SceneConfig::new("scene-empty", "Empty Camera");
    empty_scene
        .placements
        .push(SourcePlacement::new("empty-cam", &empty_cam_kind, 160, 90));
    profile.scenes.push(empty_scene);

    let missing_kind = SourceKind::Media {
        path: "/tmp/definitely-missing-camerino-clip.mp4".into(),
        loop_playback: true,
    };
    let mut missing = SourceConfig::new("missing", "Missing Media", missing_kind.clone());
    missing.shutdown_when_not_visible = true;
    missing.wait_until_loaded = true;
    profile.sources.push(missing);
    let mut missing_scene = SceneConfig::new("scene-missing", "Missing Media");
    missing_scene
        .placements
        .push(SourcePlacement::new("missing", &missing_kind, 160, 90));
    profile.scenes.push(missing_scene);

    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        Arc::new(ManualClock::new(Instant::now())),
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    engine.set_preview_active(true);
    let err = engine.scene_change("scene-empty", true).unwrap_err();
    assert!(err.contains("no camera selected"), "{err}");
    assert!(!engine.scene_change_pending());
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(capture.starts(), 0);

    engine.scene_change("scene-missing", true).unwrap();
    assert_eq!(engine.pending_scene_id(), Some("scene-missing"));
    engine.tick(Instant::now() + Duration::from_millis(16));
    assert!(!engine.scene_change_pending());
    assert_eq!(engine.program_scene_id, "scene-1");
    assert!(!engine.sources.contains_key("missing"));
    assert!(engine.events.iter().any(|event| matches!(
        event,
        EngineEvent::Error(message)
            if message.contains("Scene change to 'Missing Media' cancelled")
    )));
}

#[test]
fn wait_until_loaded_preloads_media_at_first_frame_and_resumes_after_switch() {
    let _gl_guard = gl_test_lock();
    let dir = std::env::temp_dir().join(format!("camerino-wait-media-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clip.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64:rate=30",
            "-t",
            "2",
            "-c:v",
            "mpeg4",
            "-q:v",
            "5",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&path)
        .status();
    if !status.map(|s| s.success()).unwrap_or(false) {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    let mut profile = Profile::default();
    profile.canvas.width = 64;
    profile.canvas.height = 64;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    let bg_kind = SourceKind::SolidColor {
        color: "#112233".into(),
    };
    let media_kind = SourceKind::Media {
        path: path.to_string_lossy().into_owned(),
        loop_playback: true,
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    let mut media = SourceConfig::new("clip", "Clip", media_kind.clone());
    media.shutdown_when_not_visible = true;
    media.wait_until_loaded = true;
    profile.sources.push(media);
    profile
        .audio_channels
        .push(camerino_model::config::AudioChannelConfig::new(
            "audio-clip".into(),
            "Clip".into(),
            camerino_model::config::AudioChannelKind::Media,
            None,
            Some("clip".into()),
        ));
    profile.scenes[0]
        .placements
        .push(SourcePlacement::new("bg", &bg_kind, 64, 64));
    let mut clip_scene = SceneConfig::new("scene-2", "Clip");
    clip_scene
        .placements
        .push(SourcePlacement::new("clip", &media_kind, 64, 64));
    profile.scenes.push(clip_scene);

    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        Arc::new(ManualClock::new(Instant::now())),
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture,
    ) else {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    };
    engine.set_preview_active(true);
    engine.scene_change("scene-2", true).unwrap();
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));
    let media_playing = |engine: &Engine| {
        engine
            .sources
            .get("clip")
            .and_then(|rt| rt.media.as_ref())
            .map(|media| media.is_playing())
    };
    assert_eq!(media_playing(&engine), Some(false));
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine
        .sources
        .get("clip")
        .and_then(|rt| rt.media.as_ref())
        .map(|media| media.latest_generation())
        .unwrap_or(0)
        == 0
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(media_playing(&engine), Some(false));
    assert_eq!(engine.pending_scene_id(), Some("scene-2"));

    engine.tick(Instant::now());
    assert!(!engine.scene_change_pending());
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(media_playing(&engine), Some(true));

    // A user-paused Media stays paused after being preloaded and shown again.
    engine.media_pause("clip");
    engine.cut_to("scene-1");
    assert!(!engine.sources.contains_key("clip"));
    engine.scene_change("scene-2", true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine
        .sources
        .get("clip")
        .and_then(|rt| rt.media.as_ref())
        .map(|media| media.latest_generation())
        .unwrap_or(0)
        == 0
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    engine.tick(Instant::now());
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(engine.media_is_playing("clip"), Some(false));
    engine.media_resume("clip");
    assert_eq!(engine.media_is_playing("clip"), Some(true));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dmabuf_export_roundtrip_preserves_orientation() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    if !gl.has_dmabuf_export() {
        return;
    }
    gl.make_current();
    let src = gl.target_new(4, 4);
    let export_target = gl.target_new(4, 4);
    let dst = gl.target_new(4, 4);
    let red = [255u8, 0, 0, 255];
    let blue = [0u8, 0, 255, 255];
    let red_tex = gl.texture_create(1, 1, &red);
    let blue_tex = gl.texture_create(1, 1, &blue);
    gl.bind_target(Some(&src));
    gl.clear(0.0, 0.0, 0.0, 1.0);
    gl.draw_texture(
        &src,
        red_tex,
        1.0,
        1.0,
        0.0,
        0.0,
        4.0,
        2.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_OPAQUE,
        1.0,
    );
    gl.draw_texture(
        &src,
        blue_tex,
        1.0,
        1.0,
        0.0,
        2.0,
        4.0,
        2.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_OPAQUE,
        1.0,
    );
    gl.bind_target(Some(&export_target));
    gl.draw_target_ex(
        &export_target,
        &src,
        0.0,
        0.0,
        4.0,
        4.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_COPY | FLAG_OPAQUE,
        1.0,
    );
    let Some(export) = gl.export_target_dmabuf(&export_target) else {
        panic!(
            "dmabuf export failed: {}",
            camerino_render::gl::last_gl_error()
        );
    };
    let imported = gl.texture_create(4, 4, &[0u8; 64]);
    assert!(gl.texture_update_dmabuf(
        imported,
        4,
        4,
        export.fourcc,
        export.modifier,
        export.fd,
        export.offset,
        export.stride,
    ));
    unsafe {
        libc::close(export.fd);
    }
    gl.bind_target(Some(&dst));
    gl.clear(0.0, 0.0, 0.0, 1.0);
    gl.draw_texture(
        &dst,
        imported,
        4.0,
        4.0,
        0.0,
        0.0,
        4.0,
        4.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_OPAQUE,
        1.0,
    );
    let mut buf = vec![0u8; 4 * 4 * 4];
    assert!(gl.read_target(&dst, &mut buf));
    let top = &buf[0..4];
    let bottom = &buf[3 * 4 * 4..3 * 4 * 4 + 4];
    assert!(top[0] > 200 && top[2] < 50, "top row was {top:?}");
    assert!(
        bottom[2] > 200 && bottom[0] < 50,
        "bottom row was {bottom:?}"
    );
    gl.texture_destroy(red_tex);
    gl.texture_destroy(blue_tex);
    gl.texture_destroy(imported);
}

#[test]
fn placement_scale_filters_sample_and_clamp_to_crop() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let red_blue = [
        255u8, 0, 0, 255, //
        0, 0, 255, 255,
    ];
    let tex = gl.texture_create(2, 1, &red_blue);
    let dst = gl.target_new(4, 1);
    let render = |scale_filter: ScaleFilter| {
        gl.bind_target(Some(&dst));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        gl.draw_texture_filtered(
            &dst,
            tex,
            2.0,
            1.0,
            0.0,
            0.0,
            4.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
            scale_filter,
        );
        let mut buf = vec![0u8; 4 * 4];
        assert!(gl.read_target(&dst, &mut buf));
        buf
    };
    let nearest = render(ScaleFilter::Nearest);
    assert!(
        nearest[0] > 200 && nearest[2] < 50,
        "nearest left {nearest:?}"
    );
    assert!(
        nearest[8] < 50 && nearest[10] > 200,
        "nearest right {nearest:?}"
    );
    let bilinear = render(ScaleFilter::Bilinear);
    assert!(
        bilinear[4] > 20 && bilinear[6] > 20,
        "bilinear left blend {bilinear:?}"
    );
    assert!(
        bilinear[8] > 20 && bilinear[10] > 20,
        "bilinear right blend {bilinear:?}"
    );
    let area_dst = gl.target_new(1, 1);
    gl.bind_target(Some(&area_dst));
    gl.clear(0.0, 0.0, 0.0, 1.0);
    gl.draw_texture_filtered(
        &area_dst,
        tex,
        2.0,
        1.0,
        0.0,
        0.0,
        1.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_OPAQUE,
        1.0,
        ScaleFilter::Area,
    );
    let mut area = vec![0u8; 4];
    assert!(gl.read_target(&area_dst, &mut area));
    assert!(
        area[0] > 100 && area[2] > 100,
        "area should average red and blue {area:?}"
    );

    let red_green_blue = [
        255u8, 0, 0, 255, //
        0, 255, 0, 255, //
        0, 0, 255, 255,
    ];
    let crop_tex = gl.texture_create(3, 1, &red_green_blue);
    let wide = gl.target_new(6, 1);
    for scale_filter in [
        ScaleFilter::Nearest,
        ScaleFilter::Area,
        ScaleFilter::Bilinear,
        ScaleFilter::Bicubic,
    ] {
        gl.bind_target(Some(&wide));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        gl.draw_texture_filtered(
            &wide,
            crop_tex,
            3.0,
            1.0,
            0.0,
            0.0,
            6.0,
            1.0,
            0.0,
            1.0,
            0.0,
            1.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
            scale_filter,
        );
        let mut buf = vec![0u8; 6 * 4];
        assert!(gl.read_target(&wide, &mut buf));
        for pixel in buf.as_chunks::<4>().0 {
            assert!(
                pixel[0] < 10 && pixel[2] < 10 && pixel[1] > 245,
                "{scale_filter:?} leaked outside crop: {pixel:?}"
            );
        }
    }
    gl.texture_destroy(tex);
    gl.texture_destroy(crop_tex);
}

#[test]
fn gpu_rect_and_stroke_render_fill_and_alignment() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let dst = gl.target_new(12, 12);
    let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 12 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let render = |draw: &dyn Fn()| -> Vec<u8> {
        gl.bind_target(Some(&dst));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        draw();
        let mut buf = vec![0u8; 12 * 12 * 4];
        assert!(gl.read_target(&dst, &mut buf));
        buf
    };

    let fill = render(&|| {
        gl.draw_rect(&dst, 2.0, 2.0, 8.0, 8.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0);
    });
    let inside = pixel(&fill, 2, 2);
    assert!(
        inside[0] > 240 && inside[1] < 15 && inside[2] < 15,
        "{inside:?}"
    );
    let outside = pixel(&fill, 1, 1);
    assert!(
        outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
        "{outside:?}"
    );

    let alpha = render(&|| {
        gl.draw_rect(&dst, 0.0, 0.0, 4.0, 4.0, 0.0, 1.0, 0.0, 0.0, 0.5, 1.0);
    });
    let half = pixel(&alpha, 2, 2);
    assert!(
        (100..=155).contains(&half[0]),
        "alpha blend should halve red: {half:?}"
    );

    let inside_stroke = render(&|| {
        gl.draw_rect(&dst, 2.0, 2.0, 8.0, 8.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0);
        gl.draw_rect_stroke(
            &dst, 2.0, 2.0, 8.0, 8.0, 0.0, -2.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0,
        );
    });
    let border = pixel(&inside_stroke, 2, 2);
    assert!(border[1] > 240 && border[0] < 15, "{border:?}");
    let center = pixel(&inside_stroke, 6, 6);
    assert!(center[0] > 240 && center[1] < 15, "{center:?}");

    let outside_stroke = render(&|| {
        gl.draw_rect_stroke(
            &dst, 4.0, 4.0, 4.0, 4.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0, 1.0, 1.0,
        );
    });
    let outer_ring = pixel(&outside_stroke, 2, 2);
    assert!(outer_ring[2] > 240 && outer_ring[0] < 15, "{outer_ring:?}");
    let outer_limit = pixel(&outside_stroke, 1, 1);
    assert!(
        outer_limit[2] < 15 && outer_limit[0] < 15,
        "{outer_limit:?}"
    );
    let inner = pixel(&outside_stroke, 5, 5);
    assert!(inner[2] < 15 && inner[0] < 15, "{inner:?}");

    let center_stroke = render(&|| {
        gl.draw_rect_stroke(
            &dst, 3.0, 3.0, 6.0, 6.0, 0.0, -1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0,
        );
    });
    let centered = pixel(&center_stroke, 3, 5);
    assert!(centered[2] > 240 && centered[0] < 15, "{centered:?}");
    let centered_out = pixel(&center_stroke, 2, 5);
    assert!(
        centered_out[2] > 240 && centered_out[0] < 15,
        "{centered_out:?}"
    );
    let centered_in = pixel(&center_stroke, 5, 5);
    assert!(
        centered_in[2] < 15 && centered_in[0] < 15,
        "{centered_in:?}"
    );
}

#[test]
fn gpu_rounded_rect_stroke_and_texture_clip_corners() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let dst = gl.target_new(20, 20);
    let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 20 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let render = |draw: &dyn Fn()| -> Vec<u8> {
        gl.bind_target(Some(&dst));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        draw();
        let mut buf = vec![0u8; 20 * 20 * 4];
        assert!(gl.read_target(&dst, &mut buf));
        buf
    };

    let fill = render(&|| {
        gl.draw_rect(&dst, 2.0, 2.0, 16.0, 16.0, 8.0, 1.0, 0.0, 0.0, 1.0, 1.0);
    });
    let corner = pixel(&fill, 3, 3);
    assert!(
        corner[0] < 15 && corner[1] < 15 && corner[2] < 15,
        "rounded fill corner not clipped {corner:?}"
    );
    let center = pixel(&fill, 10, 10);
    assert!(
        center[0] > 240 && center[1] < 15,
        "rounded fill center {center:?}"
    );
    let near_corner = pixel(&fill, 6, 6);
    assert!(
        near_corner[0] > 240 && near_corner[1] < 15,
        "rounded fill interior {near_corner:?}"
    );

    let stroke = render(&|| {
        gl.draw_rect_stroke(
            &dst, 4.0, 4.0, 12.0, 12.0, 4.0, -2.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0,
        );
    });
    let outer_corner = pixel(&stroke, 4, 4);
    assert!(
        outer_corner[2] < 15 && outer_corner[1] < 15,
        "rounded stroke corner not clipped {outer_corner:?}"
    );
    let curved = pixel(&stroke, 5, 5);
    assert!(
        curved[2] > 240 && curved[1] < 15,
        "rounded stroke curve {curved:?}"
    );
    let top = pixel(&stroke, 10, 4);
    assert!(
        top[2] > 240 && top[1] < 15,
        "rounded stroke straight edge {top:?}"
    );
    let hollow = pixel(&stroke, 10, 10);
    assert!(
        hollow[2] < 15 && hollow[1] < 15,
        "rounded stroke center {hollow:?}"
    );

    let red = [255u8, 0, 0, 255];
    let tex = gl.texture_create(1, 1, &red);
    let texture = render(&|| {
        gl.draw_texture_filtered(
            &dst,
            tex,
            1.0,
            1.0,
            2.0,
            2.0,
            16.0,
            16.0,
            8.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
            ScaleFilter::Bilinear,
        );
    });
    let texture_corner = pixel(&texture, 3, 3);
    assert!(
        texture_corner[0] < 15 && texture_corner[1] < 15 && texture_corner[2] < 15,
        "rounded texture corner not clipped {texture_corner:?}"
    );
    let texture_center = pixel(&texture, 10, 10);
    assert!(
        texture_center[0] > 240 && texture_center[1] < 15,
        "rounded texture center {texture_center:?}"
    );
    gl.texture_destroy(tex);
}

#[test]
fn render_scene_draws_placement_fill_and_stroke_without_texture() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Missing", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 20.0;
    placement.y = 10.0;
    placement.w = 80.0;
    placement.h = 60.0;
    placement.fill_enabled = true;
    placement.fill_color = "#ff0000".into();
    placement.stroke_enabled = true;
    placement.stroke_color = "#0000ff".into();
    placement.stroke_width = 10.0;
    placement.stroke_align = StrokeAlign::Inside;
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let center = pixel(60, 40);
    assert!(center[0] > 240 && center[2] < 15, "fill missing {center:?}");
    let border = pixel(20, 10);
    assert!(
        border[2] > 240 && border[0] < 15,
        "stroke missing {border:?}"
    );
    let outside = pixel(10, 5);
    assert!(outside[0] < 15 && outside[2] < 15, "outside {outside:?}");
}

#[test]
fn render_scene_rounds_solid_color_content_and_stroke_corners() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::SolidColor {
        color: "#00ff00".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Green", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 20.0;
    placement.y = 10.0;
    placement.w = 80.0;
    placement.h = 60.0;
    placement.stroke_enabled = true;
    placement.stroke_color = "#0000ff".into();
    placement.stroke_width = 10.0;
    placement.stroke_align = StrokeAlign::Inside;
    placement.corner_radius = 30.0;
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let center = pixel(60, 40);
    assert!(
        center[1] > 240 && center[0] < 15 && center[2] < 15,
        "content missing {center:?}"
    );
    let top_border = pixel(60, 10);
    assert!(
        top_border[2] > 240 && top_border[0] < 15 && top_border[1] < 15,
        "stroke missing {top_border:?}"
    );
    let corner = pixel(20, 10);
    assert!(
        corner[0] < 15 && corner[1] < 15 && corner[2] < 15,
        "rounded corner should be clipped away {corner:?}"
    );
    let inner = pixel(40, 30);
    assert!(
        inner[1] > 240 && inner[0] < 15 && inner[2] < 15,
        "content missing inside rounded corner {inner:?}"
    );
}

#[test]
fn render_scene_ignores_fill_for_solid_color() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::SolidColor {
        color: "#00ff00".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Green", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 20.0;
    placement.y = 10.0;
    placement.w = 80.0;
    placement.h = 60.0;
    placement.bounds_mode = BoundsMode::Fit;
    placement.bounds_w = 80.0;
    placement.bounds_h = 80.0;
    placement.fill_enabled = true;
    placement.fill_color = "#ff0000".into();
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let content = pixel(60, 50);
    assert!(
        content[1] > 240 && content[0] < 15,
        "solid color content missing {content:?}"
    );
    let padding = pixel(60, 12);
    assert!(
        padding[0] < 15 && padding[1] < 15 && padding[2] < 15,
        "fill should be ignored for Solid Color {padding:?}"
    );
}

#[test]
fn render_scene_draws_outer_shadow_behind_fill_and_clipped_outside_silhouette() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Missing", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 80.0;
    placement.h = 50.0;
    placement.fill_enabled = true;
    placement.fill_color = "#00ff00".into();
    placement.shadows.push(ShadowConfig {
        enabled: true,
        kind: ShadowKind::Outer,
        color: "#0000ff".into(),
        offset_x: 10.0,
        offset_y: 10.0,
        blur: 0.0,
        spread: 0.0,
    });
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let inside = pixel(80, 45);
    assert!(
        inside[1] > 240 && inside[2] < 15,
        "fill should cover shadow inside the silhouette {inside:?}"
    );
    let right = pixel(124, 50);
    assert!(
        right[2] > 240 && right[0] < 15 && right[1] < 15,
        "outer shadow missing on the right {right:?}"
    );
    let bottom = pixel(80, 75);
    assert!(
        bottom[2] > 240 && bottom[0] < 15 && bottom[1] < 15,
        "outer shadow missing below {bottom:?}"
    );
    let outside = pixel(35, 15);
    assert!(
        outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
        "shadow should not extend above-left {outside:?}"
    );
}

#[test]
fn render_scene_stacks_inner_shadows_in_list_order() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Missing", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 80.0;
    placement.h = 50.0;
    placement.fill_enabled = true;
    placement.fill_color = "#00ff00".into();
    placement.shadows.push(ShadowConfig {
        enabled: true,
        kind: ShadowKind::Inner,
        color: "#ff0000".into(),
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 0.0,
        spread: 10.0,
    });
    placement.shadows.push(ShadowConfig {
        enabled: true,
        kind: ShadowKind::Inner,
        color: "#0000ff".into(),
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 0.0,
        spread: 3.0,
    });
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let edge = pixel(41, 45);
    assert!(
        edge[2] > 240 && edge[0] < 15 && edge[1] < 15,
        "second inner shadow should stack over the first {edge:?}"
    );
    let mid_ring = pixel(46, 45);
    assert!(
        mid_ring[0] > 240 && mid_ring[2] < 15 && mid_ring[1] < 15,
        "first inner shadow should remain visible between the rings {mid_ring:?}"
    );
    let center = pixel(80, 45);
    assert!(
        center[1] > 240 && center[0] < 15 && center[2] < 15,
        "inner shadows should leave the center uncovered {center:?}"
    );
    let outside = pixel(35, 45);
    assert!(
        outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
        "inner shadow should stay clipped inside the silhouette {outside:?}"
    );
}

#[test]
fn render_scene_blurs_outer_shadow_with_gaussian_falloff() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Missing", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 80.0;
    placement.h = 50.0;
    placement.fill_enabled = true;
    placement.fill_color = "#00ff00".into();
    placement.shadows.push(ShadowConfig {
        enabled: true,
        kind: ShadowKind::Outer,
        color: "#0000ff".into(),
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 20.0,
        spread: 0.0,
    });
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let near = pixel(125, 45);
    assert!(
        near[2] > 20 && near[2] < 230 && near[0] < 15 && near[1] < 15,
        "blurred shadow should have partial coverage near the edge {near:?}"
    );
    let far = pixel(155, 45);
    assert!(
        far[0] < 15 && far[1] < 15 && far[2] < 15,
        "blurred shadow should fade out away from the edge {far:?}"
    );
    let inside = pixel(80, 45);
    assert!(
        inside[1] > 240 && inside[2] < 15,
        "fill should stay clean inside the silhouette {inside:?}"
    );
}

#[test]
fn render_scene_drop_shadow_follows_content_alpha_and_paints_behind_fill() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Cutout", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 80.0;
    placement.h = 50.0;
    placement.scale_filter = ScaleFilter::Nearest;
    placement.drop_shadow_enabled = true;
    placement.drop_shadow_color = "#0000ff".into();
    placement.drop_shadow_offset_x = 50.0;
    placement.drop_shadow_offset_y = 0.0;
    placement.drop_shadow_blur = 0.0;
    profile.scenes[0].placements.push(placement.clone());
    let Ok(mut engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let pixels = [
        0u8, 255, 0, 255, // opaque left half
        0, 0, 0, 0, // transparent right half
    ];
    let texture = engine.gl.texture_create(2, 1, &pixels);
    let rt = engine.sources.get_mut("src-1").unwrap();
    rt.texture = SourceTexture::Texture {
        texture,
        width: 2,
        height: 1,
        flags: 0,
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    let read_pixel = |x: usize, y: usize| -> [u8; 4] {
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    engine.render_scene(&scene, &dst, 1.0);
    let content = read_pixel(60, 45);
    assert!(
        content[1] > 240 && content[0] < 15 && content[2] < 15,
        "opaque content missing {content:?}"
    );
    let cutout = read_pixel(100, 45);
    assert!(
        cutout[2] > 240 && cutout[0] < 15 && cutout[1] < 15,
        "drop shadow should follow the opaque half through the transparent cutout {cutout:?}"
    );
    let outside = read_pixel(125, 45);
    assert!(
        outside[2] > 240 && outside[0] < 15 && outside[1] < 15,
        "drop shadow should extend past the placement frame {outside:?}"
    );
    let above = read_pixel(60, 10);
    assert!(
        above[0] < 15 && above[1] < 15 && above[2] < 15,
        "drop shadow should not appear above the content {above:?}"
    );

    let mut with_fill_scene = scene.clone();
    with_fill_scene.placements[0].fill_enabled = true;
    with_fill_scene.placements[0].fill_color = "#ff0000".into();
    engine.render_scene(&with_fill_scene, &dst, 1.0);
    let behind_fill = read_pixel(100, 45);
    assert!(
        behind_fill[0] > 240 && behind_fill[1] < 15 && behind_fill[2] < 15,
        "Fill should cover the drop shadow inside the frame {behind_fill:?}"
    );
    let outside_fill = read_pixel(125, 45);
    assert!(
        outside_fill[2] > 240 && outside_fill[0] < 15 && outside_fill[1] < 15,
        "drop shadow should stay visible outside the frame {outside_fill:?}"
    );

    let scaled = engine.gl.target_new(80, 45);
    engine.render_scene(&scene, &scaled, 0.5);
    let mut scaled_buf = vec![0u8; 80 * 45 * 4];
    assert!(engine.gl.read_target(&scaled, &mut scaled_buf));
    let scaled_pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 80 + x) * 4;
        [
            scaled_buf[i],
            scaled_buf[i + 1],
            scaled_buf[i + 2],
            scaled_buf[i + 3],
        ]
    };
    let scaled_content = scaled_pixel(30, 22);
    assert!(
        scaled_content[1] > 240 && scaled_content[2] < 15,
        "scaled content missing {scaled_content:?}"
    );
    let scaled_shadow = scaled_pixel(62, 22);
    assert!(
        scaled_shadow[2] > 240 && scaled_shadow[0] < 15 && scaled_shadow[1] < 15,
        "scaled drop shadow should follow the preview scale {scaled_shadow:?}"
    );
}

#[test]
fn render_scene_drop_shadow_uses_filtered_alpha_opacity_and_blur() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::SolidColor {
        color: "#00ff00".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Green", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 30.0;
    placement.h = 30.0;
    placement.drop_shadow_enabled = true;
    placement.drop_shadow_color = "#0000ff".into();
    placement.drop_shadow_offset_x = 40.0;
    placement.drop_shadow_offset_y = 0.0;
    placement.drop_shadow_blur = 0.0;
    placement.filters.push(VideoFilterConfig::new_chroma_key());
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    let read_pixel = |x: usize, y: usize| -> [u8; 4] {
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    engine.render_scene(&scene, &dst, 1.0);
    let keyed = read_pixel(95, 35);
    assert!(
        keyed[0] < 15 && keyed[1] < 15 && keyed[2] < 15,
        "fully keyed content should cast no drop shadow {keyed:?}"
    );

    let mut plain = scene.clone();
    plain.placements[0].filters[0].set_enabled(false);
    engine.render_scene(&plain, &dst, 1.0);
    let shadow = read_pixel(95, 35);
    assert!(
        shadow[2] > 240 && shadow[0] < 15 && shadow[1] < 15,
        "enabled filter bypass should restore the drop shadow {shadow:?}"
    );
    let content = read_pixel(55, 35);
    assert!(
        content[1] > 240 && content[2] < 15,
        "solid color content should stay green {content:?}"
    );

    let mut translucent = plain.clone();
    translucent.placements[0].opacity = 0.5;
    engine.render_scene(&translucent, &dst, 1.0);
    let half = read_pixel(95, 35);
    assert!(
        half[2] > 110 && half[2] < 150 && half[0] < 15,
        "placement opacity should multiply the drop shadow {half:?}"
    );

    let mut blurred_scene = scene.clone();
    blurred_scene.placements[0].filters.clear();
    blurred_scene.placements[0].drop_shadow_offset_x = 0.0;
    blurred_scene.placements[0].drop_shadow_blur = 20.0;
    engine.render_scene(&blurred_scene, &dst, 1.0);
    let near = read_pixel(74, 35);
    assert!(
        near[2] > 20 && near[2] < 230 && near[0] < 15 && near[1] < 15,
        "blurred drop shadow should have partial coverage near the edge {near:?}"
    );
    let far = read_pixel(115, 35);
    assert!(
        far[0] < 15 && far[1] < 15 && far[2] < 15,
        "blurred drop shadow should fade out away from the content {far:?}"
    );
    let center = read_pixel(55, 35);
    assert!(
        center[1] > 240 && center[2] < 15,
        "content should stay clean above a blurred drop shadow {center:?}"
    );
}

#[test]
fn gpu_yuv_conversion_preserves_orientation_and_color() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let src = gl.target_new(4, 4);
    let red = [255u8, 0, 0, 255];
    let blue = [0u8, 0, 255, 255];
    let red_tex = gl.texture_create(1, 1, &red);
    let blue_tex = gl.texture_create(1, 1, &blue);
    gl.bind_target(Some(&src));
    gl.clear(0.0, 0.0, 0.0, 1.0);
    gl.draw_texture(
        &src,
        red_tex,
        1.0,
        1.0,
        0.0,
        0.0,
        4.0,
        2.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_OPAQUE,
        1.0,
    );
    gl.draw_texture(
        &src,
        blue_tex,
        1.0,
        1.0,
        0.0,
        2.0,
        4.0,
        2.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        FLAG_OPAQUE,
        1.0,
    );
    let spec = YuvConversionSpec {
        width: 4,
        height: 4,
        color_space: ColorSpace::Bt709,
        color_range: ColorRange::Limited,
    };
    let check_frame = |frame: &VideoFrame| {
        let data = frame.data();
        assert_eq!(data.len(), 4 * 4 * 3 / 2);
        assert_eq!(data[0], 63, "top red luma");
        assert_eq!(data[12], 32, "bottom blue luma");
        assert_eq!(data[16], 102, "red Cb");
        assert_eq!(data[17], 240, "red Cr");
    };
    let converter = YuvFrameConverter::new(&gl, spec).unwrap();
    let sync_frame = converter.convert_sync(&gl, &src).unwrap();
    check_frame(&sync_frame);

    let mut async_converter = YuvFrameConverter::new(&gl, spec).unwrap();
    let immediate = async_converter.queue(&gl, &src);
    let async_frame = match immediate {
        Some(frame) => frame,
        None => async_converter
            .flush(&gl, Duration::from_secs(1))
            .into_iter()
            .next()
            .expect("queued PBO frame was not flushed"),
    };
    check_frame(&async_frame);
    gl.texture_destroy(red_tex);
    gl.texture_destroy(blue_tex);
}

#[test]
fn reconnect_backoff_grows_and_caps() {
    assert_eq!(reconnect_delay(0), Duration::from_secs(1));
    assert_eq!(reconnect_delay(1), Duration::from_secs(2));
    assert_eq!(reconnect_delay(2), Duration::from_secs(4));
    assert_eq!(reconnect_delay(3), Duration::from_secs(8));
    assert_eq!(reconnect_delay(4), Duration::from_secs(16));
    assert_eq!(reconnect_delay(5), Duration::from_secs(30));
    assert_eq!(reconnect_delay(100), Duration::from_secs(30));
}

#[test]
fn stream_handle_reports_reconnecting_phase() {
    let mut handle = StreamHandle {
        key: String::new(),
        clock: system_clock(),
        started_at: Instant::now(),
        phase: StreamPhase::Live,
        sink_present: false,
        audio_sink_id: None,
        stall_timeout: Duration::from_secs(10),
        ladder: vec![6000, 4200, 3000],
        rung: 0,
        audio_bitrate_kbps: 160,
        pressure_since: None,
        stable_since: None,
        adjust_retry_at: None,
        conversion: YuvConversionSpec {
            width: 16,
            height: 16,
            color_space: camerino_model::config::ColorSpace::Bt709,
            color_range: camerino_model::config::ColorRange::Limited,
        },
    };
    assert!(!handle.is_reconnecting());
    assert_eq!(handle.total_bitrate_kbps(), 6160);
    handle.phase = StreamPhase::Reconnecting {
        attempt: 1,
        next_attempt_at: None,
    };
    assert!(handle.is_reconnecting());
}

fn adaptive_test_handle(now: Instant) -> StreamHandle {
    StreamHandle {
        key: String::new(),
        clock: system_clock(),
        started_at: now,
        phase: StreamPhase::Live,
        sink_present: false,
        audio_sink_id: None,
        stall_timeout: Duration::from_secs(10),
        ladder: vec![6000, 4200, 3000],
        rung: 0,
        audio_bitrate_kbps: 160,
        pressure_since: None,
        stable_since: None,
        adjust_retry_at: None,
        conversion: YuvConversionSpec {
            width: 16,
            height: 16,
            color_space: camerino_model::config::ColorSpace::Bt709,
            color_range: camerino_model::config::ColorRange::Limited,
        },
    }
}

#[test]
fn adaptive_controller_uses_hysteresis_and_floor() {
    let t0 = Instant::now();
    let mut handle = adaptive_test_handle(t0);
    assert_eq!(
        handle.update_adaptive(t0, true, false, true, false, false),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(t0, true, false, true, false, true),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(
            t0 + Duration::from_millis(1500),
            true,
            false,
            true,
            false,
            true
        ),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(2), true, false, true, false, true),
        AdaptiveDecision::Down { immediate: false }
    );
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(3), true, false, true, true, false),
        AdaptiveDecision::Down { immediate: true }
    );
    handle.rung = 2;
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(4), true, false, true, true, false),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(4), true, true, true, true, true),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(4), false, false, true, true, true),
        AdaptiveDecision::None
    );
    handle.rung = 2;
    assert_eq!(handle.bitrate_kbps(), 3000);
}

#[test]
fn adaptive_controller_ignores_congestion_before_sink_starts() {
    let t0 = Instant::now();
    let mut handle = adaptive_test_handle(t0);
    // Connection setup backlog and blocked waits before the first keyframe
    // reaches the server must not count as upload congestion.
    assert_eq!(
        handle.update_adaptive(t0, true, false, false, true, true),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(3), true, false, false, true, true),
        AdaptiveDecision::None
    );
    assert!(handle.pressure_since.is_none());
    assert!(handle.stable_since.is_none());
    assert_eq!(handle.rung, 0);
    // Once the sink is live, sustained pressure still lowers the bitrate.
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(4), true, false, true, false, true),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(t0 + Duration::from_secs(6), true, false, true, false, true),
        AdaptiveDecision::Down { immediate: false }
    );
}

#[test]
fn adaptive_controller_upshifts_after_stable_period() {
    let t0 = Instant::now();
    let mut handle = adaptive_test_handle(t0);
    handle.rung = 1;
    assert_eq!(
        handle.update_adaptive(t0, true, false, true, false, false),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(
            t0 + Duration::from_secs(29),
            true,
            false,
            true,
            false,
            false
        ),
        AdaptiveDecision::None
    );
    assert_eq!(
        handle.update_adaptive(
            t0 + Duration::from_secs(31),
            true,
            false,
            true,
            false,
            false
        ),
        AdaptiveDecision::Up
    );
    handle.adjust_retry_at = Some(t0 + Duration::from_secs(40));
    assert_eq!(
        handle.update_adaptive(
            t0 + Duration::from_secs(35),
            true,
            false,
            true,
            false,
            false
        ),
        AdaptiveDecision::None
    );
}

fn transition_test_profile(studio_mode: bool) -> Profile {
    Profile {
        studio_mode,
        scenes: vec![
            SceneConfig::new("scene-1", "Scene 1"),
            SceneConfig::new("scene-2", "Scene 2"),
            SceneConfig::new("scene-3", "Scene 3"),
        ],
        transitions: TransitionsConfig {
            selected: "fade".to_string(),
            fade_duration_ms: 300,
            ..TransitionsConfig::default()
        },
        ..Profile::default()
    }
}

fn transition_test_engine(studio_mode: bool) -> Option<Engine> {
    Engine::new(
        transition_test_profile(studio_mode),
        PreviewConfig::default(),
    )
    .ok()
}

#[test]
fn transition_audio_mix_crossfades_and_switches_at_stinger_point() {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let fade = scene_audio_mix_for_transition(0, 0.5, 150.0, 0, "scene-1".into(), "scene-2".into());
    assert_eq!(fade.from.as_deref(), Some("scene-1"));
    assert_eq!(fade.to.as_deref(), Some("scene-2"));
    assert!((fade.from_gain - half).abs() < 1e-6);
    assert!((fade.to_gain - half).abs() < 1e-6);

    let slide = scene_audio_mix_for_transition(1, 0.0, 0.0, 0, "scene-1".into(), "scene-2".into());
    assert_eq!(slide.from_gain, 1.0);
    assert_eq!(slide.to_gain, 0.0);

    let before =
        scene_audio_mix_for_transition(2, 0.5, 400.0, 600, "scene-1".into(), "scene-2".into());
    assert_eq!(before.from.as_deref(), Some("scene-1"));
    assert!(before.to.is_none());
    assert_eq!(before.from_gain, 1.0);

    let after =
        scene_audio_mix_for_transition(2, 0.7, 600.0, 600, "scene-1".into(), "scene-2".into());
    assert!(after.from.is_none());
    assert_eq!(after.to.as_deref(), Some("scene-2"));
    assert_eq!(after.to_gain, 1.0);
}

#[test]
fn non_studio_scene_selection_transitions_and_repeat_is_noop() {
    let _gl_guard = gl_test_lock();
    let Some(mut engine) = transition_test_engine(false) else {
        return;
    };
    engine.select_scene_preview("scene-2").unwrap();
    assert!(engine.transition_active());
    assert_eq!(engine.preview_scene_id, "scene-2");
    assert_eq!(engine.program_scene_id, "scene-1");
    let started = engine.transition.as_ref().unwrap().started;
    let (from, to) = engine.transition_scene_ids();
    assert_eq!((from.as_str(), to.as_str()), ("scene-1", "scene-2"));
    engine.select_scene_preview("scene-2").unwrap();
    assert!(engine.transition_active());
    assert_eq!(engine.transition.as_ref().unwrap().started, started);
    assert_eq!(engine.program_scene_id, "scene-1");
}

#[test]
fn non_studio_transition_survives_profile_edits_and_finishes_on_tick() {
    let _gl_guard = gl_test_lock();
    let Some(mut engine) = transition_test_engine(false) else {
        return;
    };
    engine.select_scene_preview("scene-2").unwrap();
    let mut edited = engine.profile.clone();
    edited.transitions.fade_duration_ms = 900;
    engine.apply_profile(&edited);
    assert!(engine.transition_active());
    assert_eq!(engine.preview_scene_id, "scene-2");
    assert_eq!(engine.program_scene_id, "scene-1");
    match &engine.transition.as_ref().unwrap().kind {
        ActiveTransitionKind::Fade { duration_ms } => assert_eq!(*duration_ms, 300),
        _ => panic!("expected fade transition"),
    }
    let started = engine.transition.as_ref().unwrap().started;
    engine.tick(started + Duration::from_millis(301));
    assert!(!engine.transition_active());
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(engine.preview_scene_id, "scene-2");
}

#[test]
fn non_studio_scene_change_mid_transition_commits_then_transitions() {
    let _gl_guard = gl_test_lock();
    let Some(mut engine) = transition_test_engine(false) else {
        return;
    };
    engine.select_scene_preview("scene-2").unwrap();
    assert_eq!(engine.scene_change("Scene 3", false).unwrap(), "Scene 3");
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(engine.preview_scene_id, "scene-3");
    let (from, to) = engine.transition_scene_ids();
    assert_eq!((from.as_str(), to.as_str()), ("scene-2", "scene-3"));
    let started = engine.transition.as_ref().unwrap().started;
    assert_eq!(engine.scene_change("Scene 3", false).unwrap(), "Scene 3");
    assert_eq!(engine.transition.as_ref().unwrap().started, started);
    assert_eq!(engine.program_scene_id, "scene-2");
    assert_eq!(engine.scene_change("Scene 3", true).unwrap(), "Scene 3");
    assert!(!engine.transition_active());
    assert_eq!(engine.program_scene_id, "scene-3");
    assert_eq!(engine.preview_scene_id, "scene-3");
}

#[test]
fn non_studio_failed_stinger_restores_current_scene() {
    let _gl_guard = gl_test_lock();
    let Some(mut engine) = transition_test_engine(false) else {
        return;
    };
    let mut profile = engine.profile.clone();
    profile.transitions.selected = "stinger".to_string();
    profile.transitions.stinger_path = "/nonexistent/camerino-stinger.webm".to_string();
    engine.apply_profile(&profile);
    let err = engine.select_scene_preview("scene-2").unwrap_err();
    assert!(err.contains("not found"), "unexpected error: {err}");
    assert!(!engine.transition_active());
    assert_eq!(engine.program_scene_id, "scene-1");
    assert_eq!(engine.preview_scene_id, "scene-1");
    assert!(engine
        .events
        .iter()
        .any(|event| matches!(event, EngineEvent::Error(_))));
}

#[test]
fn studio_mode_scene_change_still_transitions() {
    let _gl_guard = gl_test_lock();
    let Some(mut engine) = transition_test_engine(true) else {
        return;
    };
    assert_eq!(engine.scene_change("Scene 2", false).unwrap(), "Scene 2");
    assert!(engine.transition_active());
    assert_eq!(engine.preview_scene_id, "scene-2");
    assert_eq!(engine.program_scene_id, "scene-1");
}

#[test]
fn history_coalescing_uses_manual_clock() {
    let mut profile = Profile::default();
    let mut history = History::new(&profile);
    let clock = ManualClock::new(Instant::now());
    let key = Some("fade-duration");

    profile.transitions.fade_duration_ms = 800;
    history.record_at(&profile, "Change Transition Duration", key, clock.now());
    clock.advance(Duration::from_millis(200));
    profile.transitions.fade_duration_ms = 600;
    history.record_at(&profile, "Change Transition Duration", key, clock.now());
    clock.advance(Duration::from_millis(100));
    profile.transitions.fade_duration_ms = 500;
    history.record_at(&profile, "Change Transition Duration", key, clock.now());

    let step = history.undo(&profile).unwrap();
    history.apply_step(&mut profile, &step);
    assert_eq!(profile.transitions.fade_duration_ms, 300);
    assert!(!history.can_undo());

    let mut profile = Profile::default();
    let mut history = History::new(&profile);
    let clock = ManualClock::new(Instant::now());
    profile.transitions.fade_duration_ms = 800;
    history.record_at(&profile, "Change Transition Duration", key, clock.now());
    clock.advance(COALESCE_WINDOW + Duration::from_millis(1));
    profile.transitions.fade_duration_ms = 600;
    history.record_at(&profile, "Change Transition Duration", key, clock.now());
    let step = history.undo(&profile).unwrap();
    history.apply_step(&mut profile, &step);
    assert_eq!(profile.transitions.fade_duration_ms, 800);
    let step = history.undo(&profile).unwrap();
    history.apply_step(&mut profile, &step);
    assert_eq!(profile.transitions.fade_duration_ms, 300);
}

#[test]
fn transition_timing_uses_manual_clock_without_gpu() {
    let clock = ManualClock::new(Instant::now());
    let transition = ActiveTransition {
        from_scene: "scene-1".to_string(),
        to_scene: "scene-2".to_string(),
        kind: ActiveTransitionKind::Fade { duration_ms: 300 },
        started: clock.now(),
    };
    assert_eq!(transition.elapsed_ms(clock.now()), 0);
    assert!(!transition.is_finished(clock.now()));
    clock.advance(Duration::from_millis(150));
    assert_eq!(transition.elapsed_ms(clock.now()), 150);
    assert!(!transition.is_finished(clock.now()));
    clock.advance(Duration::from_millis(150));
    assert_eq!(transition.elapsed_ms(clock.now()), 300);
    assert!(transition.is_finished(clock.now()));
}

#[test]
fn recording_lifecycle_with_fake_sink_and_manual_clock() {
    let clock = Arc::new(ManualClock::new(Instant::now()));
    let fake = camerino_testkit::FakeOutputBackend::new();
    let mut backend: Box<dyn OutputBackend> = Box::new(fake.clone());
    let profile = Profile::default();
    let start = backend
        .start_recording(
            &profile,
            vec![("mic".to_string(), "Microphone".to_string())],
            clock.clone(),
        )
        .unwrap();
    let OutputKind::Recording { path } = &start.kind;
    let path = path.clone();
    let conversion = start.conversion;
    let mut handle = RecordingHandle {
        kind: start.kind,
        mode: RecordingMode::Own(OwnRecordingState::new(clock.now())),
        conversion,
        clock: clock.clone(),
    };

    clock.advance(Duration::from_secs(2));
    assert_eq!(handle.elapsed(), Duration::from_secs(2));
    assert!(!handle.is_paused());

    assert!(backend.pause_recording().unwrap().is_none());
    if let RecordingMode::Own(state) = &mut handle.mode {
        state.pause(clock.now());
    }
    assert!(handle.is_paused());
    clock.advance(Duration::from_secs(3));
    assert_eq!(handle.elapsed(), Duration::from_secs(2));

    assert!(backend
        .resume_recording(&profile, Vec::new(), clock.clone())
        .unwrap()
        .is_none());
    if let RecordingMode::Own(state) = &mut handle.mode {
        state.resume(clock.now());
    }
    assert!(!handle.is_paused());
    clock.advance(Duration::from_secs(1));
    assert_eq!(handle.elapsed(), Duration::from_secs(3));

    let frame = VideoFrame::new(vec![0u8; 16]);
    assert!(backend.send_video(&conversion, frame));
    assert_eq!(fake.with_state(|s| s.recording.as_ref().unwrap().frames), 1);
    assert_eq!(backend.stop_recording().unwrap(), Some(path));
    assert_eq!(
        fake.with_state(|s| (
            s.recording_starts,
            s.recording_pauses,
            s.recording_resumes,
            s.recording_stops
        )),
        (1, 1, 1, 1)
    );
}

#[test]
fn stream_reconnect_and_adaptive_use_manual_clock_and_fake_sink() {
    let clock = Arc::new(ManualClock::new(Instant::now()));
    let fake = camerino_testkit::FakeOutputBackend::new();
    let mut backend: Box<dyn OutputBackend> = Box::new(fake.clone());
    let profile = Profile::default();
    let start = backend
        .start_stream(&profile, "key", clock.clone())
        .unwrap();
    let mut handle = StreamHandle {
        key: "key".to_string(),
        clock: clock.clone(),
        started_at: clock.now(),
        phase: StreamPhase::Live,
        sink_present: true,
        audio_sink_id: None,
        stall_timeout: start.stall_timeout,
        ladder: vec![6000, 4200, 3000],
        rung: 0,
        audio_bitrate_kbps: 160,
        pressure_since: None,
        stable_since: None,
        adjust_retry_at: None,
        conversion: start.conversion,
    };
    assert_eq!(handle.elapsed(), Duration::ZERO);
    clock.advance(Duration::from_secs(2));
    assert_eq!(handle.elapsed(), Duration::from_secs(2));

    let now = clock.now();
    assert_eq!(
        handle.update_adaptive(now, true, false, true, false, true),
        AdaptiveDecision::None
    );
    clock.advance(Duration::from_secs(2));
    assert_eq!(
        handle.update_adaptive(clock.now(), true, false, true, false, true),
        AdaptiveDecision::Down { immediate: false }
    );

    let bitrate_txs = backend
        .change_stream_bitrate(&profile, "key", 4200, true)
        .unwrap();
    assert!(bitrate_txs.is_some());
    assert_eq!(fake.with_state(|s| s.bitrate_changes.clone()), vec![4200]);
    handle.rung = 1;
    assert_eq!(handle.bitrate_kbps(), 4200);
    assert_eq!(handle.total_bitrate_kbps(), 4360);

    fake.push_stream_signals(Err("connection lost".to_string()));
    assert!(backend
        .stream_signals(clock.now(), Duration::from_secs(5))
        .is_err());
    let now = clock.now();
    assert!(handle.note_lost(now, true).is_none());
    assert!(handle.is_reconnecting());
    assert!(!handle.reconnect_due(now));
    clock.advance(Duration::from_secs(1));
    assert!(handle.reconnect_due(clock.now()));
    let delay = handle.note_reconnect_failed(clock.now());
    assert_eq!(delay, Duration::from_secs(2));
    clock.advance(Duration::from_secs(1));
    assert!(!handle.reconnect_due(clock.now()));
    clock.advance(Duration::from_secs(1));
    assert!(handle.reconnect_due(clock.now()));
    handle.note_reconnected();
    assert!(!handle.is_reconnecting());
    backend.stop_stream(&profile, false, true).unwrap();
    assert_eq!(
        fake.with_state(|s| (s.stream_starts, s.stream_stops)),
        (1, 1)
    );
}

#[test]
fn render_scene_chroma_key_reveals_lower_placement() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let red_kind = SourceKind::SolidColor {
        color: "#ff0000".into(),
    };
    let green_kind = SourceKind::SolidColor {
        color: "#00ff00".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-red", "Red", red_kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("src-green", "Green", green_kind.clone()));
    let mut lower = SourcePlacement::new("src-red", &red_kind, 160, 90);
    lower.x = 20.0;
    lower.y = 10.0;
    lower.w = 80.0;
    lower.h = 60.0;
    let mut upper = SourcePlacement::new("src-green", &green_kind, 160, 90);
    upper.x = 20.0;
    upper.y = 10.0;
    upper.w = 80.0;
    upper.h = 60.0;
    upper.filters.push(VideoFilterConfig::new_chroma_key());
    profile.scenes[0].placements.push(lower);
    profile.scenes[0].placements.push(upper);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let center = pixel(60, 40);
    assert!(
        center[0] > 240 && center[1] < 15 && center[2] < 15,
        "keyed content should reveal lower red placement {center:?}"
    );
}

#[test]
fn render_scene_color_correction_adjusts_solid_color_content() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::SolidColor {
        color: "#808080".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Gray", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 20.0;
    placement.y = 10.0;
    placement.w = 80.0;
    placement.h = 60.0;
    placement.filters.push(VideoFilterConfig::ColorCorrection {
        enabled: true,
        brightness: 20.0,
        contrast: 0.0,
        saturation: 100.0,
        hue: 0.0,
        gamma: 1.0,
    });
    profile.scenes[0].placements.push(placement);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let i = (40 * 160 + 60) * 4;
    let center = [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]];
    assert!(
        center[0] > 160 && center[0] < 200 && (center[0] as i32 - center[1] as i32).abs() <= 2,
        "brightness should lift the solid gray {center:?}"
    );
}

#[test]
fn render_scene_backdrop_blur_softens_lower_placement_inside_frame() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let red_kind = SourceKind::SolidColor {
        color: "#ff0000".into(),
    };
    let blue_kind = SourceKind::SolidColor {
        color: "#0000ff".into(),
    };
    let missing_kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-red", "Red", red_kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("src-blue", "Blue", blue_kind.clone()));
    profile.sources.push(SourceConfig::new(
        "src-upper",
        "Upper",
        missing_kind.clone(),
    ));
    let mut top = SourcePlacement::new("src-red", &red_kind, 160, 90);
    top.x = 0.0;
    top.y = 0.0;
    top.w = 160.0;
    top.h = 45.0;
    let mut bottom = SourcePlacement::new("src-blue", &blue_kind, 160, 90);
    bottom.x = 0.0;
    bottom.y = 45.0;
    bottom.w = 160.0;
    bottom.h = 45.0;
    let mut upper = SourcePlacement::new("src-upper", &missing_kind, 160, 90);
    upper.x = 40.0;
    upper.y = 10.0;
    upper.w = 80.0;
    upper.h = 70.0;
    upper.backdrop_filters.push(BackdropFilterConfig::Blur {
        enabled: true,
        radius: 20.0,
    });
    profile.scenes[0].placements.push(top);
    profile.scenes[0].placements.push(bottom);
    profile.scenes[0].placements.push(upper);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let edge = pixel(80, 45);
    assert!(
        edge[0] > 70 && edge[2] > 70,
        "backdrop blur should mix top red and bottom blue at the boundary {edge:?}"
    );
    let upper_band = pixel(80, 18);
    assert!(
        upper_band[0] > 200 && upper_band[2] < 40,
        "blurred backdrop should preserve top red away from the edge {upper_band:?}"
    );
    let outside = pixel(20, 18);
    assert!(
        outside[0] > 240 && outside[2] < 15,
        "outside the placement frame the lower placement stays sharp {outside:?}"
    );
}

#[test]
fn render_scene_backdrop_color_correction_clips_corners_opacity_and_disable() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let gray_kind = SourceKind::SolidColor {
        color: "#808080".into(),
    };
    let missing_kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-gray", "Gray", gray_kind.clone()));
    profile.sources.push(SourceConfig::new(
        "src-upper",
        "Upper",
        missing_kind.clone(),
    ));
    let mut lower = SourcePlacement::new("src-gray", &gray_kind, 160, 90);
    lower.x = 0.0;
    lower.y = 0.0;
    lower.w = 160.0;
    lower.h = 90.0;
    let mut upper = SourcePlacement::new("src-upper", &missing_kind, 160, 90);
    upper.x = 40.0;
    upper.y = 20.0;
    upper.w = 80.0;
    upper.h = 50.0;
    upper.corner_radius = 25.0;
    upper.opacity = 0.5;
    upper
        .backdrop_filters
        .push(BackdropFilterConfig::ColorCorrection {
            enabled: true,
            brightness: 100.0,
            contrast: 0.0,
            saturation: 100.0,
            hue: 0.0,
            gamma: 1.0,
        });
    profile.scenes[0].placements.push(lower);
    profile.scenes[0].placements.push(upper);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    let read_pixel = |x: usize, y: usize| -> [u8; 4] {
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    engine.render_scene(&scene, &dst, 1.0);
    let center = read_pixel(80, 45);
    assert!(
        center[0] > 175 && center[0] < 210 && (center[0] as i32 - center[1] as i32).abs() <= 3,
        "brightened backdrop at half opacity should be light gray {center:?}"
    );
    let corner = read_pixel(40, 20);
    assert!(
        (corner[0] as i32 - 128).abs() <= 3,
        "rounded corner should keep the untouched lower gray {corner:?}"
    );

    let mut disabled_scene = scene.clone();
    disabled_scene.placements[1].backdrop_filters[0].set_enabled(false);
    engine.render_scene(&disabled_scene, &dst, 1.0);
    let plain = read_pixel(80, 45);
    assert!(
        (plain[0] as i32 - 128).abs() <= 3,
        "disabled backdrop chain should leave the lower placement unchanged {plain:?}"
    );
    disabled_scene.placements[1].backdrop_filters.clear();
    engine.render_scene(&disabled_scene, &dst, 1.0);
    let empty = read_pixel(80, 45);
    assert!(
        (empty[0] as i32 - 128).abs() <= 3,
        "empty backdrop chain should leave the lower placement unchanged {empty:?}"
    );
}

#[test]
fn render_scene_backdrop_filters_paint_under_fill_and_content() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let gray_kind = SourceKind::SolidColor {
        color: "#808080".into(),
    };
    let missing_kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    let green_kind = SourceKind::SolidColor {
        color: "#00ff0080".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-gray", "Gray", gray_kind.clone()));
    profile.sources.push(SourceConfig::new(
        "src-upper",
        "Upper",
        missing_kind.clone(),
    ));
    profile.sources.push(SourceConfig::new(
        "src-content",
        "Content",
        green_kind.clone(),
    ));
    let mut lower = SourcePlacement::new("src-gray", &gray_kind, 160, 90);
    lower.x = 0.0;
    lower.y = 0.0;
    lower.w = 160.0;
    lower.h = 90.0;
    let mut fill_upper = SourcePlacement::new("src-upper", &missing_kind, 160, 90);
    fill_upper.x = 20.0;
    fill_upper.y = 10.0;
    fill_upper.w = 50.0;
    fill_upper.h = 70.0;
    fill_upper.fill_enabled = true;
    fill_upper.fill_color = "#ff000080".into();
    fill_upper
        .backdrop_filters
        .push(BackdropFilterConfig::new_color_correction());
    if let BackdropFilterConfig::ColorCorrection { brightness, .. } =
        &mut fill_upper.backdrop_filters[0]
    {
        *brightness = 100.0;
    }
    let mut content_upper = SourcePlacement::new("src-content", &green_kind, 160, 90);
    content_upper.x = 90.0;
    content_upper.y = 10.0;
    content_upper.w = 50.0;
    content_upper.h = 70.0;
    content_upper
        .backdrop_filters
        .push(BackdropFilterConfig::ColorCorrection {
            enabled: true,
            brightness: 100.0,
            contrast: 0.0,
            saturation: 100.0,
            hue: 0.0,
            gamma: 1.0,
        });
    profile.scenes[0].placements.push(lower);
    profile.scenes[0].placements.push(fill_upper);
    profile.scenes[0].placements.push(content_upper);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let fill_px = pixel(45, 45);
    assert!(
        fill_px[0] > 240 && fill_px[1] > 90 && fill_px[1] < 170 && fill_px[2] > 90,
        "translucent red Fill should tint the brightened backdrop {fill_px:?}"
    );
    let content_px = pixel(115, 45);
    assert!(
        content_px[1] > 235 && content_px[0] > 90 && content_px[0] < 170,
        "translucent content should draw over the brightened backdrop {content_px:?}"
    );
}

#[test]
fn render_scene_rotates_backdrop_filter_clip() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let gray_kind = SourceKind::SolidColor {
        color: "#808080".into(),
    };
    let missing_kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-gray", "Gray", gray_kind.clone()));
    profile.sources.push(SourceConfig::new(
        "src-upper",
        "Upper",
        missing_kind.clone(),
    ));
    let mut lower = SourcePlacement::new("src-gray", &gray_kind, 160, 90);
    lower.x = 0.0;
    lower.y = 0.0;
    lower.w = 160.0;
    lower.h = 90.0;
    let mut upper = SourcePlacement::new("src-upper", &missing_kind, 160, 90);
    upper.x = 40.0;
    upper.y = 20.0;
    upper.w = 80.0;
    upper.h = 40.0;
    upper.rotation = 90.0;
    upper
        .backdrop_filters
        .push(BackdropFilterConfig::new_color_correction());
    if let BackdropFilterConfig::ColorCorrection { brightness, .. } = &mut upper.backdrop_filters[0]
    {
        *brightness = 100.0;
    }
    profile.scenes[0].placements.push(lower);
    profile.scenes[0].placements.push(upper);
    let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let inside = pixel(80, 10);
    assert!(
        inside[0] > 235 && inside[1] > 235 && inside[2] > 235,
        "rotated backdrop filter should brighten inside the rotated frame {inside:?}"
    );
    let outside = pixel(45, 40);
    assert!(
        (110..=145).contains(&outside[0])
            && (110..=145).contains(&outside[1])
            && (110..=145).contains(&outside[2]),
        "unrotated footprint should stay outside the rotated backdrop clip {outside:?}"
    );
}

#[test]
fn gl_filter_normalize_flips_swizzles_and_premultiplies() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let vertical = gl.texture_create(1, 2, &[255, 0, 0, 255, 0, 0, 255, 255]);
    let dst = gl.target_new(1, 2);
    gl.filter_normalize(&dst, vertical, 0);
    let mut buf = vec![0u8; 2 * 4];
    assert!(gl.read_target(&dst, &mut buf));
    assert_eq!(&buf[0..4], &[255, 0, 0, 255], "top row should stay on top");
    assert_eq!(
        &buf[4..8],
        &[0, 0, 255, 255],
        "bottom row should stay on the bottom"
    );

    let swizzled = gl.texture_create(1, 1, &[10, 20, 200, 255]);
    let one = gl.target_new(1, 1);
    gl.filter_normalize(&one, swizzled, FLAG_SWIZZLE);
    let mut px = vec![0u8; 4];
    assert!(gl.read_target(&one, &mut px));
    assert_eq!(px, vec![200, 20, 10, 255]);

    let straight = gl.texture_create(1, 1, &[100, 100, 100, 128]);
    gl.filter_normalize(&one, straight, 0);
    assert!(gl.read_target(&one, &mut px));
    assert_eq!(px[3], 128);
    assert!((px[0] as i32 - 50).abs() <= 1 && px[0] == px[1] && px[1] == px[2]);
}

#[test]
fn gl_blur_filter_softens_hard_edge() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let src = gl.target_new(8, 1);
    let dst = gl.target_new(8, 1);
    gl.bind_target(Some(&src));
    gl.clear(0.0, 0.0, 0.0, 1.0);
    gl.draw_rect(&src, 0.0, 0.0, 4.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0);
    gl.draw_rect(&src, 4.0, 0.0, 4.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0);
    gl.filter_blur(&dst, &src, 2.0, false);
    let mut buf = vec![0u8; 8 * 4];
    assert!(gl.read_target(&dst, &mut buf));
    let pixel = |x: usize| {
        let i = x * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let left = pixel(3);
    let right = pixel(4);
    assert!(
        left[0] > 150 && left[2] > 30,
        "left edge of blur should mix blue into red {left:?}"
    );
    assert!(
        right[2] > 150 && right[0] > 30,
        "right edge of blur should mix red into blue {right:?}"
    );
}

#[test]
fn downscale_to_model_rgb_resizes_respects_channel_order_and_average_luma() {
    let mediapipe = camerino_vision::Model::MediaPipe;
    let rgba_red = [255u8, 0, 0, 255, 255, 0, 0, 255];
    let (rgb, luma) =
        background::downscale_to_model_rgb(&rgba_red, 2, 1, false, mediapipe).unwrap();
    assert_eq!(rgb.len(), camerino_vision::RGB_BYTES);
    assert!(rgb[0] > 250 && rgb[1] < 5 && rgb[2] < 5);
    assert!(luma > 0.2 && luma < 0.23, "luma was {luma}");

    let bgra_red = [0u8, 0, 255, 255, 0, 0, 255, 255];
    let (rgb, _) = background::downscale_to_model_rgb(&bgra_red, 2, 1, true, mediapipe).unwrap();
    assert!(rgb[0] > 250 && rgb[1] < 5 && rgb[2] < 5);

    let width = 512u32;
    let height = 288u32;
    let mut split = vec![0u8; (width * height * 4) as usize];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let i = (y * width as usize + x) * 4;
            let v = if x < 256 { 255 } else { 0 };
            split[i] = v;
            split[i + 1] = v;
            split[i + 2] = v;
            split[i + 3] = 255;
        }
    }
    for (model, out_w, out_h) in [
        (
            camerino_vision::Model::MediaPipe,
            camerino_vision::INPUT_WIDTH as usize,
            camerino_vision::INPUT_HEIGHT as usize,
        ),
        (
            camerino_vision::Model::ModNet,
            camerino_vision::MODNET_INPUT_WIDTH as usize,
            camerino_vision::MODNET_INPUT_HEIGHT as usize,
        ),
    ] {
        let (rgb, luma) =
            background::downscale_to_model_rgb(&split, width, height, false, model).unwrap();
        assert_eq!(rgb.len(), model.rgb_bytes());
        let left = (out_h / 2 * out_w + out_w / 4) * 3;
        let right = (out_h / 2 * out_w + out_w * 3 / 4) * 3;
        assert!(rgb[left] > 240 && rgb[right] < 15);
        assert!(luma > 0.47 && luma < 0.53, "luma was {luma}");
    }
}

#[test]
fn background_removal_modnet_switches_model_and_produces_mask_when_installed() {
    let _gl_guard = gl_test_lock();
    if !camerino_vision::modnet_model_present() {
        return;
    }
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    let bg_kind = SourceKind::SolidColor {
        color: "#ff00ff".into(),
    };
    let cam_kind = SourceKind::Camera {
        node_id: 1,
        node_name: "fake-camera".into(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig {
            enabled: true,
            model: camerino_model::config::BackgroundRemovalModel::ModNet,
            feather: 0.0,
            smoothing: 0.0,
        },
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("cam", "Camera", cam_kind.clone()));
    let mut bg = SourcePlacement::new("bg", &bg_kind, 160, 90);
    bg.w = 160.0;
    bg.h = 90.0;
    let mut cam = SourcePlacement::new("cam", &cam_kind, 160, 90);
    cam.w = 160.0;
    cam.h = 90.0;
    profile.scenes[0].placements.push(bg);
    profile.scenes[0].placements.push(cam);

    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let clock = Arc::new(ManualClock::new(Instant::now()));
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        clock,
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/person_256x144.png");
    let image = camerino_render::render_util::load_image(path).expect("test image");
    capture.emit_cpu_frame(
        &image.rgba,
        image.width,
        image.height,
        (image.width * 4) as i32,
        1,
    );
    engine.gl.make_current();
    let wait_for_mask = |engine: &mut Engine, want_model: camerino_vision::Model| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            engine.upload_pending_frames();
            let ready = engine.sources.get("cam").is_some_and(|rt| {
                rt.background.mask_texture != 0
                    && rt.background.mask_width == want_model.mask_width()
                    && rt.background.mask_height == want_model.mask_height()
            });
            if ready {
                break;
            }
            if Instant::now() > deadline {
                panic!(
                    "mask for {want_model:?} was not produced; status={:?}",
                    engine.background_removal_status("cam")
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for_mask(&mut engine, camerino_vision::Model::ModNet);
    assert_eq!(engine.background_removal_status("cam"), None);

    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let corner = [buf[0], buf[1], buf[2], buf[3]];
    assert!(
        corner[0] > 200 && corner[2] > 200 && corner[1] < 60,
        "MODNet background corner should reveal the magenta placement {corner:?}"
    );
    let center_i = (45 * 160 + 80) * 4;
    let center = [
        buf[center_i],
        buf[center_i + 1],
        buf[center_i + 2],
        buf[center_i + 3],
    ];
    assert!(
        !(center[0] > 200 && center[2] > 200 && center[1] < 60),
        "MODNet person center should remain visible over the background {center:?}"
    );

    let mut switched = engine.profile.clone();
    if let Some(source) = switched
        .sources
        .iter_mut()
        .find(|source| source.id == "cam")
    {
        if let SourceKind::Camera {
            background_removal, ..
        } = &mut source.kind
        {
            background_removal.model = camerino_model::config::BackgroundRemovalModel::MediaPipe;
        }
    }
    engine.apply_profile(&switched);
    wait_for_mask(&mut engine, camerino_vision::Model::MediaPipe);
    assert_eq!(engine.background_removal_status("cam"), None);
}

#[test]
fn background_removal_modnet_download_failure_reports_error_without_retrying() {
    let _gl_guard = gl_test_lock();
    struct ModelsDirGuard(Option<String>);
    impl Drop for ModelsDirGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(value) => std::env::set_var("CAMERINO_MODELS_DIR", value),
                None => std::env::remove_var("CAMERINO_MODELS_DIR"),
            }
        }
    }
    let _guard = ModelsDirGuard(std::env::var("CAMERINO_MODELS_DIR").ok());
    std::env::set_var("CAMERINO_MODELS_DIR", "/dev/null/camerino-models-no-dir");

    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    let cam_kind = SourceKind::Camera {
        node_id: 1,
        node_name: "fake-camera".into(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig {
            enabled: true,
            model: camerino_model::config::BackgroundRemovalModel::ModNet,
            feather: 0.0,
            smoothing: 0.0,
        },
    };
    profile
        .sources
        .push(SourceConfig::new("cam", "Camera", cam_kind.clone()));
    profile.scenes[0]
        .placements
        .push(SourcePlacement::new("cam", &cam_kind, 160, 90));
    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let clock = Arc::new(ManualClock::new(Instant::now()));
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        clock,
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture,
    ) else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        engine.check_background_errors();
        let status = engine.background_removal_status("cam");
        if let Some(status) = status {
            if status.contains("Failed to download MODNet model") {
                assert!(!engine.background_removal_downloading("cam"));
                assert!(
                    engine.events.iter().any(|event| matches!(
                        event,
                        EngineEvent::Error(message)
                            if message.contains("Background Removal 'Camera'")
                                && message.contains("Failed to download MODNet model")
                    )),
                    "download failure should emit an engine error toast: {:?}",
                    engine.events
                );
                break;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "MODNet download failure was not reported; status={:?}",
                engine.background_removal_status("cam")
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let event_count = engine.events.len();
    for _ in 0..5 {
        engine.check_background_errors();
    }
    assert_eq!(
        engine.events.len(),
        event_count,
        "failure must not retry in a loop"
    );
}

#[test]
fn gl_background_removal_mask_shader_aligns_and_emaps() {
    let _gl_guard = gl_test_lock();
    let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
        "/dev/dri/renderD129"
    } else {
        "/dev/dri/renderD128"
    };
    let Ok(gl) = GlEngine::new(render_node) else {
        return;
    };
    gl.make_current();
    let src_tex = gl.texture_create(1, 2, &[255, 0, 0, 255, 0, 0, 255, 255]);
    let src = gl.target_new(1, 2);
    gl.filter_normalize(&src, src_tex, 0);
    let dst = gl.target_new(1, 2);
    let mask_w = camerino_vision::MASK_WIDTH;
    let mask_h = camerino_vision::MASK_HEIGHT;
    let mut raw = vec![0u8; (mask_w * mask_h) as usize];
    let half = (mask_h / 2) as usize;
    for y in half..mask_h as usize {
        for x in 0..mask_w as usize {
            raw[y * mask_w as usize + x] = 255;
        }
    }
    let raw_mask = gl.texture_create_r8(mask_w, mask_h, &raw);
    let mask_a = gl.target_new_format(mask_w, mask_h, TARGET_R8).unwrap();
    let mask_b = gl.target_new_format(mask_w, mask_h, TARGET_R8).unwrap();
    gl.filter_mask_ema(&mask_a, &src, raw_mask, mask_b.texture_id(), 1.0, true);
    gl.filter_apply_mask(&dst, &src, mask_a.texture_id(), 0.0);
    let mut buf = vec![0u8; 2 * 4];
    assert!(gl.read_target(&dst, &mut buf));
    assert!(
        buf[3] < 10,
        "top row (raw mask top = background) should be transparent {buf:?}"
    );
    assert!(
        buf[7] > 240,
        "bottom row (raw mask bottom = foreground) should stay opaque {buf:?}"
    );

    let all_fg = vec![255u8; (mask_w * mask_h) as usize];
    let raw_all = gl.texture_create_r8(mask_w, mask_h, &all_fg);
    gl.filter_mask_ema(&mask_b, &src, raw_all, mask_a.texture_id(), 0.5, false);
    gl.filter_apply_mask(&dst, &src, mask_b.texture_id(), 100.0);
    assert!(gl.read_target(&dst, &mut buf));
    assert!(
        buf[3] > 100 && buf[3] < 160,
        "EMA should blend previous background toward new foreground {buf:?}"
    );
    assert!(buf[7] > 240, "EMA bottom should remain foreground {buf:?}");

    gl.texture_destroy(raw_all);
    gl.texture_destroy(raw_mask);
    gl.texture_destroy(src_tex);
}

#[test]
fn background_removal_camera_cuts_out_person_and_uses_cpu_capture() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    profile.studio_mode = false;
    let bg_kind = SourceKind::SolidColor {
        color: "#ff00ff".into(),
    };
    let cam_kind = SourceKind::Camera {
        node_id: 1,
        node_name: "fake-camera".into(),
        format: None,
        controls: Default::default(),
        background_removal: BackgroundRemovalConfig {
            enabled: true,
            model: Default::default(),
            feather: 0.0,
            smoothing: 0.0,
        },
    };
    profile
        .sources
        .push(SourceConfig::new("bg", "BG", bg_kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("cam", "Camera", cam_kind.clone()));
    let mut bg = SourcePlacement::new("bg", &bg_kind, 160, 90);
    bg.x = 0.0;
    bg.y = 0.0;
    bg.w = 160.0;
    bg.h = 90.0;
    let mut cam = SourcePlacement::new("cam", &cam_kind, 160, 90);
    cam.x = 0.0;
    cam.y = 0.0;
    cam.w = 160.0;
    cam.h = 90.0;
    profile.scenes[0].placements.push(bg);
    profile.scenes[0].placements.push(cam);

    let capture = Arc::new(camerino_testkit::FakeCaptureBackend::new());
    let clock = Arc::new(ManualClock::new(Instant::now()));
    let Ok(mut engine) = Engine::new_with_deps(
        profile,
        PreviewConfig::default(),
        clock,
        Box::new(camerino_testkit::FakeOutputBackend::new()),
        capture.clone(),
    ) else {
        return;
    };
    let request = capture.last_request().expect("camera capture request");
    assert!(
        request.modifiers.is_empty(),
        "background removal should negotiate CPU capture formats"
    );
    assert_eq!(capture.starts(), 1);

    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/person_256x144.png");
    let image = camerino_render::render_util::load_image(path).expect("test image");
    capture.emit_cpu_frame(
        &image.rgba,
        image.width,
        image.height,
        (image.width * 4) as i32,
        1,
    );
    engine.gl.make_current();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        engine.upload_pending_frames();
        let ready = engine
            .sources
            .get("cam")
            .is_some_and(|rt| rt.background.mask_texture != 0);
        if ready {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "mask was not produced; status={:?}",
                engine.background_removal_status("cam")
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = engine.has_pending_frames();
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let corner = pixel(2, 2);
    assert!(
        corner[0] > 200 && corner[2] > 200 && corner[1] < 60,
        "background corner should reveal the magenta placement {corner:?}"
    );
    let center = pixel(80, 45);
    assert!(
        !(center[0] > 200 && center[2] > 200 && center[1] < 60),
        "person center should remain visible over the background {center:?}"
    );

    // Disabling the Camera setting stops the worker and restores DMA-BUF negotiation.
    let mut disabled = engine.profile.clone();
    if let Some(source) = disabled
        .sources
        .iter_mut()
        .find(|source| source.id == "cam")
    {
        if let SourceKind::Camera {
            background_removal, ..
        } = &mut source.kind
        {
            background_removal.enabled = false;
        }
    }
    engine.apply_profile(&disabled);
    let restored = capture.last_request().expect("restored capture request");
    assert!(
        !restored.modifiers.is_empty(),
        "disabling background removal should restore DMA-BUF capture"
    );
    assert_eq!(engine.background_removal_status("cam"), None);
}

#[test]
fn render_scene_placement_flip_mirrors_content_in_both_paths() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Quadrants", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 0.0;
    placement.y = 0.0;
    placement.w = 160.0;
    placement.h = 90.0;
    placement.scale_filter = ScaleFilter::Nearest;
    profile.scenes[0].placements.push(placement.clone());
    let Ok(mut engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    engine.gl.make_current();
    let pixels = [
        255u8, 0, 0, 255, 0, 255, 0, 255, // red, green
        0, 0, 255, 255, 255, 255, 255, 255, // blue, white
    ];
    let texture = engine.gl.texture_create(2, 2, &pixels);
    let rt = engine.sources.get_mut("src-1").unwrap();
    rt.texture = SourceTexture::Texture {
        texture,
        width: 2,
        height: 2,
        flags: FLAG_OPAQUE,
    };
    let dst = engine.gl.target_new(160, 90);
    let render = |engine: &Engine, placement: &SourcePlacement| -> Vec<u8> {
        let mut scene = engine.profile.scenes[0].clone();
        scene.placements[0] = placement.clone();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        buf
    };
    let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let expectations = [
        (
            false,
            false,
            [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]],
        ),
        (
            true,
            false,
            [[0, 255, 0], [255, 0, 0], [255, 255, 255], [0, 0, 255]],
        ),
        (
            false,
            true,
            [[0, 0, 255], [255, 255, 255], [255, 0, 0], [0, 255, 0]],
        ),
        (
            true,
            true,
            [[255, 255, 255], [0, 0, 255], [0, 255, 0], [255, 0, 0]],
        ),
    ];
    for filtered in [false, true] {
        let mut base = placement.clone();
        if filtered {
            base.filters.push(VideoFilterConfig::new_color_correction());
        }
        for (flip_horizontal, flip_vertical, expected) in expectations {
            let mut p = base.clone();
            p.flip_horizontal = flip_horizontal;
            p.flip_vertical = flip_vertical;
            let buf = render(&engine, &p);
            let samples = [
                pixel(&buf, 40, 22),
                pixel(&buf, 120, 22),
                pixel(&buf, 40, 68),
                pixel(&buf, 120, 68),
            ];
            for (sample, expected_color) in samples.into_iter().zip(expected) {
                let matches =
                    (0..3).all(|c| (sample[c] as i32 - expected_color[c] as i32).abs() < 20);
                assert!(
                    matches && sample[3] > 250,
                    "filtered={filtered} flip_horizontal={flip_horizontal} \
                     flip_vertical={flip_vertical}: got {sample:?}, expected {expected_color:?}"
                );
            }
        }
    }
}

#[test]
fn placement_flip_mirrors_visible_crop_without_mutating_crop() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Strip", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 0.0;
    placement.y = 0.0;
    placement.w = 160.0;
    placement.h = 90.0;
    placement.crop_left = 1.0;
    placement.scale_filter = ScaleFilter::Nearest;
    profile.scenes[0].placements.push(placement.clone());
    let Ok(mut engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    engine.gl.make_current();
    let pixels = [
        255u8, 0, 0, 255, // red
        0, 255, 0, 255, // green
        0, 0, 255, 255, // blue
        255, 255, 255, 255, // white
    ];
    let texture = engine.gl.texture_create(4, 1, &pixels);
    let rt = engine.sources.get_mut("src-1").unwrap();
    rt.texture = SourceTexture::Texture {
        texture,
        width: 4,
        height: 1,
        flags: FLAG_OPAQUE,
    };
    let dst = engine.gl.target_new(160, 90);
    let render = |engine: &Engine, placement: &SourcePlacement| -> Vec<u8> {
        let mut scene = engine.profile.scenes[0].clone();
        scene.placements[0] = placement.clone();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        buf
    };
    let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let assert_rgb = |actual: [u8; 4], expected: [u8; 3], label: &str| {
        let matches = (0..3).all(|c| (actual[c] as i32 - expected[c] as i32).abs() < 20);
        assert!(matches, "{label}: got {actual:?}, expected {expected:?}");
    };
    let before = render(&engine, &placement);
    assert_rgb(pixel(&before, 25, 45), [0, 255, 0], "left before flip");
    assert_rgb(pixel(&before, 80, 45), [0, 0, 255], "center before flip");
    assert_rgb(
        pixel(&before, 135, 45),
        [255, 255, 255],
        "right before flip",
    );

    let mut flipped = placement.clone();
    flipped.toggle_flip_horizontal();
    assert_eq!(
        (flipped.crop_left, flipped.crop_right),
        (1.0, 0.0),
        "flip must leave crop edges untouched"
    );
    let after = render(&engine, &flipped);
    assert_rgb(pixel(&after, 25, 45), [255, 255, 255], "left after flip");
    assert_rgb(pixel(&after, 80, 45), [0, 0, 255], "center after flip");
    assert_rgb(pixel(&after, 135, 45), [0, 255, 0], "right after flip");
}

#[test]
fn render_scene_rotates_content_and_fill_geometry() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Strip", kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("src-fill", "Fill", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 80.0;
    placement.h = 40.0;
    placement.rotation = 90.0;
    placement.scale_filter = ScaleFilter::Nearest;
    profile.scenes[0].placements.push(placement);
    let mut fill = SourcePlacement::new("src-fill", &kind, 160, 90);
    fill.x = 40.0;
    fill.y = 20.0;
    fill.w = 80.0;
    fill.h = 40.0;
    fill.rotation = 90.0;
    fill.fill_enabled = true;
    fill.fill_color = "#0000ff".into();
    profile.scenes[0].placements.push(fill);
    let Ok(mut engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    engine.gl.make_current();
    let pixels = [
        255u8, 0, 0, 255, // red left
        0, 255, 0, 255, // green right
    ];
    let texture = engine.gl.texture_create(2, 1, &pixels);
    let rt = engine.sources.get_mut("src-1").unwrap();
    rt.texture = SourceTexture::Texture {
        texture,
        width: 2,
        height: 1,
        flags: FLAG_OPAQUE,
    };
    let dst = engine.gl.target_new(160, 90);
    let render = |engine: &Engine, index: usize| -> Vec<u8> {
        let mut scene = engine.profile.scenes[0].clone();
        let chosen = scene.placements[index].clone();
        scene.placements = vec![chosen];
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        buf
    };
    let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };

    let content = render(&engine, 0);
    let top = pixel(&content, 80, 15);
    assert!(
        top[0] > 240 && top[1] < 15 && top[2] < 15,
        "clockwise rotation should put the red left half on top {top:?}"
    );
    let bottom = pixel(&content, 80, 65);
    assert!(
        bottom[1] > 240 && bottom[0] < 20 && bottom[2] < 20,
        "clockwise rotation should put the green right half on bottom {bottom:?}"
    );
    let outside = pixel(&content, 45, 40);
    assert!(
        outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
        "rotated frame should not paint outside its footprint {outside:?}"
    );

    let filled = render(&engine, 1);
    let fill_inside = pixel(&filled, 80, 5);
    assert!(
        fill_inside[2] > 240 && fill_inside[0] < 15 && fill_inside[1] < 15,
        "fill should rotate with the placement frame {fill_inside:?}"
    );
    let fill_outside = pixel(&filled, 45, 40);
    assert!(
        fill_outside[0] < 15 && fill_outside[1] < 15 && fill_outside[2] < 15,
        "rotated fill should not cover the unrotated footprint {fill_outside:?}"
    );
}

#[test]
fn render_scene_rotates_drop_shadow_and_analytic_shadow_offsets() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-drop", "Cutout", kind.clone()));
    profile
        .sources
        .push(SourceConfig::new("src-shadow", "Shadow", kind.clone()));
    let mut drop = SourcePlacement::new("src-drop", &kind, 160, 90);
    drop.x = 40.0;
    drop.y = 20.0;
    drop.w = 80.0;
    drop.h = 50.0;
    drop.rotation = 90.0;
    drop.drop_shadow_enabled = true;
    drop.drop_shadow_color = "#0000ff".into();
    drop.drop_shadow_offset_x = 30.0;
    drop.drop_shadow_offset_y = 0.0;
    drop.drop_shadow_blur = 0.0;
    profile.scenes[0].placements.push(drop);
    let mut shadow = SourcePlacement::new("src-shadow", &kind, 160, 90);
    shadow.x = 40.0;
    shadow.y = 20.0;
    shadow.w = 80.0;
    shadow.h = 40.0;
    shadow.rotation = 90.0;
    shadow.fill_enabled = true;
    shadow.fill_color = "#00ff00".into();
    shadow.shadows.push(ShadowConfig {
        color: "#0000ff".into(),
        offset_x: 30.0,
        offset_y: 0.0,
        blur: 0.0,
        spread: 0.0,
        ..ShadowConfig::default()
    });
    profile.scenes[0].placements.push(shadow);
    let Ok(mut engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    engine.gl.make_current();
    let texture = engine.gl.texture_create(1, 1, &[0, 255, 0, 255]);
    let rt = engine.sources.get_mut("src-drop").unwrap();
    rt.texture = SourceTexture::Texture {
        texture,
        width: 1,
        height: 1,
        flags: FLAG_OPAQUE,
    };
    let dst = engine.gl.target_new(160, 90);
    let render = |engine: &Engine, index: usize| -> Vec<u8> {
        let mut scene = engine.profile.scenes[0].clone();
        let chosen = scene.placements[index].clone();
        scene.placements = vec![chosen];
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        buf
    };
    let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };

    let drop_buf = render(&engine, 0);
    let content = pixel(&drop_buf, 80, 10);
    assert!(
        content[1] > 240 && content[0] < 20 && content[2] < 20,
        "rotated content should stay in place {content:?}"
    );
    let drop_shadow = pixel(&drop_buf, 80, 88);
    assert!(
        drop_shadow[2] > 240 && drop_shadow[0] < 15 && drop_shadow[1] < 15,
        "drop shadow offset should rotate with the placement {drop_shadow:?}"
    );
    let old_offset = pixel(&drop_buf, 115, 45);
    assert!(
        old_offset[0] < 15 && old_offset[1] < 15 && old_offset[2] < 15,
        "unrotated shadow offset should be empty {old_offset:?}"
    );

    let shadow_buf = render(&engine, 1);
    let fill = pixel(&shadow_buf, 80, 40);
    assert!(
        fill[1] > 240 && fill[0] < 15 && fill[2] < 15,
        "rotated fill should stay in place {fill:?}"
    );
    let analytic = pixel(&shadow_buf, 80, 85);
    assert!(
        analytic[2] > 240 && analytic[0] < 15 && analytic[1] < 15,
        "analytic shadow offset should rotate with the placement {analytic:?}"
    );
    let old_analytic = pixel(&shadow_buf, 110, 40);
    assert!(
        old_analytic[0] < 15 && old_analytic[1] < 15 && old_analytic[2] < 15,
        "unrotated analytic shadow offset should be empty {old_analytic:?}"
    );
}

#[test]
fn render_scene_drop_shadow_follows_flipped_content_alpha() {
    let _gl_guard = gl_test_lock();
    let mut profile = Profile::default();
    profile.canvas.width = 160;
    profile.canvas.height = 90;
    profile.canvas.fps = 30;
    let kind = SourceKind::Image {
        path: "/nonexistent/camerino-missing.png".into(),
    };
    profile
        .sources
        .push(SourceConfig::new("src-1", "Cutout", kind.clone()));
    let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
    placement.x = 40.0;
    placement.y = 20.0;
    placement.w = 80.0;
    placement.h = 50.0;
    placement.scale_filter = ScaleFilter::Nearest;
    placement.flip_horizontal = true;
    placement.drop_shadow_enabled = true;
    placement.drop_shadow_color = "#0000ff".into();
    placement.drop_shadow_offset_x = 50.0;
    placement.drop_shadow_offset_y = 0.0;
    placement.drop_shadow_blur = 0.0;
    profile.scenes[0].placements.push(placement);
    let Ok(mut engine) = Engine::new(profile, PreviewConfig::default()) else {
        return;
    };
    let pixels = [
        0u8, 255, 0, 255, // opaque left half
        0, 0, 0, 0, // transparent right half
    ];
    let texture = engine.gl.texture_create(2, 1, &pixels);
    let rt = engine.sources.get_mut("src-1").unwrap();
    rt.texture = SourceTexture::Texture {
        texture,
        width: 2,
        height: 1,
        flags: 0,
    };
    let scene = engine.profile.scenes[0].clone();
    let dst = engine.gl.target_new(160, 90);
    engine.gl.make_current();
    engine.render_scene(&scene, &dst, 1.0);
    let mut buf = vec![0u8; 160 * 90 * 4];
    assert!(engine.gl.read_target(&dst, &mut buf));
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 160 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    let content = pixel(100, 45);
    assert!(
        content[1] > 240 && content[0] < 15 && content[2] < 15,
        "flipped opaque half should appear on the right {content:?}"
    );
    let cutout = pixel(60, 45);
    assert!(
        cutout[0] < 15 && cutout[1] < 15 && cutout[2] < 15,
        "flipped transparent half should reveal the canvas {cutout:?}"
    );
    let shadow = pixel(140, 45);
    assert!(
        shadow[2] > 240 && shadow[0] < 15 && shadow[1] < 15,
        "drop shadow should follow the flipped alpha {shadow:?}"
    );
}
