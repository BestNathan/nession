use super::v1::*;
use crate::{Message, ProtocolMessage};

#[test]
fn an_agent_register_rides_in_the_envelope_and_comes_back_intact() {
    // The kernel's own tests pin the envelope; this pins the envelope *with a
    // contract payload in it*, which is the pair every real message is. A
    // rename on either side that the other's tests do not see fails here.
    let msg: ProtocolMessage<AgentRegisterPayload> = Message {
        msg_type: "server.agent.register".to_string(),
        id: "msg-99".to_string(),
        timestamp: 1700000000,
        payload: AgentRegisterPayload {
            agent_id: "a1".to_string(),
            hostname: "h1".to_string(),
            ip_address: "1.2.3.4".to_string(),
            port: 8080,
            auth_token: "tok".into(),
            agent_token: "agent-token".into(),
            metadata: AgentMetadata {
                tmux_version: "3.3".to_string(),
                os_version: "Linux".to_string(),
                nession_version: "0.1.0".to_string(),
                image_tag: "test".to_string(),
                architecture: String::new(),
                os: String::new(),
                variant: None,
            },
            display_name: None,
            connect_url: None,
            addresses: vec![],
            protocol_manifest: None,
            mcp_tool_manifest: None,
        },
    };

    let json = serde_json::to_string(&msg).unwrap();
    let decoded: ProtocolMessage<AgentRegisterPayload> = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.msg_type, "server.agent.register");
    assert_eq!(decoded.id, "msg-99");
    assert_eq!(decoded.payload.agent_id, "a1");
    assert_eq!(decoded.payload.metadata.tmux_version, "3.3");
}

#[test]
fn test_agent_address_update_payload_serde() {
    let payload = AgentAddressUpdatePayload {
        agent_id: "agent-1".to_string(),
        addresses: vec![AgentAddress {
            url: "ws://192.168.1.5:8080/ws".to_string(),
            label: Some("LAN (eth0)".to_string()),
            network_type: NetworkType::Lan,
            priority: 10,
            probe_url: None,
        }],
    };
    let json = serde_json::to_string(&payload).unwrap();
    let deserialized: AgentAddressUpdatePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.agent_id, "agent-1");
    assert_eq!(deserialized.addresses.len(), 1);
    assert_eq!(deserialized.addresses[0].url, "ws://192.168.1.5:8080/ws");
    assert_eq!(deserialized.addresses[0].network_type, NetworkType::Lan);
}

#[test]
fn test_network_type_as_str() {
    assert_eq!(NetworkType::Lan.as_str(), "lan");
    assert_eq!(NetworkType::Vpn.as_str(), "vpn");
    assert_eq!(NetworkType::Tunnel.as_str(), "tunnel");
    assert_eq!(NetworkType::Public.as_str(), "public");
    assert_eq!(NetworkType::Custom.as_str(), "custom");
}

#[test]
fn test_network_type_serde() {
    let t: NetworkType = serde_json::from_str("\"lan\"").unwrap();
    assert_eq!(t, NetworkType::Lan);
    let json = serde_json::to_string(&NetworkType::Tunnel).unwrap();
    assert_eq!(json, "\"tunnel\"");
}

#[test]
fn test_address_status_as_str() {
    assert_eq!(AddressStatus::Unknown.as_str(), "unknown");
    assert_eq!(AddressStatus::Reachable.as_str(), "reachable");
    assert_eq!(AddressStatus::Unreachable.as_str(), "unreachable");
}

