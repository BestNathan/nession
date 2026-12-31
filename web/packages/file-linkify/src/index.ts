export type {
  DirectoryPreviewEntry,
  EntryKind,
  FileLinkLocation,
  FileLinkMatch,
  FileLinkRule,
  FileLinkRuleContext,
  FileSystemEntry,
  FileSystemProbe,
  MatchConfidence,
  MatchSourceKind,
  PathKind,
  ResolutionSource,
  ResolvedFileTarget,
  ResolveFileLinkRequest,
  ResolveFileLinkResult,
} from './types';

export {
  BARE_DOMAIN_TLDS,
  DEFAULT_EXTENSIONS,
  displayWidthOf,
  GIT_BRANCH_PREFIXES,
  HTTP_ROUTE_PREFIXES,
  isAsciiWhitespace,
  isBoxBorderChar,
  isBoxDrawingCode,
  isCjkOrFullwidthCode,
  isCjkPunctuationCode,
  isLeftBoundaryChar,
  isRightBoundaryChar,
  isSuffixRightBoundary,
  isWhitespaceCode,
  KNOWN_DOTFILES,
  MAX_PATH_CHARS,
  MAX_QUOTED_PATH_CHARS,
  MAX_SCAN_CHARS,
  PROSE_SLASH_PAIRS,
  RUNTIME_OBJECT_PAIRS,
  RUNTIME_OBJECT_ROOTS,
  WELL_KNOWN_BARE_FILES,
} from './constants';

export {
  basenamePosix,
  canonicalAliasEquals,
  canonicalizeAliasPaths,
  isInsideOrEqualPosix,
  joinPosixPath,
  normalizePosixPath,
  normalizeWindowsPath,
  parentPosixDir,
} from './pathNormalize';

export { parseLocationSuffix, type ParsedLocationSuffix } from './suffixParser';
export { decodeFileUri, type DecodedFileUri } from './fileUri';
export {
  createFileLinkifier,
  defaultFileLinkifier,
  FileLinkifier,
  matchFileLinks,
} from './scanner';
export { resolveFileLink } from './resolver';
