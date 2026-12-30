//! Single canonical versioned Timer Executor Registry on the Agent (#3809).
//!
//! Ownership boundaries:
//! - Every schedulable Action / Executor is contributed explicitly by Core or
//!   an Extension via [`TimerExecutorHandler`]. MCP Tools and Protocol Units
//!   are **never** auto-registered here.
//! - Duplicate `(executor_type, executor_version)` registrations are rejected
//!   at composition time naming both contributors.
//! - Dispatch validates existence, availability, authorization permissions,
//!   and the declared JSON Schema fail-closed before any `prepare` or `start`
//!   side effect runs.
//! - Stage 4 (`#5675`) registers the P0 `session` v1 Executor directly into
//!   this Registry — no second registry may exist.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    MaterializedExecution, TimerExecutorAvailability, TimerExecutorBinding,
    TimerExecutorDescriptor, TimerExecutorKey, TimerSessionCleanupStatus,
};
use nession_protocol::contracts::worker::prompt_composer::ResolvedWorkContext;
use serde_json::{Map, Value};
use thiserror::Error;

/// Context passed to [`TimerExecutorHandler::validate_config`].
#[derive(Debug, Clone)]
pub struct ExecutorValidationContext {
    pub agent_id: String,
    pub timer_id: String,
    pub owner_kind: String,
    pub owner_id: String,
    pub granted_permissions: Vec<String>,
}

/// Invocation context shared by `prepare` and `start`.
#[derive(Debug, Clone)]
pub struct ExecutorInvocationContext {
    pub run_id: String,
    pub timer_id: String,
    pub agent_id: String,
    pub epoch: u64,
    pub desired_revision: u64,
    pub config_revision: u64,
    pub planned_slot_ms: i64,
    pub attempt: u32,
    pub idempotency_key: String,
    pub config: Value,
    pub granted_permissions: Vec<String>,
    pub fencing_token: String,
    /// Server pre-materialized execution snapshot (#5771) persisted `0600` on Agent.
    pub materialized: Option<MaterializedExecution>,
    /// Ephemeral live Work context resolved for online manual triggers (#5771).
    pub resolved_work_context: Option<ResolvedWorkContext>,
}

/// Receipt returned by [`TimerExecutorHandler::prepare`].
#[derive(Debug, Clone, Default)]
pub struct ExecutorPrepareReceipt {
    pub prepared_ref: Option<String>,
    /// Sorted unique ENV variable key names only (values are never logged, #5773).
    pub env_keys: Vec<String>,
    /// `work_ref` augmentation status (`present:<ref>` or `none`, #5773).
    pub work_ref_status: Option<String>,
    /// Concise non-secret detail line for the `prepared` Timeline stage (#5773).
    pub detail: Option<String>,
}

/// Optional Session & managed-lifecycle lineage returned by Session-aware
/// Executors (#5675) and persisted durably on [`TimerRunRecord`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutorSessionMeta {
    pub session_name: Option<String>,
    pub session_instance_id: Option<String>,
    pub provider_id: Option<String>,
    pub conversation_id: Option<String>,
    pub native_turn_ref: Option<String>,
    pub event_cursor: Option<String>,
    pub business_outcome: Option<String>,
    pub cleanup_status: Option<TimerSessionCleanupStatus>,
    pub keep_session: Option<bool>,
    pub attention_reason: Option<String>,
    // ── Multi-execution lineage (#5771) ─────────────────────────────────
    pub worker_id: Option<String>,
    pub worker_revision: Option<u64>,
    pub runtime_instance_id: Option<String>,
    pub work_ref: Option<String>,
    // ── Agent-local Timeline metadata (#5773) ───────────────────────────
    pub working_dir: Option<String>,
    pub sandbox_profile: Option<String>,
    pub work_binding_status: Option<String>,
    pub quiet_terminal_ticks: u32,
}

/// Outcome returned by [`TimerExecutorHandler::start`].
#[derive(Debug, Clone)]
pub enum ExecutorStartReceipt {
    /// Execution finished synchronously inside `start`.
    Completed {
        submission_receipt: String,
        result_ref: Option<String>,
        result_summary: Option<String>,
        raw_log: Option<String>,
        session_meta: Option<ExecutorSessionMeta>,
    },
    /// Execution has been durably submitted and continues asynchronously.
    InFlight {
        submission_receipt: String,
        external_ref: Option<String>,
        session_meta: Option<ExecutorSessionMeta>,
    },
}