#[test]
fn test_agent_register_payload_serde() {
    let payload = AgentRegisterPayload {
        agent_id: "agent-1".to_string(),
        hostname: "host".to_string(),
        ip_address: "127.0.0.1".to_string(),
        port: 8080,
        auth_token: "token".into(),
        agent_token: "agent-token".into(),
        metadata: AgentMetadata {
            tmux_version: "3.4".to_string(),
            os_version: "linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        display_name: Some("my-agent".to_string()),
        connect_url: None,
        addresses: vec![],
        protocol_manifest: None,
        mcp_tool_manifest: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let deserialized: AgentRegisterPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.agent_id, "agent-1");
    assert_eq!(deserialized.port, 8080);
    assert!(deserialized.connect_url.is_none());
}

#[test]
fn test_agent_register_payload_no_display_name() {
    // Old agents without display_name should deserialize to None (backward compat)
    let json = serde_json::json!({
        "agent_id": "agent-1",
        "hostname": "host",
        "ip_address": "127.0.0.1",
        "port": 8080,
        "auth_token": "token",
        "addresses": [],
        "metadata": {
            "tmux_version": "3.4",
            "os_version": "linux",
            "nession_version": "0.1.0"
        }
    });
    let payload: AgentRegisterPayload = serde_json::from_value(json).unwrap();
    assert_eq!(payload.agent_id, "agent-1");
    assert!(payload.display_name.is_none());
}

#[test]
fn test_agent_metadata_image_tag_default() {
    let json = r#"{"tmux_version":"3.3","os_version":"Linux","nession_version":"0.1.0"}"#;
    let meta: AgentMetadata = serde_json::from_str(json).unwrap();
    assert_eq!(meta.image_tag, "unknown"); // serde default
}

#[test]
fn test_agent_register_payload_serialization() {
    let payload = AgentRegisterPayload {
        agent_id: "agent-1".to_string(),
        hostname: "server1".to_string(),
        ip_address: "10.0.0.1".to_string(),
        port: 9090,
        auth_token: "secret".into(),
        agent_token: "agent-token".into(),
        metadata: AgentMetadata {
            tmux_version: "3.3a".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.3.2".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        display_name: None,
        connect_url: Some("wss://agent.example.com/ws".to_string()),
        addresses: vec![],
        protocol_manifest: None,
        mcp_tool_manifest: None,
    };

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentRegisterPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.agent_id, "agent-1");
    assert_eq!(decoded.hostname, "server1");
    assert_eq!(decoded.port, 9090);
    assert_eq!(decoded.connect_url.unwrap(), "wss://agent.example.com/ws");
}

#[test]
fn a_pre_678_agent_registers_exactly_as_it_always_did() {
    // #678 put the manifest in `agent.register` rather than a separate discovery
    // message, and the design's condition for that was that an old agent's
    // register still parses. This is that condition, as a test: the payload has
    // no `protocol_manifest` key at all.
    //
    // `protocol_version` is here on purpose, and it is the only place left that
    // sends it. It is what an agent released before Phase 6 wrote, and the
    // field is gone from the struct now that nothing reads it — so this doubles
    // as the evidence that removing it is read-compatible rather than a wire
    // break. Delete the line and the evidence goes with it.
    let from_an_old_agent = serde_json::json!({
        "agent_id": "legacy",
        "hostname": "old-box",
        "ip_address": "10.0.0.9",
        "port": 8080,
        "auth_token": "tok",
        "metadata": {
            "tmux_version": "3.3",
            "os_version": "Linux",
            "nession_version": "0.30.0",
            "image_tag": "test"
        },
        "protocol_version": "1.0",
    });

    let decoded: AgentRegisterPayload = serde_json::from_value(from_an_old_agent).unwrap();
    assert_eq!(decoded.agent_id, "legacy");
    assert!(
        decoded.protocol_manifest.is_none(),
        "an absent manifest means Legacy Peer — never 'supports everything'"
    );
}

#[test]
fn an_absent_manifest_is_omitted_from_the_wire_rather_than_null() {
    // `null` would read as "this agent has a manifest and it is empty", which is
    // a different claim from "this agent predates manifests". The server
    // resolves the two differently, so the wire must distinguish them.
    let payload = AgentRegisterPayload {
        agent_id: "a".to_string(),
        hostname: "h".to_string(),
        ip_address: "1.2.3.4".to_string(),
        port: 8080,
        auth_token: "t".into(),
        agent_token: "agent-token".into(),
        metadata: AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        display_name: None,
        connect_url: None,
        addresses: vec![],
        protocol_manifest: None,
        mcp_tool_manifest: None,
    };

    let json = serde_json::to_value(&payload).unwrap();
    assert!(json.get("protocol_manifest").is_none(), "got {json}");
}

#[test]
fn a_manifest_rides_along_in_the_register_payload() {
    // The composed manifest, as an agent would send it. One unit, one version —
    // and the version comes back as an integer, so a peer reading this in any
    // language sees the same thing.
    let manifest: crate::ProtocolManifest = serde_json::from_value(serde_json::json!({
        "provider": "agent-1",
        "protocols": { "git.status": { "versions": [1] } }
    }))
    .unwrap();

    let payload = AgentRegisterPayload {
        agent_id: "agent-1".to_string(),
        hostname: "h".to_string(),
        ip_address: "1.2.3.4".to_string(),
        port: 8080,
        auth_token: "t".into(),
        agent_token: "agent-token".into(),
        metadata: AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        display_name: None,
        connect_url: None,
        addresses: vec![],
        protocol_manifest: Some(manifest),
        mcp_tool_manifest: None,
    };

    let json = serde_json::to_value(&payload).unwrap();
    assert_eq!(
        json["protocol_manifest"]["protocols"]["git.status"]["versions"][0],
        1
    );

    let decoded: AgentRegisterPayload = serde_json::from_value(json).unwrap();
    let manifest = decoded
        .protocol_manifest
        .expect("the manifest survives the round trip");
    let id = crate::ProtocolId::new("git.status").unwrap();
    assert!(manifest.offers(&id), "and still names the unit it carried");
}

#[test]
fn test_agent_register_payload_with_addresses_roundtrip() {
    let payload = AgentRegisterPayload {
        agent_id: "agent-multi".to_string(),
        hostname: "node1".to_string(),
        ip_address: "192.168.1.5".to_string(),
        port: 8080,
        auth_token: "secret".into(),
        agent_token: "agent-token".into(),
        metadata: AgentMetadata {
            tmux_version: "3.3a".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.5.1".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        display_name: None,
        connect_url: None,
        addresses: vec![
            AgentAddress {
                url: "ws://192.168.1.5:8080/ws".to_string(),
                label: Some("LAN".to_string()),
                network_type: NetworkType::Lan,
                priority: 10,
                probe_url: None,
            },
            AgentAddress {
                url: "wss://agent.example.com/ws".to_string(),
                label: Some("Tunnel".to_string()),
                network_type: NetworkType::Tunnel,
                priority: 30,
                probe_url: None,
            },
        ],
        protocol_manifest: None,
        mcp_tool_manifest: None,
    };

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentRegisterPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.addresses.len(), 2);
    assert_eq!(
        decoded.addresses.first().unwrap().network_type,
        NetworkType::Lan
    );
    assert_eq!(
        decoded.addresses.get(1).unwrap().url,
        "wss://agent.example.com/ws"
    );
    // network_type serialises lowercase.
    assert!(json.contains("\"network_type\":\"lan\""));
}

#[test]
fn test_agent_register_payload_legacy_json_defaults_addresses() {
    // An old agent that predates the `addresses` field omits it entirely — and
    // still sends the `protocol_version` that predates Phase 6, which the
    // decoder ignores rather than refusing.
    let legacy = r#"{
        "agent_id": "old-agent",
        "hostname": "legacy",
        "ip_address": "10.0.0.9",
        "port": 8080,
        "auth_token": "tok",
        "metadata": {"tmux_version":"3.2","os_version":"Linux","nession_version":"0.4.0"},
        "protocol_version": "1.0"
    }"#;
    let decoded: AgentRegisterPayload = serde_json::from_str(legacy).unwrap();
    assert!(decoded.addresses.is_empty());
    assert!(decoded.connect_url.is_none());
    assert_eq!(decoded.ip_address, "10.0.0.9");
}

