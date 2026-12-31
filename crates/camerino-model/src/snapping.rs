use crate::bounds::Rect;

/// Minimum width and height enforced while resizing a Source Placement on the canvas.
pub const MIN_SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapMode {
    Move,
    Resize,
}

/// One of the eight canvas transform handles of a Source Placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl ResizeHandle {
    pub const ALL: [ResizeHandle; 8] = [
        ResizeHandle::TopLeft,
        ResizeHandle::Top,
        ResizeHandle::TopRight,
        ResizeHandle::Right,
        ResizeHandle::BottomRight,
        ResizeHandle::Bottom,
        ResizeHandle::BottomLeft,
        ResizeHandle::Left,
    ];

    pub fn moves_left(self) -> bool {
        matches!(
            self,
            ResizeHandle::TopLeft | ResizeHandle::Left | ResizeHandle::BottomLeft
        )
    }

    pub fn moves_right(self) -> bool {
        matches!(
            self,
            ResizeHandle::TopRight | ResizeHandle::Right | ResizeHandle::BottomRight
        )
    }

    pub fn moves_top(self) -> bool {
        matches!(
            self,
            ResizeHandle::TopLeft | ResizeHandle::Top | ResizeHandle::TopRight
        )
    }

    pub fn moves_bottom(self) -> bool {
        matches!(
            self,
            ResizeHandle::BottomLeft | ResizeHandle::Bottom | ResizeHandle::BottomRight
        )
    }

    pub fn moves_x(self) -> bool {
        self.moves_left() || self.moves_right()
    }

    pub fn moves_y(self) -> bool {
        self.moves_top() || self.moves_bottom()
    }

    pub fn is_corner(self) -> bool {
        self.moves_x() && self.moves_y()
    }

    /// Local point of the opposite side/corner that stays anchored while this
    /// handle is dragged.
    pub fn anchor_point(self, rect: Rect) -> (f32, f32) {
        let x = if self.moves_right() {
            rect.x
        } else if self.moves_left() {
            rect.x + rect.w
        } else {
            rect.x + rect.w * 0.5
        };
        let y = if self.moves_bottom() {
            rect.y
        } else if self.moves_top() {
            rect.y + rect.h
        } else {
            rect.y + rect.h * 0.5
        };
        (x, y)
    }

    pub fn flip_x(self) -> Self {
        match self {
            ResizeHandle::TopLeft => ResizeHandle::TopRight,
            ResizeHandle::Left => ResizeHandle::Right,
            ResizeHandle::BottomLeft => ResizeHandle::BottomRight,
            ResizeHandle::TopRight => ResizeHandle::TopLeft,
            ResizeHandle::Right => ResizeHandle::Left,
            ResizeHandle::BottomRight => ResizeHandle::BottomLeft,
            ResizeHandle::Top | ResizeHandle::Bottom => self,
        }
    }

    pub fn flip_y(self) -> Self {
        match self {
            ResizeHandle::TopLeft => ResizeHandle::BottomLeft,
            ResizeHandle::Top => ResizeHandle::Bottom,
            ResizeHandle::TopRight => ResizeHandle::BottomRight,
            ResizeHandle::BottomLeft => ResizeHandle::TopLeft,
            ResizeHandle::Bottom => ResizeHandle::Top,
            ResizeHandle::BottomRight => ResizeHandle::TopRight,
            ResizeHandle::Left | ResizeHandle::Right => self,
        }
    }
}

/// Pointer delta and modifiers for one resize gesture from a [`ResizeHandle`].
#[derive(Clone, Copy, Debug)]
pub struct ResizeSpec {
    pub handle: ResizeHandle,
    pub dx: f32,
    pub dy: f32,
    pub keep_aspect: bool,
    /// When true, sizes below [`MIN_SIZE`] are clamped for the committed profile.
    /// During the gesture sizes may cross zero to flip the rectangle.
    pub finalize: bool,
}

