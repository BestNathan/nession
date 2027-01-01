use std::error::Error;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use nession_memory::identity::sha256_hex;
use nession_memory::redaction::RedactorFaultMode;
use nession_memory::{
    verify_provenance_anchors, CanonicalConversationIdentity, CuratedMemoryStore, LocalCasAdapter,
    MemoryBranch, MemoryBranchLayout, MemoryError, MemoryKind, MemoryProvenance, MemoryRecord,
    MemoryScope, MemoryStatus, MemoryStorageAdapter, PutSegmentRequest, RecordRange, RedactionGate,
    SegmentIdempotencyKey, CURATED_FILE_MAX_BYTES, MEMORY_RECORD_SCHEMA_VERSION,
};

type TestResult = Result<(), Box<dyn Error>>;

fn fixed_time(year: i32, month: u32, day: u32) -> Result<chrono::DateTime<Utc>, Box<dyn Error>> {
    Utc.with_ymd_and_hms(year, month, day, 10, 0, 0)
        .single()
        .ok_or_else(|| "invalid test timestamp".into())
}

fn valid_provenance(
    sha: String,
    ts: chrono::DateTime<Utc>,
) -> Result<MemoryProvenance, Box<dyn Error>> {
    Ok(MemoryProvenance {
        conversation_identity: CanonicalConversationIdentity::new(
            "claude-code",
            "scope-p1",
            "conv-sc02",
        )?,
        source_generation: 1,
        segment_seq: 0,
        record_range: RecordRange {
            start_line: 1,
            end_line: 3,
        },
        source_sha256: sha,
        extracted_at: ts,
        extractor_version: "p1-sc02-v1".into(),
        confidence: 0.98,
        year: Some(2026),
        month: Some(12),
        shard_name: Some("nession-memory-raw-2026H2".into()),
    })
}

fn make_record(
    kind: MemoryKind,
    prov: Vec<MemoryProvenance>,
    body_md: &str,
    ts: chrono::DateTime<Utc>,
) -> MemoryRecord {
    MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: format!("sc02-{}", kind.as_str()),
        kind,
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        claim_key: format!("claim.sc02.{}", kind.as_str()),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance: prov,
        conflicts_with: Vec::new(),
        tags: vec!["p1".into(), "知识".into()],
        title: Some(format!("Schema {} 验证", kind.as_str())),
        created_at: ts,
        updated_at: ts,
        retraction: None,
        body_md: body_md.to_string(),
    }
}

#[tokio::test]
async fn all_six_kinds_validate_roundtrip_and_verify_p0_anchor() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        RedactionGate::new(),
    )?;
    let ts = fixed_time(2026, 12, 20)?;

    let segment_bytes = b"{\"role\":\"user\",\"text\":\"line 1\"}\n{\"role\":\"assistant\",\"text\":\"line 2\"}\n{\"role\":\"assistant\",\"text\":\"line 3\"}\n";
    let seg_sha = sha256_hex(segment_bytes);
    let identity = CanonicalConversationIdentity::new("claude-code", "scope-p1", "conv-sc02")?;
    cas.put_segment(PutSegmentRequest {
        key: SegmentIdempotencyKey {
            identity: identity.clone(),
            source_generation: 1,
            segment_seq: 0,
            segment_sha256: seg_sha.clone(),
        },
        year: 2026,
        month: 12,
        logical_bytes: segment_bytes.to_vec(),
        line_count: 3,
        created_at: ts,
    })
    .await?;

    let mut seen_kinds = Vec::new();
    for kind in MemoryKind::ALL {
        let rec = make_record(
            kind,
            vec![valid_provenance(seg_sha.clone(), ts)?],
            "Structured English body\n\n---\n\n中文语义与来源锚点。\n",
            ts,
        );
        verify_provenance_anchors(&rec, cas.as_ref(), 2026, 12).await?;
        let rendered =
            rec.render_and_validate_for_branch(MemoryBranch::Main, &RedactionGate::new())?;
        let parsed = MemoryRecord::from_markdown_frontmatter(&rendered)?;
        assert_eq!(parsed, rec);
        let _ = store.promote_to_main(rec, ts)?;
        seen_kinds.push(kind.as_str());
    }

    assert_eq!(
        seen_kinds,
        vec![
            "fact",
            "preference",
            "technical_decision",
            "domain_knowledge",
            "concept",
            "experience"
        ]
    );
    assert_eq!(store.list_active_records()?.len(), 6);

    // Mismatched P0 SHA-256 fails anchor verification.
    let bad_anchor = make_record(
        MemoryKind::Fact,
        vec![valid_provenance(sha256_hex(b"wrong segment"), ts)?],
        "wrong anchor",
        ts,
    );
    let err = verify_provenance_anchors(&bad_anchor, cas.as_ref(), 2026, 12).await;
    assert!(matches!(err, Err(MemoryError::Validation(_))));
    Ok(())
}

