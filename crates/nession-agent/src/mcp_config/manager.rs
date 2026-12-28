//! MCP Configuration Management domain manager (`#3251`).
//!
//! Strictly independent from `crate::skills::SkillManager`.
//! Configuration facts ONLY: never executes stdio commands, never connects to
//! HTTP/SSE URLs, never probes reachability, never lists or calls MCP tools.

use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpAdapterInfo, McpAdapterPartialError, McpBindingSummary,
    McpConfigAdaptersResponse, McpConfigDetail, McpConfigErrorKind, McpConfigGetResponse,
    McpConfigListResponse, McpConfigMutationResponse, McpConfigOwnership, McpConfigRemoveResponse,
    McpConfigSharePreviewResponse, McpDefinitionInput, McpDefinitionView, McpExplicitCredential,
    McpGroup, McpInstanceSummary, McpSecretAction, McpSecretMutation, McpSharePreview,
    McpTransportKind,
};
use uuid::Uuid;

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::{
    sha256_hex, validate_resource_name, ScopedPreviewTokenStore, PREVIEW_TOKEN_TTL,
};
use crate::mcp_config::adapter::{DesiredMcpEntry, McpAdapterRegistry, NativeMcpEntry};
use crate::mcp_config::bindings::{
    load_bindings, with_bindings_lock, McpBindingRecord, McpBindingsFile, McpManagedEntry,
};
use crate::mcp_config::error::McpConfigDomainError;
use crate::mcp_config::redaction::{
    list_excluded_credentials, parse_env_var_ref, redact_kv_map, sanitize_url_for_display,
    validate_http_url,
};

type McpInventoryScan = (
    Vec<McpAdapterInfo>,
    Vec<McpInstanceSummary>,
    Vec<McpAdapterPartialError>,
    McpBindingsFile,
);

#[derive(Debug, Clone)]
pub struct McpSharePreviewRecord {
    pub source_adapter: McpAdapterId,
    pub source_name: String,
    pub source_revision: String,
    pub target_adapter: McpAdapterId,
    pub target_name: String,
    pub conflict: bool,
    pub unsupported_reason: Option<String>,
    /// Non-secret base definition (literal secrets deliberately stripped!).
    pub non_secret_desired: DesiredMcpEntry,
}

pub struct McpManager {
    registry: McpAdapterRegistry,
    previews: ScopedPreviewTokenStore<McpSharePreviewRecord, McpConfigMutationResponse>,
}

impl Default for McpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpManager {
    pub fn new() -> Self {
        Self::with_registry(McpAdapterRegistry::with_default_adapters())
    }

    pub fn with_registry(registry: McpAdapterRegistry) -> Self {
        Self {
            registry,
            previews: ScopedPreviewTokenStore::new(PREVIEW_TOKEN_TTL),
        }
    }

    #[cfg(test)]
    pub fn expire_preview_for_test(&self, token: &str) {
        self.previews.expire_for_test(token);
    }

    pub fn list_adapters(&self, ctx: &AuthorizedSessionContext) -> McpConfigAdaptersResponse {
        let adapters = self
            .registry
            .all()
            .into_iter()
            .map(|a| a.inspect(ctx))
            .collect();
        McpConfigAdaptersResponse {
            session_id: ctx.session_id.clone(),
            instance_id: ctx.instance_id.clone(),
            ok: true,
            context_key: Some(ctx.context_key.clone()),
            os_user: Some(ctx.os_user.clone()),
            adapters,
            error: None,
        }
    }

    pub fn list_configs(&self, ctx: &AuthorizedSessionContext) -> McpConfigListResponse {
        let (adapters, summaries, partial_errors, bindings) = match self.collect_inventory(ctx) {
            Ok(data) => data,
            Err(err) => {
                return McpConfigListResponse {
                    session_id: ctx.session_id.clone(),
                    instance_id: ctx.instance_id.clone(),
                    ok: false,
                    context_key: Some(ctx.context_key.clone()),
                    os_user: Some(ctx.os_user.clone()),
                    adapters: Vec::new(),
                    groups: Vec::new(),
                    partial_errors: Vec::new(),
                    error: Some(err.into_proto()),
                };
            }
        };
        let groups = group_mcp_instances(summaries, &bindings);
        McpConfigListResponse {
            session_id: ctx.session_id.clone(),
            instance_id: ctx.instance_id.clone(),
            ok: true,
            context_key: Some(ctx.context_key.clone()),
            os_user: Some(ctx.os_user.clone()),
            adapters,
            groups,
            partial_errors,
            error: None,
        }
    }

