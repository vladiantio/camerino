use crate::config::{
    BoundsMode, HorizontalAlign, SourceKind, SourcePlacement, StrokeAlign, VerticalAlign,
};

/// Axis-aligned canvas rectangle in canvas pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

fn rotation_cos_sin(deg: f32) -> (f32, f32) {
    if !deg.is_finite() || deg == 0.0 {
        return (1.0, 0.0);
    }
    let rad = deg.to_radians();
    let mut c = rad.cos();
    let mut s = rad.sin();
    if c.abs() < 1e-6 {
        c = 0.0;
    }
    if s.abs() < 1e-6 {
        s = 0.0;
    }
    (c, s)
}

/// Normalizes a rotation in degrees to the canonical value in `(-180, 180]`,
/// quantized to 0.01 degrees. Non-finite values become 0.
pub fn normalize_rotation(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    let wrapped = deg.rem_euclid(360.0);
    let quantized = ((wrapped * 100.0).round() / 100.0).rem_euclid(360.0);
    let mut out = if quantized > 180.0 {
        quantized - 360.0
    } else {
        quantized
    };
    if out <= -180.0 {
        out = 180.0;
    }
    if out == 0.0 {
        0.0
    } else {
        out
    }
}

/// Rotates a canvas point clockwise (screen orientation, positive degrees)
/// around `(pivot_x, pivot_y)`.
pub fn rotate_point(px: f32, py: f32, pivot_x: f32, pivot_y: f32, deg: f32) -> (f32, f32) {
    let (c, s) = rotation_cos_sin(deg);
    let dx = px - pivot_x;
    let dy = py - pivot_y;
    (pivot_x + dx * c - dy * s, pivot_y + dx * s + dy * c)
}

/// Inverse of [`rotate_point`].
pub fn unrotate_point(px: f32, py: f32, pivot_x: f32, pivot_y: f32, deg: f32) -> (f32, f32) {
    let (c, s) = rotation_cos_sin(deg);
    let dx = px - pivot_x;
    let dy = py - pivot_y;
    (pivot_x + dx * c + dy * s, pivot_y - dx * s + dy * c)
}

/// Rotates a direction vector clockwise by `deg`.
pub fn rotate_vector(dx: f32, dy: f32, deg: f32) -> (f32, f32) {
    let (c, s) = rotation_cos_sin(deg);
    (dx * c - dy * s, dx * s + dy * c)
}

/// Axis-aligned bounding box of `rect` rotated around `(pivot_x, pivot_y)`.
pub fn rotated_rect_aabb(rect: Rect, pivot_x: f32, pivot_y: f32, deg: f32) -> Rect {
    let (c, s) = rotation_cos_sin(deg);
    if c == 1.0 && s == 0.0 {
        return rect;
    }
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let (rcx, rcy) = rotate_point(cx, cy, pivot_x, pivot_y, deg);
    let hw = rect.w.abs() * 0.5;
    let hh = rect.h.abs() * 0.5;
    let ex = hw * c.abs() + hh * s.abs();
    let ey = hw * s.abs() + hh * c.abs();
    Rect {
        x: rcx - ex,
        y: rcy - ey,
        w: ex * 2.0,
        h: ey * 2.0,
    }
}

/// Center of the placement's unrotated local box.
pub fn placement_pivot(placement: &SourcePlacement) -> (f32, f32) {
    let rect = placement_box(placement);
    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
}

/// Axis-aligned visual bounds of the rotated Placement Frame, used by snapping.
pub fn placement_visual_box(placement: &SourcePlacement) -> Rect {
    let rect = placement_box(placement);
    let (px, py) = placement_pivot(placement);
    rotated_rect_aabb(rect, px, py, placement.rotation)
}

/// Whether a canvas point lies inside the rotated Placement Frame.
pub fn placement_contains(placement: &SourcePlacement, x: f32, y: f32) -> bool {
    let rect = placement_box(placement);
    let (px, py) = placement_pivot(placement);
    let (lx, ly) = unrotate_point(x, y, px, py, placement.rotation);
    lx >= rect.x && lx <= rect.x + rect.w && ly >= rect.y && ly <= rect.y + rect.h
}

/// Translates a locally resized rectangle so `anchor` (a local point preserved
/// by both rectangles) keeps its original canvas position after rotating
/// around the new center.
pub fn keep_anchor_after_resize(
    orig: Rect,
    resized: Rect,
    anchor: (f32, f32),
    rotation: f32,
) -> Rect {
    let (c, s) = rotation_cos_sin(rotation);
    if c == 1.0 && s == 0.0 {
        return resized;
    }
    let orig_cx = orig.x + orig.w * 0.5;
    let orig_cy = orig.y + orig.h * 0.5;
    let new_cx = resized.x + resized.w * 0.5;
    let new_cy = resized.y + resized.h * 0.5;
    let (p0x, p0y) = rotate_point(anchor.0, anchor.1, orig_cx, orig_cy, rotation);
    let (p1x, p1y) = rotate_point(anchor.0, anchor.1, new_cx, new_cy, rotation);
    Rect {
        x: resized.x + (p0x - p1x),
        y: resized.y + (p0y - p1y),
        w: resized.w,
        h: resized.h,
    }
}

