use crate::config::{
    AudioChannelConfig, Profile, SceneConfig, SourceConfig, SourceKind, SourcePlacement,
    TransitionsConfig,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Maximum number of undo steps kept per Profile.
pub const MAX_HISTORY_STEPS: usize = 100;
/// Consecutive edits of the same field within this window coalesce into one step.
pub const COALESCE_WINDOW: Duration = Duration::from_millis(600);

/// The undoable slice of a Profile.
///
/// Canvas, Studio Mode, Recording, Stream and engine-owned restore tokens are
/// intentionally excluded so Undo/Redo never reverts them.
#[derive(Clone, Debug, PartialEq)]
pub struct UndoableProfile {
    pub sources: Vec<SourceConfig>,
    pub scenes: Vec<SceneConfig>,
    pub audio_channels: Vec<AudioChannelConfig>,
    pub transitions: TransitionsConfig,
}

impl UndoableProfile {
    pub fn capture(profile: &Profile) -> Self {
        let mut snapshot = Self {
            sources: profile.sources.clone(),
            scenes: profile.scenes.clone(),
            audio_channels: profile.audio_channels.clone(),
            transitions: profile.transitions.clone(),
        };
        for source in &mut snapshot.sources {
            match &mut source.kind {
                SourceKind::Monitor { restore_token } | SourceKind::Window { restore_token } => {
                    *restore_token = None;
                }
                _ => {}
            }
        }
        snapshot
    }

    pub fn apply_to(&self, profile: &mut Profile, tokens: &HashMap<String, Option<String>>) {
        profile.sources = self.sources.clone();
        profile.scenes = self.scenes.clone();
        profile.audio_channels = self.audio_channels.clone();
        profile.transitions = self.transitions.clone();
        for source in &mut profile.sources {
            match &mut source.kind {
                SourceKind::Monitor { restore_token } | SourceKind::Window { restore_token } => {
                    *restore_token = tokens.get(&source.id).cloned().flatten();
                }
                _ => {}
            }
        }
    }
}

fn collect_profile_tokens(profile: &Profile, tokens: &mut HashMap<String, Option<String>>) {
    for source in &profile.sources {
        let restore_token = match &source.kind {
            SourceKind::Monitor { restore_token } | SourceKind::Window { restore_token } => {
                restore_token
            }
            _ => continue,
        };
        if let Some(token) = restore_token {
            tokens.insert(source.id.clone(), Some(token.clone()));
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    state: UndoableProfile,
    label: String,
}

#[derive(Clone, Debug)]
pub struct HistoryStep {
    pub label: String,
    pub before: UndoableProfile,
    pub after: UndoableProfile,
}

/// Per-Profile linear undo/redo history.
#[derive(Debug)]
pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    present: UndoableProfile,
    tokens: HashMap<String, Option<String>>,
    coalesce_key: Option<String>,
    coalesce_at: Option<Instant>,
    max_steps: usize,
}

impl History {
    pub fn new(profile: &Profile) -> Self {
        let mut tokens = HashMap::new();
        collect_profile_tokens(profile, &mut tokens);
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            present: UndoableProfile::capture(profile),
            tokens,
            coalesce_key: None,
            coalesce_at: None,
            max_steps: MAX_HISTORY_STEPS,
        }
    }

    pub fn reset(&mut self, profile: &Profile) {
        *self = Self::new(profile);
    }

    /// Records the latest engine-owned restore token for a Source.
    pub fn set_token(&mut self, source_id: &str, token: Option<String>) {
        self.tokens.insert(source_id.to_string(), token);
    }

    fn sync_tokens(&mut self, profile: &Profile) {
        collect_profile_tokens(profile, &mut self.tokens);
    }

    pub fn break_coalesce(&mut self) {
        self.coalesce_key = None;
        self.coalesce_at = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|entry| entry.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|entry| entry.label.as_str())
    }

    pub fn record(&mut self, profile: &Profile, label: &str, coalesce_key: Option<&str>) -> bool {
        self.record_at(profile, label, coalesce_key, Instant::now())
    }

    pub fn record_at(
        &mut self,
        profile: &Profile,
        label: &str,
        coalesce_key: Option<&str>,
        now: Instant,
    ) -> bool {
        self.sync_tokens(profile);
        let next = UndoableProfile::capture(profile);
        if next == self.present {
            return false;
        }
        let can_coalesce = coalesce_key.is_some()
            && self.coalesce_key.as_deref() == coalesce_key
            && self
                .coalesce_at
                .is_some_and(|at| now.saturating_duration_since(at) <= COALESCE_WINDOW)
            && !self.undo.is_empty();
        if can_coalesce {
            // A coalesced burst that returns to its starting value leaves no step.
            if self.undo.last().is_some_and(|entry| entry.state == next) {
                self.undo.pop();
                self.coalesce_key = None;
                self.coalesce_at = None;
            } else {
                self.coalesce_at = Some(now);
            }
        } else {
            self.undo.push(Entry {
                state: self.present.clone(),
                label: label.to_string(),
            });
            if self.undo.len() > self.max_steps {
                let overflow = self.undo.len() - self.max_steps;
                self.undo.drain(0..overflow);
            }
            self.coalesce_key = coalesce_key.map(str::to_string);
            self.coalesce_at = coalesce_key.map(|_| now);
        }
        self.present = next;
        self.redo.clear();
        true
    }

    pub fn undo(&mut self, profile: &Profile) -> Option<HistoryStep> {
        self.sync_tokens(profile);
        let entry = self.undo.pop()?;
        let before = std::mem::replace(&mut self.present, entry.state.clone());
        self.redo.push(Entry {
            state: before.clone(),
            label: entry.label.clone(),
        });
        self.break_coalesce();
        Some(HistoryStep {
            label: entry.label,
            before,
            after: entry.state,
        })
    }

    pub fn redo(&mut self, profile: &Profile) -> Option<HistoryStep> {
        self.sync_tokens(profile);
        let entry = self.redo.pop()?;
        let before = std::mem::replace(&mut self.present, entry.state.clone());
        self.undo.push(Entry {
            state: before.clone(),
            label: entry.label.clone(),
        });
        if self.undo.len() > self.max_steps {
            let overflow = self.undo.len() - self.max_steps;
            self.undo.drain(0..overflow);
        }
        self.break_coalesce();
        Some(HistoryStep {
            label: entry.label,
            before,
            after: entry.state,
        })
    }

    pub fn apply_step(&self, profile: &mut Profile, step: &HistoryStep) {
        step.after.apply_to(profile, &self.tokens);
    }
}