#[test]
fn test_agent_address_priority_defaults_to_zero_when_absent() {
    // `priority` has serde(default); absent → 0 (the "unset" sentinel that
    // finalize_addresses later replaces with the type default).
    let json = r#"{"url":"ws://h:9/ws","network_type":"custom"}"#;
    let decoded: AgentAddress = serde_json::from_str(json).unwrap();
    assert_eq!(decoded.priority, 0);
    assert!(decoded.label.is_none());
    assert_eq!(decoded.network_type, NetworkType::Custom);
}

#[test]
fn test_agent_register_payload_without_connect_url() {
    let payload = AgentRegisterPayload {
        agent_id: "agent-2".to_string(),
        hostname: "server2".to_string(),
        ip_address: "10.0.0.2".to_string(),
        port: 8080,
        auth_token: "".into(),
        agent_token: "agent-token".into(),
        metadata: AgentMetadata {
            tmux_version: "3.2".to_string(),
            os_version: "macOS".to_string(),
            nession_version: "0.2.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        display_name: None,
        connect_url: None,
        addresses: vec![],
        protocol_manifest: None,
        mcp_tool_manifest: None,
    };

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentRegisterPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.agent_id, "agent-2");
    assert!(decoded.connect_url.is_none());
    assert!(decoded.auth_token.is_empty());
}

