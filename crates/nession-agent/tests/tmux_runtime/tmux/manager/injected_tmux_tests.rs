use nession_agent::tmux::manager::*;
use nession_agent::tmux::manager::{INSTANCE_ID_ENV, INSTANCE_ID_OPTION};

#[cfg(unix)]
#[tokio::test]
async fn the_claude_binding_environment_reaches_the_session() {
    // #1005. The plugin's hook acts only when both are present, so a session
    // created without them is one where Claude runs and reports nothing —
    // a binding that never appears, and no error anyone can see.
    //
    // The assertion is on the *names* being present with usable values
    // rather than on an exact path: the path comes from the agent's state
    // directory, which a test must not pin to whatever the machine running
    // it happens to have.
    let dir = tempfile::tempdir().expect("tempdir");
    let fake = crate::test_support::FakeTmux::new(dir.path(), "exit 0");
    let mgr = crate::test_support::manager_with_fake(&fake);
    let session = crate::test_support::TestSession::new("claude-binding-env");

    mgr.create_session(session.name(), SESSION_WIDTH, SESSION_HEIGHT, "/tmp", &[])
        .await
        .expect("create");

    let calls = fake.calls();
    let stdins = fake.stdins();
    let create_stream = stdins
        .iter()
        .find(|s| s.starts_with("new-session "))
        .expect("the create ran via source-file stream");
    // Extract each `-e '<KEY>=<VALUE>'` token into lines for the assertions
    // below, while also proving no env payload leaked into process argv.
    let argv = create_stream
        .split(" -e ")
        .skip(1)
        .filter_map(|part| {
            part.strip_prefix('\'')
                .and_then(|rest| rest.split('\'').next())
        })
        .collect::<Vec<_>>()
        .join("\n");
    for call in &calls {
        let joined = call.join(" ");
        assert!(
            !joined.contains(&format!(
                "{}=",
                nession_claude_code::binding::BINDING_FILE_ENV
            )),
            "env values must not appear in tmux argv: {joined}"
        );
    }

    let id_var = nession_claude_code::binding::SESSION_ID_ENV;
    let file_var = nession_claude_code::binding::BINDING_FILE_ENV;
    // The name tmux was actually given, which `TestSession` makes unique —
    // asserting the literal passed to it would pass on a machine where no
    // other test had run, and fail everywhere else.
    let name = session.name();

    assert!(
        argv.contains(&format!("{id_var}={name}")),
        "the session id must be the name tmux was given, or the hook binds \
         the wrong session: {argv}"
    );
    assert!(
        argv.contains(&format!("{file_var}=")),
        "the binding file must be named, or the hook has nowhere to write: {argv}"
    );
    assert!(
        argv.contains(&format!("{file_var}=/")),
        "the binding file must be an absolute path — the hook runs from \
         whatever cwd Claude was started in: {argv}"
    );
    let agy_osc_var = nession_agent::agy_binding::AGY_CLI_OSC7501_ENV;
    assert!(
        argv.contains(&format!(
            "{agy_osc_var}={}",
            nession_agent::agy_binding::AGY_CLI_OSC7501_ON
        )),
        "AGY_CLI_OSC7501=on must reach the Session environment: {argv}"
    );
    let agy_history_var = nession_agy::binding::AGY_BINDING_HISTORY_ENV;
    assert!(
        argv.contains(&format!("{agy_history_var}=/")),
        "the AGY observation hook history path must be delivered as an absolute path: {argv}"
    );
    for call in &calls {
        let joined = call.join(" ");
        assert!(
            !joined.contains(&format!("{agy_history_var}=")),
            "AGY binding history path must not appear in tmux argv: {joined}"
        );
        assert!(
            !joined.contains(&format!("{agy_osc_var}=")),
            "AGY_CLI_OSC7501 must not appear in tmux argv: {joined}"
        );
    }
    assert!(
        argv.contains(&format!("{file_var}=/")),
        "the binding file must be an absolute path: {argv}"
    );
    let binding_line = argv
        .lines()
        .find(|line| line.starts_with(&format!("{file_var}=")))
        .expect("the binding file is named");
    // #2974: the hook must be handed the file of the tmux Session instance
    // this create is making, not a name-derived file a deleted Session of
    // the same name could have written.
    let instance_line = argv
        .lines()
        .find(|line| line.starts_with(&format!("{INSTANCE_ID_ENV}=")))
        .expect("the create delivers the instance identity");
    let instance = instance_line
        .strip_prefix(&format!("{INSTANCE_ID_ENV}="))
        .expect("the line names the variable");
    assert!(
        binding_line.ends_with(&format!(".{instance}.json")),
        "the binding file must be fenced by this Session's instance: {binding_line}"
    );
    assert!(
        binding_line.contains(&format!("/{name}.")),
        "the binding file must be this session's, not a shared one: {binding_line}"
    );
    // The durable owner must hold exactly the id the hook was given, or an
    // Agent restart would derive a different file from the same Session.
    let recorded = calls
        .iter()
        .find(|args| args.get(3).map(String::as_str) == Some(INSTANCE_ID_OPTION))
        .expect("the create records the durable instance identity");
    assert_eq!(
        recorded.get(1).map(String::as_str),
        Some("-t"),
        "the identity write addresses a tmux Session: {recorded:?}"
    );
    let exact_target = format!("={name}:");
    assert_eq!(
        recorded.get(2).map(String::as_str),
        Some(exact_target.as_str()),
        "the identity write must target this Session by name, not another: {recorded:?}"
    );
    assert_eq!(
        recorded.get(4).map(String::as_str),
        Some(instance),
        "the tmux option must hold the id the hook's environment carries: {recorded:?}"
    );
}