/// Context to reveal after an Undo/Redo so the change is visible.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeFocus {
    /// Affected Scene ids, in Profile order (or the removed Scene id last).
    pub scenes: Vec<String>,
    /// Source or Source Placement touched by the step, if any.
    pub source_id: Option<String>,
    /// Audio Channel touched by the step, if any.
    pub channel_id: Option<String>,
}

fn placement_diff_source(before: &[SourcePlacement], after: &[SourcePlacement]) -> Option<String> {
    let common = before.len().min(after.len());
    for i in 0..common {
        if before[i] != after[i] {
            return Some(after[i].source_id.clone());
        }
    }
    if after.len() > before.len() {
        return Some(after[common].source_id.clone());
    }
    if before.len() > after.len() {
        return Some(before[common].source_id.clone());
    }
    None
}

/// Derives which Scene, Source and Audio Channel an Undo/Redo step touches.
pub fn diff_focus(before: &UndoableProfile, after: &UndoableProfile) -> ChangeFocus {
    let mut scenes: Vec<String> = Vec::new();
    let add_scene = |scenes: &mut Vec<String>, id: &str| {
        if !scenes.iter().any(|existing| existing == id) {
            scenes.push(id.to_string());
        }
    };
    let mut source_id: Option<String> = None;

    let mut scene_ids: Vec<&str> = after.scenes.iter().map(|s| s.id.as_str()).collect();
    for scene in &before.scenes {
        if !scene_ids.contains(&scene.id.as_str()) {
            scene_ids.push(scene.id.as_str());
        }
    }
    for sid in scene_ids {
        let old = before.scenes.iter().find(|s| s.id == sid);
        let new = after.scenes.iter().find(|s| s.id == sid);
        match (old, new) {
            (None, Some(_)) | (Some(_), None) => add_scene(&mut scenes, sid),
            (Some(old), Some(new)) => {
                let moved = before.scenes.iter().position(|s| s.id == sid)
                    != after.scenes.iter().position(|s| s.id == sid);
                if old.name != new.name || old.placements != new.placements || moved {
                    add_scene(&mut scenes, sid);
                    if source_id.is_none() && old.placements != new.placements {
                        source_id = placement_diff_source(&old.placements, &new.placements);
                    }
                }
            }
            (None, None) => {}
        }
    }

    // Source definition changes that do not show up as a Scene Placement change
    // (for example renaming a Source shared by several Scenes).
    let mut changed_source: Option<String> = None;
    for source in &after.sources {
        match before.sources.iter().find(|s| s.id == source.id) {
            Some(old) if old == source => {}
            _ => {
                changed_source = Some(source.id.clone());
                break;
            }
        }
    }
    if changed_source.is_none() {
        for source in &before.sources {
            if !after.sources.iter().any(|s| s.id == source.id) {
                changed_source = Some(source.id.clone());
                break;
            }
        }
    }
    if source_id.is_none() {
        if let Some(sid) = changed_source {
            if !after.scenes.iter().any(|scene| {
                scene
                    .placements
                    .iter()
                    .any(|placement| placement.source_id == sid)
            }) {
                // Removed Source: fall back to the Scenes that used to hold it.
                for scene in &before.scenes {
                    if scene
                        .placements
                        .iter()
                        .any(|placement| placement.source_id == sid)
                    {
                        add_scene(&mut scenes, &scene.id);
                    }
                }
            }
            for scene in &after.scenes {
                if scene
                    .placements
                    .iter()
                    .any(|placement| placement.source_id == sid)
                {
                    add_scene(&mut scenes, &scene.id);
                }
            }
            source_id = Some(sid);
        }
    }

    let mut channel_id: Option<String> = None;
    for channel in &after.audio_channels {
        match before
            .audio_channels
            .iter()
            .find(|existing| existing.id == channel.id)
        {
            Some(old) if old == channel => {}
            _ => {
                channel_id = Some(channel.id.clone());
                break;
            }
        }
    }
    if channel_id.is_none() {
        for channel in &before.audio_channels {
            if !after
                .audio_channels
                .iter()
                .any(|existing| existing.id == channel.id)
            {
                channel_id = Some(channel.id.clone());
                break;
            }
        }
    }

    ChangeFocus {
        scenes,
        source_id,
        channel_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AudioChannelConfig, AudioChannelKind, FilterConfig, SourceKind};
    use std::time::{Duration, Instant};

    fn profile_with_placement(scene_id: &str, source_id: &str) -> Profile {
        let mut profile = Profile {
            scenes: vec![SceneConfig::new(scene_id, "Scene B")],
            ..Profile::default()
        };
        let source = SourceConfig::new(
            source_id,
            "Text",
            SourceKind::Text {
                text: "hello".into(),
                font_family: "Sans".into(),
                font_size: 72.0,
                color: "#ffffff".into(),
                max_width: 0.0,
            },
        );
        profile.sources.push(source);
        profile
            .scenes
            .first_mut()
            .unwrap()
            .placements
            .push(SourcePlacement::new(
                source_id,
                &SourceKind::SolidColor {
                    color: String::new(),
                },
                1920,
                1080,
            ));
        profile
    }

    #[test]
    fn undo_and_redo_restore_steps_and_labels() {
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        assert!(!history.can_undo());
        assert!(!history.can_redo());

        profile.transitions.selected = "cut".into();
        assert!(history.record(&profile, "Change Transition", None));
        assert_eq!(history.undo_label(), Some("Change Transition"));
        assert!(!history.can_redo());

        profile.transitions.fade_duration_ms = 500;
        assert!(history.record(&profile, "Change Transition Duration", None));
        assert_eq!(history.undo_label(), Some("Change Transition Duration"));

        let step = history.undo(&profile).unwrap();
        assert_eq!(step.label, "Change Transition Duration");
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.fade_duration_ms, 300);
        assert_eq!(profile.transitions.selected, "cut");
        assert_eq!(history.undo_label(), Some("Change Transition"));
        assert_eq!(history.redo_label(), Some("Change Transition Duration"));

        let step = history.undo(&profile).unwrap();
        assert_eq!(step.label, "Change Transition");
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.selected, "fade");
        assert!(!history.can_undo());
        assert_eq!(history.redo_label(), Some("Change Transition"));

        let step = history.redo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.selected, "cut");
        assert_eq!(history.redo_label(), Some("Change Transition Duration"));
        let step = history.redo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.fade_duration_ms, 500);
        assert!(!history.can_redo());
        assert_eq!(history.undo_label(), Some("Change Transition Duration"));
    }

    #[test]
    fn new_edit_after_undo_clears_redo() {
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        profile.transitions.selected = "cut".into();
        history.record(&profile, "Change Transition", None);
        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert!(history.can_redo());

        profile.transitions.fade_duration_ms = 500;
        history.record(&profile, "Change Transition Duration", None);
        assert!(!history.can_redo());
        assert_eq!(history.undo_label(), Some("Change Transition Duration"));
    }

    #[test]
    fn coalesces_same_field_bursts_and_breaks_on_request() {
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        let t0 = Instant::now();
        let key = Some("fade-duration");

        profile.transitions.fade_duration_ms = 900;
        history.record_at(&profile, "Change Transition Duration", key, t0);
        profile.transitions.fade_duration_ms = 700;
        history.record_at(
            &profile,
            "Change Transition Duration",
            key,
            t0 + Duration::from_millis(200),
        );
        profile.transitions.fade_duration_ms = 400;
        history.record_at(
            &profile,
            "Change Transition Duration",
            key,
            t0 + Duration::from_millis(500),
        );

        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.fade_duration_ms, 300);
        assert!(!history.can_undo());

        // A new burst after the window is a separate step.
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        let t0 = Instant::now();
        profile.transitions.fade_duration_ms = 800;
        history.record_at(&profile, "Change Transition Duration", key, t0);
        profile.transitions.fade_duration_ms = 600;
        history.record_at(
            &profile,
            "Change Transition Duration",
            key,
            t0 + COALESCE_WINDOW + Duration::from_millis(1),
        );
        assert!(history.undo(&profile).is_some());
        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.fade_duration_ms, 300);

        // Explicit break (focus loss, scene/source change, discrete action).
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        let t0 = Instant::now();
        profile.transitions.fade_duration_ms = 800;
        history.record_at(&profile, "Change Transition Duration", key, t0);
        history.break_coalesce();
        profile.transitions.fade_duration_ms = 300;
        history.record_at(
            &profile,
            "Change Transition Duration",
            key,
            t0 + Duration::from_millis(10),
        );
        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.fade_duration_ms, 800);
    }

    #[test]
    fn coalesced_burst_returning_to_start_leaves_no_step() {
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        let t0 = Instant::now();
        let key = Some("fade-duration");
        profile.transitions.fade_duration_ms = 500;
        history.record_at(&profile, "Change Transition Duration", key, t0);
        profile.transitions.fade_duration_ms = 300;
        history.record_at(
            &profile,
            "Change Transition Duration",
            key,
            t0 + Duration::from_millis(50),
        );
        assert!(!history.can_undo());
        assert_eq!(history.redo_label(), None);
    }

    #[test]
    fn history_is_limited_to_max_steps() {
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        for i in 0..(MAX_HISTORY_STEPS + 5) {
            profile.transitions.fade_duration_ms = i as u32 + 1;
            history.record(&profile, "Change Transition Duration", None);
        }
        let mut undos = 0;
        while let Some(step) = history.undo(&profile) {
            history.apply_step(&mut profile, &step);
            undos += 1;
        }
        assert_eq!(undos, MAX_HISTORY_STEPS);
    }

    #[test]
    fn undo_preserves_excluded_fields_and_engine_tokens() {
        let mut profile = Profile::default();
        profile.sources.push(SourceConfig::new(
            "mon-1",
            "Monitor",
            SourceKind::Monitor {
                restore_token: Some("old-token".into()),
            },
        ));
        profile.sources.push(SourceConfig::new(
            "win-1",
            "Window",
            SourceKind::Window {
                restore_token: Some("window-token".into()),
            },
        ));
        let mut history = History::new(&profile);

        profile.transitions.selected = "cut".into();
        history.record(&profile, "Change Transition", None);

        // Excluded fields change outside the history.
        profile.canvas.width = 1280;
        profile.canvas.height = 720;
        profile.studio_mode = false;
        profile.recording.cq = 30;
        profile.stream.bitrate_kbps = 1234;
        // Engine clears one token and refreshes another, updating both the
        // Profile and the authoritative token map (as handle_engine_events does).
        if let Some(window) = profile.source_mut("win-1") {
            if let SourceKind::Window { restore_token } = &mut window.kind {
                *restore_token = None;
            }
        }
        if let Some(monitor) = profile.source_mut("mon-1") {
            if let SourceKind::Monitor { restore_token } = &mut monitor.kind {
                *restore_token = Some("new-token".into());
            }
        }
        history.set_token("win-1", None);
        history.set_token("mon-1", Some("new-token".into()));

        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);

        assert_eq!(profile.transitions.selected, "fade");
        // Excluded fields are untouched by Undo.
        assert_eq!(profile.canvas.width, 1280);
        assert_eq!(profile.canvas.height, 720);
        assert!(!profile.studio_mode);
        assert_eq!(profile.recording.cq, 30);
        assert_eq!(profile.stream.bitrate_kbps, 1234);
        // Latest engine-owned tokens win over the snapshot.
        let monitor = profile.source("mon-1").unwrap();
        match &monitor.kind {
            SourceKind::Monitor { restore_token } => {
                assert_eq!(restore_token.as_deref(), Some("new-token"))
            }
            _ => panic!("expected monitor"),
        }
        let window = profile.source("win-1").unwrap();
        match &window.kind {
            SourceKind::Window { restore_token } => assert_eq!(restore_token.as_deref(), None),
            _ => panic!("expected window"),
        }
    }

    #[test]
    fn redo_after_excluded_change_keeps_excluded_fields() {
        let mut profile = Profile::default();
        let mut history = History::new(&profile);
        profile.transitions.selected = "cut".into();
        history.record(&profile, "Change Transition", None);
        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);

        profile.canvas.width = 1280;
        profile.recording.directory = "/tmp/elsewhere".into();

        let step = history.redo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.transitions.selected, "cut");
        assert_eq!(profile.canvas.width, 1280);
        assert_eq!(profile.recording.directory, "/tmp/elsewhere");
    }

    #[test]
    fn reset_discards_history_and_tokens() {
        let mut profile = profile_with_placement("scene-b", "src-1");
        profile.sources.push(SourceConfig::new(
            "mon-1",
            "Monitor",
            SourceKind::Monitor {
                restore_token: Some("token".into()),
            },
        ));
        let mut history = History::new(&profile);
        profile.transitions.selected = "cut".into();
        history.record(&profile, "Change Transition", None);
        history.set_token("mon-1", Some("other".into()));

        let other = Profile::default();
        history.reset(&other);
        assert!(!history.can_undo());
        assert!(!history.can_redo());
        assert_eq!(history.undo_label(), None);
        assert!(history.undo(&other).is_none());
    }

    #[test]
    fn diff_focus_finds_changed_placement_and_scene() {
        let mut before_profile = profile_with_placement("scene-b", "src-1");
        let mut other_scene = SceneConfig::new("scene-c", "Scene C");
        other_scene.placements.push(SourcePlacement::new(
            "src-1",
            &SourceKind::SolidColor {
                color: String::new(),
            },
            1920,
            1080,
        ));
        before_profile.scenes.push(other_scene);
        let before = UndoableProfile::capture(&before_profile);

        let mut after_profile = before_profile.clone();
        let placement = &mut after_profile.scenes[0].placements[0];
        placement.x += 50.0;
        let after = UndoableProfile::capture(&after_profile);

        let focus = diff_focus(&before, &after);
        assert_eq!(focus.scenes, vec!["scene-b".to_string()]);
        assert_eq!(focus.source_id.as_deref(), Some("src-1"));
        assert_eq!(focus.channel_id, None);
    }

    #[test]
    fn diff_focus_rename_shared_source_lists_containing_scenes() {
        let mut before_profile = profile_with_placement("scene-b", "src-1");
        let mut scene_c = SceneConfig::new("scene-c", "Scene C");
        scene_c.placements.push(SourcePlacement::new(
            "src-1",
            &SourceKind::SolidColor {
                color: String::new(),
            },
            1920,
            1080,
        ));
        before_profile.scenes.push(scene_c);
        let before = UndoableProfile::capture(&before_profile);

        let mut after_profile = before_profile.clone();
        after_profile.sources[0].name = "Renamed".into();
        let after = UndoableProfile::capture(&after_profile);

        let focus = diff_focus(&before, &after);
        assert_eq!(
            focus.scenes,
            vec!["scene-b".to_string(), "scene-c".to_string()]
        );
        assert_eq!(focus.source_id.as_deref(), Some("src-1"));
        assert_eq!(focus.channel_id, None);
    }

    #[test]
    fn diff_focus_audio_and_transition_changes() {
        let mut before_profile = profile_with_placement("scene-b", "src-1");
        before_profile.audio_channels.push(AudioChannelConfig::new(
            "audio-1".into(),
            "Mic".into(),
            AudioChannelKind::Microphone,
            None,
            None,
        ));
        let before = UndoableProfile::capture(&before_profile);

        let mut after_profile = before_profile.clone();
        after_profile.audio_channels[0]
            .filters
            .push(FilterConfig::new_noise_gate());
        let after = UndoableProfile::capture(&after_profile);
        let focus = diff_focus(&before, &after);
        assert!(focus.scenes.is_empty());
        assert_eq!(focus.source_id, None);
        assert_eq!(focus.channel_id.as_deref(), Some("audio-1"));

        let mut after_profile = before_profile.clone();
        after_profile.transitions.selected = "fade".into();
        after_profile.transitions.fade_duration_ms = 500;
        let after = UndoableProfile::capture(&after_profile);
        let focus = diff_focus(&before, &after);
        assert!(focus.scenes.is_empty());
        assert_eq!(focus.source_id, None);
        assert_eq!(focus.channel_id, None);
    }

    #[test]
    fn diff_focus_renamed_scene() {
        let before_profile = profile_with_placement("scene-b", "src-1");
        let before = UndoableProfile::capture(&before_profile);
        let mut after_profile = before_profile.clone();
        after_profile.scenes[0].name = "Renamed Scene".into();
        let after = UndoableProfile::capture(&after_profile);

        let focus = diff_focus(&before, &after);
        assert_eq!(focus.scenes, vec!["scene-b".to_string()]);
        assert_eq!(focus.source_id, None);
        assert_eq!(focus.channel_id, None);

        let focus = diff_focus(&after, &before);
        assert_eq!(focus.scenes, vec!["scene-b".to_string()]);
        assert_eq!(focus.source_id, None);
    }

    #[test]
    fn diff_focus_added_and_removed_scene() {
        let before_profile = profile_with_placement("scene-b", "src-1");
        let before = UndoableProfile::capture(&before_profile);
        let mut after_profile = before_profile.clone();
        after_profile
            .scenes
            .push(SceneConfig::new("scene-c", "Scene C"));
        let after = UndoableProfile::capture(&after_profile);
        let focus = diff_focus(&before, &after);
        assert_eq!(focus.scenes, vec!["scene-c".to_string()]);
        assert_eq!(focus.source_id, None);

        let focus = diff_focus(&after, &before);
        assert_eq!(focus.scenes, vec!["scene-c".to_string()]);
    }

    #[test]
    fn diff_focus_reordered_scenes_lists_moved_scenes_in_profile_order() {
        let before_profile = Profile {
            scenes: vec![
                SceneConfig::new("scene-a", "A"),
                SceneConfig::new("scene-b", "B"),
                SceneConfig::new("scene-c", "C"),
            ],
            ..Profile::default()
        };
        let before = UndoableProfile::capture(&before_profile);
        let mut after_profile = before_profile.clone();
        after_profile.scenes.swap(1, 2);
        let after = UndoableProfile::capture(&after_profile);

        let focus = diff_focus(&before, &after);
        assert_eq!(
            focus.scenes,
            vec!["scene-c".to_string(), "scene-b".to_string()]
        );
        assert_eq!(focus.source_id, None);
        assert_eq!(focus.channel_id, None);

        let focus = diff_focus(&after, &before);
        assert_eq!(
            focus.scenes,
            vec!["scene-b".to_string(), "scene-c".to_string()]
        );
    }

    #[test]
    fn composite_remove_source_is_single_step_and_focuses_scene() {
        let mut profile = Profile {
            scenes: vec![SceneConfig::new("scene-1", "Scene 1")],
            ..Profile::default()
        };
        let source = SourceConfig::new(
            "media-1",
            "Media",
            SourceKind::Media {
                path: "/tmp/a.mp4".into(),
                loop_playback: false,
            },
        );
        profile.sources.push(source);
        profile.scenes[0].placements.push(SourcePlacement::new(
            "media-1",
            &SourceKind::Media {
                path: String::new(),
                loop_playback: false,
            },
            1920,
            1080,
        ));
        profile.audio_channels.push(AudioChannelConfig::new(
            "audio-1".into(),
            "Media".into(),
            AudioChannelKind::Media,
            None,
            Some("media-1".into()),
        ));
        let mut history = History::new(&profile);
        let before = UndoableProfile::capture(&profile);

        profile.scenes[0].placements.clear();
        profile.prune_orphan_sources();
        assert!(history.record(&profile, "Remove Source", None));

        let step = history.undo(&profile).unwrap();
        history.apply_step(&mut profile, &step);
        assert_eq!(profile.sources.len(), 1);
        assert_eq!(profile.scenes[0].placements.len(), 1);
        assert_eq!(profile.audio_channels.len(), 1);

        let focus = diff_focus(&step.before, &step.after);
        assert_eq!(focus.scenes, vec!["scene-1".to_string()]);
        assert_eq!(focus.source_id.as_deref(), Some("media-1"));
        assert_eq!(focus.channel_id.as_deref(), Some("audio-1"));
        assert_eq!(before, step.after);
        assert_ne!(step.before, step.after);
    }
}
