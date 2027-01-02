//! Which Rust types make up which contract.
//!
//! The one list this generator keeps by hand, and it is compile-checked: a
//! renamed type fails to build here by name. What it cannot catch on its own is
//! a contract *added* to a provider and not added here — so the catalog is
//! checked against the providers' own descriptors in
//! [`tests::every_advertised_contract_is_in_the_catalog`], which is the set a
//! runtime actually composes.

use ts_rs::TS;

/// One type a contract file carries.
///
/// `Clone` so a test can describe a catalog this build does not serve — the
/// only way to check two versions of one unit survive generation, since no
/// shipped contract has a second version yet. Every field is a string, a
/// function pointer or a `Vec`, so this is a derive and not a decision.
#[derive(Clone)]
pub struct Decl {
    /// The name the generated TypeScript uses — ts-rs's own identifier for the
    /// type, so a rename cannot leave this string behind.
    pub name: String,
    /// The declaration, including its `type X = ` wrapper.
    pub render: fn(&ts_rs::Config) -> String,
    /// Everything this type refers to, transitively. Used to prove the file is
    /// self-contained: a name that is referenced and not declared would be a
    /// TypeScript error at the consumer, and this says so at the source.
    pub deps: fn(&ts_rs::Config) -> Vec<ts_rs::Dependency>,
    /// This type as a JSON Schema.
    ///
    /// A second projection of the same contract, beside TypeScript rather than
    /// instead of it: `render` is for a consumer that imports the shape,
    /// this is for one that validates a message against it. Both are derived
    /// from the one Rust type, so neither can describe a contract the other
    /// does not.
    pub schema: fn(&mut schemars::SchemaGenerator) -> schemars::Schema,
}

/// One type, as a subschema of a shared generator.
///
/// It takes the generator rather than building a root of its own so that every
/// type in the catalog contributes to **one** `$defs`: two units referring to
/// the same shape must point at one definition, and separate roots would emit
/// that shape twice under whatever names each happened to choose.
fn schema_of<T: schemars::JsonSchema>(gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
    gen.subschema_for::<T>()
}

/// One Protocol Unit at one contract version.
///
/// ## What is *not* one
///
/// Two categories, and they are different from each other as well as from a
/// unit — `docs/architecture/protocol.md` § *What is not a Protocol Unit* holds
/// the rule in prose. Restated here because this is where someone arrives when
/// the schema says a unit has no `response`:
///
/// * A **notification** — a message a peer pushes on its own initiative, on a
///   wire of its own (`server.agents.changed`, `agent.terminal.output`). It has
///   a wire, a payload type and a sender, which is exactly why it is the one
///   thing that gets mistaken for a unit. The test is one question:
///
///   > **Does anything dispatch it?** A unit is something a dispatcher
///   > *answers*. A notification is one nobody asks for: no route table has an
///   > arm for it, and nothing can ask for it.
///
/// * A **control** message (`control.heartbeat`, `control.ping`,
///   `control.pong`) — the other one. It *is* dispatched by every runtime and
///   still is not a unit, because the manifest is a statement of what you can
///   ask a peer for: every peer may *send* a control message and every peer
///   must *handle* one, so an offer is not the right description of it. Naming
///   it a unit would also break the operation grammar, whose first segment
///   names the answerer — and control has no answerer.
///
/// `server.heartbeat.ack` is the historical example of getting this wrong: it
/// was neither, and it has been deleted rather than classified.
#[derive(Clone)]
pub struct Unit {
    /// The provider's directory name — `git`, `claude-code`.
    pub owner: &'static str,
    /// The canonical protocol id, `git.status`.
    pub id: &'static str,
    pub version: u32,
    /// The wire message types this contract travels as — **one**, since `#912`.
    ///
    /// This used to say that a unit could be served on two transports, and gave
    /// `server.session.create` and `agent.session.create` as one unit seen from
    /// two sides. That was the pre-`#912` model: the wire carried an
    /// `extension.*` namespace, id and wire were different spellings, and a
    /// lookup unioned them by id. `#912` made the wire *be* the id, and those
    /// two are now two units, not one. Every entry here holds exactly one
    /// string.
    ///
    /// Still a slice because the distinction is the model's, not this build's —
    /// `#678` has the unit as the semantic boundary and the wire as a
    /// projection of it. Collapsing it to `&'static str` is a separate change
    /// and would carry the generated `WIRES` with it.
    pub wires: &'static [&'static str],
    /// The declarations this unit's file carries, in emit order.
    pub decls: Vec<Decl>,
    /// The name the request alias takes, and the shape it aliases.
    ///
    /// Optional, though **always `Some` today**: every unit carries a request
    /// shape, and `every_unit_declares_a_request_shape` fails if one stops. It
    /// stays an `Option` because the half that is genuinely missing is the other
    /// one: a unit has no `response` when it is one-way
    /// (`server.agent.address-update` announces endpoints and nothing answers).
    ///
    /// The examples this comment used to give had gone stale in one direction
    /// and false in the other: it named `agent.terminal-resize` and
    /// `session.relay.begin` as events with "no request at all" (both have one
    /// now — every unit does), and it called the heartbeat's acknowledgement "a
    /// different unit's shape" when no such unit existed. Both were checkable
    /// claims nobody checked; the second is what sent someone hunting for a unit
    /// to add, and the answer is that the unit must *not* exist.
    ///
    /// Requiring the absent half would have meant inventing a type for it to
    /// satisfy the catalog, which is the opposite of what a catalog is for — and
    /// excluding those units would have put the "two lists that drift" problem
    /// back, which is the thing this file exists to avoid.
    pub request: Option<Alias>,
    /// The same for the response.
    pub response: Option<Alias>,
}

/// Deprecation metadata for a legacy Protocol Unit kept only for historical
/// backward compatibility (#5791).
///
/// Stored out-of-band in [`LEGACY_UNITS`] rather than as a required field on
/// [`Unit`] so adding or removing legacy annotations does not churn unrelated
/// catalog declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyUnitMetadata {
    pub id: &'static str,
    pub version: u32,
    pub superseded_by: &'static str,
    pub note: &'static str,
}

/// Protocol Units retained only for historical backward compatibility.
pub const LEGACY_UNITS: &[LegacyUnitMetadata] = &[
    LegacyUnitMetadata {
        id: "server.image.list",
        version: 1,
        superseded_by: "server.image.library.list",
        note: "Superseded by server.image.library.list (#5791); retained only for legacy backward compatibility and not used by current Web, CLI, or MCP.",
    },
    LegacyUnitMetadata {
        id: "server.image.get",
        version: 1,
        superseded_by: "server.image.library.get",
        note: "Superseded by server.image.library.get (#5791); retained only for legacy backward compatibility and not used by current Web, CLI, or MCP.",
    },
];

impl Unit {
    /// Legacy/superseded metadata for this unit version, when present.
    pub fn legacy(&self) -> Option<&'static LegacyUnitMetadata> {
        LEGACY_UNITS
            .iter()
            .find(|entry| entry.id == self.id && entry.version == self.version)
    }
}

/// One half of a unit's operation surface: the name its alias takes, and the
/// shape the alias stands for — as TypeScript, and as JSON Schema.
///
/// A named type rather than the trio written out twice. `Option<(&str, fn(…),
/// fn(…))>` is over clippy's `type_complexity` threshold, and the way out of
/// that is to name the thing rather than to silence the lint — the three parts
/// are one concept, and both fields were already saying so in their doc
/// comments.
///
/// The shape travels as two projections of one type rather than as a name,
/// because the alias name is not the type name: `SessionCreateCall` aliases
/// `SessionCreatePayload`, and nothing derives one from the other.
pub type Alias = (
    &'static str,
    fn(&ts_rs::Config) -> String,
    fn(&mut schemars::SchemaGenerator) -> schemars::Schema,
);

/// Describe one type for the catalog.
///
/// `name` comes from ts-rs rather than being written out here, so a type that
/// is renamed is reported by the compiler *and* the generated file follows
/// without an edit.
fn decl_of<T: TS + schemars::JsonSchema + 'static>(cfg: &ts_rs::Config) -> Decl {
    Decl {
        name: T::ident(cfg),
        render: T::decl,
        deps: T::dependencies,
        schema: schema_of::<T>,
    }
}

/// Every type the Sandbox context-capability units share (#3124).
///
/// The context snapshot, the Web-safe policy draft and the action results are
/// one family: the client context/preflight/Enter units and the Agent
/// request-only units all describe the same capability, so one list keeps the
/// generated files self-contained without hand-copying a dependency set five
/// times.
fn sandbox_capability_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::sandbox::v1 as sandbox;
    vec![
        decl_of::<sandbox::SandboxContextStatus>(cfg),
        decl_of::<sandbox::SandboxPaneScope>(cfg),
        decl_of::<sandbox::SandboxExecutionView>(cfg),
        decl_of::<sandbox::SandboxNativePane>(cfg),
        decl_of::<sandbox::SandboxPaneRef>(cfg),
        decl_of::<sandbox::SandboxCapabilityCatalog>(cfg),
        decl_of::<sandbox::SandboxCatalogStatus>(cfg),
        decl_of::<sandbox::SandboxFieldEntry>(cfg),
        decl_of::<sandbox::SandboxImplementationSupport>(cfg),
        decl_of::<sandbox::SandboxImplementationStatus>(cfg),
        decl_of::<sandbox::SandboxOptionSupport>(cfg),
        decl_of::<sandbox::SandboxUnsupportedReason>(cfg),
        decl_of::<sandbox::SandboxCurrentContext>(cfg),
        decl_of::<sandbox::SandboxPolicyDraft>(cfg),
        decl_of::<sandbox::SandboxImageRole>(cfg),
        decl_of::<sandbox::SandboxImageMode>(cfg),
        decl_of::<sandbox::SandboxImageSelection>(cfg),
        decl_of::<nession_protocol::contracts::image::v1::ImageCacheState>(cfg),
        decl_of::<nession_protocol::contracts::image::v1::ImageCacheStatus>(cfg),
        decl_of::<nession_protocol::contracts::image::v1::ImageCachePhase>(cfg),
        decl_of::<nession_protocol::contracts::image::v1::ImageCacheObservation>(cfg),
        decl_of::<sandbox::SandboxKvEntry>(cfg),
        decl_of::<sandbox::SandboxEnforcement>(cfg),
        decl_of::<sandbox::SandboxFilesystemPolicy>(cfg),
        decl_of::<sandbox::SandboxFilesystemRoot>(cfg),
        decl_of::<sandbox::SandboxMountSource>(cfg),
        decl_of::<sandbox::SandboxMount>(cfg),
        decl_of::<sandbox::SandboxFilesystemWorkspace>(cfg),
        decl_of::<sandbox::SandboxFilesystemAccess>(cfg),
        decl_of::<sandbox::SandboxNetworkPolicy>(cfg),
        decl_of::<sandbox::SandboxNetworkMode>(cfg),
        decl_of::<sandbox::SandboxEgressPolicy>(cfg),
        decl_of::<sandbox::SandboxPrivateNetwork>(cfg),
        decl_of::<sandbox::SandboxIngress>(cfg),
        decl_of::<sandbox::SandboxProcessPolicy>(cfg),
        decl_of::<sandbox::SandboxLinuxNamespaces>(cfg),
        decl_of::<sandbox::SandboxFieldError>(cfg),
        decl_of::<sandbox::SandboxPreflightResult>(cfg),
        decl_of::<sandbox::SandboxActionResult>(cfg),
        decl_of::<sandbox::SandboxActionErrorKind>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ManagedImageGrant>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ManagedImageObjectGrant>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ManagedImageRole>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSource>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSourceKind>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ImageDistributionAuthMode>(cfg),
    ]
}

/// Directory navigation's shared declarations (`agent.directory.list`).
///
/// `FileEntry` is the same host-directory identity the file browser uses;
/// declaring it here is what makes each generated unit file self-contained.
fn directory_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::directory::v1 as directory;
    vec![
        decl_of::<directory::DirectoryErrorKind>(cfg),
        decl_of::<directory::DirectoryRepository>(cfg),
        decl_of::<nession_protocol::contracts::file::v1::FileEntry>(cfg),
    ]
}

fn workspace_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::workspace::v1 as workspace;
    vec![
        decl_of::<workspace::AgentWorkspaceKind>(cfg),
        decl_of::<workspace::AgentWorkspaceStatus>(cfg),
        decl_of::<workspace::AgentWorkspaceDescriptor>(cfg),
    ]
}

fn session_event_core_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::session::v1 as session;
    vec![
        decl_of::<session::SessionEventType>(cfg),
        decl_of::<session::SessionLifecycleState>(cfg),
        decl_of::<session::SessionConnectivityState>(cfg),
        decl_of::<session::SessionExecutionState>(cfg),
        decl_of::<session::SessionAttentionReason>(cfg),
        decl_of::<session::SessionAttentionSeverity>(cfg),
        decl_of::<session::SessionAttentionStatus>(cfg),
        decl_of::<session::SessionEventSourceKind>(cfg),
        decl_of::<session::SessionEventProvenance>(cfg),
        decl_of::<session::SessionEventSource>(cfg),
        decl_of::<session::SessionEventDetail>(cfg),
        decl_of::<session::SessionEventErrorCode>(cfg),
    ]
}

fn unified_coding_agent_common_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::coding_agent as ca;
    vec![
        decl_of::<ca::CodingAgentSessionRef>(cfg),
        decl_of::<ca::CodingAgentHistoryScope>(cfg),
        decl_of::<ca::CodingAgentConversationRef>(cfg),
        decl_of::<ca::CodingAgentRuntimeRef>(cfg),
        decl_of::<ca::TurnRefProvenance>(cfg),
        decl_of::<ca::CodingAgentTurnRef>(cfg),
        decl_of::<ca::RuntimeLifecycleState>(cfg),
        decl_of::<ca::BindingConfidence>(cfg),
        decl_of::<ca::BindingSource>(cfg),
        decl_of::<ca::BindingState>(cfg),
        decl_of::<ca::ObservationFreshness>(cfg),
        decl_of::<ca::ControlMode>(cfg),
        decl_of::<ca::ControlTransport>(cfg),
        decl_of::<ca::WaitingReason>(cfg),
        decl_of::<ca::CodingAgentErrorCode>(cfg),
        decl_of::<ca::CodingAgentError>(cfg),
        decl_of::<ca::SafeValueKind>(cfg),
        decl_of::<ca::SafeParameterEntry>(cfg),
        decl_of::<ca::CodingAgentOperation>(cfg),
        decl_of::<ca::CapabilityAvailability>(cfg),
        decl_of::<ca::RuntimeReadiness>(cfg),
        decl_of::<ca::AuthorizationState>(cfg),
        decl_of::<ca::ProviderAffordance>(cfg),
        decl_of::<ca::CapabilityReasonCode>(cfg),
        decl_of::<ca::OperationCapability>(cfg),
    ]
}

fn unified_coding_agent_read_model_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::coding_agent as ca;
    let mut decls = unified_coding_agent_common_decls(cfg);
    decls.extend([
        decl_of::<ca::SourceCompleteness>(cfg),
        decl_of::<ca::ProjectionLimits>(cfg),
        decl_of::<ca::ConversationCoverage>(cfg),
        decl_of::<ca::ObservedBinding>(cfg),
        decl_of::<ca::ConversationSummaryV3>(cfg),
        decl_of::<ca::MessageRole>(cfg),
        decl_of::<ca::MessageActor>(cfg),
        decl_of::<ca::IdProvenance>(cfg),
        decl_of::<ca::PayloadAvailability>(cfg),
        decl_of::<ca::PayloadBounds>(cfg),
        decl_of::<ca::TextFormat>(cfg),
        decl_of::<ca::ToolCallOutcome>(cfg),
        decl_of::<ca::AttachmentKind>(cfg),
        decl_of::<ca::MessageBlockV3>(cfg),
        decl_of::<ca::MessageRecordV3>(cfg),
        decl_of::<ca::RetainedBoundary>(cfg),
        decl_of::<ca::ResetReason>(cfg),
        decl_of::<ca::ConversationSnapshotV3>(cfg),
    ]);
    decls
}

fn unified_coding_agent_event_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::coding_agent as ca;
    let mut decls = unified_coding_agent_read_model_decls(cfg);
    decls.extend([
        decl_of::<ca::PermissionOutcome>(cfg),
        decl_of::<ca::PermissionDecisionKind>(cfg),
        decl_of::<ca::PermissionChoice>(cfg),
        decl_of::<ca::PermissionRequest>(cfg),
        decl_of::<ca::CodingAgentEventPayload>(cfg),
        decl_of::<ca::CodingAgentEvent>(cfg),
        decl_of::<ca::EventSubscriptionScope>(cfg),
        decl_of::<ca::EventSubscriptionAction>(cfg),
    ]);
    decls
}

fn unified_coding_agent_command_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::coding_agent as ca;
    let mut decls = unified_coding_agent_event_decls(cfg);
    decls.extend([
        decl_of::<ca::CommandEnvelope>(cfg),
        decl_of::<ca::TransportAckStatus>(cfg),
        decl_of::<ca::NativeSubmitStatus>(cfg),
        decl_of::<ca::ExecutionOutcome>(cfg),
        decl_of::<ca::CommandReceipt>(cfg),
    ]);
    decls
}

fn coding_agent_unit<Request, Reply>(
    cfg: &ts_rs::Config,
    version: u32,
    wires: &'static [&'static str; 1],
    request: &'static str,
    response: &'static str,
    mut decls: Vec<Decl>,
) -> Unit
where
    Request: TS + schemars::JsonSchema + 'static,
    Reply: TS + schemars::JsonSchema + 'static,
{
    decls.extend([decl_of::<Request>(cfg), decl_of::<Reply>(cfg)]);
    let [wire] = *wires;
    Unit {
        owner: "coding-agent",
        id: wire,
        version,
        wires,
        decls,
        request: Some((request, Request::inline, schema_of::<Request>)),
        response: Some((response, Reply::inline, schema_of::<Reply>)),
    }
}

fn chrome_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_chrome::model::{
        ChromeActionReceipt, ChromeActionTarget, ChromeConnectionState, ChromeCoordinateTarget,
        ChromeDiagnostics, ChromeElementBounds, ChromeEvent, ChromeEventKind, ChromeInstanceView,
        ChromeLeaseHolderKind, ChromeLeaseView, ChromeLifecycleState, ChromeMode, ChromeOperation,
        ChromeOutcomeCode, ChromeOwnership, ChromePersistence, ChromeRemoteControlView,
        ChromeRemoteReadiness, ChromeRuntimeAvailability, ChromeScreenshotView,
        ChromeSelectedOption, ChromeSharedTab, ChromeSnapshotElement, ChromeSnapshotView,
        ChromeTabAccess, ChromeTabHandle, ChromeTabOwnership, ChromeTabView, ChromeTransport,
        ChromeViewFrame, ChromeViewStreamMode, ChromeViewportMetrics,
    };
    use nession_chrome::protocol::{
        auth_status, back, click, create, delete, disconnect, events, forward, lease_acquire,
        lease_release, list, navigate, press, reload, screenshot, scroll, select_option, snapshot,
        start, status, stop, tab_activate, tab_close, tab_open, tabs, type_text, view_frame,
        view_subscribe, view_unsubscribe,
    };

    macro_rules! unit {
        ($operation:ident, $request:ident, $reply:ident $(, $decl:ident)*) => {{
            use $operation::v1::{ $request, $reply };
            let wire = $operation::WIRE;
            Unit {
                owner: "chrome",
                id: wire,
                version: 1,
                wires: &[$operation::WIRE],
                decls: vec![decl_of::<$request>(cfg), decl_of::<$reply>(cfg), $(decl_of::<$decl>(cfg)),*],
                request: Some(("ChromeRequest", $request::inline, schema_of::<$request>)),
                response: Some(("ChromeResponse", $reply::inline, schema_of::<$reply>)),
            }
        }};
    }

    macro_rules! instance_unit {
        ($operation:ident, $request:ident, $reply:ident $(, $extra:ident)*) => {
            unit!($operation, $request, $reply, ChromeInstanceView, ChromeOutcomeCode,
                ChromeOwnership, ChromeMode, ChromeTransport, ChromePersistence, ChromeLifecycleState,
                ChromeConnectionState, ChromeOperation, ChromeDiagnostics, ChromeSharedTab,
                ChromeTabAccess, ChromeTabHandle, ChromeTabOwnership, ChromeRemoteControlView,
                ChromeRemoteReadiness $(, $extra)*)
        };
    }

    macro_rules! tab_unit {
        ($operation:ident, $request:ident, $reply:ident) => {
            unit!(
                $operation,
                $request,
                $reply,
                ChromeOutcomeCode,
                ChromeTabView,
                ChromeTabHandle,
                ChromeTabAccess,
                ChromeTabOwnership,
                ChromeLeaseView,
                ChromeLeaseHolderKind,
                ChromeViewportMetrics
            )
        };
    }

    macro_rules! action_unit {
        ($operation:ident, $request:ident, $reply:ident $(, $extra:ident)*) => {
            unit!(
                $operation,
                $request,
                $reply,
                ChromeOutcomeCode,
                ChromeActionReceipt,
                ChromeTabHandle
                $(, $extra)*
            )
        };
    }

    vec![
        instance_unit!(
            list,
            ChromeListRequestV1,
            ChromeListResponseV1,
            ChromeRuntimeAvailability
        ),
        instance_unit!(
            status,
            ChromeStatusRequestV1,
            ChromeStatusResponseV1,
            ChromeRuntimeAvailability
        ),
        instance_unit!(create, ChromeCreateRequestV1, ChromeCreateResponseV1),
        instance_unit!(start, ChromeStartRequestV1, ChromeStartResponseV1),
        instance_unit!(stop, ChromeStopRequestV1, ChromeStopResponseV1),
        instance_unit!(
            disconnect,
            ChromeDisconnectRequestV1,
            ChromeDisconnectResponseV1
        ),
        unit!(
            delete,
            ChromeDeleteRequestV1,
            ChromeDeleteResponseV1,
            ChromeOutcomeCode
        ),
        tab_unit!(tabs, ChromeTabsRequestV1, ChromeTabsResponseV1),
        tab_unit!(tab_open, ChromeTabOpenRequestV1, ChromeTabOpenResponseV1),
        unit!(
            tab_close,
            ChromeTabCloseRequestV1,
            ChromeTabCloseResponseV1,
            ChromeOutcomeCode
        ),
        tab_unit!(
            tab_activate,
            ChromeTabActivateRequestV1,
            ChromeTabActivateResponseV1
        ),
        action_unit!(navigate, ChromeNavigateRequestV1, ChromeNavigateResponseV1),
        action_unit!(reload, ChromeReloadRequestV1, ChromeReloadResponseV1),
        action_unit!(back, ChromeBackRequestV1, ChromeBackResponseV1),
        action_unit!(forward, ChromeForwardRequestV1, ChromeForwardResponseV1),
        unit!(
            snapshot,
            ChromeSnapshotRequestV1,
            ChromeSnapshotResponseV1,
            ChromeOutcomeCode,
            ChromeSnapshotView,
            ChromeSnapshotElement,
            ChromeElementBounds,
            ChromeViewportMetrics,
            ChromeTabHandle
        ),
        unit!(
            screenshot,
            ChromeScreenshotRequestV1,
            ChromeScreenshotResponseV1,
            ChromeOutcomeCode,
            ChromeScreenshotView,
            ChromeViewportMetrics,
            ChromeTabHandle
        ),
        action_unit!(
            click,
            ChromeClickRequestV1,
            ChromeClickResponseV1,
            ChromeActionTarget,
            ChromeCoordinateTarget
        ),
        action_unit!(
            type_text,
            ChromeTypeRequestV1,
            ChromeTypeResponseV1,
            ChromeActionTarget,
            ChromeCoordinateTarget
        ),
        action_unit!(press, ChromePressRequestV1, ChromePressResponseV1),
        action_unit!(scroll, ChromeScrollRequestV1, ChromeScrollResponseV1),
        action_unit!(
            select_option,
            ChromeSelectOptionRequestV1,
            ChromeSelectOptionResponseV1,
            ChromeSelectedOption,
            ChromeActionTarget,
            ChromeCoordinateTarget
        ),
        unit!(
            lease_acquire,
            ChromeLeaseAcquireRequestV1,
            ChromeLeaseAcquireResponseV1,
            ChromeOutcomeCode,
            ChromeLeaseView,
            ChromeLeaseHolderKind
        ),
        unit!(
            lease_release,
            ChromeLeaseReleaseRequestV1,
            ChromeLeaseReleaseResponseV1,
            ChromeOutcomeCode
        ),
        unit!(
            view_subscribe,
            ChromeViewSubscribeRequestV1,
            ChromeViewSubscribeResponseV1,
            ChromeOutcomeCode,
            ChromeViewStreamMode,
            ChromeViewportMetrics,
            ChromeViewFrame,
            ChromeTabHandle
        ),
        unit!(
            view_unsubscribe,
            ChromeViewUnsubscribeRequestV1,
            ChromeViewUnsubscribeResponseV1,
            ChromeOutcomeCode
        ),
        unit!(
            view_frame,
            ChromeViewFrameRequestV1,
            ChromeViewFrameResponseV1,
            ChromeOutcomeCode,
            ChromeViewFrame,
            ChromeViewStreamMode,
            ChromeViewportMetrics,
            ChromeTabHandle
        ),
        unit!(
            events,
            ChromeEventsRequestV1,
            ChromeEventsResponseV1,
            ChromeOutcomeCode,
            ChromeEvent,
            ChromeEventKind
        ),
        unit!(
            auth_status,
            ChromeAuthStatusRequestV1,
            ChromeAuthStatusResponseV1,
            ChromeOutcomeCode,
            ChromeRemoteControlView,
            ChromeRemoteReadiness
        ),
    ]
}

