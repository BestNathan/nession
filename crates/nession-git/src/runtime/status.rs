//! Parse `git status --porcelain=v2 --branch -z`.
//!
//! Porcelain v2 is the stable, machine-readable form: v1's two-column format
//! changes meaning depending on whether the branch is unborn, and it cannot
//! express rename scores or unmerged stages at all. `-z` is not optional here —
//! paths are NUL-terminated rather than newline-terminated precisely because a
//! filename may contain a newline, and a parser that split on `\n` would
//! silently read such a file as two entries.
//!
//! Measured on git 2.4x: with `-z` the `# ` header lines are NUL-terminated as
//! well, so the whole output splits on one delimiter and the `2` (rename)
//! entries carry their original path as the *next* field.
//!
//! ## Field counts are fixed, paths are a remainder
//!
//! The three record forms have a **fixed** number of space-separated fields
//! before the pathname:
//!
//! ```text
//! 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>                 9 fields
//! 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>     10 fields
//! u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>      11 fields
//! ```
//!
//! Splitting one token too many truncates a pathname containing spaces to its
//! last fragment — the parser then reports a *different* file than Git does,
//! and a mutation built from that report targets the wrong place. Splitting
//! the exact count and keeping the remainder verbatim preserves leading
//! spaces, spaces, tabs, newlines and pathspec metacharacters.
//!
//! ## Path bytes are not coerced
//!
//! Nession's wire represents paths as UTF-8 strings. A repository path that is
//! not valid UTF-8 cannot be represented *reversibly*, and a lossy replacement
//! character is a different path — one a write operation could target by
//! mistake. The parser therefore fails the whole read explicitly instead of
//! producing a lossy alias; the mutation path never sees a token it cannot
//! trust (`#4458` SC-01).
//!
//! ## What this deliberately reports
//!
//! An in-progress rebase or merge leaves unmerged entries (`u`). They are
//! surfaced as their own list rather than folded into "modified", because
//! #750's edge-case table requires the state be shown as it is — a repository
//! paused mid-conflict must not read as a clean tree with a few edits.

use crate::protocol::status::v1::{ChangeKind, ChangedFile, RepoStatus};

impl ChangeKind {
    fn from_code(code: char) -> Self {
        match code {
            'M' => Self::Modified,
            'A' => Self::Added,
            'D' => Self::Deleted,
            'R' => Self::Renamed,
            'C' => Self::Copied,
            'T' => Self::TypeChanged,
            'U' => Self::Unmerged,
            _ => Self::Unknown,
        }
    }
}

impl RepoStatus {
    /// A clean tree with no untracked or unmerged paths.
    ///
    /// The view stays quiet on this (#750 C5): a clean repository is a healthy
    /// state, not an achievement, so nothing is coloured or badged for it.
    pub fn is_clean(&self) -> bool {
        self.modified.is_empty() && self.untracked.is_empty() && self.unmerged.is_empty()
    }

    /// Total changed paths, for the Signal projection's "N changed".
    pub fn changed_count(&self) -> usize {
        self.modified.len() + self.untracked.len() + self.unmerged.len()
    }
}

/// Parse porcelain v2 `--branch -z` output.
///
/// Returns `Err` on framing that cannot be a status stream or on a path that
/// is not valid UTF-8. Individual records with an unrecognised *type* are
/// skipped rather than failing the whole call, so a future git adding a record
/// type degrades to "one path missing" instead of "the Git panel is broken".
/// A record of a type this parser *knows* but with the wrong shape is malformed
/// framing, not a future extension, and fails explicitly: a half-read record is
/// an observation a write precondition must never accept.
///
/// A caller whose read was cut off uses [`parse_with_truncation`]; the strict
/// form is for a complete stream.
pub fn parse(bytes: &[u8]) -> anyhow::Result<RepoStatus> {
    parse_with_truncation(bytes, false)
}

