//! Single canonical `PromptComposer` for Worker V1 (#5770), Timer
//! multi-execution (#5771), and Work dispatch (#5879).
//!
//! Enforces minimal reference-first prompt composition: full GitHub Issue
//! bodies and unbounded Native Work descriptions are **never** inlined into
//! initial prompts. Coding Agents fetch full details on demand via `gh issue
//! view` or MCP `nession_server_work_get`.
//!
//! Aligns with `#2541` pure-reference semantics: [`ResolvedWorkContext`] lives
//! strictly in memory (and ephemeral wire payloads during online execution) and
//! is **never** persisted in Server SQLite.

use serde::{Deserialize, Serialize};

use super::v1::{parse_github_issue_ref, WorkerWorkRef, WorkerWorkRefKind};
use crate::contracts::work::v1::canonicalize_github_issue_key;

/// Placeholder substituted with the concise type-specific reference block.
pub const WORK_PLACEHOLDER: &str = "{{work}}";
/// Placeholder substituted with the canonical `<kind>:<key>` WorkRef string.
pub const WORK_REF_PLACEHOLDER: &str = "{{work_ref}}";
/// Placeholder substituted with the WorkRef kind (`github_issue` or `native`).
pub const WORK_KIND_PLACEHOLDER: &str = "{{work_kind}}";
/// Placeholder substituted with the sanitized single-line title.
pub const WORK_TITLE_PLACEHOLDER: &str = "{{title}}";
/// Placeholder substituted with the repository slug (`owner/repo` or `host/owner/repo`) for `github_issue`.
pub const WORK_REPO_PLACEHOLDER: &str = "{{repo}}";
/// Placeholder substituted with the positive issue number for `github_issue`.
pub const WORK_ISSUE_NUMBER_PLACEHOLDER: &str = "{{issue_number}}";
/// Placeholder substituted with the Native Work ID (`work-<uuid>`) for `native`.
pub const WORK_ID_PLACEHOLDER: &str = "{{work_id}}";

const ALL_PLACEHOLDERS: &[&str] = &[
    WORK_PLACEHOLDER,
    WORK_REF_PLACEHOLDER,
    WORK_KIND_PLACEHOLDER,
    WORK_TITLE_PLACEHOLDER,
    WORK_REPO_PLACEHOLDER,
    WORK_ISSUE_NUMBER_PLACEHOLDER,
    WORK_ID_PLACEHOLDER,
];

/// Ephemeral resolved Work context (never persisted locally for external refs).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedWorkContext {
    pub work_ref: WorkerWorkRef,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// Canonical prompt composer shared by manual Worker runs, `#2541`/`#5879` Work
/// dispatch, and `#5771` Timer `worker_execution` / `session_submit_execution`.
pub struct PromptComposer;

impl PromptComposer {
    /// Render a minimal reference-first prompt block for the given Work item.
    ///
    /// Never inlines `work.body` or `work.summary`.
    pub fn render_work_context(work: &ResolvedWorkContext) -> String {
        let single_line_title = collapse_single_line(&work.title);
        let mut lines = Vec::with_capacity(3);

        match work.work_ref.kind {
            WorkerWorkRefKind::GithubIssue => {
                if let Some((host, owner, repo, number)) =
                    parse_github_issue_parts(&work.work_ref.ref_key)
                {
                    let repo_slug = github_repo_slug(&host, &owner, &repo);
                    lines.push(format!("GitHub Issue: {repo_slug}#{number}"));
                    if !single_line_title.is_empty() {
                        lines.push(format!("Title: {single_line_title}"));
                    }
                    lines.push(format!(
                        "Fetch full details and comments via: gh issue view {number} --repo {repo_slug} --comments"
                    ));
                } else {
                    lines.push(format!("GitHub Issue: {}", work.work_ref.ref_key.trim()));
                    if !single_line_title.is_empty() {
                        lines.push(format!("Title: {single_line_title}"));
                    }
                }
            }
            WorkerWorkRefKind::Native => {
                let work_id = normalize_native_work_id(&work.work_ref.ref_key);
                lines.push(format!("Work: native:{work_id}"));
                if !single_line_title.is_empty() {
                    lines.push(format!("Title: {single_line_title}"));
                }
                lines.push(format!(
                    "Fetch full details via MCP tool nession_server_work_get (work_id: \"{work_id}\")."
                ));
            }
        }

        lines.join("\n")
    }

