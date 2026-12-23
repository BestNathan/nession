//! Integration and contract tests for bounded stream/file tmux ENV transport (#5237).
//!
//! All tests use disposable sockets and temporary directories; never touch the
//! user's default tmux server or `$HOME`.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use nession_tmux::ops::NewSessionEnvContract;
use nession_tmux::{EnvTransportLimits, NewSession, StreamTransportMode, TmuxCommand, TmuxOps};

/// Guard that kills the disposable tmux server on drop.
struct DisposableServer {
    _dir: tempfile::TempDir,
    cmd: TmuxCommand,
}

impl DisposableServer {
    fn new() -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let sock = dir.path().join("tmux.sock");
        let cmd = TmuxCommand::new("tmux", sock).with_config_file("/dev/null");
        Ok(Self { _dir: dir, cmd })
    }

    fn dir(&self) -> &Path {
        self._dir.path()
    }

    fn ops(&self) -> TmuxOps {
        TmuxOps::new(self.cmd.clone())
    }

    fn cmd(&self) -> &TmuxCommand {
        &self.cmd
    }
}

impl Drop for DisposableServer {
    fn drop(&mut self) {
        let _ = self.cmd.output_blocking(&["kill-server"]);
    }
}

/// Wait up to `timeout` for a marker file written by a pane process to exist
/// and be non-empty (written atomically via rename).
async fn wait_for_file(path: &Path, timeout: Duration) -> Vec<u8> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return bytes;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pane output file {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Parse NUL-delimited `KEY=VALUE\0` output from `env -0` (or python3 dump)
/// into an exact byte-preserving map.
fn parse_nul_env(bytes: &[u8]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for entry in bytes.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        if let Some(pos) = entry.iter().position(|&b| b == b'=') {
            if let (Some(k_bytes), Some(v_bytes)) = (entry.get(..pos), entry.get(pos + 1..)) {
                let key = String::from_utf8_lossy(k_bytes).into_owned();
                let val = String::from_utf8_lossy(v_bytes).into_owned();
                map.insert(key, val);
            }
        }
    }
    map
}

/// Command argv that dumps the exact process environment as NUL-delimited
/// `KEY=VALUE\0` bytes atomically into `out_path`, then sleeps so the session
/// stays alive for subsequent pane checks.
fn env_dump_command(out_path: &Path) -> Vec<String> {
    let tmp = out_path.with_extension("tmp");
    vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        format!(
            "python3 -c 'import os, sys; sys.stdout.buffer.write(b\"\\0\".join((k + \"=\" + v).encode(\"utf-8\") for k, v in os.environ.items()) + b\"\\0\")' > \"{tmp}\" && mv \"{tmp}\" \"{out}\" && sleep 30",
            tmp = tmp.display(),
            out = out_path.display()
        ),
    ]
}