#[test]
fn rejects_ungrounded_invalid_provenance_and_350kib_cap() -> TestResult {
    let dir = tempfile::tempdir()?;
    let gate = RedactionGate::new();
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        gate.clone(),
    )?;
    let ts = fixed_time(2026, 12, 21)?;
    let valid_sha = sha256_hex(b"ok");

    // 1. Empty provenance[] rejected from main.
    let ungrounded = make_record(MemoryKind::Fact, Vec::new(), "no provenance", ts);
    assert!(matches!(
        store.promote_to_main(ungrounded, ts),
        Err(MemoryError::Validation(_))
    ));

    // 2. Bad SHA-256 rejected.
    let mut bad_sha = make_record(
        MemoryKind::Fact,
        vec![valid_provenance("NOT_A_SHA256".into(), ts)?],
        "bad sha",
        ts,
    );
    assert!(matches!(
        store.promote_to_main(bad_sha.clone(), ts),
        Err(MemoryError::Validation(_))
    ));

    // 3. Invalid record_range (end < start) rejected.
    bad_sha.provenance = vec![MemoryProvenance {
        record_range: RecordRange {
            start_line: 5,
            end_line: 2,
        },
        ..valid_provenance(valid_sha.clone(), ts)?
    }];
    assert!(matches!(
        store.promote_to_main(bad_sha.clone(), ts),
        Err(MemoryError::Validation(_))
    ));

    // 4. Out-of-bounds confidence rejected.
    bad_sha.provenance = vec![MemoryProvenance {
        confidence: 1.5,
        ..valid_provenance(valid_sha.clone(), ts)?
    }];
    assert!(matches!(
        store.promote_to_main(bad_sha, ts),
        Err(MemoryError::Validation(_))
    ));

    // 5. Strict <350 KiB cap (358_399 allowed, 358_400 rejected).
    let mut sized = make_record(
        MemoryKind::DomainKnowledge,
        vec![valid_provenance(valid_sha, ts)?],
        "x",
        ts,
    );
    let overhead = sized.to_markdown_frontmatter()?.len() - 1;
    sized.body_md = "a".repeat(CURATED_FILE_MAX_BYTES - 1 - overhead);
    let ok_rendered = sized.render_and_validate_for_branch(MemoryBranch::Main, &gate)?;
    assert_eq!(ok_rendered.len(), CURATED_FILE_MAX_BYTES - 1);

    sized.body_md = "a".repeat(CURATED_FILE_MAX_BYTES - overhead);
    assert!(matches!(
        store.promote_to_main(sized, ts),
        Err(MemoryError::CuratedFileTooLarge { .. })
    ));

    // 6. Isolated public `knowledge` branch is rejected.
    let bad_layout = MemoryBranchLayout {
        main_dir: dir.path().join("knowledge"),
        staging_dir: dir.path().join("staging"),
        archive_dir: dir.path().join("archive"),
    };
    assert!(matches!(
        CuratedMemoryStore::new(bad_layout, gate),
        Err(MemoryError::BranchPolicyViolation(_))
    ));
    Ok(())
}

#[test]
fn fails_closed_on_unredacted_secrets_and_redactor_faults() -> TestResult {
    let dir = tempfile::tempdir()?;
    let gate = RedactionGate::new();
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        gate.clone(),
    )?;
    let ts = fixed_time(2026, 12, 22)?;
    let sha = sha256_hex(b"clean");

    let gh_pat = ["ghp", "_SyntheticTestToken00000000000000"].concat();
    let aws_ak = ["AKIA", "0123456789ABCDEF"].concat();
    let sk_key = ["sk-ant-", "syntheticSecretKeyValue123456"].concat();
    let jwt = [
        "eyJhbGciOiJIUzI1NiJ9",
        ".",
        "eyJzdWIiOiJzeW50aGV0aWMtdXNlciJ9",
        ".",
        "c3ludGhldGljU2lnbmF0dXJlMTIz",
    ]
    .concat();
    let bearer = ["synBearer", "TokenValue1234567890abcd"].concat();
    let pem = [
        "-----BEGIN ",
        "RSA PRIVATE KEY-----",
        "\nSYNTHETICKEYMATERIAL000000\n",
        "-----END ",
        "RSA PRIVATE KEY-----",
    ]
    .concat();

    for (label, secret) in [
        ("pat", gh_pat.clone()),
        ("aws", aws_ak),
        ("api", sk_key),
        ("jwt", jwt),
        ("bearer", format!("Bearer {bearer}")),
        ("pem", pem),
    ] {
        let mut rec = make_record(
            MemoryKind::Experience,
            vec![valid_provenance(sha.clone(), ts)?],
            &format!("note containing {secret}"),
            ts,
        );
        rec.memory_id = format!("secret-{label}");
        match store.promote_to_main(rec.clone(), ts) {
            Err(MemoryError::RedactionBlocked { reason }) => {
                assert!(
                    !reason.contains(&secret),
                    "error must never leak {label} secret"
                );
            }
            other => {
                return Err(format!("expected RedactionBlocked for {label}, got {other:?}").into())
            }
        }
        assert!(matches!(
            store.stage_candidate(&rec),
            Err(MemoryError::RedactionBlocked { .. })
        ));
    }

    // Simulated redactor internal fault fails closed.
    let faulty_store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("faulty")),
        RedactionGate::with_fault_mode(RedactorFaultMode::SimulateRedactorError),
    )?;
    let clean = make_record(
        MemoryKind::Fact,
        vec![valid_provenance(sha.clone(), ts)?],
        "benign body",
        ts,
    );
    assert!(matches!(
        faulty_store.promote_to_main(clean, ts),
        Err(MemoryError::FailClosedRedactorError { .. })
    ));

    // Bypassed redaction with active independent post-scanner still fails closed.
    let scanner_only_gate =
        RedactionGate::with_fault_mode(RedactorFaultMode::BypassRedactionKeepScanner);
    let dirty = make_record(
        MemoryKind::Fact,
        vec![valid_provenance(sha, ts)?],
        &format!("residual {gh_pat}"),
        ts,
    );
    assert!(matches!(
        dirty.render_and_validate_for_branch(MemoryBranch::Main, &scanner_only_gate),
        Err(MemoryError::RedactionBlocked { .. })
    ));

    // sanitize_for_storage redacts cleanly and then passes main write gate.
    let (sanitized, report) = dirty.sanitize_for_storage(&gate)?;
    assert!(report.total_redactions > 0);
    assert!(!sanitized.body_md.contains(&gh_pat));
    let _ = store.promote_to_main(sanitized, ts)?;
    Ok(())
}
