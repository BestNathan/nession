//! Authoritative Agent-local store for Chrome remote browser-level authorization (#5712).
//!
//! Owns durable exact-origin allow policies, monotonic `policy_revision`,
//! pending authorization requests, single-task `allow_once` grants, denied-task
//! suppression (no repeated prompts within the same denied task), and bounded
//! metadata-only audit logs. Never stores cookies, credentials, tokens, DOM, or
//! raw URL paths/queries.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

use chrono::Utc;
use nession_common::extension::ExtensionContext;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::manager::Fault;
use crate::model::{
    ChromeAuthAuditEntry, ChromeAuthDecision, ChromeAuthRequestStatus, ChromeAuthRequestView,
    ChromeAuthScope, ChromeOriginPolicyView, ChromeOutcomeCode as Code, ChromeRemoteReadiness,
};

const STORE_FILENAME: &str = "remote-auth.json";
const MAX_STORE_BYTES: u64 = 256 * 1024;
const MAX_POLICIES: usize = 256;
const MAX_PENDING_REQUESTS: usize = 64;
const MAX_ONCE_GRANTS: usize = 128;
const MAX_DENIED_TASKS: usize = 256;
const MAX_AUDIT_ENTRIES: usize = 256;
const MAX_PURPOSE_LEN: usize = 240;
const MAX_TASK_ID_LEN: usize = 128;
const MAX_PRINCIPAL_LEN: usize = 128;
const MAX_ORIGIN_LEN: usize = 256;
pub const DEFAULT_AUTH_REQUEST_TTL_MS: i64 = 5 * 60 * 1000;
pub const MAX_AUTH_REQUEST_TTL_MS: i64 = 15 * 60 * 1000;
pub const DEFAULT_ONCE_GRANT_TTL_MS: i64 = 15 * 60 * 1000;
pub const MAX_ONCE_GRANT_TTL_MS: i64 = 60 * 60 * 1000;
pub const DEFAULT_PRINCIPAL_ID: &str = "authenticated_owner";

/// Remote-control capabilities reported by an attached external Chrome extension (#5712).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExternalRemoteControlCapabilities {
    pub supported: bool,
    pub opt_in_enabled: bool,
    pub chrome_permissions_ready: bool,
    pub default_profile: bool,
}

impl ExternalRemoteControlCapabilities {
    pub fn readiness(self, connected: bool, paired: bool) -> ChromeRemoteReadiness {
        if !paired {
            return ChromeRemoteReadiness::Unpaired;
        }
        if !connected {
            return ChromeRemoteReadiness::Offline;
        }
        if !self.supported {
            return ChromeRemoteReadiness::Unsupported;
        }
        if !self.chrome_permissions_ready {
            return ChromeRemoteReadiness::LocalSetupRequired;
        }
        if !self.opt_in_enabled {
            return ChromeRemoteReadiness::ManualOnly;
        }
        ChromeRemoteReadiness::Ready
    }
}

/// Strictly normalize an origin or URL to an exact `scheme://host[:port]` origin.
///
/// Rejects wildcards, non-http(s) schemes, userinfo credentials, opaque `"null"`
/// origins, control characters, and oversized inputs. Never retains path/query/fragment.
pub fn normalize_exact_origin(raw: &str) -> Result<String, Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(char::is_control)
        || trimmed.contains('*')
    {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_origin"));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| Fault::new(Code::InvalidRequest, "chrome_invalid_origin"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_forbidden_url_scheme",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Fault::new(
            Code::InvalidRequest,
            "chrome_origin_userinfo_forbidden",
        ));
    }
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" || origin.len() > MAX_ORIGIN_LEN {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_forbidden_url_origin",
        ));
    }
    Ok(origin)
}

pub fn validate_principal_id(raw: &str) -> Result<String, Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PRINCIPAL_LEN
        || trimmed.chars().any(char::is_control)
    {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_principal"));
    }
    Ok(trimmed.to_owned())
}

fn validate_task_id(raw: &str) -> Result<String, Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_TASK_ID_LEN
        || trimmed.chars().any(char::is_control)
    {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_task_id"));
    }
    Ok(trimmed.to_owned())
}

fn validate_purpose(raw: &str) -> Result<String, Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_purpose"));
    }
    let truncated: String = trimmed.chars().take(MAX_PURPOSE_LEN).collect();
    Ok(truncated)
}

