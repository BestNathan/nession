//! Integration proof for `nession-server --print-config` redacted OCI pull
//! policy summary and `[image_pull]` / `NESSION_IMAGE_PULL_*` precedence (#5790).

use std::process::Command;

#[test]
fn print_config_reports_redacted_image_pull_policy_and_env_precedence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("server-config.toml");
    std::fs::write(
        &config_path,
        r#"
listen_address = "127.0.0.1:0"
tls_cert_path = ""
tls_key_path = ""
auth_token = "test-server-token"

[image_pull]
origins = ["ghcr.io/bestnathan/"]
redirect_hosts = ["pkg-containers.githubusercontent.com"]
"#,
    )
    .expect("write config");

    let bin = env!("CARGO_BIN_EXE_nession-server");

    // 1. TOML-only config with credentials in HTTPS_PROXY and NO_PROXY set.
    let toml_out = Command::new(bin)
        .args(["--print-config", config_path.to_str().unwrap()])
        .env_remove("NESSION_IMAGE_PULL_ORIGINS")
        .env_remove("NESSION_IMAGE_PULL_REDIRECT_HOSTS")
        .env("HTTPS_PROXY", "http://alice:supersecret@10.9.8.7:7895")
        .env("NO_PROXY", "localhost,.svc")
        .output()
        .expect("run nession-server --print-config");
    assert!(
        toml_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&toml_out.stderr)
    );
    let stdout = String::from_utf8(toml_out.stdout).expect("utf8 stdout");
    for forbidden in [
        "alice",
        "supersecret",
        "10.9.8.7",
        "7895",
        "test-server-token",
    ] {
        assert!(
            !stdout.contains(forbidden),
            "--print-config leaked {forbidden:?}: {stdout}"
        );
    }
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("json output");
    let image_pull = &parsed["image_pull"];
    assert_eq!(image_pull["enabled"], true);
    assert_eq!(
        image_pull["origins"],
        serde_json::json!(["ghcr.io/bestnathan/"])
    );
    assert_eq!(
        image_pull["redirect_hosts"],
        serde_json::json!(["pkg-containers.githubusercontent.com"])
    );
    assert_eq!(image_pull["proxy_configured"], true);
    assert_eq!(image_pull["https_proxy_configured"], true);
    assert_eq!(image_pull["no_proxy_configured"], true);

    // 2. Env override replaces TOML origins; empty env clears redirect_hosts (fail-closed).
    let env_out = Command::new(bin)
        .args(["--print-config", config_path.to_str().unwrap()])
        .env(
            "NESSION_IMAGE_PULL_ORIGINS",
            "https://reg.example.com/team/",
        )
        .env("NESSION_IMAGE_PULL_REDIRECT_HOSTS", "")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .expect("run nession-server --print-config with env overrides");
    assert!(
        env_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&env_out.stderr)
    );
    let parsed_env: serde_json::Value = serde_json::from_slice(&env_out.stdout).expect("json");
    let env_pull = &parsed_env["image_pull"];
    assert_eq!(env_pull["enabled"], true);
    assert_eq!(
        env_pull["origins"],
        serde_json::json!(["reg.example.com/team/"])
    );
    assert_eq!(env_pull["redirect_hosts"], serde_json::json!([]));
    assert_eq!(env_pull["proxy_configured"], false);
    assert_eq!(env_pull["https_proxy_configured"], false);
    assert_eq!(env_pull["no_proxy_configured"], false);

    // 3. Explicit empty NESSION_IMAGE_PULL_ORIGINS clears TOML back to disabled (fail-closed).
    let cleared_out = Command::new(bin)
        .args(["--print-config", config_path.to_str().unwrap()])
        .env("NESSION_IMAGE_PULL_ORIGINS", "   ")
        .env_remove("NESSION_IMAGE_PULL_REDIRECT_HOSTS")
        .output()
        .expect("run nession-server --print-config cleared");
    assert!(cleared_out.status.success());
    let parsed_cleared: serde_json::Value =
        serde_json::from_slice(&cleared_out.stdout).expect("json");
    assert_eq!(parsed_cleared["image_pull"]["enabled"], false);
    assert_eq!(
        parsed_cleared["image_pull"]["origins"],
        serde_json::json!([])
    );
}
