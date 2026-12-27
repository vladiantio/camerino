use crate::app::{App, PendingStreamAction};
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
    #[allow(clippy::too_many_arguments)]
    fn confirm_stream(
        &self,
        app_rc: &Rc<RefCell<App>>,
        action: PendingStreamAction,
        heading: &str,
        body: String,
        confirm_label: &str,
        destructive: bool,
        reply: Option<SyncSender<Response>>,
    );
    fn cancel_confirmation(&self);
    fn quit(&self);
}
