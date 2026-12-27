use crate::app::{App, PendingConfirmAction};
use crate::ipc::Response;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::SyncSender;

/// UI integration installed by the composition root so the host never depends
/// on the concrete GUI crate or on GTK types.
pub trait GuiBridge {
    fn is_built(&self) -> bool;
    fn build(&self, app_rc: &Rc<RefCell<App>>);
    fn present(&self);
    fn hide(&self);
    /// Shows a toast; returns false when no window/UI exists to show it.
    fn toast(&self, message: &str) -> bool;
    fn confirmation_open(&self) -> bool;
    fn confirmation_action(&self) -> Option<PendingConfirmAction>;
    /// Shows a confirmation dialog, or returns false when no window is available.
    #[allow(clippy::too_many_arguments)]
    fn confirm_action(
        &self,
        app_rc: &Rc<RefCell<App>>,
        action: PendingConfirmAction,
        heading: &str,
        body: String,
        confirm_label: &str,
        destructive: bool,
        reply: Option<SyncSender<Response>>,
    ) -> bool;
    fn cancel_confirmation(&self);
    fn quit(&self);
}