fn fresh_nonce() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn policy_key(principal_id: &str, chrome_id: &str, origin: &str) -> String {
    format!("{principal_id}\0{chrome_id}\0{origin}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedState {
    agent_id: String,
    policy_revision: u64,
    next_audit_seq: u64,
    policies: BTreeMap<String, ChromeOriginPolicyView>,
    audit: Vec<ChromeAuthAuditEntry>,
}

#[derive(Debug, Clone)]
struct OnceGrant {
    auth_request_id: String,
    principal_id: String,
    chrome_id: String,
    origin: String,
    scope: ChromeAuthScope,
    task_id: String,
    expires_at_ms: i64,
}

#[derive(Debug, Clone)]
struct AuthRequestRecord {
    view: ChromeAuthRequestView,
    decision_idempotency_key: Option<String>,
}

/// Parameters for creating or checking a remote origin authorization request.
#[derive(Debug, Clone)]
pub struct AuthRequestParams {
    pub principal_id: String,
    pub agent_id: String,
    pub chrome_id: String,
    pub instance_id: String,
    pub origin_or_url: String,
    pub purpose: String,
    pub scope: ChromeAuthScope,
    pub task_id: String,
    pub ttl_ms: Option<i64>,
}

/// Outcome of `ChromeAuthStore::request`.
#[derive(Debug, Clone)]
pub enum AuthRequestOutcome {
    AlreadyAuthorized {
        origin: String,
        scope: ChromeAuthScope,
        policy_revision: u64,
        policy_id: Option<String>,
    },
    DeniedPreviously {
        origin: String,
        policy_revision: u64,
    },
    Pending(Box<ChromeAuthRequestView>),
}

/// Parameters for submitting an authenticated human decision.
#[derive(Debug, Clone)]
pub struct AuthDecideParams {
    pub authenticated_principal: String,
    pub auth_request_id: String,
    pub nonce: String,
    pub chrome_id: String,
    pub expected_instance_id: String,
    pub origin_or_url: String,
    pub scope: ChromeAuthScope,
    pub decision: ChromeAuthDecision,
    pub idempotency_key: Option<String>,
    pub once_ttl_ms: Option<i64>,
    pub reason: Option<String>,
}

/// Result of verifying authorization before executing an owned-tab action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthGrantMatch {
    pub origin: String,
    pub scope: ChromeAuthScope,
    pub policy_revision: u64,
    pub is_persistent: bool,
}

pub struct ChromeAuthStore {
    path: PathBuf,
    persisted: PersistedState,
    requests: HashMap<String, AuthRequestRecord>,
    request_order: VecDeque<String>,
    once_grants: HashMap<String, OnceGrant>,
    denied_tasks: HashSet<(String, String, String, String)>,
    denied_task_order: VecDeque<(String, String, String, String)>,
}

