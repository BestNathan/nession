# @nession/file-linkify

Standalone, zero-dependency TypeScript package for terminal file and directory path recognition, suffix parsing, display-column width calculation, and coordinate-unified filesystem resolution (#5828).

## Boundaries

- Zero runtime dependencies.
- Zero imports from `react`, `react-dom`, DOM globals, `@xterm/*`, or `web/src/**`.
- Modeled after `linkify-it` with pluggable `registerRule()` / `addExtension()` APIs.

## Stages

1. **Lexer & structured grammar extractors** (`src/scanner.ts`, `src/fileUri.ts`, `src/suffixParser.ts`): `file://` URIs, Python/Rust/TS/MSBuild/bracket/hash traces, quoted paths, flag/key-attached paths, POSIX/Windows/home/relative/git-diff/CJK-adjacent paths, trailing-slash directory hints, and bounded unquoted space fallbacks.
2. **Classifier & normalizer** (`src/pathNormalize.ts`, `src/types.ts`): classifies `pathKind`, `isDirectoryHint`, `normalizedPath`, and `location`.
3. **Rule-driven lexical filtering** (`src/constants.ts`, `src/scanner.ts`): rejects pure noise (dates, fractions, semver, IPv4, MIME, runtime objects, bare TLDs) and flags HTTP route/branch-like tokens as verification-gated.
4. **Coordinate-unified resolver** (`src/resolver.ts`): unifies Agent root-relative CWD with absolute `workspaceRoot`, `worktreeRoot`/`.git`, `homeDir`, macOS `/tmp`↔`/private/tmp` & `/var`↔`/private/var` canonical aliases, `git diff` `a/`/`b/` stripping, bounded package/crate prefix fallback, and first-class `entryKind: 'file' | 'directory'` classification.
