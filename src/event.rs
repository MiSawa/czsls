use std::sync::mpsc::Sender;

use lsp_server::Message;

#[derive(Debug)]
pub enum Event {
    ClientToServer(Message),
    ServerToClient(Message),
    ServerLog(String),
    Disconnected,
}

pub type EventSender = Sender<Event>;