    pub fn get_config(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
    ) -> McpConfigGetResponse {
        match self.build_detail(ctx, config_instance_id) {
            Ok(detail) => McpConfigGetResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                detail: Some(detail),
                error: None,
            },
            Err(err) => McpConfigGetResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                error: Some(err.into_proto()),
            },
        }
    }

    pub fn create_config(
        &self,
        ctx: &AuthorizedSessionContext,
        adapter_id: McpAdapterId,
        input: McpDefinitionInput,
    ) -> McpConfigMutationResponse {
        match self.create_config_inner(ctx, adapter_id, input) {
            Ok(detail) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                message: Some(format!(
                    "Created MCP definition '{}' in {}",
                    detail.instance.name,
                    detail.instance.adapter.as_str()
                )),
                detail: Some(detail),
                error: None,
            },
            Err(err) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn create_config_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        adapter_id: McpAdapterId,
        input: McpDefinitionInput,
    ) -> Result<McpConfigDetail, McpConfigDomainError> {
        validate_resource_name(&input.name)
            .map_err(|msg| McpConfigDomainError::new(McpConfigErrorKind::InvalidName, msg))?;
        let adapter = self.registry.get(&adapter_id).ok_or_else(|| {
            McpConfigDomainError::for_adapter(
                McpConfigErrorKind::AdapterUnsupported,
                adapter_id.clone(),
                "MCP adapter is not registered",
            )
        })?;
        let info = adapter.inspect(ctx);
        if !info.writable {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::ReadOnly,
                adapter_id,
                info.error
                    .unwrap_or_else(|| "MCP config file is not writable".to_string()),
            ));
        }
        if !adapter.supported_transports().contains(&input.transport) {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::TransportUnsupported,
                adapter_id,
                format!(
                    "{} does not support {:?} transport",
                    adapter.display_name(),
                    input.transport
                ),
            ));
        }
        let existing = adapter.list_entries(ctx)?;
        if existing.iter().any(|e| e.name == input.name) {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::AlreadyExists,
                adapter_id,
                format!(
                    "MCP server '{}' already exists in {}",
                    input.name,
                    adapter.display_name()
                ),
            ));
        }
        let desired = build_desired_from_input(&input, None)?;
        let _rev = adapter.write_entry(ctx, &desired, false)?;

        let aid = adapter_id.clone();
        let name = input.name.clone();
        with_bindings_lock(ctx, |file| {
            file.managed
                .retain(|m| !(m.adapter == aid && m.name == name));
            file.managed.push(McpManagedEntry { adapter: aid, name });
            Ok(((), true))
        })?;

        let instance_id = ctx.scoped_instance_id("mcp", adapter_id.as_str(), &input.name);
        self.build_detail(ctx, &instance_id)
    }

    pub fn update_config(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
        input: McpDefinitionInput,
        confirm_external: bool,
    ) -> McpConfigMutationResponse {
        match self.update_config_inner(
            ctx,
            config_instance_id,
            expected_revision,
            input,
            confirm_external,
        ) {
            Ok(detail) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                message: Some(format!("Updated MCP definition '{}'", detail.instance.name)),
                detail: Some(detail),
                error: None,
            },
            Err(err) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn update_config_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
        mut input: McpDefinitionInput,
        confirm_external: bool,
    ) -> Result<McpConfigDetail, McpConfigDomainError> {
        let located = self.locate_entry(ctx, config_instance_id)?;
        if located.ownership == McpConfigOwnership::External && !confirm_external {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::ExternalConfirmationRequired,
                "Explicit confirmation is required to edit an external MCP configuration entry",
            ));
        }
        if located.entry.revision != expected_revision {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::RevisionConflict,
                format!(
                    "Revision conflict: expected {expected_revision}, current {}",
                    located.entry.revision
                ),
            ));
        }
        let adapter = self.registry.get(&located.adapter).ok_or_else(|| {
            McpConfigDomainError::new(
                McpConfigErrorKind::AdapterUnsupported,
                "Adapter unavailable",
            )
        })?;
        if !adapter.supported_transports().contains(&input.transport) {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::TransportUnsupported,
                located.adapter,
                format!(
                    "{} does not support {:?} transport",
                    adapter.display_name(),
                    input.transport
                ),
            ));
        }
        // Keep entry identity stable on in-place edit.
        input.name = located.entry.name.clone();
        let desired = build_desired_from_input(&input, Some(&located.entry))?;
        let _rev = adapter.write_entry(ctx, &desired, true)?;
        self.build_detail(ctx, config_instance_id)
    }

    pub fn remove_config(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
        confirm_external: bool,
    ) -> McpConfigRemoveResponse {
        match self.remove_config_inner(ctx, config_instance_id, expected_revision, confirm_external)
        {
            Ok(msg) => McpConfigRemoveResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                message: Some(msg),
                error: None,
            },
            Err(err) => McpConfigRemoveResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn remove_config_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
        confirm_external: bool,
    ) -> Result<String, McpConfigDomainError> {
        let located = self.locate_entry(ctx, config_instance_id)?;
        if located.ownership == McpConfigOwnership::External && !confirm_external {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::ExternalConfirmationRequired,
                "Explicit confirmation is required to remove an external MCP configuration entry",
            ));
        }
        if located.entry.revision != expected_revision {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::RevisionConflict,
                "Revision conflict while removing MCP entry",
            ));
        }
        let adapter = self.registry.get(&located.adapter).ok_or_else(|| {
            McpConfigDomainError::new(
                McpConfigErrorKind::AdapterUnsupported,
                "Adapter unavailable",
            )
        })?;
        adapter.remove_entry(ctx, &located.entry.name)?;

        let aid = located.adapter.clone();
        let name = located.entry.name.clone();
        with_bindings_lock(ctx, |file| {
            let before_b = file.bindings.len();
            let before_m = file.managed.len();
            file.bindings.retain(|b| {
                !(b.target_adapter == aid && b.target_name == name
                    || b.source_adapter == aid && b.source_name == name)
            });
            file.managed
                .retain(|m| !(m.adapter == aid && m.name == name));
            Ok((
                (),
                before_b != file.bindings.len() || before_m != file.managed.len(),
            ))
        })?;

        Ok(format!("Removed MCP server '{name}'"))
    }

    pub fn share_preview(
        &self,
        ctx: &AuthorizedSessionContext,
        source_instance_id: &str,
        target_adapter_id: McpAdapterId,
        target_name: Option<String>,
    ) -> McpConfigSharePreviewResponse {
        match self.share_preview_inner(ctx, source_instance_id, target_adapter_id, target_name) {
            Ok(preview) => McpConfigSharePreviewResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                preview: Some(preview),
                error: None,
            },
            Err(err) => McpConfigSharePreviewResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                preview: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn share_preview_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        source_instance_id: &str,
        target_adapter_id: McpAdapterId,
        target_name: Option<String>,
    ) -> Result<McpSharePreview, McpConfigDomainError> {
        let source = self.locate_entry(ctx, source_instance_id)?;
        let target_adapter = self.registry.get(&target_adapter_id).ok_or_else(|| {
            McpConfigDomainError::for_adapter(
                McpConfigErrorKind::AdapterUnsupported,
                target_adapter_id.clone(),
                "Target MCP adapter is not registered",
            )
        })?;
        let final_name = target_name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| source.entry.name.clone());
        validate_resource_name(&final_name)
            .map_err(|msg| McpConfigDomainError::new(McpConfigErrorKind::InvalidName, msg))?;

        let target_path = target_adapter.resolve_config_path(ctx);
        let conflict = if source.adapter == target_adapter_id {
            true
        } else {
            target_adapter
                .list_entries(ctx)
                .map(|entries| entries.iter().any(|e| e.name == final_name))
                .unwrap_or(false)
        };

        let conversion = target_adapter.render_preview(&final_name, &source.entry);
        let excluded_credentials =
            list_excluded_credentials(&source.entry.env, &source.entry.headers);
        let missing_required_inputs = if !excluded_credentials.is_empty() {
            excluded_credentials.clone()
        } else {
            conversion.missing_required_inputs.clone()
        };

        let unsupported_reason = if source.adapter == target_adapter_id {
            Some("Source and target adapter are identical.".to_string())
        } else {
            conversion.unsupported_reason
        };

        // Keep ONLY non-secret fields + `${VAR}` references for the apply payload.
        let non_secret_env: BTreeMap<String, String> = source
            .entry
            .env
            .iter()
            .filter(|(_, v)| parse_env_var_ref(v).is_some())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let non_secret_headers: BTreeMap<String, String> = source
            .entry
            .headers
            .iter()
            .filter(|(_, v)| parse_env_var_ref(v).is_some())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let (token, expires_at) = if unsupported_reason.is_none() && !conflict {
            self.previews.issue(
                &ctx.session_id,
                &ctx.instance_id,
                &ctx.context_key,
                McpSharePreviewRecord {
                    source_adapter: source.adapter.clone(),
                    source_name: source.entry.name.clone(),
                    source_revision: source.entry.revision.clone(),
                    target_adapter: target_adapter_id.clone(),
                    target_name: final_name.clone(),
                    conflict,
                    unsupported_reason: None,
                    non_secret_desired: DesiredMcpEntry {
                        name: final_name.clone(),
                        transport: source.entry.transport,
                        command: source.entry.command.clone(),
                        args: source.entry.args.clone(),
                        cwd: source.entry.cwd.clone(),
                        url: source.entry.url.clone(),
                        bearer_token_env_var: source.entry.bearer_token_env_var.clone(),
                        enabled: source.entry.enabled,
                        env: non_secret_env,
                        headers: non_secret_headers,
                    },
                },
            )
        } else {
            (String::new(), Utc::now().to_rfc3339())
        };

        Ok(McpSharePreview {
            preview_token: token,
            expires_at,
            source_instance_id: source_instance_id.to_string(),
            source_adapter: source.adapter,
            source_revision: source.entry.revision,
            target_adapter: target_adapter_id,
            target_name: final_name,
            target_path: target_path.to_string_lossy().into_owned(),
            target_format: target_adapter.format(),
            rendered_preview: conversion.rendered,
            mapped_fields: conversion.mapped_fields,
            unmapped_fields: conversion.unmapped_fields,
            excluded_credentials,
            missing_required_inputs,
            conflict,
            unsupported_reason,
        })
    }

    pub fn share_apply(
        &self,
        ctx: &AuthorizedSessionContext,
        preview_token: &str,
        idempotency_key: &str,
        explicit_credentials: Vec<McpExplicitCredential>,
    ) -> McpConfigMutationResponse {
        let key = idempotency_key.trim();
        if !key.is_empty() {
            if let Some(prev) = self.previews.lookup_idempotency(
                key,
                &ctx.session_id,
                &ctx.instance_id,
                &ctx.context_key,
            ) {
                return prev;
            }
        }
        let resp = match self.share_apply_inner(ctx, preview_token, explicit_credentials) {
            Ok((detail, message)) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                detail: Some(detail),
                message: Some(message),
                error: None,
            },
            Err(err) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                message: None,
                error: Some(err.into_proto()),
            },
        };
        if !key.is_empty() && resp.ok {
            self.previews.record_idempotency(
                key,
                &ctx.session_id,
                &ctx.instance_id,
                &ctx.context_key,
                resp.clone(),
            );
        }
        resp
    }

    fn share_apply_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        preview_token: &str,
        explicit_credentials: Vec<McpExplicitCredential>,
    ) -> Result<(McpConfigDetail, String), McpConfigDomainError> {
        let record = self.previews.validate_and_consume(
            preview_token,
            &ctx.session_id,
            &ctx.instance_id,
            &ctx.context_key,
        )?;
        if let Some(reason) = record.unsupported_reason {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::TransportUnsupported,
                reason,
            ));
        }
        if record.conflict {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::Conflict,
                "Target MCP entry already exists",
            ));
        }

        // Re-verify source revision
        let src_adapter = self.registry.get(&record.source_adapter).ok_or_else(|| {
            McpConfigDomainError::new(
                McpConfigErrorKind::AdapterUnsupported,
                "Source adapter unavailable",
            )
        })?;
        let src_entry = src_adapter
            .list_entries(ctx)?
            .into_iter()
            .find(|e| e.name == record.source_name)
            .ok_or_else(|| {
                McpConfigDomainError::new(
                    McpConfigErrorKind::NotFound,
                    "Source MCP entry no longer exists",
                )
            })?;
        if src_entry.revision != record.source_revision {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::RevisionConflict,
                "Source MCP entry changed after preview; please preview again",
            ));
        }

        let target_adapter = self.registry.get(&record.target_adapter).ok_or_else(|| {
            McpConfigDomainError::new(
                McpConfigErrorKind::AdapterUnsupported,
                "Target adapter unavailable",
            )
        })?;
        if target_adapter
            .list_entries(ctx)?
            .iter()
            .any(|e| e.name == record.target_name)
        {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::AlreadyExists,
                format!(
                    "MCP entry '{}' already exists in {}",
                    record.target_name,
                    target_adapter.display_name()
                ),
            ));
        }

        let mut desired = record.non_secret_desired;
        // Apply ONLY explicitly supplied credentials from the confirmed request.
        for cred in explicit_credentials {
            let k = cred.key.trim();
            if k.is_empty() {
                continue;
            }
            match cred.scope.as_str() {
                "env" => {
                    desired.env.insert(k.to_string(), cred.value);
                }
                "header" | "headers" => {
                    desired.headers.insert(k.to_string(), cred.value);
                }
                _ => {}
            }
        }

        let target_rev = target_adapter.write_entry(ctx, &desired, false)?;
        let now = Utc::now().to_rfc3339();
        let binding = McpBindingRecord {
            binding_id: format!("mb_{}", Uuid::new_v4().simple()),
            source_adapter: record.source_adapter.clone(),
            source_name: record.source_name.clone(),
            target_adapter: record.target_adapter.clone(),
            target_name: record.target_name.clone(),
            last_source_revision: src_entry.revision,
            last_target_revision: target_rev,
            created_at: now.clone(),
            updated_at: now,
        };
        with_bindings_lock(ctx, |file| {
            file.bindings.retain(|b| {
                !(b.target_adapter == binding.target_adapter
                    && b.target_name == binding.target_name)
            });
            file.bindings.push(binding);
            file.managed
                .retain(|m| !(m.adapter == record.target_adapter && m.name == record.target_name));
            file.managed.push(McpManagedEntry {
                adapter: record.target_adapter.clone(),
                name: record.target_name.clone(),
            });
            Ok(((), true))
        })?;

        let target_instance_id =
            ctx.scoped_instance_id("mcp", record.target_adapter.as_str(), &record.target_name);
        let detail = self.build_detail(ctx, &target_instance_id)?;
        let msg = format!(
            "Copied MCP definition '{}' to {} (literal source credentials excluded)",
            record.source_name,
            target_adapter.display_name()
        );
        Ok((detail, msg))
    }

    pub fn share_remove(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
    ) -> McpConfigRemoveResponse {
        self.remove_config(ctx, config_instance_id, expected_revision, true)
    }

    pub fn share_resync(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
    ) -> McpConfigMutationResponse {
        match self.share_resync_inner(ctx, config_instance_id, expected_revision) {
            Ok(detail) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                message: Some(format!("Resynced MCP entry '{}'", detail.instance.name)),
                detail: Some(detail),
                error: None,
            },
            Err(err) => McpConfigMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn share_resync_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
        expected_revision: &str,
    ) -> Result<McpConfigDetail, McpConfigDomainError> {
        let target = self.locate_entry(ctx, config_instance_id)?;
        if target.entry.revision != expected_revision {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::RevisionConflict,
                "Target revision changed before resync",
            ));
        }
        let bindings = load_bindings(ctx)?;
        let binding = bindings
            .bindings
            .iter()
            .find(|b| b.target_adapter == target.adapter && b.target_name == target.entry.name)
            .cloned()
            .ok_or_else(|| {
                McpConfigDomainError::new(
                    McpConfigErrorKind::NotFound,
                    "No share binding exists for this MCP entry",
                )
            })?;
        if target.entry.revision != binding.last_target_revision {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::CopyModifiedConflict,
                "Conflict: target MCP entry was modified independently; refusing to overwrite",
            ));
        }
        let src_adapter = self.registry.get(&binding.source_adapter).ok_or_else(|| {
            McpConfigDomainError::new(
                McpConfigErrorKind::AdapterUnsupported,
                "Source adapter unavailable",
            )
        })?;
        let src_entry = src_adapter
            .list_entries(ctx)?
            .into_iter()
            .find(|e| e.name == binding.source_name)
            .ok_or_else(|| {
                McpConfigDomainError::new(
                    McpConfigErrorKind::NotFound,
                    "Source MCP entry no longer exists",
                )
            })?;
        let target_adapter = self.registry.get(&target.adapter).ok_or_else(|| {
            McpConfigDomainError::new(
                McpConfigErrorKind::AdapterUnsupported,
                "Target adapter unavailable",
            )
        })?;
        if !target_adapter
            .supported_transports()
            .contains(&src_entry.transport)
        {
            return Err(McpConfigDomainError::new(
                McpConfigErrorKind::TransportUnsupported,
                "Target adapter does not support source transport",
            ));
        }

        // Preserve existing target secrets while syncing non-secret fields.
        let mut merged_env = target.entry.env.clone();
        for (k, v) in &src_entry.env {
            if parse_env_var_ref(v).is_some() {
                merged_env.insert(k.clone(), v.clone());
            }
        }
        let mut merged_headers = target.entry.headers.clone();
        for (k, v) in &src_entry.headers {
            if parse_env_var_ref(v).is_some() {
                merged_headers.insert(k.clone(), v.clone());
            }
        }

        let desired = DesiredMcpEntry {
            name: target.entry.name.clone(),
            transport: src_entry.transport,
            command: src_entry.command.clone(),
            args: src_entry.args.clone(),
            cwd: src_entry.cwd.clone(),
            url: src_entry.url.clone(),
            bearer_token_env_var: src_entry.bearer_token_env_var.clone(),
            enabled: src_entry.enabled,
            env: merged_env,
            headers: merged_headers,
        };
        let new_target_rev = target_adapter.write_entry(ctx, &desired, true)?;
        let now = Utc::now().to_rfc3339();
        with_bindings_lock(ctx, |file| {
            if let Some(b) = file
                .bindings
                .iter_mut()
                .find(|item| item.binding_id == binding.binding_id)
            {
                b.last_source_revision = src_entry.revision.clone();
                b.last_target_revision = new_target_rev.clone();
                b.updated_at = now;
                return Ok(((), true));
            }
            Ok(((), false))
        })?;
        self.build_detail(ctx, config_instance_id)
    }

    // ── Internal helpers ────────────────────────────────────────────────

    fn collect_inventory(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<McpInventoryScan, McpConfigDomainError> {
        let bindings = load_bindings(ctx)?;
        let mut adapters_info = Vec::new();
        let mut partial_errors = Vec::new();
        let mut raw: Vec<(McpAdapterId, McpAdapterInfo, NativeMcpEntry)> = Vec::new();

        for adapter in self.registry.all() {
            let info = adapter.inspect(ctx);
            match adapter.list_entries(ctx) {
                Ok(entries) => {
                    for e in entries {
                        raw.push((adapter.id(), info.clone(), e));
                    }
                }
                Err(err) => {
                    partial_errors.push(McpAdapterPartialError {
                        adapter: adapter.id(),
                        kind: err.kind,
                        message: err.message,
                    });
                }
            }
            adapters_info.push(info);
        }

        let rev_map: BTreeMap<(McpAdapterId, String), String> = raw
            .iter()
            .map(|(a, _, e)| ((a.clone(), e.name.clone()), e.revision.clone()))
            .collect();

        let mut dep_counts: BTreeMap<(McpAdapterId, String), u32> = BTreeMap::new();
        for b in &bindings.bindings {
            *dep_counts
                .entry((b.source_adapter.clone(), b.source_name.clone()))
                .or_insert(0) += 1;
        }

        let mut summaries = Vec::with_capacity(raw.len());
        for (adapter_id, info, entry) in raw {
            let instance_id = ctx.scoped_instance_id("mcp", adapter_id.as_str(), &entry.name);
            let managed = bindings
                .managed
                .iter()
                .any(|m| m.adapter == adapter_id && m.name == entry.name);
            let incoming = bindings
                .bindings
                .iter()
                .find(|b| b.target_adapter == adapter_id && b.target_name == entry.name);
            let (source_instance_id, copy_out_of_sync, copy_modified_locally) = match incoming {
                Some(b) => {
                    let sid =
                        ctx.scoped_instance_id("mcp", b.source_adapter.as_str(), &b.source_name);
                    let src_rev = rev_map.get(&(b.source_adapter.clone(), b.source_name.clone()));
                    (
                        Some(sid),
                        src_rev.is_some_and(|r| r != &b.last_source_revision),
                        entry.revision != b.last_target_revision,
                    )
                }
                None => (None, false, false),
            };
            let endpoint_preview = match entry.transport {
                McpTransportKind::Stdio => entry.command.clone(),
                McpTransportKind::Http | McpTransportKind::Sse => {
                    entry.url.as_deref().map(sanitize_url_for_display)
                }
            };
            let dependent_count = dep_counts
                .get(&(adapter_id.clone(), entry.name.clone()))
                .copied()
                .unwrap_or(0);
            summaries.push(McpInstanceSummary {
                instance_id,
                adapter: adapter_id,
                name: entry.name.clone(),
                transport: entry.transport,
                config_path: info.config_path,
                format: info.format,
                endpoint_preview,
                ownership: if managed || incoming.is_some() {
                    McpConfigOwnership::Managed
                } else {
                    McpConfigOwnership::External
                },
                readable: info.readable,
                writable: info.writable,
                revision: entry.revision.clone(),
                has_secrets: entry.has_secrets(),
                name_conflict: false,
                source_instance_id,
                copy_out_of_sync,
                copy_modified_locally,
                dependent_count,
            });
        }
        Ok((adapters_info, summaries, partial_errors, bindings))
    }

    fn locate_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
    ) -> Result<LocatedMcpEntry, McpConfigDomainError> {
        let bindings = load_bindings(ctx)?;
        for adapter in self.registry.all() {
            let aid = adapter.id();
            let Ok(entries) = adapter.list_entries(ctx) else {
                continue;
            };
            for entry in entries {
                let iid = ctx.scoped_instance_id("mcp", aid.as_str(), &entry.name);
                if iid == config_instance_id {
                    let managed = bindings
                        .managed
                        .iter()
                        .any(|m| m.adapter == aid && m.name == entry.name);
                    let bound = bindings
                        .bindings
                        .iter()
                        .any(|b| b.target_adapter == aid && b.target_name == entry.name);
                    return Ok(LocatedMcpEntry {
                        adapter: aid,
                        entry,
                        ownership: if managed || bound {
                            McpConfigOwnership::Managed
                        } else {
                            McpConfigOwnership::External
                        },
                    });
                }
            }
        }
        Err(McpConfigDomainError::new(
            McpConfigErrorKind::NotFound,
            format!("MCP config instance not found: {config_instance_id}"),
        ))
    }

    fn build_detail(
        &self,
        ctx: &AuthorizedSessionContext,
        config_instance_id: &str,
    ) -> Result<McpConfigDetail, McpConfigDomainError> {
        let located = self.locate_entry(ctx, config_instance_id)?;
        let (_, summaries, _, bindings) = self.collect_inventory(ctx)?;
        let groups = group_mcp_instances(summaries, &bindings);
        let mut instance_opt = None;
        let mut rev_by_key: BTreeMap<(McpAdapterId, String), String> = BTreeMap::new();
        for g in &groups {
            for i in &g.instances {
                rev_by_key.insert((i.adapter.clone(), i.name.clone()), i.revision.clone());
                if i.instance_id == config_instance_id {
                    instance_opt = Some(i.clone());
                }
            }
        }
        let instance = instance_opt.ok_or_else(|| {
            McpConfigDomainError::new(McpConfigErrorKind::NotFound, "MCP instance disappeared")
        })?;
        let definition = McpDefinitionView {
            name: located.entry.name.clone(),
            transport: located.entry.transport,
            command: located.entry.command.clone(),
            args: located.entry.args.clone(),
            cwd: located.entry.cwd.clone(),
            url: located.entry.url.as_deref().map(sanitize_url_for_display),
            bearer_token_env_var: located.entry.bearer_token_env_var.clone(),
            enabled: located.entry.enabled,
            env_entries: redact_kv_map(&located.entry.env),
            header_entries: redact_kv_map(&located.entry.headers),
            preserved_extra_fields: located.entry.extra_field_names.clone(),
        };

        let to_summary = |b: &McpBindingRecord| McpBindingSummary {
            binding_id: b.binding_id.clone(),
            source_adapter: b.source_adapter.clone(),
            source_name: b.source_name.clone(),
            target_adapter: b.target_adapter.clone(),
            target_name: b.target_name.clone(),
            last_source_revision: b.last_source_revision.clone(),
            last_target_revision: b.last_target_revision.clone(),
            updated_at: b.updated_at.clone(),
            source_drifted: rev_by_key
                .get(&(b.source_adapter.clone(), b.source_name.clone()))
                .is_some_and(|r| r != &b.last_source_revision),
            target_drifted: rev_by_key
                .get(&(b.target_adapter.clone(), b.target_name.clone()))
                .is_some_and(|r| r != &b.last_target_revision),
        };

        let binding = bindings
            .bindings
            .iter()
            .find(|b| b.target_adapter == instance.adapter && b.target_name == instance.name)
            .map(to_summary);
        let dependent_bindings = bindings
            .bindings
            .iter()
            .filter(|b| b.source_adapter == instance.adapter && b.source_name == instance.name)
            .map(to_summary)
            .collect();

        Ok(McpConfigDetail {
            instance,
            definition,
            binding,
            dependent_bindings,
        })
    }
}

