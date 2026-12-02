use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::io::{BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};
use url::Url;

const SCRIPT: &str = r#"#!/usr/bin/env -S cargo -Zscript
---
[dependencies]
itoa = "1"
---
fn main() {
    let mut buf = itoa::Buffer::new();
    let s = buf.format(42);
    println!("{s}");
    let n: u32 = s;
}
mod helper;
fn call_helper() { helper::hi(); }
"#;
const BUF_DEF_LINE: u64 = 6;

fn edited_script() -> String {
    SCRIPT
        .replace("itoa = \"1\"", "itoa = \"1\"\nsmallvec = \"1\"")
        .replace(
            "    let n: u32 = s;\n",
            "    let v: smallvec::SmallVec<[u8; 4]> = smallvec::SmallVec::new();\n",
        )
}

fn pos(line: u32, character: u32) -> Value {
    json!({"line": line, "character": character})
}

fn file_uri(path: &Path) -> String {
    Url::from_file_path(path).unwrap().to_string()
}

fn czsls_bin() -> String {
    std::env::var("CZSLS_BIN")
        .ok()
        .filter(|bin| !bin.is_empty())
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_czsls").to_string())
}

static SERIAL: Mutex<()> = Mutex::new(());

fn serialize_tests() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Default)]
struct Checks {
    failed: Vec<String>,
}

impl Checks {
    fn check(&mut self, name: &str, ok: bool) {
        self.check_with(name, ok, "");
    }

    fn check_with(&mut self, name: &str, ok: bool, detail: impl Debug) {
        if ok {
            println!("PASS {name}");
        } else {
            println!("FAIL {name}: {detail:?}");
            self.failed.push(name.to_string());
        }
    }

    fn finish(self) {
        println!("{} failure(s)", self.failed.len());
        assert!(
            self.failed.is_empty(),
            "failed checks:\n  {}",
            self.failed.join("\n  ")
        );
    }
}

enum Incoming {
    Message(Message),
    Malformed(String),
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    inbox: Receiver<Incoming>,
    responses: HashMap<RequestId, Response>,
    issued: HashSet<RequestId>,
    unrequested_response_ids: Vec<RequestId>,
    malformed: Vec<String>,
    diagnostics: HashMap<String, Vec<Value>>,
    quiescent: bool,
    next_id: i32,
}