/// SC-01: On a real isolated supported tmux, initial shell and a subsequent
/// pane receive the same exact environment for 1,000 variables / 128 KiB
/// values, including a single value exceeding the tested legacy IPC threshold
/// where host exec permits; no long ENV-bearing argv is used.
#[tokio::test]
async fn sc01_large_env_1000_vars_128kib_and_over_ipc_single_value() {
    let server = DisposableServer::new().expect("disposable server");
    let ops = server.ops();

    // Record tmux version and demonstrate legacy IPC argv failure (~16 KiB).
    let version = ops.version().await.expect("tmux version");
    let oversized_single = "S".repeat(24 * 1024); // 24 KiB > ~16 KiB MAX_IMSGSIZE
    let legacy_out = server
        .cmd()
        .output(&[
            "new-session",
            "-d",
            "-s",
            "legacy-ipc-probe",
            "-e",
            &format!("BIG={oversized_single}"),
            "/bin/sleep",
            "5",
        ])
        .await
        .expect("spawn legacy probe");
    assert!(
        !legacy_out.status.success(),
        "expected legacy argv 24 KiB new-session -e to exceed tmux IPC limit on {version:?}"
    );
    let legacy_stderr = String::from_utf8_lossy(&legacy_out.stderr);
    assert!(
        legacy_stderr.to_ascii_lowercase().contains("too long"),
        "expected 'command too long' on legacy argv probe, got: {legacy_stderr}"
    );

    // Build 1,000 variables totaling 128 KiB + 1 single 24 KiB variable.
    let mut env_vars: Vec<(String, String)> = Vec::with_capacity(1_001);
    for i in 0..1_000usize {
        let key = format!("NESSION_BULK_{i:04}");
        // 132 bytes per value -> 132,000 bytes (> 128 KiB) total.
        let val = format!("v{i:04}_{}", "x".repeat(126));
        env_vars.push((key, val));
    }
    env_vars.push(("NESSION_SINGLE_24K".to_string(), oversized_single.clone()));

    let initial_out = server.dir().join("initial.env");
    let next_pane_out = server.dir().join("next_pane.env");

    // Wrap tmux binary in a transparent argv recorder to prove no long
    // ENV-bearing argv is ever passed to tmux.
    let argv_log = server.dir().join("argv.log");
    let wrapper = server.dir().join("tmux-wrapper");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec tmux \"$@\"\n",
            argv_log.display()
        ),
    )
    .expect("write tmux wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let wrapped_ops = TmuxOps::new(
        server
            .cmd()
            .with_bin(wrapper.to_string_lossy().into_owned()),
    );

    let outcome = wrapped_ops
        .new_session_with_contract(
            &NewSession {
                name: "sc01-bulk".to_string(),
                working_dir: server.dir().to_string_lossy().into_owned(),
                width: 100,
                height: 30,
                env: env_vars.clone(),
                command: env_dump_command(&initial_out),
            },
            &NewSessionEnvContract {
                env_remove: Vec::new(),
                required_session_env_keys: vec![
                    "NESSION_BULK_0000".to_string(),
                    "NESSION_BULK_0999".to_string(),
                    "NESSION_SINGLE_24K".to_string(),
                ],
                require_prestart_env: true,
            },
        )
        .await
        .expect("streamed 1000-var + 24 KiB create must succeed");
    assert!(outcome.used_e);

    // Spawn a subsequent pane in the same session to verify future-pane ENV.
    let next_cmd = env_dump_command(&next_pane_out);
    let mut new_win_args = vec![
        "new-window".to_string(),
        "-d".to_string(),
        "-t".to_string(),
        "=sc01-bulk:".to_string(),
        "--".to_string(),
    ];
    new_win_args.extend(next_cmd);
    let win_out = server
        .cmd()
        .output(&new_win_args.iter().map(String::as_str).collect::<Vec<_>>())
        .await
        .expect("spawn new-window");
    assert!(
        win_out.status.success(),
        "new-window failed: {}",
        String::from_utf8_lossy(&win_out.stderr)
    );

    let initial_env = parse_nul_env(&wait_for_file(&initial_out, Duration::from_secs(5)).await);
    let next_env = parse_nul_env(&wait_for_file(&next_pane_out, Duration::from_secs(5)).await);

    for (k, v) in &env_vars {
        assert_eq!(
            initial_env.get(k).map(String::as_str),
            Some(v.as_str()),
            "initial shell mismatch for {k}"
        );
        assert_eq!(
            next_env.get(k).map(String::as_str),
            Some(v.as_str()),
            "subsequent pane mismatch for {k}"
        );
    }

    // Verify no long ENV-bearing argv was passed to tmux.
    let logged_argvs = std::fs::read_to_string(&argv_log).expect("read argv log");
    for line in logged_argvs.lines() {
        assert!(
            line.len() < 512,
            "unexpected long argv passed to tmux ({} bytes): {}",
            line.len(),
            &line[..line.len().min(120)]
        );
        assert!(
            !line.contains("NESSION_BULK_0000") && !line.contains("NESSION_SINGLE_24K"),
            "ENV payload must not appear in tmux argv: {line}"
        );
    }
}