struct LocatedMcpEntry {
    adapter: McpAdapterId,
    entry: NativeMcpEntry,
    ownership: McpConfigOwnership,
}

fn build_desired_from_input(
    input: &McpDefinitionInput,
    existing: Option<&NativeMcpEntry>,
) -> Result<DesiredMcpEntry, McpConfigDomainError> {
    match input.transport {
        McpTransportKind::Stdio => {
            if input
                .command
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(McpConfigDomainError::new(
                    McpConfigErrorKind::InvalidRequest,
                    "stdio transport requires a non-empty command",
                ));
            }
        }
        McpTransportKind::Http | McpTransportKind::Sse => {
            let url = input.url.as_deref().unwrap_or("");
            validate_http_url(url).map_err(|msg| {
                McpConfigDomainError::new(McpConfigErrorKind::InvalidEndpoint, msg)
            })?;
        }
    }

    let env = apply_secret_mutations(existing.map(|e| &e.env), &input.env_mutations);
    let headers = apply_secret_mutations(existing.map(|e| &e.headers), &input.header_mutations);

    Ok(DesiredMcpEntry {
        name: input.name.clone(),
        transport: input.transport,
        command: input.command.clone(),
        args: input.args.clone(),
        cwd: input.cwd.clone(),
        url: input.url.clone(),
        bearer_token_env_var: input.bearer_token_env_var.clone(),
        enabled: input.enabled,
        env,
        headers,
    })
}

