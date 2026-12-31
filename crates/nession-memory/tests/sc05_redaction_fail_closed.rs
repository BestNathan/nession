use std::error::Error;
use std::path::Path;

use chrono::Utc;
use nession_memory::redaction::RedactorFaultMode;
use nession_memory::{
    is_denied_credential_path, CanonicalConversationIdentity, LocalCasAdapter, MemoryError,
    MemoryStorageAdapter, MemorySyncConfig, RedactionGate, SecretKind,
};

type TestResult = Result<(), Box<dyn Error>>;

fn synthetic_secrets() -> Vec<String> {
    let gh_pat = ["ghp", "_SyntheticTestToken00000000000000"].concat();
    let gh_fine = ["github_pat", "_SyntheticFineGrainedToken0000000"].concat();
    let aws_ak = ["AKIA", "0123456789ABCDEF"].concat();
    let sk_key = ["sk-ant-", "syntheticSecretKeyValue123456"].concat();
    let bearer_tok = ["synBearer", "TokenValue1234567890abcd"].concat();
    let jwt = [
        "eyJhbGciOiJIUzI1NiJ9",
        ".",
        "eyJzdWIiOiJzeW50aGV0aWMtdXNlciJ9",
        ".",
        "c3ludGhldGljU2lnbmF0dXJlMTIz",
    ]
    .concat();
    let pem = [
        "-----BEGIN ",
        "RSA PRIVATE KEY-----",
        "\nSYNTHETICKEYMATERIAL000000\n",
        "-----END ",
        "RSA PRIVATE KEY-----",
    ]
    .concat();
    vec![gh_pat, gh_fine, aws_ak, sk_key, bearer_tok, jwt, pem]
}

#[test]
fn denies_all_known_credential_file_paths() {
    for rel in [
        "/home/u/.claude/.credentials.json",
        "/home/u/.codex/auth.json",
        "/home/u/.gemini/antigravity-oauth-token-default",
        "/home/u/.nession/agent.token",
        "/home/u/.ssh/id_rsa",
        "/home/u/certs/private.pem",
        "/home/u/certs/server.key",
        "/home/u/.netrc",
        "/home/u/oauth_creds.json",
    ] {
        assert!(
            is_denied_credential_path(Path::new(rel)),
            "expected credential path denied: {rel}"
        );
    }
    assert!(!is_denied_credential_path(Path::new(
        "/home/u/.claude/projects/repo/conv-1.jsonl"
    )));
}

#[tokio::test]
async fn redacts_all_synthetic_secret_classes_and_never_leaks_to_adapters_or_errors() -> TestResult
{
    let secrets = synthetic_secrets();
    let raw_jsonl = format!(
        "{{\"auth\":\"Bearer {}\",\"jwt\":\"{}\",\"pat\":\"{}\",\"fine\":\"{}\",\"aws\":\"{}\",\"api\":\"{}\",\"pem\":\"{}\",\"password\":\"syntheticSuperSecretPass99\"}}\n",
        secrets.get(4).ok_or("missing bearer")?,
        secrets.get(5).ok_or("missing jwt")?,
        secrets.first().ok_or("missing pat")?,
        secrets.get(1).ok_or("missing fine")?,
        secrets.get(2).ok_or("missing aws")?,
        secrets.get(3).ok_or("missing api")?,
        secrets
            .get(6)
            .ok_or("missing pem")?
            .replace('\n', "\\n"),
    );

    let gate = RedactionGate::new();
    let redacted = gate.sanitize_segment(raw_jsonl.as_bytes())?;
    assert!(redacted.report.total_redactions >= 7);

    let text = String::from_utf8(redacted.bytes.clone())?;
    for secret in &secrets {
        let needle = secret.lines().next().unwrap_or(secret);
        assert!(
            !text.contains(needle),
            "unredacted secret material leaked into sanitized output"
        );
    }
    assert!(!text.contains("syntheticSuperSecretPass99"));

    // Confirm zero unredacted secret bytes reach LocalCasAdapter on disk.
    let dir = tempfile::tempdir()?;
    let cas = LocalCasAdapter::new(dir.path().join("cas"), 3)?;
    let id = CanonicalConversationIdentity::new("claude-code", "scope", "conv-sc05")?;
    let cfg = MemorySyncConfig {
        enabled: true,
        agent_id: "agent-sc05".into(),
        ..MemorySyncConfig::default()
    };
    let sealed = nession_memory::seal_delta_segments(
        &id,
        1,
        1,
        raw_jsonl.as_bytes(),
        0,
        &nession_memory::SealOptions {
            config: &cfg,
            redaction_gate: &gate,
            now: Utc::now(),
        },
    )?;
    let seg = sealed.first().ok_or("expected sealed segment")?;
    let receipt = cas
        .put_segment(nession_memory::PutSegmentRequest {
            key: seg.key.clone(),
            year: 2026,
            month: 12,
            logical_bytes: seg.logical_bytes.clone(),
            line_count: seg.line_count,
            created_at: seg.created_at,
        })
        .await?;
    let retrieved = cas
        .get_segment(&nession_memory::SegmentLocator {
            identity: id,
            source_generation: 1,
            segment_seq: 1,
            year: 2026,
            month: 12,
            expected_sha256: Some(receipt.logical_sha256),
        })
        .await?;
    let decoded = String::from_utf8(retrieved.logical_bytes)?;
    assert!(!decoded.contains("syntheticSuperSecretPass99"));
    for secret in &secrets {
        let needle = secret.lines().next().unwrap_or(secret);
        assert!(!decoded.contains(needle));
    }

    // Fail-closed on simulated redactor error.
    let err_gate = RedactionGate::with_fault_mode(RedactorFaultMode::SimulateRedactorError);
    let err = err_gate
        .sanitize_segment(raw_jsonl.as_bytes())
        .err()
        .ok_or("expected fail-closed redactor error")?;
    assert!(matches!(err, MemoryError::FailClosedRedactorError { .. }));
    let err_msg = err.to_string();
    assert!(!err_msg.contains("syntheticSuperSecretPass99"));

    // Fail-closed on post-redaction scanner match (bypassed replacement caught by scanner).
    let bypass_gate = RedactionGate::with_fault_mode(RedactorFaultMode::BypassRedactionKeepScanner);
    let scan_err = bypass_gate
        .sanitize_segment(raw_jsonl.as_bytes())
        .err()
        .ok_or("expected post-scan block")?;
    assert!(matches!(scan_err, MemoryError::RedactionBlocked { .. }));
    assert!(!scan_err.to_string().contains("syntheticSuperSecretPass99"));

    // Fail-closed on injected post-redaction match.
    let synth_match =
        RedactionGate::with_fault_mode(RedactorFaultMode::SimulatePostScanMatch(SecretKind::Jwt));
    assert!(matches!(
        synth_match.sanitize_segment(b"{\"ok\":true}\n"),
        Err(MemoryError::RedactionBlocked { .. })
    ));
    Ok(())
}
