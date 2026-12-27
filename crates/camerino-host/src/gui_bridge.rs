use crate::app::App;
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;

/// UI integration installed by the composition root so the host never depends
/// on the concrete GUI crate.
pub trait GuiBridge {
    fn is_built(&self) -> bool;
    fn build(&self, app_rc: &Rc<RefCell<App>>);
    fn present(&self);
    fn hide(&self);
    /// Shows a toast; returns false when no window/UI exists to show it.
    fn toast(&self, message: &str) -> bool;
    fn window(&self) -> Option<adw::ApplicationWindow>;
}
