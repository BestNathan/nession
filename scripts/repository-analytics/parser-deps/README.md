# Native parser dependencies

This isolated package is consumed only by the read-only analytics collector. Run `npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps` and then `node --test scripts/repository-analytics/native-parser-check.mjs`. Installation must not run third-party lifecycle scripts in a credentialed publisher. Native grammar loading fails closed if the prebuilt binary is unavailable.

Direct package metadata was obtained from upstream version tags (tree-sitter/node-tree-sitter@v0.21.1, tree-sitter/tree-sitter-rust@v0.21.0, tree-sitter/tree-sitter-typescript@v0.21.2, tree-sitter/tree-sitter-javascript@v0.21.4). Integrity values and resolved transitive versions were cross-referenced from public pnpm lock blob 8806874fac8346ea00c9004bc5bd19d5d53d2b5c in zilliztech/claude-context. The npm v3 lock is reconstructed from these records and must be verified by an actual npm ci/native fixture run; it is not a locally generated/verified lock.

Bash 0.23.3 uses the registry integrity cross-checked in public npm lock blob 0f7edb8d1c329da046fd1a3892b62d26533883c6 (fffguo/utools-curl) and the upstream tree-sitter-bash v0.23.3 manifest.
