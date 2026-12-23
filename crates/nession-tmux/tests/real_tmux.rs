//! Real isolated-tmux proof for the standalone SDK.
//!
//! Every test creates its own tmux server on its own socket, so no test can
//! reach the developer's default tmux server and no shared test state can make
//! another test's attach race a session removal. A missing `tmux` binary is a
//! failure, not a skip: the crate's acceptance matrix claims a real-tmux
//! contract, and a green run without tmux would prove nothing.

use std::time::{Duration, Instant};

use nession_tmux::{ControlCommand, ControlTransport, TmuxClient, TmuxCommand, TmuxEvent};

fn unique_name(prefix: &str) -> String {
    format!("nession-sdk-{prefix}-{}", std::process::id())
}

async fn create_session(command: &TmuxCommand, name: &str) -> anyhow::Result<()> {
    let out = command
        .output(&["new-session", "-d", "-s", name, "-x", "80", "-y", "24"])
        .await?;
    anyhow::ensure!(
        out.status.success(),
        "new-session failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

async fn kill_session(command: &TmuxCommand, name: &str) {
    let _ = command
        .output(&["kill-session", "-t", &format!("={name}")])
        .await;
}

/// Attach, consume the welcome pair, and prove a typed command round-trips.
async fn attach_and_echo(
    command: &TmuxCommand,
    name: &str,
    transport: ControlTransport,
) -> anyhow::Result<()> {
    let mut client = TmuxClient::connect_with(command, name, transport)?;
    let mut events = client
        .take_events()
        .ok_or_else(|| anyhow::anyhow!("event stream was already taken"))?;

    let welcome = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .map_err(|_| anyhow::anyhow!("{transport:?}: no welcome pair within 10s"))?
        .ok_or_else(|| anyhow::anyhow!("{transport:?}: event stream ended before welcome"))?;
    anyhow::ensure!(
        welcome == TmuxEvent::Handshaken,
        "{transport:?}: expected Handshaken, got {welcome:?}"
    );

    let marker = format!("SDK_MARKER_{}", std::process::id());
    client
        .send_input(format!("printf '{marker}\\n'\n").as_bytes())
        .await?;

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let captured = client.capture_pane(100).await?;
        if captured
            .windows(marker.len())
            .any(|window| window == marker.as_bytes())
        {
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "{transport:?}: marker {marker} never appeared in the captured pane; last capture: {}",
            String::from_utf8_lossy(&captured)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // A typed control command with a textual answer (no pane bytes involved).
    let reply = client.command(ControlCommand::RefreshClient).await?;
    anyhow::ensure!(reply.is_empty(), "refresh-client answered {reply:?}");

    client.close().await;
    Ok(())
}

/// `-C` pipe and `-CC` PTY over one real isolated tmux server.
///
/// Sequential on purpose: on macOS, Homebrew tmux can crash its server when
/// control clients disconnect in parallel, which is a property of the host, not
/// of either transport.
#[tokio::test]
async fn real_isolated_tmux_supports_pipe_and_pty_control_attachments() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let command = TmuxCommand::new("tmux", dir.path().join("tmux.sock"));
    command.validate()?;
    let name = unique_name("attach");

    create_session(&command, &name).await?;

    let result = async {
        attach_and_echo(&command, &name, ControlTransport::Pipe).await?;
        #[cfg(unix)]
        attach_and_echo(
            &command,
            &name,
            ControlTransport::Pty { cols: 80, rows: 24 },
        )
        .await?;
        Ok::<(), anyhow::Error>(())
    }
    .await;

    kill_session(&command, &name).await;
    result
}

/// The caller's personal tmux server is never addressed.
///
/// The SDK has no default-socket fallback: a relative or empty socket is
/// refused before any child is spawned.
#[test]
fn a_relative_socket_is_refused_before_spawning() {
    let command = TmuxCommand::new("tmux", "relative/tmux.sock");
    assert!(command.validate().is_err());
}

/// The typed administration API against one real isolated server: create with
/// an explicit environment, list it, prove the environment reached the shell,
/// then kill it.
#[tokio::test]
async fn admin_creates_lists_and_kills_a_real_isolated_session() -> anyhow::Result<()> {
    use nession_tmux::{NewSession, TmuxOps};

    let dir = tempfile::tempdir()?;
    let command = TmuxCommand::new("tmux", dir.path().join("tmux.sock"));
    command.validate()?;
    let ops = TmuxOps::new(command);
    let name = unique_name("admin");

    ops.new_session(&NewSession {
        name: name.clone(),
        working_dir: "/tmp".to_string(),
        width: 80,
        height: 24,
        env: vec![("NESSON_SDK_ADMIN".to_string(), "delivered".to_string())],
        command: Vec::new(),
    })
    .await?;

    let sessions = ops.list_sessions().await?;
    anyhow::ensure!(
        sessions.iter().any(|session| session.name == name),
        "the created session is not in list_sessions: {sessions:?}"
    );

    ops.send_keys(&name, "printf 'ADMIN_%s\\n' \"$NESSON_SDK_ADMIN\"")
        .await?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let captured = ops.capture_pane(&name, 100).await?.unwrap_or_default();
        if String::from_utf8_lossy(&captured).contains("ADMIN_delivered") {
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "the environment did not reach the shell: {:?}",
            String::from_utf8_lossy(&captured)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    ops.kill_session(&name).await?;
    anyhow::ensure!(
        !ops.list_sessions()
            .await?
            .iter()
            .any(|session| session.name == name),
        "the killed session is still listed"
    );
    Ok(())
}

/// `new-session -e` flags belong to tmux, not to the command it launches.
///
/// A bash Session adapter supplies an explicit argv. If the environment flags
/// are appended after that argv, the shell receives `-e KEY=...` and exits;
/// tmux still answers the create, and the loss only shows up later as a Session
/// that cannot be resized. The session environment is the witness here.
#[tokio::test]
async fn env_flags_come_before_the_command() -> anyhow::Result<()> {
    use nession_tmux::{NewSession, TmuxOps};

    let dir = tempfile::tempdir()?;
    let command = TmuxCommand::new("tmux", dir.path().join("tmux.sock"));
    command.validate()?;
    let ops = TmuxOps::new(command);
    let name = unique_name("env-order");

    ops.new_session(&NewSession {
        name: name.clone(),
        working_dir: "/tmp".to_string(),
        width: 80,
        height: 24,
        env: vec![("NS_ENV_ORDER".to_string(), "before".to_string())],
        command: vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "sleep 10".to_string(),
        ],
    })
    .await?;

    let value = ops.show_environment(&name, "NS_ENV_ORDER").await?;
    anyhow::ensure!(
        value.as_deref() == Some("before"),
        "the environment flag did not reach tmux; it was passed to the command: {value:?}"
    );
    ops.kill_session(&name).await?;
    Ok(())
}

/// `send_literal_line` delivers the text verbatim and submits it, with the
/// Enter separated from the text burst by the paste settle delay (#4665).
///
/// The line deliberately contains tmux key names (`Enter`, `Up`, `Down`): the
/// literal form must never interpret them. The round-trip proves both halves
/// of the operation — the text arrived whole, and the Enter was pressed — and
/// the elapsed lower bound proves the two sends are separated in time, so a
/// full-screen TUI reads the text as its own input event before the Enter.
#[tokio::test]
async fn a_literal_line_is_delivered_verbatim_and_submitted_after_a_settle_delay(
) -> anyhow::Result<()> {
    use nession_tmux::ops::PASTE_SETTLE_DELAY;
    use nession_tmux::{NewSession, TmuxOps};

    let dir = tempfile::tempdir()?;
    let command = TmuxCommand::new("tmux", dir.path().join("tmux.sock"));
    command.validate()?;
    let ops = TmuxOps::new(command);
    let name = unique_name("literal-line");

    ops.new_session(&NewSession {
        name: name.clone(),
        working_dir: "/tmp".to_string(),
        width: 80,
        height: 24,
        env: Vec::new(),
        command: Vec::new(),
    })
    .await?;

    let started = Instant::now();
    ops.send_literal_line(&name, "printf 'LITERAL_%s\\n' 'Enter Up Down'")
        .await?;
    let elapsed = started.elapsed();
    anyhow::ensure!(
        elapsed >= PASTE_SETTLE_DELAY,
        "the text and the Enter must be separated by the settle delay; elapsed {elapsed:?}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let captured = ops.capture_pane(&name, 100).await?.unwrap_or_default();
        if String::from_utf8_lossy(&captured).contains("LITERAL_Enter Up Down") {
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "the literal line was not delivered and submitted: {:?}",
            String::from_utf8_lossy(&captured)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    ops.kill_session(&name).await?;
    Ok(())
}

/// Force only the pre-start transport to fail and let the real tmux parse
/// the fallback argv. Both exports must reach the original pane's shell.
#[cfg(unix)]
#[tokio::test]
async fn legacy_create_submits_all_environment_exports() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    use nession_tmux::{NewSession, TmuxOps};

    let dir = tempfile::tempdir()?;
    let wrapper = dir.path().join("tmux-without-prestart");
    std::fs::write(
        &wrapper,
        r#"#!/bin/sh
for arg do
    if [ "$arg" = start-server ]; then
        echo 'fixture refuses pre-start transport' >&2
        exit 1
    fi
done
real_tmux=tmux
exec "$real_tmux" "$@"
"#,
    )?;
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))?;
    let command = TmuxCommand::new(wrapper.to_string_lossy(), dir.path().join("tmux.sock"))
        .with_config_file("/dev/null");
    let ops = TmuxOps::new(command.clone());
    let name = unique_name("env-fallback");

    let result = async {
        let outcome = ops
            .new_session(&NewSession {
                name: name.clone(),
                working_dir: dir.path().to_string_lossy().into_owned(),
                width: 80,
                height: 24,
                env: vec![
                    ("NS_FALLBACK_FIRST".into(), "one; 'two'".into()),
                    ("NS_FALLBACK_LAST".into(), "three;".into()),
                ],
                command: vec!["/bin/sh".into(), "-i".into()],
            })
            .await?;
        anyhow::ensure!(!outcome.used_e, "the test must take the legacy fallback");
        ops.send_keys(
            &name,
            r#"printf 'fallback:%s:%s\n' "$NS_FALLBACK_FIRST" "$NS_FALLBACK_LAST""#,
        )
        .await?;

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let captured = ops.capture_pane(&name, 100).await?.unwrap_or_default();
            if String::from_utf8_lossy(&captured)
                .lines()
                .any(|line| line == "fallback:one; 'two':three;")
            {
                return Ok(());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "both literal export values must reach the original shell"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    .await;

    kill_session(&command, &name).await;
    result
}

/// SC-02 (#5671): On a real private-socket `tmux` server:
/// (a) a peer Session (`nession-main`) whose active window name (`agy`) matches
///     another Session (`agy`) never intercepts `show_option`, `set_option`,
///     `display_message`, `pane_observation`, `window_size`, `capture_pane`,
///     `send_keys`, `resize_window`, or control-mode `attach`; and
/// (b) after `agy` is killed, every Session-named operation against `agy` fails
///     closed without prefix-matching sibling `agy-5658` or peer window `agy`.
#[tokio::test]
async fn peer_window_collision_and_prefix_sibling_never_hijack_exact_targets() -> anyhow::Result<()>
{
    use nession_tmux::TmuxOps;

    struct ServerGuard(TmuxCommand);
    impl Drop for ServerGuard {
        fn drop(&mut self) {
            let _ = self.0.output_blocking(&["kill-server"]);
        }
    }

    let dir = tempfile::tempdir()?;
    let command =
        TmuxCommand::new("tmux", dir.path().join("tmux.sock")).with_config_file("/dev/null");
    command.validate()?;
    let _guard = ServerGuard(command.clone());
    let ops = TmuxOps::new(command.clone());

    // Create the exact live-incident topology from #5671:
    // 1. Session `agy` (80x24, window `shell`)
    // 2. Sibling `agy-5658` (90x26, window `shell`)
    // 3. Peer `nession-main` (120x40, active window named `agy`, created last so
    //    bare `-t agy` resolves `nession-main`'s window `0:agy` on unfixed tmux).
    for (sess, win, cols, rows, marker) in [
        ("agy", "shell", "80", "24", "MARKER_ONLY_IN_AGY"),
        ("agy-5658", "shell", "90", "26", "MARKER_ONLY_IN_5658"),
        ("nession-main", "agy", "120", "40", "MARKER_ONLY_IN_MAIN"),
    ] {
        let out = command
            .output(&[
                "new-session",
                "-d",
                "-s",
                sess,
                "-n",
                win,
                "-x",
                cols,
                "-y",
                rows,
                "/bin/sh",
                "-c",
                &format!("printf '%s\\n' '{marker}'; exec cat"),
            ])
            .await?;
        anyhow::ensure!(
            out.status.success(),
            "new-session {sess} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    ops.set_option("agy", "@nession_instance_id", "inst-agy")
        .await?;
    ops.set_option("agy-5658", "@nession_instance_id", "inst-5658")
        .await?;
    ops.set_option("nession-main", "@nession_instance_id", "inst-main")
        .await?;

    ops.set_environment("agy", "NESSION_PROBE_ENV", "env-agy")
        .await?;
    ops.set_environment("agy-5658", "NESSION_PROBE_ENV", "env-5658")
        .await?;
    ops.set_environment("nession-main", "NESSION_PROBE_ENV", "env-main")
        .await?;

    // Positive control: prove that bare `-t agy` on this exact running server
    // really WOULD misresolve to `nession-main`'s window `0:agy`.
    let raw_bare = command
        .output(&["show-options", "-qv", "-t", "agy", "@nession_instance_id"])
        .await?;
    anyhow::ensure!(
        String::from_utf8_lossy(&raw_bare.stdout).trim() == "inst-main",
        "reproduction topology invalid: bare `-t agy` did not hit `nession-main`: {:?}",
        String::from_utf8_lossy(&raw_bare.stdout)
    );

    // Wait for all three panes to render their initial distinct markers.
    let deadline = Instant::now() + Duration::from_secs(10);
    for (sess, expected_marker) in [
        ("agy", "MARKER_ONLY_IN_AGY"),
        ("agy-5658", "MARKER_ONLY_IN_5658"),
        ("nession-main", "MARKER_ONLY_IN_MAIN"),
    ] {
        loop {
            let body = ops.capture_pane(sess, 50).await?.unwrap_or_default();
            if String::from_utf8_lossy(&body).contains(expected_marker) {
                break;
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "timed out waiting for initial marker in {sess}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    // (a) Peer window collision checks: `TmuxOps` against `"agy"` resolves ONLY
    // Session `agy`, never `nession-main`'s window `agy` or `agy-5658`.
    anyhow::ensure!(
        ops.show_option("agy", "@nession_instance_id")
            .await?
            .as_deref()
            == Some("inst-agy")
    );
    anyhow::ensure!(ops.show_option("agy", "@unset_user_opt").await?.is_none());

    ops.set_option("agy", "@scoped_mutation", "owned-by-agy")
        .await?;
    anyhow::ensure!(
        ops.show_option("agy", "@scoped_mutation").await?.as_deref() == Some("owned-by-agy")
    );
    anyhow::ensure!(ops
        .show_option("nession-main", "@scoped_mutation")
        .await?
        .is_none());
    anyhow::ensure!(ops
        .show_option("agy-5658", "@scoped_mutation")
        .await?
        .is_none());

    anyhow::ensure!(
        ops.display_message("agy", "#{session_name}|#{window_name}")
            .await?
            == "agy|shell"
    );
    let obs = ops.pane_observation("agy").await?;
    anyhow::ensure!(
        (obs.pane_width, obs.pane_height) == (80, 24),
        "pane_observation hit wrong session: {obs:?}"
    );
    anyhow::ensure!(ops.window_size("agy").await? == (80, 24));

    ops.resize_window("agy", 104, 32).await?;
    anyhow::ensure!(ops.window_size("agy").await? == (104, 32));
    anyhow::ensure!(
        ops.window_size("nession-main").await? == (120, 40),
        "resizing `agy` must not resize `nession-main`"
    );
    anyhow::ensure!(
        ops.window_size("agy-5658").await? == (90, 26),
        "resizing `agy` must not resize `agy-5658`"
    );

    ops.send_keys("agy", "INPUT_FOR_AGY_ONLY").await?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let agy_bytes = ops.capture_pane("agy", 50).await?.unwrap_or_default();
        let agy_text = String::from_utf8_lossy(&agy_bytes);
        if agy_text.contains("INPUT_FOR_AGY_ONLY") {
            anyhow::ensure!(agy_text.contains("MARKER_ONLY_IN_AGY"));
            anyhow::ensure!(!agy_text.contains("MARKER_ONLY_IN_MAIN"));
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "typed input never reached `agy` pane: {agy_text:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let main_text = String::from_utf8_lossy(
        &ops.capture_pane("nession-main", 50)
            .await?
            .unwrap_or_default(),
    )
    .into_owned();
    anyhow::ensure!(
        !main_text.contains("INPUT_FOR_AGY_ONLY"),
        "`send_keys(\"agy\", ...)` leaked into `nession-main` window `agy`: {main_text:?}"
    );

    // Control-mode `attach` to `"agy"` also attaches to Session `agy` rather
    // than prefix-matching or hitting `nession-main`.
    let mut client = TmuxClient::connect(&command, "agy")?;
    let mut events = client
        .take_events()
        .ok_or_else(|| anyhow::anyhow!("missing control event stream"))?;
    let welcome = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await?
        .ok_or_else(|| anyhow::anyhow!("control event stream ended before welcome"))?;
    anyhow::ensure!(welcome == TmuxEvent::Handshaken);
    let ctrl_capture = String::from_utf8_lossy(&client.capture_pane(50).await?).into_owned();
    anyhow::ensure!(
        ctrl_capture.contains("MARKER_ONLY_IN_AGY")
            && !ctrl_capture.contains("MARKER_ONLY_IN_MAIN"),
        "control-mode capture hit wrong pane: {ctrl_capture:?}"
    );
    client.close().await;

    // (b) Kill `agy`, then prove every Session-named operation against `"agy"`
    // fails closed instead of prefix-matching `agy-5658` or `nession-main:agy`.
    ops.kill_session("agy").await?;
    let remaining: Vec<String> = ops
        .list_sessions()
        .await?
        .into_iter()
        .map(|s| s.name)
        .collect();
    anyhow::ensure!(
        remaining.contains(&"agy-5658".to_string())
            && remaining.contains(&"nession-main".to_string())
            && !remaining.contains(&"agy".to_string()),
        "unexpected surviving sessions after killing `agy`: {remaining:?}"
    );

    anyhow::ensure!(ops
        .show_option("agy", "@nession_instance_id")
        .await
        .is_err());
    anyhow::ensure!(ops
        .set_option("agy", "@nession_instance_id", "hijacked")
        .await
        .is_err());
    anyhow::ensure!(ops
        .show_environment("agy", "NESSION_PROBE_ENV")
        .await
        .is_err());
    anyhow::ensure!(ops.environment("agy").await.is_err());
    anyhow::ensure!(ops
        .set_environment("agy", "NESSION_PROBE_ENV", "hijacked")
        .await
        .is_err());
    // Also exercise the streamed `source-file` path (> 4 KiB value) against dead `agy`.
    let oversized = "X".repeat(6 * 1024);
    anyhow::ensure!(ops
        .set_environment("agy", "NESSION_PROBE_ENV", &oversized)
        .await
        .is_err());
    anyhow::ensure!(ops
        .unset_environment("agy", "NESSION_PROBE_ENV")
        .await
        .is_err());
    anyhow::ensure!(ops
        .remove_environment("agy", "NESSION_PROBE_ENV")
        .await
        .is_err());
    anyhow::ensure!(ops.capture_pane("agy", 50).await.is_err());
    anyhow::ensure!(ops.capture_pane_styled("agy", "0").await.is_err());
    anyhow::ensure!(ops.send_keys("agy", "SHOULD_NOT_DELIVER").await.is_err());
    anyhow::ensure!(ops.resize_window("agy", 70, 20).await.is_err());
    anyhow::ensure!(ops.pane_observation("agy").await.is_err());
    anyhow::ensure!(ops.window_size("agy").await.is_err());
    anyhow::ensure!(ops.kill_session("agy").await.is_err());

    // Both surviving Sessions retain their exact identities, env, geometry, and panes.
    anyhow::ensure!(
        ops.show_option("agy-5658", "@nession_instance_id")
            .await?
            .as_deref()
            == Some("inst-5658")
    );
    anyhow::ensure!(
        ops.show_option("nession-main", "@nession_instance_id")
            .await?
            .as_deref()
            == Some("inst-main")
    );
    anyhow::ensure!(
        ops.show_environment("agy-5658", "NESSION_PROBE_ENV")
            .await?
            .as_deref()
            == Some("env-5658")
    );
    anyhow::ensure!(ops.window_size("agy-5658").await? == (90, 26));
    anyhow::ensure!(ops.window_size("nession-main").await? == (120, 40));
    let surv_5658 =
        String::from_utf8_lossy(&ops.capture_pane("agy-5658", 50).await?.unwrap_or_default())
            .into_owned();
    anyhow::ensure!(!surv_5658.contains("SHOULD_NOT_DELIVER"));

    Ok(())
}
