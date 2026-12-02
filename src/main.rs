use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    process::ExitCode,
};

use clap::Parser;
use clap_verbosity_flag::{Verbosity, WarnLevel};
use eyre::{Result, WrapErr as _, eyre};
use lsp_server::{Message, RequestId};
use lsp_types::{
    notification::{self, Notification as _},
    request,
};
use serde_json::{Map, Value, json};

use crate::{
    client::Client,
    handler::{handle_notification, handle_request, handle_response},
    lsp_extra::MessageExt as _,
    script::Scripts,
    server::Server,
};

mod client;
mod event;
mod handler;
mod lsp_extra;
mod script;
mod server;

const LANGUAGE_IDS: [&str; 3] = ["cargoscript", "cargo-script", "cargo_script"];

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// The rust-analyzer executable path.
    #[arg(long, env = "CZSLS_RUST_ANALYZER", default_value = "rust-analyzer")]
    rust_analyzer: PathBuf,

    /// The file to use as the log output instead of stderr.
    #[arg(short('o'), long)]
    log_file: Option<PathBuf>,

    #[command(flatten)]
    verbosity: Verbosity<WarnLevel>,
}

fn init_tracing_subscriber(args: &Args) -> Result<()> {
    let fmt = tracing_subscriber::fmt()
        .with_max_level(args.verbosity.tracing_level_filter())
        .with_ansi(false);
    if let Some(ref path) = args.log_file {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .wrap_err_with(|| eyre!("failed to open the log file {path:?}"))?;
        fmt.with_writer(file).init();
    } else {
        fmt.with_writer(|| std::io::stderr().lock()).init();
    }
    Ok(())
}

fn extend_array(object: &mut Map<String, Value>, key: &str, items: &[Value]) {
    if let Some(array) = object
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
    {
        array.extend_from_slice(items);
    }
}

fn modify_config(opts: &mut Value, scripts: &Scripts) {
    let mut rust_projects = scripts.linked_projects();
    if opts.is_null() {
        *opts = json!({});
    }
    if let Some(opts) = opts.as_object_mut() {
        if rust_projects.is_empty() {
            // Push a dummy project to prevent rust-analyzer from complaining missing projects.
            rust_projects.push(json!({
                "crates": []
            }))
        }
        opts.insert("linkedProjects".to_owned(), Value::Array(rust_projects));
        // An undocumented setting that the VS Code extension of rust-analyzer uses for files
        // outside any workspace. Unlike `linkedProjects`, it takes a cargo script of any name.
        opts.insert(
            "detachedFiles".to_owned(),
            Value::Array(scripts.detached_files()),
        );
        // rust-analyzer adds `-Zscript` to cargo commands only for a manifest ending in `.rs`.
        if let Some(cargo) = opts
            .entry("cargo")
            .or_insert_with(|| json!({}))
            .as_object_mut()
        {
            extend_array(cargo, "extraArgs", &[json!("-Z"), json!("script")]);
        }
        if let Some(files) = opts
            .entry("files")
            .or_insert_with(|| json!({}))
            .as_object_mut()
        {
            let excluded_paths = scripts.excluded_paths();
            extend_array(files, "exclude", &excluded_paths);
            extend_array(files, "watcherExclude", &excluded_paths);
        }
    }
}

