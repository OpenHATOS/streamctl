//! A telemetry collector that is down must not hold up the CLI or change its output.

use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn dead_collector_does_not_slow_or_garble_the_cli() {
    let dir = std::env::temp_dir().join(format!("streamctl-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("streamctl.toml");
    std::fs::write(&file, "").unwrap();

    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_streamctl"))
        .arg("validate")
        .arg(&file)
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9")
        .env_remove("RUST_LOG")
        .output()
        .unwrap();
    let took = started.elapsed();

    assert!(out.status.success(), "{out:?}");
    assert!(took < Duration::from_secs(4), "took {took:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ok (0 keys configured)"), "{stdout}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.trim().is_empty(),
        "exporter noise on stderr: {stderr}"
    );
}

#[test]
fn without_endpoint_output_is_unchanged_and_fast() {
    let dir = std::env::temp_dir().join(format!("streamctl-cli-test2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("streamctl.toml");
    std::fs::write(&file, "").unwrap();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_streamctl"))
        .arg("validate")
        .arg(&file)
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(String::from_utf8_lossy(&out.stderr).trim().is_empty());
}

#[test]
fn failure_without_telemetry_prints_no_extra_log_line() {
    let out = Command::new(env!("CARGO_BIN_EXE_streamctl"))
        .args(["--socket", "/nonexistent-dir-xyz/s.sock", "status"])
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("RUST_LOG")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("WARN"), "{stderr}");
    assert!(stderr.contains("cannot reach streamctld"), "{stderr}");
}
