use std::{
    ffi::OsStr,
    io::{BufRead as _, BufReader},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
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

pub struct Server {
    process: Child,
    pub sender: Sender<Message>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.process.kill().ok();
    }
}

impl Server {
    pub fn spawn(event_sender: EventSender, path: impl AsRef<OsStr>) -> Result<Self> {
        let mut process = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .wrap_err("failed to spawn the server")?;

        let (sender, sender_rcv) = channel();

        let stderr = process.stderr.take().unwrap();
        let stdin = process.stdin.take().unwrap();
        let stdout = process.stdout.take().unwrap();
        let log_sender = event_sender.clone();
        thread::spawn(move || log_error(redirect_log(log_sender, stderr)));
        thread::spawn(move || log_error(redirect_send(sender_rcv, stdin)));
        thread::spawn(move || {
            log_error(redirect_receive(&event_sender, stdout));
            tracing::info!("rust-analyzer exited");
            event_sender.send(Event::Disconnected).ok();
        });
        Ok(Self { process, sender })
    }
}

fn log_error(result: Result<()>) {
    if let Err(e) = result {
        tracing::error!(?e);
    }
}

#[instrument(skip_all)]
fn redirect_log(sender: EventSender, child_log: ChildStderr) -> Result<()> {
    for line in BufReader::new(child_log).lines() {
        if sender.send(Event::ServerLog(line?)).is_err() {
            break;
        }
    }
    Ok(())
}

#[instrument(skip_all)]
fn redirect_send(receiver: Receiver<Message>, mut stdin: ChildStdin) -> Result<()> {
    for msg in receiver {
        let need_exit = msg.is_exit();
        msg.write(&mut stdin)
            .wrap_err("Failed to write message to server")?;
        if need_exit {
            tracing::info!("Exit loop sending message to server");
            break;
        }
    }
    Ok(())
}

#[instrument(skip_all)]
fn redirect_receive(sender: &EventSender, stdout: ChildStdout) -> Result<()> {
    let mut read = BufReader::new(stdout);
    while let Some(msg) = Message::read(&mut read).wrap_err("Failed to read message from server")? {
        if sender.send(Event::ServerToClient(msg)).is_err() {
            break;
        }
    }
    Ok(())
}