/// Context passed to [`TimerExecutorHandler::observe`].
#[derive(Debug, Clone)]
pub struct ExecutorObserveContext {
    pub run_id: String,
    pub timer_id: String,
    pub submission_receipt: Option<String>,
    pub external_ref: Option<String>,
    pub event_cursor: Option<String>,
    pub session_name: Option<String>,
    pub session_instance_id: Option<String>,
    pub runtime_instance_id: Option<String>,
    pub provider_id: Option<String>,
    pub native_turn_ref: Option<String>,
}

/// Observation reported by [`TimerExecutorHandler::observe`].
#[derive(Debug, Clone)]
pub enum ExecutorObservation {
    Running {
        session_meta: Option<ExecutorSessionMeta>,
    },
    WaitingAttention {
        reason: String,
        session_meta: Option<ExecutorSessionMeta>,
    },
    Completed {
        result_ref: Option<String>,
        result_summary: Option<String>,
        raw_log: Option<String>,
        session_meta: Option<ExecutorSessionMeta>,
    },
    Failed {
        reason: String,
        raw_log: Option<String>,
        session_meta: Option<ExecutorSessionMeta>,
    },
    Unknown {
        reason: String,
        session_meta: Option<ExecutorSessionMeta>,
    },
}

/// Context passed to [`TimerExecutorHandler::cancel`].
#[derive(Debug, Clone)]
pub struct ExecutorCancelContext {
    pub run_id: String,
    pub timer_id: String,
    pub submission_receipt: Option<String>,
    pub reason: String,
    pub session_name: Option<String>,
    pub session_instance_id: Option<String>,
    pub runtime_instance_id: Option<String>,
    pub provider_id: Option<String>,
    pub native_turn_ref: Option<String>,
}

/// Outcome returned by [`TimerExecutorHandler::cancel`].
#[derive(Debug, Clone)]
pub enum ExecutorCancelOutcome {
    Stopped { reason: Option<String> },
    Ambiguous { reason: String },
}

/// Context passed to [`TimerExecutorHandler::finalize`].
#[derive(Debug, Clone)]
pub struct ExecutorFinalizeContext {
    pub run_id: String,
    pub timer_id: String,
    pub submission_receipt: Option<String>,
    pub succeeded: bool,
    pub result_ref: Option<String>,
    pub keep_session: bool,
}

/// Outcome of [`TimerExecutorHandler::finalize`] carrying optional independent
/// cleanup status (#5675).
#[derive(Debug, Clone, Default)]
pub struct ExecutorFinalizeReceipt {
    pub cleanup_status: Option<TimerSessionCleanupStatus>,
    pub cleanup_note: Option<String>,
}

/// Structured error returned by a [`TimerExecutorHandler`].
#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct ExecutorError {
    pub blocking: bool,
    pub possible_external_side_effect: bool,
    pub message: String,
    pub raw_log: Option<String>,
}

impl ExecutorError {
    pub fn blocked(message: impl Into<String>) -> Self {
        Self {
            blocking: true,
            possible_external_side_effect: false,
            message: message.into(),
            raw_log: None,
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            blocking: false,
            possible_external_side_effect: false,
            message: message.into(),
            raw_log: None,
        }
    }

    pub fn unknown(message: impl Into<String>) -> Self {
        Self {
            blocking: false,
            possible_external_side_effect: true,
            message: message.into(),
            raw_log: None,
        }
    }

    pub fn with_raw_log(mut self, raw_log: impl Into<String>) -> Self {
        self.raw_log = Some(raw_log.into());
        self
    }
}

/// Contract implemented by every Core or Extension Timer Executor (#3809/#5675).
#[async_trait]
pub trait TimerExecutorHandler: Send + Sync {
    fn descriptor(&self) -> TimerExecutorDescriptor;

    fn validate_config(
        &self,
        _config: &Value,
        _ctx: &ExecutorValidationContext,
    ) -> Result<(), ExecutorError> {
        Ok(())
    }