fn run(args: Args) -> Result<()> {
    let (event_sender, event_receiver) = std::sync::mpsc::channel();

    let client = Client::stdio(event_sender.clone());
    let server = Server::spawn(event_sender.clone(), args.rust_analyzer)
        .wrap_err("failed to spawn server")?;

    let mut scripts = Scripts::default();
    let mut requests_from_server = HashMap::new();
    // rust-analyzer reloads the workspace on changes to `linkedProjects`, but not on changes to
    // `detachedFiles`, so czsls asks for a reload itself and keeps the responses from the client.
    let mut detached_files_sent = Vec::new();
    let mut reload_requests = HashSet::new();
    let mut next_reload_id = 0;
    while let Ok(event) = event_receiver.recv() {
        match event {
            event::Event::ClientToServer(mut message) => {
                tracing::debug!(?message, "Message from client");
                let mut reload_workspace = false;
                let mut scripts_changed = false;
                match &mut message {
                    Message::Request(request) => {
                        handle_request::<request::Initialize>(request, |mut params| {
                            let opts = params
                                .initialization_options
                                .get_or_insert_with(|| json!({}));
                            modify_config(opts, &scripts);
                            detached_files_sent = scripts.detached_files();
                            params
                        });
                    }
                    Message::Response(response) => {
                        let request = requests_from_server
                            .remove(&response.id)
                            .ok_or(eyre!("invalid id received from client"))?;

                        handle_response::<request::WorkspaceConfiguration>(
                            &request,
                            response,
                            |params, mut result| {
                                for (i, item) in params.items.into_iter().enumerate() {
                                    // rust-analyzer asks for the `rust-analyzer` section without a scope_uri.
                                    if Some("rust-analyzer") == item.section.as_deref()
                                        && let Some(value) = result.get_mut(i)
                                    {
                                        modify_config(value, &scripts);
                                        let detached_files = scripts.detached_files();
                                        reload_workspace = detached_files != detached_files_sent;
                                        detached_files_sent = detached_files;
                                    }
                                }
                                result
                            },
                        );
                    }
                    Message::Notification(notification) => {
                        handle_notification::<notification::DidOpenTextDocument>(
                            notification,
                            |mut params| {
                                if LANGUAGE_IDS.contains(&params.text_document.language_id.as_str())
                                {
                                    scripts_changed |= scripts.register(&params.text_document.uri);
                                    params.text_document.language_id = "rust".to_owned();
                                }
                                params
                            },
                        );
                        handle_notification::<notification::DidCloseTextDocument>(
                            notification,
                            |params| {
                                scripts_changed |= scripts.deregister(&params.text_document.uri);
                                params
                            },
                        );
                    }
                }
                let need_exit = message.is_exit();
                server.sender.send(message).wrap_err("server stopped")?;
                if scripts_changed {
                    // rust-analyzer then asks the client for the configuration, which czsls edits.
                    let notification = lsp_server::Notification::new(
                        notification::DidChangeConfiguration::METHOD.to_owned(),
                        lsp_types::DidChangeConfigurationParams {
                            settings: Value::Null,
                        },
                    );
                    server
                        .sender
                        .send(notification.into())
                        .wrap_err("server stopped")?;
                }
                if reload_workspace {
                    let id = RequestId::from(format!("czsls/reloadWorkspace/{next_reload_id}"));
                    next_reload_id += 1;
                    reload_requests.insert(id.clone());
                    let request = lsp_server::Request::new(
                        id,
                        "rust-analyzer/reloadWorkspace".to_owned(),
                        (),
                    );
                    server
                        .sender
                        .send(request.into())
                        .wrap_err("server stopped")?;
                }
                if need_exit {
                    break;
                }
            }
            event::Event::ServerToClient(message) => {
                tracing::debug!(?message, "Message from server");
                match &message {
                    Message::Request(request) => {
                        requests_from_server.insert(request.id.clone(), request.clone());
                    }
                    Message::Response(response) if reload_requests.remove(&response.id) => continue,
                    _ => {}
                }
                client.sender.send(message).wrap_err("client stopped")?;
            }
            event::Event::ServerLog(line) => {
                writeln!(std::io::stderr().lock(), "{line}").ok();
            }
            event::Event::Disconnected => break,
        }
    }
    tracing::debug!("No more events, quitting...");
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    if let Err(e) = init_tracing_subscriber(&args) {
        eprintln!("{e:?}");
        return ExitCode::FAILURE;
    }
    tracing::debug!(?args);
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(?e);
            ExitCode::FAILURE
        }
    }
}
