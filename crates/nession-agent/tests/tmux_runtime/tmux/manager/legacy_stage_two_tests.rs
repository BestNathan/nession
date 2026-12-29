use nession_agent::tmux::manager::INSTANCE_ID_ENV;
/// The stage-2 fake for the two `Required`/`BestEffort` tests below: it
/// fails the *first* `new-session` so `create_session` takes its legacy
/// stage-2 path, then fails whichever subcommands `failures` names, and
/// succeeds at everything else.
///
/// The first-`new-session` failure is what makes the path observable at all:
/// on this machine's tmux (3.6b) stage 1 always succeeds, so every
/// assertion about stage 2 would otherwise be about a path that never ran.
#[cfg(unix)]
fn stage_two_fake(dir: &std::path::Path, failures: &str) -> crate::test_support::FakeTmux {
    let stage1 = dir.join("stage1-ran");
    crate::test_support::FakeTmux::new(
        dir,
        &format!(
            "case \"$1\" in\n\
             new-session|start-server)\n\
               if [ -f \"{s1}\" ]; then exit 0; else : > \"{s1}\"; exit 1; fi;;\n\
             {failures}\
             *) exit 0;;\n\
             esac",
            s1 = stage1.display(),
        ),
    )
}
/// The calls the fake recorded for one subcommand, as argv vectors.
#[cfg(unix)]
fn calls_of(fake: &crate::test_support::FakeTmux, subcommand: &str) -> Vec<Vec<String>> {
    fake.calls()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some(subcommand))
        .collect()
}

use nession_agent::tmux::manager::*;

#[tokio::test]
async fn the_binding_environment_reaches_the_session_on_the_fallback_path() {
    // Stage 2 is the tmux < 3.0 path: `new-session -e` is refused and the
    // live shell is given its environment by a `send-keys` line instead.
    // That line is built separately, so nothing about stage 1 covers it —
    // and a session on this path without the variables is one where the
    // hook silently reports nothing, which is the failure this whole stage
    // exists to prevent.
    let dir = tempfile::tempdir().expect("tempdir");
    let fake = stage_two_fake(dir.path(), "");
    let mgr = crate::test_support::manager_with_fake(&fake);
    let session = crate::test_support::TestSession::new("claude-binding-stage2");

    mgr.create_session(session.name(), SESSION_WIDTH, SESSION_HEIGHT, "/tmp", &[])
        .await
        .expect("a refused -e falls back rather than failing");

    let sent = calls_of(&fake, "send-keys")
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let id_var = nession_claude_code::binding::SESSION_ID_ENV;
    let file_var = nession_claude_code::binding::BINDING_FILE_ENV;

    assert!(
        sent.contains(&format!("{id_var}='{}'", session.name())),
        "the fallback path must export the session id too: {sent}"
    );
    assert!(
        sent.contains(&format!("{file_var}='")),
        "the fallback path must name the binding file too: {sent}"
    );
    assert!(
        sent.contains(&format!("{INSTANCE_ID_ENV}='")),
        "the fallback path must export the instance identity the binding \
         file is fenced by: {sent}"
    );
}