impl Session {
    fn start(command: &str, root: &Path) -> Session {
        let mut child = Command::new(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot start {command}: {e}"));
        let stdin = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, inbox) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let incoming = match Message::read(&mut stdout) {
                    Ok(Some(message)) => Incoming::Message(message),
                    Err(e) if e.kind() == ErrorKind::InvalidData => {
                        Incoming::Malformed(e.to_string())
                    }
                    Ok(None) | Err(_) => return,
                };
                if tx.send(incoming).is_err() {
                    return;
                }
            }
        });
        let mut session = Session {
            child,
            stdin,
            inbox,
            responses: HashMap::new(),
            issued: HashSet::new(),
            unrequested_response_ids: Vec::new(),
            malformed: Vec::new(),
            diagnostics: HashMap::new(),
            quiescent: false,
            next_id: 0,
        };
        session.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": file_uri(root),
                "capabilities": {
                    "experimental": {"serverStatusNotification": true},
                    "workspace": {"configuration": true},
                    "textDocument": {"hover": {"contentFormat": ["plaintext"]}},
                },
                "initializationOptions": {"checkOnSave": true},
            }),
            Duration::from_secs(60),
        );
        session.notify("initialized", json!({}));
        session
    }

    fn send(&mut self, message: Message) {
        if let Some(stdin) = &mut self.stdin {
            let _ = message.write(stdin);
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Request(request) => {
                let mut result = Value::Null;
                if request.method == "workspace/configuration" {
                    // Slower than rust-analyzer's 100 ms debounce of reloads after didOpen, like a busy editor.
                    thread::sleep(Duration::from_millis(500));
                    let items = request.params["items"].as_array().map_or(0, Vec::len);
                    result = Value::Array(vec![json!({"checkOnSave": true}); items]);
                }
                self.send(Message::Response(Response::new_ok(request.id, result)));
            }
            Message::Notification(notification) => match notification.method.as_str() {
                "textDocument/publishDiagnostics" => {
                    let params = notification.params;
                    let uri = params["uri"].as_str().unwrap_or_default().to_string();
                    let diagnostics = params["diagnostics"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    self.diagnostics.insert(uri, diagnostics);
                }
                "experimental/serverStatus" => {
                    self.quiescent = notification.params["quiescent"].as_bool().unwrap_or(false);
                }
                _ => {}
            },
            Message::Response(response) => {
                if !self.issued.contains(&response.id) {
                    self.unrequested_response_ids.push(response.id.clone());
                }
                self.responses.insert(response.id.clone(), response);
            }
        }
    }

    fn pump_until(
        &mut self,
        mut condition: impl FnMut(&mut Session) -> bool,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        while !condition(self) {
            if Instant::now() > deadline {
                return false;
            }
            match self.inbox.recv_timeout(Duration::from_millis(100)) {
                Ok(Incoming::Message(message)) => self.handle(message),
                Ok(Incoming::Malformed(text)) => self.malformed.push(text),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(100)),
            }
        }
        true
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(Message::Notification(Notification::new(
            method.to_string(),
            params,
        )));
    }

    fn raw_request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Response, Vec<String>> {
        self.next_id += 1;
        let id = RequestId::from(self.next_id);
        self.issued.insert(id.clone());
        self.send(Message::Request(Request::new(
            id.clone(),
            method.to_string(),
            params,
        )));
        let malformed_before = self.malformed.len();
        self.pump_until(
            |s| s.responses.contains_key(&id) || s.malformed.len() > malformed_before,
            timeout,
        );
        self.responses
            .remove(&id)
            .ok_or_else(|| self.malformed[malformed_before.min(self.malformed.len())..].to_vec())
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Value {
        match self.raw_request(method, params, timeout) {
            Ok(Response {
                response_result: Ok(result),
                ..
            }) => result,
            _ => Value::Null,
        }
    }

    fn wait_quiescent(&mut self) {
        self.quiescent = false;
        self.pump_until(|_| false, Duration::from_secs(1));
        self.pump_until(|s| s.quiescent, Duration::from_secs(180));
    }

    fn hover_text(&mut self, uri: &str, position: Value) -> String {
        let result = self.request(
            "textDocument/hover",
            json!({"textDocument": {"uri": uri}, "position": position}),
            Duration::from_secs(60),
        );
        result
            .pointer("/contents/value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn request_at(&mut self, method: &str, uri: &str, position: Value) -> Value {
        self.request(
            method,
            json!({"textDocument": {"uri": uri}, "position": position}),
            Duration::from_secs(60),
        )
    }

    fn close(&mut self) {
        self.request("shutdown", Value::Null, Duration::from_secs(10));
        self.notify("exit", Value::Null);
        exits_within(&mut self.child, Duration::from_secs(10));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn exits_within(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn children(child: &Child) -> Vec<String> {
    let output = Command::new("pgrep")
        .args(["-P", &child.id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn is_running(pid: &str) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // A killed process stays a zombie until its new parent reaps it.
    stat.rsplit(')')
        .next()
        .and_then(|rest| rest.split_whitespace().next())
        != Some("Z")
}

fn edited_uris(edit: &Value) -> Vec<String> {
    let mut uris: Vec<String> = edit["changes"]
        .as_object()
        .map_or_else(Vec::new, |c| c.keys().cloned().collect());
    for change in edit["documentChanges"].as_array().into_iter().flatten() {
        uris.push(
            change["textDocument"]["uri"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        );
    }
    uris
}

fn definition_targets(definition: &Value) -> Vec<(Option<String>, Option<u64>)> {
    definition
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let uri = d
                .get("uri")
                .or_else(|| d.get("targetUri"))
                .and_then(Value::as_str);
            let range = d.get("range").or_else(|| d.get("targetRange"));
            let line = range.and_then(|r| r["start"]["line"].as_u64());
            (uri.map(str::to_string), line)
        })
        .collect()
}

#[test]
#[ignore = "needs rust-analyzer and a warm cargo registry cache or network access"]
fn scripts_with_and_without_rs_extension_get_full_language_support() {
    let _serial = serialize_tests();
    let command = czsls_bin();
    let mut checks = Checks::default();

    let tmp = tempfile::Builder::new()
        .prefix("e2e dir ü-")
        .tempdir()
        .unwrap();
    let root = tmp.path();
    std::fs::create_dir(root.join("sibling")).unwrap();
    std::fs::write(root.join("sibling/lib.rs"), "pub fn sibling() {}\n").unwrap();
    std::fs::write(root.join("helper.rs"), "pub fn hi() {}\n").unwrap();
    let scripts: Vec<(&str, PathBuf, String)> =
        [("with .rs", "script.rs"), ("without .rs", "script")]
            .into_iter()
            .map(|(name, file)| {
                let path = root.join(file);
                std::fs::write(&path, SCRIPT).unwrap();
                let uri = file_uri(&path);
                (name, path, uri)
            })
            .collect();
    let with_rs = scripts[0].2.clone();
    let without_rs = scripts[1].2.clone();
    let helper_uri = file_uri(&root.join("helper.rs"));

    let mut session = Session::start(&command, root);
    for (_, _, uri) in &scripts {
        session.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "cargoscript", "version": 1, "text": SCRIPT}}),
        );
    }
    session.wait_quiescent();

    let buffer = pos(6, 25);
    let buf_use = pos(7, 13);
    let helper_hi = pos(12, 28);
    for (name, _, uri) in &scripts {
        let loaded = session.pump_until(
            |s| s.hover_text(uri, buffer.clone()).contains("itoa"),
            Duration::from_secs(180),
        );
        checks.check(&format!("{name}: hover on a dependency item"), loaded);

        let definition = session.request_at("textDocument/definition", uri, buf_use.clone());
        let targets = definition_targets(&definition);
        checks.check_with(
            &format!("{name}: definition of a local points at the script"),
            targets == [(Some(uri.clone()), Some(BUF_DEF_LINE))],
            &targets,
        );

        let helper = session.request_at("textDocument/definition", uri, helper_hi.clone());
        let helper_uris: Vec<_> = helper
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| d["uri"].as_str())
            .collect();
        checks.check_with(
            &format!("{name}: module next to the script resolves"),
            helper_uris == [Some(helper_uri.as_str())],
            &helper,
        );

        let rename = session.request(
            "textDocument/rename",
            json!({"textDocument": {"uri": uri}, "position": buf_use, "newName": "buffer"}),
            Duration::from_secs(60),
        );
        let renamed = edited_uris(&rename);
        checks.check_with(
            &format!("{name}: rename edits the script"),
            renamed == [uri.clone()],
            &renamed,
        );

        let has_check_error = session.pump_until(
            |s| {
                s.diagnostics.get(uri).is_some_and(|diagnostics| {
                    diagnostics.iter().any(|d| {
                        d["source"] == "rustc"
                            && d["message"]
                                .as_str()
                                .is_some_and(|m| m.starts_with("mismatched types"))
                    })
                })
            },
            Duration::from_secs(180),
        );
        checks.check_with(
            &format!("{name}: cargo check diagnostics on the script"),
            has_check_error,
            session.diagnostics.get(uri),
        );
    }

    let edited = edited_script();
    for (_, path, uri) in &scripts {
        std::fs::write(path, &edited).unwrap();
        session.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": edited}]}),
        );
        session.notify(
            "textDocument/didSave",
            json!({"textDocument": {"uri": uri}}),
        );
    }
    for (name, _, uri) in &scripts {
        let reloaded = session.pump_until(
            |s| s.hover_text(uri, pos(10, 22)).contains("smallvec"),
            Duration::from_secs(180),
        );
        checks.check(
            &format!("{name}: dependency added to frontmatter is loaded"),
            reloaded,
        );
    }

    let blank = session.raw_request(
        "textDocument/hover",
        json!({"textDocument": {"uri": with_rs}, "position": pos(1, 0)}),
        Duration::from_secs(60),
    );
    checks.check_with(
        "a null result keeps its result member",
        matches!(
            &blank,
            Ok(Response {
                response_result: Ok(Value::Null),
                ..
            })
        ),
        &blank,
    );

    session.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": without_rs}}),
    );
    session.wait_quiescent();
    let still_works = session.hover_text(&with_rs, pos(7, 25)).contains("itoa");
    checks.check("other script still works after closing one", still_works);
    session.close();
    checks.check_with(
        "no response to a request czsls made reaches the editor",
        session.unrequested_response_ids.is_empty(),
        &session.unrequested_response_ids,
    );

    checks.finish();
}

#[test]
#[ignore = "needs rust-analyzer and a warm cargo registry cache or network access"]
fn exits_and_stops_rust_analyzer_when_the_editor_closes_the_connection() {
    let _serial = serialize_tests();
    let mut checks = Checks::default();
    let mut session = Session::start(&czsls_bin(), &std::env::temp_dir());
    let servers = children(&session.child);
    drop(session.stdin.take());
    checks.check(
        "exits when the editor closes the connection",
        exits_within(&mut session.child, Duration::from_secs(10)),
    );
    checks.check_with(
        "stops rust-analyzer on exit",
        !servers.is_empty() && !servers.iter().any(|pid| is_running(pid)),
        &servers,
    );
    checks.finish();
}

#[test]
#[ignore = "needs rust-analyzer and a warm cargo registry cache or network access"]
fn exits_when_rust_analyzer_exits() {
    let _serial = serialize_tests();
    let mut checks = Checks::default();
    let mut session = Session::start(&czsls_bin(), &std::env::temp_dir());
    for pid in children(&session.child) {
        Command::new("kill").arg(pid).status().unwrap();
    }
    checks.check(
        "exits when rust-analyzer exits",
        exits_within(&mut session.child, Duration::from_secs(10)),
    );
    checks.finish();
}
