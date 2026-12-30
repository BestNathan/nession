import type { TerminalLinkMatcher } from '@/platform/terminal-runtime/emulator';
import {
  extractPathCandidatesFromText,
  normalizeTerminalFilePath,
} from './reference/parser';
import type { PathCandidateHints } from './reference/types';

export { normalizeTerminalFilePath };

export interface TerminalFileReference {
  /** The path exactly as printed, before normalization (`./`, `../`, `/`). */
  rawPath: string;
  /** `.`/`..` segments normalized; a leading `/` stays absolute. */
  path: string;
  /** 1-based line, when the reference carried one. */
  line?: number;
  /** 1-based column, when the reference carried one. */
  column?: number;
}

/**
 * Strip only the leading `./` spelling. Kept for callers that want the
 * workspace-relative form; absolute paths are not reinterpreted here.
 */
export function normalizeWorkspaceFilePath(raw: string): string {
  let path = raw.trim();
  while (path.startsWith('./')) {
    path = path.slice(2);
  }
  return normalizeTerminalFilePath(path);
}

export interface WorkspaceFileLinkMatch extends TerminalFileReference {
  /** The precise text the link should underline, e.g. `src/foo.rs:42:9`. */
  text: string;
  /** UTF-16 offsets into the logical line handed to the matcher. */
  startIndex: number;
  endIndex: number;
}

/**
 * Every terminal file reference in one logical line, delegated to the single
 * canonical parser engine under `reference/parser/` (#5793 SC-06).
 */
export function findWorkspaceFileLinks(text: string): WorkspaceFileLinkMatch[] {
  const candidates = extractPathCandidatesFromText(text);
  const links: WorkspaceFileLinkMatch[] = [];
  for (const candidate of candidates) {
    const hints = candidate.hints as PathCandidateHints;
    links.push({
      text: candidate.raw,
      rawPath: hints.rawPath,
      path: hints.normalizedPath,
      line: hints.line,
      column: hints.column,
      startIndex: candidate.span.start,
      endIndex: candidate.span.end,
    });
  }
  return links;
}

export function parseWorkspaceFileLink(text: string): TerminalFileReference | null {
  const match = findWorkspaceFileLinks(text)[0];
  return match
    ? { rawPath: match.rawPath, path: match.path, line: match.line, column: match.column }
    : null;
}

/**
 * Product link recognition, expressed as an emulator matcher (#2581 SC-05).
 *
 * Recognition and the navigation action are the Product's; the engine owns
 * buffer-line reading, wrap joining and the UTF-16-offset → cell mapping, so
 * wide and combining characters and wrapped paths underline the right cells
 * without this module knowing a terminal exists.
 */
export function workspaceFileLinkMatcher(
  onOpen: (path: string, line?: number, column?: number) => void,
): TerminalLinkMatcher {
  return (line) => findWorkspaceFileLinks(line.text).map((link) => ({
    startIndex: link.startIndex,
    endIndex: link.endIndex,
    activate: () => onOpen(link.path, link.line, link.column),
  }));
}