    async fn prepare(
        &self,
        _ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorPrepareReceipt, ExecutorError> {
        Ok(ExecutorPrepareReceipt::default())
    }

    async fn start(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorStartReceipt, ExecutorError>;

    async fn observe(
        &self,
        _ctx: &ExecutorObserveContext,
    ) -> Result<ExecutorObservation, ExecutorError> {
        Ok(ExecutorObservation::Unknown {
            reason: "executor does not implement async observation".into(),
            session_meta: None,
        })
    }

    async fn cancel(
        &self,
        _ctx: &ExecutorCancelContext,
    ) -> Result<ExecutorCancelOutcome, ExecutorError> {
        Ok(ExecutorCancelOutcome::Ambiguous {
            reason: "executor does not confirm cancellation".into(),
        })
    }

    async fn finalize(
        &self,
        _ctx: &ExecutorFinalizeContext,
    ) -> Result<ExecutorFinalizeReceipt, ExecutorError> {
        Ok(ExecutorFinalizeReceipt::default())
    }

    /// Atomically detach a managed resource (e.g. `keep_session = true`) and
    /// fence any concurrent or future auto-reclaim (#5675).
    async fn on_keep_session(&self, _run_id: &str) -> Result<(), ExecutorError> {
        Ok(())
    }
}

/// Errors produced when composing or querying [`ExecutorRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExecutorRegistryError {
    #[error(
        "duplicate executor registration for `{executor_type}` v{executor_version}: \
         claimed by both `{existing_owner}` and `{new_owner}`"
    )]
    DuplicateKey {
        executor_type: String,
        executor_version: u32,
        existing_owner: String,
        new_owner: String,
    },
    #[error("executor descriptor invalid for `{executor_type}` v{executor_version}: {reason}")]
    InvalidDescriptor {
        executor_type: String,
        executor_version: u32,
        reason: String,
    },
    #[error("executor `{executor_type}` v{executor_version} is not registered")]
    NotFound {
        executor_type: String,
        executor_version: u32,
    },
    #[error("executor `{executor_type}` v{executor_version} is {availability}: {reason}")]
    Unavailable {
        executor_type: String,
        executor_version: u32,
        availability: String,
        reason: String,
    },
    #[error(
        "caller lacks required permission `{permission}` for executor `{executor_type}` v{executor_version}"
    )]
    Unauthorized {
        executor_type: String,
        executor_version: u32,
        permission: String,
    },
    #[error("executor config schema mismatch for `{executor_type}` v{executor_version}: {reason}")]
    SchemaInvalid {
        executor_type: String,
        executor_version: u32,
        reason: String,
    },
    #[error("executor config rejected for `{executor_type}` v{executor_version}: {reason}")]
    ConfigRejected {
        executor_type: String,
        executor_version: u32,
        reason: String,
    },
}

/// Builder for the single immutable [`ExecutorRegistry`].
#[derive(Default)]
pub struct ExecutorRegistryBuilder {
    handlers: BTreeMap<TimerExecutorKey, Arc<dyn TimerExecutorHandler>>,
}

impl ExecutorRegistryBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one explicit versioned Executor contribution. Duplicate keys
    /// fail closed naming both contributors.
    pub fn register(
        &mut self,
        handler: Arc<dyn TimerExecutorHandler>,
    ) -> Result<&mut Self, ExecutorRegistryError> {
        let desc = handler.descriptor();
        let exec_type = desc.executor_type.trim();
        if exec_type.is_empty()
            || !exec_type.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            })
        {
            return Err(ExecutorRegistryError::InvalidDescriptor {
                executor_type: desc.executor_type,
                executor_version: desc.executor_version,
                reason: "executor_type must be a non-empty lowercase identifier".into(),
            });
        }
        if desc.executor_version == 0 {
            return Err(ExecutorRegistryError::InvalidDescriptor {
                executor_type: desc.executor_type,
                executor_version: desc.executor_version,
                reason: "executor_version must be >= 1".into(),
            });
        }
        if desc.owner.trim().is_empty() {
            return Err(ExecutorRegistryError::InvalidDescriptor {
                executor_type: desc.executor_type,
                executor_version: desc.executor_version,
                reason: "owner must not be empty".into(),
            });
        }
        let key = TimerExecutorKey {
            executor_type: exec_type.to_string(),
            executor_version: desc.executor_version,
        };
        if let Some(existing) = self.handlers.get(&key) {
            return Err(ExecutorRegistryError::DuplicateKey {
                executor_type: key.executor_type,
                executor_version: key.executor_version,
                existing_owner: existing.descriptor().owner,
                new_owner: desc.owner,
            });
        }
        self.handlers.insert(key, handler);
        Ok(self)
    }

    pub fn build(self) -> ExecutorRegistry {
        ExecutorRegistry {
            handlers: self.handlers,
        }
    }
}

