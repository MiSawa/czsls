use std::process::{Command, Stdio};

fn czsls() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_czsls"));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[test]
fn runs_the_rust_analyzer_named_by_czsls_rust_analyzer() {
    let status = czsls()
        .env("CZSLS_RUST_ANALYZER", "/nonexistent/rust-analyzer")
        .status()
        .unwrap();
    assert!(!status.success());
}

#[test]
fn prefers_the_rust_analyzer_flag_over_the_environment() {
    let status = czsls()
        .env("CZSLS_RUST_ANALYZER", "/nonexistent/rust-analyzer")
        .args(["--rust-analyzer", "true"])
        .status()
        .unwrap();
    assert!(status.success());
}