    /// Compose the final prompt submitted to a Worker-launched or existing
    /// Session.
    ///
    /// Rules:
    /// 1. When `work` is `Some`: if `base_prompt` contains any supported
    ///    placeholder (`{{work}}`, `{{work_ref}}`, `{{work_kind}}`, `{{title}}`,
    ///    `{{repo}}`, `{{issue_number}}`, `{{work_id}}`), substitute all of
    ///    them in place, cleanly removing inapplicable placeholders and
    ///    collapsing excess blank lines. Otherwise append the minimal
    ///    reference block after `base_prompt`.
    /// 2. When `work` is `None`: strip all placeholders cleanly and collapse
    ///    excess blank lines.
    /// 3. Append non-empty `extra_prompt` last under `## Additional Instructions`.
    pub fn compose(
        base_prompt: &str,
        work: Option<&ResolvedWorkContext>,
        extra_prompt: Option<&str>,
    ) -> String {
        let base = base_prompt.trim();
        let extra = extra_prompt.map(str::trim).unwrap_or("");
        let has_placeholder = ALL_PLACEHOLDERS.iter().any(|p| base.contains(p));

        let mut composed = if let Some(work_ctx) = work {
            let block = Self::render_work_context(work_ctx);
            if has_placeholder {
                let (work_ref, repo, issue_number, work_id) = match work_ctx.work_ref.kind {
                    WorkerWorkRefKind::GithubIssue => {
                        if let Some((host, owner, repo_name, number)) =
                            parse_github_issue_parts(&work_ctx.work_ref.ref_key)
                        {
                            let slug = github_repo_slug(&host, &owner, &repo_name);
                            let canonical_ref =
                                format!("github_issue:{host}/{owner}/{repo_name}#{number}");
                            (canonical_ref, slug, number.to_string(), String::new())
                        } else {
                            (
                                work_ctx.work_ref.canonical_string(),
                                String::new(),
                                String::new(),
                                String::new(),
                            )
                        }
                    }
                    WorkerWorkRefKind::Native => {
                        let id = normalize_native_work_id(&work_ctx.work_ref.ref_key).to_string();
                        (format!("native:{id}"), String::new(), String::new(), id)
                    }
                };
                let title = collapse_single_line(&work_ctx.title);
                let rendered = base
                    .replace(WORK_PLACEHOLDER, &block)
                    .replace(WORK_REF_PLACEHOLDER, &work_ref)
                    .replace(WORK_KIND_PLACEHOLDER, work_ctx.work_ref.kind.as_str())
                    .replace(WORK_TITLE_PLACEHOLDER, &title)
                    .replace(WORK_REPO_PLACEHOLDER, &repo)
                    .replace(WORK_ISSUE_NUMBER_PLACEHOLDER, &issue_number)
                    .replace(WORK_ID_PLACEHOLDER, &work_id);
                clean_template_output(&rendered)
            } else if !base.is_empty() {
                format!("{base}\n\n{block}")
            } else {
                block
            }
        } else if has_placeholder {
            let mut stripped = base.to_string();
            for placeholder in ALL_PLACEHOLDERS {
                stripped = stripped.replace(placeholder, "");
            }
            clean_template_output(&stripped)
        } else {
            base.to_string()
        };

        if !extra.is_empty() {
            if composed.is_empty() {
                composed = extra.to_string();
            } else {
                composed = format!("{composed}\n\n## Additional Instructions\n{extra}");
            }
        }

        composed
    }
}

fn parse_github_issue_parts(ref_key: &str) -> Option<(String, String, String, u64)> {
    let trimmed = ref_key.trim();
    if let Ok(canonical) = canonicalize_github_issue_key(trimmed) {
        let (repo_path, num_str) = canonical.split_once('#')?;
        let mut parts = repo_path.split('/');
        let host = parts.next()?;
        let owner = parts.next()?;
        let repo = parts.next()?;
        let number: u64 = num_str.parse().ok()?;
        return Some((
            host.to_string(),
            owner.to_string(),
            repo.to_string(),
            number,
        ));
    }
    let (owner, repo, number) = parse_github_issue_ref(trimmed)?;
    Some(("github.com".to_string(), owner, repo, number))
}

fn github_repo_slug(host: &str, owner: &str, repo: &str) -> String {
    if host.eq_ignore_ascii_case("github.com") {
        format!("{owner}/{repo}")
    } else {
        format!("{host}/{owner}/{repo}")
    }
}

fn normalize_native_work_id(ref_key: &str) -> &str {
    let trimmed = ref_key.trim();
    trimmed.strip_prefix("native:").unwrap_or(trimmed)
}