/// SC-02: Cold and warm isolated servers preserve pre-start identity, cwd,
/// geometry, environment masks (`-r` + `/usr/bin/env -u`), empty values, and
/// private-file fallback; unsupported transport refuses before user code.
#[tokio::test]
async fn sc02_cold_warm_masks_geometry_cwd_empty_and_private_file_fallback() {
    let server = DisposableServer::new().expect("disposable server");
    let ops = server.ops();

    let work_dir = server.dir().join("workdir");
    std::fs::create_dir_all(&work_dir).unwrap();
    let canonical_work = std::fs::canonicalize(&work_dir).unwrap();

    // 1. Cold server (no server running yet on this socket).
    let cold_env_out = server.dir().join("cold.env");
    let cold_cwd_out = server.dir().join("cold.cwd");
    let cold_cmd = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        format!(
            "pwd -P > \"{cwd}.tmp\" && mv \"{cwd}.tmp\" \"{cwd}\" && python3 -c 'import os, sys; sys.stdout.buffer.write(b\"\\0\".join((k + \"=\" + v).encode(\"utf-8\") for k, v in os.environ.items()) + b\"\\0\")' > \"{env}.tmp\" && mv \"{env}.tmp\" \"{env}\" && sleep 30",
            cwd = cold_cwd_out.display(),
            env = cold_env_out.display(),
        ),
    ];

    ops.new_session_with_contract(
        &NewSession {
            name: "sc02-cold".to_string(),
            working_dir: work_dir.to_string_lossy().into_owned(),
            width: 112,
            height: 36,
            env: vec![
                ("NESSION_ID".to_string(), "cold-id-1".to_string()),
                ("EMPTY_VAL".to_string(), String::new()),
            ],
            command: cold_cmd,
        },
        &NewSessionEnvContract {
            env_remove: vec!["STALE_GLOBAL_KEY".to_string()],
            required_session_env_keys: vec!["NESSION_ID".to_string(), "EMPTY_VAL".to_string()],
            require_prestart_env: true,
        },
    )
    .await
    .expect("cold server create must succeed");

    let cold_env = parse_nul_env(&wait_for_file(&cold_env_out, Duration::from_secs(5)).await);
    let cold_cwd =
        String::from_utf8_lossy(&wait_for_file(&cold_cwd_out, Duration::from_secs(5)).await)
            .trim()
            .to_string();
    assert_eq!(Path::new(&cold_cwd), canonical_work);
    assert_eq!(
        cold_env.get("NESSION_ID").map(String::as_str),
        Some("cold-id-1")
    );
    assert_eq!(cold_env.get("EMPTY_VAL").map(String::as_str), Some(""));
    assert_eq!(ops.window_size("sc02-cold").await.unwrap(), (112, 36));

    // 2. Warm server: plant a global tmux canary and verify `-r` + `/usr/bin/env -u`
    // masks it for both initial shell and future pane WITHOUT mutating global env.
    let g_out = server
        .cmd()
        .output(&["set-environment", "-g", "STALE_GLOBAL_KEY", "leaked-global"])
        .await
        .unwrap();
    assert!(g_out.status.success());

    let warm_env_out = server.dir().join("warm.env");
    let warm_next_out = server.dir().join("warm_next.env");
    // Exercise the private temp-file transport path on warm server.
    let file_ops = ops
        .clone()
        .with_stream_transport_mode(StreamTransportMode::ForcePrivateFile);
    file_ops
        .new_session_with_contract(
            &NewSession {
                name: "sc02-warm".to_string(),
                working_dir: work_dir.to_string_lossy().into_owned(),
                width: 96,
                height: 28,
                env: vec![
                    ("NESSION_ID".to_string(), "warm-id-2".to_string()),
                    ("EMPTY_VAL".to_string(), String::new()),
                ],
                command: env_dump_command(&warm_env_out),
            },
            &NewSessionEnvContract {
                env_remove: vec!["STALE_GLOBAL_KEY".to_string()],
                required_session_env_keys: vec!["NESSION_ID".to_string()],
                require_prestart_env: true,
            },
        )
        .await
        .expect("warm server private-file create must succeed");

    let warm_env = parse_nul_env(&wait_for_file(&warm_env_out, Duration::from_secs(5)).await);
    assert_eq!(
        warm_env.get("NESSION_ID").map(String::as_str),
        Some("warm-id-2")
    );
    assert_eq!(warm_env.get("EMPTY_VAL").map(String::as_str), Some(""));
    assert!(
        !warm_env.contains_key("STALE_GLOBAL_KEY"),
        "masked global variable must not reach initial shell"
    );

    // Subsequent pane in warm session must also have STALE_GLOBAL_KEY masked.
    let mut win_args = vec![
        "new-window".to_string(),
        "-d".to_string(),
        "-t".to_string(),
        "=sc02-warm:".to_string(),
        "--".to_string(),
    ];
    win_args.extend(env_dump_command(&warm_next_out));
    assert!(server
        .cmd()
        .output(&win_args.iter().map(String::as_str).collect::<Vec<_>>())
        .await
        .unwrap()
        .status
        .success());
    let warm_next = parse_nul_env(&wait_for_file(&warm_next_out, Duration::from_secs(5)).await);
    assert!(!warm_next.contains_key("STALE_GLOBAL_KEY"));

    // Global tmux environment must remain untouched.
    let g_check = server
        .cmd()
        .output(&["show-environment", "-g", "STALE_GLOBAL_KEY"])
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&g_check.stdout).trim(),
        "STALE_GLOBAL_KEY=leaked-global"
    );

    // Verify no private temp script files remain.
    for entry in std::fs::read_dir(server.dir()).unwrap() {
        let p = entry.unwrap().path();
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(".nession-tmux-stream-"))
        {
            let remaining: Vec<_> = std::fs::read_dir(&p).unwrap().collect();
            assert!(
                remaining.is_empty(),
                "private temp stream dir must have no leftover files: {remaining:?}"
            );
        }
    }

    // 3. Unsupported transport refuses before user code executes.
    let fake_bin = server.dir().join("unsupported-tmux");
    let marker = server.dir().join("user_code_ran");
    std::fs::write(
        &fake_bin,
        "#!/bin/sh\necho 'can'\''t open -: No such file or directory' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let unsupported_ops = TmuxOps::new(
        server
            .cmd()
            .with_bin(fake_bin.to_string_lossy().into_owned()),
    );
    let err = unsupported_ops
        .new_session_with_contract(
            &NewSession {
                name: "never-created".to_string(),
                working_dir: server.dir().to_string_lossy().into_owned(),
                width: 80,
                height: 24,
                env: vec![("K".to_string(), "V".to_string())],
                command: vec![
                    "/bin/sh".to_string(),
                    "-c".to_string(),
                    format!("touch \"{}\"", marker.display()),
                ],
            },
            &NewSessionEnvContract {
                env_remove: Vec::new(),
                required_session_env_keys: vec!["K".to_string()],
                require_prestart_env: true,
            },
        )
        .await
        .expect_err("unsupported transport must refuse before user code");
    assert!(format!("{err:#}").contains("required pre-start environment"));
    assert!(
        !marker.exists(),
        "user code must never run when transport fails"
    );
}

