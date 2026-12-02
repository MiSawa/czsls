pub trait MessageExt {
    fn is_exit(&self) -> bool;
}
impl MessageExt for lsp_server::Message {
    fn is_exit(&self) -> bool {
        use lsp_types::notification::{Exit, Notification as _};
        matches!(self, lsp_server::Message::Notification(notification) if notification.method == Exit::METHOD)
    }
}