fn collapse_single_line(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_template_output(input: &str) -> String {
    let normalized_lines: String = input
        .lines()
        .map(|line| {
            if line.trim().is_empty() {
                ""
            } else {
                line.trim_end()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    collapse_excess_blank_lines(&normalized_lines)
}

fn collapse_excess_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut consecutive_newlines = 0usize;
    for ch in input.trim().chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                out.push(ch);
            }
        } else {
            consecutive_newlines = 0;
            out.push(ch);
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github_work(ref_key: &str, body: Option<String>) -> ResolvedWorkContext {
        ResolvedWorkContext {
            work_ref: WorkerWorkRef {
                kind: WorkerWorkRefKind::GithubIssue,
                ref_key: ref_key.to_string(),
            },
            title: "Worker V1\n  multilined".to_string(),
            status: Some("open".to_string()),
            url: Some("https://github.com/BestNathan/nession/issues/5770".to_string()),
            labels: vec!["requirement".to_string(), "server".to_string()],
            summary: Some("Reusable template model".to_string()),
            body,
        }
    }

    fn native_work(body: Option<String>) -> ResolvedWorkContext {
        ResolvedWorkContext {
            work_ref: WorkerWorkRef {
                kind: WorkerWorkRefKind::Native,
                ref_key: "work-11111111-1111-4111-8111-111111111111".to_string(),
            },
            title: "Refactor timer".to_string(),
            status: Some("in_progress".to_string()),
            url: None,
            labels: vec![],
            summary: Some("Should never leak into prompt".to_string()),
            body,
        }
    }

    #[test]
    fn github_issue_default_template_is_minimal_for_github_com_and_enterprise_hosts() {
        let out = PromptComposer::compose(
            "",
            Some(&github_work("github.com/BestNathan/nession#5770", None)),
            None,
        );
        assert_eq!(
            out,
            "GitHub Issue: bestnathan/nession#5770\n\
             Title: Worker V1 multilined\n\
             Fetch full details and comments via: gh issue view 5770 --repo bestnathan/nession --comments"
        );

        let ghe = PromptComposer::compose(
            "",
            Some(&github_work("ghe.example.com/Acme/App#42", None)),
            None,
        );
        assert_eq!(
            ghe,
            "GitHub Issue: ghe.example.com/acme/app#42\n\
             Title: Worker V1 multilined\n\
             Fetch full details and comments via: gh issue view 42 --repo ghe.example.com/acme/app --comments"
        );
    }

    #[test]
    fn native_default_template_is_minimal_and_points_to_work_get_mcp() {
        let out = PromptComposer::compose("", Some(&native_work(None)), None);
        assert_eq!(
            out,
            "Work: native:work-11111111-1111-4111-8111-111111111111\n\
             Title: Refactor timer\n\
             Fetch full details via MCP tool nession_server_work_get (work_id: \"work-11111111-1111-4111-8111-111111111111\")."
        );
    }

    #[test]
    fn substitutes_placeholder_and_appends_extra_prompt_last() {
        let out = PromptComposer::compose(
            "Review this task:\n{{work}}\nBe concise.",
            Some(&github_work("BestNathan/nession#5770", None)),
            Some("Check ENV ownership."),
        );
        assert!(out.contains("Review this task:\nGitHub Issue: BestNathan/nession#5770"));
        assert!(out.contains(
            "Fetch full details and comments via: gh issue view 5770 --repo BestNathan/nession --comments"
        ));
        assert!(out.ends_with("Be concise.\n\n## Additional Instructions\nCheck ENV ownership."));
    }

    #[test]
    fn appends_work_context_when_placeholder_absent() {
        let out = PromptComposer::compose(
            "Triage issues.",
            Some(&github_work(
                "github.com/BestNathan/nession#5770",
                Some("Full body stays ephemeral.".to_string()),
            )),
            None,
        );
        assert!(out.starts_with("Triage issues.\n\nGitHub Issue: bestnathan/nession#5770\n"));
        assert!(!out.contains("Full body stays ephemeral."));
        assert!(!out.contains("Reusable template model"));
    }

    #[test]
    fn supports_all_custom_placeholders_and_strips_inapplicable_ones() {
        let template = "kind={{work_kind}}\nref={{work_ref}}\ntitle={{title}}\nrepo={{repo}}\nnum={{issue_number}}\nid={{work_id}}";
        let gh = PromptComposer::compose(
            template,
            Some(&github_work("github.com/Org/Repo#99", None)),
            None,
        );
        assert_eq!(
            gh,
            "kind=github_issue\nref=github_issue:github.com/org/repo#99\ntitle=Worker V1 multilined\nrepo=org/repo\nnum=99\nid="
        );

        let nat = PromptComposer::compose(template, Some(&native_work(None)), None);
        assert_eq!(
            nat,
            "kind=native\nref=native:work-11111111-1111-4111-8111-111111111111\ntitle=Refactor timer\nrepo=\nnum=\nid=work-11111111-1111-4111-8111-111111111111"
        );
    }

    #[test]
    fn strips_placeholders_cleanly_when_no_work_supplied() {
        let out = PromptComposer::compose(
            "Intro.\n\n{{work}}\n\n{{repo}}\n{{issue_number}}\n{{work_id}}\n\nOutro.",
            None,
            None,
        );
        assert_eq!(out, "Intro.\n\nOutro.");
    }

    #[test]
    fn never_inlines_bodies_larger_than_10_kib() {
        let sentinel = "SECRET_BODY_SENTINEL_5879";
        let huge_body = format!("{sentinel}\n{}", "x".repeat(12 * 1024));

        for (label, ctx) in [
            (
                "github_issue",
                github_work("github.com/org/repo#5879", Some(huge_body.clone())),
            ),
            ("native", native_work(Some(huge_body))),
        ] {
            for template in ["", "Start task.\n{{work}}\nEnd."] {
                let out = PromptComposer::compose(template, Some(&ctx), None);
                assert!(
                    !out.contains(sentinel),
                    "{label} leaked body sentinel for template `{template}`"
                );
                assert!(
                    out.len() < 512,
                    "{label} prompt unexpectedly large ({} bytes)",
                    out.len()
                );
            }
        }
    }
}