/// SC-03: Literal encoder round-trips hostile/special values without unintended
/// tmux commands, global mutations, expansion or secret exposure in argv or
/// diagnostics; invalid NUL, keys and over-budget payloads are rejected before
/// creating a Session.
#[tokio::test]
async fn sc03_hostile_values_round_trip_and_invalid_payloads_rejected_before_create() {
    let server = DisposableServer::new().expect("disposable server");
    let ops = server.ops();

    let secret_canary = "NESSION_SECRET_CANARY_5237_DO_NOT_LEAK";
    let hostile_vars: Vec<(String, String)> = vec![
        ("H_EMPTY".into(), "".into()),
        ("H_SPACES".into(), "  leading and trailing \t ".into()),
        ("H_SQUOTES".into(), "'single' ''quotes''".into()),
        ("H_DQUOTES".into(), "\"double\" \"\"quotes\"\"".into()),
        ("H_BSLASH".into(), r"a\b\\c\n\r\t\0".into()),
        (
            "H_SEMI_CMD".into(),
            "; kill-server ; new-session -d -s pwned".into(),
        ),
        ("H_COMMENT".into(), "# comment line".into()),
        (
            "H_DIRECTIVE".into(),
            "%if 1\nset-environment -g PWNED 1\n%endif".into(),
        ),
        ("H_MULTILINE".into(), "line1\nline2\r\nline3\rline4".into()),
        (
            "H_TMUX_FMT".into(),
            "#{session_name} #{pane_id} #{?1,yes,no}".into(),
        ),
        (
            "H_SHELL_EXP".into(),
            "$HOME ${HOME} $(touch /tmp/pwn5237) `id`".into(),
        ),
        ("H_TILDE".into(), "~".into()),
        ("H_TILDE_PATH".into(), "~/secret/path".into()),
        ("H_DASH".into(), "-x --flag -e FOO=BAR".into()),
        ("H_UNICODE".into(), "你好🚀éàü—".into()),
        ("H_SECRET".into(), format!("{secret_canary}_in_create")),
    ];

    let env_out = server.dir().join("hostile.env");
    ops.new_session_with_contract(
        &NewSession {
            name: "sc03-hostile".to_string(),
            working_dir: server.dir().to_string_lossy().into_owned(),
            width: 80,
            height: 24,
            env: hostile_vars.clone(),
            command: env_dump_command(&env_out),
        },
        &NewSessionEnvContract {
            env_remove: Vec::new(),
            required_session_env_keys: vec!["H_SEMI_CMD".to_string(), "H_MULTILINE".to_string()],
            require_prestart_env: true,
        },
    )
    .await
    .expect("hostile values create must succeed");

    let actual = parse_nul_env(&wait_for_file(&env_out, Duration::from_secs(5)).await);
    for (k, v) in &hostile_vars {
        assert_eq!(
            actual.get(k).map(String::as_str),
            Some(v.as_str()),
            "exact byte mismatch for hostile key {k}"
        );
    }

    // Also test oversized hostile value via `set_environment` (streamed > 4 KiB).
    let big_hostile = format!(
        "prefix'\"\\$HOME #{{session_name}}\n\r; set-environment -g PWNED 1; {}",
        "Z".repeat(20 * 1024)
    );
    ops.set_environment("sc03-hostile", "H_BIG_HOSTILE", &big_hostile)
        .await
        .expect("oversized hostile set_environment must succeed");

    let next_out = server.dir().join("hostile_next.env");
    let mut win_args = vec![
        "new-window".to_string(),
        "-d".to_string(),
        "-t".to_string(),
        "=sc03-hostile:".to_string(),
        "--".to_string(),
    ];
    win_args.extend(env_dump_command(&next_out));
    assert!(server
        .cmd()
        .output(&win_args.iter().map(String::as_str).collect::<Vec<_>>())
        .await
        .unwrap()
        .status
        .success());
    let next_actual = parse_nul_env(&wait_for_file(&next_out, Duration::from_secs(5)).await);
    assert_eq!(
        next_actual.get("H_BIG_HOSTILE").map(String::as_str),
        Some(big_hostile.as_str())
    );

    // No unintended session or global mutation.
    let sessions = ops.list_sessions().await.unwrap();
    assert!(!sessions.iter().any(|s| s.name == "pwned"));
    let pwned_global = server
        .cmd()
        .output(&["show-environment", "-g", "PWNED"])
        .await
        .unwrap();
    assert!(
        !pwned_global.status.success(),
        "global env must not be mutated"
    );

    // Reject NUL, invalid key, and over-budget payload BEFORE creating any Session.
    for (bad_name, bad_env) in [
        (
            "reject-nul",
            vec![("GOOD".to_string(), format!("{secret_canary}\0bad"))],
        ),
        (
            "reject-key",
            vec![("BAD=KEY".to_string(), secret_canary.to_string())],
        ),
        (
            "reject-budget",
            vec![(
                "TOO_BIG".to_string(),
                format!("{secret_canary}{}", "A".repeat(130 * 1024)),
            )],
        ),
    ] {
        let err = ops
            .new_session_with_contract(
                &NewSession {
                    name: bad_name.to_string(),
                    working_dir: server.dir().to_string_lossy().into_owned(),
                    width: 80,
                    height: 24,
                    env: bad_env,
                    command: Vec::new(),
                },
                &NewSessionEnvContract {
                    env_remove: Vec::new(),
                    required_session_env_keys: Vec::new(),
                    require_prestart_env: true,
                },
            )
            .await
            .expect_err("invalid payload must be rejected before creating session");
        let msg = format!("{err:#}");
        assert!(
            !msg.contains(secret_canary),
            "error diagnostic must never expose secret canary: {msg}"
        );
    }

    let sessions_after = ops.list_sessions().await.unwrap();
    assert_eq!(
        sessions_after.len(),
        1,
        "no rejected session may be created"
    );
    assert_eq!(sessions_after[0].name, "sc03-hostile");
}

