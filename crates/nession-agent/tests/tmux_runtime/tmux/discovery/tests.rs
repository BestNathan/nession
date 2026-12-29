use nession_agent::config::TmuxDiscoveryAdmission;
use nession_tmux::discover::DiscoveryBounds;
use std::path::PathBuf;
fn policy(primary: Option<&str>, extra: &[&str]) -> DiscoveryPolicy {
    let mut policy = DiscoveryPolicy::explicit(
        primary.map(PathBuf::from),
        extra.iter().map(PathBuf::from).collect(),
        TmuxDiscoveryAdmission::None,
        Vec::new(),
    );
    policy.bounds = DiscoveryBounds {
        max_candidates: 16,
        max_concurrent_probes: 4,
        probe_timeout: Duration::from_millis(100),
        scan_budget: Duration::from_secs(1),
    };
    policy
}
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical");
    (dir, root)
}

use nession_agent::tmux::discovery::*;
use std::time::Duration;

#[tokio::test]
async fn the_operation_fence_uses_the_admission_exclusion_rule() {
    // A CI run root is itself a reserved Test Runtime path, so a fixture
    // created under it looks foreign to the raw mandatory fence. The
    // policy that admitted the fixture through its namespace is the same
    // policy an admitted-external operation must consult; re-running only
    // the raw fence there would refuse the fixture on CI while passing on
    // a developer machine (#4601).
    let (_dir, root) = fixture();
    let reserved = root.join("nession-test-runtime.operation-fence");
    std::fs::create_dir_all(&reserved).expect("reserved dir");
    let socket = reserved.join("tmux.sock");
    assert_eq!(
        policy(None, &[]).exclusion_reason(&socket),
        Some(ExclusionReason::TestRun)
    );
    let admitted = policy(None, &[]).with_fixture_namespace(reserved);
    assert_eq!(admitted.exclusion_reason(&socket), None);
}