/// Immutable, composition-time-verified Registry of schedulable Executors.
#[derive(Default)]
pub struct ExecutorRegistry {
    handlers: BTreeMap<TimerExecutorKey, Arc<dyn TimerExecutorHandler>>,
}

impl ExecutorRegistry {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn descriptors(&self) -> Vec<TimerExecutorDescriptor> {
        self.handlers.values().map(|h| h.descriptor()).collect()
    }

    pub fn get(
        &self,
        executor_type: &str,
        executor_version: u32,
    ) -> Option<Arc<dyn TimerExecutorHandler>> {
        let key = TimerExecutorKey {
            executor_type: executor_type.to_string(),
            executor_version,
        };
        self.handlers.get(&key).cloned()
    }

    /// Resolve, check availability, enforce permissions, validate JSON Schema,
    /// and run the handler's `validate_config` — strictly fail-closed with zero
    /// side effect on any error.
    pub fn validate_and_authorize(
        &self,
        binding: &TimerExecutorBinding,
        granted_permissions: &[String],
        ctx: &ExecutorValidationContext,
    ) -> Result<Arc<dyn TimerExecutorHandler>, ExecutorRegistryError> {
        let key = TimerExecutorKey {
            executor_type: binding.executor_type.clone(),
            executor_version: binding.executor_version,
        };
        let Some(handler) = self.handlers.get(&key) else {
            return Err(ExecutorRegistryError::NotFound {
                executor_type: key.executor_type,
                executor_version: key.executor_version,
            });
        };
        let desc = handler.descriptor();
        if desc.availability != TimerExecutorAvailability::Available {
            return Err(ExecutorRegistryError::Unavailable {
                executor_type: key.executor_type,
                executor_version: key.executor_version,
                availability: desc.availability.as_str().to_string(),
                reason: desc
                    .availability_reason
                    .unwrap_or_else(|| "executor is not available on this Agent".into()),
            });
        }
        let granted: BTreeSet<&str> = granted_permissions.iter().map(String::as_str).collect();
        for perm in &desc.required_permissions {
            if !granted.contains(perm.as_str()) {
                return Err(ExecutorRegistryError::Unauthorized {
                    executor_type: key.executor_type,
                    executor_version: key.executor_version,
                    permission: perm.clone(),
                });
            }
        }
        if let Err(reason) = validate_against_schema(&desc.input_schema, &binding.config, "config")
        {
            return Err(ExecutorRegistryError::SchemaInvalid {
                executor_type: key.executor_type,
                executor_version: key.executor_version,
                reason,
            });
        }
        if let Err(err) = handler.validate_config(&binding.config, ctx) {
            return Err(ExecutorRegistryError::ConfigRejected {
                executor_type: key.executor_type,
                executor_version: key.executor_version,
                reason: err.message,
            });
        }
        Ok(Arc::clone(handler))
    }
}

/// Deterministic subset JSON Schema validator (object/array/string/integer/
/// number/boolean/null, `required`, `properties`, `enum`,
/// `additionalProperties: false`, `items`). Fails closed on mismatches.
pub fn validate_against_schema(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };
    if let Some(type_spec) = schema_obj.get("type") {
        let match_one = |expected_type: &str| -> Result<bool, String> {
            Ok(match expected_type {
                "object" => value.is_object(),
                "array" => value.is_array(),
                "string" => value.is_string(),
                "integer" => value.is_i64() || value.is_u64(),
                "number" => value.is_number(),
                "boolean" => value.is_boolean(),
                "null" => value.is_null(),
                other => return Err(format!("{path}: unsupported schema type `{other}`")),
            })
        };
        if let Some(expected_type) = type_spec.as_str() {
            if !match_one(expected_type)? {
                return Err(format!("{path}: expected JSON type `{expected_type}`"));
            }
        } else if let Some(types) = type_spec.as_array() {
            let mut matched = false;
            let mut names = Vec::with_capacity(types.len());
            for entry in types {
                let Some(expected_type) = entry.as_str() else {
                    return Err(format!("{path}: unsupported non-string schema type entry"));
                };
                names.push(expected_type);
                if match_one(expected_type)? {
                    matched = true;
                }
            }
            if !matched {
                return Err(format!(
                    "{path}: expected JSON type in [{}]",
                    names.join(", ")
                ));
            }
        }
    }
    if let Some(allowed) = schema_obj.get("enum").and_then(Value::as_array) {
        if !allowed.iter().any(|candidate| candidate == value) {
            return Err(format!("{path}: value is not in allowed enum set"));
        }
    }
    if let Some(obj) = value.as_object() {
        validate_object_schema(schema_obj, obj, path)?;
    }
    if let Some(arr) = value.as_array() {
        if let Some(items_schema) = schema_obj.get("items") {
            for (idx, item) in arr.iter().enumerate() {
                validate_against_schema(items_schema, item, &format!("{path}[{idx}]"))?;
            }
        }
    }
    Ok(())
}

