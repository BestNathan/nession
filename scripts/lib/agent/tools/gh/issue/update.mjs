import { execFileSync } from 'node:child_process';
import { auditIssue, KIND_LABELS, AREA_LABELS } from '../../../../../issue-contract.mjs';
import { parseIssueE2E } from '../../../../../issue-e2e-contract.mjs';
import { extractSection, parseSuccessCriteria, parseAcceptanceReport } from '../../../../../requirement-acceptance.mjs';
import { semanticIssueBody } from '../../../../../issue-audit-admission.mjs';
import { fetchGitHubIssue } from './read.mjs';

const CONTRACT_LABELS = new Set([...KIND_LABELS, ...AREA_LABELS]);
const DEFAULT_MAX_WRITE_ATTEMPTS = 3;

// Typed errors identify rejected, non-mutating Audit proposals. Error text
// alone must not grant a retry to an unrelated GitHub/tooling failure.
function rejectedAuditProposal(code, message) {
  const error = new Error(message);
  error.code = code;
  return error;
}

// One contract for proposal completion and the final trusted mutation tool.
// Diagnostics expose only violation classes, never raw model output or labels.
export function validateContractLabels(labels) {
  if (!Array.isArray(labels)) {
    throw rejectedAuditProposal('ISSUE_AUDIT_LABEL_CONTRACT',
      'Issue labels must be distinct canonical kind/area labels (not_array)');
  }
  const violations = [];
  if (labels.some((label) => typeof label !== 'string')) violations.push('non_string');
  if (new Set(labels).size !== labels.length) violations.push('duplicate');
  if (labels.some((label) => typeof label === 'string' && !CONTRACT_LABELS.has(label))) {
    violations.push('noncanonical');
  }
  if (labels.filter((label) => KIND_LABELS.has(label)).length !== 1) violations.push('kind_count');
  if (!labels.some((label) => AREA_LABELS.has(label))) violations.push('missing_area');
  if (violations.length) {
    throw rejectedAuditProposal('ISSUE_AUDIT_LABEL_CONTRACT',
      'Issue labels must be distinct canonical kind/area labels (' + violations.join(', ') + ')');
  }
}

export function issueLabelNames(issue) {
  return (issue.labels ?? []).map((item) => typeof item === 'string' ? item : item?.name).filter(Boolean);
}

// A model may propose only the structural fields it needs to change, while
// the Issue mutation tool deliberately accepts a COMPLETE and validated
// snapshot. Fill omitted fields from the freshly-read fixed target here,
// never from prompt text or guessed model defaults. Noncontract labels remain
// owned/preserved by candidateIssue at the downstream tool boundary.
export function completeIssueUpdateProposal(current, proposal) {
  const labels = proposal.labels ?? issueLabelNames(current).filter(name => CONTRACT_LABELS.has(name));
  // Reject invalid explicit proposals rather than quietly stripping unsupported
  // labels or inventing labels for an Issue that has none.
  validateContractLabels(labels);
  return {
    title: proposal.title ?? current.title,
    body: proposal.body ?? current.body,
    labels,
  };
}

// #3843: When an Issue declares zero E2E tests but omits the required empty
// Report, preserve the exact source-owned declarations outside model-authored
// semantic Markdown. All other malformed E2E shapes retain the normal guarded
// proposal path; this narrow adapter never invents selections or evidence.
export function isNoneOnlyMissingE2EReport(body) {
  const source = parseIssueE2E(body);
  return source?.selectedIds?.length === 0 &&
    source.newNone !== null && source.regressionNone !== null &&
    source.rows?.size === 0 &&
    source.errors?.length === 1 &&
    source.errors[0] === 'missing ## E2E Report';
}