/// Geometry of a Source Placement for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacementGeometry {
    /// Scaled image before `Crop to Bounds` clipping. For `Auto` this is the
    /// direct `x/y/w/h` transform rectangle.
    pub content: Rect,
    /// Rectangle actually drawn: the content clipped to the bounds box when
    /// `Crop to Bounds` applies. Equals `content` otherwise.
    pub visible: Rect,
    /// Source-pixel crop handed to the renderer: manual crop plus any bounds
    /// clipping, so `visible` maps onto the remaining source region.
    pub crop_left: f32,
    pub crop_top: f32,
    pub crop_right: f32,
    pub crop_bottom: f32,
}

fn positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else if fallback.is_finite() && fallback > 0.0 {
        fallback
    } else {
        1.0
    }
}

fn sanitize_crop(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Bounds box size, falling back to the direct transform size when a hand-edited
/// profile enables Bounds without valid dimensions.
pub fn effective_bounds_size(placement: &SourcePlacement) -> (f32, f32) {
    (
        positive_or(placement.bounds_w, placement.w),
        positive_or(placement.bounds_h, placement.h),
    )
}

/// Rectangle used for the canvas overlay, hit-testing and canvas resizing:
/// the Bounds box when a bounds mode is active, the direct transform otherwise.
pub fn placement_box(placement: &SourcePlacement) -> Rect {
    if placement.bounds_mode == BoundsMode::Auto {
        Rect {
            x: placement.x,
            y: placement.y,
            w: placement.w,
            h: placement.h,
        }
    } else {
        let (w, h) = effective_bounds_size(placement);
        Rect {
            x: placement.x,
            y: placement.y,
            w,
            h,
        }
    }
}

/// Frame painted by Fill and Stroke: the Bounds box when Bounds is active, the
/// direct transform otherwise. Returns `None` when the frame is not drawable.
pub fn decoration_frame(placement: &SourcePlacement) -> Option<Rect> {
    let rect = placement_box(placement);
    if rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
    {
        Some(rect)
    } else {
        None
    }
}

/// Whether the Fill layer applies to a Source kind. Solid Color paints its own
/// uniform color as content, so it has no separate Fill.
pub fn fill_applies(kind: Option<&SourceKind>) -> bool {
    !matches!(kind, Some(SourceKind::SolidColor { .. }))
}

/// Silhouette used by Outer and Inner shadows: the Placement Frame when Fill or
/// Stroke is enabled, otherwise the visible content rectangle. Fill does not
/// apply to Solid Color. Returns `None` when nothing is painted, so no shadow
/// is cast.
pub fn shadow_silhouette(
    placement: &SourcePlacement,
    visible_content: Option<Rect>,
    kind: Option<&SourceKind>,
) -> Option<Rect> {
    if (placement.fill_enabled && fill_applies(kind)) || placement.stroke_enabled {
        decoration_frame(placement)
    } else {
        visible_content.filter(|rect| {
            rect.x.is_finite()
                && rect.y.is_finite()
                && rect.w.is_finite()
                && rect.h.is_finite()
                && rect.w > 0.0
                && rect.h > 0.0
        })
    }
}

/// Sanitizes a Corner Radius and clamps it to half the shorter side of `rect`,
/// so an oversized radius becomes a pill/stadium shape.
pub fn clamped_corner_radius(radius: f32, rect: Rect) -> f32 {
    if !radius.is_finite() || radius <= 0.0 {
        return 0.0;
    }
    let limit = rect.w.abs().min(rect.h.abs()) * 0.5;
    radius.min(limit.max(0.0))
}

/// Signed-distance bounds `(inner, outer)` of a Stroke relative to the
/// Placement frame, in canvas pixels: negative distances lie inside the frame,
/// positive distances outside. Returns `None` when the thickness draws nothing.
pub fn stroke_distances(width: f32, align: StrokeAlign) -> Option<(f32, f32)> {
    if !width.is_finite() || width <= 0.0 {
        return None;
    }
    Some(match align {
        StrokeAlign::Inside => (-width, 0.0),
        StrokeAlign::Center => (-width * 0.5, width * 0.5),
        StrokeAlign::Outside => (0.0, width),
    })
}

/// Intrinsic source size used by Bounds, after runtime lookup. Solid Color has
/// no intrinsic size of its own, so its stored `Auto` width/height define the
/// reference aspect.
pub fn intrinsic_size(
    kind: &SourceKind,
    placement: &SourcePlacement,
    runtime_dims: Option<(f32, f32)>,
) -> Option<(f32, f32)> {
    if matches!(kind, SourceKind::SolidColor { .. }) {
        return Some((positive_or(placement.w, 1.0), positive_or(placement.h, 1.0)));
    }
    runtime_dims.filter(|(w, h)| w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0)
}

fn horizontal_offset(align: HorizontalAlign, box_w: f32, content_w: f32) -> f32 {
    match align {
        HorizontalAlign::Left => 0.0,
        HorizontalAlign::Center => (box_w - content_w) / 2.0,
        HorizontalAlign::Right => box_w - content_w,
    }
}

fn vertical_offset(align: VerticalAlign, box_h: f32, content_h: f32) -> f32 {
    match align {
        VerticalAlign::Top => 0.0,
        VerticalAlign::Center => (box_h - content_h) / 2.0,
        VerticalAlign::Bottom => box_h - content_h,
    }
}

/// Computes the placement geometry for `placement`.
///
/// `Auto` needs no intrinsic size. Bounds modes need `intrinsic` to be the
/// source dimensions in pixels before the manual crop.
pub fn placement_geometry(
    placement: &SourcePlacement,
    intrinsic: Option<(f32, f32)>,
) -> Option<PlacementGeometry> {
    if placement.bounds_mode == BoundsMode::Auto {
        let rect = Rect {
            x: placement.x,
            y: placement.y,
            w: placement.w,
            h: placement.h,
        };
        return Some(PlacementGeometry {
            content: rect,
            visible: rect,
            crop_left: placement.crop_left,
            crop_top: placement.crop_top,
            crop_right: placement.crop_right,
            crop_bottom: placement.crop_bottom,
        });
    }

    let (src_w, src_h) = intrinsic?;
    if !(src_w.is_finite() && src_h.is_finite() && src_w > 0.0 && src_h > 0.0) {
        return None;
    }

    let manual_left = sanitize_crop(placement.crop_left);
    let manual_top = sanitize_crop(placement.crop_top);
    let manual_right = sanitize_crop(placement.crop_right);
    let manual_bottom = sanitize_crop(placement.crop_bottom);
    let src_crop_w = src_w - manual_left - manual_right;
    let src_crop_h = src_h - manual_top - manual_bottom;
    if src_crop_w <= 0.0 || src_crop_h <= 0.0 {
        return None;
    }

    let (box_w, box_h) = effective_bounds_size(placement);
    let mode = placement.bounds_mode;
    let (content_w, content_h) = match mode {
        BoundsMode::Stretch => (box_w, box_h),
        BoundsMode::Fit => {
            let scale = (box_w / src_crop_w).min(box_h / src_crop_h);
            (src_crop_w * scale, src_crop_h * scale)
        }
        BoundsMode::Cover => {
            let scale = (box_w / src_crop_w).max(box_h / src_crop_h);
            (src_crop_w * scale, src_crop_h * scale)
        }
        BoundsMode::FillWidth => {
            let scale = box_w / src_crop_w;
            (box_w, src_crop_h * scale)
        }
        BoundsMode::FillHeight => {
            let scale = box_h / src_crop_h;
            (src_crop_w * scale, box_h)
        }
        BoundsMode::MaxOnly => {
            let scale = (box_w / src_crop_w).min(box_h / src_crop_h).min(1.0);
            (src_crop_w * scale, src_crop_h * scale)
        }
        BoundsMode::Auto => unreachable!("handled above"),
    };

    let (offset_x, offset_y) = if mode == BoundsMode::Stretch {
        (0.0, 0.0)
    } else {
        (
            horizontal_offset(placement.bounds_align_x, box_w, content_w),
            vertical_offset(placement.bounds_align_y, box_h, content_h),
        )
    };
    let content = Rect {
        x: placement.x + offset_x,
        y: placement.y + offset_y,
        w: content_w,
        h: content_h,
    };

    let mut crop_left = manual_left;
    let mut crop_top = manual_top;
    let mut crop_right = manual_right;
    let mut crop_bottom = manual_bottom;
    let mut visible = content;

    if placement.crop_to_bounds && mode.can_crop_to_bounds() {
        let x0 = content.x.max(placement.x);
        let y0 = content.y.max(placement.y);
        let x1 = (content.x + content.w).min(placement.x + box_w);
        let y1 = (content.y + content.h).min(placement.y + box_h);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        if content.w > 0.0 {
            let source_per_dest = src_crop_w / content.w;
            crop_left += (x0 - content.x) * source_per_dest;
            crop_right += ((content.x + content.w) - x1) * source_per_dest;
        }
        if content.h > 0.0 {
            let source_per_dest = src_crop_h / content.h;
            crop_top += (y0 - content.y) * source_per_dest;
            crop_bottom += ((content.y + content.h) - y1) * source_per_dest;
        }
        visible = Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        };
    }

    Some(PlacementGeometry {
        content,
        visible,
        crop_left: sanitize_crop(crop_left),
        crop_top: sanitize_crop(crop_top),
        crop_right: sanitize_crop(crop_right),
        crop_bottom: sanitize_crop(crop_bottom),
    })
}

