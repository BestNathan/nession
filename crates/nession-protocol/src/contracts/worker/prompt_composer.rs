//! Single canonical `PromptComposer` for Worker V1 (#5770) and Timer
//! multi-execution (#5771).
//!
//! Aligns with `#2541` pure-reference semantics: [`ResolvedWorkContext`] lives
//! strictly in memory (and ephemeral wire payloads during online execution) and
//! is **never** persisted in Server SQLite.

use serde::{Deserialize, Serialize};

use super::v1::WorkerWorkRef;

/// Placeholder substituted in-place when present in `base_prompt`.
pub const WORK_PLACEHOLDER: &str = "{{work}}";

/// Ephemeral bound for external Issue body text included in a composed prompt.
pub const MAX_WORK_BODY_CHARS: usize = 8192;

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

/// Canonical prompt composer shared by manual Worker runs, `#2541` Work
/// dispatch, and `#5771` Timer `worker_execution` / `session_submit_execution`.
pub struct PromptComposer;

impl PromptComposer {
    /// Render a structured `## Work Context` Markdown block from live context.
    pub fn render_work_context(work: &ResolvedWorkContext) -> String {
        let mut lines = vec![
            "## Work Context".to_string(),
            format!("- Source: {}", work.work_ref.kind.as_str()),
            format!("- Ref: {}", work.work_ref.ref_key),
            format!("- Title: {}", work.title.trim()),
        ];
        if let Some(status) = work
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("- Status: {status}"));
        }
        if let Some(url) = work.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            lines.push(format!("- URL: {url}"));
        }
        let labels: Vec<&str> = work
            .labels
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        if !labels.is_empty() {
            lines.push(format!("- Labels: {}", labels.join(", ")));
        }
        if let Some(summary) = work
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("- Summary: {summary}"));
        }
        if let Some(body) = work
            .body
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let truncated = truncate_chars(body, MAX_WORK_BODY_CHARS);
            lines.push(String::new());
            lines.push(truncated);
        }
        lines.join("\n")
    }

    /// Compose the final prompt submitted to a Worker-launched or existing
    /// Session.
    ///
    /// Rules:
    /// 1. When `work` is `Some`: substitute `{{work}}` in place if present;
    ///    otherwise append `## Work Context` after `base_prompt`.
    /// 2. When `work` is `None`: remove `{{work}}` cleanly and collapse excess
    ///    blank lines.
    /// 3. Append non-empty `extra_prompt` last under `## Additional Instructions`.
    pub fn compose(
        base_prompt: &str,
        work: Option<&ResolvedWorkContext>,
        extra_prompt: Option<&str>,
    ) -> String {
        let base = base_prompt.trim();
        let extra = extra_prompt.map(str::trim).unwrap_or("");

        let mut composed = if let Some(work_ctx) = work {
            let block = Self::render_work_context(work_ctx);
            if base.contains(WORK_PLACEHOLDER) {
                base.replace(WORK_PLACEHOLDER, &block)
            } else if !base.is_empty() {
                format!("{base}\n\n{block}")
            } else {
                block
            }
        } else if base.contains(WORK_PLACEHOLDER) {
            collapse_excess_blank_lines(&base.replace(WORK_PLACEHOLDER, ""))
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

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}\n\n[Truncated at {max_chars} characters]")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::worker::v1::WorkerWorkRefKind;

    fn github_work() -> ResolvedWorkContext {
        ResolvedWorkContext {
            work_ref: WorkerWorkRef {
                kind: WorkerWorkRefKind::GithubIssue,
                ref_key: "BestNathan/nession#5770".to_string(),
            },
            title: "Worker V1".to_string(),
            status: Some("open".to_string()),
            url: Some("https://github.com/BestNathan/nession/issues/5770".to_string()),
            labels: vec!["requirement".to_string(), "server".to_string()],
            summary: Some("Reusable template model".to_string()),
            body: Some("Full body stays ephemeral.".to_string()),
        }
    }

    #[test]
    fn substitutes_placeholder_and_appends_extra_prompt_last() {
        let out = PromptComposer::compose(
            "Review this task:\n{{work}}\nBe concise.",
            Some(&github_work()),
            Some("Check ENV ownership."),
        );
        assert!(out.contains("Review this task:\n## Work Context\n- Source: github_issue"));
        assert!(out.contains("- Ref: BestNathan/nession#5770"));
        assert!(out.contains("- Title: Worker V1"));
        assert!(out.contains("- Labels: requirement, server"));
        assert!(out.ends_with("Be concise.\n\n## Additional Instructions\nCheck ENV ownership."));
    }

    #[test]
    fn appends_work_context_when_placeholder_absent() {
        let out = PromptComposer::compose("Triage issues.", Some(&github_work()), None);
        assert!(out.starts_with("Triage issues.\n\n## Work Context\n"));
        assert!(out.contains("Full body stays ephemeral."));
    }

    #[test]
    fn strips_placeholder_cleanly_when_no_work_supplied() {
        let out = PromptComposer::compose("Intro.\n\n{{work}}\n\nOutro.", None, None);
        assert_eq!(out, "Intro.\n\nOutro.");
    }
}