/// Parse a status stream whose read may have been cut off at a byte ceiling.
///
/// The retained prefix can end inside a record, or exactly after a `2` record
/// but before its NUL original-path field. Those are *truncation artifacts*,
/// not malformed framing: the trailing partial segment is dropped, and a `2`
/// record missing its source because of the cut is skipped. Every complete
/// record before the cut is still parsed, and the caller's `truncated` flag
/// keeps it from authorizing a write.
pub fn parse_with_truncation(bytes: &[u8], truncated: bool) -> anyhow::Result<RepoStatus> {
    let mut records: Vec<&[u8]> = bytes.split(|byte| *byte == 0).collect();
    if truncated {
        if records.last().is_some_and(|record| !record.is_empty()) {
            // The ceiling fell inside the final record; it is not a record.
            records.pop();
        } else if records.last() == Some(&&b""[..]) {
            records.pop();
        }
    } else if records.last() == Some(&&b""[..]) {
        // A NUL-terminated stream leaves one trailing empty segment. Only that
        // one is dropped; an interior empty segment is framing this parser does
        // not invent a meaning for.
        records.pop();
    }

    let mut status = RepoStatus {
        branch: None,
        detached: false,
        upstream: None,
        ahead: 0,
        behind: 0,
        modified: Vec::new(),
        untracked: Vec::new(),
        unmerged: Vec::new(),
    };

    let mut i = 0;
    while i < records.len() {
        // `get` rather than indexing: the loop condition already proves the
        // index is in range, but stating it as a lookup keeps the parser free
        // of a panic path that only a future edit could reach.
        let Some(record) = records.get(i).copied() else {
            break;
        };
        i += 1;

        if record.is_empty() {
            continue;
        }

        if let Some(header) = record.strip_prefix(b"# ") {
            let header = std::str::from_utf8(header)
                .map_err(|_| malformed(record, "header is not UTF-8"))?;
            apply_header(&mut status, header);
            continue;
        }

        match record.first() {
            Some(b'1') => {
                let file = parse_ordinary(record)?;
                status.modified.push(file);
            }
            Some(b'2') => {
                // With -z the original path is the *next* NUL-separated field.
                // It is required by the format; treating an absent one as "no
                // rename source" would silently drop which path the record
                // describes.
                let Some(original) = records.get(i).copied() else {
                    if truncated {
                        // The ceiling cut the source field away with the tail;
                        // this record is a truncation artifact.
                        continue;
                    }
                    return Err(malformed(
                        record,
                        "rename record is missing its NUL original-path field",
                    ));
                };
                i += 1;
                let original = decode_path(original)?;
                if original.is_empty() {
                    return Err(malformed(record, "rename original path is empty"));
                }
                let mut file = parse_rename(record)?;
                file.original_path = Some(original);
                status.modified.push(file);
            }
            Some(b'u') => {
                let path = parse_unmerged(record)?;
                // A conflicted path is one row in one group. Folding it
                // into `modified` as well made the same resource appear
                // twice in Git Changes; the UI now previews the worktree
                // bytes under `unmerged` alone.
                status.unmerged.push(path);
            }
            Some(b'?') => {
                let Some(path) = record.strip_prefix(b"? ") else {
                    return Err(malformed(record, "untracked record has no `? ` prefix"));
                };
                status.untracked.push(decode_path(path)?);
            }
            // `!` is ignored-only output, which we never ask for, and anything
            // else is a record type this version does not know.
            _ => {}
        }
    }

    Ok(status)
}

/// `# branch.oid <id>` from porcelain v2, with `(initial)` meaning unborn.
///
/// The status stream already carries HEAD when `--branch` is requested, so the
/// snapshot and the repository context read it from the same observation
/// instead of spawning a second `rev-parse`.
pub fn head_from_status(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    text.split('\0').find_map(|record| {
        record.strip_prefix("# branch.oid ").and_then(|oid| {
            let oid = oid.trim();
            if oid == "(initial)" || oid.is_empty() {
                None
            } else {
                Some(oid.to_string())
            }
        })
    })
}

fn apply_header(status: &mut RepoStatus, header: &str) {
    if let Some(rest) = header.strip_prefix("branch.head ") {
        // `(detached)` is what porcelain reports instead of a branch name.
        if rest == "(detached)" {
            status.detached = true;
        } else {
            status.branch = Some(rest.to_string());
        }
    } else if let Some(rest) = header.strip_prefix("branch.upstream ") {
        status.upstream = Some(rest.to_string());
    } else if let Some(rest) = header.strip_prefix("branch.ab ") {
        // `+<ahead> -<behind>`
        let mut parts = rest.split_whitespace();
        if let Some(ahead) = parts.next().and_then(|p| p.strip_prefix('+')) {
            status.ahead = ahead.parse().unwrap_or(0);
        }
        if let Some(behind) = parts.next().and_then(|p| p.strip_prefix('-')) {
            status.behind = behind.parse().unwrap_or(0);
        }
    }
}