#[test]
fn test_agent_register_response_payload_accepted() {
    let payload = AgentRegisterResponsePayload {
        status: "accepted".to_string(),
        message: "ok".to_string(),
        heartbeat_interval_secs: Some(15),
        code: None,
    };

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentRegisterResponsePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.status, "accepted");
    assert_eq!(decoded.heartbeat_interval_secs, Some(15));
}

#[test]
fn test_agent_register_response_payload_rejected() {
    let payload = AgentRegisterResponsePayload {
        status: "rejected".to_string(),
        message: "bad token".to_string(),
        heartbeat_interval_secs: None,
        code: None,
    };

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentRegisterResponsePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.status, "rejected");
    assert!(decoded.heartbeat_interval_secs.is_none());
}

#[test]
fn test_agent_heartbeat_payload_serialization() {
    let payload = AgentHeartbeatPayload {
        agent_id: "agent-1".to_string(),
        status: AgentStatus::Online,
        session_count: 5,
        active_sessions: 3,
        metadata: HeartbeatMetadata {
            uptime_seconds: 3600,
            load_average: [1.0, 2.0, 3.0],
            agent: None,
        },
    };

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentHeartbeatPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.agent_id, "agent-1");
    assert_eq!(decoded.session_count, 5);
    assert_eq!(decoded.active_sessions, 3);
    assert_eq!(decoded.metadata.load_average, [1.0, 2.0, 3.0]);
}

#[test]
fn test_agent_status_serialization() {
    let online: AgentStatus = serde_json::from_str("\"online\"").unwrap();
    assert!(matches!(online, AgentStatus::Online));
    let offline: AgentStatus = serde_json::from_str("\"offline\"").unwrap();
    assert!(matches!(offline, AgentStatus::Offline));
    let degraded: AgentStatus = serde_json::from_str("\"degraded\"").unwrap();
    assert!(matches!(degraded, AgentStatus::Degraded));

    assert_eq!(
        serde_json::to_string(&AgentStatus::Online).unwrap(),
        "\"online\""
    );
}

#[test]
fn test_agent_lifecycle_contracts_roundtrip() {
    let remove = AgentRemovePayload {
        agent_id: "agent-retired".to_string(),
        expected_revision: 11,
        expected_connectivity_generation: 3,
        idempotency_key: "rm-agent-retired-11".to_string(),
    };
    let json = serde_json::to_string(&remove).unwrap();
    let decoded: AgentRemovePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.agent_id, "agent-retired");
    assert_eq!(decoded.expected_revision, 11);
    assert_eq!(decoded.expected_connectivity_generation, 3);
    assert_eq!(decoded.idempotency_key, "rm-agent-retired-11");

    let blocked = AgentRemovePreviewReply::Preview(Box::new(AgentRemovePreviewResponse {
        agent_id: "agent-gpu".to_string(),
        display_name: Some("gpu-03".to_string()),
        hostname: "gpu-03.internal".to_string(),
        status: "offline".to_string(),
        registry_revision: 22,
        connectivity_generation: 6,
        permitted: false,
        blockers: vec![AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::Attention,
            code: "unresolved_attention".to_string(),
            ref_id: Some("att-1".to_string()),
            display_name: "Pending approval".to_string(),
            remediation: "Resolve pending attention request first.".to_string(),
            redacted: false,
        }],
        historical_records_preserved: true,
        scope_summary: "Server registry only".to_string(),
    }));
    let blocked_json = serde_json::to_string(&blocked).unwrap();
    let decoded_blocked: AgentRemovePreviewReply = serde_json::from_str(&blocked_json).unwrap();
    assert!(matches!(
        decoded_blocked,
        AgentRemovePreviewReply::Preview(_)
    ));

    let refused = AgentRemoveReply::Refused(AgentLifecycleError {
        success: false,
        code: AgentLifecycleErrorCode::StaleConnectivityGeneration,
        error: "Agent reconnected".to_string(),
        current_revision: Some(23),
        current_connectivity_generation: Some(7),
        blockers: None,
    });
    let refused_json = serde_json::to_string(&refused).unwrap();
    let decoded_refused: AgentRemoveReply = serde_json::from_str(&refused_json).unwrap();
    match decoded_refused {
        AgentRemoveReply::Refused(err) => {
            assert_eq!(
                err.code,
                AgentLifecycleErrorCode::StaleConnectivityGeneration
            );
            assert_eq!(err.current_connectivity_generation, Some(7));
        }
        other => panic!("expected refused reply, got {other:?}"),
    }
}