fn apply_secret_mutations(
    existing: Option<&BTreeMap<String, String>>,
    mutations: &[McpSecretMutation],
) -> BTreeMap<String, String> {
    let mut map = existing.cloned().unwrap_or_default();
    for m in mutations {
        let key = m.key.trim();
        if key.is_empty() {
            continue;
        }
        match m.action {
            McpSecretAction::Keep => {
                // Keep existing value untouched; never wipe a secret when client omits it.
            }
            McpSecretAction::Set => {
                if let Some(ref val) = m.value {
                    map.insert(key.to_string(), val.clone());
                }
            }
            McpSecretAction::Remove => {
                map.remove(key);
            }
        }
    }
    map
}

/// Group MCP entries strictly by explicit share bindings (`ai-mcp-bindings.json`).
/// Identical names alone NEVER merge entries.
pub fn group_mcp_instances(
    mut instances: Vec<McpInstanceSummary>,
    bindings: &McpBindingsFile,
) -> Vec<McpGroup> {
    let n = instances.len();
    if n == 0 {
        return Vec::new();
    }

    let mut parent: Vec<usize> = (0..n).collect();
    let mut reasons: Vec<String> = vec!["independent".to_string(); n];

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while let Some(&p) = parent.get(x) {
            if p == x {
                return x;
            }
            let gp = parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = parent.get_mut(x) {
                *slot = gp;
            }
            x = gp;
        }
        x
    }

    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            if let Some(slot) = parent.get_mut(rb) {
                *slot = ra;
            }
        }
    }

    let mut by_key: BTreeMap<(McpAdapterId, String), usize> = BTreeMap::new();
    for (idx, inst) in instances.iter().enumerate() {
        by_key.insert((inst.adapter.clone(), inst.name.clone()), idx);
    }
    for b in &bindings.bindings {
        if let (Some(&s), Some(&d)) = (
            by_key.get(&(b.source_adapter.clone(), b.source_name.clone())),
            by_key.get(&(b.target_adapter.clone(), b.target_name.clone())),
        ) {
            union(&mut parent, s, d);
            let root = find(&mut parent, s);
            if let Some(r) = reasons.get_mut(root) {
                *r = "explicit_binding".to_string();
            }
        }
    }

    let mut buckets: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for idx in 0..n {
        let root = find(&mut parent, idx);
        buckets.entry(root).or_default().push(idx);
    }

    let mut group_names: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    for (&root, members) in &buckets {
        if let Some(&first) = members.first() {
            if let Some(inst) = instances.get(first) {
                group_names
                    .entry(inst.name.clone())
                    .or_default()
                    .insert(root);
            }
        }
    }

    let mut groups = Vec::with_capacity(buckets.len());
    for (root, members) in buckets {
        let Some(&first_idx) = members.first() else {
            continue;
        };
        let name = instances
            .get(first_idx)
            .map(|i| i.name.clone())
            .unwrap_or_default();
        let conflict = group_names.get(&name).is_some_and(|s| s.len() > 1);
        let reason = reasons
            .get(root)
            .cloned()
            .unwrap_or_else(|| "independent".to_string());
        let group_id = format!(
            "mg_{}",
            sha256_hex(
                format!(
                    "{name}:{}",
                    members
                        .iter()
                        .filter_map(|&idx| instances.get(idx).map(|i| i.instance_id.as_str()))
                        .collect::<Vec<_>>()
                        .join(",")
                )
                .as_bytes()
            )
            .get(..16)
            .unwrap_or("0")
        );
        let mut group_instances = Vec::with_capacity(members.len());
        for idx in members {
            if let Some(inst) = instances.get_mut(idx) {
                inst.name_conflict = conflict;
                group_instances.push(inst.clone());
            }
        }
        group_instances.sort_by(|a, b| a.adapter.cmp(&b.adapter).then_with(|| a.name.cmp(&b.name)));
        groups.push(McpGroup {
            group_id,
            name,
            group_reason: reason,
            name_conflict: conflict,
            instances: group_instances,
        });
    }
    groups.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
    groups
}