fn validate_object_schema(
    schema_obj: &Map<String, Value>,
    obj: &Map<String, Value>,
    path: &str,
) -> Result<(), String> {
    if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
        for req in required {
            if let Some(key) = req.as_str() {
                if !obj.contains_key(key) {
                    return Err(format!("{path}: missing required field `{key}`"));
                }
            }
        }
    }
    let props = schema_obj.get("properties").and_then(Value::as_object);
    let disallow_extra = schema_obj
        .get("additionalProperties")
        .and_then(Value::as_bool)
        == Some(false);
    for (k, v) in obj {
        if let Some(prop_map) = props {
            if let Some(prop_schema) = prop_map.get(k) {
                validate_against_schema(prop_schema, v, &format!("{path}.{k}"))?;
                continue;
            }
        }
        if disallow_extra {
            return Err(format!("{path}: unexpected field `{k}`"));
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use nession_protocol::contracts::timer::v1::TimerExecutorSideEffect;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct TestExtensionAction {
        pub descriptor: TimerExecutorDescriptor,
        pub executions: Arc<AtomicUsize>,
    }

    impl TestExtensionAction {
        pub fn available(owner: &str, executor_type: &str, version: u32) -> Self {
            Self {
                descriptor: TimerExecutorDescriptor {
                    executor_type: executor_type.into(),
                    executor_version: version,
                    owner: owner.into(),
                    description: "Test Extension Action".into(),
                    input_schema: json!({
                        "type": "object",
                        "required": ["message"],
                        "additionalProperties": false,
                        "properties": {
                            "message": { "type": "string" },
                            "mode": { "type": "string", "enum": ["dry_run", "commit"] },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "retries": { "type": "integer" }
                        }
                    }),
                    output_schema: json!({ "type": "object" }),
                    portability: vec!["linux".into(), "macos".into()],
                    availability: TimerExecutorAvailability::Available,
                    availability_reason: None,
                    required_permissions: vec!["ext.test.run".into()],
                    side_effect: TimerExecutorSideEffect::Mutating,
                    supports_idempotent_replay: true,
                    supports_cancellation: true,
                },
                executions: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[async_trait]
    impl TimerExecutorHandler for TestExtensionAction {
        fn descriptor(&self) -> TimerExecutorDescriptor {
            self.descriptor.clone()
        }

        async fn start(
            &self,
            ctx: &ExecutorInvocationContext,
        ) -> Result<ExecutorStartReceipt, ExecutorError> {
            self.executions.fetch_add(1, Ordering::SeqCst);
            Ok(ExecutorStartReceipt::Completed {
                submission_receipt: format!("rcpt-{}", ctx.run_id),
                result_ref: Some(format!("res-{}", ctx.run_id)),
                result_summary: Some("test action completed".into()),
                raw_log: Some("raw local output".into()),
                session_meta: None,
            })
        }

        async fn cancel(
            &self,
            _ctx: &ExecutorCancelContext,
        ) -> Result<ExecutorCancelOutcome, ExecutorError> {
            Ok(ExecutorCancelOutcome::Stopped {
                reason: Some("cancelled by test".into()),
            })
        }
    }

    fn val_ctx() -> ExecutorValidationContext {
        ExecutorValidationContext {
            agent_id: "agent-a".into(),
            timer_id: "timer-1".into(),
            owner_kind: "project".into(),
            owner_id: "proj-1".into(),
            granted_permissions: vec![],
        }
    }

    #[test]
    fn duplicate_key_registration_fails_closed_naming_both_owners() {
        let mut builder = ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(TestExtensionAction::available(
                "ext-alpha",
                "ext.notify",
                1,
            )))
            .unwrap();
        let err = builder
            .register(Arc::new(TestExtensionAction::available(
                "ext-beta",
                "ext.notify",
                1,
            )))
            .err()
            .unwrap();
        assert_eq!(
            err,
            ExecutorRegistryError::DuplicateKey {
                executor_type: "ext.notify".into(),
                executor_version: 1,
                existing_owner: "ext-alpha".into(),
                new_owner: "ext-beta".into(),
            }
        );
    }

    #[test]
    fn registry_rejects_absent_disabled_unauthorized_and_schema_incompatible() {
        let mut disabled = TestExtensionAction::available("ext-disabled", "ext.off", 1);
        disabled.descriptor.availability = TimerExecutorAvailability::Disabled;
        disabled.descriptor.availability_reason = Some("consumer uninstalled".into());

        let active = Arc::new(TestExtensionAction::available("ext-alpha", "ext.notify", 1));
        let exec_count = Arc::clone(&active.executions);

        let mut builder = ExecutorRegistryBuilder::new();
        builder.register(active).unwrap();
        builder.register(Arc::new(disabled)).unwrap();
        let reg = builder.build();

        let ctx = val_ctx();
        // Absent
        let absent = TimerExecutorBinding {
            executor_type: "ext.missing".into(),
            executor_version: 1,
            config_revision: 1,
            config: json!({}),
        };
        assert!(matches!(
            reg.validate_and_authorize(&absent, &["ext.test.run".into()], &ctx),
            Err(ExecutorRegistryError::NotFound { .. })
        ));

        // Disabled
        let off = TimerExecutorBinding {
            executor_type: "ext.off".into(),
            executor_version: 1,
            config_revision: 1,
            config: json!({ "message": "hi" }),
        };
        assert!(matches!(
            reg.validate_and_authorize(&off, &["ext.test.run".into()], &ctx),
            Err(ExecutorRegistryError::Unavailable { .. })
        ));

        // Unauthorized (Project ownership alone grants NO execution right)
        let valid = TimerExecutorBinding {
            executor_type: "ext.notify".into(),
            executor_version: 1,
            config_revision: 1,
            config: json!({ "message": "hi", "mode": "dry_run" }),
        };
        assert!(matches!(
            reg.validate_and_authorize(&valid, &[], &ctx),
            Err(ExecutorRegistryError::Unauthorized { .. })
        ));

        // Schema-incompatible (missing required field, unexpected field, bad enum)
        for bad_cfg in [
            json!({}),
            json!({ "message": "hi", "extra": true }),
            json!({ "message": "hi", "mode": "invalid" }),
            json!({ "message": 123 }),
            json!({ "message": "hi", "tags": [1] }),
        ] {
            let b = TimerExecutorBinding {
                config: bad_cfg,
                ..valid.clone()
            };
            assert!(matches!(
                reg.validate_and_authorize(&b, &["ext.test.run".into()], &ctx),
                Err(ExecutorRegistryError::SchemaInvalid { .. })
            ));
        }

        // Valid succeeds without executing side effects during validation
        assert!(reg
            .validate_and_authorize(&valid, &["ext.test.run".into()], &ctx)
            .is_ok());
        assert_eq!(exec_count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn invalid_descriptor_is_rejected() {
        let mut bad = TestExtensionAction::available("ext", "BadKey!", 1);
        let mut builder = ExecutorRegistryBuilder::new();
        assert!(matches!(
            builder.register(Arc::new(bad.clone_descriptor())),
            Err(ExecutorRegistryError::InvalidDescriptor { .. })
        ));
        bad.descriptor.executor_type = "ok.key".into();
        bad.descriptor.executor_version = 0;
        assert!(matches!(
            builder.register(Arc::new(bad.clone_descriptor())),
            Err(ExecutorRegistryError::InvalidDescriptor { .. })
        ));
    }

    impl TestExtensionAction {
        fn clone_descriptor(&self) -> Self {
            Self {
                descriptor: self.descriptor.clone(),
                executions: Arc::clone(&self.executions),
            }
        }
    }
}