export function completeNoneOnlyE2EBody(currentBody, semanticBody) {
  if (!isNoneOnlyMissingE2EReport(currentBody)) {
    throw rejectedAuditProposal('ISSUE_AUDIT_PROPOSAL_REJECTED',
      'body_without_e2e is only permitted for a none-only E2E source missing its Report');
  }
  if (typeof semanticBody !== 'string' || !semanticBody.trim()) {
    throw rejectedAuditProposal('ISSUE_AUDIT_FIELD_CONTRACT',
      'body_without_e2e must contain nonempty non-E2E Issue content');
  }
  // Reject, rather than silently discard, any attempted model-authored E2E
  // blocks. This ensures a changed explanation or fabricated row never gets
  // laundered into an apparently safe repair.
  if (/^\s*##\s+E2E\s+(Verification|Report)\s*$/im.test(semanticBody)) {
    throw rejectedAuditProposal('ISSUE_AUDIT_E2E_PROTECTED',
      'body_without_e2e must not include protected E2E sections');
  }
  const lines = String(currentBody).replace(/\r\n?/g, '\n').split('\n');
  let start = -1;
  let end = lines.length;
  let fence = null;
  for (let i = 0; i < lines.length; i++) {
    const delimiter = lines[i].match(/^\s*(`{3,}|~{3,})/);
    if (delimiter) {
      const token = delimiter[1];
      if (!fence) fence = {char: token[0], length: token.length};
      else if (fence.char === token[0] && token.length >= fence.length) fence = null;
      continue;
    }
    if (fence) continue;
    if (lines[i].trim() === '## E2E Verification') {
      if (start !== -1) {
        throw rejectedAuditProposal('ISSUE_AUDIT_E2E_PROTECTED',
          'Duplicate source E2E Verification blocks cannot be repaired by Issue Audit');
      }
      start = i;
    } else if (start >= 0 && /^##\s/.test(lines[i])) {
      end = i;
      break;
    }
  }
  if (start < 0) {
    throw rejectedAuditProposal('ISSUE_AUDIT_E2E_PROTECTED',
      'Source E2E Verification heading is not safely extractable');
  }
  const sourceDeclaration = lines.slice(start, end).join('\n').trim();
  const completed = semanticBody.trimEnd() + '\n\n' + sourceDeclaration +
    '\n\n## E2E Report\n| ID | Type | Result | Evidence |\n|---|---|---|---|';
  // The canonical protected-field owner still decides, including digest and
  // originally declared none justifications.
  enforceE2EReadOnly(currentBody, completed);
  return completed;
}

export function candidateIssue(issue, title, body, contractLabels) {
  const preserved = issueLabelNames(issue).filter((name) => !CONTRACT_LABELS.has(name));
  const labels = [...new Set([...preserved, ...contractLabels])];
  return { ...issue, title: title.trim(), body, labels: labels.map((name) => ({ name })) };
}

export function enforceE2EReadOnly(currentBody, candidateBody) {
  const before = parseIssueE2E(currentBody);
  const after = parseIssueE2E(candidateBody);
  if (!before && !after) return;

  const denied = () => {
    // A "none" declaration is not an actual selected test ID. Give the
    // correction model a fixed, bounded diagnosis without exposing raw Issue
    // or model-authored text; the same guard still rejects the whole proposal.
    const hasNonePlaceholder=before?.selectedIds?.length===0 &&
      before.newNone!==null && before.regressionNone!==null &&
      after?.rows?.has('none');
    const detail=hasNonePlaceholder
      ? ' (E2E Report none placeholders are not selected IDs; remove those data rows and retain the header and both - none: justifications)'
      : '';
    throw rejectedAuditProposal('ISSUE_AUDIT_E2E_PROTECTED',
      'Unauthorized E2E Verification / Report mutation by Issue Agent; submit an E2E proposal for trusted review'+detail);
  };
  // A structurally invalid source is an audit input, not proof of an
  // unauthorized write. The candidate, however, MUST be fully valid.
  // Do not let the Agent delete an invalid declaration to evade validation
  // or add an entirely new E2E plan to a legacy Issue that had none.
  if (!before || !after || after.errors.length) denied();

  if (before.errors.length === 0) {
    // Once the declaration is valid, all E2E selection and result changes
    // belong to the trusted proposal / evidence projector, not Issue Audit.
    if (before.digest !== after.digest ||
        JSON.stringify([...before.rows]) !== JSON.stringify([...after.rows])) denied();
    return;
  }

  // Allow repair of malformed declarations / Pending placeholders, but never
  // silently drop already parseable obligations or rewrite completed evidence.
  // Ill-formed IDs can be canonicalized (e.g. foo.spec.ts -> foo), whereas
  // valid existing IDs cannot be replaced to alter test scope.
  for (const id of before.newIds) if (!after.newIds.includes(id)) denied();
  for (const id of before.regressionIds) if (!after.regressionIds.includes(id)) denied();
  if (before.newNone !== null && before.newNone !== after.newNone) denied();
  if (before.regressionNone !== null && before.regressionNone !== after.regressionNone) denied();

  // Neither downgrade/delete an existing completed row nor mint a new
  // Pass/Fail/Error receipt. Canonical Pending evidence may become "-".
  for (const [id, row] of before.rows) {
    if (row.result !== 'Pending' &&
        JSON.stringify(row) !== JSON.stringify(after.rows.get(id))) denied();
  }
  for (const [id, row] of after.rows) {
    if (row.result !== 'Pending' &&
        JSON.stringify(row) !== JSON.stringify(before.rows.get(id))) denied();
  }
}

export function enforceAcceptanceReadOnly(currentBody, candidateBody) {
  const beforeScSection = extractSection(currentBody, 'Success Criteria');
  const afterScSection = extractSection(candidateBody, 'Success Criteria');
  const beforeReportSection = extractSection(currentBody, 'Acceptance Report');
  const afterReportSection = extractSection(candidateBody, 'Acceptance Report');

  const beforeSC = beforeScSection == null ? null : parseSuccessCriteria(beforeScSection);
  const afterSC = afterScSection == null ? null : parseSuccessCriteria(afterScSection);
  const beforeReport = beforeReportSection == null ? null : parseAcceptanceReport(beforeReportSection);
  const afterReport = afterReportSection == null ? null : parseAcceptanceReport(afterReportSection);

  const denied = (detail = '') => {
    throw rejectedAuditProposal('ISSUE_AUDIT_ACCEPTANCE_PROTECTED',
      'Unauthorized Acceptance Report / Success Criteria mutation by Issue Agent; trusted Acceptance projector owns SC checkboxes and verdicts' +
      (detail ? ' (' + detail + ')' : ''));
  };

  // Checked SC boxes are owned by trusted Acceptance; Audit may neither
  // uncheck/delete a checked SC nor check an unchecked or newly added SC.
  for (const [id, criterion] of beforeSC?.criteria ?? []) {
    const next = afterSC?.criteria?.get(id);
    if (criterion.checked) {
      if (!next || !next.checked) denied('cannot uncheck or remove checked ' + id);
    } else if (next?.checked) {
      denied('cannot check ' + id);
    }
  }
  for (const [id, criterion] of afterSC?.criteria ?? []) {
    if (!beforeSC?.criteria?.has(id) && criterion.checked) {
      denied('cannot add checked ' + id);
    }
  }

  const isPending = (result) => String(result ?? '').trim().toLowerCase() === 'pending';
  const sameRow = (a, b) => Boolean(
    a && b &&
    a.id === b.id &&
    a.stage === b.stage &&
    a.explicitStage === b.explicitStage &&
    a.result === b.result &&
    a.evidence === b.evidence,
  );

  if (beforeReport && beforeReport.errors.length === 0) {
    // Once the Acceptance Report table is valid, all existing rows (verdicts,
    // evidence, stages) are immutable to Issue Audit; any added row must stay Pending.
    if (!afterReport || afterReport.errors.length > 0) {
      denied('cannot break or remove valid Acceptance Report');
    }
    for (const [id, beforeRow] of beforeReport.rows) {
      if (!sameRow(beforeRow, afterReport.rows.get(id))) {
        denied('cannot alter Acceptance Report row ' + id);
      }
    }
    for (const [id, afterRow] of afterReport.rows) {
      if (!beforeReport.rows.has(id) && !isPending(afterRow.result)) {
        denied('cannot mint non-Pending Acceptance Report row ' + id);
      }
    }
    return;
  }

  // Malformed or absent source Acceptance Report: preserve any already-parseable
  // non-Pending row identically and forbid minting new Pass/Fail/N/A verdicts.
  if (beforeReport && beforeReport.rows.size > 0 && !afterReport) {
    denied('cannot remove existing Acceptance Report');
  }
  for (const [id, beforeRow] of beforeReport?.rows ?? []) {
    if (!isPending(beforeRow.result) && !sameRow(beforeRow, afterReport?.rows?.get(id))) {
      denied('cannot alter completed Acceptance Report row ' + id);
    }
  }
  for (const [id, afterRow] of afterReport?.rows ?? []) {
    if (!isPending(afterRow.result) && !sameRow(beforeReport?.rows?.get(id), afterRow)) {
      denied('cannot mint non-Pending Acceptance Report row ' + id);
    }
  }
}

function findMarkdownSectionSpan(lines, headingName, { stopAtAnyHeading = false } = {}) {
  const wanted = headingName.trim().toLowerCase();
  let fence = null;
  let start = -1;
  let level = 0;
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    const boundary = line.match(/^ {0,3}(`{3,}|~{3,})/);
    if (boundary) {
      if (!fence) fence = { char: boundary[1][0], length: boundary[1].length };
      else if (boundary[1][0] === fence.char && boundary[1].length >= fence.length &&
               line.slice(boundary[0].length).trim() === '') fence = null;
      continue;
    }
    if (fence) continue;
    const match = line.match(/^(#{2,6})\s+(.+?)\s*$/);
    if (!match) continue;
    const headingLevel = match[1].length;
    const title = match[2].trim().toLowerCase();
    if (start < 0) {
      if (title === wanted) {
        start = i;
        level = headingLevel;
      }
    } else if (stopAtAnyHeading || headingLevel <= level) {
      return { start, end: i };
    }
  }
  return start < 0 ? null : { start, end: lines.length };
}

function replaceMarkdownSection(body, headingName, replacementLines, options = {}) {
  const lines = String(body ?? '').replace(/\r\n?/g, '\n').split('\n');
  const span = findMarkdownSectionSpan(lines, headingName, options);
  if (!span) return null;
  const before = lines.slice(0, span.start);
  const after = lines.slice(span.end);
  const trimmedReplacement = [...replacementLines];
  while (trimmedReplacement.length && trimmedReplacement[trimmedReplacement.length - 1] === '') {
    trimmedReplacement.pop();
  }
  const suffix = after.length && trimmedReplacement.length ? ['', ...after] : after;
  return [...before, ...trimmedReplacement, ...suffix].join('\n');
}

function rebaseSuccessCriteriaCheckboxes(currentBody, candidateBody) {
  const currentScSection = extractSection(currentBody, 'Success Criteria');
  if (currentScSection == null) return candidateBody;
  const currentSC = parseSuccessCriteria(currentScSection);
  if (currentSC.criteria.size === 0) return candidateBody;

  const lines = String(candidateBody ?? '').replace(/\r\n?/g, '\n').split('\n');
  const span = findMarkdownSectionSpan(lines, 'Success Criteria');
  if (!span) return candidateBody;

  let fence = null;
  for (let i = span.start + 1; i < span.end; i += 1) {
    const line = lines[i];
    const boundary = line.match(/^ {0,3}(`{3,}|~{3,})/);
    if (boundary) {
      if (!fence) fence = { char: boundary[1][0], length: boundary[1].length };
      else if (boundary[1][0] === fence.char && boundary[1].length >= fence.length &&
               line.slice(boundary[0].length).trim() === '') fence = null;
      continue;
    }
    if (fence) continue;
    const match = line.match(/^(\s*-\s+\[)([ xX])(\]\s+(SC-\d{2,})\b.*)$/i);
    if (!match) continue;
    const id = match[4].toUpperCase();
    const authoritative = currentSC.criteria.get(id);
    if (!authoritative) continue;
    const mark = authoritative.checked ? 'x' : ' ';
    lines[i] = match[1] + mark + match[3];
  }
  return lines.join('\n');
}

// Project live trusted sections (SC checkboxes, Acceptance Report, E2E Report)
// onto a candidate body when only trusted projections drifted since base.
export function rebaseProtectedSections(currentBody, candidateBody) {
  let rebased = rebaseSuccessCriteriaCheckboxes(currentBody, candidateBody);
  const currentLines = String(currentBody ?? '').replace(/\r\n?/g, '\n').split('\n');

  const acceptanceSpan = findMarkdownSectionSpan(currentLines, 'Acceptance Report', { stopAtAnyHeading: true });
  if (acceptanceSpan) {
    const replaced = replaceMarkdownSection(
      rebased,
      'Acceptance Report',
      currentLines.slice(acceptanceSpan.start, acceptanceSpan.end),
      { stopAtAnyHeading: true },
    );
    if (replaced == null) {
      throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
        'Cannot rebase live Acceptance Report onto candidate Issue body');
    }
    rebased = replaced;
  }

  const currentE2E = parseIssueE2E(currentBody);
  if (currentE2E && currentE2E.errors.length === 0) {
    const e2eSpan = findMarkdownSectionSpan(currentLines, 'E2E Report', { stopAtAnyHeading: true });
    if (e2eSpan) {
      const replaced = replaceMarkdownSection(
        rebased,
        'E2E Report',
        currentLines.slice(e2eSpan.start, e2eSpan.end),
        { stopAtAnyHeading: true },
      );
      if (replaced == null) {
        throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
          'Cannot rebase live E2E Report onto candidate Issue body');
      }
      rebased = replaced;
    }
  }
  return rebased;
}

// Reconcile a model/tool candidate body against the pre-model base snapshot
// and freshly-fetched live Issue. Rejects model tampering against base,
// rebases pure trusted-projection drift, and fails closed on semantic conflicts.
export function reconcileIssueAuditBody(baseIssue, currentIssue, proposedBody, {
  proposedTitle = null,
  bodyProposed = true,
} = {}) {
  if (!bodyProposed) {
    if (proposedTitle != null && baseIssue?.title != null &&
        currentIssue.title !== baseIssue.title &&
        proposedTitle.trim() !== currentIssue.title.trim()) {
      throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
        'Issue title changed concurrently during Issue Audit; refusing stale overwrite');
    }
    enforceE2EReadOnly(currentIssue.body, proposedBody);
    enforceAcceptanceReadOnly(currentIssue.body, proposedBody);
    return { body: proposedBody, rebased: false, baseDrifted: false };
  }

  const hasBase = typeof baseIssue?.body === 'string';
  if (hasBase) {
    // Reject model-originated tampering against its own base snapshot before
    // considering any rebase, so a tampered proposal can never be laundered.
    enforceE2EReadOnly(baseIssue.body, proposedBody);
    enforceAcceptanceReadOnly(baseIssue.body, proposedBody);
  }

  const titleDrifted = typeof baseIssue?.title === 'string' && currentIssue.title !== baseIssue.title;
  const bodyDrifted = hasBase && currentIssue.body !== baseIssue.body;
  if (!titleDrifted && !bodyDrifted) {
    enforceE2EReadOnly(currentIssue.body, proposedBody);
    enforceAcceptanceReadOnly(currentIssue.body, proposedBody);
    return { body: proposedBody, rebased: false, baseDrifted: false };
  }

  if (titleDrifted || semanticIssueBody(currentIssue.body) !== semanticIssueBody(baseIssue.body)) {
    throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
      'Issue changed semantically during Issue Audit; refusing stale snapshot overwrite');
  }

  // Only trusted projection sections (Acceptance Report, SC checkboxes, E2E Report)
  // drifted since base. Rebase them deterministically onto the candidate body.
  const rebasedBody = rebaseProtectedSections(currentIssue.body, proposedBody);
  enforceE2EReadOnly(currentIssue.body, rebasedBody);
  enforceAcceptanceReadOnly(currentIssue.body, rebasedBody);
  return { body: rebasedBody, rebased: true, baseDrifted: true };
}

export function createIssueUpdateTool(issue, repository = process.env.GITHUB_REPOSITORY, {
  maxAttempts = DEFAULT_MAX_WRITE_ATTEMPTS,
  bodyProposed = true,
  readIssue = null,
  writeIssue = null,
} = {}) {
  if (!Number.isInteger(maxAttempts) || maxAttempts < 1 || maxAttempts > 5) {
    throw new Error('Issue update maxAttempts must be an integer between 1 and 5');
  }
  const fetchCurrent = typeof readIssue === 'function'
    ? () => readIssue(issue.number, repository)
    : () => fetchGitHubIssue(issue.number, repository);
  const persistEdit = typeof writeIssue === 'function'
    ? writeIssue
    : (args, bodyText) => execFileSync('gh', args, { input: bodyText, encoding: 'utf8', env: process.env });

  return {
    description: 'Normalize the fixed target Issue title, body and contract kind/area labels.',
    inputSchema: {
      type: 'object',
      properties: {
        title: { type: 'string', minLength: 1 },
        body: { type: 'string', minLength: 1 },
        labels: { type: 'array', items: { type: 'string' }, minItems: 2, uniqueItems: true },
      },
      required: ['title', 'body', 'labels'],
      additionalProperties: false,
    },
    async execute(input) {
      if (!input || typeof input !== 'object' || Array.isArray(input) ||
          Object.keys(input).some((key) => !['title', 'body', 'labels'].includes(key))) {
        throw new Error('Unauthorized Issue update tool arguments');
      }
      const { title, body, labels } = input;
      if (typeof title !== 'string' || !title.trim() || typeof body !== 'string' || !body.trim()) {
        throw new Error('Issue title and body must be non-empty strings');
      }
      validateContractLabels(labels);
      const normalizedTitle = title.trim();

      // Note on concurrency: GitHub Issues API lacks server-side atomic CAS.
      // Cross-workflow serialization between Agent / Issue Audit and
      // Agent / SC Acceptance is owned by the shared per-Issue concurrency group
      // `issue-body-writer-<N>`. This bounded retry + pre-write re-read + rebase
      // loop additionally protects against out-of-group projection drift and
      // fails closed on semantic conflicts or retry exhaustion.
      for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
        const current = fetchCurrent();
        if (String(current.state).toUpperCase() !== 'OPEN') {
          throw new Error('Target Issue is no longer open');
        }
        const effectiveProposedBody = bodyProposed ? body : current.body;
        const reconciled = reconcileIssueAuditBody(issue, current, effectiveProposedBody, {
          proposedTitle: normalizedTitle,
          bodyProposed,
        });
        const candidate = candidateIssue(current, normalizedTitle, reconciled.body, labels);
        const before = auditIssue(candidate);
        if (!before.ok) {
          throw rejectedAuditProposal('ISSUE_AUDIT_CONTRACT_REJECTED',
            'Issue Contract validation failed before write: ' + before.errors.join('; '));
        }

        // Re-read immediately before issuing the whole-body write. If a concurrent
        // writer mutated the Issue during validation, retry only on pure projection
        // drift (up to maxAttempts); fail closed immediately on semantic drift.
        const latest = fetchCurrent();
        if (String(latest.state).toUpperCase() !== 'OPEN') {
          throw new Error('Target Issue is no longer open');
        }
        if (latest.body !== current.body || latest.title !== current.title) {
          if (latest.title !== current.title ||
              semanticIssueBody(latest.body) !== semanticIssueBody(current.body)) {
            throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
              'Issue changed semantically immediately before write; refusing stale overwrite');
          }
          if (attempt < maxAttempts) continue;
          throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
            'Bounded retry exhausted due to concurrent Issue projection updates before write');
        }

        const currentContract = issueLabelNames(latest).filter((name) => CONTRACT_LABELS.has(name));
        const add = labels.filter((name) => !currentContract.includes(name));
        const remove = currentContract.filter((name) => !labels.includes(name));
        const args = ['issue', 'edit', String(issue.number), '--repo', repository, '--title', normalizedTitle, '--body-file', '-'];
        if (add.length) args.push('--add-label', add.join(','));
        if (remove.length) args.push('--remove-label', remove.join(','));
        persistEdit(args, reconciled.body);

        const after = fetchCurrent();
        const verified = auditIssue(after);
        if (!verified.ok) {
          throw new Error('Issue was written but post-write contract failed: ' + verified.errors.join('; '));
        }
        enforceE2EReadOnly(latest.body, after.body);
        enforceAcceptanceReadOnly(latest.body, after.body);
        return 'updated and revalidated issue #' + issue.number +
          ' (attempts=' + attempt + ', rebased=' + reconciled.rebased + ')';
      }
      throw rejectedAuditProposal('ISSUE_AUDIT_STALE_CONFLICT',
        'Bounded retry exhausted due to concurrent Issue updates');
    },
  };
}