use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Number of logical pixels that span an integer number of device pixels at
/// `scale`. GTK's graphics offload requires both the logical and the scaled
/// destination rectangles to be integral; allocating on multiples of this
/// grid guarantees the scaled one is integral too.
pub fn device_grid_for_scale(scale: f64) -> i32 {
    if !scale.is_finite() || scale <= 0.0 {
        return 1;
    }
    if (scale - scale.round()).abs() <= 1e-6 {
        return 1;
    }
    for grid in 1..=64 {
        let device = grid as f64 * scale;
        if (device - device.round()).abs() <= 1e-4 {
            return grid;
        }
    }
    1
}

fn align_center_offset(first_grid: i32, grid: i32, slack: i32) -> i32 {
    if slack < first_grid {
        return 0;
    }
    let steps = (slack - first_grid) / grid;
    let target = (slack as f64 / 2.0 - first_grid as f64) / grid as f64;
    let k = target.round().clamp(0.0, steps as f64) as i32;
    first_grid + k * grid
}

/// Computes the local rectangle for the preview texture inside a widget of
/// `avail_w` x `avail_h` logical pixels whose surface-absolute origin is
/// `(origin_x, origin_y)`. The rectangle preserves `aspect_w:aspect_h` as
/// closely as the device pixel grid allows, is centered, and has both its
/// local and its temporary device coordinates integral so GtkGraphicsOffload
/// can attach it as a subsurface.
pub fn aligned_preview_rect(
    avail_w: i32,
    avail_h: i32,
    origin_x: i32,
    origin_y: i32,
    aspect_w: u32,
    aspect_h: u32,
    scale: f64,
) -> PreviewRect {
    if avail_w <= 0 || avail_h <= 0 || aspect_w == 0 || aspect_h == 0 {
        return PreviewRect::default();
    }
    let grid = device_grid_for_scale(scale).max(1);
    let first_x = (grid - origin_x.rem_euclid(grid)) % grid;
    let first_y = (grid - origin_y.rem_euclid(grid)) % grid;
    if avail_w < first_x || avail_h < first_y {
        return PreviewRect::default();
    }
    let max_w = ((avail_w - first_x) / grid) * grid;
    let max_h = ((avail_h - first_y) / grid) * grid;
    if max_w < grid || max_h < grid {
        return PreviewRect::default();
    }
    let aw = aspect_w as f64;
    let ah = aspect_h as f64;
    let ideal_aspect = aw / ah;
    let snap = |value: f64, max: i32| -> i32 {
        let steps = (value / grid as f64).round() as i32;
        (steps * grid).clamp(grid, max)
    };
    let (width, height) = if (max_w as f64 / max_h as f64) > ideal_aspect {
        let height = max_h;
        let width = snap(height as f64 * aw / ah, max_w);
        (width, height)
    } else {
        let width = max_w;
        let height = snap(width as f64 * ah / aw, max_h);
        (width, height)
    };
    let x = align_center_offset(first_x, grid, avail_w - width);
    let y = align_center_offset(first_y, grid, avail_h - height);
    PreviewRect {
        x,
        y,
        width,
        height,
    }
}

/// Maps a canvas coordinate to overlay coordinates and back. The preview
/// texture fills `rect` in overlay-local coordinates; this applies the same
/// mapping used to draw selection outlines and interpret pointer input.
pub fn view_transform(rect: PreviewRect, canvas_w: f64, canvas_h: f64) -> Option<(f64, f64, f64)> {
    if rect.width <= 0 || rect.height <= 0 || canvas_w <= 0.0 || canvas_h <= 0.0 {
        return None;
    }
    let aw = rect.width as f64;
    let ah = rect.height as f64;
    let scale = (aw / canvas_w).min(ah / canvas_h);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let off_x = rect.x as f64 + (aw - canvas_w * scale) / 2.0;
    let off_y = rect.y as f64 + (ah - canvas_h * scale) / 2.0;
    Some((scale, off_x, off_y))
}

mod imp {
    use super::*;

    pub struct SnappedPreview {
        pub child: RefCell<Option<gtk4::Widget>>,
        pub aspect: Cell<(u32, u32)>,
        pub rect_sink: RefCell<Option<Rc<Cell<PreviewRect>>>>,
    }