#[test]
fn a_registration_from_before_manifests_existed_still_decodes() {
    // The compatibility claim `#678` rests on, asserted against bytes rather
    // than against the type: the server refuses a manifest-less peer, and that
    // refusal is only a *decision* if the payload parses first. If this fixture
    // were rejected at `from_str`, the refusal would be a parse error wearing
    // a policy's clothes.
    use crate::contracts::fixtures::fixture;

    let payload: AgentRegisterPayload = fixture("register-legacy-no-manifest.json").decode();
    assert_eq!(payload.agent_id, "legacy-agent");
    assert!(
        payload.protocol_manifest.is_none(),
        "an absent manifest must decode as `None`, not fail"
    );
    // The other half of the same claim: the fields that predate `#678`
    // advertise the addresses the old agent really sent.
    assert_eq!(payload.addresses.len(), 1);
    assert_eq!(payload.metadata.nession_version, "0.34.1");
}

/// `#4618` SC-01/SC-06: `probe_url` is an additive optional field. A peer that
/// predates it omits the key entirely and decodes as `None`; a peer that sends
/// it round-trips. Absence preserves the old meaning, so mixed-version
/// clients/servers/agents stay compatible without a contract version bump.
#[test]
fn agent_address_probe_url_is_additive_and_optional() {
    let legacy_json = r#"{"url":"ws://192.168.1.5:8080/ws","network_type":"lan","priority":10}"#;
    let decoded: AgentAddress = serde_json::from_str(legacy_json).unwrap();
    assert!(
        decoded.probe_url.is_none(),
        "an absent probe_url decodes as None"
    );

    // None is skipped on the wire, so an old peer sees exactly the old bytes.
    let encoded = serde_json::to_string(&decoded).unwrap();
    assert!(
        !encoded.contains("probe_url"),
        "None must not emit the key: {encoded}"
    );

    let with_probe = AgentAddress {
        probe_url: Some("http://192.168.1.5:8080/probe".to_string()),
        ..decoded
    };
    let encoded = serde_json::to_string(&with_probe).unwrap();
    assert!(encoded.contains("\"probe_url\":\"http://192.168.1.5:8080/probe\""));
    let round_trip: AgentAddress = serde_json::from_str(&encoded).unwrap();
    assert_eq!(round_trip, with_probe);

    // The flattened ProbedAddress carries the same additive field at top level.
    let probed = ProbedAddress {
        address: with_probe,
        status: AddressStatus::Unknown,
        rtt_ms: None,
    };
    let encoded = serde_json::to_string(&probed).unwrap();
    assert!(encoded.contains("\"probe_url\":\"http://192.168.1.5:8080/probe\""));
    let legacy_probed_json =
        r#"{"url":"ws://h/ws","network_type":"lan","priority":10,"status":"unknown"}"#;
    let legacy_probed: ProbedAddress = serde_json::from_str(legacy_probed_json).unwrap();
    assert!(legacy_probed.address.probe_url.is_none());
}