/// Visible rendered size for the inspector, if it can be computed.
pub fn rendered_size(
    placement: &SourcePlacement,
    kind: &SourceKind,
    runtime_dims: Option<(f32, f32)>,
) -> Option<(f32, f32)> {
    let intrinsic = intrinsic_size(kind, placement, runtime_dims);
    placement_geometry(placement, intrinsic).map(|g| (g.visible.w, g.visible.h))
}

/// Applies a mode change from the inspector.
///
/// Entering Bounds seeds its dimensions from the current direct transform size;
/// leaving Bounds bakes the visible result (including effective bounds clipping)
/// into the direct `x/y/w/h` transform and manual crop so nothing jumps, shifting
/// the baked frame for rotated placements so its center matches the old rotated
/// visible center. Moving between Bounds modes keeps the bounds box and alignment.
pub fn set_bounds_mode(
    placement: &mut SourcePlacement,
    new_mode: BoundsMode,
    kind: &SourceKind,
    runtime_dims: Option<(f32, f32)>,
) -> bool {
    if placement.bounds_mode == new_mode {
        return false;
    }
    if !placement.bounds_mode.is_active() {
        placement.bounds_w = positive_or(placement.w, 1.0);
        placement.bounds_h = positive_or(placement.h, 1.0);
        placement.bounds_mode = new_mode;
        return true;
    }
    if !new_mode.is_active() {
        let intrinsic = intrinsic_size(kind, placement, runtime_dims);
        match placement_geometry(placement, intrinsic) {
            Some(geometry) => {
                let visible = geometry.visible;
                let rotation = normalize_rotation(placement.rotation);
                let (mut x, mut y) = (visible.x, visible.y);
                if rotation != 0.0 {
                    // Keep the rotated content where it was: the new direct
                    // frame rotates around its own center, so translate it to
                    // the old rotated center of the visible rectangle.
                    let (old_px, old_py) = placement_pivot(placement);
                    let view_cx = visible.x + visible.w * 0.5;
                    let view_cy = visible.y + visible.h * 0.5;
                    let (rot_cx, rot_cy) = rotate_point(view_cx, view_cy, old_px, old_py, rotation);
                    x += rot_cx - view_cx;
                    y += rot_cy - view_cy;
                }
                placement.x = x;
                placement.y = y;
                placement.w = positive_or(visible.w, 1.0);
                placement.h = positive_or(visible.h, 1.0);
                placement.crop_left = geometry.crop_left;
                placement.crop_top = geometry.crop_top;
                placement.crop_right = geometry.crop_right;
                placement.crop_bottom = geometry.crop_bottom;
            }
            None => {
                let (box_w, box_h) = effective_bounds_size(placement);
                placement.w = box_w;
                placement.h = box_h;
            }
        }
        placement.bounds_mode = BoundsMode::Auto;
        return true;
    }
    placement.bounds_mode = new_mode;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;

    fn approx(a: f32, b: f32) {
        assert!(
            (a - b).abs() <= 1e-2,
            "expected {b}, got {a} (difference {})",
            (a - b).abs()
        );
    }

    fn placement() -> SourcePlacement {
        let kind = SourceKind::Image {
            path: String::new(),
        };
        let mut p = SourcePlacement::new("src-1", &kind, 1920, 1080);
        p.x = 100.0;
        p.y = 50.0;
        p.w = 800.0;
        p.h = 600.0;
        p
    }

    fn image_kind() -> SourceKind {
        SourceKind::Image {
            path: String::new(),
        }
    }

    #[test]
    fn normalize_rotation_quantizes_and_wraps() {
        assert_eq!(normalize_rotation(0.0), 0.0);
        assert_eq!(normalize_rotation(f32::NAN), 0.0);
        assert_eq!(normalize_rotation(f32::INFINITY), 0.0);
        assert_eq!(normalize_rotation(180.0), 180.0);
        assert_eq!(normalize_rotation(-180.0), 180.0);
        assert_eq!(normalize_rotation(181.0), -179.0);
        assert_eq!(normalize_rotation(-181.0), 179.0);
        assert_eq!(normalize_rotation(360.0), 0.0);
        assert_eq!(normalize_rotation(359.999), 0.0);
        approx(normalize_rotation(12.346), 12.35);
        approx(normalize_rotation(12.344), 12.34);
        assert_eq!(normalize_rotation(-0.001), 0.0);
    }

    #[test]
    fn rotation_geometry_swaps_axes_and_hit_tests_the_rotated_frame() {
        let mut p = placement();
        p.x = 100.0;
        p.y = 50.0;
        p.w = 200.0;
        p.h = 100.0;
        p.rotation = 90.0;
        let (px, py) = placement_pivot(&p);
        approx(px, 200.0);
        approx(py, 100.0);
        let aabb = placement_visual_box(&p);
        approx(aabb.x, 150.0);
        approx(aabb.y, 0.0);
        approx(aabb.w, 100.0);
        approx(aabb.h, 200.0);
        assert!(placement_contains(&p, 200.0, 10.0));
        assert!(!placement_contains(&p, 110.0, 100.0));
        assert!(!placement_contains(&p, 251.0, 100.0));
        assert!(placement_contains(&p, 200.0, 199.0));

        p.rotation = 45.0;
        let diagonal = placement_visual_box(&p);
        let expected = (200.0 + 100.0) * std::f32::consts::FRAC_1_SQRT_2;
        approx(diagonal.w, expected);
        approx(diagonal.h, expected);
        let (cx, cy) = placement_pivot(&p);
        approx(diagonal.x + diagonal.w * 0.5, cx);
        approx(diagonal.y + diagonal.h * 0.5, cy);
    }

    #[test]
    fn keep_anchor_after_resize_holds_opposite_corner_in_canvas() {
        let orig = Rect {
            x: 100.0,
            y: 50.0,
            w: 200.0,
            h: 100.0,
        };
        let rotation = 90.0;
        let anchor = (100.0, 100.0);
        let resized = Rect {
            x: 100.0,
            y: 50.0,
            w: 250.0,
            h: 100.0,
        };
        let (ocx, ocy) = (200.0, 100.0);
        let original_anchor = rotate_point(anchor.0, anchor.1, ocx, ocy, rotation);
        let adjusted = keep_anchor_after_resize(orig, resized, anchor, rotation);
        approx(adjusted.w, 250.0);
        approx(adjusted.h, 100.0);
        let tx = adjusted.x - resized.x;
        let ty = adjusted.y - resized.y;
        let (ncx, ncy) = (adjusted.x + adjusted.w * 0.5, adjusted.y + adjusted.h * 0.5);
        let new_anchor = rotate_point(anchor.0 + tx, anchor.1 + ty, ncx, ncy, rotation);
        approx(new_anchor.0, original_anchor.0);
        approx(new_anchor.1, original_anchor.1);

        let unrotated = keep_anchor_after_resize(orig, resized, anchor, 0.0);
        assert_eq!(unrotated, resized);
    }

    #[test]
    fn returning_to_auto_preserves_rotated_bounds_visual_center() {
        let kind = image_kind();
        let mut p = placement();
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        p.bounds_align_x = HorizontalAlign::Left;
        p.bounds_align_y = VerticalAlign::Top;
        p.rotation = 90.0;
        let before = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        let (old_px, old_py) = placement_pivot(&p);
        let view_cx = before.visible.x + before.visible.w * 0.5;
        let view_cy = before.visible.y + before.visible.h * 0.5;
        let expected_center = rotate_point(view_cx, view_cy, old_px, old_py, 90.0);
        assert!(set_bounds_mode(
            &mut p,
            BoundsMode::Auto,
            &kind,
            Some((1920.0, 1080.0))
        ));
        let (new_px, new_py) = placement_pivot(&p);
        approx(new_px, expected_center.0);
        approx(new_py, expected_center.1);
        approx(p.w, before.visible.w);
        approx(p.h, before.visible.h);
        assert_eq!(p.rotation, 90.0);
    }

    #[test]
    fn auto_uses_direct_transform_and_manual_crop() {
        let mut p = placement();
        p.crop_left = 12.0;
        p.crop_bottom = 4.0;
        let g = placement_geometry(&p, None).unwrap();
        assert_eq!(
            g.visible,
            Rect {
                x: 100.0,
                y: 50.0,
                w: 800.0,
                h: 600.0
            }
        );
        assert_eq!(g.content, g.visible);
        assert_eq!((g.crop_left, g.crop_bottom), (12.0, 4.0));
        assert_eq!(placement_box(&p), g.visible);
    }

    #[test]
    fn entering_bounds_seeds_dimensions_from_direct_transform() {
        let mut p = placement();
        let kind = image_kind();
        assert!(set_bounds_mode(
            &mut p,
            BoundsMode::Fit,
            &kind,
            Some((1920.0, 1080.0))
        ));
        assert_eq!(p.bounds_mode, BoundsMode::Fit);
        approx(p.bounds_w, 800.0);
        approx(p.bounds_h, 600.0);
        assert_eq!(
            placement_box(&p),
            Rect {
                x: 100.0,
                y: 50.0,
                w: 800.0,
                h: 600.0
            }
        );
    }

    #[test]
    fn fit_preserves_aspect_and_centers_within_the_box() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.content.w, 1000.0);
        approx(g.content.h, 562.5);
        approx(g.content.x, 100.0);
        approx(g.content.y, 50.0 + (1000.0 - 562.5) / 2.0);
        assert_eq!(g.visible, g.content);
    }

    #[test]
    fn fit_alignment_moves_content_inside_the_box() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        p.bounds_align_x = HorizontalAlign::Right;
        p.bounds_align_y = VerticalAlign::Bottom;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.content.w, 1000.0);
        approx(g.content.h, 562.5);
        assert_eq!(g.visible, g.content);
        approx(g.content.x, 100.0);
        approx(g.content.y, 50.0 + 1000.0 - 562.5);
    }

    #[test]
    fn stretch_fills_the_box_ignoring_alignment_and_crop_to_bounds() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Stretch;
        p.bounds_w = 1000.0;
        p.bounds_h = 400.0;
        p.bounds_align_x = HorizontalAlign::Right;
        p.bounds_align_y = VerticalAlign::Bottom;
        p.crop_to_bounds = true;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        assert_eq!(
            g.visible,
            Rect {
                x: 100.0,
                y: 50.0,
                w: 1000.0,
                h: 400.0
            }
        );
        assert_eq!(g.visible, g.content);
        assert_eq!(
            (g.crop_left, g.crop_top, g.crop_right, g.crop_bottom),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn cover_overflows_the_box_until_crop_to_bounds_is_enabled() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Cover;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.content.w, 1000.0 * 1920.0 / 1080.0);
        approx(g.content.h, 1000.0);
        approx(g.content.x, 100.0 + (1000.0 - g.content.w) / 2.0);
        approx(g.content.y, 50.0);
        assert_eq!(g.visible, g.content);
        assert_eq!((g.crop_left, g.crop_right), (0.0, 0.0));

        p.crop_to_bounds = true;
        let clipped = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        assert_eq!(
            clipped.visible,
            Rect {
                x: 100.0,
                y: 50.0,
                w: 1000.0,
                h: 1000.0
            }
        );
        approx(clipped.crop_left, 420.0);
        approx(clipped.crop_right, 420.0);
        approx(clipped.crop_top, 0.0);
        approx(clipped.crop_bottom, 0.0);
    }

    #[test]
    fn cover_crop_to_bounds_respects_alignment() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Cover;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        p.crop_to_bounds = true;
        p.bounds_align_x = HorizontalAlign::Left;
        p.bounds_align_y = VerticalAlign::Top;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        assert_eq!(g.content.x, 100.0);
        assert_eq!(
            g.visible,
            Rect {
                x: 100.0,
                y: 50.0,
                w: 1000.0,
                h: 1000.0
            }
        );
        approx(g.crop_left, 0.0);
        approx(g.crop_right, 840.0);

        p.bounds_align_x = HorizontalAlign::Right;
        let right = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(right.crop_left, 840.0);
        approx(right.crop_right, 0.0);
    }

    #[test]
    fn fill_width_scales_by_box_width_and_aligns_vertically() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::FillWidth;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        p.bounds_align_y = VerticalAlign::Bottom;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.content.w, 1000.0);
        approx(g.content.h, 562.5);
        approx(g.content.x, 100.0);
        approx(g.content.y, 50.0 + 1000.0 - 562.5);
        assert_eq!(g.visible, g.content);

        p.bounds_h = 400.0;
        p.bounds_align_y = VerticalAlign::Top;
        p.crop_to_bounds = true;
        let clipped = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        assert_eq!(
            clipped.visible,
            Rect {
                x: 100.0,
                y: 50.0,
                w: 1000.0,
                h: 400.0
            }
        );
        approx(clipped.crop_top, 0.0);
        approx(clipped.crop_bottom, 312.0);
    }

    #[test]
    fn fill_height_scales_by_box_height_and_aligns_horizontally() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::FillHeight;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        p.bounds_align_x = HorizontalAlign::Left;
        p.crop_to_bounds = true;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.content.w, 1000.0 * 1920.0 / 1080.0);
        approx(g.content.h, 1000.0);
        approx(g.content.x, 100.0);
        assert_eq!(
            g.visible,
            Rect {
                x: 100.0,
                y: 50.0,
                w: 1000.0,
                h: 1000.0
            }
        );
        approx(g.crop_left, 0.0);
        approx(g.crop_right, 840.0);
    }

    #[test]
    fn max_only_caps_at_native_size_and_falls_back_to_fit() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::MaxOnly;
        p.bounds_w = 1000.0;
        p.bounds_h = 1000.0;
        let small = placement_geometry(&p, Some((800.0, 600.0))).unwrap();
        approx(small.content.w, 800.0);
        approx(small.content.h, 600.0);
        approx(small.content.x, 100.0 + 100.0);
        approx(small.content.y, 50.0 + 200.0);

        let large = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(large.content.w, 1000.0);
        approx(large.content.h, 562.5);
        approx(large.content.x, 100.0);
        approx(large.content.y, 50.0 + (1000.0 - 562.5) / 2.0);
    }

    #[test]
    fn manual_crop_is_applied_before_bounds_calculation() {
        let mut p = placement();
        p.crop_left = 100.0;
        p.crop_top = 90.0;
        p.crop_right = 100.0;
        p.crop_bottom = 90.0;
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 860.0;
        p.bounds_h = 450.0;
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.content.w, 860.0);
        approx(g.content.h, 450.0);
        approx(g.visible.x, 100.0);
        approx(g.visible.y, 50.0);
        approx(g.crop_left, 100.0);
        approx(g.crop_top, 90.0);
        approx(g.crop_right, 100.0);
        approx(g.crop_bottom, 90.0);
    }

    #[test]
    fn solid_color_uses_stored_auto_size_as_reference_aspect() {
        let kind = SourceKind::SolidColor {
            color: "#000000".into(),
        };
        let mut p = SourcePlacement::new("src-1", &kind, 1920, 1080);
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 960.0;
        p.bounds_h = 540.0;
        assert_eq!(
            intrinsic_size(&kind, &p, Some((1.0, 1.0))),
            Some((1920.0, 1080.0))
        );
        let g = placement_geometry(&p, intrinsic_size(&kind, &p, Some((1.0, 1.0)))).unwrap();
        approx(g.visible.w, 960.0);
        approx(g.visible.h, 540.0);

        p.bounds_w = 800.0;
        p.bounds_h = 800.0;
        let g = placement_geometry(&p, intrinsic_size(&kind, &p, None)).unwrap();
        approx(g.visible.w, 800.0);
        approx(g.visible.h, 450.0);
        approx(g.visible.y, (800.0 - 450.0) / 2.0);
    }

    #[test]
    fn returning_to_auto_bakes_visible_rect_and_effective_crop() {
        let kind = image_kind();
        let mut p = placement();
        p.bounds_mode = BoundsMode::Cover;
        p.bounds_w = 500.0;
        p.bounds_h = 500.0;
        p.crop_to_bounds = true;
        assert!(set_bounds_mode(
            &mut p,
            BoundsMode::Auto,
            &kind,
            Some((1920.0, 1080.0))
        ));
        assert_eq!(p.bounds_mode, BoundsMode::Auto);
        approx(p.x, 100.0);
        approx(p.y, 50.0);
        approx(p.w, 500.0);
        approx(p.h, 500.0);
        approx(p.crop_left, 420.0);
        approx(p.crop_right, 420.0);
        approx(p.crop_top, 0.0);
        approx(p.crop_bottom, 0.0);
        let g = placement_geometry(&p, Some((1920.0, 1080.0))).unwrap();
        approx(g.visible.w, 500.0);
        approx(g.visible.h, 500.0);
    }

    #[test]
    fn returning_to_auto_from_centered_fit_preserves_position_and_size() {
        let kind = image_kind();
        let mut p = placement();
        assert!(set_bounds_mode(
            &mut p,
            BoundsMode::Fit,
            &kind,
            Some((1920.0, 1080.0))
        ));
        let before = placement_geometry(&p, Some((1920.0, 1080.0)))
            .unwrap()
            .visible;
        assert!(set_bounds_mode(
            &mut p,
            BoundsMode::Auto,
            &kind,
            Some((1920.0, 1080.0))
        ));
        approx(p.x, before.x);
        approx(p.y, before.y);
        approx(p.w, before.w);
        approx(p.h, before.h);
        // The baked direct transform draws at exactly the previous visible rect.
        let after = placement_geometry(&p, Some((1920.0, 1080.0)))
            .unwrap()
            .visible;
        assert_eq!(after, before);
    }

    #[test]
    fn switching_between_bounds_modes_keeps_box_and_alignment() {
        let kind = image_kind();
        let mut p = placement();
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 640.0;
        p.bounds_h = 360.0;
        p.bounds_align_x = HorizontalAlign::Right;
        p.bounds_align_y = VerticalAlign::Bottom;
        assert!(set_bounds_mode(
            &mut p,
            BoundsMode::Cover,
            &kind,
            Some((1920.0, 1080.0))
        ));
        assert_eq!(p.bounds_mode, BoundsMode::Cover);
        approx(p.bounds_w, 640.0);
        approx(p.bounds_h, 360.0);
        assert_eq!(p.bounds_align_x, HorizontalAlign::Right);
        assert_eq!(p.bounds_align_y, VerticalAlign::Bottom);
    }

    #[test]
    fn bounds_fields_are_optional_in_existing_profiles() {
        let legacy = r#"
[[sources]]
id = "src-1"
name = "Image"
type = "image"
path = ""

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.placements]]
source_id = "src-1"
x = 10.0
y = 20.0
w = 300.0
h = 200.0
"#;
        let mut profile: Profile = toml::from_str(legacy).unwrap();
        let p = &profile.scenes[0].placements[0];
        assert_eq!(p.bounds_mode, BoundsMode::Auto);
        assert_eq!(p.bounds_align_x, HorizontalAlign::Center);
        assert_eq!(p.bounds_align_y, VerticalAlign::Center);
        assert!(!p.crop_to_bounds);
        assert_eq!((p.x, p.y, p.w, p.h), (10.0, 20.0, 300.0, 200.0));
        profile.normalize();
        assert_eq!(
            profile.scenes[0].placements[0].bounds_mode,
            BoundsMode::Auto
        );
    }

    #[test]
    fn bounds_fields_roundtrip_and_normalize_invalid_sizes() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::FillHeight;
        p.bounds_align_x = HorizontalAlign::Right;
        p.bounds_align_y = VerticalAlign::Top;
        p.bounds_w = 640.0;
        p.bounds_h = 360.0;
        p.crop_to_bounds = true;
        let mut profile = Profile::default();
        profile.sources.push(crate::config::SourceConfig::new(
            "src-1",
            "Image",
            image_kind(),
        ));
        profile.scenes[0].placements.push(p.clone());
        let text = toml::to_string_pretty(&profile).unwrap();
        let parsed: Profile = toml::from_str(&text).unwrap();
        assert_eq!(parsed, profile);
        assert_eq!(parsed.scenes[0].placements[0], p);

        let hand_edited = text.replace("bounds_w = 640.0", "bounds_w = 0.0");
        let normalized: Profile = toml::from_str(&hand_edited).unwrap();
        approx(normalized.scenes[0].placements[0].bounds_w, p.w);
        assert!(normalized.scenes[0].placements[0].bounds_h > 0.0);
    }

    #[test]
    fn invalid_crop_yields_no_bounds_geometry() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 400.0;
        p.bounds_h = 400.0;
        p.crop_left = 1000.0;
        p.crop_right = 1000.0;
        assert!(placement_geometry(&p, Some((1920.0, 1080.0))).is_none());
    }

    #[test]
    fn decoration_frame_uses_bounds_box_and_skips_invalid_frames() {
        let mut p = placement();
        assert_eq!(
            decoration_frame(&p),
            Some(Rect {
                x: 100.0,
                y: 50.0,
                w: 800.0,
                h: 600.0
            })
        );
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 500.0;
        p.bounds_h = 400.0;
        assert_eq!(
            decoration_frame(&p),
            Some(Rect {
                x: 100.0,
                y: 50.0,
                w: 500.0,
                h: 400.0
            })
        );
        p.bounds_mode = BoundsMode::Auto;
        p.w = 0.0;
        assert_eq!(decoration_frame(&p), None);
        p.w = -10.0;
        assert_eq!(decoration_frame(&p), None);
        p.w = f32::NAN;
        assert_eq!(decoration_frame(&p), None);
    }

    #[test]
    fn shadow_silhouette_prefers_frame_only_when_fill_or_stroke_is_enabled() {
        let mut p = placement();
        p.bounds_mode = BoundsMode::Fit;
        p.bounds_w = 500.0;
        p.bounds_h = 400.0;
        let content = Rect {
            x: 100.0,
            y: 50.0,
            w: 400.0,
            h: 300.0,
        };
        let kind = image_kind();
        assert_eq!(
            shadow_silhouette(&p, Some(content), Some(&kind)),
            Some(content)
        );
        assert_eq!(shadow_silhouette(&p, None, Some(&kind)), None);

        p.fill_enabled = true;
        let frame = decoration_frame(&p).unwrap();
        assert_eq!(
            shadow_silhouette(&p, Some(content), Some(&kind)),
            Some(frame)
        );

        let solid = SourceKind::SolidColor {
            color: "#000000".into(),
        };
        assert_eq!(
            shadow_silhouette(&p, Some(content), Some(&solid)),
            Some(content)
        );

        p.fill_enabled = false;
        p.stroke_enabled = true;
        assert_eq!(
            shadow_silhouette(&p, Some(content), Some(&kind)),
            Some(frame)
        );
        assert_eq!(
            shadow_silhouette(&p, Some(content), Some(&solid)),
            Some(frame)
        );

        p.stroke_enabled = false;
        p.w = 0.0;
        assert_eq!(
            shadow_silhouette(
                &p,
                Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 10.0,
                }),
                Some(&kind)
            ),
            None
        );
    }

    #[test]
    fn clamped_corner_radius_sanitizes_and_limits_to_half_the_shorter_side() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 40.0,
        };
        assert_eq!(clamped_corner_radius(0.0, rect), 0.0);
        assert_eq!(clamped_corner_radius(-4.0, rect), 0.0);
        assert_eq!(clamped_corner_radius(f32::NAN, rect), 0.0);
        assert_eq!(clamped_corner_radius(f32::INFINITY, rect), 0.0);
        assert_eq!(clamped_corner_radius(12.5, rect), 12.5);
        assert_eq!(clamped_corner_radius(500.0, rect), 20.0);
        let degenerate = Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 40.0,
        };
        assert_eq!(clamped_corner_radius(10.0, degenerate), 0.0);
    }

    #[test]
    fn stroke_distances_cover_alignments_and_invalid_widths() {
        assert_eq!(stroke_distances(0.0, StrokeAlign::Inside), None);
        assert_eq!(stroke_distances(-3.0, StrokeAlign::Inside), None);
        assert_eq!(stroke_distances(f32::NAN, StrokeAlign::Inside), None);
        assert_eq!(stroke_distances(f32::INFINITY, StrokeAlign::Inside), None);
        assert_eq!(
            stroke_distances(8.0, StrokeAlign::Inside),
            Some((-8.0, 0.0))
        );
        assert_eq!(
            stroke_distances(8.0, StrokeAlign::Center),
            Some((-4.0, 4.0))
        );
        assert_eq!(
            stroke_distances(8.0, StrokeAlign::Outside),
            Some((0.0, 8.0))
        );
    }
}