impl ChromeAuthStore {
    pub fn open(context: &ExtensionContext, agent_id: &str) -> io::Result<Self> {
        let root = context.data_dir();
        let meta = root.symlink_metadata()?;
        // SAFETY: geteuid has no arguments or memory preconditions.
        if !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o777 != 0o700
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let canonical = root.canonicalize()?;
        let path = canonical.join(STORE_FILENAME);
        let persisted = match path.symlink_metadata() {
            Ok(file_meta) => {
                // SAFETY: geteuid has no arguments or memory preconditions.
                if !file_meta.is_file()
                    || file_meta.uid() != unsafe { libc::geteuid() }
                    || file_meta.mode() & 0o777 != 0o600
                    || file_meta.len() > MAX_STORE_BYTES
                {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&path)?;
                let mut bytes = Vec::new();
                file.take(MAX_STORE_BYTES + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_STORE_BYTES {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                let loaded: PersistedState = serde_json::from_slice(&bytes)
                    .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
                if loaded.agent_id != agent_id || loaded.policies.len() > MAX_POLICIES {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                loaded
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => PersistedState {
                agent_id: agent_id.to_owned(),
                policy_revision: 0,
                next_audit_seq: 1,
                policies: BTreeMap::new(),
                audit: Vec::new(),
            },
            Err(err) => return Err(err),
        };
        Ok(Self {
            path,
            persisted,
            requests: HashMap::new(),
            request_order: VecDeque::new(),
            once_grants: HashMap::new(),
            denied_tasks: HashSet::new(),
            denied_task_order: VecDeque::new(),
        })
    }

    pub fn policy_revision(&self) -> u64 {
        self.persisted.policy_revision
    }

    pub fn prune_expired(&mut self) {
        let now = now_ms();
        for rec in self.requests.values_mut() {
            if rec.view.status == ChromeAuthRequestStatus::Pending && rec.view.expires_at_ms <= now
            {
                rec.view.status = ChromeAuthRequestStatus::Expired;
            }
        }
        self.once_grants.retain(|_, g| g.expires_at_ms > now);
        self.persisted
            .policies
            .retain(|_, p| p.expires_at_ms.is_none_or(|exp| exp > now));
    }

    pub fn policies_for_profile(&mut self, chrome_id: &str) -> Vec<ChromeOriginPolicyView> {
        self.prune_expired();
        self.persisted
            .policies
            .values()
            .filter(|p| p.chrome_id == chrome_id)
            .cloned()
            .collect()
    }

    pub fn pending_requests_for_profile(&mut self, chrome_id: &str) -> Vec<ChromeAuthRequestView> {
        self.prune_expired();
        self.requests
            .values()
            .filter(|r| {
                r.view.chrome_id == chrome_id && r.view.status == ChromeAuthRequestStatus::Pending
            })
            .map(|r| r.view.clone())
            .collect()
    }

    pub fn recent_requests_for_profile(&mut self, chrome_id: &str) -> Vec<ChromeAuthRequestView> {
        self.prune_expired();
        let mut list: Vec<_> = self
            .requests
            .values()
            .filter(|r| r.view.chrome_id == chrome_id)
            .map(|r| r.view.clone())
            .collect();
        list.sort_by_key(|r| std::cmp::Reverse(r.created_at_ms));
        list
    }

    pub fn audit_for_profile(&self, chrome_id: &str, limit: usize) -> Vec<ChromeAuthAuditEntry> {
        let cap = limit.clamp(1, MAX_AUDIT_ENTRIES);
        self.persisted
            .audit
            .iter()
            .rev()
            .filter(|e| e.chrome_id == chrome_id)
            .take(cap)
            .cloned()
            .collect()
    }

    pub fn request(&mut self, params: AuthRequestParams) -> Result<AuthRequestOutcome, Fault> {
        self.prune_expired();
        let principal_id = validate_principal_id(&params.principal_id)?;
        let origin = normalize_exact_origin(&params.origin_or_url)?;
        let purpose = validate_purpose(&params.purpose)?;
        let task_id = validate_task_id(&params.task_id)?;

        // Never re-prompt within the same denied task for the same origin.
        let denied_key = (
            principal_id.clone(),
            params.chrome_id.clone(),
            origin.clone(),
            task_id.clone(),
        );
        if self.denied_tasks.contains(&denied_key) {
            self.push_audit(
                &principal_id,
                "auth_request_suppressed_denied_task",
                None,
                &params.chrome_id,
                Some(params.instance_id.clone()),
                Some(origin.clone()),
                Some(params.scope),
                Some("denied".into()),
                Some("task_previously_denied".into()),
            );
            let _ = self.persist();
            return Ok(AuthRequestOutcome::DeniedPreviously {
                origin,
                policy_revision: self.persisted.policy_revision,
            });
        }

        // Reuse durable policy or matching active AllowOnce grant if scope is covered.
        if let Some(existing) = self.check_authorized(
            &principal_id,
            &params.chrome_id,
            &origin,
            params.scope,
            Some(&task_id),
            None,
        ) {
            return Ok(AuthRequestOutcome::AlreadyAuthorized {
                origin,
                scope: existing.scope,
                policy_revision: existing.policy_revision,
                policy_id: self
                    .persisted
                    .policies
                    .get(&policy_key(
                        &principal_id,
                        &params.chrome_id,
                        &params.origin_or_url,
                    ))
                    .or_else(|| {
                        self.persisted.policies.get(&policy_key(
                            &principal_id,
                            &params.chrome_id,
                            &normalize_exact_origin(&params.origin_or_url).unwrap_or_default(),
                        ))
                    })
                    .map(|p| p.policy_id.clone()),
            });
        }

        // Reuse an already-pending request for the exact same task/origin/scope.
        if let Some(existing) = self.requests.values().find(|r| {
            r.view.status == ChromeAuthRequestStatus::Pending
                && r.view.principal_id == principal_id
                && r.view.chrome_id == params.chrome_id
                && r.view.instance_id == params.instance_id
                && r.view.origin == origin
                && r.view.task_id == task_id
                && r.view.scope.covers(params.scope)
        }) {
            return Ok(AuthRequestOutcome::Pending(Box::new(existing.view.clone())));
        }

        // Bound pending request table size.
        while self.request_order.len() >= MAX_PENDING_REQUESTS {
            if let Some(oldest) = self.request_order.pop_front() {
                self.requests.remove(&oldest);
            }
        }

        let now = now_ms();
        let ttl = params
            .ttl_ms
            .unwrap_or(DEFAULT_AUTH_REQUEST_TTL_MS)
            .clamp(1_000, MAX_AUTH_REQUEST_TTL_MS);
        let auth_request_id = Uuid::new_v4().to_string();
        let view = ChromeAuthRequestView {
            auth_request_id: auth_request_id.clone(),
            nonce: fresh_nonce(),
            principal_id: principal_id.clone(),
            agent_id: params.agent_id,
            chrome_id: params.chrome_id.clone(),
            instance_id: params.instance_id.clone(),
            origin: origin.clone(),
            purpose,
            scope: params.scope,
            task_id,
            status: ChromeAuthRequestStatus::Pending,
            policy_revision: self.persisted.policy_revision,
            created_at_ms: now,
            expires_at_ms: now + ttl,
            decided_at_ms: None,
            decided_by: None,
            handoff_url_path: format!(
                "/workspace/chrome/{}/auth/{}",
                params.chrome_id, auth_request_id
            ),
        };
        self.request_order.push_back(auth_request_id.clone());
        self.requests.insert(
            auth_request_id.clone(),
            AuthRequestRecord {
                view: view.clone(),
                decision_idempotency_key: None,
            },
        );
        self.push_audit(
            &principal_id,
            "auth_requested",
            Some(auth_request_id),
            &params.chrome_id,
            Some(params.instance_id),
            Some(origin),
            Some(params.scope),
            None,
            None,
        );
        self.persist()
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_auth_store_persist_failed"))?;
        Ok(AuthRequestOutcome::Pending(Box::new(view)))
    }

    pub fn decide(&mut self, params: AuthDecideParams) -> Result<ChromeAuthRequestView, Fault> {
        self.prune_expired();
        let actor = validate_principal_id(&params.authenticated_principal)?;
        let origin = normalize_exact_origin(&params.origin_or_url)?;
        let now = now_ms();

        let rec = self
            .requests
            .get(&params.auth_request_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_auth_request_not_found"))?;

        // Strictly verify binding across principal, nonce, profile, generation, origin, and scope.
        if rec.view.principal_id != actor {
            return Err(Fault::new(
                Code::PermissionDenied,
                "chrome_auth_wrong_principal",
            ));
        }
        if rec.view.nonce != params.nonce {
            return Err(Fault::new(
                Code::PermissionDenied,
                "chrome_auth_invalid_nonce",
            ));
        }
        if rec.view.chrome_id != params.chrome_id {
            return Err(Fault::new(Code::Conflict, "chrome_auth_wrong_profile"));
        }
        if rec.view.instance_id != params.expected_instance_id {
            return Err(Fault::new(
                Code::Stale,
                "chrome_instance_generation_changed",
            ));
        }
        if rec.view.origin != origin || rec.view.scope != params.scope {
            return Err(Fault::new(Code::Conflict, "chrome_auth_request_mismatch"));
        }

        // Idempotent retry of the exact first valid decision with matching idempotency key.
        if rec.view.status != ChromeAuthRequestStatus::Pending {
            if let (Some(prev_key), Some(cur_key)) = (
                rec.decision_idempotency_key.as_deref(),
                params.idempotency_key.as_deref(),
            ) {
                let expected_status = match params.decision {
                    ChromeAuthDecision::AllowOnce => ChromeAuthRequestStatus::AllowedOnce,
                    ChromeAuthDecision::AlwaysAllow => ChromeAuthRequestStatus::AllowedPersistent,
                    ChromeAuthDecision::Deny => ChromeAuthRequestStatus::Denied,
                };
                if prev_key == cur_key && rec.view.status == expected_status {
                    return Ok(rec.view.clone());
                }
            }
            let code = if rec.view.status == ChromeAuthRequestStatus::Expired {
                Code::Stale
            } else {
                Code::Conflict
            };
            let msg = if rec.view.status == ChromeAuthRequestStatus::Expired {
                "chrome_auth_request_expired"
            } else {
                "chrome_auth_request_already_decided"
            };
            return Err(Fault::new(code, msg));
        }

        let new_status = match params.decision {
            ChromeAuthDecision::AllowOnce => ChromeAuthRequestStatus::AllowedOnce,
            ChromeAuthDecision::AlwaysAllow => ChromeAuthRequestStatus::AllowedPersistent,
            ChromeAuthDecision::Deny => ChromeAuthRequestStatus::Denied,
        };

        let task_id = rec.view.task_id.clone();
        let req_id = rec.view.auth_request_id.clone();
        let instance_id = rec.view.instance_id.clone();
        let chrome_id = rec.view.chrome_id.clone();

        let previous_revision = self.persisted.policy_revision;
        let next_revision = previous_revision.saturating_add(1);

        // Apply state transition atomically.
        match params.decision {
            ChromeAuthDecision::AllowOnce => {
                if self.once_grants.len() >= MAX_ONCE_GRANTS {
                    self.once_grants.retain(|_, g| g.expires_at_ms > now);
                }
                let ttl = params
                    .once_ttl_ms
                    .unwrap_or(DEFAULT_ONCE_GRANT_TTL_MS)
                    .clamp(1_000, MAX_ONCE_GRANT_TTL_MS);
                self.once_grants.insert(
                    req_id.clone(),
                    OnceGrant {
                        auth_request_id: req_id.clone(),
                        principal_id: actor.clone(),
                        chrome_id: chrome_id.clone(),
                        origin: origin.clone(),
                        scope: params.scope,
                        task_id,
                        expires_at_ms: now + ttl,
                    },
                );
                self.persisted.policy_revision = next_revision;
            }
            ChromeAuthDecision::AlwaysAllow => {
                let key = policy_key(&actor, &chrome_id, &origin);
                if !self.persisted.policies.contains_key(&key)
                    && self.persisted.policies.len() >= MAX_POLICIES
                {
                    return Err(Fault::new(
                        Code::QuotaExceeded,
                        "chrome_auth_policy_limit_reached",
                    ));
                }
                let created_at_ms = self
                    .persisted
                    .policies
                    .get(&key)
                    .map(|p| p.created_at_ms)
                    .unwrap_or(now);
                let policy_id = self
                    .persisted
                    .policies
                    .get(&key)
                    .map(|p| p.policy_id.clone())
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                self.persisted.policy_revision = next_revision;
                self.persisted.policies.insert(
                    key,
                    ChromeOriginPolicyView {
                        policy_id,
                        principal_id: actor.clone(),
                        chrome_id: chrome_id.clone(),
                        origin: origin.clone(),
                        scope: params.scope,
                        decision: ChromeAuthDecision::AlwaysAllow,
                        policy_revision: next_revision,
                        created_at_ms,
                        updated_at_ms: now,
                        expires_at_ms: None,
                    },
                );
            }
            ChromeAuthDecision::Deny => {
                let denied_key = (actor.clone(), chrome_id.clone(), origin.clone(), task_id);
                if self.denied_tasks.insert(denied_key.clone()) {
                    self.denied_task_order.push_back(denied_key);
                    while self.denied_task_order.len() > MAX_DENIED_TASKS {
                        if let Some(oldest) = self.denied_task_order.pop_front() {
                            self.denied_tasks.remove(&oldest);
                        }
                    }
                }
                self.persisted.policy_revision = next_revision;
            }
        }

        let updated_view = {
            let rec_mut = self
                .requests
                .get_mut(&req_id)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_auth_request_not_found"))?;
            rec_mut.view.status = new_status;
            rec_mut.view.policy_revision = self.persisted.policy_revision;
            rec_mut.view.decided_at_ms = Some(now);
            rec_mut.view.decided_by = Some(actor.clone());
            rec_mut.decision_idempotency_key = params.idempotency_key;
            rec_mut.view.clone()
        };

        let decision_str = match params.decision {
            ChromeAuthDecision::AllowOnce => "allow_once",
            ChromeAuthDecision::AlwaysAllow => "always_allow",
            ChromeAuthDecision::Deny => "deny",
        };
        let sanitized_reason = params
            .reason
            .map(|r| {
                r.chars()
                    .take(120)
                    .filter(|c| !c.is_control())
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        self.push_audit(
            &actor,
            "auth_decided",
            Some(req_id),
            &chrome_id,
            Some(instance_id),
            Some(origin),
            Some(params.scope),
            Some(decision_str.into()),
            sanitized_reason,
        );
        self.persist()
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_auth_store_persist_failed"))?;
        Ok(updated_view)
    }

    /// Revoke one exact origin policy (or all policies for `chrome_id` when `origin` is `None`).
    /// Returns the list of revoked normalized origins (`None` means all origins revoked).
    pub fn revoke(
        &mut self,
        authenticated_principal: &str,
        chrome_id: &str,
        instance_id: Option<&str>,
        origin: Option<&str>,
        reason: Option<&str>,
    ) -> Result<(u64, Vec<String>), Fault> {
        let actor = validate_principal_id(authenticated_principal)?;
        let target_origin = match origin {
            Some(raw) => Some(normalize_exact_origin(raw)?),
            None => None,
        };
        let mut revoked_origins = Vec::new();
        match &target_origin {
            Some(orig) => {
                let key = policy_key(&actor, chrome_id, orig);
                if self.persisted.policies.remove(&key).is_some() {
                    revoked_origins.push(orig.clone());
                } else {
                    // Still revoke any once_grants for this origin so active tabs detach immediately.
                    revoked_origins.push(orig.clone());
                }
                self.once_grants
                    .retain(|_, g| !(g.chrome_id == chrome_id && g.origin == *orig));
                for rec in self.requests.values_mut() {
                    if rec.view.chrome_id == chrome_id
                        && rec.view.origin == *orig
                        && rec.view.status == ChromeAuthRequestStatus::Pending
                    {
                        rec.view.status = ChromeAuthRequestStatus::Cancelled;
                    }
                }
            }
            None => {
                let keys: Vec<String> = self
                    .persisted
                    .policies
                    .iter()
                    .filter(|(_, p)| p.chrome_id == chrome_id)
                    .map(|(k, p)| {
                        revoked_origins.push(p.origin.clone());
                        k.clone()
                    })
                    .collect();
                for k in keys {
                    self.persisted.policies.remove(&k);
                }
                self.once_grants.retain(|_, g| g.chrome_id != chrome_id);
                for rec in self.requests.values_mut() {
                    if rec.view.chrome_id == chrome_id
                        && rec.view.status == ChromeAuthRequestStatus::Pending
                    {
                        rec.view.status = ChromeAuthRequestStatus::Cancelled;
                    }
                }
            }
        }
        self.persisted.policy_revision = self.persisted.policy_revision.saturating_add(1);
        let sanitized_reason = reason
            .map(|r| {
                r.chars()
                    .take(120)
                    .filter(|c| !c.is_control())
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        self.push_audit(
            &actor,
            if target_origin.is_some() {
                "policy_revoked"
            } else {
                "all_policies_revoked"
            },
            None,
            chrome_id,
            instance_id.map(str::to_owned),
            target_origin,
            None,
            Some("revoked".into()),
            sanitized_reason,
        );
        self.persist()
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_auth_store_persist_failed"))?;
        Ok((self.persisted.policy_revision, revoked_origins))
    }

    /// Check whether `(principal_id, chrome_id, origin)` is currently authorized for `required_scope`.
    pub fn check_authorized(
        &mut self,
        principal_id: &str,
        chrome_id: &str,
        origin_or_url: &str,
        required_scope: ChromeAuthScope,
        task_id: Option<&str>,
        auth_request_id: Option<&str>,
    ) -> Option<AuthGrantMatch> {
        self.prune_expired();
        let origin = normalize_exact_origin(origin_or_url).ok()?;
        let now = now_ms();
        if let Some(policy) =
            self.persisted
                .policies
                .get(&policy_key(principal_id, chrome_id, &origin))
        {
            if policy.decision == ChromeAuthDecision::AlwaysAllow
                && policy.expires_at_ms.is_none_or(|exp| exp > now)
                && policy.scope.covers(required_scope)
            {
                return Some(AuthGrantMatch {
                    origin,
                    scope: policy.scope,
                    policy_revision: policy.policy_revision,
                    is_persistent: true,
                });
            }
        }
        for grant in self.once_grants.values() {
            if grant.expires_at_ms <= now {
                continue;
            }
            if grant.principal_id != principal_id
                || grant.chrome_id != chrome_id
                || grant.origin != origin
                || !grant.scope.covers(required_scope)
            {
                continue;
            }
            let req_matches = auth_request_id.is_some_and(|id| grant.auth_request_id == id);
            let task_matches = task_id.is_some_and(|t| grant.task_id == t);
            if req_matches || task_matches {
                return Some(AuthGrantMatch {
                    origin,
                    scope: grant.scope,
                    policy_revision: self.persisted.policy_revision,
                    is_persistent: false,
                });
            }
        }
        None
    }

    /// Check whether any principal has an active persistent policy or once-grant covering `origin`
    /// on this external profile (used for per-action enforcement after tab creation).
    pub fn has_active_grant_for_origin(
        &mut self,
        chrome_id: &str,
        origin_or_url: &str,
        required_scope: ChromeAuthScope,
    ) -> bool {
        self.prune_expired();
        let Ok(origin) = normalize_exact_origin(origin_or_url) else {
            return false;
        };
        let now = now_ms();
        if self.persisted.policies.values().any(|p| {
            p.chrome_id == chrome_id
                && p.origin == origin
                && p.decision == ChromeAuthDecision::AlwaysAllow
                && p.expires_at_ms.is_none_or(|exp| exp > now)
                && p.scope.covers(required_scope)
        }) {
            return true;
        }
        self.once_grants.values().any(|g| {
            g.chrome_id == chrome_id
                && g.origin == origin
                && g.expires_at_ms > now
                && g.scope.covers(required_scope)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn push_audit(
        &mut self,
        actor: &str,
        action: &str,
        auth_request_id: Option<String>,
        chrome_id: &str,
        instance_id: Option<String>,
        origin: Option<String>,
        scope: Option<ChromeAuthScope>,
        decision: Option<String>,
        reason: Option<String>,
    ) {
        let seq = self.persisted.next_audit_seq;
        self.persisted.next_audit_seq = seq.saturating_add(1);
        self.persisted.audit.push(ChromeAuthAuditEntry {
            seq,
            timestamp_ms: now_ms(),
            actor: actor.to_owned(),
            action: action.to_owned(),
            auth_request_id,
            chrome_id: chrome_id.to_owned(),
            instance_id,
            origin,
            scope,
            decision,
            reason,
            policy_revision: self.persisted.policy_revision,
        });
        if self.persisted.audit.len() > MAX_AUDIT_ENTRIES {
            let overflow = self.persisted.audit.len() - MAX_AUDIT_ENTRIES;
            self.persisted.audit.drain(0..overflow);
        }
    }

    fn persist(&self) -> io::Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &self.persisted).map_err(io::Error::other)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|e| e.error)?;
        File::open(dir)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn make_ctx() -> (tempfile::TempDir, ExtensionContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        (dir, ExtensionContext::new("chrome", root))
    }

    #[test]
    fn origin_normalization_rejects_wildcards_userinfo_and_strips_paths_queries() {
        assert_eq!(
            normalize_exact_origin("https://github.com/org/repo?token=secret123#frag").unwrap(),
            "https://github.com"
        );
        assert_eq!(
            normalize_exact_origin("http://127.0.0.1:8080/dashboard").unwrap(),
            "http://127.0.0.1:8080"
        );
        for bad in [
            "https://*.github.com",
            "https://user:pass@github.com",
            "chrome://settings",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "",
        ] {
            assert!(normalize_exact_origin(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn auth_state_machine_enforces_binding_idempotency_persistence_denial_and_revoke() {
        let (_dir, ctx) = make_ctx();
        let mut store = ChromeAuthStore::open(&ctx, "agent-1").unwrap();

        let pending = match store
            .request(AuthRequestParams {
                principal_id: "user-1".into(),
                agent_id: "agent-1".into(),
                chrome_id: "prof-a".into(),
                instance_id: "gen-1".into(),
                origin_or_url: "https://github.com/BestNathan/nession?pat=super-secret".into(),
                purpose: "Check PR checks".into(),
                scope: ChromeAuthScope::ReadAndNavigate,
                task_id: "task-1".into(),
                ttl_ms: None,
            })
            .unwrap()
        {
            AuthRequestOutcome::Pending(view) => *view,
            other => panic!("expected Pending, got {other:?}"),
        };
        assert_eq!(pending.origin, "https://github.com");

        // Wrong principal, wrong nonce, wrong profile, wrong generation rejected.
        for (actor, nonce, prof, inst, expect_code) in [
            (
                "user-2",
                pending.nonce.as_str(),
                "prof-a",
                "gen-1",
                Code::PermissionDenied,
            ),
            (
                "user-1",
                "bad-nonce",
                "prof-a",
                "gen-1",
                Code::PermissionDenied,
            ),
            (
                "user-1",
                pending.nonce.as_str(),
                "prof-b",
                "gen-1",
                Code::Conflict,
            ),
            (
                "user-1",
                pending.nonce.as_str(),
                "prof-a",
                "gen-2",
                Code::Stale,
            ),
        ] {
            let err = store
                .decide(AuthDecideParams {
                    authenticated_principal: actor.into(),
                    auth_request_id: pending.auth_request_id.clone(),
                    nonce: nonce.into(),
                    chrome_id: prof.into(),
                    expected_instance_id: inst.into(),
                    origin_or_url: "https://github.com".into(),
                    scope: ChromeAuthScope::ReadAndNavigate,
                    decision: ChromeAuthDecision::AllowOnce,
                    idempotency_key: Some("idem-1".into()),
                    once_ttl_ms: None,
                    reason: None,
                })
                .unwrap_err();
            assert_eq!(err.code, expect_code);
        }

        // First valid AlwaysAllow succeeds; exact idempotent replay returns same state.
        let decided = store
            .decide(AuthDecideParams {
                authenticated_principal: "user-1".into(),
                auth_request_id: pending.auth_request_id.clone(),
                nonce: pending.nonce.clone(),
                chrome_id: "prof-a".into(),
                expected_instance_id: "gen-1".into(),
                origin_or_url: "https://github.com".into(),
                scope: ChromeAuthScope::ReadAndNavigate,
                decision: ChromeAuthDecision::AlwaysAllow,
                idempotency_key: Some("idem-allow".into()),
                once_ttl_ms: None,
                reason: Some("trusted repo".into()),
            })
            .unwrap();
        assert_eq!(decided.status, ChromeAuthRequestStatus::AllowedPersistent);

        let replay = store
            .decide(AuthDecideParams {
                authenticated_principal: "user-1".into(),
                auth_request_id: pending.auth_request_id.clone(),
                nonce: pending.nonce.clone(),
                chrome_id: "prof-a".into(),
                expected_instance_id: "gen-1".into(),
                origin_or_url: "https://github.com".into(),
                scope: ChromeAuthScope::ReadAndNavigate,
                decision: ChromeAuthDecision::AlwaysAllow,
                idempotency_key: Some("idem-allow".into()),
                once_ttl_ms: None,
                reason: None,
            })
            .unwrap();
        assert_eq!(replay.status, ChromeAuthRequestStatus::AllowedPersistent);

        // Conflicting second decision rejected.
        let conflict = store
            .decide(AuthDecideParams {
                authenticated_principal: "user-1".into(),
                auth_request_id: pending.auth_request_id.clone(),
                nonce: pending.nonce,
                chrome_id: "prof-a".into(),
                expected_instance_id: "gen-1".into(),
                origin_or_url: "https://github.com".into(),
                scope: ChromeAuthScope::ReadAndNavigate,
                decision: ChromeAuthDecision::Deny,
                idempotency_key: Some("idem-deny".into()),
                once_ttl_ms: None,
                reason: None,
            })
            .unwrap_err();
        assert_eq!(conflict.code, Code::Conflict);

        // Persisted policy survives reopen and audit never contains URL query secrets.
        let raw_file = fs::read_to_string(ctx.data_dir().join(STORE_FILENAME)).unwrap();
        assert!(!raw_file.contains("super-secret"));
        drop(store);
        let mut reopened = ChromeAuthStore::open(&ctx, "agent-1").unwrap();
        assert!(reopened
            .check_authorized(
                "user-1",
                "prof-a",
                "https://github.com/any-page",
                ChromeAuthScope::ReadOnly,
                Some("task-999"),
                None,
            )
            .is_some());

        // Cross-origin is NOT authorized.
        assert!(reopened
            .check_authorized(
                "user-1",
                "prof-a",
                "https://accounts.other.example",
                ChromeAuthScope::ReadOnly,
                Some("task-999"),
                None,
            )
            .is_none());

        // Deny prevents re-prompt in same task.
        let xo = match reopened
            .request(AuthRequestParams {
                principal_id: "user-1".into(),
                agent_id: "agent-1".into(),
                chrome_id: "prof-a".into(),
                instance_id: "gen-2".into(),
                origin_or_url: "https://accounts.other.example".into(),
                purpose: "Cross origin".into(),
                scope: ChromeAuthScope::ReadOnly,
                task_id: "task-xo".into(),
                ttl_ms: None,
            })
            .unwrap()
        {
            AuthRequestOutcome::Pending(view) => *view,
            other => panic!("expected Pending, got {other:?}"),
        };
        reopened
            .decide(AuthDecideParams {
                authenticated_principal: "user-1".into(),
                auth_request_id: xo.auth_request_id,
                nonce: xo.nonce,
                chrome_id: "prof-a".into(),
                expected_instance_id: "gen-2".into(),
                origin_or_url: "https://accounts.other.example".into(),
                scope: ChromeAuthScope::ReadOnly,
                decision: ChromeAuthDecision::Deny,
                idempotency_key: None,
                once_ttl_ms: None,
                reason: None,
            })
            .unwrap();
        assert!(matches!(
            reopened
                .request(AuthRequestParams {
                    principal_id: "user-1".into(),
                    agent_id: "agent-1".into(),
                    chrome_id: "prof-a".into(),
                    instance_id: "gen-2".into(),
                    origin_or_url: "https://accounts.other.example".into(),
                    purpose: "Retry".into(),
                    scope: ChromeAuthScope::ReadOnly,
                    task_id: "task-xo".into(),
                    ttl_ms: None,
                })
                .unwrap(),
            AuthRequestOutcome::DeniedPreviously { .. }
        ));

        // Revoke immediately removes policy and bumps revision.
        let prev_rev = reopened.policy_revision();
        let (new_rev, revoked) = reopened
            .revoke(
                "user-1",
                "prof-a",
                Some("gen-2"),
                Some("https://github.com"),
                Some("done"),
            )
            .unwrap();
        assert!(new_rev > prev_rev);
        assert_eq!(revoked, vec!["https://github.com".to_string()]);
        assert!(!reopened.has_active_grant_for_origin(
            "prof-a",
            "https://github.com",
            ChromeAuthScope::ReadOnly
        ));
    }
}