/// Every contract this workspace serves, and the types each one carries.
pub fn units(cfg: &ts_rs::Config) -> Vec<Unit> {
    let mut result = vec![
        coding_agent_unit::<nession_coding_agent::protocol::providers::v1::ProvidersRequestV1, nession_coding_agent::protocol::providers::v1::ProvidersResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::providers::v1::WIRE],
            "ProvidersRequest",
            "ProvidersResponse",
            vec![
                decl_of::<nession_coding_agent::protocol::providers::v1::ProviderDescriptor>(cfg),
                decl_of::<nession_coding_agent::protocol::providers::v1::ProviderCapability>(cfg),
                decl_of::<nession_coding_agent::protocol::providers::v1::Operation>(cfg),
                decl_of::<nession_coding_agent::protocol::providers::v1::CapabilityMode>(cfg),
                decl_of::<nession_coding_agent::protocol::providers::v1::Availability>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::providers::v2::ProvidersRequestV2, nession_coding_agent::protocol::providers::v2::ProvidersResponseV2>(
            cfg,
            2,
            &[nession_coding_agent::protocol::providers::v2::WIRE],
            "ProvidersRequest",
            "ProvidersResponse",
            vec![
                decl_of::<nession_coding_agent::protocol::providers::v2::ProviderEntry>(cfg),
                decl_of::<nession_coding_agent::ProviderReadiness>(cfg),
                decl_of::<nession_coding_agent::ProviderReadinessState>(cfg),
                decl_of::<nession_coding_agent::ProviderProbeCapabilities>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::status::v1::StatusRequestV1, nession_coding_agent::protocol::status::v1::StatusResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::status::v1::WIRE],
            "StatusRequest",
            "StatusResponse",
            vec![
                decl_of::<nession_coding_agent::protocol::status::v1::ProviderStatus>(cfg),
                decl_of::<nession_coding_agent::ProviderReadiness>(cfg),
                decl_of::<nession_coding_agent::ProviderReadinessState>(cfg),
                decl_of::<nession_coding_agent::ProviderProbeCapabilities>(cfg),
                decl_of::<nession_coding_agent::Discovery>(cfg),
                decl_of::<nession_coding_agent::RuntimeObservation>(cfg),
                decl_of::<nession_coding_agent::RuntimeRef>(cfg),
                decl_of::<nession_coding_agent::SessionRef>(cfg),
                decl_of::<nession_coding_agent::ProcessPresence>(cfg),
                decl_of::<nession_coding_agent::RuntimeActivity>(cfg),
                decl_of::<nession_coding_agent::Binding>(cfg),
                decl_of::<nession_coding_agent::ObservationSource>(cfg),
                decl_of::<nession_coding_agent::Freshness>(cfg),
                decl_of::<nession_coding_agent::RuntimeControlMode>(cfg),
                decl_of::<nession_coding_agent::RecoveryHint>(cfg),
                decl_of::<nession_coding_agent::RuntimeControlTransport>(cfg),
                decl_of::<nession_coding_agent::DeliveryGuarantee>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::enter::v1::EnterRequestV1, nession_coding_agent::protocol::enter::v1::EnterResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::enter::v1::WIRE],
            "EnterRequest",
            "EnterResponse",
            vec![
                decl_of::<nession_coding_agent::protocol::enter::v1::EnterAction>(cfg),
                decl_of::<nession_coding_agent::EnterOutcome>(cfg),
                decl_of::<nession_coding_agent::RuntimeRef>(cfg),
                decl_of::<nession_coding_agent::SessionRef>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
                decl_of::<nession_coding_agent::RuntimeControlTransport>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::submit::v1::SubmitRequestV1, nession_coding_agent::protocol::submit::v1::SubmitResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::submit::v1::WIRE],
            "SubmitRequest",
            "SubmitResponse",
            vec![
                decl_of::<nession_coding_agent::SubmitOutcome>(cfg),
                decl_of::<nession_coding_agent::Refusal>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::cancel::v1::CancelRequestV1, nession_coding_agent::protocol::cancel::v1::CancelResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::cancel::v1::WIRE],
            "CancelRequest",
            "CancelResponse",
            vec![
                decl_of::<nession_coding_agent::CancelOutcome>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::exit::v1::ExitRequestV1, nession_coding_agent::protocol::exit::v1::ExitResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::exit::v1::WIRE],
            "ExitRequest",
            "ExitResponse",
            vec![
                decl_of::<nession_coding_agent::ExitOutcome>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::conversations::v1::ConversationsRequestV1, nession_coding_agent::protocol::conversations::v1::ConversationsResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::conversations::v1::WIRE],
            "ConversationsRequest",
            "ConversationsResponse",
            vec![
                decl_of::<nession_coding_agent::HistoryPage>(cfg),
                decl_of::<nession_coding_agent::ConversationSummary>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
                decl_of::<nession_coding_agent::Activity>(cfg),
                decl_of::<nession_coding_agent::Completeness>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::conversations::v2::ConversationsRequestV2, nession_coding_agent::protocol::conversations::v2::ConversationsResponseV2>(
            cfg,
            2,
            &[nession_coding_agent::protocol::conversations::v2::WIRE],
            "ConversationsRequest",
            "ConversationsResponse",
            vec![
                decl_of::<nession_coding_agent::HistoryPage>(cfg),
                decl_of::<nession_coding_agent::ConversationSummary>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
                decl_of::<nession_coding_agent::Activity>(cfg),
                decl_of::<nession_coding_agent::Completeness>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::messages::v1::MessagesRequestV1, nession_coding_agent::protocol::messages::v1::MessagesResponseV1>(
            cfg,
            1,
            &[nession_coding_agent::protocol::messages::v1::WIRE],
            "MessagesRequest",
            "MessagesResponse",
            vec![
                decl_of::<nession_coding_agent::protocol::messages::v1::MessageTarget>(cfg),
                decl_of::<nession_coding_agent::RuntimeRef>(cfg),
                decl_of::<nession_coding_agent::SessionRef>(cfg),
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
                decl_of::<nession_coding_agent::MessagePage>(cfg),
                decl_of::<nession_coding_agent::ConversationSummary>(cfg),
                decl_of::<nession_coding_agent::Activity>(cfg),
                decl_of::<nession_coding_agent::Completeness>(cfg),
                decl_of::<nession_coding_agent::MessageRecord>(cfg),
                decl_of::<nession_coding_agent::MessageKind>(cfg),
                decl_of::<nession_coding_agent::MessageBlock>(cfg),
            ],
        ),
        coding_agent_unit::<nession_coding_agent::protocol::messages::v2::MessagesRequestV2, nession_coding_agent::protocol::messages::v2::MessagesResponseV2>(
            cfg,
            2,
            &[nession_coding_agent::protocol::messages::v2::WIRE],
            "MessagesRequest",
            "MessagesResponse",
            vec![
                decl_of::<nession_coding_agent::ConversationRef>(cfg),
                decl_of::<nession_coding_agent::HistoryScope>(cfg),
                decl_of::<nession_coding_agent::MessagePage>(cfg),
                decl_of::<nession_coding_agent::ConversationSummary>(cfg),
                decl_of::<nession_coding_agent::Activity>(cfg),
                decl_of::<nession_coding_agent::Completeness>(cfg),
                decl_of::<nession_coding_agent::MessageRecord>(cfg),
                decl_of::<nession_coding_agent::MessageKind>(cfg),
                decl_of::<nession_coding_agent::MessageBlock>(cfg),
            ],
        ),
        // ── Unified Coding Agent Protocol P0 contracts (#5710) ───────────
        coding_agent_unit::<nession_protocol::contracts::coding_agent::ProvidersRequestV3, nession_protocol::contracts::coding_agent::ProvidersResponseV3>(
            cfg,
            3,
            &[nession_protocol::contracts::coding_agent::WIRE_PROVIDERS],
            "ProvidersRequest",
            "ProvidersResponse",
            vec![decl_of::<nession_protocol::contracts::coding_agent::ProviderInfoV3>(cfg)],
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::StatusRequestV2, nession_protocol::contracts::coding_agent::StatusResponseV2>(
            cfg,
            2,
            &[nession_protocol::contracts::coding_agent::WIRE_STATUS],
            "StatusRequest",
            "StatusResponse",
            {
                let mut d = unified_coding_agent_common_decls(cfg);
                d.push(decl_of::<nession_protocol::contracts::coding_agent::RuntimeStatusEntryV2>(cfg));
                d
            },
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::ConversationsRequestV3, nession_protocol::contracts::coding_agent::ConversationsResponseV3>(
            cfg,
            3,
            &[nession_protocol::contracts::coding_agent::WIRE_CONVERSATIONS],
            "ConversationsRequest",
            "ConversationsResponse",
            unified_coding_agent_read_model_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::MessagesRequestV3, nession_protocol::contracts::coding_agent::MessagesResponseV3>(
            cfg,
            3,
            &[nession_protocol::contracts::coding_agent::WIRE_MESSAGES],
            "MessagesRequest",
            "MessagesResponse",
            {
                let mut d = unified_coding_agent_read_model_decls(cfg);
                d.push(decl_of::<nession_protocol::contracts::coding_agent::PageDirection>(cfg));
                d
            },
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::ChangesRequestV1, nession_protocol::contracts::coding_agent::ChangesResponseV1>(
            cfg,
            1,
            &[nession_protocol::contracts::coding_agent::WIRE_CHANGES],
            "ChangesRequest",
            "ChangesResponse",
            unified_coding_agent_event_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::PermissionsRequestV1, nession_protocol::contracts::coding_agent::PermissionsResponseV1>(
            cfg,
            1,
            &[nession_protocol::contracts::coding_agent::WIRE_PERMISSIONS],
            "PermissionsRequest",
            "PermissionsResponse",
            unified_coding_agent_event_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::EnterRequestV2, nession_protocol::contracts::coding_agent::EnterResponseV2>(
            cfg,
            2,
            &[nession_protocol::contracts::coding_agent::WIRE_ENTER],
            "EnterRequest",
            "EnterResponse",
            {
                let mut d = unified_coding_agent_command_decls(cfg);
                d.push(decl_of::<nession_protocol::contracts::coding_agent::EnterModeV2>(cfg));
                d
            },
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::SubmitRequestV2, nession_protocol::contracts::coding_agent::SubmitResponseV2>(
            cfg,
            2,
            &[nession_protocol::contracts::coding_agent::WIRE_SUBMIT],
            "SubmitRequest",
            "SubmitResponse",
            {
                let mut d = unified_coding_agent_command_decls(cfg);
                d.push(decl_of::<nession_protocol::contracts::coding_agent::SubmitContentBlock>(cfg));
                d
            },
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::CancelRequestV2, nession_protocol::contracts::coding_agent::CancelResponseV2>(
            cfg,
            2,
            &[nession_protocol::contracts::coding_agent::WIRE_CANCEL],
            "CancelRequest",
            "CancelResponse",
            unified_coding_agent_command_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::ExitRequestV2, nession_protocol::contracts::coding_agent::ExitResponseV2>(
            cfg,
            2,
            &[nession_protocol::contracts::coding_agent::WIRE_EXIT],
            "ExitRequest",
            "ExitResponse",
            unified_coding_agent_command_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::PermissionRespondRequestV1, nession_protocol::contracts::coding_agent::PermissionRespondResponseV1>(
            cfg,
            1,
            &[nession_protocol::contracts::coding_agent::WIRE_PERMISSION_RESPOND],
            "PermissionRespondRequest",
            "PermissionRespondResponse",
            unified_coding_agent_command_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::ReceiptLookupRequestV1, nession_protocol::contracts::coding_agent::ReceiptLookupResponseV1>(
            cfg,
            1,
            &[nession_protocol::contracts::coding_agent::WIRE_RECEIPT],
            "ReceiptLookupRequest",
            "ReceiptLookupResponse",
            unified_coding_agent_command_decls(cfg),
        ),
        coding_agent_unit::<nession_protocol::contracts::coding_agent::EventsSubscribeRequestV1, nession_protocol::contracts::coding_agent::EventsSubscribeResponseV1>(
            cfg,
            1,
            &[nession_protocol::contracts::coding_agent::WIRE_EVENTS_SUBSCRIBE],
            "EventsSubscribeRequest",
            "EventsSubscribeResponse",
            unified_coding_agent_event_decls(cfg),
        ),

        Unit {
            owner: "git",
            id: "git.status",
            version: 1,
            wires: &["git.status"],
            decls: vec![
                decl_of::<nession_git::protocol::status::v1::StatusRequestV1>(cfg),
                decl_of::<nession_git::protocol::status::v1::StatusOkV1>(cfg),
                decl_of::<nession_git::protocol::status::v1::RepoStatus>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangedFile>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangeKind>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "StatusRequest",
                nession_git::protocol::status::v1::StatusRequestV1::inline,
                schema_of::<nession_git::protocol::status::v1::StatusRequestV1>,
            )),
            response: Some((
                "StatusResponse",
                nession_git::protocol::status::v1::StatusResponseV1::inline,
                schema_of::<nession_git::protocol::status::v1::StatusResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.diff",
            version: 1,
            wires: &["git.diff"],
            decls: vec![
                decl_of::<nession_git::protocol::diff::v1::DiffRequestV1>(cfg),
                decl_of::<nession_git::protocol::diff::v1::DiffOkV1>(cfg),
                decl_of::<nession_git::protocol::diff::v1::FileDiff>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "DiffRequest",
                nession_git::protocol::diff::v1::DiffRequestV1::inline,
                schema_of::<nession_git::protocol::diff::v1::DiffRequestV1>,
            )),
            response: Some((
                "DiffResponse",
                nession_git::protocol::diff::v1::DiffResponseV1::inline,
                schema_of::<nession_git::protocol::diff::v1::DiffResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.preview",
            version: 1,
            wires: &["git.preview"],
            decls: vec![
                decl_of::<nession_git::protocol::preview::v1::PreviewRequestV1>(cfg),
                decl_of::<nession_git::protocol::preview::v1::PreviewOkV1>(cfg),
                decl_of::<nession_git::protocol::preview::v1::FilePreview>(cfg),
                decl_of::<nession_git::protocol::preview::v1::FilePreviewStateV1>(cfg),
                decl_of::<nession_git::protocol::preview::v1::PreviewExpectedV1>(cfg),
                decl_of::<nession_git::protocol::preview::v1::PreviewWantV1>(cfg),
                decl_of::<nession_git::protocol::preview::v1::MediaPayloadV1>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "PreviewRequest",
                nession_git::protocol::preview::v1::PreviewRequestV1::inline,
                schema_of::<nession_git::protocol::preview::v1::PreviewRequestV1>,
            )),
            response: Some((
                "PreviewResponse",
                nession_git::protocol::preview::v1::PreviewResponseV1::inline,
                schema_of::<nession_git::protocol::preview::v1::PreviewResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.root",
            version: 1,
            wires: &["git.root"],
            decls: vec![
                decl_of::<nession_git::protocol::root::v1::RootRequestV1>(cfg),
                decl_of::<nession_git::protocol::root::v1::RootOkV1>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "RootRequest",
                nession_git::protocol::root::v1::RootRequestV1::inline,
                schema_of::<nession_git::protocol::root::v1::RootRequestV1>,
            )),
            response: Some((
                "RootResponse",
                nession_git::protocol::root::v1::RootResponseV1::inline,
                schema_of::<nession_git::protocol::root::v1::RootResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.log",
            version: 1,
            wires: &["git.log"],
            decls: vec![
                decl_of::<nession_git::protocol::log::v1::LogRequestV1>(cfg),
                decl_of::<nession_git::protocol::log::v1::LogOkV1>(cfg),
                decl_of::<nession_git::protocol::log::v1::History>(cfg),
                decl_of::<nession_git::protocol::log::v1::Commit>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "LogRequest",
                nession_git::protocol::log::v1::LogRequestV1::inline,
                schema_of::<nession_git::protocol::log::v1::LogRequestV1>,
            )),
            response: Some((
                "LogResponse",
                nession_git::protocol::log::v1::LogResponseV1::inline,
                schema_of::<nession_git::protocol::log::v1::LogResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.commit",
            version: 1,
            wires: &["git.commit"],
            decls: vec![
                decl_of::<nession_git::protocol::commit::v1::CommitRequestV1>(cfg),
                decl_of::<nession_git::protocol::commit::v1::CommitOkV1>(cfg),
                decl_of::<nession_git::protocol::commit::v1::CommitDetail>(cfg),
                decl_of::<nession_git::protocol::commit::v1::ChangedFileEntry>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "CommitRequest",
                nession_git::protocol::commit::v1::CommitRequestV1::inline,
                schema_of::<nession_git::protocol::commit::v1::CommitRequestV1>,
            )),
            response: Some((
                "CommitResponse",
                nession_git::protocol::commit::v1::CommitResponseV1::inline,
                schema_of::<nession_git::protocol::commit::v1::CommitResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.branches",
            version: 1,
            wires: &["git.branches"],
            decls: vec![
                decl_of::<nession_git::protocol::branches::v1::BranchesRequestV1>(cfg),
                decl_of::<nession_git::protocol::branches::v1::BranchesOkV1>(cfg),
                decl_of::<nession_git::protocol::branches::v1::Branches>(cfg),
                decl_of::<nession_git::protocol::branches::v1::Branch>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "BranchesRequest",
                nession_git::protocol::branches::v1::BranchesRequestV1::inline,
                schema_of::<nession_git::protocol::branches::v1::BranchesRequestV1>,
            )),
            response: Some((
                "BranchesResponse",
                nession_git::protocol::branches::v1::BranchesResponseV1::inline,
                schema_of::<nession_git::protocol::branches::v1::BranchesResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.worktrees",
            version: 1,
            wires: &["git.worktrees"],
            decls: vec![
                decl_of::<nession_git::protocol::worktrees::v1::WorktreesRequestV1>(cfg),
                decl_of::<nession_git::protocol::worktrees::v1::WorktreesOkV1>(cfg),
                decl_of::<nession_git::protocol::worktrees::v1::Worktrees>(cfg),
                decl_of::<nession_git::protocol::worktrees::v1::Worktree>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "WorktreesRequest",
                nession_git::protocol::worktrees::v1::WorktreesRequestV1::inline,
                schema_of::<nession_git::protocol::worktrees::v1::WorktreesRequestV1>,
            )),
            response: Some((
                "WorktreesResponse",
                nession_git::protocol::worktrees::v1::WorktreesResponseV1::inline,
                schema_of::<nession_git::protocol::worktrees::v1::WorktreesResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.status",
            version: 2,
            wires: &["git.status"],
            decls: vec![
                decl_of::<nession_git::protocol::status::v2::StatusRequestV2>(cfg),
                decl_of::<nession_git::protocol::status::v2::StatusOkV2>(cfg),
                decl_of::<nession_git::protocol::status::v1::RepoStatus>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangedFile>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangeKind>(cfg),
                decl_of::<nession_git::protocol::GitSnapshotV1>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "StatusRequest",
                nession_git::protocol::status::v2::StatusRequestV2::inline,
                schema_of::<nession_git::protocol::status::v2::StatusRequestV2>,
            )),
            response: Some((
                "StatusResponse",
                nession_git::protocol::status::v2::StatusResponseV2::inline,
                schema_of::<nession_git::protocol::status::v2::StatusResponseV2>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.diff",
            version: 2,
            wires: &["git.diff"],
            decls: vec![
                decl_of::<nession_git::protocol::diff::v2::DiffRequestV2>(cfg),
                decl_of::<nession_git::protocol::diff::v2::DiffOkV2>(cfg),
                decl_of::<nession_git::protocol::diff::v2::DiffSourceV2>(cfg),
                decl_of::<nession_git::protocol::diff::v1::FileDiff>(cfg),
                decl_of::<nession_git::protocol::GitSnapshotV1>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "DiffRequest",
                nession_git::protocol::diff::v2::DiffRequestV2::inline,
                schema_of::<nession_git::protocol::diff::v2::DiffRequestV2>,
            )),
            response: Some((
                "DiffResponse",
                nession_git::protocol::diff::v2::DiffResponseV2::inline,
                schema_of::<nession_git::protocol::diff::v2::DiffResponseV2>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.diff",
            version: 3,
            wires: &["git.diff"],
            decls: vec![
                decl_of::<nession_git::protocol::diff::v3::DiffRequestV3>(cfg),
                decl_of::<nession_git::protocol::diff::v3::DiffOkV3>(cfg),
                decl_of::<nession_git::protocol::diff::v2::DiffSourceV2>(cfg),
                decl_of::<nession_git::protocol::diff::v1::FileDiff>(cfg),
                decl_of::<nession_git::protocol::GitSnapshotV1>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "DiffRequest",
                nession_git::protocol::diff::v3::DiffRequestV3::inline,
                schema_of::<nession_git::protocol::diff::v3::DiffRequestV3>,
            )),
            response: Some((
                "DiffResponse",
                nession_git::protocol::diff::v3::DiffResponseV3::inline,
                schema_of::<nession_git::protocol::diff::v3::DiffResponseV3>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.stage",
            version: 1,
            wires: &["git.stage"],
            decls: vec![
                decl_of::<nession_git::protocol::stage::v1::StageRequestV1>(cfg),
                decl_of::<nession_git::protocol::stage::v1::StageResponseV1>(cfg),
                decl_of::<nession_git::protocol::MutationStateOkV1>(cfg),
                decl_of::<nession_git::protocol::GitSnapshotV1>(cfg),
                decl_of::<nession_git::protocol::status::v1::RepoStatus>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangedFile>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangeKind>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "StageRequest",
                nession_git::protocol::stage::v1::StageRequestV1::inline,
                schema_of::<nession_git::protocol::stage::v1::StageRequestV1>,
            )),
            response: Some((
                "StageResponse",
                nession_git::protocol::stage::v1::StageResponseV1::inline,
                schema_of::<nession_git::protocol::stage::v1::StageResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.unstage",
            version: 1,
            wires: &["git.unstage"],
            decls: vec![
                decl_of::<nession_git::protocol::unstage::v1::UnstageRequestV1>(cfg),
                decl_of::<nession_git::protocol::unstage::v1::UnstageResponseV1>(cfg),
                decl_of::<nession_git::protocol::MutationStateOkV1>(cfg),
                decl_of::<nession_git::protocol::GitSnapshotV1>(cfg),
                decl_of::<nession_git::protocol::status::v1::RepoStatus>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangedFile>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangeKind>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "UnstageRequest",
                nession_git::protocol::unstage::v1::UnstageRequestV1::inline,
                schema_of::<nession_git::protocol::unstage::v1::UnstageRequestV1>,
            )),
            response: Some((
                "UnstageResponse",
                nession_git::protocol::unstage::v1::UnstageResponseV1::inline,
                schema_of::<nession_git::protocol::unstage::v1::UnstageResponseV1>,
            )),
        },
        Unit {
            owner: "git",
            id: "git.create-commit",
            version: 1,
            wires: &["git.create-commit"],
            decls: vec![
                decl_of::<nession_git::protocol::create_commit::v1::CreateCommitRequestV1>(cfg),
                decl_of::<nession_git::protocol::create_commit::v1::CreateCommitResponseV1>(cfg),
                decl_of::<nession_git::protocol::create_commit::v1::CreateCommitOkV1>(cfg),
                decl_of::<nession_git::protocol::create_commit::v1::CommitCreatedV1>(cfg),
                decl_of::<nession_git::protocol::MutationStateOkV1>(cfg),
                decl_of::<nession_git::protocol::GitSnapshotV1>(cfg),
                decl_of::<nession_git::protocol::status::v1::RepoStatus>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangedFile>(cfg),
                decl_of::<nession_git::protocol::status::v1::ChangeKind>(cfg),
                decl_of::<nession_git::protocol::SessionTargetV1>(cfg),
            ],
            request: Some((
                "CreateCommitRequest",
                nession_git::protocol::create_commit::v1::CreateCommitRequestV1::inline,
                schema_of::<nession_git::protocol::create_commit::v1::CreateCommitRequestV1>,
            )),
            response: Some((
                "CreateCommitResponse",
                nession_git::protocol::create_commit::v1::CreateCommitResponseV1::inline,
                schema_of::<nession_git::protocol::create_commit::v1::CreateCommitResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.list",
            version: 1,
            wires: &["claude-code.list"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::list::v1::ListRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::list::v1::ListResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::list::v1::ConfigCategory>(cfg),
                decl_of::<nession_claude_code::protocol::list::v1::ConfigFile>(cfg),
                // Declared by `claude-code.read` and used by both units, so it
                // appears in both files. Generated files duplicate rather than
                // import: a file that can be read on its own is worth more than
                // one saved declaration, and the copies cannot drift because
                // neither is written by hand.
                decl_of::<nession_claude_code::protocol::read::v1::Scope>(cfg),
            ],
            request: Some((
                "ListRequest",
                nession_claude_code::protocol::list::v1::ListRequestV1::inline,
                schema_of::<nession_claude_code::protocol::list::v1::ListRequestV1>,
            )),
            response: Some((
                "ListResponse",
                nession_claude_code::protocol::list::v1::ListResponseV1::inline,
                schema_of::<nession_claude_code::protocol::list::v1::ListResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.read",
            version: 1,
            wires: &["claude-code.read"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::read::v1::ReadRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::read::v1::ReadResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::read::v1::ReadOkV1>(cfg),
                decl_of::<nession_claude_code::protocol::read::v1::ReadFailureV1>(cfg),
                decl_of::<nession_claude_code::protocol::read::v1::Scope>(cfg),
            ],
            request: Some((
                "ReadRequest",
                nession_claude_code::protocol::read::v1::ReadRequestV1::inline,
                schema_of::<nession_claude_code::protocol::read::v1::ReadRequestV1>,
            )),
            response: Some((
                "ReadResponse",
                nession_claude_code::protocol::read::v1::ReadResponseV1::inline,
                schema_of::<nession_claude_code::protocol::read::v1::ReadResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.memory",
            version: 1,
            wires: &["claude-code.memory"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::memory::v1::MemoryRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::memory::v1::MemoryResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::memory::v1::MemoryStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::memory::v1::MemoryRepositoryKindV1>(cfg),
                decl_of::<nession_claude_code::protocol::memory::v1::MemoryFileV1>(cfg),
            ],
            request: Some((
                "MemoryRequest",
                nession_claude_code::protocol::memory::v1::MemoryRequestV1::inline,
                schema_of::<nession_claude_code::protocol::memory::v1::MemoryRequestV1>,
            )),
            response: Some((
                "MemoryResponse",
                nession_claude_code::protocol::memory::v1::MemoryResponseV1::inline,
                schema_of::<nession_claude_code::protocol::memory::v1::MemoryResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.memory-read",
            version: 1,
            wires: &["claude-code.memory-read"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::memory_read::v1::MemoryReadRequestV1>(cfg),
                // Owned by `claude-code.read` and reused here as both halves of
                // the response — the Scope precedent across list/read: generated
                // files duplicate rather than import.
                decl_of::<nession_claude_code::protocol::read::v1::ReadResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::read::v1::ReadOkV1>(cfg),
                decl_of::<nession_claude_code::protocol::read::v1::ReadFailureV1>(cfg),
            ],
            request: Some((
                "MemoryReadRequest",
                nession_claude_code::protocol::memory_read::v1::MemoryReadRequestV1::inline,
                schema_of::<nession_claude_code::protocol::memory_read::v1::MemoryReadRequestV1>,
            )),
            response: Some((
                "MemoryReadResponse",
                nession_claude_code::protocol::read::v1::ReadResponseV1::inline,
                schema_of::<nession_claude_code::protocol::read::v1::ReadResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.conversations",
            version: 1,
            wires: &["claude-code.conversations"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationsRequestV1>(
                    cfg,
                ),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationsResponseV1>(
                    cfg,
                ),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationsStateV1>(
                    cfg,
                ),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationItemV1>(
                    cfg,
                ),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationBindingV1>(
                    cfg,
                ),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationActivityV1>(
                    cfg,
                ),
            ],
            request: Some((
                "ConversationsRequest",
                nession_claude_code::protocol::conversations::v1::ConversationsRequestV1::inline,
                schema_of::<nession_claude_code::protocol::conversations::v1::ConversationsRequestV1>,
            )),
            response: Some((
                "ConversationsResponse",
                nession_claude_code::protocol::conversations::v1::ConversationsResponseV1::inline,
                schema_of::<nession_claude_code::protocol::conversations::v1::ConversationsResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.transcripts",
            version: 1,
            wires: &["claude-code.transcripts"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptsRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptsResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptsStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptItemV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptBindingV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptKindV1>(cfg),
                // Owned by `claude-code.conversations` and reused here as the
                // binding's `activity`, so it appears in both files — the Scope
                // precedent across list/read: generated files duplicate rather
                // than import.
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationActivityV1>(
                    cfg,
                ),
            ],
            request: Some((
                "TranscriptsRequest",
                nession_claude_code::protocol::transcripts::v1::TranscriptsRequestV1::inline,
                schema_of::<nession_claude_code::protocol::transcripts::v1::TranscriptsRequestV1>,
            )),
            response: Some((
                "TranscriptsResponse",
                nession_claude_code::protocol::transcripts::v1::TranscriptsResponseV1::inline,
                schema_of::<nession_claude_code::protocol::transcripts::v1::TranscriptsResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.transcript-items",
            version: 1,
            wires: &["claude-code.transcript-items"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptItemsRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptItemsResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptItemsStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptEntryV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_items::v1::MessageSourceV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_items::v1::EventCategoryV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptParseStatsV1>(cfg),
                // Owned elsewhere and reused here — the `Scope` precedent across
                // list/read: generated files duplicate rather than import.
                decl_of::<nession_claude_code::protocol::messages::v1::ToolActivityV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::ToolStatusV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::MessageContentV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::PayloadV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::PayloadKindV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptItemV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptKindV1>(cfg),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationActivityV1>(cfg),
            ],
            request: Some((
                "TranscriptItemsRequest",
                nession_claude_code::protocol::transcript_items::v1::TranscriptItemsRequestV1::inline,
                schema_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptItemsRequestV1>,
            )),
            response: Some((
                "TranscriptItemsResponse",
                nession_claude_code::protocol::transcript_items::v1::TranscriptItemsResponseV1::inline,
                schema_of::<nession_claude_code::protocol::transcript_items::v1::TranscriptItemsResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.transcript-records",
            version: 1,
            wires: &["claude-code.transcript-records"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_records::v1::TranscriptRecordV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptItemV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcripts::v1::TranscriptKindV1>(cfg),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationActivityV1>(cfg),
            ],
            request: Some((
                "TranscriptRecordsRequest",
                nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsRequestV1::inline,
                schema_of::<nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsRequestV1>,
            )),
            response: Some((
                "TranscriptRecordsResponse",
                nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsResponseV1::inline,
                schema_of::<nession_claude_code::protocol::transcript_records::v1::TranscriptRecordsResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.transcript-record",
            version: 1,
            wires: &["claude-code.transcript-record"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::transcript_record::v1::TranscriptRecordRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_record::v1::TranscriptRecordResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::transcript_record::v1::TranscriptRecordStateV1>(cfg),
            ],
            request: Some((
                "TranscriptRecordRequest",
                nession_claude_code::protocol::transcript_record::v1::TranscriptRecordRequestV1::inline,
                schema_of::<nession_claude_code::protocol::transcript_record::v1::TranscriptRecordRequestV1>,
            )),
            response: Some((
                "TranscriptRecordResponse",
                nession_claude_code::protocol::transcript_record::v1::TranscriptRecordResponseV1::inline,
                schema_of::<nession_claude_code::protocol::transcript_record::v1::TranscriptRecordResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.messages",
            version: 1,
            wires: &["claude-code.messages"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::messages::v1::MessagesRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::MessagesResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::MessagesStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::MessageItemV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::MessageContentV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::MessageRoleV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::ToolActivityV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::ToolStatusV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::PayloadV1>(cfg),
                decl_of::<nession_claude_code::protocol::messages::v1::PayloadKindV1>(cfg),
                // Owned by `claude-code.conversations` and reused here as the
                // page's `conversation`/`activity`, so they appear in both
                // files — the Scope precedent across list/read: generated
                // files duplicate rather than import.
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationItemV1>(
                    cfg,
                ),
                decl_of::<nession_claude_code::protocol::conversations::v1::ConversationActivityV1>(
                    cfg,
                ),
            ],
            request: Some((
                "MessagesRequest",
                nession_claude_code::protocol::messages::v1::MessagesRequestV1::inline,
                schema_of::<nession_claude_code::protocol::messages::v1::MessagesRequestV1>,
            )),
            response: Some((
                "MessagesResponse",
                nession_claude_code::protocol::messages::v1::MessagesResponseV1::inline,
                schema_of::<nession_claude_code::protocol::messages::v1::MessagesResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.mcp-servers",
            version: 1,
            wires: &["claude-code.mcp-servers"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpServersRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpServersResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpInventoryStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpSessionContextV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpSourceStatusV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpSourceStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpServerEntryV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpScopeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpTransportV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpApprovalV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpLoadStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpHostInfoV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpHostEndpointV1>(cfg),
            ],
            request: Some((
                "McpServersRequest",
                nession_claude_code::protocol::mcp_servers::v1::McpServersRequestV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_servers::v1::McpServersRequestV1>,
            )),
            response: Some((
                "McpServersResponse",
                nession_claude_code::protocol::mcp_servers::v1::McpServersResponseV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_servers::v1::McpServersResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.mcp-server",
            version: 1,
            wires: &["claude-code.mcp-server"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpServerRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpServerResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpServerStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpProbeResultV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpProbeStatusV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpProbeSourceV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpToolV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpResourceV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_server::v1::McpPromptV1>(cfg),
                // The entry shape is the inventory's. Generated files duplicate
                // rather than import; the types are one contract owner.
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpServerEntryV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpScopeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpTransportV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpApprovalV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpLoadStateV1>(cfg),
            ],
            request: Some((
                "McpServerRequest",
                nession_claude_code::protocol::mcp_server::v1::McpServerRequestV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_server::v1::McpServerRequestV1>,
            )),
            response: Some((
                "McpServerResponse",
                nession_claude_code::protocol::mcp_server::v1::McpServerResponseV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_server::v1::McpServerResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.mcp-mutate",
            version: 1,
            wires: &["claude-code.mcp-mutate"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpMutateRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpMutateResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpMutationStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpWriteScopeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpMutationV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpKeyValueV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpDefinitionV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpServerEntryV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpScopeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpTransportV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpApprovalV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpLoadStateV1>(cfg),
            ],
            request: Some((
                "McpMutateRequest",
                nession_claude_code::protocol::mcp_mutate::v1::McpMutateRequestV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_mutate::v1::McpMutateRequestV1>,
            )),
            response: Some((
                "McpMutateResponse",
                nession_claude_code::protocol::mcp_mutate::v1::McpMutateResponseV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_mutate::v1::McpMutateResponseV1>,
            )),
        },
        Unit {
            owner: "claude-code",
            id: "claude-code.mcp-connect",
            version: 1,
            wires: &["claude-code.mcp-connect"],
            decls: vec![
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpConnectRequestV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpConnectResponseV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpConnectStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpConnectPreflightV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpPrerequisiteV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpPrerequisiteStateV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpHostingModeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_connect::v1::McpServerEndpointInputV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_mutate::v1::McpWriteScopeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpServerEntryV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpScopeV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpTransportV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpApprovalV1>(cfg),
                decl_of::<nession_claude_code::protocol::mcp_servers::v1::McpLoadStateV1>(cfg),
            ],
            request: Some((
                "McpConnectRequest",
                nession_claude_code::protocol::mcp_connect::v1::McpConnectRequestV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_connect::v1::McpConnectRequestV1>,
            )),
            response: Some((
                "McpConnectResponse",
                nession_claude_code::protocol::mcp_connect::v1::McpConnectResponseV1::inline,
                schema_of::<nession_claude_code::protocol::mcp_connect::v1::McpConnectResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.status",
            version: 1,
            wires: &["agy.status"],
            decls: vec![
                decl_of::<nession_agy::protocol::status::v1::AgyStatusRequestV1>(cfg),
                decl_of::<nession_agy::protocol::status::v1::AgyStatusResponseV1>(cfg),
                decl_of::<nession_agy::protocol::status::v1::AgyStatusStateV1>(cfg),
                decl_of::<nession_agy::process::AgyRuntimeSummary>(cfg),
                decl_of::<nession_agy::process::AgyActivityState>(cfg),
                decl_of::<nession_agy::compat::CompatibilityReport>(cfg),
                decl_of::<nession_agy::compat::AvailabilityState>(cfg),
                decl_of::<nession_agy::compat::EnvProvenance>(cfg),
                decl_of::<nession_agy::compat::ProbedCapabilities>(cfg),
                decl_of::<nession_agy::binding::AgyBindingState>(cfg),
                decl_of::<nession_agy::binding::VerifiedAgyBinding>(cfg),
            ],
            request: Some((
                "AgyStatusRequest",
                nession_agy::protocol::status::v1::AgyStatusRequestV1::inline,
                schema_of::<nession_agy::protocol::status::v1::AgyStatusRequestV1>,
            )),
            response: Some((
                "AgyStatusResponse",
                nession_agy::protocol::status::v1::AgyStatusResponseV1::inline,
                schema_of::<nession_agy::protocol::status::v1::AgyStatusResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.accounts",
            version: 1,
            wires: &["agy.accounts"],
            decls: vec![
                decl_of::<nession_agy::protocol::accounts::v1::AgyAccountsRequestV1>(cfg),
                decl_of::<nession_agy::protocol::accounts::v1::AgyAccountsResponseV1>(cfg),
                decl_of::<nession_agy::protocol::accounts::v1::AgyAccountsStateV1>(cfg),
                decl_of::<nession_agy::protocol::accounts::v1::AgyAccountsActionV1>(cfg),
                decl_of::<nession_agy::accounts::AgyAccountSummary>(cfg),
                decl_of::<nession_agy::accounts::AccountAuthKind>(cfg),
                decl_of::<nession_agy::accounts::AccountState>(cfg),
                decl_of::<nession_agy::account_manager::AccountInventoryState>(cfg),
                decl_of::<nession_agy::account_manager::CredentialObservation>(cfg),
                decl_of::<nession_agy::account_manager::VerifiedAuthState>(cfg),
                decl_of::<nession_agy::account_manager::AccountProvenanceCategory>(cfg),
                decl_of::<nession_agy::account_manager::AcpSelectionSupport>(cfg),
            ],
            request: Some((
                "AgyAccountsRequest",
                nession_agy::protocol::accounts::v1::AgyAccountsRequestV1::inline,
                schema_of::<nession_agy::protocol::accounts::v1::AgyAccountsRequestV1>,
            )),
            response: Some((
                "AgyAccountsResponse",
                nession_agy::protocol::accounts::v1::AgyAccountsResponseV1::inline,
                schema_of::<nession_agy::protocol::accounts::v1::AgyAccountsResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.conversations",
            version: 1,
            wires: &["agy.conversations"],
            decls: vec![
                decl_of::<nession_agy::protocol::conversations::v1::AgyConversationsRequestV1>(cfg),
                decl_of::<nession_agy::protocol::conversations::v1::AgyConversationsResponseV1>(cfg),
                decl_of::<nession_agy::protocol::conversations::v1::AgyConversationsStateV1>(cfg),
                decl_of::<nession_agy::conversations::AgyConversationSummary>(cfg),
                decl_of::<nession_agy::conversations::ConversationIndexSource>(cfg),
                decl_of::<nession_agy::conversations::IndexCompleteness>(cfg),
                decl_of::<nession_agy::binding::AgyBindingState>(cfg),
                decl_of::<nession_agy::binding::VerifiedAgyBinding>(cfg),
            ],
            request: Some((
                "AgyConversationsRequest",
                nession_agy::protocol::conversations::v1::AgyConversationsRequestV1::inline,
                schema_of::<nession_agy::protocol::conversations::v1::AgyConversationsRequestV1>,
            )),
            response: Some((
                "AgyConversationsResponse",
                nession_agy::protocol::conversations::v1::AgyConversationsResponseV1::inline,
                schema_of::<nession_agy::protocol::conversations::v1::AgyConversationsResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.messages",
            version: 1,
            wires: &["agy.messages"],
            decls: vec![
                decl_of::<nession_agy::protocol::messages::v1::AgyMessagesRequestV1>(cfg),
                decl_of::<nession_agy::protocol::messages::v1::AgyMessagesResponseV1>(cfg),
                decl_of::<nession_agy::protocol::messages::v1::AgyMessagesStateV1>(cfg),
                decl_of::<nession_agy::projection::AgyConversationMessage>(cfg),
                decl_of::<nession_agy::transcript::AgyTranscriptMeta>(cfg),
                decl_of::<nession_agy::transcript::AgyTranscriptKind>(cfg),
                decl_of::<nession_agy::transcript::AgyCompleteness>(cfg),
            ],
            request: Some((
                "AgyMessagesRequest",
                nession_agy::protocol::messages::v1::AgyMessagesRequestV1::inline,
                schema_of::<nession_agy::protocol::messages::v1::AgyMessagesRequestV1>,
            )),
            response: Some((
                "AgyMessagesResponse",
                nession_agy::protocol::messages::v1::AgyMessagesResponseV1::inline,
                schema_of::<nession_agy::protocol::messages::v1::AgyMessagesResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.transcripts",
            version: 1,
            wires: &["agy.transcripts"],
            decls: vec![
                decl_of::<nession_agy::protocol::transcripts::v1::AgyTranscriptsRequestV1>(cfg),
                decl_of::<nession_agy::protocol::transcripts::v1::AgyTranscriptsResponseV1>(cfg),
                decl_of::<nession_agy::protocol::transcripts::v1::AgyTranscriptsStateV1>(cfg),
                decl_of::<nession_agy::transcript::AgyTranscriptMeta>(cfg),
                decl_of::<nession_agy::transcript::AgyTranscriptKind>(cfg),
                decl_of::<nession_agy::transcript::AgyCompleteness>(cfg),
            ],
            request: Some((
                "AgyTranscriptsRequest",
                nession_agy::protocol::transcripts::v1::AgyTranscriptsRequestV1::inline,
                schema_of::<nession_agy::protocol::transcripts::v1::AgyTranscriptsRequestV1>,
            )),
            response: Some((
                "AgyTranscriptsResponse",
                nession_agy::protocol::transcripts::v1::AgyTranscriptsResponseV1::inline,
                schema_of::<nession_agy::protocol::transcripts::v1::AgyTranscriptsResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.transcript-records",
            version: 1,
            wires: &["agy.transcript-records"],
            decls: vec![
                decl_of::<nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsRequestV1>(cfg),
                decl_of::<nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsResponseV1>(cfg),
                decl_of::<nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsStateV1>(cfg),
                decl_of::<nession_agy::transcript::AgyRawTranscriptRecord>(cfg),
                decl_of::<nession_agy::transcript::AgyTranscriptMeta>(cfg),
                decl_of::<nession_agy::transcript::AgyTranscriptKind>(cfg),
                decl_of::<nession_agy::transcript::AgyCompleteness>(cfg),
            ],
            request: Some((
                "AgyTranscriptRecordsRequest",
                nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsRequestV1::inline,
                schema_of::<nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsRequestV1>,
            )),
            response: Some((
                "AgyTranscriptRecordsResponse",
                nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsResponseV1::inline,
                schema_of::<nession_agy::protocol::transcript_records::v1::AgyTranscriptRecordsResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.transcript-record",
            version: 1,
            wires: &["agy.transcript-record"],
            decls: vec![
                decl_of::<nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordRequestV1>(cfg),
                decl_of::<nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordResponseV1>(cfg),
                decl_of::<nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordStateV1>(cfg),
            ],
            request: Some((
                "AgyTranscriptRecordRequest",
                nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordRequestV1::inline,
                schema_of::<nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordRequestV1>,
            )),
            response: Some((
                "AgyTranscriptRecordResponse",
                nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordResponseV1::inline,
                schema_of::<nession_agy::protocol::transcript_record::v1::AgyTranscriptRecordResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.artifacts",
            version: 1,
            wires: &["agy.artifacts"],
            decls: vec![
                decl_of::<nession_agy::protocol::artifacts::v1::AgyArtifactsRequestV1>(cfg),
                decl_of::<nession_agy::protocol::artifacts::v1::AgyArtifactsResponseV1>(cfg),
                decl_of::<nession_agy::protocol::artifacts::v1::AgyArtifactsStateV1>(cfg),
                decl_of::<nession_agy::artifacts::AgyArtifactItem>(cfg),
            ],
            request: Some((
                "AgyArtifactsRequest",
                nession_agy::protocol::artifacts::v1::AgyArtifactsRequestV1::inline,
                schema_of::<nession_agy::protocol::artifacts::v1::AgyArtifactsRequestV1>,
            )),
            response: Some((
                "AgyArtifactsResponse",
                nession_agy::protocol::artifacts::v1::AgyArtifactsResponseV1::inline,
                schema_of::<nession_agy::protocol::artifacts::v1::AgyArtifactsResponseV1>,
            )),
        },
        Unit {
            owner: "agy",
            id: "agy.artifact-read",
            version: 1,
            wires: &["agy.artifact-read"],
            decls: vec![
                decl_of::<nession_agy::protocol::artifact_read::v1::AgyArtifactReadRequestV1>(cfg),
                decl_of::<nession_agy::protocol::artifact_read::v1::AgyArtifactReadResponseV1>(cfg),
                decl_of::<nession_agy::protocol::artifact_read::v1::AgyArtifactReadStateV1>(cfg),
            ],
            request: Some((
                "AgyArtifactReadRequest",
                nession_agy::protocol::artifact_read::v1::AgyArtifactReadRequestV1::inline,
                schema_of::<nession_agy::protocol::artifact_read::v1::AgyArtifactReadRequestV1>,
            )),
            response: Some((
                "AgyArtifactReadResponse",
                nession_agy::protocol::artifact_read::v1::AgyArtifactReadResponseV1::inline,
                schema_of::<nession_agy::protocol::artifact_read::v1::AgyArtifactReadResponseV1>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.register",
            version: 1,
wires: &["server.agent.register"],
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentRegisterPayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRegisterResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentMetadata>(cfg),
                decl_of::<nession_protocol::ProtocolManifest>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolManifest>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolRouting>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillAnnouncement>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::NetworkType>(cfg),
                decl_of::<nession_protocol::ContractSupport>(cfg),
                decl_of::<nession_protocol::DeprecationNotice>(cfg),
                decl_of::<nession_protocol::ProtocolId>(cfg),
                decl_of::<nession_protocol::ContractVersion>(cfg),
            ],
            request: Some((
                "AgentRegisterCall",
                nession_protocol::contracts::agent::v1::AgentRegisterPayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRegisterPayload>,
            )),
            response: Some((
                "AgentRegisterReply",
                nession_protocol::contracts::agent::v1::AgentRegisterResponsePayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRegisterResponsePayload>,
            )),
        },
        // `server.agent.heartbeat` used to be here, as a one-way unit with
        // `response: None` and a comment explaining that its acknowledgement
        // travelled on a wire of its own. Both halves of that are gone, and
        // they went together: the heartbeat is `control.heartbeat` — a control
        // wire, which is not a unit — and the acknowledgement does not exist,
        // because control has no acknowledgement.
        //
        // The reasoning that put it here is worth keeping, because it is what
        // the new category replaced. Its `response: None` was read as "the
        // answer is a *notification*", and the notification was then declared
        // nowhere, so a reader looking for the unit that carried it found no
        // unit and concluded one was missing. The missing thing was a
        // category, not an entry.
        Unit {
            owner: "core",
            id: "server.agent.session-update",
            version: 1,
            wires: &["server.agent.session-update"],
            // One-way: the agent reports one session's state and nothing answers.
            // All five exits of `handle_agent_session_update` are `Reply(None)` —
            // two of them deliberate early-outs, which is why "answers nothing"
            // is a different claim from "always succeeds".
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::AgentSessionUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
            ],
            request: Some((
                "AgentSessionUpdateCall",
                nession_protocol::contracts::session::v1::AgentSessionUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::AgentSessionUpdatePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.session-activity",
            version: 1,
            wires: &["server.agent.session-activity"],
            // One-way (#3804): an Agent publishes one Session's Activity level
            // and nothing answers it. A separate unit from `session-update`
            // because Activity is not interaction recency.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::AgentSessionActivityPayload>(cfg),
            ],
            request: Some((
                "AgentSessionActivityCall",
                nession_protocol::contracts::session::v1::AgentSessionActivityPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::AgentSessionActivityPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.git-invalidated",
            version: 1,
            wires: &["server.agent.git-invalidated"],
            // Retired Agent input (#1008, retired by #4455): current Agents do
            // not send it. The route remains for one compatibility window so
            // an older supported Agent's authenticated frame is consumed and
            // discarded without fanout; remove this entry with that route.
            decls: vec![decl_of::<
                nession_protocol::contracts::session::v1::AgentGitInvalidatedPayload,
            >(cfg)],
            request: Some((
                "AgentGitInvalidatedCall",
                nession_protocol::contracts::session::v1::AgentGitInvalidatedPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::AgentGitInvalidatedPayload,
                >,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.command-response",
            version: 1,
wires: &["server.agent.command-response"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::AgentCommandResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "AgentCommandResponseCall",
                nession_protocol::contracts::session::v1::AgentCommandResponsePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::AgentCommandResponsePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.terminal-resize",
            version: 1,
            wires: &["server.agent.terminal-resize"],
            // One-way: a size change is announced, not answered. The server
            // re-broadcasts it to clients and returns `Reply(None)`.
            //
            // The type was already declared here and simply not attached as the
            // `request`, while the handler deserialised into it — so the contract
            // existed and the catalog did not know. The cheapest unit of the
            // seven: no new type, only the wire between the two.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::AgentTerminalResizePayload>(cfg),
            ],
            request: Some((
                "AgentTerminalResizeCall",
                nession_protocol::contracts::session::v1::AgentTerminalResizePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::AgentTerminalResizePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.address-update",
            version: 1,
            wires: &["server.agent.address-update"],
            // One-way: the agent announces its endpoints. Nothing answers it,
            // on any wire.
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentAddressUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::NetworkType>(cfg),
            ],
            request: Some((
                "AgentAddressUpdateCall",
                nession_protocol::contracts::agent::v1::AgentAddressUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentAddressUpdatePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.list",
            version: 1,
            wires: &["server.agent.list"],
            // Typed. The view type already existed — with the right name and
            // seven of the builder's thirteen fields, which is how a
            // name-matched type hides a shape mismatch: you can see it by
            // counting.
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentListPayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentListReply>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::WebAgentsListResponse>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::WebAgentInfo>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRefusal>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::ProbedAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::NetworkType>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AddressStatus>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentMetadata>(cfg),
                decl_of::<nession_protocol::ProtocolManifest>(cfg),
                // Transitive: the manifest is keyed by id, so declaring it
                // without this leaves an unresolved reference — which the
                // generator refuses to write rather than emitting it.
                decl_of::<nession_protocol::ProtocolId>(cfg),
                decl_of::<nession_protocol::ContractSupport>(cfg),
                decl_of::<nession_protocol::DeprecationNotice>(cfg),
                decl_of::<nession_protocol::ContractVersion>(cfg),
            ],
            request: Some((
                "AgentListCall",
                nession_protocol::contracts::agent::v1::AgentListPayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentListPayload>,
            )),
            response: Some((
                "AgentListResponse",
                nession_protocol::contracts::agent::v1::AgentListReply::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentListReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.rename",
            version: 1,
            wires: &["server.agent.rename"],
            // Typed, and the reply is `WebAgentInfo` — the same type
            // `server.agent.list` returns. That is the fix, not a tidy-up: this
            // arm used to build its own agent block and had drifted in exactly
            // the two ways those fields are easiest to lose.
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentRenamePayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRenameReply>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRenameResponse>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRenameFailure>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::WebAgentInfo>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::ProbedAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::NetworkType>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AddressStatus>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentMetadata>(cfg),
                decl_of::<nession_protocol::ProtocolManifest>(cfg),
                decl_of::<nession_protocol::ProtocolId>(cfg),
                decl_of::<nession_protocol::ContractSupport>(cfg),
                decl_of::<nession_protocol::DeprecationNotice>(cfg),
                decl_of::<nession_protocol::ContractVersion>(cfg),
            ],
            request: Some((
                "AgentRenameCall",
                nession_protocol::contracts::agent::v1::AgentRenamePayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRenamePayload>,
            )),
            response: Some((
                "AgentRenameResult",
                nession_protocol::contracts::agent::v1::AgentRenameReply::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRenameReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.delete",
            version: 1,
            wires: &["server.agent.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::ClientAgentDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::ClientAgentDeleteResponsePayload>(cfg),
            ],
            request: Some((
                "AgentDeleteCall",
                nession_protocol::contracts::agent::v1::ClientAgentDeletePayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::ClientAgentDeletePayload>,
            )),
            response: Some((
                "AgentDeleteReply",
                nession_protocol::contracts::agent::v1::ClientAgentDeleteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::ClientAgentDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.get",
            version: 1,
            wires: &["server.agent.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentGetReply>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentGetResponse>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentTombstoneInfo>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleError>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleErrorCode>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlocker>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlockerKind>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::WebAgentInfo>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::ProbedAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentAddress>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::NetworkType>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AddressStatus>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentMetadata>(cfg),
                decl_of::<nession_protocol::ProtocolManifest>(cfg),
                decl_of::<nession_protocol::ProtocolId>(cfg),
                decl_of::<nession_protocol::ContractSupport>(cfg),
                decl_of::<nession_protocol::DeprecationNotice>(cfg),
                decl_of::<nession_protocol::ContractVersion>(cfg),
            ],
            request: Some((
                "AgentGetCall",
                nession_protocol::contracts::agent::v1::AgentGetPayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentGetPayload>,
            )),
            response: Some((
                "AgentGetResult",
                nession_protocol::contracts::agent::v1::AgentGetReply::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentGetReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.remove.preview",
            version: 1,
            wires: &["server.agent.remove.preview"],
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovePreviewPayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovePreviewReply>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovePreviewResponse>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlocker>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlockerKind>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleError>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleErrorCode>(cfg),
            ],
            request: Some((
                "AgentRemovePreviewCall",
                nession_protocol::contracts::agent::v1::AgentRemovePreviewPayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRemovePreviewPayload>,
            )),
            response: Some((
                "AgentRemovePreviewResult",
                nession_protocol::contracts::agent::v1::AgentRemovePreviewReply::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRemovePreviewReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.remove",
            version: 1,
            wires: &["server.agent.remove"],
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovePayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemoveReply>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemoveResponse>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlocker>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlockerKind>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleError>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleErrorCode>(cfg),
            ],
            request: Some((
                "AgentRemoveCall",
                nession_protocol::contracts::agent::v1::AgentRemovePayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRemovePayload>,
            )),
            response: Some((
                "AgentRemoveResult",
                nession_protocol::contracts::agent::v1::AgentRemoveReply::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentRemoveReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.reenroll",
            version: 1,
            wires: &["server.agent.reenroll"],
            decls: vec![
                decl_of::<nession_protocol::contracts::agent::v1::AgentReenrollPayload>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentReenrollReply>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentReenrollResponse>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlocker>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentRemovalBlockerKind>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleError>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AgentLifecycleErrorCode>(cfg),
            ],
            request: Some((
                "AgentReenrollCall",
                nession_protocol::contracts::agent::v1::AgentReenrollPayload::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentReenrollPayload>,
            )),
            response: Some((
                "AgentReenrollResult",
                nession_protocol::contracts::agent::v1::AgentReenrollReply::inline,
                schema_of::<nession_protocol::contracts::agent::v1::AgentReenrollReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.auth",
            version: 1,
            wires: &["server.auth"],
            // The client's door at the Server; `client.auth` is the same
            // handshake at the Agent's. One operation, two ends — which is why
            // both payload types are shared with it rather than duplicated per
            // end, and why this unit sits beside it in the `client` family.
            //
            // Typed once the handler built its answer from a type instead of
            // `json!`; before that there was no named shape to point at.
            decls: vec![
                decl_of::<nession_protocol::contracts::client::v1::ClientAuthPayload>(cfg),
                decl_of::<nession_protocol::contracts::client::v1::AuthResponsePayload>(cfg),
            ],
            request: Some((
                "ServerAuthCall",
                nession_protocol::contracts::client::v1::ClientAuthPayload::inline,
                schema_of::<nession_protocol::contracts::client::v1::ClientAuthPayload>,
            )),
            response: Some((
                "ServerAuthReply",
                nession_protocol::contracts::client::v1::AuthResponsePayload::inline,
                schema_of::<nession_protocol::contracts::client::v1::AuthResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "client.auth",
            version: 1,
wires: &["client.auth"],
            decls: vec![
                decl_of::<nession_protocol::contracts::client::v1::ClientAuthPayload>(cfg),
                decl_of::<nession_protocol::contracts::client::v1::AuthResponsePayload>(cfg),
            ],
            request: Some((
                "ClientAuthCall",
                nession_protocol::contracts::client::v1::ClientAuthPayload::inline,
                schema_of::<nession_protocol::contracts::client::v1::ClientAuthPayload>,
            )),
            response: Some((
                "ClientAuthReply",
                nession_protocol::contracts::client::v1::AuthResponsePayload::inline,
                schema_of::<nession_protocol::contracts::client::v1::AuthResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.attach",
            version: 1,
            wires: &["agent.attach"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientAttachPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientAttachResponse>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSnapshot>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ClientAttachCall",
                nession_protocol::contracts::session::v1::ClientAttachPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientAttachPayload>,
            )),
            response: Some((
                "ClientAttachReply",
                nession_protocol::contracts::session::v1::ClientAttachResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientAttachResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.detach",
            version: 1,
            wires: &["agent.detach"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientDetachPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientDetachResponse>(cfg),
            ],
            request: Some((
                "ClientDetachCall",
                nession_protocol::contracts::session::v1::ClientDetachPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientDetachPayload>,
            )),
            response: Some((
                "ClientDetachReply",
                nession_protocol::contracts::session::v1::ClientDetachResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientDetachResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "client.sessions.list",
            version: 1,
            wires: &["client.sessions.list"],
            // The same pair `agent.session.list` uses, and the same situation:
            // the agent already built `WebSessionsListResponse` by name, and the
            // item types were declared here while neither alias was.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionsListPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionsListResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionInfo>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataAvailability>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataSummary>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionActivityView>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection>(cfg),
                decl_of::<nession_protocol::contracts::worker::v1::SessionWorkerProvenance>(cfg),
                decl_of::<nession_protocol::contracts::worker::v1::WorkerWorkRef>(cfg),
                decl_of::<nession_protocol::contracts::worker::v1::WorkerWorkRefKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorkspaceBinding>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCheckoutMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorktreeBinding>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeOwnership>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeCleanupPolicy>(cfg),
            ],
            request: Some((
                "ClientSessionsListCall",
                nession_protocol::contracts::session::v1::ClientSessionsListPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionsListPayload>,
            )),
            response: Some((
                "WebSessionsListReply",
                nession_protocol::contracts::session::v1::WebSessionsListResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionsListResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "client.session.attach",
            version: 1,
            wires: &["client.session.attach"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::WebSessionAttachPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebAttachInfo>(cfg),
            ],
            request: Some((
                "ClientSessionAttachCall",
                nession_protocol::contracts::session::v1::WebSessionAttachPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionAttachPayload>,
            )),
            response: Some((
                "ClientSessionAttachReply",
                nession_protocol::contracts::session::v1::WebAttachInfo::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebAttachInfo>,
            )),
        },
        Unit {
            owner: "core",
            id: "client.session.create",
            version: 1,
            wires: &["client.session.create"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::WebSessionCreatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionCreateResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInitialMetadata>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "ClientSessionCreateCall",
                nession_protocol::contracts::session::v1::WebSessionCreatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionCreatePayload>,
            )),
            response: Some((
                "ClientSessionCreateReply",
                nession_protocol::contracts::session::v1::WebSessionCreateResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionCreateResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "client.session.kill",
            version: 1,
            wires: &["client.session.kill"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::WebSessionKillPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionKillResponse>(cfg),
            ],
            request: Some((
                "ClientSessionKillCall",
                nession_protocol::contracts::session::v1::WebSessionKillPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionKillPayload>,
            )),
            response: Some((
                "ClientSessionKillReply",
                nession_protocol::contracts::session::v1::WebSessionKillResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionKillResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.list",
            version: 1,
            wires: &["server.session.list"],
            // The first union. This wire has two disjoint shapes — a list and a
            // refusal — and the refusal half was never declared anywhere,
            // though eleven handlers reply it.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionListPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionListReply>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionsListResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionInfo>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataAvailability>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataSummary>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionActivityView>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection>(cfg),
                decl_of::<nession_protocol::contracts::worker::v1::SessionWorkerProvenance>(cfg),
                decl_of::<nession_protocol::contracts::worker::v1::WorkerWorkRef>(cfg),
                decl_of::<nession_protocol::contracts::worker::v1::WorkerWorkRefKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorkspaceBinding>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCheckoutMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorktreeBinding>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeOwnership>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeCleanupPolicy>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRefusal>(cfg),
            ],
            request: Some((
                "SessionListCall",
                nession_protocol::contracts::session::v1::ServerSessionListPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionListPayload>,
            )),
            response: Some((
                "SessionListReply",
                nession_protocol::contracts::session::v1::ServerSessionListReply::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionListReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.event.publish",
            version: 1,
            wires: &["server.session.event.publish"],
            decls: {
                let mut decls = session_event_core_decls(cfg);
                decls.push(decl_of::<
                    nession_protocol::contracts::session::v1::AgentSessionEventPublishPayload,
                >(cfg));
                decls.push(decl_of::<
                    nession_protocol::contracts::session::v1::SessionEventPublishReceipt,
                >(cfg));
                decls
            },
            request: Some((
                "SessionEventPublishCall",
                nession_protocol::contracts::session::v1::AgentSessionEventPublishPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::AgentSessionEventPublishPayload,
                >,
            )),
            response: Some((
                "SessionEventPublishReply",
                nession_protocol::contracts::session::v1::SessionEventPublishReceipt::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionEventPublishReceipt>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.event.list",
            version: 1,
            wires: &["server.session.event.list"],
            decls: {
                let mut decls = session_event_core_decls(cfg);
                decls.extend([
                    decl_of::<nession_protocol::contracts::session::v1::SessionEventRecord>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SessionAttentionRequest>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SessionExecutionProjection>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::ProjectAttentionCount>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SessionEventStreamFrame>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionEventListPayload>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionEventListResponse>(cfg),
                ]);
                decls
            },
            request: Some((
                "SessionEventListCall",
                nession_protocol::contracts::session::v1::ClientSessionEventListPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionEventListPayload>,
            )),
            response: Some((
                "SessionEventListReply",
                nession_protocol::contracts::session::v1::ClientSessionEventListResponse::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEventListResponse,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.event.subscribe",
            version: 1,
            wires: &["server.session.event.subscribe"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionEventType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventErrorCode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventFilter>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventStartPosition>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventSubscription>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventSubscriptionAction>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEventSubscribePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEventSubscribeResponse>(cfg),
            ],
            request: Some((
                "SessionEventSubscribeCall",
                nession_protocol::contracts::session::v1::ClientSessionEventSubscribePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEventSubscribePayload,
                >,
            )),
            response: Some((
                "SessionEventSubscribeReply",
                nession_protocol::contracts::session::v1::ClientSessionEventSubscribeResponse::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEventSubscribeResponse,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.event.ack",
            version: 1,
            wires: &["server.session.event.ack"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionEventErrorCode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEventAckPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEventAckResponse>(cfg),
            ],
            request: Some((
                "SessionEventAckCall",
                nession_protocol::contracts::session::v1::ClientSessionEventAckPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEventAckPayload,
                >,
            )),
            response: Some((
                "SessionEventAckReply",
                nession_protocol::contracts::session::v1::ClientSessionEventAckResponse::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEventAckResponse,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.attention.act",
            version: 1,
            wires: &["server.session.attention.act"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionAttentionReason>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionAttentionSeverity>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionAttentionStatus>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventSourceKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventProvenance>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionEventErrorCode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionAttentionRequest>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionAttentionAction>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionAttentionActPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionAttentionActResponse>(cfg),
            ],
            request: Some((
                "SessionAttentionActCall",
                nession_protocol::contracts::session::v1::ClientSessionAttentionActPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionAttentionActPayload,
                >,
            )),
            response: Some((
                "SessionAttentionActReply",
                nession_protocol::contracts::session::v1::ClientSessionAttentionActResponse::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionAttentionActResponse,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.report",
            version: 1,
            wires: &["agent.session.report"],
            // Request-only: the answer goes out on `server.agent.command-response`
            // — a unit of its own — because that is what the `command`/`request_id`
            // protocol is for. A reply declared here would describe a message
            // nobody sends.
            //
            // `SessionListResponse` and `SessionInfo` were declared here and are
            // gone: this unit's wire carries `{request_id}` and nothing else. The
            // session list travels on the *answer*, and that belongs to
            // `server.agent.command-response`. They were decls for a shape this
            // unit does not carry.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionReportPayload>(cfg),
            ],
            request: Some((
                "ServerSessionReportCall",
                nession_protocol::contracts::session::v1::ServerSessionReportPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionReportPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.session.create-receipt",
            version: 1,
            wires: &["agent.session.create-receipt"],
            decls: vec![decl_of::<nession_protocol::contracts::session::v1::SessionCreateReceiptQuery>(cfg)],
            request: Some(("SessionCreateReceiptCall",
                nession_protocol::contracts::session::v1::SessionCreateReceiptQuery::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCreateReceiptQuery>)),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.session.list",
            version: 1,
            wires: &["agent.session.list"],
            // Typed, and unlike every other unit here the *handler needed no
            // change*: the agent already built `SessionListResponse` by name —
            // it was the only side of this protocol that did, and the catalog
            // had not caught up.
            //
            // Its request is *empty*, not absent: the arm reads nothing off the
            // payload, and `request: None` would claim the unit has no request
            // — which the catalogue's own invariant refuses, correctly.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::AgentSessionListPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionListResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInfo>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataAvailability>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataSummary>(cfg),
            ],
            request: Some((
                "AgentSessionListCall",
                nession_protocol::contracts::session::v1::AgentSessionListPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::AgentSessionListPayload>,
            )),
            response: Some((
                "SessionListReply",
                nession_protocol::contracts::session::v1::SessionListResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionListResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.create",
            version: 1,
            wires: &["server.session.create"],
            // Typed. The request gained `env_files`, which the handler read
            // off the payload and the contract never named — the compiler
            // pointed at it once the parse started moving the payload.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionCreatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionCreateContextError>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCreateScope>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::EnvSelectionMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientManagedCreate>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedToolchainRequest>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInitialMetadata>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCheckoutIntent>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCheckoutMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorktreeBinding>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorkspaceBinding>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeOwnership>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeCleanupPolicy>(cfg),
            ],
            request: Some((
                "SessionCreateCall",
                nession_protocol::contracts::session::v1::ClientSessionCreatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionCreatePayload>,
            )),
            response: Some((
                "SessionCreateReply",
                nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.create",
            version: 2,
            wires: &["server.session.create"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v2::ScopedSessionCreate>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionCreateContextError>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCreateScope>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::EnvSelectionMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientManagedCreate>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedToolchainRequest>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInitialMetadata>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCheckoutIntent>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCheckoutMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorktreeBinding>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionWorkspaceBinding>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeOwnership>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::WorktreeCleanupPolicy>(cfg),
            ],
            request: Some((
                "SessionCreateCall",
                nession_protocol::contracts::session::v2::ScopedSessionCreate::inline,
                schema_of::<nession_protocol::contracts::session::v2::ScopedSessionCreate>,
            )),
            response: Some((
                "SessionCreateReply",
                nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.create",
            version: 1,
wires: &["agent.session.create"],
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSnapshot>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvProfile>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCreatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCreateResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRef>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInitialMetadata>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionCreateCall",
                nession_protocol::contracts::session::v1::SessionCreatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCreatePayload>,
            )),
            response: Some((
                "SessionCreateReply",
                nession_protocol::contracts::session::v1::SessionCreateResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCreateResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.kill",
            version: 1,
            wires: &["server.session.kill"],
            // Typed. No contract change: `WebSessionKillResponse` already
            // described this wire exactly, including `error: null` where the
            // hand-written `json!` produced it. One branch still moves — the
            // offline-agent success reply gains `error: null` — because that
            // branch omitted the field rather than the type being wrong.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionKillPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionKillResponse>(cfg),
            ],
            request: Some((
                "SessionKillCall",
                nession_protocol::contracts::session::v1::ClientSessionKillPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionKillPayload>,
            )),
            response: Some((
                "SessionKillReply",
                nession_protocol::contracts::session::v1::WebSessionKillResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionKillResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.kill",
            version: 1,
wires: &["agent.session.kill"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionKillPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionKillResponse>(cfg),
            ],
            request: Some((
                "SessionKillCall",
                nession_protocol::contracts::session::v1::SessionKillPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionKillPayload>,
            )),
            response: Some((
                "SessionKillReply",
                nession_protocol::contracts::session::v1::SessionKillResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionKillResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.metadata.get",
            version: 1,
            wires: &["server.session.metadata.get"],
            // Typed. `SessionMetadataResponse` is shared with the Agent unit and
            // the update unit, so the Web reads one shape on every path.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::WebSessionMetadataGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionMetadataGetCall",
                nession_protocol::contracts::session::v1::WebSessionMetadataGetPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionMetadataGetPayload>,
            )),
            response: Some((
                "SessionMetadataGetReply",
                nession_protocol::contracts::session::v1::SessionMetadataResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.metadata.update",
            version: 1,
            wires: &["server.session.metadata.update"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::WebSessionMetadataUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionMetadataUpdateCall",
                nession_protocol::contracts::session::v1::WebSessionMetadataUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionMetadataUpdatePayload>,
            )),
            response: Some((
                "SessionMetadataUpdateReply",
                nession_protocol::contracts::session::v1::SessionMetadataResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.metadata.patch",
            version: 1,
            wires: &["server.session.metadata.patch"],
            // Partial update (#4007): the same shared reply as get/update.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::WebSessionMetadataPatchPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataPatch>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionMetadataPatchCall",
                nession_protocol::contracts::session::v1::WebSessionMetadataPatchPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionMetadataPatchPayload>,
            )),
            response: Some((
                "SessionMetadataPatchReply",
                nession_protocol::contracts::session::v1::SessionMetadataResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.project.set",
            version: 1,
            wires: &["server.session.project.set"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionProjectBindingUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionProjectBindingResponse>(cfg),
            ],
            request: Some((
                "SessionProjectBindingUpdateCall",
                nession_protocol::contracts::session::v1::SessionProjectBindingUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionProjectBindingUpdatePayload>,
            )),
            response: Some((
                "SessionProjectBindingReply",
                nession_protocol::contracts::session::v1::SessionProjectBindingResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionProjectBindingResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.metadata.get",
            version: 1,
            wires: &["agent.session.metadata.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionMetadataGetCall",
                nession_protocol::contracts::session::v1::SessionMetadataGetPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataGetPayload>,
            )),
            response: Some((
                "SessionMetadataGetReply",
                nession_protocol::contracts::session::v1::SessionMetadataResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.metadata.update",
            version: 1,
            wires: &["agent.session.metadata.update"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionMetadataUpdateCall",
                nession_protocol::contracts::session::v1::SessionMetadataUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataUpdatePayload>,
            )),
            response: Some((
                "SessionMetadataUpdateReply",
                nession_protocol::contracts::session::v1::SessionMetadataResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.metadata.patch",
            version: 1,
            wires: &["agent.session.metadata.patch"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataPatchPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataPatch>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionMetadata>(cfg),
            ],
            request: Some((
                "SessionMetadataPatchCall",
                nession_protocol::contracts::session::v1::SessionMetadataPatchPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataPatchPayload>,
            )),
            response: Some((
                "SessionMetadataPatchReply",
                nession_protocol::contracts::session::v1::SessionMetadataResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionMetadataResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.attach",
            version: 1,
wires: &["server.session.attach"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionAttachPayload>(cfg),
                // The reply is a union: the attach plan, or the refusal. Both
                // arms and the shared refusal type, or the generated binding
                // carries an unresolved reference.
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionAttachReply>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionAttachResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRefusal>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSnapshot>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::ProbedAddress>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::AddressStatus>(cfg),
                decl_of::<nession_protocol::contracts::agent::v1::NetworkType>(cfg),
            ],
            request: Some((
                "SessionAttachCall",
                nession_protocol::contracts::session::v1::ClientSessionAttachPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionAttachPayload>,
            )),
            response: Some((
                "SessionAttachReply",
                nession_protocol::contracts::session::v1::ClientSessionAttachReply::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionAttachReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.capture-preview",
            version: 1,
            wires: &["server.session.capture-preview"],
            // Request typed; **response deliberately absent**.
            //
            // The Server's reply here is the agent's reply, forwarded. The
            // relay "depends on no concrete provider crate … routes by
            // manifest, not by knowing a payload schema"
            // (`docs/architecture/protocol.md`), so the shape on this wire
            // belongs to `agent.session.capture-preview`'s contract and is not
            // Nession's to describe from this side. `None` with that reason
            // beats the silent `None` it used to be.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionCapturePreviewPayload>(
                    cfg,
                ),
            ],
            request: Some((
                "SessionCapturePreviewCall",
                nession_protocol::contracts::session::v1::ClientSessionCapturePreviewPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionCapturePreviewPayload,
                >,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.session.capture-preview",
            version: 1,
wires: &["agent.session.capture-preview"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionCapturePreviewPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCapturePreviewResponse>(cfg),
            ],
            request: Some((
                "SessionCapturePreviewCall",
                nession_protocol::contracts::session::v1::SessionCapturePreviewPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCapturePreviewPayload>,
            )),
            response: Some((
                "SessionCapturePreviewReply",
                nession_protocol::contracts::session::v1::SessionCapturePreviewResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCapturePreviewResponse>,
            )),
        },
        // Agent-owned terminal capture and input (#4860). The Server relay
        // units are Nession-owned typed contracts because the Server validates
        // the Agent's answer into them before forwarding; the direct Agent
        // units are the same capability addressed by a bare Session name.
        Unit {
            owner: "core",
            id: "server.session.capture",
            version: 1,
            wires: &["server.session.capture"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionCapturePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionCaptureResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureCursor>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureText>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureImage>(cfg),
            ],
            request: Some((
                "SessionCaptureCall",
                nession_protocol::contracts::session::v1::ClientSessionCapturePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionCapturePayload>,
            )),
            response: Some((
                "SessionCaptureReply",
                nession_protocol::contracts::session::v1::WebSessionCaptureResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionCaptureResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.capture",
            version: 1,
            wires: &["agent.session.capture"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionCapturePayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureCursor>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureText>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionCaptureImage>(cfg),
            ],
            request: Some((
                "SessionCaptureCall",
                nession_protocol::contracts::session::v1::SessionCapturePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCapturePayload>,
            )),
            response: Some((
                "SessionCaptureReply",
                nession_protocol::contracts::session::v1::SessionCaptureResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionCaptureResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.input",
            version: 1,
            wires: &["server.session.input"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionInputPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::WebSessionInputResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputAction>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputKey>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputDelivery>(cfg),
            ],
            request: Some((
                "SessionInputCall",
                nession_protocol::contracts::session::v1::ClientSessionInputPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionInputPayload>,
            )),
            response: Some((
                "SessionInputReply",
                nession_protocol::contracts::session::v1::WebSessionInputResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::WebSessionInputResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.input",
            version: 1,
            wires: &["agent.session.input"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::SessionInputPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputAction>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputKey>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionInputDelivery>(cfg),
            ],
            request: Some((
                "SessionInputCall",
                nession_protocol::contracts::session::v1::SessionInputPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionInputPayload>,
            )),
            response: Some((
                "SessionInputReply",
                nession_protocol::contracts::session::v1::SessionInputResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionInputResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.processes",
            version: 1,
            wires: &["server.session.processes"],
            // The first process snapshot contract (#2514). Unlike
            // `server.session.capture-preview`, this reply *is* Nession's to
            // describe: the Server validates the Agent's snapshot into
            // `ProcessSnapshot` before it forwards it, so the browser-facing
            // shape is owned here rather than relayed opaquely.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionProcessesPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionProcessesReply>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionProcessesResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ProcessSnapshot>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::PaneProcessSnapshot>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::DiscoveredProcess>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ProcessMetric>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ProcessMetricState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ProcessDiscoveryMethod>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ProcessCoverage>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ProcessDiscoveryLimits>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRefusal>(cfg),
            ],
            request: Some((
                "SessionProcessesCall",
                nession_protocol::contracts::session::v1::ClientSessionProcessesPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionProcessesPayload,
                >,
            )),
            response: Some((
                "SessionProcessesReply",
                nession_protocol::contracts::session::v1::ServerSessionProcessesReply::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ServerSessionProcessesReply,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.processes",
            version: 1,
            wires: &["agent.session.processes"],
            // Request-only, exactly like `agent.session.report`: the Agent's
            // answer travels on `server.agent.command-response`, so declaring a
            // reply here would describe a message nobody sends.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionProcessesPayload>(
                    cfg,
                ),
            ],
            request: Some((
                "ServerSessionProcessesCall",
                nession_protocol::contracts::session::v1::ServerSessionProcessesPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ServerSessionProcessesPayload,
                >,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.relay.begin",
            version: 1,
            wires: &["server.session.relay.begin"],
            // The reply is a **refusal, and only a refusal** — the success path
            // returns `HandlerAction::Relay` and sends no message at all. Its own
            // comment says so: *"No separate response — the server enters relay
            // forwarding immediately."* So the response is `SessionRefusal`, not
            // an untagged union: there is no second branch to discriminate
            // against, and inventing one would describe a message nobody sends.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientRelayBeginPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionRefusal>(cfg),
            ],
            request: Some((
                "ClientRelayBeginCall",
                nession_protocol::contracts::session::v1::ClientRelayBeginPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientRelayBeginPayload>,
            )),
            response: Some((
                "ClientRelayBeginReply",
                nession_protocol::contracts::session::v1::SessionRefusal::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionRefusal>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.relay.end",
            version: 1,
            wires: &["server.session.relay.end"],
            // The forwarding loop owns both the legacy one-way operation
            // and the scoped receipt once the original Agent peer retires.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientRelayEndPayload>(cfg),
            ],
            request: Some((
                "ClientRelayEndCall",
                nession_protocol::contracts::session::v1::ClientRelayEndPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientRelayEndPayload>,
            )),
            response: Some((
                "ClientRelayEndReply",
                nession_protocol::contracts::session::v1::ClientRelayEndPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientRelayEndPayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.env.apply",
            version: 1,
            wires: &["server.session.env.apply"],
            // Typed. Two of its three replies gain `warnings: []` — the field
            // is always serialised and those branches produced none, which is
            // true rather than additive-only.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvApplyPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvApplyCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvApplyPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionEnvApplyPayload>,
            )),
            response: Some((
                "SessionEnvApplyReply",
                nession_protocol::contracts::session::v1::ClientSessionEnvResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.env.unset",
            version: 1,
            wires: &["server.session.env.unset"],
            // Typed, sharing `ClientSessionEnvResponsePayload` with `apply`.
            // Its success branch gains `warnings: []` — always serialised, and
            // there were none.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvUnsetPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvUnsetCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvUnsetPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionEnvUnsetPayload>,
            )),
            response: Some((
                "SessionEnvUnsetReply",
                nession_protocol::contracts::session::v1::ClientSessionEnvResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.env.active",
            version: 1,
            wires: &["server.session.env.active"],
            // It already declared the item types but neither alias, so the
            // schema said a shape existed and then named nothing.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvActivePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionEnvActiveResponse>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ActiveEnvFile>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvActiveCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvActivePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionEnvActivePayload>,
            )),
            response: Some((
                "SessionEnvActiveReply",
                nession_protocol::contracts::session::v1::SessionEnvActiveResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionEnvActiveResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.env.query",
            version: 1,
            wires: &["server.session.env.query"],
            // Typed. `sourced_files` is a list of *names* on this wire, not of
            // `EnvFileRef`s — the handler maps the agent's array through
            // `as_str`. Reading the branch is what said so.
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvQueryPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionEnvQueryResponse>(cfg),
            ],
            request: Some((
                "SessionEnvQueryCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvQueryPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionEnvQueryPayload>,
            )),
            response: Some((
                "SessionEnvQueryReply",
                nession_protocol::contracts::session::v1::SessionEnvQueryResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionEnvQueryResponse>,
            )),
        },
        // --- Session Environment Binding (#170) ---
        //
        // The canonical model is a Session-owned binding whose mutation is a
        // whole-set replacement. The older `env.apply` / `env.unset` units stay
        // beside it as compatibility adapters; they translate to a replacement
        // and never own the binding themselves.
        Unit {
            owner: "core",
            id: "server.session.env.binding.get",
            version: 1,
            wires: &["server.session.env.binding.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvBindingGetPayload>(
                    cfg,
                ),
                decl_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::SessionEnvBindingRefusalKind,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvBindingState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvBindingProfileState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvObservedState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvBindingGetCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvBindingGetPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingGetPayload,
                >,
            )),
            response: Some((
                "SessionEnvBindingGetReply",
                nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.env.binding.set",
            version: 1,
            wires: &["server.session.env.binding.set"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionEnvBindingSetPayload>(
                    cfg,
                ),
                decl_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::SessionEnvBindingRefusalKind,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvBindingState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvBindingProfileState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvObservedState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvBindingSetCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvBindingSetPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingSetPayload,
                >,
            )),
            response: Some((
                "SessionEnvBindingSetReply",
                nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.session.env.binding.reapply",
            version: 1,
            wires: &["server.session.env.binding.reapply"],
            decls: vec![
                decl_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingReapplyPayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::SessionEnvBindingRefusalKind,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvBindingState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvBindingProfileState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvObservedState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvBindingReapplyCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvBindingReapplyPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingReapplyPayload,
                >,
            )),
            response: Some((
                "SessionEnvBindingReapplyReply",
                nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvBindingResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.env.binding.set",
            version: 1,
            wires: &["agent.session.env.binding.set"],
            decls: vec![
                decl_of::<
                    nession_protocol::contracts::env::v1::ServerSessionEnvBindingSetPayload,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvProfile>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSnapshot>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ServerSessionEnvBindingSetCall",
                nession_protocol::contracts::env::v1::ServerSessionEnvBindingSetPayload::inline,
                schema_of::<
                    nession_protocol::contracts::env::v1::ServerSessionEnvBindingSetPayload,
                >,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.session.env.binding.get",
            version: 1,
            wires: &["agent.session.env.binding.get"],
            decls: vec![
                decl_of::<
                    nession_protocol::contracts::env::v1::ServerSessionEnvBindingGetPayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvBindingGetResponsePayload,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvObservedState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ServerSessionEnvBindingGetCall",
                nession_protocol::contracts::env::v1::ServerSessionEnvBindingGetPayload::inline,
                schema_of::<
                    nession_protocol::contracts::env::v1::ServerSessionEnvBindingGetPayload,
                >,
            )),
            response: Some((
                "AgentSessionEnvBindingGetReply",
                nession_protocol::contracts::env::v1::AgentSessionEnvBindingGetResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvBindingGetResponsePayload,
                >,
            )),
        },
        // The value-free effective-environment observation (#4711). It is a
        // read: the Agent answers from its durable materialization record and
        // tmux, and never from the latest Profile content.
        Unit {
            owner: "core",
            id: "server.session.env.effective.get",
            version: 1,
            wires: &["server.session.env.effective.get"],
            decls: vec![
                decl_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvEffectiveGetPayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvEffectiveResponsePayload,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvEffectiveObservation>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvEffectiveKey>(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::SessionEnvEffectiveKeyAvailability,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::SessionEnvEffectiveKeyProvenance,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "SessionEnvEffectiveGetCall",
                nession_protocol::contracts::session::v1::ClientSessionEnvEffectiveGetPayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvEffectiveGetPayload,
                >,
            )),
            response: Some((
                "SessionEnvEffectiveGetReply",
                nession_protocol::contracts::session::v1::ClientSessionEnvEffectiveResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::session::v1::ClientSessionEnvEffectiveResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.env.effective.get",
            version: 1,
            wires: &["agent.session.env.effective.get"],
            decls: vec![
                decl_of::<
                    nession_protocol::contracts::env::v1::ServerSessionEnvEffectiveGetPayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvEffectiveGetResponsePayload,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvEffectiveObservation>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvEffectiveKey>(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::SessionEnvEffectiveKeyAvailability,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::SessionEnvEffectiveKeyProvenance,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ServerSessionEnvEffectiveGetCall",
                nession_protocol::contracts::env::v1::ServerSessionEnvEffectiveGetPayload::inline,
                schema_of::<
                    nession_protocol::contracts::env::v1::ServerSessionEnvEffectiveGetPayload,
                >,
            )),
            response: Some((
                "AgentSessionEnvEffectiveGetReply",
                nession_protocol::contracts::env::v1::AgentSessionEnvEffectiveGetResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvEffectiveGetResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.session-env-binding",
            version: 1,
            wires: &["server.agent.session-env-binding"],
            // One-way: the Agent reports and the Server answers nothing.
            decls: vec![
                decl_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvBindingReportPayload,
                >(cfg),
                decl_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvBindingReportEntry,
                >(cfg),
                decl_of::<nession_protocol::contracts::env::v1::SessionEnvObservedState>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileRef>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "AgentSessionEnvBindingReportCall",
                nession_protocol::contracts::env::v1::AgentSessionEnvBindingReportPayload::inline,
                schema_of::<
                    nession_protocol::contracts::env::v1::AgentSessionEnvBindingReportPayload,
                >,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.env.list",
            version: 1,
            wires: &["server.env.list"],
            // Typed, and the same two types `agent.env.list` already declares a
            // few lines up — one question, asked of the Server by a browser and
            // of an agent by the Server. The handler read and wrote `Value`
            // while these sat unused, which is what "identity only" meant here.
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvListPayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvListResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileInfo>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ClientEnvListCall",
                nession_protocol::contracts::env::v1::ClientEnvListPayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvListPayload>,
            )),
            response: Some((
                "ClientEnvListReply",
                nession_protocol::contracts::env::v1::ClientEnvListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.env.list",
            version: 1,
wires: &["agent.env.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvListPayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvListResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvFileInfo>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "EnvListCall",
                nession_protocol::contracts::env::v1::ClientEnvListPayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvListPayload>,
            )),
            response: Some((
                "EnvListReply",
                nession_protocol::contracts::env::v1::ClientEnvListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.env.get",
            version: 1,
            wires: &["server.env.get"],
            // Typed, like its `agent.env.get` twin.
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvGetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ClientEnvGetCall",
                nession_protocol::contracts::env::v1::ClientEnvGetPayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvGetPayload>,
            )),
            response: Some((
                "ClientEnvGetReply",
                nession_protocol::contracts::env::v1::ClientEnvGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.env.get",
            version: 1,
wires: &["agent.env.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvGetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "EnvGetCall",
                nession_protocol::contracts::env::v1::ClientEnvGetPayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvGetPayload>,
            )),
            response: Some((
                "EnvGetReply",
                nession_protocol::contracts::env::v1::ClientEnvGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.env.write",
            version: 1,
            wires: &["server.env.write"],
            // Typed, like its `agent.env.write` twin. The contract gained four
            // fields the wire has always carried and it never named — `force`
            // on the request, and `in_use_by` / `re_sourced` /
            // `re_source_errors` on the reply — each optional so that the
            // branches which do not carry it are unchanged.
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvWritePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvWriteResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ClientEnvWriteCall",
                nession_protocol::contracts::env::v1::ClientEnvWritePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvWritePayload>,
            )),
            response: Some((
                "ClientEnvWriteReply",
                nession_protocol::contracts::env::v1::ClientEnvWriteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvWriteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.env.write",
            version: 1,
wires: &["agent.env.write"],
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvWritePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvWriteResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "EnvWriteCall",
                nession_protocol::contracts::env::v1::ClientEnvWritePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvWritePayload>,
            )),
            response: Some((
                "EnvWriteReply",
                nession_protocol::contracts::env::v1::ClientEnvWriteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvWriteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.env.delete",
            version: 1,
            wires: &["server.env.delete"],
            // Typed, like its `agent.env.delete` twin. The only wire change is
            // that `force` is now named by the contract rather than read from
            // `Value` beside it — it was always sent.
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvDeleteResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "ClientEnvDeleteCall",
                nession_protocol::contracts::env::v1::ClientEnvDeletePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvDeletePayload>,
            )),
            response: Some((
                "ClientEnvDeleteReply",
                nession_protocol::contracts::env::v1::ClientEnvDeleteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.env.delete",
            version: 1,
wires: &["agent.env.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::ClientEnvDeleteResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            ],
            request: Some((
                "EnvDeleteCall",
                nession_protocol::contracts::env::v1::ClientEnvDeletePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvDeletePayload>,
            )),
            response: Some((
                "EnvDeleteReply",
                nession_protocol::contracts::env::v1::ClientEnvDeleteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::env::v1::ClientEnvDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.mcp.tool.call",
            version: 1,
            wires: &["agent.mcp.tool.call"],
            // The Server relays one authorized contributed-Tool call to the
            // Agent that advertised it (#3778). The Agent validates the named
            // target and executes through its own composed catalog.
            decls: vec![
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallPayload>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallReply>(cfg),
                decl_of::<nession_protocol::ProtocolHint>(cfg),
                decl_of::<nession_protocol::ProtocolHintKind>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolContentBlock>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallError>(cfg),
            ],
            request: Some((
                "AgentMcpToolCall",
                nession_protocol::contracts::mcp::v1::McpToolCallPayload::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpToolCallPayload>,
            )),
            response: Some((
                "AgentMcpToolCallReply",
                nession_protocol::contracts::mcp::v1::McpToolCallReply::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpToolCallReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.mcp.skill.fetch",
            version: 1,
            wires: &["agent.mcp.skill.fetch"],
            // The Server asks one Agent for the exact approved Skill package it
            // announced (#4768). The Agent names its own catalog as the only
            // source; the Server verifies identity, digest and count before it
            // publishes anything on that owner's behalf.
            decls: vec![
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillFetchPayload>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillPackageReply>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillPackagePayload>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillPackageFile>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallError>(cfg),
            ],
            request: Some((
                "AgentMcpSkillFetch",
                nession_protocol::contracts::mcp::v1::McpSkillFetchPayload::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpSkillFetchPayload>,
            )),
            response: Some((
                "AgentMcpSkillFetchReply",
                nession_protocol::contracts::mcp::v1::McpSkillPackageReply::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpSkillPackageReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.info",
            version: 1,
wires: &["server.info"],
            decls: vec![
                decl_of::<nession_protocol::contracts::server::v1::ServerInfoRequest>(cfg),
                decl_of::<nession_protocol::contracts::server::v1::ServerInfoResponse>(cfg),
                decl_of::<nession_protocol::ProtocolManifest>(cfg),
                decl_of::<nession_protocol::ContractSupport>(cfg),
                decl_of::<nession_protocol::DeprecationNotice>(cfg),
                decl_of::<nession_protocol::ProtocolId>(cfg),
                decl_of::<nession_protocol::ContractVersion>(cfg),
            ],
            request: Some((
                "ServerInfoCall",
                nession_protocol::contracts::server::v1::ServerInfoRequest::inline,
                schema_of::<nession_protocol::contracts::server::v1::ServerInfoRequest>,
            )),
            response: Some((
                "ServerInfoReply",
                nession_protocol::contracts::server::v1::ServerInfoResponse::inline,
                schema_of::<nession_protocol::contracts::server::v1::ServerInfoResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.mcp.endpoint",
            version: 1,
            wires: &["server.mcp.endpoint"],
            decls: vec![
                decl_of::<nession_protocol::contracts::server::v1::ServerMcpEndpointRequest>(cfg),
                decl_of::<nession_protocol::contracts::server::v1::ServerMcpEndpointResponse>(cfg),
                decl_of::<nession_protocol::contracts::server::v1::ServerMcpAuthV1>(cfg),
            ],
            request: Some((
                "ServerMcpEndpointCall",
                nession_protocol::contracts::server::v1::ServerMcpEndpointRequest::inline,
                schema_of::<nession_protocol::contracts::server::v1::ServerMcpEndpointRequest>,
            )),
            response: Some((
                "ServerMcpEndpointReply",
                nession_protocol::contracts::server::v1::ServerMcpEndpointResponse::inline,
                schema_of::<nession_protocol::contracts::server::v1::ServerMcpEndpointResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.mcp.tools.list",
            version: 1,
            wires: &["server.mcp.tools.list"],
            // The validated Extension contribution manifest (#3778). The
            // standalone host reads it to advertise the same Tool definitions
            // the Server would; a Tool stays listed while its owner is offline.
            decls: vec![
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolsListRequest>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolsListResponse>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolManifest>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolDescriptor>(cfg),
                decl_of::<nession_protocol::DeprecationNotice>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolRouting>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillAnnouncement>(cfg),
                // Per-Agent capability evidence (#4825): the standalone or
                // Agent-embedded host classifies candidates from these rows
                // before fan-out.
                decl_of::<nession_protocol::contracts::mcp::v1::McpAgentCapability>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCapability>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCapabilityState>(cfg),
            ],
            request: Some((
                "McpToolsListCall",
                nession_protocol::contracts::mcp::v1::McpToolsListRequest::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpToolsListRequest>,
            )),
            response: Some((
                "McpToolsListReply",
                nession_protocol::contracts::mcp::v1::McpToolsListResponse::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpToolsListResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.mcp.tool.call",
            version: 1,
            wires: &["server.mcp.tool.call"],
            // An authorized call of an Extension-contributed Tool. The Server
            // owns routing: it checks the named Agent's validated manifest and
            // brokers the call to that Agent, never to another one.
            decls: vec![
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallPayload>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallReply>(cfg),
                decl_of::<nession_protocol::ProtocolHint>(cfg),
                decl_of::<nession_protocol::ProtocolHintKind>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolContentBlock>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallError>(cfg),
            ],
            request: Some((
                "ServerMcpToolCall",
                nession_protocol::contracts::mcp::v1::McpToolCallPayload::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpToolCallPayload>,
            )),
            response: Some((
                "ServerMcpToolCallReply",
                nession_protocol::contracts::mcp::v1::McpToolCallReply::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpToolCallReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.mcp.skill.get",
            version: 1,
            wires: &["server.mcp.skill.get"],
            // A standalone host asks the Server for the exact package bytes it
            // already verified (#4768). The Server answers only from its
            // verified store, or fetches from the advertising Agent and verifies
            // before answering; it never invents or substitutes a package.
            decls: vec![
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillPackageReply>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillPackagePayload>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpSkillPackageFile>(cfg),
                decl_of::<nession_protocol::contracts::mcp::v1::McpToolCallError>(cfg),
            ],
            request: Some((
                "ServerMcpSkillGet",
                nession_protocol::contracts::mcp::v1::McpSkillGetPayload::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpSkillGetPayload>,
            )),
            response: Some((
                "ServerMcpSkillGetReply",
                nession_protocol::contracts::mcp::v1::McpSkillPackageReply::inline,
                schema_of::<nession_protocol::contracts::mcp::v1::McpSkillPackageReply>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.commands.list",
            version: 1,
wires: &["server.commands.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsListPayload>(cfg),
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsListResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::commands::v1::QuickCommandItem>(cfg),
            ],
            request: Some((
                "CommandsListCall",
                nession_protocol::contracts::commands::v1::ClientCommandsListPayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsListPayload>,
            )),
            response: Some((
                "CommandsListReply",
                nession_protocol::contracts::commands::v1::ClientCommandsListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.commands.add",
            version: 1,
wires: &["server.commands.add"],
            decls: vec![
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsAddPayload>(cfg),
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsAddResponsePayload>(cfg),
            ],
            request: Some((
                "CommandsAddCall",
                nession_protocol::contracts::commands::v1::ClientCommandsAddPayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsAddPayload>,
            )),
            response: Some((
                "CommandsAddReply",
                nession_protocol::contracts::commands::v1::ClientCommandsAddResponsePayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsAddResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.commands.remove",
            version: 1,
wires: &["server.commands.remove"],
            decls: vec![
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsRemovePayload>(cfg),
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsRemoveResponsePayload>(cfg),
            ],
            request: Some((
                "CommandsRemoveCall",
                nession_protocol::contracts::commands::v1::ClientCommandsRemovePayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsRemovePayload>,
            )),
            response: Some((
                "CommandsRemoveReply",
                nession_protocol::contracts::commands::v1::ClientCommandsRemoveResponsePayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsRemoveResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.commands.update",
            version: 1,
wires: &["server.commands.update"],
            decls: vec![
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::commands::v1::ClientCommandsUpdateResponsePayload>(cfg),
            ],
            request: Some((
                "CommandsUpdateCall",
                nession_protocol::contracts::commands::v1::ClientCommandsUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsUpdatePayload>,
            )),
            response: Some((
                "CommandsUpdateReply",
                nession_protocol::contracts::commands::v1::ClientCommandsUpdateResponsePayload::inline,
                schema_of::<nession_protocol::contracts::commands::v1::ClientCommandsUpdateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.list",
            version: 1,
            wires: &["server.project.list"],
            // First-class Project declarations (#3021). `Project` is
            // self-contained in every file that carries it, so the optional
            // source, locations and defaults travel with it.
            decls: {
                let mut d = vec![
                    decl_of::<nession_protocol::contracts::project::v1::ProjectListPayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectListResponsePayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::Project>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSource>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSessionDefaults>(cfg),
                ];
                d.extend(project_location_decls(cfg));
                d
            },
            request: Some((
                "ProjectListCall",
                nession_protocol::contracts::project::v1::ProjectListPayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectListPayload>,
            )),
            response: Some((
                "ProjectListReply",
                nession_protocol::contracts::project::v1::ProjectListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.get",
            version: 1,
            wires: &["server.project.get"],
            decls: {
                let mut d = vec![
                    decl_of::<nession_protocol::contracts::project::v1::ProjectGetPayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectGetResponsePayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::Project>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSource>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSessionDefaults>(cfg),
                ];
                d.extend(project_location_decls(cfg));
                d
            },
            request: Some((
                "ProjectGetCall",
                nession_protocol::contracts::project::v1::ProjectGetPayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectGetPayload>,
            )),
            response: Some((
                "ProjectGetReply",
                nession_protocol::contracts::project::v1::ProjectGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.create",
            version: 1,
            wires: &["server.project.create"],
            decls: {
                let mut d = vec![
                    decl_of::<nession_protocol::contracts::project::v1::ProjectCreatePayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectCreateResponsePayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::Project>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSource>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSessionDefaults>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectLocationInput>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectLocationDraft>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::LegacyProjectLocation>(cfg),
                ];
                d.extend(project_location_decls(cfg));
                d
            },
            request: Some((
                "ProjectCreateCall",
                nession_protocol::contracts::project::v1::ProjectCreatePayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectCreatePayload>,
            )),
            response: Some((
                "ProjectCreateReply",
                nession_protocol::contracts::project::v1::ProjectCreateResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::project::v1::ProjectCreateResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.update",
            version: 1,
            wires: &["server.project.update"],
            decls: {
                let mut d = vec![
                    decl_of::<nession_protocol::contracts::project::v1::ProjectUpdatePayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectPatch>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::Project>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSource>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectSessionDefaults>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectLocationInput>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::ProjectLocationDraft>(cfg),
                    decl_of::<nession_protocol::contracts::project::v1::LegacyProjectLocation>(cfg),
                ];
                d.extend(project_location_decls(cfg));
                d
            },
            request: Some((
                "ProjectUpdateCall",
                nession_protocol::contracts::project::v1::ProjectUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectUpdatePayload>,
            )),
            response: Some((
                "ProjectUpdateReply",
                nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload,
                >,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.delete",
            version: 1,
            wires: &["server.project.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::project::v1::ProjectDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::ProjectDeleteResponsePayload>(
                    cfg,
                ),
            ],
            request: Some((
                "ProjectDeleteCall",
                nession_protocol::contracts::project::v1::ProjectDeletePayload::inline,
                schema_of::<nession_protocol::contracts::project::v1::ProjectDeletePayload>,
            )),
            response: Some((
                "ProjectDeleteReply",
                nession_protocol::contracts::project::v1::ProjectDeleteResponsePayload::inline,
                schema_of::<
                    nession_protocol::contracts::project::v1::ProjectDeleteResponsePayload,
                >,
            )),
        },
        // Work V1 (#2541): pure-reference Native Works and M:N Session bindings.
        Unit {
            owner: "core",
            id: "server.work.list",
            version: 1,
            wires: &["server.work.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkListPayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkListResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWork>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWorkStatus>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::LocationCheckoutMode>(cfg),
            ],
            request: Some((
                "WorkListCall",
                nession_protocol::contracts::work::v1::WorkListPayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkListPayload>,
            )),
            response: Some((
                "WorkListReply",
                nession_protocol::contracts::work::v1::WorkListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.get",
            version: 1,
            wires: &["server.work.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkGetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWork>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWorkStatus>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::LocationCheckoutMode>(cfg),
            ],
            request: Some((
                "WorkGetCall",
                nession_protocol::contracts::work::v1::WorkGetPayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkGetPayload>,
            )),
            response: Some((
                "WorkGetReply",
                nession_protocol::contracts::work::v1::WorkGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.create",
            version: 1,
            wires: &["server.work.create"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkCreatePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkCreateResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWork>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWorkStatus>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::LocationCheckoutMode>(cfg),
            ],
            request: Some((
                "WorkCreateCall",
                nession_protocol::contracts::work::v1::WorkCreatePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkCreatePayload>,
            )),
            response: Some((
                "WorkCreateReply",
                nession_protocol::contracts::work::v1::WorkCreateResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkCreateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.update",
            version: 1,
            wires: &["server.work.update"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWork>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::NativeWorkStatus>(cfg),
                decl_of::<nession_protocol::contracts::project::v1::LocationCheckoutMode>(cfg),
            ],
            request: Some((
                "WorkUpdateCall",
                nession_protocol::contracts::work::v1::WorkUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkUpdatePayload>,
            )),
            response: Some((
                "WorkUpdateReply",
                nession_protocol::contracts::work::v1::WorkUpdateResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.delete",
            version: 1,
            wires: &["server.work.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkDeleteResponsePayload>(cfg),
            ],
            request: Some((
                "WorkDeleteCall",
                nession_protocol::contracts::work::v1::WorkDeletePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkDeletePayload>,
            )),
            response: Some((
                "WorkDeleteReply",
                nession_protocol::contracts::work::v1::WorkDeleteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.binding.list",
            version: 1,
            wires: &["server.work.binding.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingListPayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::work::v1::WorkSessionBinding>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkRefKind>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkRelationState>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkDispatchMeta>(cfg),
            ],
            request: Some((
                "WorkBindingListCall",
                nession_protocol::contracts::work::v1::WorkBindingListPayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingListPayload>,
            )),
            response: Some((
                "WorkBindingListReply",
                nession_protocol::contracts::work::v1::WorkBindingListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.binding.create",
            version: 1,
            wires: &["server.work.binding.create"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingCreatePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::work::v1::WorkSessionBinding>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkRefKind>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkRelationState>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkDispatchMeta>(cfg),
            ],
            request: Some((
                "WorkBindingCreateCall",
                nession_protocol::contracts::work::v1::WorkBindingCreatePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingCreatePayload>,
            )),
            response: Some((
                "WorkBindingCreateReply",
                nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.binding.update",
            version: 1,
            wires: &["server.work.binding.update"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingUpdatePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::work::v1::WorkSessionBinding>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkRefKind>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkRelationState>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkDispatchMeta>(cfg),
            ],
            request: Some((
                "WorkBindingUpdateCall",
                nession_protocol::contracts::work::v1::WorkBindingUpdatePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingUpdatePayload>,
            )),
            response: Some((
                "WorkBindingUpdateReply",
                nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.work.binding.delete",
            version: 1,
            wires: &["server.work.binding.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload>(
                    cfg,
                ),
            ],
            request: Some((
                "WorkBindingDeleteCall",
                nession_protocol::contracts::work::v1::WorkBindingDeletePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingDeletePayload>,
            )),
            response: Some((
                "WorkBindingDeleteReply",
                nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload::inline,
                schema_of::<nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload>,
            )),
        },
        // Global EROFS Image Manager (#3022). The descriptor is self-contained:
        // its source, packaging and status travel with every reply.
        Unit {
            owner: "core",
            id: "server.image.build",
            version: 1,
            wires: &["server.image.build"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageStatus>(cfg),
            ],
            request: Some((
                "ImageBuildCall",
                nession_protocol::contracts::image::v1::ImageBuildPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildPayload>,
            )),
            response: Some((
                "ImageBuildReply",
                nession_protocol::contracts::image::v1::ImageBuildResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildResponsePayload>,
            )),
        },
        // LEGACY / SUPERSEDED (#5791): superseded by `server.image.library.list`.
        // Retained only for historical backward compatibility with older clients.
        Unit {
            owner: "core",
            id: "server.image.list",
            version: 1,
            wires: &["server.image.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageListPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageListResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageStatus>(cfg),
            ],
            request: Some((
                "ImageListCall",
                nession_protocol::contracts::image::v1::ImageListPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageListPayload>,
            )),
            response: Some((
                "ImageListReply",
                nession_protocol::contracts::image::v1::ImageListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageListResponsePayload>,
            )),
        },
        // LEGACY / SUPERSEDED (#5791): superseded by `server.image.library.get`.
        // Retained only for historical backward compatibility with older clients.
        Unit {
            owner: "core",
            id: "server.image.get",
            version: 1,
            wires: &["server.image.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageGetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageStatus>(cfg),
            ],
            request: Some((
                "ImageGetCall",
                nession_protocol::contracts::image::v1::ImageGetPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageGetPayload>,
            )),
            response: Some((
                "ImageGetReply",
                nession_protocol::contracts::image::v1::ImageGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageGetResponsePayload>,
            )),
        },
        // Server Catalog Library and mutable Tag lifecycle (#3799, #5791). The
        // Library reads project Manifest/Index identity, representation,
        // closure and known reference impact; Tag mutations are CAS-guarded
        // logical references and never delete CAS bytes.
        Unit {
            owner: "core",
            id: "server.image.library.get",
            version: 1,
            wires: &["server.image.library.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryEntry>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullStorageMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSourceKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionAuthMode>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryLayer>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageReferenceImpact>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageStatus>(cfg),
            ],
            request: Some((
                "ImageLibraryGetCall",
                nession_protocol::contracts::image::v1::ImageLibraryGetPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageLibraryGetPayload>,
            )),
            response: Some((
                "ImageLibraryGetReply",
                nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.library.list",
            version: 1,
            wires: &["server.image.library.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryListPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryEntry>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullStorageMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSourceKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionAuthMode>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageLibraryLayer>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageReferenceImpact>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageStatus>(cfg),
            ],
            request: Some((
                "ImageLibraryListCall",
                nession_protocol::contracts::image::v1::ImageLibraryListPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageLibraryListPayload>,
            )),
            response: Some((
                "ImageLibraryListReply",
                nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.tag.set",
            version: 1,
            wires: &["server.image.tag.set"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageTagSetPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageTagSetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageTagUpdate>(cfg),
            ],
            request: Some((
                "ImageTagSetCall",
                nession_protocol::contracts::image::v1::ImageTagSetPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageTagSetPayload>,
            )),
            response: Some((
                "ImageTagSetReply",
                nession_protocol::contracts::image::v1::ImageTagSetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageTagSetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.tag.remove",
            version: 1,
            wires: &["server.image.tag.remove"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageTagRemovePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageTagRemoveResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageReferenceImpact>(cfg),
            ],
            request: Some((
                "ImageTagRemoveCall",
                nession_protocol::contracts::image::v1::ImageTagRemovePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageTagRemovePayload>,
            )),
            response: Some((
                "ImageTagRemoveReply",
                nession_protocol::contracts::image::v1::ImageTagRemoveResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageTagRemoveResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.impact.get",
            version: 1,
            wires: &["server.image.impact.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageImpactPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageImpactResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageReferenceImpact>(cfg),
            ],
            request: Some((
                "ImageImpactGetCall",
                nession_protocol::contracts::image::v1::ImageImpactPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageImpactPayload>,
            )),
            response: Some((
                "ImageImpactGetReply",
                nession_protocol::contracts::image::v1::ImageImpactResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageImpactResponsePayload>,
            )),
        },
        // Asynchronous directory-backed build lifecycle (#3334). The legacy
        // `server.image.build` v1 above stays the synchronous compatibility
        // path; these units submit, observe, cancel and retry the same durable
        // build record without holding the request open.
        Unit {
            owner: "core",
            id: "server.image.build.submit",
            version: 1,
            wires: &["server.image.build.submit"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildSubmitPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildSubmitResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildAttempt>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildProgress>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStage>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStatus>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
            ],
            request: Some((
                "ImageBuildSubmitCall",
                nession_protocol::contracts::image::v1::ImageBuildSubmitPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildSubmitPayload>,
            )),
            response: Some((
                "ImageBuildSubmitReply",
                nession_protocol::contracts::image::v1::ImageBuildSubmitResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildSubmitResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.build.get",
            version: 1,
            wires: &["server.image.build.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildGetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildAttempt>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildProgress>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStage>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStatus>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
            ],
            request: Some((
                "ImageBuildGetCall",
                nession_protocol::contracts::image::v1::ImageBuildGetPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildGetPayload>,
            )),
            response: Some((
                "ImageBuildGetReply",
                nession_protocol::contracts::image::v1::ImageBuildGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.build.list",
            version: 1,
            wires: &["server.image.build.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildListPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildListResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildAttempt>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildProgress>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStage>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStatus>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildSourceKind>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
            ],
            request: Some((
                "ImageBuildListCall",
                nession_protocol::contracts::image::v1::ImageBuildListPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildListPayload>,
            )),
            response: Some((
                "ImageBuildListReply",
                nession_protocol::contracts::image::v1::ImageBuildListResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.build.cancel",
            version: 1,
            wires: &["server.image.build.cancel"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildCancelPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildCancelResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildAttempt>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildProgress>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStage>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStatus>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
            ],
            request: Some((
                "ImageBuildCancelCall",
                nession_protocol::contracts::image::v1::ImageBuildCancelPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildCancelPayload>,
            )),
            response: Some((
                "ImageBuildCancelReply",
                nession_protocol::contracts::image::v1::ImageBuildCancelResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildCancelResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.build.retry",
            version: 1,
            wires: &["server.image.build.retry"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildRetryPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildRetryResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildDescriptor>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildAttempt>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildProgress>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStage>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageBuildStatus>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeSource>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImageComposeRepresentation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePackaging>(cfg),
            ],
            request: Some((
                "ImageBuildRetryCall",
                nession_protocol::contracts::image::v1::ImageBuildRetryPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildRetryPayload>,
            )),
            response: Some((
                "ImageBuildRetryReply",
                nession_protocol::contracts::image::v1::ImageBuildRetryResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImageBuildRetryResponsePayload>,
            )),
        },
        // OCI Distribution Registry Pull (#4887).
        Unit {
            owner: "core",
            id: "server.image.pull.resolve",
            version: 1,
            wires: &["server.image.pull.resolve"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImagePullResolvePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullResolution>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullErrorKind>(cfg),
            ],
            request: Some((
                "ImagePullResolveCall",
                nession_protocol::contracts::image::v1::ImagePullResolvePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullResolvePayload>,
            )),
            response: Some((
                "ImagePullResolveReply",
                nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.pull.submit",
            version: 1,
            wires: &["server.image.pull.submit"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImagePullSubmitPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullOperation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullStorageMode>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullPhase>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullErrorKind>(cfg),
            ],
            request: Some((
                "ImagePullSubmitCall",
                nession_protocol::contracts::image::v1::ImagePullSubmitPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullSubmitPayload>,
            )),
            response: Some((
                "ImagePullSubmitReply",
                nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.pull.get",
            version: 1,
            wires: &["server.image.pull.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImagePullGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullGetResponsePayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullOperation>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullStorageMode>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullPhase>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullErrorKind>(cfg),
            ],
            request: Some((
                "ImagePullGetCall",
                nession_protocol::contracts::image::v1::ImagePullGetPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullGetPayload>,
            )),
            response: Some((
                "ImagePullGetReply",
                nession_protocol::contracts::image::v1::ImagePullGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.image.pull.policy.get",
            version: 1,
            wires: &["server.image.pull.policy.get"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ImagePullPolicyGetPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullPolicySummary>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::ImagePullErrorKind>(cfg),
            ],
            request: Some((
                "ImagePullPolicyGetCall",
                nession_protocol::contracts::image::v1::ImagePullPolicyGetPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullPolicyGetPayload>,
            )),
            response: Some((
                "ImagePullPolicyGetReply",
                nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.terminal.output.applied",
            version: 1,
            wires: &["agent.terminal.output.applied"],
            // One-way parser cursor submission. The Agent validates the
            // current socket/subscriber generation and updates only the
            // peer's cursor; no input acknowledgement or credit is inferred.
            //
            // The two declarations beside the request are the #2877 seam, not
            // this unit's reply: `TerminalOutputProgressPayload` is the
            // payload of the response-less `client.terminal.output.progress`
            // notification, and `TerminalReconcileRequiredPayload` is the
            // Agent's exception-only `agent.terminal.reconcile-required`
            // notice. A `decl` is a shape, and neither advertises an
            // operation.
            decls: vec![
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalOutputAppliedPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalOutputProgressPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalReconcileReason>(cfg),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalReconcileAction>(cfg),
                decl_of::<
                    nession_protocol::contracts::terminal::v1::TerminalReconcileRequiredPayload,
                >(cfg),
            ],
            request: Some((
                "TerminalOutputAppliedCall",
                nession_protocol::contracts::terminal::v1::TerminalOutputAppliedPayload::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalOutputAppliedPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.terminal.input",
            version: 1,
            wires: &["agent.terminal.input"],
            // One-way, and `response: None` **is** the statement: keystrokes go
            // to the pty and nothing answers them. Verified rather than
            // assumed — under one wire per operation a reply would arrive as
            // `agent.terminal.input` itself, and nothing in the tree sends one.
            // The absence used to be indistinguishable from an unfinished
            // entry, which is what this comment is for.
            // `TerminalInputAckPayload` is declared beside the request even
            // though it is not the request's reply, because it is the *same*
            // seam's second shape: the agent emits it on
            // `agent.terminal.input.ack` (#1307). Declaring it here is what
            // gives the Web a generated type for the notification's payload,
            // and it advertises nothing — a `decl` is a shape, and the
            // notification's wire stays uncarried by any binding, which is
            // what makes it visible to `just check-protocol` as a
            // notification rather than an unanswered operation.
            decls: vec![
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalInputPayload>(cfg),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalInputAckPayload>(cfg),
            ],
            request: Some((
                "TerminalInputCall",
                nession_protocol::contracts::terminal::v1::TerminalInputPayload::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalInputPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.terminal.resize",
            version: 1,
            wires: &["agent.terminal.resize"],
            // One-way: a size change is announced, not answered — a reply would
            // arrive as `agent.terminal.resize` itself, and none is sent. `None`
            // is the model rather than a gap.
            decls: vec![
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalResizePayload>(cfg),
            ],
            request: Some((
                "TerminalResizeCall",
                nession_protocol::contracts::terminal::v1::TerminalResizePayload::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalResizePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.terminal.stream.resume",
            version: 1,
            wires: &["agent.terminal.stream.resume"],
            decls: vec![
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalStreamResumePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalStreamResumeResponse>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalResumeRecovery>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalStreamEventPayload>(
                    cfg,
                ),
            ],
            request: Some((
                "TerminalStreamResumeCall",
                nession_protocol::contracts::terminal::v1::TerminalStreamResumePayload::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalStreamResumePayload>,
            )),
            response: Some((
                "TerminalStreamResumeReply",
                nession_protocol::contracts::terminal::v1::TerminalStreamResumeResponse::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalStreamResumeResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.terminal.control.acquire",
            version: 1,
            wires: &["agent.terminal.control.acquire"],
            decls: vec![
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalControlAcquirePayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::terminal::v1::TerminalControlAcquireResponse>(
                    cfg,
                ),
            ],
            request: Some((
                "TerminalControlAcquireCall",
                nession_protocol::contracts::terminal::v1::TerminalControlAcquirePayload::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalControlAcquirePayload>,
            )),
            response: Some((
                "TerminalControlAcquireReply",
                nession_protocol::contracts::terminal::v1::TerminalControlAcquireResponse::inline,
                schema_of::<nession_protocol::contracts::terminal::v1::TerminalControlAcquireResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.file.list",
            version: 1,
wires: &["agent.file.list"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileListPayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileListResponse>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileEntry>(cfg),
            ],
            request: Some((
                "FileListCall",
                nession_protocol::contracts::file::v1::FileListPayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileListPayload>,
            )),
            response: Some((
                "FileListReply",
                nession_protocol::contracts::file::v1::FileListResponse::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileListResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.directory.list",
            version: 1,
            wires: &["server.agent.directory.list"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::directory::v1::ClientDirectoryListPayload>(cfg),
                    decl_of::<nession_protocol::contracts::directory::v1::DirectoryListResponse>(cfg),
                ];
                decls.extend(directory_decls(cfg));
                decls
            },
            request: Some((
                "DirectoryListCall",
                nession_protocol::contracts::directory::v1::ClientDirectoryListPayload::inline,
                schema_of::<nession_protocol::contracts::directory::v1::ClientDirectoryListPayload>,
            )),
            response: Some((
                "DirectoryListReply",
                nession_protocol::contracts::directory::v1::DirectoryListResponse::inline,
                schema_of::<nession_protocol::contracts::directory::v1::DirectoryListResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.directory.list",
            version: 1,
            wires: &["agent.directory.list"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::directory::v1::AgentDirectoryListPayload>(cfg),
                    decl_of::<nession_protocol::contracts::directory::v1::DirectoryListResponse>(cfg),
                ];
                decls.extend(directory_decls(cfg));
                decls
            },
            request: Some((
                "AgentDirectoryListCall",
                nession_protocol::contracts::directory::v1::AgentDirectoryListPayload::inline,
                schema_of::<nession_protocol::contracts::directory::v1::AgentDirectoryListPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.file.read",
            version: 1,
wires: &["agent.file.read"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileReadPayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileData>(cfg),
            ],
            request: Some((
                "FileReadCall",
                nession_protocol::contracts::file::v1::FileReadPayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileReadPayload>,
            )),
            response: Some((
                "FileReadReply",
                nession_protocol::contracts::file::v1::FileData::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileData>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.file.write",
            version: 1,
wires: &["agent.file.write"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileWritePayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileWriteResponse>(cfg),
            ],
            request: Some((
                "FileWriteCall",
                nession_protocol::contracts::file::v1::FileWritePayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileWritePayload>,
            )),
            response: Some((
                "FileWriteReply",
                nession_protocol::contracts::file::v1::FileWriteResponse::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileWriteResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.file.delete",
            version: 1,
wires: &["agent.file.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileMutationResponse>(cfg),
            ],
            request: Some((
                "FileDeleteCall",
                nession_protocol::contracts::file::v1::FileDeletePayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileDeletePayload>,
            )),
            response: Some((
                "FileDeleteReply",
                nession_protocol::contracts::file::v1::FileMutationResponse::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileMutationResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.file.create-dir",
            version: 1,
wires: &["agent.file.create-dir"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileCreateDirPayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileMutationResponse>(cfg),
            ],
            request: Some((
                "FileCreateDirCall",
                nession_protocol::contracts::file::v1::FileCreateDirPayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileCreateDirPayload>,
            )),
            response: Some((
                "FileCreateDirReply",
                nession_protocol::contracts::file::v1::FileMutationResponse::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileMutationResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.file.rename",
            version: 1,
wires: &["agent.file.rename"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileRenamePayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileRenameResponse>(cfg),
            ],
            request: Some((
                "FileRenameCall",
                nession_protocol::contracts::file::v1::FileRenamePayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileRenamePayload>,
            )),
            response: Some((
                "FileRenameReply",
                nession_protocol::contracts::file::v1::FileRenameResponse::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileRenameResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.file.cwd",
            version: 1,
wires: &["agent.file.cwd"],
            decls: vec![
                decl_of::<nession_protocol::contracts::file::v1::FileCwdPayload>(cfg),
                decl_of::<nession_protocol::contracts::file::v1::FileCwdResponse>(cfg),
            ],
            request: Some((
                "FileCwdCall",
                nession_protocol::contracts::file::v1::FileCwdPayload::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileCwdPayload>,
            )),
            response: Some((
                "FileCwdReply",
                nession_protocol::contracts::file::v1::FileCwdResponse::inline,
                schema_of::<nession_protocol::contracts::file::v1::FileCwdResponse>,
            )),
        },
        // ── Sandbox context capability (#3124) ──
        //
        // Client units carry the Web-safe draft and the typed observation; the
        // Agent units are request-only because every answer travels on
        // `server.agent.command-response` (the request shape is still owned
        // here, so the two sides cannot disagree about it).
        Unit {
            owner: "core",
            id: "server.session.sandbox.context",
            version: 1,
            wires: &["server.session.sandbox.context"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxContextPayload>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SandboxContextResponse>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "SessionSandboxContextCall",
                nession_protocol::contracts::session::v1::ClientSessionSandboxContextPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxContextPayload>,
            )),
            response: Some((
                "SessionSandboxContextReply",
                nession_protocol::contracts::session::v1::SandboxContextResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SandboxContextResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.sandbox.context",
            version: 1,
            wires: &["agent.session.sandbox.context"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxContextPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "ServerSessionSandboxContextCall",
                nession_protocol::contracts::session::v1::ServerSessionSandboxContextPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxContextPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.sandbox.image-prepare",
            version: 1,
            wires: &["server.session.sandbox.image-prepare"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxImagePreparePayload>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SandboxImagePrepareIntent>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SandboxImagePrepareResponse>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "SessionSandboxImagePrepareCall",
                nession_protocol::contracts::session::v1::ClientSessionSandboxImagePreparePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxImagePreparePayload>,
            )),
            response: Some((
                "SessionSandboxImagePrepareReply",
                nession_protocol::contracts::session::v1::SandboxImagePrepareResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SandboxImagePrepareResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.sandbox.image-prepare",
            version: 1,
            wires: &["agent.session.sandbox.image-prepare"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxImagePreparePayload>(cfg),
                    decl_of::<nession_protocol::contracts::session::v1::SandboxImagePrepareIntent>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "ServerSessionSandboxImagePrepareCall",
                nession_protocol::contracts::session::v1::ServerSessionSandboxImagePreparePayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxImagePreparePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.sandbox.preflight",
            version: 1,
            wires: &["server.session.sandbox.preflight"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxPreflightPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "SessionSandboxPreflightCall",
                nession_protocol::contracts::session::v1::ClientSessionSandboxPreflightPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxPreflightPayload>,
            )),
            response: Some((
                "SessionSandboxPreflightReply",
                nession_protocol::contracts::sandbox::v1::SandboxPreflightResult::inline,
                schema_of::<nession_protocol::contracts::sandbox::v1::SandboxPreflightResult>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.sandbox.preflight",
            version: 1,
            wires: &["agent.session.sandbox.preflight"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxPreflightPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "ServerSessionSandboxPreflightCall",
                nession_protocol::contracts::session::v1::ServerSessionSandboxPreflightPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxPreflightPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.sandbox.enter",
            version: 1,
            wires: &["server.session.sandbox.enter"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxEnterPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "SessionSandboxEnterCall",
                nession_protocol::contracts::session::v1::ClientSessionSandboxEnterPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxEnterPayload>,
            )),
            response: Some((
                "SessionSandboxEnterReply",
                nession_protocol::contracts::sandbox::v1::SandboxActionResult::inline,
                schema_of::<nession_protocol::contracts::sandbox::v1::SandboxActionResult>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.sandbox.enter",
            version: 1,
            wires: &["agent.session.sandbox.enter"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxEnterPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "ServerSessionSandboxEnterCall",
                nession_protocol::contracts::session::v1::ServerSessionSandboxEnterPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxEnterPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.sandbox.return-to-native",
            version: 1,
            wires: &["server.session.sandbox.return-to-native"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxReturnPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "SessionSandboxReturnCall",
                nession_protocol::contracts::session::v1::ClientSessionSandboxReturnPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxReturnPayload>,
            )),
            response: Some((
                "SessionSandboxReturnReply",
                nession_protocol::contracts::sandbox::v1::SandboxActionResult::inline,
                schema_of::<nession_protocol::contracts::sandbox::v1::SandboxActionResult>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.sandbox.return-to-native",
            version: 1,
            wires: &["agent.session.sandbox.return-to-native"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxReturnPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "ServerSessionSandboxReturnCall",
                nession_protocol::contracts::session::v1::ServerSessionSandboxReturnPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxReturnPayload>,
            )),
            response: None,
        },
        // Session-scoped EROFS Image mounts & observation (#4887).
        Unit {
            owner: "core",
            id: "server.session.image.mount",
            version: 1,
            wires: &["server.session.image.mount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionImageMountPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountResult>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountEnvApplyState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountEnvActivationResult>(cfg),
            ],
            request: Some((
                "SessionImageMountCall",
                nession_protocol::contracts::session::v1::ClientSessionImageMountPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionImageMountPayload>,
            )),
            response: Some((
                "SessionImageMountReply",
                nession_protocol::contracts::session::v1::SessionImageMountResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionImageMountResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.image.mount",
            version: 1,
            wires: &["agent.session.image.mount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionImageMountPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::ManagedImageGrant>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedImageRole>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedImageObjectGrant>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSourceKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionAuthMode>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountResult>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountEnvApplyState>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountEnvActivationResult>(cfg),
            ],
            request: Some((
                "ServerSessionImageMountCall",
                nession_protocol::contracts::session::v1::ServerSessionImageMountPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionImageMountPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.image.unmount",
            version: 1,
            wires: &["server.session.image.unmount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageUnmountResponse>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(
                    cfg,
                ),
            ],
            request: Some((
                "SessionImageUnmountCall",
                nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload>,
            )),
            response: Some((
                "SessionImageUnmountReply",
                nession_protocol::contracts::session::v1::SessionImageUnmountResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionImageUnmountResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.image.unmount",
            version: 1,
            wires: &["agent.session.image.unmount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionImageUnmountPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageUnmountResponse>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(
                    cfg,
                ),
            ],
            request: Some((
                "ServerSessionImageUnmountCall",
                nession_protocol::contracts::session::v1::ServerSessionImageUnmountPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionImageUnmountPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.image.mounts",
            version: 1,
            wires: &["server.session.image.mounts"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountsResponse>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageUse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountRole>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageAccessScope>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageAccessibility>(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::SessionImageObservationCompleteness,
                >(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "SessionImageMountsCall",
                nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload>,
            )),
            response: Some((
                "SessionImageMountsReply",
                nession_protocol::contracts::session::v1::SessionImageMountsResponse::inline,
                schema_of::<nession_protocol::contracts::session::v1::SessionImageMountsResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.image.mounts",
            version: 1,
            wires: &["agent.session.image.mounts"],
            decls: vec![
                decl_of::<nession_protocol::contracts::session::v1::ServerSessionImageMountsPayload>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountsResponse>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageUse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountRole>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageAccessScope>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageAccessibility>(cfg),
                decl_of::<
                    nession_protocol::contracts::session::v1::SessionImageObservationCompleteness,
                >(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(
                    cfg,
                ),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "ServerSessionImageMountsCall",
                nession_protocol::contracts::session::v1::ServerSessionImageMountsPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionImageMountsPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.image.mount",
            version: 1,
            wires: &["server.agent.image.mount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ClientAgentImageMountPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageMountResponse>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageMountResult>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "AgentImageMountCall",
                nession_protocol::contracts::image::v1::ClientAgentImageMountPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ClientAgentImageMountPayload>,
            )),
            response: Some((
                "AgentImageMountReply",
                nession_protocol::contracts::image::v1::AgentImageMountResponse::inline,
                schema_of::<nession_protocol::contracts::image::v1::AgentImageMountResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.image.mount",
            version: 1,
            wires: &["agent.image.mount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ServerAgentImageMountPayload>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedImageGrant>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedImageRole>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ManagedImageObjectGrant>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSource>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionSourceKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::ImageDistributionAuthMode>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageMountResponse>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageMountResult>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "ServerAgentImageMountCall",
                nession_protocol::contracts::image::v1::ServerAgentImageMountPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ServerAgentImageMountPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.image.unmount",
            version: 1,
            wires: &["server.agent.image.unmount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageUnmountResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
            ],
            request: Some((
                "AgentImageUnmountCall",
                nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload>,
            )),
            response: Some((
                "AgentImageUnmountReply",
                nession_protocol::contracts::image::v1::AgentImageUnmountResponse::inline,
                schema_of::<nession_protocol::contracts::image::v1::AgentImageUnmountResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.image.unmount",
            version: 1,
            wires: &["agent.image.unmount"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageUnmountResponse>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
            ],
            request: Some((
                "ServerAgentImageUnmountCall",
                nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.image.mounts",
            version: 1,
            wires: &["server.agent.image.mounts"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ClientAgentImageMountsPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageMountsResponse>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageBindingView>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentPhysicalMountView>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageObservationCompleteness>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "AgentImageMountsCall",
                nession_protocol::contracts::image::v1::ClientAgentImageMountsPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ClientAgentImageMountsPayload>,
            )),
            response: Some((
                "AgentImageMountsReply",
                nession_protocol::contracts::image::v1::AgentImageMountsResponse::inline,
                schema_of::<nession_protocol::contracts::image::v1::AgentImageMountsResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.image.mounts",
            version: 1,
            wires: &["agent.image.mounts"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ServerAgentImageMountsPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageMountsResponse>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageBindingView>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentPhysicalMountView>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageObservationCompleteness>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountLifecycle>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "ServerAgentImageMountsCall",
                nession_protocol::contracts::image::v1::ServerAgentImageMountsPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ServerAgentImageMountsPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.agent.image.operation",
            version: 1,
            wires: &["server.agent.image.operation"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ClientAgentImageOperationPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageOperationResponse>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageOperationView>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "AgentImageOperationCall",
                nession_protocol::contracts::image::v1::ClientAgentImageOperationPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ClientAgentImageOperationPayload>,
            )),
            response: Some((
                "AgentImageOperationReply",
                nession_protocol::contracts::image::v1::AgentImageOperationResponse::inline,
                schema_of::<nession_protocol::contracts::image::v1::AgentImageOperationResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.image.operation",
            version: 1,
            wires: &["agent.image.operation"],
            decls: vec![
                decl_of::<nession_protocol::contracts::image::v1::ServerAgentImageOperationPayload>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageOperationResponse>(cfg),
                decl_of::<nession_protocol::contracts::image::v1::AgentImageOperationView>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::SessionImageMountErrorKind>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountOwnerType>(cfg),
                decl_of::<nession_protocol::contracts::session::v1::MountObservedState>(cfg),
            ],
            request: Some((
                "ServerAgentImageOperationCall",
                nession_protocol::contracts::image::v1::ServerAgentImageOperationPayload::inline,
                schema_of::<nession_protocol::contracts::image::v1::ServerAgentImageOperationPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.workspace.list",
            version: 1,
            wires: &["server.workspace.list"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::workspace::v1::ClientWorkspaceListPayload>(cfg),
                    decl_of::<nession_protocol::contracts::workspace::v1::WorkspaceListResponse>(cfg),
                ];
                decls.extend(workspace_decls(cfg));
                decls
            },
            request: Some((
                "WorkspaceListCall",
                nession_protocol::contracts::workspace::v1::ClientWorkspaceListPayload::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::ClientWorkspaceListPayload>,
            )),
            response: Some((
                "WorkspaceListReply",
                nession_protocol::contracts::workspace::v1::WorkspaceListResponse::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::WorkspaceListResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.workspace.create",
            version: 1,
            wires: &["server.workspace.create"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::workspace::v1::ClientWorkspaceCreatePayload>(cfg),
                    decl_of::<nession_protocol::contracts::workspace::v1::WorkspaceCreateResponse>(cfg),
                ];
                decls.extend(workspace_decls(cfg));
                decls
            },
            request: Some((
                "WorkspaceCreateCall",
                nession_protocol::contracts::workspace::v1::ClientWorkspaceCreatePayload::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::ClientWorkspaceCreatePayload>,
            )),
            response: Some((
                "WorkspaceCreateReply",
                nession_protocol::contracts::workspace::v1::WorkspaceCreateResponse::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::WorkspaceCreateResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.workspace.delete",
            version: 1,
            wires: &["server.workspace.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::workspace::v1::ClientWorkspaceDeletePayload>(cfg),
                decl_of::<nession_protocol::contracts::workspace::v1::WorkspaceDeleteResponse>(cfg),
            ],
            request: Some((
                "WorkspaceDeleteCall",
                nession_protocol::contracts::workspace::v1::ClientWorkspaceDeletePayload::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::ClientWorkspaceDeletePayload>,
            )),
            response: Some((
                "WorkspaceDeleteReply",
                nession_protocol::contracts::workspace::v1::WorkspaceDeleteResponse::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::WorkspaceDeleteResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.workspace.list",
            version: 1,
            wires: &["agent.workspace.list"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::workspace::v1::ServerWorkspaceListPayload>(cfg),
                ];
                decls.extend(workspace_decls(cfg));
                decls
            },
            request: Some((
                "AgentWorkspaceListCall",
                nession_protocol::contracts::workspace::v1::ServerWorkspaceListPayload::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::ServerWorkspaceListPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.workspace.create",
            version: 1,
            wires: &["agent.workspace.create"],
            decls: vec![
                decl_of::<nession_protocol::contracts::workspace::v1::ServerWorkspaceCreatePayload>(cfg),
            ],
            request: Some((
                "AgentWorkspaceCreateCall",
                nession_protocol::contracts::workspace::v1::ServerWorkspaceCreatePayload::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::ServerWorkspaceCreatePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.workspace.delete",
            version: 1,
            wires: &["agent.workspace.delete"],
            decls: vec![
                decl_of::<nession_protocol::contracts::workspace::v1::ServerWorkspaceDeletePayload>(cfg),
            ],
            request: Some((
                "AgentWorkspaceDeleteCall",
                nession_protocol::contracts::workspace::v1::ServerWorkspaceDeletePayload::inline,
                schema_of::<nession_protocol::contracts::workspace::v1::ServerWorkspaceDeletePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.session.sandbox.focus",
            version: 1,
            wires: &["server.session.sandbox.focus"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxFocusPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "SessionSandboxFocusCall",
                nession_protocol::contracts::session::v1::ClientSessionSandboxFocusPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ClientSessionSandboxFocusPayload>,
            )),
            response: Some((
                "SessionSandboxFocusReply",
                nession_protocol::contracts::sandbox::v1::SandboxActionResult::inline,
                schema_of::<nession_protocol::contracts::sandbox::v1::SandboxActionResult>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.session.sandbox.focus",
            version: 1,
            wires: &["agent.session.sandbox.focus"],
            decls: {
                let mut decls = vec![
                    decl_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxFocusPayload>(cfg),
                ];
                decls.extend(sandbox_capability_decls(cfg));
                decls
            },
            request: Some((
                "ServerSessionSandboxFocusCall",
                nession_protocol::contracts::session::v1::ServerSessionSandboxFocusPayload::inline,
                schema_of::<nession_protocol::contracts::session::v1::ServerSessionSandboxFocusPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "github",
            id: "github.repository",
            version: 1,
            wires: &["github.repository"],
            decls: vec![
                decl_of::<nession_github::protocol::repository::v1::RepositoryRequestV1>(cfg),
                decl_of::<nession_github::protocol::repository::v1::RepositoryOkV1>(cfg),
                decl_of::<nession_github::protocol::repository::v1::RepositoryStateV1>(cfg),
                decl_of::<nession_github::protocol::GithubRepositoryRefV1>(cfg),
                decl_of::<nession_github::protocol::GithubRemoteChoiceV1>(cfg),
                decl_of::<nession_github::protocol::SessionTargetV1>(cfg),
                decl_of::<nession_github::protocol::GithubErrorCodeV1>(cfg),
            ],
            request: Some((
                "RepositoryRequest",
                nession_github::protocol::repository::v1::RepositoryRequestV1::inline,
                schema_of::<nession_github::protocol::repository::v1::RepositoryRequestV1>,
            )),
            response: Some((
                "RepositoryResponse",
                nession_github::protocol::repository::v1::RepositoryResponseV1::inline,
                schema_of::<nession_github::protocol::repository::v1::RepositoryResponseV1>,
            )),
        },
        Unit {
            owner: "github",
            id: "github.issues",
            version: 1,
            wires: &["github.issues"],
            decls: vec![
                decl_of::<nession_github::protocol::issues::v1::IssuesRequestV1>(cfg),
                decl_of::<nession_github::protocol::issues::v1::IssuesOkV1>(cfg),
                decl_of::<nession_github::protocol::issues::v1::GithubIssueSummaryV1>(cfg),
                decl_of::<nession_github::protocol::issues::v1::IssueStateFilterV1>(cfg),
                decl_of::<nession_github::protocol::GithubLabelV1>(cfg),
                decl_of::<nession_github::protocol::GithubUserV1>(cfg),
                decl_of::<nession_github::protocol::GithubRepositoryRefV1>(cfg),
                decl_of::<nession_github::protocol::SessionTargetV1>(cfg),
                decl_of::<nession_github::protocol::GithubErrorCodeV1>(cfg),
            ],
            request: Some((
                "IssuesRequest",
                nession_github::protocol::issues::v1::IssuesRequestV1::inline,
                schema_of::<nession_github::protocol::issues::v1::IssuesRequestV1>,
            )),
            response: Some((
                "IssuesResponse",
                nession_github::protocol::issues::v1::IssuesResponseV1::inline,
                schema_of::<nession_github::protocol::issues::v1::IssuesResponseV1>,
            )),
        },
        Unit {
            owner: "github",
            id: "github.issue-detail",
            version: 1,
            wires: &["github.issue-detail"],
            decls: vec![
                decl_of::<nession_github::protocol::issue_detail::v1::IssueDetailRequestV1>(cfg),
                decl_of::<nession_github::protocol::issue_detail::v1::IssueDetailOkV1>(cfg),
                decl_of::<nession_github::protocol::issue_detail::v1::GithubIssueDetailV1>(cfg),
                decl_of::<nession_github::protocol::GithubLabelV1>(cfg),
                decl_of::<nession_github::protocol::GithubUserV1>(cfg),
                decl_of::<nession_github::protocol::GithubRepositoryRefV1>(cfg),
                decl_of::<nession_github::protocol::SessionTargetV1>(cfg),
                decl_of::<nession_github::protocol::GithubErrorCodeV1>(cfg),
            ],
            request: Some((
                "IssueDetailRequest",
                nession_github::protocol::issue_detail::v1::IssueDetailRequestV1::inline,
                schema_of::<nession_github::protocol::issue_detail::v1::IssueDetailRequestV1>,
            )),
            response: Some((
                "IssueDetailResponse",
                nession_github::protocol::issue_detail::v1::IssueDetailResponseV1::inline,
                schema_of::<nession_github::protocol::issue_detail::v1::IssueDetailResponseV1>,
            )),
        },
        Unit {
            owner: "github",
            id: "github.pull-requests",
            version: 1,
            wires: &["github.pull-requests"],
            decls: vec![
                decl_of::<nession_github::protocol::pull_requests::v1::PullRequestsRequestV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::PullRequestsOkV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::GithubPullRequestSummaryV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::GithubHeadRefV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::GithubBaseRefV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::BranchRelationV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::PullRequestStateFilterV1>(cfg),
                decl_of::<nession_github::protocol::GithubUserV1>(cfg),
                decl_of::<nession_github::protocol::GithubRepositoryRefV1>(cfg),
                decl_of::<nession_github::protocol::SessionTargetV1>(cfg),
                decl_of::<nession_github::protocol::GithubErrorCodeV1>(cfg),
            ],
            request: Some((
                "PullRequestsRequest",
                nession_github::protocol::pull_requests::v1::PullRequestsRequestV1::inline,
                schema_of::<nession_github::protocol::pull_requests::v1::PullRequestsRequestV1>,
            )),
            response: Some((
                "PullRequestsResponse",
                nession_github::protocol::pull_requests::v1::PullRequestsResponseV1::inline,
                schema_of::<nession_github::protocol::pull_requests::v1::PullRequestsResponseV1>,
            )),
        },
        Unit {
            owner: "github",
            id: "github.pull-request-detail",
            version: 1,
            wires: &["github.pull-request-detail"],
            decls: vec![
                decl_of::<nession_github::protocol::pull_request_detail::v1::PullRequestDetailRequestV1>(cfg),
                decl_of::<nession_github::protocol::pull_request_detail::v1::PullRequestDetailOkV1>(cfg),
                decl_of::<nession_github::protocol::pull_request_detail::v1::GithubPullRequestDetailV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::GithubHeadRefV1>(cfg),
                decl_of::<nession_github::protocol::pull_requests::v1::GithubBaseRefV1>(cfg),
                decl_of::<nession_github::protocol::GithubUserV1>(cfg),
                decl_of::<nession_github::protocol::GithubRepositoryRefV1>(cfg),
                decl_of::<nession_github::protocol::SessionTargetV1>(cfg),
                decl_of::<nession_github::protocol::GithubErrorCodeV1>(cfg),
            ],
            request: Some((
                "PullRequestDetailRequest",
                nession_github::protocol::pull_request_detail::v1::PullRequestDetailRequestV1::inline,
                schema_of::<nession_github::protocol::pull_request_detail::v1::PullRequestDetailRequestV1>,
            )),
            response: Some((
                "PullRequestDetailResponse",
                nession_github::protocol::pull_request_detail::v1::PullRequestDetailResponseV1::inline,
                schema_of::<nession_github::protocol::pull_request_detail::v1::PullRequestDetailResponseV1>,
            )),
        },
        Unit {
            owner: "github",
            id: "github.workflows",
            version: 1,
            wires: &["github.workflows"],
            decls: vec![
                decl_of::<nession_github::protocol::workflows::v1::WorkflowsRequestV1>(cfg),
                decl_of::<nession_github::protocol::workflows::v1::WorkflowsOkV1>(cfg),
                decl_of::<nession_github::protocol::workflows::v1::GithubWorkflowV1>(cfg),
                decl_of::<nession_github::protocol::workflows::v1::WorkflowRunV1>(cfg),
                decl_of::<nession_github::protocol::workflows::v1::WorkflowRunStatusV1>(cfg),
                decl_of::<nession_github::protocol::workflows::v1::WorkflowStateV1>(cfg),
                decl_of::<nession_github::protocol::workflows::v1::RunScopeV1>(cfg),
                decl_of::<nession_github::protocol::GithubRepositoryRefV1>(cfg),
                decl_of::<nession_github::protocol::SessionTargetV1>(cfg),
                decl_of::<nession_github::protocol::GithubErrorCodeV1>(cfg),
            ],
            request: Some((
                "WorkflowsRequest",
                nession_github::protocol::workflows::v1::WorkflowsRequestV1::inline,
                schema_of::<nession_github::protocol::workflows::v1::WorkflowsRequestV1>,
            )),
            response: Some((
                "WorkflowsResponse",
                nession_github::protocol::workflows::v1::WorkflowsResponseV1::inline,
                schema_of::<nession_github::protocol::workflows::v1::WorkflowsResponseV1>,
            )),
        },
        // `agent.keepalive.ping` used to be here — the one unit whose missing
        // half was a *classification* of a wire that already existed
        // (`keepalive.pong`) rather than a missing type. That was the right
        // answer to the wrong question: a ping, a pong and a heartbeat are
        // **control** wires, which are not units at all. Control has no
        // answerer and no emitter — every peer may send one and every peer must
        // handle one — so what the catalog was missing was not a response
        // shape, it was the category. `docs/architecture/protocol.md` is where
        // the three are defined, and `scripts/protocol-gate.mjs` is what holds
        // every runtime to handling all of them.
    ];
    result.extend(chrome_units(cfg));
    result.extend(timer_units(cfg));
    result.extend(worker_units(cfg));
    result.extend(project_location_units(cfg));
    result.extend(agy_account_units(cfg));
    result.extend(skills_units(cfg));
    result.extend(mcp_config_units(cfg));
    result.extend(memory_units(cfg));
    result
}

/// Timer definition, placement, tombstone, and reconcile units (#3807).
fn timer_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::telemetry::v1 as telemetry;
    use nession_protocol::contracts::timer::v1 as timer;
    let common_decls = || {
        vec![
            decl_of::<timer::TimerErrorKind>(cfg),
            decl_of::<timer::TimerOwner>(cfg),
            decl_of::<timer::TimerSchedule>(cfg),
            decl_of::<timer::TimerExecutorBinding>(cfg),
            decl_of::<timer::TimerPlacementPolicy>(cfg),
            decl_of::<nession_protocol::contracts::project::v1::LocationCheckoutMode>(cfg),
            decl_of::<timer::TimerConnectivityMode>(cfg),
            decl_of::<timer::TimerOverlapPolicy>(cfg),
            decl_of::<timer::TimerMissedSlotPolicy>(cfg),
            decl_of::<timer::TimerMissingTargetPolicy>(cfg),
            decl_of::<timer::TimerExecutionPolicy>(cfg),
            decl_of::<timer::TimerDeploymentStatus>(cfg),
            decl_of::<timer::TimerDefinition>(cfg),
            decl_of::<timer::TimerAssignment>(cfg),
            decl_of::<timer::TimerTombstone>(cfg),
            decl_of::<timer::TimerObservedEntry>(cfg),
            decl_of::<timer::TimerDesiredItem>(cfg),
            decl_of::<timer::TimerProviderAvailability>(cfg),
            decl_of::<timer::TimerSchedulerProviderInfo>(cfg),
            decl_of::<timer::TimerExecutorSideEffect>(cfg),
            decl_of::<timer::TimerExecutorAvailability>(cfg),
            decl_of::<timer::TimerExecutorKey>(cfg),
            decl_of::<timer::TimerExecutorDescriptor>(cfg),
            decl_of::<timer::TimerRunStatus>(cfg),
            decl_of::<timer::TimerTriggerSource>(cfg),
            decl_of::<timer::TimerExecutionLease>(cfg),
            decl_of::<timer::TimerSessionCleanupStatus>(cfg),
            decl_of::<timer::SessionExecutorMode>(cfg),
            decl_of::<timer::SessionPermissionScope>(cfg),
            decl_of::<timer::SessionCleanupPolicy>(cfg),
            decl_of::<timer::SessionOrigin>(cfg),
            decl_of::<timer::TimerSessionProvenance>(cfg),
            decl_of::<timer::SessionExecutorConfig>(cfg),
            decl_of::<timer::TimerRunRecord>(cfg),
            // Multi-execution contracts (#5771)
            decl_of::<timer::WorkerVersionMode>(cfg),
            decl_of::<timer::WorkerExecutionConfig>(cfg),
            decl_of::<timer::SessionSubmitExecutionConfig>(cfg),
            decl_of::<timer::MaterializedWorkerExecution>(cfg),
            decl_of::<timer::MaterializedExecution>(cfg),
            decl_of::<nession_protocol::contracts::env::v1::EnvSource>(cfg),
            decl_of::<nession_protocol::contracts::env::v1::EnvSnapshot>(cfg),
            decl_of::<nession_protocol::contracts::worker::v1::WorkerWorkRefKind>(cfg),
            decl_of::<nession_protocol::contracts::worker::v1::WorkerWorkRef>(cfg),
            decl_of::<nession_protocol::contracts::worker::v1::WorkerCleanupPolicy>(cfg),
            decl_of::<nession_protocol::contracts::worker::v1::WorkerProviderId>(cfg),
            decl_of::<nession_protocol::contracts::worker::v1::WorkerLaunchMode>(cfg),
            decl_of::<nession_protocol::contracts::worker::v1::WorkerPermissionScope>(cfg),
            decl_of::<nession_protocol::contracts::worker::prompt_composer::ResolvedWorkContext>(
                cfg,
            ),
        ]
    };
    vec![
        Unit {
            owner: "core",
            id: "server.timer.create",
            version: 1,
            wires: &["server.timer.create"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerCreatePayload>(cfg));
                d.push(decl_of::<timer::TimerMutationResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerCreateCall",
                timer::TimerCreatePayload::inline,
                schema_of::<timer::TimerCreatePayload>,
            )),
            response: Some((
                "TimerCreateReply",
                timer::TimerMutationResponsePayload::inline,
                schema_of::<timer::TimerMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.get",
            version: 1,
            wires: &["server.timer.get"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerGetPayload>(cfg));
                d.push(decl_of::<timer::TimerGetResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerGetCall",
                timer::TimerGetPayload::inline,
                schema_of::<timer::TimerGetPayload>,
            )),
            response: Some((
                "TimerGetReply",
                timer::TimerGetResponsePayload::inline,
                schema_of::<timer::TimerGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.list",
            version: 1,
            wires: &["server.timer.list"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerListPayload>(cfg));
                d.push(decl_of::<timer::TimerSummary>(cfg));
                d.push(decl_of::<timer::TimerListResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerListCall",
                timer::TimerListPayload::inline,
                schema_of::<timer::TimerListPayload>,
            )),
            response: Some((
                "TimerListReply",
                timer::TimerListResponsePayload::inline,
                schema_of::<timer::TimerListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.update",
            version: 1,
            wires: &["server.timer.update"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerUpdatePayload>(cfg));
                d.push(decl_of::<timer::TimerMutationResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerUpdateCall",
                timer::TimerUpdatePayload::inline,
                schema_of::<timer::TimerUpdatePayload>,
            )),
            response: Some((
                "TimerUpdateReply",
                timer::TimerMutationResponsePayload::inline,
                schema_of::<timer::TimerMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.delete",
            version: 1,
            wires: &["server.timer.delete"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerDeletePayload>(cfg));
                d.push(decl_of::<timer::TimerDeleteResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerDeleteCall",
                timer::TimerDeletePayload::inline,
                schema_of::<timer::TimerDeletePayload>,
            )),
            response: Some((
                "TimerDeleteReply",
                timer::TimerDeleteResponsePayload::inline,
                schema_of::<timer::TimerDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.pause",
            version: 1,
            wires: &["server.timer.pause"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerPausePayload>(cfg));
                d.push(decl_of::<timer::TimerMutationResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerPauseCall",
                timer::TimerPausePayload::inline,
                schema_of::<timer::TimerPausePayload>,
            )),
            response: Some((
                "TimerPauseReply",
                timer::TimerMutationResponsePayload::inline,
                schema_of::<timer::TimerMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.resume",
            version: 1,
            wires: &["server.timer.resume"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerResumePayload>(cfg));
                d.push(decl_of::<timer::TimerMutationResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerResumeCall",
                timer::TimerResumePayload::inline,
                schema_of::<timer::TimerResumePayload>,
            )),
            response: Some((
                "TimerResumeReply",
                timer::TimerMutationResponsePayload::inline,
                schema_of::<timer::TimerMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.assignments",
            version: 1,
            wires: &["server.timer.assignments"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerAssignmentsPayload>(cfg));
                d.push(decl_of::<timer::TimerAssignmentsResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerAssignmentsCall",
                timer::TimerAssignmentsPayload::inline,
                schema_of::<timer::TimerAssignmentsPayload>,
            )),
            response: Some((
                "TimerAssignmentsReply",
                timer::TimerAssignmentsResponsePayload::inline,
                schema_of::<timer::TimerAssignmentsResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.timer-observed",
            version: 1,
            wires: &["server.agent.timer-observed"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerObservedReportPayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerObservedReportCall",
                timer::AgentTimerObservedReportPayload::inline,
                schema_of::<timer::AgentTimerObservedReportPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.timer.apply",
            version: 1,
            wires: &["agent.timer.apply"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerApplyPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerApplyResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerApplyCall",
                timer::AgentTimerApplyPayload::inline,
                schema_of::<timer::AgentTimerApplyPayload>,
            )),
            response: Some((
                "AgentTimerApplyReply",
                timer::AgentTimerApplyResponsePayload::inline,
                schema_of::<timer::AgentTimerApplyResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.reconcile",
            version: 1,
            wires: &["agent.timer.reconcile"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerReconcilePayload>(cfg));
                d.push(decl_of::<timer::AgentTimerReconcileResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerReconcileCall",
                timer::AgentTimerReconcilePayload::inline,
                schema_of::<timer::AgentTimerReconcilePayload>,
            )),
            response: Some((
                "AgentTimerReconcileReply",
                timer::AgentTimerReconcileResponsePayload::inline,
                schema_of::<timer::AgentTimerReconcileResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.status",
            version: 1,
            wires: &["agent.timer.status"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerStatusPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerStatusResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerStatusCall",
                timer::AgentTimerStatusPayload::inline,
                schema_of::<timer::AgentTimerStatusPayload>,
            )),
            response: Some((
                "AgentTimerStatusReply",
                timer::AgentTimerStatusResponsePayload::inline,
                schema_of::<timer::AgentTimerStatusResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agent.timer-runs",
            version: 1,
            wires: &["server.agent.timer-runs"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerRunsReportPayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerRunsReportCall",
                timer::AgentTimerRunsReportPayload::inline,
                schema_of::<timer::AgentTimerRunsReportPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "server.timer.runs",
            version: 1,
            wires: &["server.timer.runs"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerRunsListPayload>(cfg));
                d.push(decl_of::<timer::TimerRunsListResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerRunsListCall",
                timer::TimerRunsListPayload::inline,
                schema_of::<timer::TimerRunsListPayload>,
            )),
            response: Some((
                "TimerRunsListReply",
                timer::TimerRunsListResponsePayload::inline,
                schema_of::<timer::TimerRunsListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.trigger",
            version: 1,
            wires: &["server.timer.trigger"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerTriggerNowPayload>(cfg));
                d.push(decl_of::<timer::TimerTriggerNowResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerTriggerNowCall",
                timer::TimerTriggerNowPayload::inline,
                schema_of::<timer::TimerTriggerNowPayload>,
            )),
            response: Some((
                "TimerTriggerNowReply",
                timer::TimerTriggerNowResponsePayload::inline,
                schema_of::<timer::TimerTriggerNowResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.cancel-run",
            version: 1,
            wires: &["server.timer.cancel-run"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerCancelRunPayload>(cfg));
                d.push(decl_of::<timer::TimerCancelRunResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerCancelRunCall",
                timer::TimerCancelRunPayload::inline,
                schema_of::<timer::TimerCancelRunPayload>,
            )),
            response: Some((
                "TimerCancelRunReply",
                timer::TimerCancelRunResponsePayload::inline,
                schema_of::<timer::TimerCancelRunResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.executors",
            version: 1,
            wires: &["agent.timer.executors"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerExecutorsPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerExecutorsResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerExecutorsCall",
                timer::AgentTimerExecutorsPayload::inline,
                schema_of::<timer::AgentTimerExecutorsPayload>,
            )),
            response: Some((
                "AgentTimerExecutorsReply",
                timer::AgentTimerExecutorsResponsePayload::inline,
                schema_of::<timer::AgentTimerExecutorsResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.run-now",
            version: 1,
            wires: &["agent.timer.run-now"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerRunNowPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerRunNowResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerRunNowCall",
                timer::AgentTimerRunNowPayload::inline,
                schema_of::<timer::AgentTimerRunNowPayload>,
            )),
            response: Some((
                "AgentTimerRunNowReply",
                timer::AgentTimerRunNowResponsePayload::inline,
                schema_of::<timer::AgentTimerRunNowResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.cancel-run",
            version: 1,
            wires: &["agent.timer.cancel-run"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerCancelRunPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerCancelRunResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerCancelRunCall",
                timer::AgentTimerCancelRunPayload::inline,
                schema_of::<timer::AgentTimerCancelRunPayload>,
            )),
            response: Some((
                "AgentTimerCancelRunReply",
                timer::AgentTimerCancelRunResponsePayload::inline,
                schema_of::<timer::AgentTimerCancelRunResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.keep-session",
            version: 1,
            wires: &["server.timer.keep-session"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerKeepSessionPayload>(cfg));
                d.push(decl_of::<timer::TimerKeepSessionResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerKeepSessionCall",
                timer::TimerKeepSessionPayload::inline,
                schema_of::<timer::TimerKeepSessionPayload>,
            )),
            response: Some((
                "TimerKeepSessionReply",
                timer::TimerKeepSessionResponsePayload::inline,
                schema_of::<timer::TimerKeepSessionResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.keep-session",
            version: 1,
            wires: &["agent.timer.keep-session"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::AgentTimerKeepSessionPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerKeepSessionResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerKeepSessionCall",
                timer::AgentTimerKeepSessionPayload::inline,
                schema_of::<timer::AgentTimerKeepSessionPayload>,
            )),
            response: Some((
                "AgentTimerKeepSessionReply",
                timer::AgentTimerKeepSessionResponsePayload::inline,
                schema_of::<timer::AgentTimerKeepSessionResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.run-timeline",
            version: 1,
            wires: &["server.timer.run-timeline"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerRunEventStage>(cfg));
                d.push(decl_of::<timer::TimerRunEventLevel>(cfg));
                d.push(decl_of::<timer::TimerRunObservabilityUnavailableReason>(
                    cfg,
                ));
                d.push(decl_of::<timer::TimerRunEventMetadataEntry>(cfg));
                d.push(decl_of::<timer::TimerRunEvent>(cfg));
                d.push(decl_of::<timer::TimerRunTimelinePayload>(cfg));
                d.push(decl_of::<timer::TimerRunTimelineResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerRunTimelineCall",
                timer::TimerRunTimelinePayload::inline,
                schema_of::<timer::TimerRunTimelinePayload>,
            )),
            response: Some((
                "TimerRunTimelineReply",
                timer::TimerRunTimelineResponsePayload::inline,
                schema_of::<timer::TimerRunTimelineResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.run-timeline",
            version: 1,
            wires: &["agent.timer.run-timeline"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerRunEventStage>(cfg));
                d.push(decl_of::<timer::TimerRunEventLevel>(cfg));
                d.push(decl_of::<timer::TimerRunObservabilityUnavailableReason>(
                    cfg,
                ));
                d.push(decl_of::<timer::TimerRunEventMetadataEntry>(cfg));
                d.push(decl_of::<timer::TimerRunEvent>(cfg));
                d.push(decl_of::<timer::AgentTimerRunTimelinePayload>(cfg));
                d.push(decl_of::<timer::AgentTimerRunTimelineResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerRunTimelineCall",
                timer::AgentTimerRunTimelinePayload::inline,
                schema_of::<timer::AgentTimerRunTimelinePayload>,
            )),
            response: Some((
                "AgentTimerRunTimelineReply",
                timer::AgentTimerRunTimelineResponsePayload::inline,
                schema_of::<timer::AgentTimerRunTimelineResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.timer.run-log",
            version: 1,
            wires: &["server.timer.run-log"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerRunEventLevel>(cfg));
                d.push(decl_of::<timer::TimerRunObservabilityUnavailableReason>(
                    cfg,
                ));
                d.push(decl_of::<timer::TimerRunLogChunk>(cfg));
                d.push(decl_of::<timer::TimerRunLogPayload>(cfg));
                d.push(decl_of::<timer::TimerRunLogResponsePayload>(cfg));
                d
            },
            request: Some((
                "TimerRunLogCall",
                timer::TimerRunLogPayload::inline,
                schema_of::<timer::TimerRunLogPayload>,
            )),
            response: Some((
                "TimerRunLogReply",
                timer::TimerRunLogResponsePayload::inline,
                schema_of::<timer::TimerRunLogResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.timer.run-log",
            version: 1,
            wires: &["agent.timer.run-log"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<timer::TimerRunEventLevel>(cfg));
                d.push(decl_of::<timer::TimerRunObservabilityUnavailableReason>(
                    cfg,
                ));
                d.push(decl_of::<timer::TimerRunLogChunk>(cfg));
                d.push(decl_of::<timer::AgentTimerRunLogPayload>(cfg));
                d.push(decl_of::<timer::AgentTimerRunLogResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTimerRunLogCall",
                timer::AgentTimerRunLogPayload::inline,
                schema_of::<timer::AgentTimerRunLogPayload>,
            )),
            response: Some((
                "AgentTimerRunLogReply",
                timer::AgentTimerRunLogResponsePayload::inline,
                schema_of::<timer::AgentTimerRunLogResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.status",
            version: 1,
            wires: &["server.telemetry.status"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetryClassInfo>(cfg));
                d.push(decl_of::<telemetry::TelemetryDestinationSummary>(cfg));
                d.push(decl_of::<telemetry::TelemetryNodeSyncInfo>(cfg));
                d.push(decl_of::<telemetry::TelemetryRetentionInfo>(cfg));
                d.push(decl_of::<telemetry::TelemetryStatusPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetryStatusResponsePayload>(cfg));
                d
            },
            request: Some((
                "TelemetryStatusCall",
                telemetry::TelemetryStatusPayload::inline,
                schema_of::<telemetry::TelemetryStatusPayload>,
            )),
            response: Some((
                "TelemetryStatusReply",
                telemetry::TelemetryStatusResponsePayload::inline,
                schema_of::<telemetry::TelemetryStatusResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.config.get",
            version: 1,
            wires: &["server.telemetry.config.get"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetryClassInfo>(cfg));
                d.push(decl_of::<telemetry::TelemetryConfigGetPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetryConfigGetResponsePayload>(cfg));
                d
            },
            request: Some((
                "TelemetryConfigGetCall",
                telemetry::TelemetryConfigGetPayload::inline,
                schema_of::<telemetry::TelemetryConfigGetPayload>,
            )),
            response: Some((
                "TelemetryConfigGetReply",
                telemetry::TelemetryConfigGetResponsePayload::inline,
                schema_of::<telemetry::TelemetryConfigGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.config.update",
            version: 1,
            wires: &["server.telemetry.config.update"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetrySecretUpdate>(cfg));
                d.push(decl_of::<telemetry::TelemetryNodeSyncInfo>(cfg));
                d.push(decl_of::<telemetry::TelemetryConfigUpdatePayload>(cfg));
                d.push(decl_of::<telemetry::TelemetryConfigUpdateResponsePayload>(
                    cfg,
                ));
                d
            },
            request: Some((
                "TelemetryConfigUpdateCall",
                telemetry::TelemetryConfigUpdatePayload::inline,
                schema_of::<telemetry::TelemetryConfigUpdatePayload>,
            )),
            response: Some((
                "TelemetryConfigUpdateReply",
                telemetry::TelemetryConfigUpdateResponsePayload::inline,
                schema_of::<telemetry::TelemetryConfigUpdateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.preview",
            version: 1,
            wires: &["server.telemetry.preview"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetryPreviewPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetryPreviewResponsePayload>(cfg));
                d
            },
            request: Some((
                "TelemetryPreviewCall",
                telemetry::TelemetryPreviewPayload::inline,
                schema_of::<telemetry::TelemetryPreviewPayload>,
            )),
            response: Some((
                "TelemetryPreviewReply",
                telemetry::TelemetryPreviewResponsePayload::inline,
                schema_of::<telemetry::TelemetryPreviewResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.test-destination",
            version: 1,
            wires: &["server.telemetry.test-destination"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetryTestDestinationPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetryTestDestinationResponsePayload>(cfg));
                d
            },
            request: Some((
                "TelemetryTestDestinationCall",
                telemetry::TelemetryTestDestinationPayload::inline,
                schema_of::<telemetry::TelemetryTestDestinationPayload>,
            )),
            response: Some((
                "TelemetryTestDestinationReply",
                telemetry::TelemetryTestDestinationResponsePayload::inline,
                schema_of::<telemetry::TelemetryTestDestinationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.snapshot",
            version: 1,
            wires: &["server.telemetry.snapshot"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetrySnapshotPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetrySnapshotResponsePayload>(cfg));
                d
            },
            request: Some((
                "TelemetrySnapshotCall",
                telemetry::TelemetrySnapshotPayload::inline,
                schema_of::<telemetry::TelemetrySnapshotPayload>,
            )),
            response: Some((
                "TelemetrySnapshotReply",
                telemetry::TelemetrySnapshotResponsePayload::inline,
                schema_of::<telemetry::TelemetrySnapshotResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.telemetry.history",
            version: 1,
            wires: &["server.telemetry.history"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetryRetentionInfo>(cfg));
                d.push(decl_of::<telemetry::TelemetryHistoryPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetryHistoryResponsePayload>(cfg));
                d
            },
            request: Some((
                "TelemetryHistoryCall",
                telemetry::TelemetryHistoryPayload::inline,
                schema_of::<telemetry::TelemetryHistoryPayload>,
            )),
            response: Some((
                "TelemetryHistoryReply",
                telemetry::TelemetryHistoryResponsePayload::inline,
                schema_of::<telemetry::TelemetryHistoryResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.telemetry.apply",
            version: 1,
            wires: &["agent.telemetry.apply"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::AgentTelemetryApplyPayload>(cfg));
                d.push(decl_of::<telemetry::AgentTelemetryApplyResponsePayload>(
                    cfg,
                ));
                d
            },
            request: Some((
                "AgentTelemetryApplyCall",
                telemetry::AgentTelemetryApplyPayload::inline,
                schema_of::<telemetry::AgentTelemetryApplyPayload>,
            )),
            response: Some((
                "AgentTelemetryApplyReply",
                telemetry::AgentTelemetryApplyResponsePayload::inline,
                schema_of::<telemetry::AgentTelemetryApplyResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.telemetry.snapshot",
            version: 1,
            wires: &["agent.telemetry.snapshot"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::AgentTelemetrySnapshotPayload>(cfg));
                d.push(decl_of::<telemetry::TelemetrySnapshotResponsePayload>(cfg));
                d
            },
            request: Some((
                "AgentTelemetrySnapshotCall",
                telemetry::AgentTelemetrySnapshotPayload::inline,
                schema_of::<telemetry::AgentTelemetrySnapshotPayload>,
            )),
            response: Some((
                "AgentTelemetrySnapshotReply",
                telemetry::TelemetrySnapshotResponsePayload::inline,
                schema_of::<telemetry::TelemetrySnapshotResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.telemetry.status",
            version: 1,
            wires: &["agent.telemetry.status"],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<telemetry::TelemetryDestinationSummary>(cfg));
                d.push(decl_of::<telemetry::AgentTelemetryStatusPayload>(cfg));
                d.push(decl_of::<telemetry::AgentTelemetryStatusResponsePayload>(
                    cfg,
                ));
                d
            },
            request: Some((
                "AgentTelemetryStatusCall",
                telemetry::AgentTelemetryStatusPayload::inline,
                schema_of::<telemetry::AgentTelemetryStatusPayload>,
            )),
            response: Some((
                "AgentTelemetryStatusReply",
                telemetry::AgentTelemetryStatusResponsePayload::inline,
                schema_of::<telemetry::AgentTelemetryStatusResponsePayload>,
            )),
        },
    ]
}

/// Non-project, user-level Skills Management units (#3251).
/// Strictly separate from `mcp_config_units`.
fn skills_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::skills::v1 as s;
    let common_decls = || {
        vec![
            decl_of::<s::SkillAdapterId>(cfg),
            decl_of::<s::SkillAdapterStatus>(cfg),
            decl_of::<s::SkillShareMode>(cfg),
            decl_of::<s::SkillRequestedShareMode>(cfg),
            decl_of::<s::SkillOwnership>(cfg),
            decl_of::<s::SkillErrorKind>(cfg),
            decl_of::<s::SkillError>(cfg),
            decl_of::<s::SkillAdapterInfo>(cfg),
            decl_of::<s::SkillAdapterPartialError>(cfg),
            decl_of::<s::SkillProvenance>(cfg),
            decl_of::<s::SkillBindingSummary>(cfg),
            decl_of::<s::SkillInstanceSummary>(cfg),
            decl_of::<s::SkillGroup>(cfg),
            decl_of::<s::SkillAffectedLocation>(cfg),
            decl_of::<s::SkillDetail>(cfg),
            decl_of::<s::SkillFileEntry>(cfg),
            decl_of::<s::SkillInstallSource>(cfg),
            decl_of::<s::SkillSharePreview>(cfg),
        ]
    };
    let mut out = Vec::new();
    macro_rules! pair {
        ($server_wire:expr, $agent_wire:expr, $req:ty, $resp:ty, $req_name:expr, $resp_name:expr) => {
            out.push(Unit {
                owner: "core",
                id: $server_wire,
                version: 1,
                wires: &[$server_wire],
                decls: {
                    let mut d = common_decls();
                    d.push(decl_of::<$req>(cfg));
                    d.push(decl_of::<$resp>(cfg));
                    d
                },
                request: Some(($req_name, <$req>::inline, schema_of::<$req>)),
                response: Some(($resp_name, <$resp>::inline, schema_of::<$resp>)),
            });
            out.push(Unit {
                owner: "core",
                id: $agent_wire,
                version: 1,
                wires: &[$agent_wire],
                decls: {
                    let mut d = common_decls();
                    d.push(decl_of::<$req>(cfg));
                    d.push(decl_of::<$resp>(cfg));
                    d
                },
                request: Some(($req_name, <$req>::inline, schema_of::<$req>)),
                response: Some(($resp_name, <$resp>::inline, schema_of::<$resp>)),
            });
        };
    }
    pair!(
        s::WIRE_SERVER_SKILLS_ADAPTERS,
        s::WIRE_AGENT_SKILLS_ADAPTERS,
        s::SkillsContextRequest,
        s::SkillsAdaptersResponse,
        "SkillsAdaptersCall",
        "SkillsAdaptersReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_LIST,
        s::WIRE_AGENT_SKILLS_LIST,
        s::SkillsContextRequest,
        s::SkillsListResponse,
        "SkillsListCall",
        "SkillsListReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_GET,
        s::WIRE_AGENT_SKILLS_GET,
        s::SkillsGetRequest,
        s::SkillsGetResponse,
        "SkillsGetCall",
        "SkillsGetReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_INSTALL,
        s::WIRE_AGENT_SKILLS_INSTALL,
        s::SkillsInstallRequest,
        s::SkillsMutationResponse,
        "SkillsInstallCall",
        "SkillsInstallReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_UPDATE,
        s::WIRE_AGENT_SKILLS_UPDATE,
        s::SkillsUpdateRequest,
        s::SkillsMutationResponse,
        "SkillsUpdateCall",
        "SkillsUpdateReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_REMOVE,
        s::WIRE_AGENT_SKILLS_REMOVE,
        s::SkillsRemoveRequest,
        s::SkillsRemoveResponse,
        "SkillsRemoveCall",
        "SkillsRemoveReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_FILES_LIST,
        s::WIRE_AGENT_SKILLS_FILES_LIST,
        s::SkillsFilesListRequest,
        s::SkillsFilesListResponse,
        "SkillsFilesListCall",
        "SkillsFilesListReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_FILE_READ,
        s::WIRE_AGENT_SKILLS_FILE_READ,
        s::SkillsFileReadRequest,
        s::SkillsFileReadResponse,
        "SkillsFileReadCall",
        "SkillsFileReadReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_SHARE_PREVIEW,
        s::WIRE_AGENT_SKILLS_SHARE_PREVIEW,
        s::SkillsSharePreviewRequest,
        s::SkillsSharePreviewResponse,
        "SkillsSharePreviewCall",
        "SkillsSharePreviewReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_SHARE_APPLY,
        s::WIRE_AGENT_SKILLS_SHARE_APPLY,
        s::SkillsShareApplyRequest,
        s::SkillsMutationResponse,
        "SkillsShareApplyCall",
        "SkillsShareApplyReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_SHARE_REMOVE,
        s::WIRE_AGENT_SKILLS_SHARE_REMOVE,
        s::SkillsShareRemoveRequest,
        s::SkillsRemoveResponse,
        "SkillsShareRemoveCall",
        "SkillsShareRemoveReply"
    );
    pair!(
        s::WIRE_SERVER_SKILLS_SHARE_RESYNC,
        s::WIRE_AGENT_SKILLS_SHARE_RESYNC,
        s::SkillsShareResyncRequest,
        s::SkillsMutationResponse,
        "SkillsShareResyncCall",
        "SkillsShareResyncReply"
    );
    out
}

/// Non-project, user-level MCP configuration management units (#3251).
/// Strictly separate from `skills_units`.
fn mcp_config_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::mcp_config::v1 as m;
    let common_decls = || {
        vec![
            decl_of::<m::McpAdapterId>(cfg),
            decl_of::<m::McpAdapterStatus>(cfg),
            decl_of::<m::McpConfigFormat>(cfg),
            decl_of::<m::McpTransportKind>(cfg),
            decl_of::<m::McpConfigOwnership>(cfg),
            decl_of::<m::McpConfigErrorKind>(cfg),
            decl_of::<m::McpConfigError>(cfg),
            decl_of::<m::McpAdapterInfo>(cfg),
            decl_of::<m::McpAdapterPartialError>(cfg),
            decl_of::<m::McpCredentialEntry>(cfg),
            decl_of::<m::McpSecretAction>(cfg),
            decl_of::<m::McpSecretMutation>(cfg),
            decl_of::<m::McpDefinitionView>(cfg),
            decl_of::<m::McpDefinitionInput>(cfg),
            decl_of::<m::McpBindingSummary>(cfg),
            decl_of::<m::McpInstanceSummary>(cfg),
            decl_of::<m::McpGroup>(cfg),
            decl_of::<m::McpConfigDetail>(cfg),
            decl_of::<m::McpSharePreview>(cfg),
            decl_of::<m::McpExplicitCredential>(cfg),
        ]
    };
    let mut out = Vec::new();
    macro_rules! pair {
        ($server_wire:expr, $agent_wire:expr, $req:ty, $resp:ty, $req_name:expr, $resp_name:expr) => {
            out.push(Unit {
                owner: "core",
                id: $server_wire,
                version: 1,
                wires: &[$server_wire],
                decls: {
                    let mut d = common_decls();
                    d.push(decl_of::<$req>(cfg));
                    d.push(decl_of::<$resp>(cfg));
                    d
                },
                request: Some(($req_name, <$req>::inline, schema_of::<$req>)),
                response: Some(($resp_name, <$resp>::inline, schema_of::<$resp>)),
            });
            out.push(Unit {
                owner: "core",
                id: $agent_wire,
                version: 1,
                wires: &[$agent_wire],
                decls: {
                    let mut d = common_decls();
                    d.push(decl_of::<$req>(cfg));
                    d.push(decl_of::<$resp>(cfg));
                    d
                },
                request: Some(($req_name, <$req>::inline, schema_of::<$req>)),
                response: Some(($resp_name, <$resp>::inline, schema_of::<$resp>)),
            });
        };
    }
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_ADAPTERS,
        m::WIRE_AGENT_MCP_CONFIG_ADAPTERS,
        m::McpConfigContextRequest,
        m::McpConfigAdaptersResponse,
        "McpConfigAdaptersCall",
        "McpConfigAdaptersReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_LIST,
        m::WIRE_AGENT_MCP_CONFIG_LIST,
        m::McpConfigContextRequest,
        m::McpConfigListResponse,
        "McpConfigListCall",
        "McpConfigListReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_GET,
        m::WIRE_AGENT_MCP_CONFIG_GET,
        m::McpConfigGetRequest,
        m::McpConfigGetResponse,
        "McpConfigGetCall",
        "McpConfigGetReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_CREATE,
        m::WIRE_AGENT_MCP_CONFIG_CREATE,
        m::McpConfigCreateRequest,
        m::McpConfigMutationResponse,
        "McpConfigCreateCall",
        "McpConfigCreateReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_UPDATE,
        m::WIRE_AGENT_MCP_CONFIG_UPDATE,
        m::McpConfigUpdateRequest,
        m::McpConfigMutationResponse,
        "McpConfigUpdateCall",
        "McpConfigUpdateReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_REMOVE,
        m::WIRE_AGENT_MCP_CONFIG_REMOVE,
        m::McpConfigRemoveRequest,
        m::McpConfigRemoveResponse,
        "McpConfigRemoveCall",
        "McpConfigRemoveReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_SHARE_PREVIEW,
        m::WIRE_AGENT_MCP_CONFIG_SHARE_PREVIEW,
        m::McpConfigSharePreviewRequest,
        m::McpConfigSharePreviewResponse,
        "McpConfigSharePreviewCall",
        "McpConfigSharePreviewReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_SHARE_APPLY,
        m::WIRE_AGENT_MCP_CONFIG_SHARE_APPLY,
        m::McpConfigShareApplyRequest,
        m::McpConfigMutationResponse,
        "McpConfigShareApplyCall",
        "McpConfigShareApplyReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_SHARE_REMOVE,
        m::WIRE_AGENT_MCP_CONFIG_SHARE_REMOVE,
        m::McpConfigShareRemoveRequest,
        m::McpConfigRemoveResponse,
        "McpConfigShareRemoveCall",
        "McpConfigShareRemoveReply"
    );
    pair!(
        m::WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC,
        m::WIRE_AGENT_MCP_CONFIG_SHARE_RESYNC,
        m::McpConfigShareResyncRequest,
        m::McpConfigMutationResponse,
        "McpConfigShareResyncCall",
        "McpConfigShareResyncReply"
    );
    out
}

/// Reusable Worker V1 configuration template units (#5770).
fn worker_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::worker::v1 as w;
    let common_decls = || {
        vec![
            decl_of::<w::WorkerErrorKind>(cfg),
            decl_of::<w::WorkerProviderId>(cfg),
            decl_of::<w::WorkerLaunchMode>(cfg),
            decl_of::<w::WorkerPermissionScope>(cfg),
            decl_of::<w::WorkerCleanupPolicy>(cfg),
            decl_of::<w::WorkerTarget>(cfg),
            decl_of::<nession_protocol::contracts::project::v1::LocationCheckoutMode>(cfg),
            decl_of::<w::WorkerEnvSelection>(cfg),
            decl_of::<w::WorkerWorkRefKind>(cfg),
            decl_of::<w::WorkerWorkRef>(cfg),
            decl_of::<w::WorkerDefinition>(cfg),
        ]
    };
    vec![
        Unit {
            owner: "core",
            id: w::WIRE_SERVER_WORKER_CREATE,
            version: 1,
            wires: &[w::WIRE_SERVER_WORKER_CREATE],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<w::WorkerCreatePayload>(cfg));
                d.push(decl_of::<w::WorkerMutationResponsePayload>(cfg));
                d
            },
            request: Some((
                "WorkerCreateCall",
                w::WorkerCreatePayload::inline,
                schema_of::<w::WorkerCreatePayload>,
            )),
            response: Some((
                "WorkerCreateReply",
                w::WorkerMutationResponsePayload::inline,
                schema_of::<w::WorkerMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: w::WIRE_SERVER_WORKER_GET,
            version: 1,
            wires: &[w::WIRE_SERVER_WORKER_GET],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<w::WorkerGetPayload>(cfg));
                d.push(decl_of::<w::WorkerGetResponsePayload>(cfg));
                d
            },
            request: Some((
                "WorkerGetCall",
                w::WorkerGetPayload::inline,
                schema_of::<w::WorkerGetPayload>,
            )),
            response: Some((
                "WorkerGetReply",
                w::WorkerGetResponsePayload::inline,
                schema_of::<w::WorkerGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: w::WIRE_SERVER_WORKER_LIST,
            version: 1,
            wires: &[w::WIRE_SERVER_WORKER_LIST],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<w::WorkerListPayload>(cfg));
                d.push(decl_of::<w::WorkerListResponsePayload>(cfg));
                d
            },
            request: Some((
                "WorkerListCall",
                w::WorkerListPayload::inline,
                schema_of::<w::WorkerListPayload>,
            )),
            response: Some((
                "WorkerListReply",
                w::WorkerListResponsePayload::inline,
                schema_of::<w::WorkerListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: w::WIRE_SERVER_WORKER_UPDATE,
            version: 1,
            wires: &[w::WIRE_SERVER_WORKER_UPDATE],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<w::WorkerUpdatePayload>(cfg));
                d.push(decl_of::<w::WorkerMutationResponsePayload>(cfg));
                d
            },
            request: Some((
                "WorkerUpdateCall",
                w::WorkerUpdatePayload::inline,
                schema_of::<w::WorkerUpdatePayload>,
            )),
            response: Some((
                "WorkerUpdateReply",
                w::WorkerMutationResponsePayload::inline,
                schema_of::<w::WorkerMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: w::WIRE_SERVER_WORKER_DELETE,
            version: 1,
            wires: &[w::WIRE_SERVER_WORKER_DELETE],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<w::WorkerDeletePayload>(cfg));
                d.push(decl_of::<w::WorkerDeleteResponsePayload>(cfg));
                d
            },
            request: Some((
                "WorkerDeleteCall",
                w::WorkerDeletePayload::inline,
                schema_of::<w::WorkerDeletePayload>,
            )),
            response: Some((
                "WorkerDeleteReply",
                w::WorkerDeleteResponsePayload::inline,
                schema_of::<w::WorkerDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: w::WIRE_SERVER_WORKER_RUN,
            version: 1,
            wires: &[w::WIRE_SERVER_WORKER_RUN],
            decls: {
                let mut d = common_decls();
                d.push(decl_of::<w::SessionWorkerProvenance>(cfg));
                d.push(decl_of::<w::WorkerWorkSessionBindingReceipt>(cfg));
                d.push(decl_of::<w::WorkerRunPayload>(cfg));
                d.push(decl_of::<w::WorkerRunResponsePayload>(cfg));
                d
            },
            request: Some((
                "WorkerRunCall",
                w::WorkerRunPayload::inline,
                schema_of::<w::WorkerRunPayload>,
            )),
            response: Some((
                "WorkerRunReply",
                w::WorkerRunResponsePayload::inline,
                schema_of::<w::WorkerRunResponsePayload>,
            )),
        },
    ]
}

fn project_location_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::project::v1 as p;
    vec![
        decl_of::<p::ProjectLocation>(cfg),
        decl_of::<p::LocationKind>(cfg),
        decl_of::<p::LocationCheckoutPolicy>(cfg),
        decl_of::<p::LocationCheckoutMode>(cfg),
        decl_of::<p::RootProtection>(cfg),
        decl_of::<nession_protocol::contracts::session::v1::ManagedToolchainRequest>(cfg),
    ]
}

fn project_location_observation_decls(cfg: &ts_rs::Config) -> Vec<Decl> {
    use nession_protocol::contracts::project::v1 as p;
    vec![
        decl_of::<p::ProjectLocationObservation>(cfg),
        decl_of::<p::LocationAvailability>(cfg),
        decl_of::<p::LocationGitTopology>(cfg),
        decl_of::<p::ObservedWorktree>(cfg),
        decl_of::<p::WorktreeOwnership>(cfg),
        decl_of::<p::LocationManagedTelemetry>(cfg),
        decl_of::<nession_protocol::contracts::workspace::v1::AgentWorkspaceStatus>(cfg),
    ]
}

/// Unified Project Location & Git Worktree Isolation units (#5787).
fn project_location_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::project::v1 as p;
    vec![
        Unit {
            owner: "core",
            id: "server.project.location.list",
            version: 1,
            wires: &["server.project.location.list"],
            decls: {
                let mut d = project_location_decls(cfg);
                d.push(decl_of::<p::ProjectLocationListPayload>(cfg));
                d.push(decl_of::<p::ProjectLocationListResponsePayload>(cfg));
                d
            },
            request: Some((
                "ProjectLocationListCall",
                p::ProjectLocationListPayload::inline,
                schema_of::<p::ProjectLocationListPayload>,
            )),
            response: Some((
                "ProjectLocationListReply",
                p::ProjectLocationListResponsePayload::inline,
                schema_of::<p::ProjectLocationListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.get",
            version: 1,
            wires: &["server.project.location.get"],
            decls: {
                let mut d = project_location_decls(cfg);
                d.push(decl_of::<p::ProjectLocationGetPayload>(cfg));
                d.push(decl_of::<p::ProjectLocationGetResponsePayload>(cfg));
                d
            },
            request: Some((
                "ProjectLocationGetCall",
                p::ProjectLocationGetPayload::inline,
                schema_of::<p::ProjectLocationGetPayload>,
            )),
            response: Some((
                "ProjectLocationGetReply",
                p::ProjectLocationGetResponsePayload::inline,
                schema_of::<p::ProjectLocationGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.create",
            version: 1,
            wires: &["server.project.location.create"],
            decls: {
                let mut d = project_location_decls(cfg);
                d.push(decl_of::<p::ProjectLocationCreatePayload>(cfg));
                d.push(decl_of::<p::ProjectLocationCreateResponsePayload>(cfg));
                d
            },
            request: Some((
                "ProjectLocationCreateCall",
                p::ProjectLocationCreatePayload::inline,
                schema_of::<p::ProjectLocationCreatePayload>,
            )),
            response: Some((
                "ProjectLocationCreateReply",
                p::ProjectLocationCreateResponsePayload::inline,
                schema_of::<p::ProjectLocationCreateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.update",
            version: 1,
            wires: &["server.project.location.update"],
            decls: {
                let mut d = project_location_decls(cfg);
                d.push(decl_of::<p::ProjectLocationUpdatePayload>(cfg));
                d.push(decl_of::<p::ProjectLocationUpdateResponsePayload>(cfg));
                d
            },
            request: Some((
                "ProjectLocationUpdateCall",
                p::ProjectLocationUpdatePayload::inline,
                schema_of::<p::ProjectLocationUpdatePayload>,
            )),
            response: Some((
                "ProjectLocationUpdateReply",
                p::ProjectLocationUpdateResponsePayload::inline,
                schema_of::<p::ProjectLocationUpdateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.delete",
            version: 1,
            wires: &["server.project.location.delete"],
            decls: vec![
                decl_of::<p::ProjectLocationDeletePayload>(cfg),
                decl_of::<p::ProjectLocationDeleteResponsePayload>(cfg),
            ],
            request: Some((
                "ProjectLocationDeleteCall",
                p::ProjectLocationDeletePayload::inline,
                schema_of::<p::ProjectLocationDeletePayload>,
            )),
            response: Some((
                "ProjectLocationDeleteReply",
                p::ProjectLocationDeleteResponsePayload::inline,
                schema_of::<p::ProjectLocationDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.observe",
            version: 1,
            wires: &["server.project.location.observe"],
            decls: {
                let mut d = project_location_observation_decls(cfg);
                d.push(decl_of::<p::ProjectLocationObservePayload>(cfg));
                d.push(decl_of::<p::ProjectLocationObserveResponsePayload>(cfg));
                d
            },
            request: Some((
                "ProjectLocationObserveCall",
                p::ProjectLocationObservePayload::inline,
                schema_of::<p::ProjectLocationObservePayload>,
            )),
            response: Some((
                "ProjectLocationObserveReply",
                p::ProjectLocationObserveResponsePayload::inline,
                schema_of::<p::ProjectLocationObserveResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.worktree.list",
            version: 1,
            wires: &["server.project.location.worktree.list"],
            decls: vec![
                decl_of::<p::ProjectLocationWorktreeListPayload>(cfg),
                decl_of::<p::ProjectLocationWorktreeListResponsePayload>(cfg),
                decl_of::<p::ObservedWorktree>(cfg),
                decl_of::<p::WorktreeOwnership>(cfg),
            ],
            request: Some((
                "ProjectLocationWorktreeListCall",
                p::ProjectLocationWorktreeListPayload::inline,
                schema_of::<p::ProjectLocationWorktreeListPayload>,
            )),
            response: Some((
                "ProjectLocationWorktreeListReply",
                p::ProjectLocationWorktreeListResponsePayload::inline,
                schema_of::<p::ProjectLocationWorktreeListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.worktree.create",
            version: 1,
            wires: &["server.project.location.worktree.create"],
            decls: vec![
                decl_of::<p::ProjectLocationWorktreeCreatePayload>(cfg),
                decl_of::<p::ProjectLocationWorktreeCreateResponsePayload>(cfg),
                decl_of::<p::ObservedWorktree>(cfg),
                decl_of::<p::WorktreeOwnership>(cfg),
            ],
            request: Some((
                "ProjectLocationWorktreeCreateCall",
                p::ProjectLocationWorktreeCreatePayload::inline,
                schema_of::<p::ProjectLocationWorktreeCreatePayload>,
            )),
            response: Some((
                "ProjectLocationWorktreeCreateReply",
                p::ProjectLocationWorktreeCreateResponsePayload::inline,
                schema_of::<p::ProjectLocationWorktreeCreateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.project.location.worktree.remove",
            version: 1,
            wires: &["server.project.location.worktree.remove"],
            decls: vec![
                decl_of::<p::ProjectLocationWorktreeRemovePayload>(cfg),
                decl_of::<p::ProjectLocationWorktreeRemoveResponsePayload>(cfg),
                decl_of::<p::WorktreeRemovalStatus>(cfg),
            ],
            request: Some((
                "ProjectLocationWorktreeRemoveCall",
                p::ProjectLocationWorktreeRemovePayload::inline,
                schema_of::<p::ProjectLocationWorktreeRemovePayload>,
            )),
            response: Some((
                "ProjectLocationWorktreeRemoveReply",
                p::ProjectLocationWorktreeRemoveResponsePayload::inline,
                schema_of::<p::ProjectLocationWorktreeRemoveResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.location.observe",
            version: 1,
            wires: &["agent.location.observe"],
            decls: {
                let mut d = project_location_decls(cfg);
                d.extend(project_location_observation_decls(cfg));
                d.push(decl_of::<p::AgentLocationObservePayload>(cfg));
                d
            },
            request: Some((
                "AgentLocationObserveCall",
                p::AgentLocationObservePayload::inline,
                schema_of::<p::AgentLocationObservePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.location.worktree.list",
            version: 1,
            wires: &["agent.location.worktree.list"],
            decls: vec![
                decl_of::<p::AgentLocationWorktreeListPayload>(cfg),
                decl_of::<p::LocationCheckoutPolicy>(cfg),
                decl_of::<p::LocationCheckoutMode>(cfg),
                decl_of::<p::RootProtection>(cfg),
            ],
            request: Some((
                "AgentLocationWorktreeListCall",
                p::AgentLocationWorktreeListPayload::inline,
                schema_of::<p::AgentLocationWorktreeListPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.location.worktree.create",
            version: 1,
            wires: &["agent.location.worktree.create"],
            decls: vec![
                decl_of::<p::AgentLocationWorktreeCreatePayload>(cfg),
                decl_of::<p::LocationCheckoutPolicy>(cfg),
                decl_of::<p::LocationCheckoutMode>(cfg),
                decl_of::<p::RootProtection>(cfg),
            ],
            request: Some((
                "AgentLocationWorktreeCreateCall",
                p::AgentLocationWorktreeCreatePayload::inline,
                schema_of::<p::AgentLocationWorktreeCreatePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.location.worktree.remove",
            version: 1,
            wires: &["agent.location.worktree.remove"],
            decls: vec![
                decl_of::<p::AgentLocationWorktreeRemovePayload>(cfg),
                decl_of::<p::WorktreeOwnership>(cfg),
                decl_of::<p::LocationCheckoutPolicy>(cfg),
                decl_of::<p::LocationCheckoutMode>(cfg),
                decl_of::<p::RootProtection>(cfg),
            ],
            request: Some((
                "AgentLocationWorktreeRemoveCall",
                p::AgentLocationWorktreeRemovePayload::inline,
                schema_of::<p::AgentLocationWorktreeRemovePayload>,
            )),
            response: None,
        },
    ]
}

/// Server-managed AGY multi-account library, managed login, host sync, and
/// single-active-account delivery units (#5835).
fn agy_account_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::agy_account::v1 as a;
    let shared = |cfg: &ts_rs::Config| {
        vec![
            decl_of::<a::ServerAgyAccountSummary>(cfg),
            decl_of::<a::ServerAgyAccountStatus>(cfg),
            decl_of::<a::ServerAgyAccountErrorKind>(cfg),
        ]
    };
    let host_decls = |cfg: &ts_rs::Config| {
        vec![
            decl_of::<a::HostAgyAccountStatus>(cfg),
            decl_of::<a::HostAgyAccountObservationStatus>(cfg),
        ]
    };
    vec![
        Unit {
            owner: "core",
            id: "server.agy-account.list",
            version: 1,
            wires: &["server.agy-account.list"],
            decls: {
                let mut d = shared(cfg);
                d.extend(host_decls(cfg));
                d.push(decl_of::<a::ServerAgyAccountListPayload>(cfg));
                d.push(decl_of::<a::ServerAgyAccountListResponsePayload>(cfg));
                d
            },
            request: Some((
                "ServerAgyAccountListCall",
                a::ServerAgyAccountListPayload::inline,
                schema_of::<a::ServerAgyAccountListPayload>,
            )),
            response: Some((
                "ServerAgyAccountListReply",
                a::ServerAgyAccountListResponsePayload::inline,
                schema_of::<a::ServerAgyAccountListResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.login-start",
            version: 1,
            wires: &["server.agy-account.login-start"],
            decls: vec![
                decl_of::<a::ServerAgyAccountLoginStartPayload>(cfg),
                decl_of::<a::ServerAgyAccountLoginStartResponsePayload>(cfg),
                decl_of::<a::ServerAgyAccountErrorKind>(cfg),
            ],
            request: Some((
                "ServerAgyAccountLoginStartCall",
                a::ServerAgyAccountLoginStartPayload::inline,
                schema_of::<a::ServerAgyAccountLoginStartPayload>,
            )),
            response: Some((
                "ServerAgyAccountLoginStartReply",
                a::ServerAgyAccountLoginStartResponsePayload::inline,
                schema_of::<a::ServerAgyAccountLoginStartResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.login-complete",
            version: 1,
            wires: &["server.agy-account.login-complete"],
            decls: {
                let mut d = shared(cfg);
                d.push(decl_of::<a::ServerAgyAccountLoginCompletePayload>(cfg));
                d.push(decl_of::<a::ServerAgyAccountLoginCompleteResponsePayload>(
                    cfg,
                ));
                d
            },
            request: Some((
                "ServerAgyAccountLoginCompleteCall",
                a::ServerAgyAccountLoginCompletePayload::inline,
                schema_of::<a::ServerAgyAccountLoginCompletePayload>,
            )),
            response: Some((
                "ServerAgyAccountLoginCompleteReply",
                a::ServerAgyAccountLoginCompleteResponsePayload::inline,
                schema_of::<a::ServerAgyAccountLoginCompleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.login-cancel",
            version: 1,
            wires: &["server.agy-account.login-cancel"],
            decls: vec![
                decl_of::<a::ServerAgyAccountLoginCancelPayload>(cfg),
                decl_of::<a::ServerAgyAccountLoginCancelResponsePayload>(cfg),
                decl_of::<a::ServerAgyAccountErrorKind>(cfg),
            ],
            request: Some((
                "ServerAgyAccountLoginCancelCall",
                a::ServerAgyAccountLoginCancelPayload::inline,
                schema_of::<a::ServerAgyAccountLoginCancelPayload>,
            )),
            response: Some((
                "ServerAgyAccountLoginCancelReply",
                a::ServerAgyAccountLoginCancelResponsePayload::inline,
                schema_of::<a::ServerAgyAccountLoginCancelResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.sync-from-agent",
            version: 1,
            wires: &["server.agy-account.sync-from-agent"],
            decls: {
                let mut d = shared(cfg);
                d.extend(host_decls(cfg));
                d.push(decl_of::<a::ServerAgyAccountSyncFromAgentPayload>(cfg));
                d.push(decl_of::<a::ServerAgyAccountSyncFromAgentResponsePayload>(
                    cfg,
                ));
                d
            },
            request: Some((
                "ServerAgyAccountSyncFromAgentCall",
                a::ServerAgyAccountSyncFromAgentPayload::inline,
                schema_of::<a::ServerAgyAccountSyncFromAgentPayload>,
            )),
            response: Some((
                "ServerAgyAccountSyncFromAgentReply",
                a::ServerAgyAccountSyncFromAgentResponsePayload::inline,
                schema_of::<a::ServerAgyAccountSyncFromAgentResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.activate",
            version: 1,
            wires: &["server.agy-account.activate"],
            decls: {
                let mut d = shared(cfg);
                d.extend(host_decls(cfg));
                d.push(decl_of::<a::AgyAccountHostConflict>(cfg));
                d.push(decl_of::<a::ServerAgyAccountActivatePayload>(cfg));
                d.push(decl_of::<a::ServerAgyAccountActivateResponsePayload>(cfg));
                d
            },
            request: Some((
                "ServerAgyAccountActivateCall",
                a::ServerAgyAccountActivatePayload::inline,
                schema_of::<a::ServerAgyAccountActivatePayload>,
            )),
            response: Some((
                "ServerAgyAccountActivateReply",
                a::ServerAgyAccountActivateResponsePayload::inline,
                schema_of::<a::ServerAgyAccountActivateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.update-alias",
            version: 1,
            wires: &["server.agy-account.update-alias"],
            decls: {
                let mut d = shared(cfg);
                d.push(decl_of::<a::ServerAgyAccountUpdateAliasPayload>(cfg));
                d.push(decl_of::<a::ServerAgyAccountUpdateAliasResponsePayload>(
                    cfg,
                ));
                d
            },
            request: Some((
                "ServerAgyAccountUpdateAliasCall",
                a::ServerAgyAccountUpdateAliasPayload::inline,
                schema_of::<a::ServerAgyAccountUpdateAliasPayload>,
            )),
            response: Some((
                "ServerAgyAccountUpdateAliasReply",
                a::ServerAgyAccountUpdateAliasResponsePayload::inline,
                schema_of::<a::ServerAgyAccountUpdateAliasResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.agy-account.delete",
            version: 1,
            wires: &["server.agy-account.delete"],
            decls: vec![
                decl_of::<a::ServerAgyAccountDeletePayload>(cfg),
                decl_of::<a::ServerAgyAccountDeleteResponsePayload>(cfg),
                decl_of::<a::ServerAgyAccountErrorKind>(cfg),
            ],
            request: Some((
                "ServerAgyAccountDeleteCall",
                a::ServerAgyAccountDeletePayload::inline,
                schema_of::<a::ServerAgyAccountDeletePayload>,
            )),
            response: Some((
                "ServerAgyAccountDeleteReply",
                a::ServerAgyAccountDeleteResponsePayload::inline,
                schema_of::<a::ServerAgyAccountDeleteResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.agy-account.host-status",
            version: 1,
            wires: &["agent.agy-account.host-status"],
            decls: vec![decl_of::<a::AgentAgyAccountHostStatusPayload>(cfg)],
            request: Some((
                "AgentAgyAccountHostStatusCall",
                a::AgentAgyAccountHostStatusPayload::inline,
                schema_of::<a::AgentAgyAccountHostStatusPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.agy-account.login-start",
            version: 1,
            wires: &["agent.agy-account.login-start"],
            decls: vec![decl_of::<a::AgentAgyAccountLoginStartPayload>(cfg)],
            request: Some((
                "AgentAgyAccountLoginStartCall",
                a::AgentAgyAccountLoginStartPayload::inline,
                schema_of::<a::AgentAgyAccountLoginStartPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.agy-account.login-complete",
            version: 1,
            wires: &["agent.agy-account.login-complete"],
            decls: vec![decl_of::<a::AgentAgyAccountLoginCompletePayload>(cfg)],
            request: Some((
                "AgentAgyAccountLoginCompleteCall",
                a::AgentAgyAccountLoginCompletePayload::inline,
                schema_of::<a::AgentAgyAccountLoginCompletePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.agy-account.login-cancel",
            version: 1,
            wires: &["agent.agy-account.login-cancel"],
            decls: vec![decl_of::<a::AgentAgyAccountLoginCancelPayload>(cfg)],
            request: Some((
                "AgentAgyAccountLoginCancelCall",
                a::AgentAgyAccountLoginCancelPayload::inline,
                schema_of::<a::AgentAgyAccountLoginCancelPayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.agy-account.export-host-bundle",
            version: 1,
            wires: &["agent.agy-account.export-host-bundle"],
            decls: vec![decl_of::<a::AgentAgyAccountExportHostBundlePayload>(cfg)],
            request: Some((
                "AgentAgyAccountExportHostBundleCall",
                a::AgentAgyAccountExportHostBundlePayload::inline,
                schema_of::<a::AgentAgyAccountExportHostBundlePayload>,
            )),
            response: None,
        },
        Unit {
            owner: "core",
            id: "agent.agy-account.activate",
            version: 1,
            wires: &["agent.agy-account.activate"],
            decls: vec![
                decl_of::<a::AgentAgyAccountActivatePayload>(cfg),
                decl_of::<a::AgyMaterializationMode>(cfg),
            ],
            request: Some((
                "AgentAgyAccountActivateCall",
                a::AgentAgyAccountActivatePayload::inline,
                schema_of::<a::AgentAgyAccountActivatePayload>,
            )),
            response: None,
        },
    ]
}

/// Agent-served Memory Runtime P2a units (`#5893`).
fn memory_units(cfg: &ts_rs::Config) -> Vec<Unit> {
    use nession_protocol::contracts::memory::v1 as memory;
    vec![
        Unit {
            owner: "core",
            id: "agent.memory.status",
            version: 1,
            wires: &["agent.memory.status"],
            decls: vec![
                decl_of::<memory::MemoryBatchOutcomeKind>(cfg),
                decl_of::<memory::MemoryFtsRebuildSummary>(cfg),
                decl_of::<memory::AgentMemoryStatusPayload>(cfg),
                decl_of::<memory::AgentMemoryStatusResponse>(cfg),
            ],
            request: Some((
                "AgentMemoryStatusCall",
                memory::AgentMemoryStatusPayload::inline,
                schema_of::<memory::AgentMemoryStatusPayload>,
            )),
            response: Some((
                "AgentMemoryStatusReply",
                memory::AgentMemoryStatusResponse::inline,
                schema_of::<memory::AgentMemoryStatusResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.memory.sync",
            version: 1,
            wires: &["agent.memory.sync"],
            decls: vec![
                decl_of::<memory::MemoryBatchOutcomeKind>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::MemorySyncStatsSummary>(cfg),
                decl_of::<memory::MemoryFtsRebuildSummary>(cfg),
                decl_of::<memory::AgentMemorySyncPayload>(cfg),
                decl_of::<memory::AgentMemorySyncResponse>(cfg),
            ],
            request: Some((
                "AgentMemorySyncCall",
                memory::AgentMemorySyncPayload::inline,
                schema_of::<memory::AgentMemorySyncPayload>,
            )),
            response: Some((
                "AgentMemorySyncReply",
                memory::AgentMemorySyncResponse::inline,
                schema_of::<memory::AgentMemorySyncResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.memory.search",
            version: 1,
            wires: &["agent.memory.search"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::MemoryFtsRebuildSummary>(cfg),
                decl_of::<memory::MemorySearchHitDto>(cfg),
                decl_of::<memory::AgentMemorySearchPayload>(cfg),
                decl_of::<memory::AgentMemorySearchResponse>(cfg),
            ],
            request: Some((
                "AgentMemorySearchCall",
                memory::AgentMemorySearchPayload::inline,
                schema_of::<memory::AgentMemorySearchPayload>,
            )),
            response: Some((
                "AgentMemorySearchReply",
                memory::AgentMemorySearchResponse::inline,
                schema_of::<memory::AgentMemorySearchResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.memory.retrieve",
            version: 1,
            wires: &["agent.memory.retrieve"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::MemoryHotConversationDto>(cfg),
                decl_of::<memory::MemoryColdArchivePointerDto>(cfg),
                decl_of::<memory::MemoryRetrievalCoverageDto>(cfg),
                decl_of::<memory::MemoryColdFetchTriggerKind>(cfg),
                decl_of::<memory::MemoryColdFetchTriggerDto>(cfg),
                decl_of::<memory::MemoryColdFetchRequestDto>(cfg),
                decl_of::<memory::MemoryColdFetchResultDto>(cfg),
                decl_of::<memory::AgentMemoryRetrievePayload>(cfg),
                decl_of::<memory::AgentMemoryRetrieveResponse>(cfg),
            ],
            request: Some((
                "AgentMemoryRetrieveCall",
                memory::AgentMemoryRetrievePayload::inline,
                schema_of::<memory::AgentMemoryRetrievePayload>,
            )),
            response: Some((
                "AgentMemoryRetrieveReply",
                memory::AgentMemoryRetrieveResponse::inline,
                schema_of::<memory::AgentMemoryRetrieveResponse>,
            )),
        },
        // Agent-served curated record mutation units (#5894).
        Unit {
            owner: "core",
            id: "agent.memory.record.stage",
            version: 1,
            wires: &["agent.memory.record.stage"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRecordMutationOutcome>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::MemoryProvenanceDto>(cfg),
                decl_of::<memory::MemoryRecordInputDto>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::AgentMemoryRecordStagePayload>(cfg),
                decl_of::<memory::AgentMemoryRecordMutationResponse>(cfg),
            ],
            request: Some((
                "AgentMemoryRecordStageCall",
                memory::AgentMemoryRecordStagePayload::inline,
                schema_of::<memory::AgentMemoryRecordStagePayload>,
            )),
            response: Some((
                "AgentMemoryRecordStageReply",
                memory::AgentMemoryRecordMutationResponse::inline,
                schema_of::<memory::AgentMemoryRecordMutationResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.memory.record.promote",
            version: 1,
            wires: &["agent.memory.record.promote"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRecordMutationOutcome>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::MemoryProvenanceDto>(cfg),
                decl_of::<memory::MemoryRecordInputDto>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::AgentMemoryRecordPromotePayload>(cfg),
                decl_of::<memory::AgentMemoryRecordMutationResponse>(cfg),
            ],
            request: Some((
                "AgentMemoryRecordPromoteCall",
                memory::AgentMemoryRecordPromotePayload::inline,
                schema_of::<memory::AgentMemoryRecordPromotePayload>,
            )),
            response: Some((
                "AgentMemoryRecordPromoteReply",
                memory::AgentMemoryRecordMutationResponse::inline,
                schema_of::<memory::AgentMemoryRecordMutationResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.memory.record.resolve",
            version: 1,
            wires: &["agent.memory.record.resolve"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRecordMutationOutcome>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::MemoryProvenanceDto>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::AgentMemoryRecordResolvePayload>(cfg),
                decl_of::<memory::AgentMemoryRecordMutationResponse>(cfg),
            ],
            request: Some((
                "AgentMemoryRecordResolveCall",
                memory::AgentMemoryRecordResolvePayload::inline,
                schema_of::<memory::AgentMemoryRecordResolvePayload>,
            )),
            response: Some((
                "AgentMemoryRecordResolveReply",
                memory::AgentMemoryRecordMutationResponse::inline,
                schema_of::<memory::AgentMemoryRecordMutationResponse>,
            )),
        },
        Unit {
            owner: "core",
            id: "agent.memory.record.retract",
            version: 1,
            wires: &["agent.memory.record.retract"],
            decls: vec![
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::AgentMemoryError>(cfg),
                decl_of::<memory::AgentMemoryRecordRetractPayload>(cfg),
                decl_of::<memory::AgentMemoryRecordRetractResponse>(cfg),
            ],
            request: Some((
                "AgentMemoryRecordRetractCall",
                memory::AgentMemoryRecordRetractPayload::inline,
                schema_of::<memory::AgentMemoryRecordRetractPayload>,
            )),
            response: Some((
                "AgentMemoryRecordRetractReply",
                memory::AgentMemoryRecordRetractResponse::inline,
                schema_of::<memory::AgentMemoryRecordRetractResponse>,
            )),
        },
        // Server-served Memory Runtime P2b policy & orchestration units (#5894).
        Unit {
            owner: "core",
            id: "server.memory.config.get",
            version: 1,
            wires: &["server.memory.config.get"],
            decls: vec![
                decl_of::<memory::ServerMemoryShardPolicyDto>(cfg),
                decl_of::<memory::ServerMemoryShardEntryDto>(cfg),
                decl_of::<memory::ServerMemoryShardCatalogDto>(cfg),
                decl_of::<memory::ServerMemoryProjectPolicy>(cfg),
                decl_of::<memory::ServerMemoryConfigGetPayload>(cfg),
                decl_of::<memory::ServerMemoryConfigGetResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryConfigGetCall",
                memory::ServerMemoryConfigGetPayload::inline,
                schema_of::<memory::ServerMemoryConfigGetPayload>,
            )),
            response: Some((
                "ServerMemoryConfigGetReply",
                memory::ServerMemoryConfigGetResponsePayload::inline,
                schema_of::<memory::ServerMemoryConfigGetResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.config.update",
            version: 1,
            wires: &["server.memory.config.update"],
            decls: vec![
                decl_of::<memory::ServerMemoryShardPolicyDto>(cfg),
                decl_of::<memory::ServerMemoryShardEntryDto>(cfg),
                decl_of::<memory::ServerMemoryShardCatalogDto>(cfg),
                decl_of::<memory::ServerMemoryProjectPolicy>(cfg),
                decl_of::<memory::ServerMemoryConfigUpdatePayload>(cfg),
                decl_of::<memory::ServerMemoryConfigUpdateResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryConfigUpdateCall",
                memory::ServerMemoryConfigUpdatePayload::inline,
                schema_of::<memory::ServerMemoryConfigUpdatePayload>,
            )),
            response: Some((
                "ServerMemoryConfigUpdateReply",
                memory::ServerMemoryConfigUpdateResponsePayload::inline,
                schema_of::<memory::ServerMemoryConfigUpdateResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.status",
            version: 1,
            wires: &["server.memory.status"],
            decls: vec![
                decl_of::<memory::MemoryBatchOutcomeKind>(cfg),
                decl_of::<memory::MemoryFtsRebuildSummary>(cfg),
                decl_of::<memory::AgentMemoryStatusResponse>(cfg),
                decl_of::<memory::ServerMemoryShardPolicyDto>(cfg),
                decl_of::<memory::ServerMemoryShardEntryDto>(cfg),
                decl_of::<memory::ServerMemoryShardCatalogDto>(cfg),
                decl_of::<memory::ServerMemoryProjectPolicy>(cfg),
                decl_of::<memory::ServerMemoryProjectPolicySummary>(cfg),
                decl_of::<memory::ServerMemoryAgentStatusDto>(cfg),
                decl_of::<memory::ServerMemoryStatusPayload>(cfg),
                decl_of::<memory::ServerMemoryStatusResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryStatusCall",
                memory::ServerMemoryStatusPayload::inline,
                schema_of::<memory::ServerMemoryStatusPayload>,
            )),
            response: Some((
                "ServerMemoryStatusReply",
                memory::ServerMemoryStatusResponsePayload::inline,
                schema_of::<memory::ServerMemoryStatusResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.search",
            version: 1,
            wires: &["server.memory.search"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::ServerMemorySearchHitDto>(cfg),
                decl_of::<memory::ServerMemoryAgentCoverageDto>(cfg),
                decl_of::<memory::ServerMemorySearchPayload>(cfg),
                decl_of::<memory::ServerMemorySearchResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemorySearchCall",
                memory::ServerMemorySearchPayload::inline,
                schema_of::<memory::ServerMemorySearchPayload>,
            )),
            response: Some((
                "ServerMemorySearchReply",
                memory::ServerMemorySearchResponsePayload::inline,
                schema_of::<memory::ServerMemorySearchResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.retrieve",
            version: 1,
            wires: &["server.memory.retrieve"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRetrievalCoverageDto>(cfg),
                decl_of::<memory::MemoryColdFetchTriggerKind>(cfg),
                decl_of::<memory::MemoryColdFetchTriggerDto>(cfg),
                decl_of::<memory::MemoryColdFetchRequestDto>(cfg),
                decl_of::<memory::MemoryColdFetchResultDto>(cfg),
                decl_of::<memory::ServerMemoryCuratedRecordDto>(cfg),
                decl_of::<memory::ServerMemoryHotConversationDto>(cfg),
                decl_of::<memory::ServerMemoryColdArchivePointerDto>(cfg),
                decl_of::<memory::ServerMemoryAgentCoverageDto>(cfg),
                decl_of::<memory::ServerMemoryRetrievePayload>(cfg),
                decl_of::<memory::ServerMemoryRetrieveResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryRetrieveCall",
                memory::ServerMemoryRetrievePayload::inline,
                schema_of::<memory::ServerMemoryRetrievePayload>,
            )),
            response: Some((
                "ServerMemoryRetrieveReply",
                memory::ServerMemoryRetrieveResponsePayload::inline,
                schema_of::<memory::ServerMemoryRetrieveResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.record.stage",
            version: 1,
            wires: &["server.memory.record.stage"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRecordMutationOutcome>(cfg),
                decl_of::<memory::MemoryProvenanceDto>(cfg),
                decl_of::<memory::MemoryRecordInputDto>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::ServerMemoryRecordStagePayload>(cfg),
                decl_of::<memory::ServerMemoryRecordMutationResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryRecordStageCall",
                memory::ServerMemoryRecordStagePayload::inline,
                schema_of::<memory::ServerMemoryRecordStagePayload>,
            )),
            response: Some((
                "ServerMemoryRecordStageReply",
                memory::ServerMemoryRecordMutationResponsePayload::inline,
                schema_of::<memory::ServerMemoryRecordMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.record.promote",
            version: 1,
            wires: &["server.memory.record.promote"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRecordMutationOutcome>(cfg),
                decl_of::<memory::MemoryProvenanceDto>(cfg),
                decl_of::<memory::MemoryRecordInputDto>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::ServerMemoryRecordPromotePayload>(cfg),
                decl_of::<memory::ServerMemoryRecordMutationResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryRecordPromoteCall",
                memory::ServerMemoryRecordPromotePayload::inline,
                schema_of::<memory::ServerMemoryRecordPromotePayload>,
            )),
            response: Some((
                "ServerMemoryRecordPromoteReply",
                memory::ServerMemoryRecordMutationResponsePayload::inline,
                schema_of::<memory::ServerMemoryRecordMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.record.resolve",
            version: 1,
            wires: &["server.memory.record.resolve"],
            decls: vec![
                decl_of::<memory::MemoryRecordKind>(cfg),
                decl_of::<memory::MemoryRecordScope>(cfg),
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::MemoryRecordMutationOutcome>(cfg),
                decl_of::<memory::MemoryProvenanceDto>(cfg),
                decl_of::<memory::MemoryCuratedRecordDto>(cfg),
                decl_of::<memory::ServerMemoryRecordResolvePayload>(cfg),
                decl_of::<memory::ServerMemoryRecordMutationResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryRecordResolveCall",
                memory::ServerMemoryRecordResolvePayload::inline,
                schema_of::<memory::ServerMemoryRecordResolvePayload>,
            )),
            response: Some((
                "ServerMemoryRecordResolveReply",
                memory::ServerMemoryRecordMutationResponsePayload::inline,
                schema_of::<memory::ServerMemoryRecordMutationResponsePayload>,
            )),
        },
        Unit {
            owner: "core",
            id: "server.memory.record.retract",
            version: 1,
            wires: &["server.memory.record.retract"],
            decls: vec![
                decl_of::<memory::MemoryRecordStatus>(cfg),
                decl_of::<memory::ServerMemoryRecordRetractPayload>(cfg),
                decl_of::<memory::ServerMemoryRecordRetractResponsePayload>(cfg),
            ],
            request: Some((
                "ServerMemoryRecordRetractCall",
                memory::ServerMemoryRecordRetractPayload::inline,
                schema_of::<memory::ServerMemoryRecordRetractPayload>,
            )),
            response: Some((
                "ServerMemoryRecordRetractReply",
                memory::ServerMemoryRecordRetractResponsePayload::inline,
                schema_of::<memory::ServerMemoryRecordRetractResponsePayload>,
            )),
        },
    ]
}
