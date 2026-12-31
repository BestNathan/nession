export type PathKind =
  | 'absolute_posix'
  | 'absolute_win'
  | 'home_relative'
  | 'dot_relative'
  | 'bare_relative'
  | 'git_diff'
  | 'bare_filename';

export type EntryKind = 'file' | 'directory';

export type MatchConfidence = 'explicit' | 'high' | 'ambiguous';

export type MatchSourceKind = 'path' | 'file-uri' | 'osc8-file';

export interface FileLinkLocation {
  readonly line?: number;
  readonly column?: number;
  readonly endLine?: number;
  readonly endColumn?: number;
}

export interface FileLinkMatch {
  readonly raw: string;
  readonly rawPath: string;
  readonly normalizedPath: string;
  readonly start: number;
  readonly end: number;
  readonly pathKind: PathKind;
  readonly isAbsolute: boolean;
  readonly isHomePath: boolean;
  readonly isDirectoryHint: boolean;
  readonly confidence: MatchConfidence;
  readonly sourceKind: MatchSourceKind;
  readonly diffPrefix?: 'a' | 'b';
  readonly verificationGated: boolean;
  readonly location?: FileLinkLocation;
}

export interface FileLinkRuleContext {
  readonly extensions: ReadonlySet<string>;
  readonly maxScanChars: number;
}

export interface FileLinkRule {
  readonly name: string;
  readonly priority?: number;
  readonly extract: (text: string, ctx: FileLinkRuleContext) => readonly FileLinkMatch[];
}

export interface FileSystemEntry {
  readonly name: string;
  readonly path: string;
  readonly full_path: string;
  readonly is_dir: boolean;
  readonly size: number;
}

export interface FileSystemProbe {
  listDir(path: string): Promise<{ entries: readonly FileSystemEntry[] }>;
  getCwd(sessionId: string): Promise<{ path: string }>;
  readonly fsRoot?: string;
  readonly homeDir?: string;
  readonly workspaceRoot?: string;
  readonly worktreeRoot?: string;
}

export interface DirectoryPreviewEntry {
  readonly name: string;
  readonly isDir: boolean;
}

export type ResolutionSource =
  | 'absolute'
  | 'home'
  | 'cwd'
  | 'git-diff'
  | 'worktree'
  | 'workspace'
  | 'package';

export interface ResolvedFileTarget {
  readonly entryKind: EntryKind;
  readonly path: string;
  readonly fullPath: string;
  readonly name: string;
  readonly size: number;
  readonly line?: number;
  readonly column?: number;
  readonly childCount?: number;
  readonly previewEntries?: readonly DirectoryPreviewEntry[];
  readonly resolutionSource: ResolutionSource;
}

export interface ResolveFileLinkRequest {
  readonly path: string;
  readonly sessionId?: string;
  readonly line?: number;
  readonly column?: number;
  readonly resolved?: boolean;
  readonly isHomePath?: boolean;
  readonly isDirectoryHint?: boolean;
  readonly diffPrefix?: 'a' | 'b';
  readonly workspaceRoot?: string;
  readonly worktreeRoot?: string;
  readonly homeDir?: string;
  readonly fsRoot?: string;
  readonly allowDirectory?: boolean;
}

export type ResolveFileLinkResult =
  | { readonly ok: true; readonly target: ResolvedFileTarget }
  | { readonly ok: false; readonly reason: string; readonly retryable?: boolean };