    impl Default for SnappedPreview {
        fn default() -> Self {
            Self {
                child: RefCell::new(None),
                aspect: Cell::new((1920, 1080)),
                rect_sink: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SnappedPreview {
        const NAME: &'static str = "CamerinoSnappedPreview";
        type Type = super::SnappedPreview;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for SnappedPreview {
        fn dispose(&self) {
            if let Some(child) = self.child.borrow_mut().take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for SnappedPreview {
        fn measure(&self, orientation: gtk4::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if let Some(child) = self.child.borrow().as_ref() {
                child.measure(orientation, for_size)
            } else {
                (0, 0, -1, -1)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let obj = self.obj();
            let widget: &gtk4::Widget = obj.upcast_ref();
            let (aspect_w, aspect_h) = self.aspect.get();
            let (origin_x, origin_y) = widget_surface_origin(widget);
            let scale = widget_surface_scale(widget);
            let rect =
                aligned_preview_rect(width, height, origin_x, origin_y, aspect_w, aspect_h, scale);
            if let Some(sink) = self.rect_sink.borrow().as_ref() {
                sink.set(rect);
            }
            if let Some(child) = self.child.borrow().as_ref() {
                let allocation = gtk4::gdk::Rectangle::new(rect.x, rect.y, rect.width, rect.height);
                child.size_allocate(&allocation, baseline);
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            if let Some(child) = self.child.borrow().as_ref() {
                self.obj().snapshot_child(child, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct SnappedPreview(ObjectSubclass<imp::SnappedPreview>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl SnappedPreview {
    pub fn new() -> Self {
        let widget: Self = glib::Object::new();
        widget.connect_map(|widget| widget.queue_resize());
        widget.connect_scale_factor_notify(|widget| widget.queue_resize());
        widget
    }

    pub fn set_child(&self, child: &impl IsA<gtk4::Widget>) {
        let child = child.as_ref().clone();
        if let Some(old) = self.imp().child.borrow_mut().replace(child.clone()) {
            old.unparent();
        }
        child.set_parent(self);
        self.queue_resize();
    }

    pub fn set_aspect(&self, width: u32, height: u32) {
        let aspect = (width.max(1), height.max(1));
        if self.imp().aspect.get() != aspect {
            self.imp().aspect.set(aspect);
            self.queue_resize();
        }
    }

    pub fn set_rect_sink(&self, sink: Rc<Cell<PreviewRect>>) {
        self.imp().rect_sink.replace(Some(sink));
    }
}

impl Default for SnappedPreview {
    fn default() -> Self {
        Self::new()
    }
}

fn widget_surface_origin(widget: &gtk4::Widget) -> (i32, i32) {
    let Some(root) = widget.root() else {
        return (0, 0);
    };
    let Some(point) = widget.compute_point(&root, &gtk4::graphene::Point::new(0.0, 0.0)) else {
        return (0, 0);
    };
    (point.x().round() as i32, point.y().round() as i32)
}

fn widget_surface_scale(widget: &gtk4::Widget) -> f64 {
    widget
        .native()
        .and_then(|native| native.surface())
        .map(|surface| surface.scale())
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_device_aligned(rect: PreviewRect, origin_x: i32, origin_y: i32, scale: f64) {
        for value in [origin_x + rect.x, origin_y + rect.y] {
            let scaled = value as f64 * scale;
            assert!(
                (scaled - scaled.round()).abs() < 1e-3,
                "{scaled} not integral"
            );
        }
        for value in [rect.width, rect.height] {
            let scaled = value as f64 * scale;
            assert!(
                (scaled - scaled.round()).abs() < 1e-3,
                "{scaled} not integral"
            );
        }
    }

    #[test]
    fn device_grid_matches_common_fractional_scales() {
        assert_eq!(device_grid_for_scale(1.0), 1);
        assert_eq!(device_grid_for_scale(1.25), 4);
        assert_eq!(device_grid_for_scale(1.5), 2);
        assert_eq!(device_grid_for_scale(1.75), 4);
        assert_eq!(device_grid_for_scale(2.0), 1);
        assert_eq!(device_grid_for_scale(0.0), 1);
        assert_eq!(device_grid_for_scale(f64::NAN), 1);
    }

    #[test]
    fn aligned_rect_snaps_odd_origin_to_device_grid_at_1_5() {
        let rect = aligned_preview_rect(734, 278, 148, 243, 1920, 1080, 1.5);
        assert_eq!(
            rect,
            PreviewRect {
                x: 122,
                y: 1,
                width: 490,
                height: 276,
            }
        );
        assert!(rect.x >= 0 && rect.y >= 0);
        assert!(rect.x + rect.width <= 734);
        assert!(rect.y + rect.height <= 278);
        assert_device_aligned(rect, 148, 243, 1.5);
    }

    #[test]
    fn aligned_rect_fills_area_when_origin_is_already_aligned() {
        let rect = aligned_preview_rect(734, 278, 148, 242, 1920, 1080, 1.5);
        assert_eq!(
            rect,
            PreviewRect {
                x: 120,
                y: 0,
                width: 494,
                height: 278,
            }
        );
        assert_device_aligned(rect, 148, 242, 1.5);
    }

    #[test]
    fn aligned_rect_respects_width_limit_and_scale_grids() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let rect = aligned_preview_rect(400, 400, 17, 23, 1920, 1080, scale);
            assert!(rect.width > 0 && rect.height > 0);
            assert!(rect.x >= 0 && rect.y >= 0);
            assert!(rect.x + rect.width <= 400);
            assert!(rect.y + rect.height <= 400);
            let ratio = rect.width as f64 / rect.height as f64;
            let ideal = 1920.0 / 1080.0;
            let grid = device_grid_for_scale(scale) as f64;
            assert!((ratio - ideal).abs() < 0.02, "scale {scale}: {rect:?}");
            assert_eq!(rect.width % grid as i32, 0);
            assert_eq!(rect.height % grid as i32, 0);
            assert_device_aligned(rect, 17, 23, scale);
        }
    }

    #[test]
    fn aligned_rect_handles_degenerate_space() {
        assert_eq!(
            aligned_preview_rect(0, 100, 0, 0, 1920, 1080, 1.5),
            PreviewRect::default()
        );
        assert_eq!(
            aligned_preview_rect(100, 100, 0, 0, 0, 1080, 1.5),
            PreviewRect::default()
        );
    }

    #[test]
    fn view_transform_uses_snapped_rect() {
        let rect = PreviewRect {
            x: 122,
            y: 1,
            width: 490,
            height: 276,
        };
        let (scale, off_x, off_y) = view_transform(rect, 1920.0, 1080.0).unwrap();
        assert!((scale - 490.0 / 1920.0).abs() < 1e-9);
        assert!((off_x - 122.0).abs() < 1e-6);
        assert!((off_y - 1.0).abs() < 0.2);
        assert!(view_transform(PreviewRect::default(), 1920.0, 1080.0).is_none());
    }
}