/// Snapping configuration and targets shared by canvas gestures.
#[derive(Clone, Copy, Debug)]
pub struct SnapContext<'a> {
    pub canvas: (f32, f32),
    pub placements: &'a [Rect],
    pub threshold: f32,
    pub snap_to_canvas: bool,
    pub snap_to_placements: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SnapGuides {
    pub x: Option<f32>,
    pub y: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapResult {
    pub rect: Rect,
    pub guides: SnapGuides,
}

fn best_snap(points: &[f32], targets: &[f32], threshold: f32) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for &point in points {
        for &target in targets {
            let delta = target - point;
            if delta.abs() > threshold {
                continue;
            }
            let better = match best {
                None => true,
                Some((best_delta, _)) => delta.abs() < best_delta.abs(),
            };
            if better {
                best = Some((delta, target));
            }
        }
    }
    best
}

fn best_snap_resize(edge: f32, origin: f32, targets: &[f32], threshold: f32) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for &target in targets {
        if target - origin < MIN_SIZE {
            continue;
        }
        let delta = target - edge;
        if delta.abs() > threshold {
            continue;
        }
        let better = match best {
            None => true,
            Some((best_delta, _)) => delta.abs() < best_delta.abs(),
        };
        if better {
            best = Some((delta, target));
        }
    }
    best
}

fn collect_snap_targets(
    canvas: (f32, f32),
    placements: &[Rect],
    snap_to_canvas: bool,
    snap_to_placements: bool,
) -> (Vec<f32>, Vec<f32>) {
    let mut x_targets = Vec::new();
    let mut y_targets = Vec::new();
    if snap_to_canvas {
        x_targets.extend([0.0, canvas.0 / 2.0, canvas.0]);
        y_targets.extend([0.0, canvas.1 / 2.0, canvas.1]);
    }
    if snap_to_placements {
        for placement in placements {
            x_targets.extend([
                placement.x,
                placement.x + placement.w / 2.0,
                placement.x + placement.w,
            ]);
            y_targets.extend([
                placement.y,
                placement.y + placement.h / 2.0,
                placement.y + placement.h,
            ]);
        }
    }
    (x_targets, y_targets)
}

fn best_snap_resize_target(
    edge: f32,
    targets: &[f32],
    threshold: f32,
    mut valid: impl FnMut(f32) -> bool,
) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for &target in targets {
        if !valid(target) {
            continue;
        }
        let delta = target - edge;
        if delta.abs() > threshold {
            continue;
        }
        let better = match best {
            None => true,
            Some((best_delta, _)) => delta.abs() < best_delta.abs(),
        };
        if better {
            best = Some((delta, target));
        }
    }
    best
}

fn signed_sign(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        1.0
    } else if value.is_finite() && value < 0.0 {
        -1.0
    } else {
        fallback
    }
}

fn below_min_size(value: f32) -> bool {
    !value.is_finite() || value.abs() < MIN_SIZE
}

/// Snaps a candidate Source Placement rectangle to the enabled targets.
///
/// `Move` compares the left, center and right (and top, center and bottom)
/// points against target edges and centers. `Resize` compares the dragged
/// right and bottom edges only and never produces a size below [`MIN_SIZE`].
pub fn snap_rect(
    candidate: Rect,
    mode: SnapMode,
    canvas: (f32, f32),
    placements: &[Rect],
    threshold: f32,
    snap_to_canvas: bool,
    snap_to_placements: bool,
) -> SnapResult {
    if !(threshold.is_finite() && threshold > 0.0) || (!snap_to_canvas && !snap_to_placements) {
        return SnapResult {
            rect: candidate,
            guides: SnapGuides::default(),
        };
    }

    let (x_targets, y_targets) =
        collect_snap_targets(canvas, placements, snap_to_canvas, snap_to_placements);

    let mut rect = candidate;
    let mut guides = SnapGuides::default();
    match mode {
        SnapMode::Move => {
            let x_points = [
                candidate.x,
                candidate.x + candidate.w / 2.0,
                candidate.x + candidate.w,
            ];
            if let Some((delta, target)) = best_snap(&x_points, &x_targets, threshold) {
                rect.x += delta;
                guides.x = Some(target);
            }
            let y_points = [
                candidate.y,
                candidate.y + candidate.h / 2.0,
                candidate.y + candidate.h,
            ];
            if let Some((delta, target)) = best_snap(&y_points, &y_targets, threshold) {
                rect.y += delta;
                guides.y = Some(target);
            }
        }
        SnapMode::Resize => {
            let right = candidate.x + candidate.w;
            if let Some((delta, target)) =
                best_snap_resize(right, candidate.x, &x_targets, threshold)
            {
                rect.w = (candidate.w + delta).max(MIN_SIZE);
                guides.x = Some(target);
            }
            let bottom = candidate.y + candidate.h;
            if let Some((delta, target)) =
                best_snap_resize(bottom, candidate.y, &y_targets, threshold)
            {
                rect.h = (candidate.h + delta).max(MIN_SIZE);
                guides.y = Some(target);
            }
        }
    }
    SnapResult { rect, guides }
}