/// `1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>`.
fn parse_ordinary(record: &[u8]) -> anyhow::Result<ChangedFile> {
    let fields = split_exact(record, ORDINARY_FIELDS)
        .ok_or_else(|| malformed(record, "ordinary record needs 9 space-separated fields"))?;
    file_from_fields(record, &fields)
}

/// `2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>` for renames.
fn parse_rename(record: &[u8]) -> anyhow::Result<ChangedFile> {
    let fields = split_exact(record, RENAME_FIELDS)
        .ok_or_else(|| malformed(record, "rename record needs 10 space-separated fields"))?;
    file_from_fields(record, &fields)
}

/// `u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>`.
fn parse_unmerged(record: &[u8]) -> anyhow::Result<String> {
    let fields = split_exact(record, UNMERGED_FIELDS)
        .ok_or_else(|| malformed(record, "unmerged record needs 11 space-separated fields"))?;
    let path = fields
        .last()
        .copied()
        .ok_or_else(|| malformed(record, "unmerged record has no path"))?;
    decode_path(path)
}

const ORDINARY_FIELDS: usize = 9;
const RENAME_FIELDS: usize = 10;
const UNMERGED_FIELDS: usize = 11;

/// Split a record into exactly `count` fields where the final field is the
/// remainder — the pathname, verbatim.
///
/// Splitting is deliberately not `splitn(count, ' ')` on a lossy string: the
/// pathname may contain any byte except NUL, including spaces and newlines,
/// and the remainder keeps every one of them.
fn split_exact(record: &[u8], count: usize) -> Option<Vec<&[u8]>> {
    let mut fields = Vec::with_capacity(count);
    let mut rest = record;
    while fields.len() + 1 < count {
        let space = rest.iter().position(|byte| *byte == b' ')?;
        let head = rest.get(..space)?;
        let tail = rest.get(space + 1..)?;
        fields.push(head);
        rest = tail;
    }
    fields.push(rest);
    Some(fields)
}

fn file_from_fields(record: &[u8], fields: &[&[u8]]) -> anyhow::Result<ChangedFile> {
    let xy = fields
        .get(1)
        .copied()
        .ok_or_else(|| malformed(record, "record has no XY field"))?;
    if xy.len() != 2 {
        return Err(malformed(record, "XY field must be exactly two bytes"));
    }
    let path = fields
        .last()
        .copied()
        .ok_or_else(|| malformed(record, "record has no path"))?;
    let path = decode_path(path)?;
    if path.is_empty() {
        return Err(malformed(record, "record path is empty"));
    }
    // The XY field is ASCII by construction; a non-ASCII byte here means the
    // fixed fields are misaligned, which is exactly the ambiguity a mutation
    // precondition must refuse.
    let xy = std::str::from_utf8(xy).map_err(|_| malformed(record, "XY field is not ASCII"))?;
    Ok(file_from_xy(xy, &path))
}

/// Decode a pathname exactly, or fail explicitly.
///
/// The wire carries `String`; bytes that are not UTF-8 have no reversible
/// representation, and U+FFFD would name a different file. Refusing is the
/// only safe answer for a capability that writes.
fn decode_path(bytes: &[u8]) -> anyhow::Result<String> {
    std::str::from_utf8(bytes)
        .map(std::string::ToString::to_string)
        .map_err(|_| {
            anyhow::anyhow!(
                "git status contains a path that is not valid UTF-8; this capability cannot \
                 represent it safely"
            )
        })
}

fn malformed(record: &[u8], reason: &str) -> anyhow::Error {
    let shown = String::from_utf8_lossy(record.get(..record.len().min(80)).unwrap_or(record));
    anyhow::anyhow!("malformed git status record ({reason}): {shown:?}")
}

