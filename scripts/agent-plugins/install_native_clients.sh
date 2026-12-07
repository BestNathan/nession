#!/usr/bin/env bash
set -euo pipefail

prefix="${1:?native client installation prefix required}"
mkdir -p "$prefix/agy"
npm install --prefix "$prefix" --global @anthropic-ai/claude-code@latest @openai/codex@latest
curl -fsSL https://antigravity.google/cli/install.sh -o "$prefix/install-agy.sh"
HOME="$prefix/agy" bash "$prefix/install-agy.sh"
ln -s ../agy/.local/bin/agy "$prefix/bin/agy"
test -x "$prefix/bin/agy"
