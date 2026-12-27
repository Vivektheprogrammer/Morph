pub struct Notifier;

impl Notifier {
    /// Dispatches a native Windows Toast Notification without blocking the main worker.
    pub fn send_notification(title: &str, body: &str) {
        morph_core::notify::send_notification(title, body);
    }
}