fn file_from_xy(xy: &str, path: &str) -> ChangedFile {
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');

    // In the index/worktree columns, `.` means unmodified. `?` appears only in
    // the untracked records, which do not come through here.
    let staged = x != '.' && x != '?';
    let unstaged = y != '.' && y != '?';

    let kind = if x != '.' && x != '?' {
        ChangeKind::from_code(x)
    } else {
        ChangeKind::from_code(y)
    };

    ChangedFile {
        path: path.to_string(),
        original_path: None,
        kind,
        staged,
        unstaged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NUL-joined, matching what `--porcelain=v2 --branch -z` actually emits.
    fn stream(parts: &[&str]) -> Vec<u8> {
        let mut s = parts.join("\0");
        s.push('\0');
        s.into_bytes()
    }

    #[test]
    fn reads_branch_upstream_and_tracking() {
        let out = parse(&stream(&[
            "# branch.oid 8c02b755c8fe7774411321833c56043e40e062ff",
            "# branch.head feature/x",
            "# branch.upstream origin/main",
            "# branch.ab +2 -3",
        ]))
        .unwrap();

        assert_eq!(out.branch.as_deref(), Some("feature/x"));
        assert_eq!(out.upstream.as_deref(), Some("origin/main"));
        assert_eq!(out.ahead, 2);
        assert_eq!(out.behind, 3);
        assert!(!out.detached);
        assert!(out.is_clean());
    }

    #[test]
    fn detached_head_has_no_branch_name() {
        let out = parse(&stream(&["# branch.head (detached)"])).unwrap();
        assert!(out.detached);
        assert_eq!(out.branch, None);
    }

    #[test]
    fn groups_modified_and_untracked_separately() {
        let out = parse(&stream(&[
            "# branch.head main",
            "1 M. N... 100644 100644 100644 aaa bbb src/tracked.rs",
            "? src/new-file.rs",
            "? notes.md",
        ]))
        .unwrap();

        assert_eq!(out.modified.len(), 1);
        assert_eq!(out.modified[0].path, "src/tracked.rs");
        assert_eq!(out.modified[0].kind, ChangeKind::Modified);
        assert!(out.modified[0].staged);
        assert!(!out.modified[0].unstaged);

        assert_eq!(out.untracked, vec!["src/new-file.rs", "notes.md"]);
        assert_eq!(out.changed_count(), 3);
        assert!(!out.is_clean());
    }

    #[test]
    fn worktree_only_change_is_unstaged() {
        let out = parse(&stream(&[
            "# branch.head main",
            "1 .M N... 100644 100644 100644 aaa bbb src/a.rs",
        ]))
        .unwrap();
        assert!(!out.modified[0].staged);
        assert!(out.modified[0].unstaged);
    }

    #[test]
    fn rename_consumes_the_following_original_path_field() {
        // The `2` record's original path is a separate NUL-terminated field;
        // failing to consume it would read it as a bogus next record.
        let out = parse(&stream(&[
            "# branch.head main",
            "2 R. N... 100644 100644 100644 aaa bbb R100 src/new-name.rs",
            "src/old-name.rs",
            "? after.rs",
        ]))
        .unwrap();

        assert_eq!(out.modified.len(), 1);
        assert_eq!(out.modified[0].path, "src/new-name.rs");
        assert_eq!(
            out.modified[0].original_path.as_deref(),
            Some("src/old-name.rs")
        );
        assert_eq!(out.modified[0].kind, ChangeKind::Renamed);
        // The original path must NOT have been read as another entry.
        assert_eq!(out.untracked, vec!["after.rs"]);
    }

    #[test]
    fn unmerged_paths_are_surfaced_not_folded_into_modified() {
        let out = parse(&stream(&[
            "# branch.head main",
            "u UU N... 100644 100644 100644 100644 aaa bbb ccc src/conflict.rs",
        ]))
        .unwrap();

        assert_eq!(out.unmerged, vec!["src/conflict.rs"]);
        assert!(
            out.modified.is_empty(),
            "a conflicted path must not also be a modified row"
        );
        assert_eq!(out.changed_count(), 1, "one path is one change");
        assert!(!out.is_clean(), "a conflicted tree is not clean");
    }

    #[test]
    fn a_path_containing_a_newline_stays_one_entry() {
        // The reason -z exists. A newline-splitting parser reads this as two.
        let out = parse(&stream(&["# branch.head main", "? odd\nname.rs"])).unwrap();
        assert_eq!(out.untracked, vec!["odd\nname.rs"]);
    }

    #[test]
    fn unknown_record_types_are_skipped_not_fatal() {
        let out = parse(&stream(&[
            "# branch.head main",
            "X something this-version-does-not-know",
            "? real.rs",
        ]))
        .unwrap();
        assert_eq!(out.untracked, vec!["real.rs"]);
    }

    #[test]
    fn empty_output_is_a_clean_repo_with_no_branch() {
        let out = parse(b"").unwrap();
        assert!(out.is_clean());
        assert_eq!(out.branch, None);
        assert_eq!(out.ahead, 0);
    }

    #[test]
    fn a_renamed_file_serialises_in_the_spelling_the_client_reads() {
        // Nession-owned transport fields are snake_case (#3371). This test
        // pins the wire spelling: the previous camelCase spelling must not
        // survive anywhere on the boundary.
        let file = ChangedFile {
            path: "src/new.rs".to_string(),
            original_path: Some("src/old.rs".to_string()),
            kind: ChangeKind::Renamed,
            staged: true,
            unstaged: false,
        };

        let json = serde_json::to_value(&file).unwrap();
        assert_eq!(json["original_path"], "src/old.rs");
        assert!(
            json.get("originalPath").is_none(),
            "the retired camelCase key must not be on the wire at all, got: {json}"
        );
    }

    #[test]
    fn an_absent_original_path_is_omitted_rather_than_null() {
        // `skip_serializing_if` and the naming rule have to agree; a `null`
        // here would read as "renamed from nothing".
        let file = ChangedFile {
            path: "src/a.rs".to_string(),
            original_path: None,
            kind: ChangeKind::Modified,
            staged: false,
            unstaged: true,
        };

        let json = serde_json::to_value(&file).unwrap();
        assert!(json.get("original_path").is_none());
    }

    // ── pathname fidelity (#4458 SC-01) ──────────────────────────────────
    //
    // Porcelain v2's fixed fields and the pathname share one space delimiter.
    // A parser that splits one token too many reports the tail of a pathname
    // with spaces as if it were the file, and a mutation built from that row
    // targets the wrong place. These cases pin the exact remainder rule for
    // all three record shapes, on the same NUL framing real git emits.

    fn raw_stream(parts: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in parts {
            out.extend_from_slice(part);
            out.push(0);
        }
        out
    }

    #[test]
    fn an_ordinary_path_with_spaces_is_kept_whole() {
        let out = parse(&stream(&[
            "# branch.head main",
            "1 .M N... 100644 100644 100644 aaa bbb a file with spaces.txt",
        ]))
        .unwrap();

        assert_eq!(out.modified[0].path, "a file with spaces.txt");
        assert!(out.modified[0].unstaged);
    }

    #[test]
    fn a_rename_keeps_the_new_path_with_spaces_and_its_original_whole() {
        // The `2` record has one more fixed field than `1`; splitting it with
        // the ordinary count would leave the pathname's head inside the score
        // field. The original path is a separate NUL field and may contain
        // spaces too.
        let out = parse(&stream(&[
            "# branch.head main",
            "2 R. N... 100644 100644 100644 aaa bbb R100 new name with spaces.txt",
            "old name with spaces.txt",
            "? after.txt",
        ]))
        .unwrap();

        assert_eq!(out.modified[0].path, "new name with spaces.txt");
        assert_eq!(
            out.modified[0].original_path.as_deref(),
            Some("old name with spaces.txt")
        );
        assert_eq!(out.modified[0].kind, ChangeKind::Renamed);
        assert_eq!(out.untracked, vec!["after.txt"]);
    }

    #[test]
    fn an_unmerged_path_with_spaces_is_kept_whole() {
        let out = parse(&stream(&[
            "# branch.head main",
            "u UU N... 100644 100644 100644 100644 aaa bbb ccc a conflict name.txt",
        ]))
        .unwrap();

        assert_eq!(out.unmerged, vec!["a conflict name.txt"]);
    }

    #[test]
    fn leading_dashes_unicode_and_pathspec_metacharacters_round_trip() {
        let names = [
            "-leading-dash.txt",
            "文档/笔记.md",
            "star*name?.txt",
            "bracket[0].txt",
            "colon:back\\slash.txt",
        ];
        for name in names {
            let record = format!("? {name}");
            let out = parse(&stream(&["# branch.head main", &record])).unwrap();
            assert_eq!(out.untracked, vec![name.to_string()], "for {name:?}");
        }
    }

    #[test]
    fn a_leading_space_in_a_pathname_survives() {
        // The delimiter after the last fixed field is a single space; a
        // pathname may itself start with one, and the remainder rule keeps it.
        let out = parse(&stream(&[
            "# branch.head main",
            "1 .M N... 100644 100644 100644 aaa bbb  leading-space.txt",
        ]))
        .unwrap();
        assert_eq!(out.modified[0].path, " leading-space.txt");
        assert_eq!(
            out.untracked,
            Vec::<String>::new(),
            "nothing may be misread as another record"
        );
    }

    #[test]
    fn a_newline_in_a_pathname_stays_one_entry() {
        let out = parse(&stream(&[
            "# branch.head main",
            "1 .M N... 100644 100644 100644 aaa bbb odd\nname.txt",
        ]))
        .unwrap();
        assert_eq!(out.modified[0].path, "odd\nname.txt");
    }

    #[test]
    fn a_non_utf8_path_is_an_explicit_failure_not_a_lossy_alias() {
        // U+FFFD would name a different file. The read fails before any
        // snapshot token can authorize a write against it.
        let invalid = [0xff, 0xfe, b'.', b't', b'x', b't'];
        let mut record = b"1 .M N... 100644 100644 100644 aaa bbb ".to_vec();
        record.extend_from_slice(&invalid);
        let error = parse(&raw_stream(&[b"# branch.head main", &record])).unwrap_err();
        assert!(
            error.to_string().contains("not valid UTF-8"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_malformed_known_record_is_refused_rather_than_half_read() {
        // Eight fields cannot be an ordinary record; silently dropping it
        // would hide a path from the listing and from the reviewed state.
        let error = parse(&stream(&[
            "# branch.head main",
            "1 .M N... 100644 100644 100644 aaa",
        ]))
        .unwrap_err();
        assert!(
            error.to_string().contains("ordinary record"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_rename_without_its_nul_original_path_is_refused() {
        let error = parse(&stream(&[
            "# branch.head main",
            "2 R. N... 100644 100644 100644 aaa bbb R100 new.txt",
        ]))
        .unwrap_err();
        assert!(
            error.to_string().contains("original-path"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_stream_cut_inside_a_record_is_a_partial_listing_not_an_error() {
        // The retained prefix ends mid-record; the artifact is dropped and the
        // caller's truncated flag keeps it from authorizing a write.
        let mut bytes =
            b"# branch.head main\x001 .M N... 100644 100644 100644 aaa bbb half".to_vec();
        bytes.truncate(bytes.len() - 3);
        let out = parse_with_truncation(&bytes, true).unwrap();
        assert!(out.is_clean());
    }

    #[test]
    fn a_rename_cut_before_its_original_path_is_skipped_when_truncated() {
        // The `2` record itself is complete, but the NUL source field was in
        // the dropped tail. That is a truncation artifact, not malformed data.
        let mut bytes =
            b"# branch.head main\x002 R. N... 100644 100644 100644 aaa bbb R100 new.txt\0old"
                .to_vec();
        bytes.truncate(bytes.len() - 2);
        let out = parse_with_truncation(&bytes, true).unwrap();
        assert!(out.modified.is_empty());
        // The same shape in a *complete* stream is malformed and refused.
        assert!(parse(
            b"# branch.head main\x002 R. N... 100644 100644 100644 aaa bbb R100 new.txt"
        )
        .is_err());
    }

    #[test]
    fn an_empty_stream_is_a_clean_repository() {
        // No records at all is a valid (empty) answer, distinct from a record
        // whose fields are missing.
        let out = parse(b"").unwrap();
        assert!(out.is_clean());
        // And one trailing NUL is the same empty answer.
        assert!(parse(b"\0").unwrap().is_clean());
    }
}
