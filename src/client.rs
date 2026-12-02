use std::{
    io::{stdin, stdout},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use eyre::{Context as _, Result};
use lsp_server::Message;
use tracing::instrument;

use crate::{
    event::{Event, EventSender},
    lsp_extra::MessageExt as _,
};

pub struct Client {
    pub sender: Sender<Message>,
}

impl Client {
    pub fn stdio(event_sender: EventSender) -> Self {
        let (sender, sender_rcv) = channel();
        thread::spawn(move || {
            if let Err(e) = redirect_stdin(&event_sender) {
                tracing::error!(?e);
            }
            tracing::info!("the client closed the connection");
            event_sender.send(Event::Disconnected).ok();
        });
        thread::spawn(move || {
            if let Err(e) = redirect_stdout(sender_rcv) {
                tracing::error!(?e);
            }
        });
        Self { sender }
    }
}

#[instrument(skip_all)]
fn redirect_stdout(receiver: Receiver<Message>) -> Result<()> {
    let mut write = stdout().lock();
    for msg in receiver {
        msg.write(&mut write)
            .wrap_err("Failed to write message to client (=stdout)")?;
    }
    Ok(())
}

#[instrument(skip_all)]
fn redirect_stdin(sender: &EventSender) -> Result<()> {
    let mut read = stdin().lock();
    while let Some(msg) =
        Message::read(&mut read).wrap_err("Failed to read message from client (=stdin)")?
    {
        let need_exit = msg.is_exit();
        if sender.send(Event::ClientToServer(msg)).is_err() {
            break;
        }
        if need_exit {
            tracing::info!("Exit loop receiving message from client");
            break;
        }
    }
    Ok(())
}