/// SC-04: Failure, timeout, cancellation, foreign-session preservation, and
/// zero leaked temporary script files.
#[tokio::test]
async fn sc04_failure_timeout_foreign_session_and_temp_file_cleanup() {
    let server = DisposableServer::new().expect("disposable server");
    let ops = server.ops();

    // 1. Pre-existing foreign session with same name survives duplicate create.
    ops.new_session_with_contract(
        &NewSession {
            name: "foreign-sess".to_string(),
            working_dir: server.dir().to_string_lossy().into_owned(),
            width: 80,
            height: 24,
            env: vec![("OWNER".to_string(), "foreign".to_string())],
            command: vec!["/bin/sleep".to_string(), "30".to_string()],
        },
        &NewSessionEnvContract {
            env_remove: Vec::new(),
            required_session_env_keys: vec!["OWNER".to_string()],
            require_prestart_env: true,
        },
    )
    .await
    .expect("create foreign session");

    let dup_err = ops
        .new_session_with_contract(
            &NewSession {
                name: "foreign-sess".to_string(),
                working_dir: server.dir().to_string_lossy().into_owned(),
                width: 80,
                height: 24,
                env: vec![("OWNER".to_string(), "attacker".to_string())],
                command: vec!["/bin/sleep".to_string(), "30".to_string()],
            },
            &NewSessionEnvContract {
                env_remove: Vec::new(),
                required_session_env_keys: vec!["OWNER".to_string()],
                require_prestart_env: true,
            },
        )
        .await
        .expect_err("duplicate session must fail");
    assert!(format!("{dup_err:#}").contains("duplicate session"));

    // Foreign session must still exist with its original OWNER value.
    assert_eq!(
        ops.show_environment("foreign-sess", "OWNER")
            .await
            .unwrap()
            .as_deref(),
        Some("foreign")
    );

    // 2. Timeout during private-file transport must kill child and unlink temp file.
    let slow_bin = server.dir().join("slow-tmux");
    std::fs::write(&slow_bin, "#!/bin/sh\nsleep 10\n").unwrap();
    std::fs::set_permissions(&slow_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let slow_ops = TmuxOps::new(
        server
            .cmd()
            .with_bin(slow_bin.to_string_lossy().into_owned()),
    )
    .with_timeouts(
        Duration::from_millis(200),
        Duration::from_millis(200),
        Duration::from_millis(150),
    )
    .with_stream_transport_mode(StreamTransportMode::ForcePrivateFile);

    let timeout_err = slow_ops
        .new_session_with_contract(
            &NewSession {
                name: "timeout-sess".to_string(),
                working_dir: server.dir().to_string_lossy().into_owned(),
                width: 80,
                height: 24,
                env: vec![("SECRET".to_string(), "never-leaked".to_string())],
                command: Vec::new(),
            },
            &NewSessionEnvContract {
                env_remove: Vec::new(),
                required_session_env_keys: vec!["SECRET".to_string()],
                require_prestart_env: true,
            },
        )
        .await
        .expect_err("slow tmux must time out");
    assert!(format!("{timeout_err:#}").contains("timed out"));

    // Verify no leftover temp script files exist after timeout.
    for entry in std::fs::read_dir(server.dir()).unwrap() {
        let p = entry.unwrap().path();
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(".nession-tmux-stream-"))
        {
            let remaining: Vec<_> = std::fs::read_dir(&p).unwrap().collect();
            assert!(
                remaining.is_empty(),
                "private temp script must be cleaned up after timeout: {remaining:?}"
            );
        }
    }

    // 3. Over-budget set_environment fails deterministically without mutating session.
    let strict_ops = ops.clone().with_transport_limits(EnvTransportLimits {
        max_value_bytes: 32,
        ..EnvTransportLimits::default()
    });
    let err = strict_ops
        .set_environment("foreign-sess", "OVER_BUDGET", &"X".repeat(64))
        .await
        .expect_err("over-budget set_environment must fail");
    assert!(format!("{err:#}").contains("exceeds per-value limit"));
    assert_eq!(
        ops.show_environment("foreign-sess", "OVER_BUDGET")
            .await
            .unwrap(),
        None
    );
}
