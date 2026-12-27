use crate::bounds::Rect;

/// Minimum width and height enforced while resizing a Source Placement on the canvas.
pub const MIN_SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapMode {
    Move,
    Resize,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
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
}