/// Resizes `orig` using one of the eight transform handles.
///
/// Each handle moves only its side(s) and keeps the opposite side/corner
/// anchored. Dragging a side past the anchor flips the rectangle, keeping
/// `x`/`y` at the minimum edge and `w`/`h` positive. With `keep_aspect`, corner
/// handles preserve `orig.w:orig.h` and snapping applies to at most one axis.
/// Snapping targets that would produce a side below [`MIN_SIZE`] are ignored;
/// [`ResizeSpec::finalize`] clamps a committed result to [`MIN_SIZE`] on the
/// pointer's side of the anchor.
pub fn resize_rect(orig: Rect, spec: ResizeSpec, snap: SnapContext<'_>) -> SnapResult {
    let dx = if spec.dx.is_finite() { spec.dx } else { 0.0 };
    let dy = if spec.dy.is_finite() { spec.dy } else { 0.0 };
    let moves_left = spec.handle.moves_left();
    let moves_right = spec.handle.moves_right();
    let moves_top = spec.handle.moves_top();
    let moves_bottom = spec.handle.moves_bottom();
    let moves_x = moves_left || moves_right;
    let moves_y = moves_top || moves_bottom;

    let (anchor_x, init_sign_x, mut signed_w) = if moves_left {
        let anchor = orig.x + orig.w;
        (anchor, -1.0, orig.x + dx - anchor)
    } else if moves_right {
        let anchor = orig.x;
        (anchor, 1.0, orig.w + dx)
    } else {
        (orig.x, 1.0, orig.w)
    };
    let (anchor_y, init_sign_y, mut signed_h) = if moves_top {
        let anchor = orig.y + orig.h;
        (anchor, -1.0, orig.y + dy - anchor)
    } else if moves_bottom {
        let anchor = orig.y;
        (anchor, 1.0, orig.h + dy)
    } else {
        (orig.y, 1.0, orig.h)
    };

    let aspect = if spec.keep_aspect
        && moves_x
        && moves_y
        && orig.w.is_finite()
        && orig.w > 0.0
        && orig.h.is_finite()
        && orig.h > 0.0
    {
        Some(orig.w / orig.h)
    } else {
        None
    };

    if let Some(ratio) = aspect {
        let sign_x = signed_sign(signed_w, init_sign_x);
        let sign_y = signed_sign(signed_h, init_sign_y);
        let rel_x = signed_w.abs() / orig.w;
        let rel_y = signed_h.abs() / orig.h;
        let (abs_w, abs_h) = if rel_x >= rel_y {
            let abs_w = signed_w.abs();
            (abs_w, abs_w / ratio)
        } else {
            let abs_h = signed_h.abs();
            (abs_h * ratio, abs_h)
        };
        signed_w = sign_x * abs_w;
        signed_h = sign_y * abs_h;
    }

    let snapping = snap.threshold.is_finite()
        && snap.threshold > 0.0
        && (snap.snap_to_canvas || snap.snap_to_placements);
    let (x_targets, y_targets) = if snapping {
        collect_snap_targets(
            snap.canvas,
            snap.placements,
            snap.snap_to_canvas,
            snap.snap_to_placements,
        )
    } else {
        (Vec::new(), Vec::new())
    };

    let x_snap = if snapping && moves_x {
        let edge = anchor_x + signed_w;
        match aspect {
            Some(ratio) => best_snap_resize_target(edge, &x_targets, snap.threshold, |target| {
                let abs_w = (target - anchor_x).abs();
                abs_w >= MIN_SIZE && abs_w / ratio >= MIN_SIZE
            }),
            None => best_snap_resize_target(edge, &x_targets, snap.threshold, |target| {
                (target - anchor_x).abs() >= MIN_SIZE
            }),
        }
    } else {
        None
    };
    let y_snap = if snapping && moves_y {
        let edge = anchor_y + signed_h;
        match aspect {
            Some(ratio) => best_snap_resize_target(edge, &y_targets, snap.threshold, |target| {
                let abs_h = (target - anchor_y).abs();
                abs_h >= MIN_SIZE && abs_h * ratio >= MIN_SIZE
            }),
            None => best_snap_resize_target(edge, &y_targets, snap.threshold, |target| {
                (target - anchor_y).abs() >= MIN_SIZE
            }),
        }
    } else {
        None
    };

    let mut guides = SnapGuides::default();
    match aspect {
        Some(ratio) => {
            let chosen = match (x_snap, y_snap) {
                (Some(x), Some(y)) => {
                    if x.0.abs() <= y.0.abs() {
                        Some((true, x))
                    } else {
                        Some((false, y))
                    }
                }
                (Some(x), None) => Some((true, x)),
                (None, Some(y)) => Some((false, y)),
                (None, None) => None,
            };
            if let Some((is_x, (_, target))) = chosen {
                if is_x {
                    signed_w = target - anchor_x;
                    let sign_y = signed_sign(signed_h, init_sign_y);
                    signed_h = sign_y * (signed_w.abs() / ratio);
                    guides.x = Some(target);
                } else {
                    signed_h = target - anchor_y;
                    let sign_x = signed_sign(signed_w, init_sign_x);
                    signed_w = sign_x * (signed_h.abs() * ratio);
                    guides.y = Some(target);
                }
            }
        }
        None => {
            if let Some((_, target)) = x_snap {
                signed_w = target - anchor_x;
                guides.x = Some(target);
            }
            if let Some((_, target)) = y_snap {
                signed_h = target - anchor_y;
                guides.y = Some(target);
            }
        }
    }

    if spec.finalize {
        match aspect {
            Some(_) => {
                let sign_x = signed_sign(signed_w, init_sign_x);
                let sign_y = signed_sign(signed_h, init_sign_y);
                let mut abs_w = signed_w.abs();
                let mut abs_h = signed_h.abs();
                if below_min_size(abs_w) || below_min_size(abs_h) {
                    if !(abs_w.is_finite() && abs_h.is_finite() && abs_w > 0.0 && abs_h > 0.0) {
                        let scale = (MIN_SIZE / orig.w).max(MIN_SIZE / orig.h);
                        abs_w = orig.w * scale;
                        abs_h = orig.h * scale;
                    } else {
                        let scale = (MIN_SIZE / abs_w).max(MIN_SIZE / abs_h);
                        abs_w *= scale;
                        abs_h *= scale;
                    }
                    signed_w = sign_x * abs_w;
                    signed_h = sign_y * abs_h;
                }
            }
            None => {
                if moves_x && below_min_size(signed_w) {
                    signed_w = signed_sign(signed_w, init_sign_x) * MIN_SIZE;
                }
                if moves_y && below_min_size(signed_h) {
                    signed_h = signed_sign(signed_h, init_sign_y) * MIN_SIZE;
                }
            }
        }
    }

    let (x, w) = if moves_x {
        let dragged = anchor_x + signed_w;
        (anchor_x.min(dragged), (dragged - anchor_x).abs())
    } else {
        (orig.x, orig.w)
    };
    let (y, h) = if moves_y {
        let dragged = anchor_y + signed_h;
        (anchor_y.min(dragged), (dragged - anchor_y).abs())
    } else {
        (orig.y, orig.h)
    };

    SnapResult {
        rect: Rect { x, y, w, h },
        guides,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn resize_handle_anchor_points() {
        let r = rect(100.0, 100.0, 200.0, 100.0);
        assert_eq!(ResizeHandle::Right.anchor_point(r), (100.0, 150.0));
        assert_eq!(ResizeHandle::Left.anchor_point(r), (300.0, 150.0));
        assert_eq!(ResizeHandle::Top.anchor_point(r), (200.0, 200.0));
        assert_eq!(ResizeHandle::Bottom.anchor_point(r), (200.0, 100.0));
        assert_eq!(ResizeHandle::TopLeft.anchor_point(r), (300.0, 200.0));
        assert_eq!(ResizeHandle::BottomRight.anchor_point(r), (100.0, 100.0));
    }

    #[test]
    fn move_snaps_to_canvas_edges_and_center() {
        let near_edge = snap_rect(
            rect(5.0, 7.0, 200.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[],
            8.0,
            true,
            true,
        );
        assert_eq!(near_edge.rect, rect(0.0, 0.0, 200.0, 100.0));
        assert_eq!(near_edge.guides.x, Some(0.0));
        assert_eq!(near_edge.guides.y, Some(0.0));

        let near_center = snap_rect(
            rect(864.0, 484.0, 200.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[],
            8.0,
            true,
            true,
        );
        assert_eq!(near_center.rect, rect(860.0, 490.0, 200.0, 100.0));
        assert_eq!(near_center.guides.x, Some(960.0));
        assert_eq!(near_center.guides.y, Some(540.0));

        let near_far_edge = snap_rect(
            rect(1718.0, 978.0, 200.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[],
            8.0,
            true,
            true,
        );
        assert_eq!(near_far_edge.rect, rect(1720.0, 980.0, 200.0, 100.0));
        assert_eq!(near_far_edge.guides.x, Some(1920.0));
        assert_eq!(near_far_edge.guides.y, Some(1080.0));
    }

    #[test]
    fn move_snaps_to_other_placement_edges_and_centers() {
        let target = rect(400.0, 300.0, 200.0, 100.0);
        let result = snap_rect(
            rect(397.0, 248.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[target],
            8.0,
            false,
            true,
        );
        assert_eq!(result.rect, rect(400.0, 250.0, 100.0, 100.0));
        assert_eq!(result.guides.x, Some(400.0));
        assert_eq!(result.guides.y, Some(300.0));
    }

    #[test]
    fn move_respects_threshold_and_enabled_targets() {
        let target = rect(400.0, 300.0, 200.0, 100.0);
        let outside = snap_rect(
            rect(391.0, 291.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[target],
            8.0,
            false,
            true,
        );
        assert_eq!(outside.rect, rect(391.0, 291.0, 100.0, 100.0));
        assert_eq!(outside.guides, SnapGuides::default());

        let at_threshold = snap_rect(
            rect(392.0, 292.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[target],
            8.0,
            false,
            true,
        );
        assert_eq!(at_threshold.rect, rect(400.0, 300.0, 100.0, 100.0));

        let no_placements = snap_rect(
            rect(398.0, 298.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[target],
            8.0,
            false,
            false,
        );
        assert_eq!(no_placements.rect, rect(398.0, 298.0, 100.0, 100.0));
        assert_eq!(no_placements.guides, SnapGuides::default());

        let no_canvas = snap_rect(
            rect(4.0, 5.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[],
            8.0,
            false,
            true,
        );
        assert_eq!(no_canvas.rect, rect(4.0, 5.0, 100.0, 100.0));
    }

    #[test]
    fn move_picks_closest_target() {
        let near = rect(402.0, 300.0, 100.0, 100.0);
        let far = rect(407.0, 300.0, 100.0, 100.0);
        let result = snap_rect(
            rect(400.0, 600.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[far, near],
            8.0,
            false,
            true,
        );
        // The dragged center is at 450; both targets are within threshold of the
        // left edge, and the nearer right edge wins.
        assert_eq!(result.rect.x, 402.0);
        assert_eq!(result.guides.x, Some(402.0));
    }

    #[test]
    fn resize_snaps_dragged_edges_and_keeps_min_size() {
        let target = rect(500.0, 400.0, 200.0, 100.0);
        let result = snap_rect(
            rect(100.0, 100.0, 397.0, 297.0),
            SnapMode::Resize,
            (1920.0, 1080.0),
            &[target],
            8.0,
            false,
            true,
        );
        assert_eq!(result.rect, rect(100.0, 100.0, 400.0, 300.0));
        assert_eq!(result.guides.x, Some(500.0));
        assert_eq!(result.guides.y, Some(400.0));

        let too_small = snap_rect(
            rect(100.0, 100.0, 16.0, 16.0),
            SnapMode::Resize,
            (1920.0, 1080.0),
            &[rect(110.0, 110.0, 50.0, 50.0)],
            8.0,
            false,
            true,
        );
        assert_eq!(too_small.rect, rect(100.0, 100.0, 16.0, 16.0));
        assert_eq!(too_small.guides, SnapGuides::default());
    }

    #[test]
    fn resize_snaps_to_canvas_center_and_edges() {
        let result = snap_rect(
            rect(100.0, 100.0, 858.0, 438.0),
            SnapMode::Resize,
            (1920.0, 1080.0),
            &[],
            8.0,
            true,
            false,
        );
        assert_eq!(result.rect, rect(100.0, 100.0, 860.0, 440.0));
        assert_eq!(result.guides.x, Some(960.0));
        assert_eq!(result.guides.y, Some(540.0));

        let far = snap_rect(
            rect(100.0, 100.0, 1817.0, 977.0),
            SnapMode::Resize,
            (1920.0, 1080.0),
            &[],
            8.0,
            true,
            false,
        );
        assert_eq!(far.rect, rect(100.0, 100.0, 1820.0, 980.0));
        assert_eq!(far.guides.x, Some(1920.0));
        assert_eq!(far.guides.y, Some(1080.0));
    }

    #[test]
    fn invalid_threshold_does_not_snap() {
        let result = snap_rect(
            rect(2.0, 2.0, 100.0, 100.0),
            SnapMode::Move,
            (1920.0, 1080.0),
            &[],
            0.0,
            true,
            true,
        );
        assert_eq!(result.rect, rect(2.0, 2.0, 100.0, 100.0));
        assert_eq!(result.guides, SnapGuides::default());
    }

    fn resize(
        orig: Rect,
        handle: ResizeHandle,
        dx: f32,
        dy: f32,
        keep_aspect: bool,
        finalize: bool,
        snap: SnapContext<'_>,
    ) -> SnapResult {
        resize_rect(
            orig,
            ResizeSpec {
                handle,
                dx,
                dy,
                keep_aspect,
                finalize,
            },
            snap,
        )
    }

    fn no_snap() -> SnapContext<'static> {
        SnapContext {
            canvas: (1920.0, 1080.0),
            placements: &[],
            threshold: 8.0,
            snap_to_canvas: false,
            snap_to_placements: false,
        }
    }

    #[test]
    fn resize_handles_move_their_sides_and_anchor_the_opposite_side() {
        let orig = rect(100.0, 100.0, 200.0, 100.0);
        let result = resize(
            orig,
            ResizeHandle::Right,
            50.0,
            0.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(100.0, 100.0, 250.0, 100.0));

        let result = resize(orig, ResizeHandle::Left, 50.0, 0.0, false, false, no_snap());
        assert_eq!(result.rect, rect(150.0, 100.0, 150.0, 100.0));

        let result = resize(orig, ResizeHandle::Top, 0.0, 20.0, false, false, no_snap());
        assert_eq!(result.rect, rect(100.0, 120.0, 200.0, 80.0));

        let result = resize(
            orig,
            ResizeHandle::Bottom,
            0.0,
            20.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(100.0, 100.0, 200.0, 120.0));

        let result = resize(
            orig,
            ResizeHandle::BottomLeft,
            -10.0,
            15.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(90.0, 100.0, 210.0, 115.0));

        let result = resize(
            orig,
            ResizeHandle::TopRight,
            10.0,
            -15.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(100.0, 85.0, 210.0, 115.0));
    }

    #[test]
    fn resize_allows_flipping_past_the_anchor() {
        let orig = rect(100.0, 100.0, 200.0, 100.0);
        let result = resize(
            orig,
            ResizeHandle::Right,
            -250.0,
            0.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(50.0, 100.0, 50.0, 100.0));

        let result = resize(
            orig,
            ResizeHandle::Left,
            250.0,
            0.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(300.0, 100.0, 50.0, 100.0));

        let result = resize(orig, ResizeHandle::Top, 0.0, 150.0, false, false, no_snap());
        assert_eq!(result.rect, rect(100.0, 200.0, 200.0, 50.0));

        let result = resize(
            orig,
            ResizeHandle::BottomRight,
            250.0,
            -150.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(100.0, 50.0, 450.0, 50.0));
    }

    #[test]
    fn resize_snaps_any_dragged_edge_and_keeps_the_anchor_fixed() {
        let orig = rect(100.0, 100.0, 200.0, 100.0);
        let target = rect(200.0, 300.0, 100.0, 100.0);
        let snap = SnapContext {
            canvas: (1920.0, 1080.0),
            placements: &[target],
            threshold: 8.0,
            snap_to_canvas: false,
            snap_to_placements: true,
        };
        // Left edge starts at 100; dragging right by 95 puts it at 195, within
        // threshold of the target's left edge at 200. The right edge stays at 300.
        let result = resize(orig, ResizeHandle::Left, 95.0, 0.0, false, false, snap);
        assert_eq!(result.rect, rect(200.0, 100.0, 100.0, 100.0));
        assert_eq!(result.guides.x, Some(200.0));
        assert_eq!(result.guides.y, None);

        // Bottom edge snaps to the canvas bottom while the top stays anchored.
        let snap_canvas = SnapContext {
            canvas: (1920.0, 1080.0),
            placements: &[],
            threshold: 8.0,
            snap_to_canvas: true,
            snap_to_placements: false,
        };
        let lower = rect(100.0, 900.0, 200.0, 170.0);
        let result = resize(
            lower,
            ResizeHandle::Bottom,
            0.0,
            7.0,
            false,
            false,
            snap_canvas,
        );
        assert_eq!(result.rect, rect(100.0, 900.0, 200.0, 180.0));
        assert_eq!(result.guides.y, Some(1080.0));
    }

    #[test]
    fn resize_snapping_ignores_sizes_below_minimum_and_allows_flip_targets() {
        let orig = rect(100.0, 100.0, 200.0, 100.0);
        let too_close = rect(108.0, 0.0, 2.0, 2.0);
        let snap = SnapContext {
            canvas: (1920.0, 1080.0),
            placements: &[too_close],
            threshold: 8.0,
            snap_to_canvas: false,
            snap_to_placements: true,
        };
        // Right edge dragged to 110, near the target edge at 108, but the
        // resulting width would be only 10 < MIN_SIZE, so it must not snap.
        let result = resize(orig, ResizeHandle::Right, -190.0, 0.0, false, false, snap);
        assert_eq!(result.rect, rect(100.0, 100.0, 10.0, 100.0));
        assert_eq!(result.guides, SnapGuides::default());

        let flip_target = rect(60.0, 0.0, 10.0, 10.0);
        let snap = SnapContext {
            canvas: (1920.0, 1080.0),
            placements: &[flip_target],
            threshold: 8.0,
            snap_to_canvas: false,
            snap_to_placements: true,
        };
        // Dragging the right edge to 62 flips it; snapping to 60 gives a
        // valid 40 px width on the other side of the anchor.
        let result = resize(orig, ResizeHandle::Right, -238.0, 0.0, false, false, snap);
        assert_eq!(result.rect, rect(60.0, 100.0, 40.0, 100.0));
        assert_eq!(result.guides.x, Some(60.0));
    }

    #[test]
    fn resize_finalize_clamps_minimum_toward_the_pointer_side() {
        let orig = rect(100.0, 100.0, 200.0, 100.0);
        let crossing = resize(
            orig,
            ResizeHandle::Right,
            -205.0,
            0.0,
            false,
            false,
            no_snap(),
        );
        assert_eq!(crossing.rect, rect(95.0, 100.0, 5.0, 100.0));
        let finalized = resize(
            orig,
            ResizeHandle::Right,
            -205.0,
            0.0,
            false,
            true,
            no_snap(),
        );
        assert_eq!(finalized.rect, rect(84.0, 100.0, 16.0, 100.0));

        let shrinking = resize(
            orig,
            ResizeHandle::Right,
            -198.0,
            0.0,
            false,
            true,
            no_snap(),
        );
        assert_eq!(shrinking.rect, rect(100.0, 100.0, 16.0, 100.0));
    }

    #[test]
    fn resize_keep_aspect_preserves_ratio_and_flips() {
        let orig = rect(100.0, 100.0, 400.0, 200.0);
        let result = resize(
            orig,
            ResizeHandle::BottomRight,
            100.0,
            0.0,
            true,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(100.0, 100.0, 500.0, 250.0));

        let result = resize(
            orig,
            ResizeHandle::BottomRight,
            0.0,
            100.0,
            true,
            false,
            no_snap(),
        );
        assert_eq!(result.rect, rect(100.0, 100.0, 600.0, 300.0));

        let flipped = resize(
            orig,
            ResizeHandle::BottomRight,
            -500.0,
            0.0,
            true,
            false,
            no_snap(),
        );
        assert_eq!(flipped.rect, rect(-300.0, 100.0, 400.0, 200.0));
    }

    #[test]
    fn resize_keep_aspect_finalize_scales_both_sides_to_minimum() {
        let orig = rect(0.0, 0.0, 400.0, 200.0);
        let tiny = resize(
            orig,
            ResizeHandle::BottomRight,
            -398.0,
            -198.0,
            true,
            false,
            no_snap(),
        );
        assert_eq!(tiny.rect, rect(0.0, 0.0, 4.0, 2.0));
        let finalized = resize(
            orig,
            ResizeHandle::BottomRight,
            -398.0,
            -198.0,
            true,
            true,
            no_snap(),
        );
        assert_eq!(finalized.rect, rect(0.0, 0.0, 32.0, 16.0));
    }

    #[test]
    fn resize_keep_aspect_snaps_only_the_closest_axis() {
        let orig = rect(0.0, 0.0, 400.0, 200.0);
        let target = rect(500.0, 250.0, 10.0, 10.0);
        let snap = SnapContext {
            canvas: (1920.0, 1080.0),
            placements: &[target],
            threshold: 8.0,
            snap_to_canvas: false,
            snap_to_placements: true,
        };
        // Raw aspect-constrained rect: 495 x 247.5. Its right edge is 5 px from
        // x=500 and its bottom edge 2.5 px from y=250; y is closer, so only y
        // snaps and x is derived from the preserved 2:1 ratio.
        let result = resize(
            orig,
            ResizeHandle::BottomRight,
            95.0,
            0.0,
            true,
            false,
            snap,
        );
        assert_eq!(result.rect, rect(0.0, 0.0, 500.0, 250.0));
        assert_eq!(result.guides.y, Some(250.0));
        assert_eq!(result.guides.x, None);
    }
}
