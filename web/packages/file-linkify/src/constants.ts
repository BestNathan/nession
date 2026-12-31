export const MAX_SCAN_CHARS = 16 * 1024;
export const MAX_QUOTED_PATH_CHARS = 512;
export const MAX_PATH_CHARS = 1024;

export function isAsciiWhitespace(code: number): boolean {
  return (
    code === 0x20 ||
    code === 0x09 ||
    code === 0x0a ||
    code === 0x0d ||
    code === 0x0c ||
    code === 0x0b
  );
}

export function isWhitespaceCode(code: number): boolean {
  if (isAsciiWhitespace(code)) {
    return true;
  }
  return code === 0x00a0 || code === 0x3000 || (code >= 0x2000 && code <= 0x200a);
}

export function isBoxDrawingCode(code: number): boolean {
  return code >= 0x2500 && code <= 0x257f;
}

export function isBoxBorderChar(ch: string): boolean {
  return ch === '│' || ch === '┃' || ch === '║' || ch === '▏' || ch === '▕';
}

export function isCjkOrFullwidthCode(code: number): boolean {
  return (
    (code >= 0x2e80 && code <= 0x2fff) ||
    (code >= 0x3000 && code <= 0x303f) ||
    (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0x3400 && code <= 0x4dbf) ||
    (code >= 0x4e00 && code <= 0x9fff) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0xfe30 && code <= 0xfe4f) ||
    (code >= 0xff00 && code <= 0xffef)
  );
}

export function isCjkPunctuationCode(code: number): boolean {
  return (
    (code >= 0x3000 && code <= 0x303f) ||
    (code >= 0xfe30 && code <= 0xfe4f) ||
    (code >= 0xff01 && code <= 0xff0f) ||
    (code >= 0xff1a && code <= 0xff20) ||
    (code >= 0xff3b && code <= 0xff40) ||
    (code >= 0xff5b && code <= 0xff65)
  );
}

function isCombiningCodePoint(cp: number): boolean {
  return (
    (cp >= 0x0300 && cp <= 0x036f) ||
    (cp >= 0x1ab0 && cp <= 0x1aff) ||
    (cp >= 0x1dc0 && cp <= 0x1dff) ||
    (cp >= 0x20d0 && cp <= 0x20ff) ||
    (cp >= 0xfe00 && cp <= 0xfe0f) ||
    (cp >= 0xfe20 && cp <= 0xfe2f) ||
    cp === 0x200d
  );
}

function isWideCodePoint(cp: number): boolean {
  if (cp <= 0x7f) {
    return false;
  }
  return (
    isCjkOrFullwidthCode(cp) ||
    (cp >= 0x1100 && cp <= 0x115f) ||
    (cp >= 0xac00 && cp <= 0xd7a3) ||
    (cp >= 0x20000 && cp <= 0x2fffd) ||
    (cp >= 0x30000 && cp <= 0x3fffd) ||
    (cp >= 0x1f300 && cp <= 0x1faff) ||
    (cp >= 0x2600 && cp <= 0x27bf)
  );
}

/**
 * Compute terminal display column width for a string (East Asian Wide / CJK /
 * fullwidth / emoji = 2 cols, combining marks & ZWJ = 0 cols, ASCII = 1 col).
 */
export function displayWidthOf(text: string): number {
  let width = 0;
  let i = 0;
  while (i < text.length) {
    const cp = text.codePointAt(i);
    if (cp === undefined) {
      break;
    }
    const step = cp > 0xffff ? 2 : 1;
    if (isCombiningCodePoint(cp)) {
      i += step;
      continue;
    }
    width += isWideCodePoint(cp) ? 2 : 1;
    i += step;
  }
  return width;
}

const LEFT_BOUNDARY_ASCII = new Set([
  '(', '[', '{', "'", '"', '`', '<', '=', ':', ',', ';', '|', '*', '~',
]);
const RIGHT_BOUNDARY_ASCII = new Set([
  ')', ']', '}', "'", '"', '`', '>', ',', ';', ':', '?', '!', '|', '*', '~',
]);
const BULLET_CHARS = new Set(['•', '●', '▸', '▪', '→', '►', '‣', '⁃', '❯']);

export function isLeftBoundaryChar(ch: string | undefined): boolean {
  if (ch === undefined || ch === '') {
    return true;
  }
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkOrFullwidthCode(code)) {
    return true;
  }
  return LEFT_BOUNDARY_ASCII.has(ch) || BULLET_CHARS.has(ch);
}

export function isRightBoundaryChar(ch: string | undefined): boolean {
  if (ch === undefined || ch === '') {
    return true;
  }
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkPunctuationCode(code)) {
    return true;
  }
  return RIGHT_BOUNDARY_ASCII.has(ch);
}

export function isSuffixRightBoundary(ch: string | undefined): boolean {
  if (ch === undefined || ch === '') {
    return true;
  }
  const code = ch.charCodeAt(0);
  if (isCjkOrFullwidthCode(code)) {
    return true;
  }
  if (ch === '.') {
    return true;
  }
  return isRightBoundaryChar(ch);
}

export const WELL_KNOWN_BARE_FILES: ReadonlySet<string> = new Set([
  'Makefile',
  'Dockerfile',
  'Containerfile',
  'Justfile',
  'justfile',
  'CLAUDE.md',
  'AGENTS.md',
  'README',
  'README.md',
  'LICENSE',
  'Cargo.toml',
  'Cargo.lock',
  'package.json',
  'tsconfig.json',
  'go.mod',
  'pyproject.toml',
  '.gitignore',
  '.env',
  '.env.local',
  '.env.example',
  '.dockerignore',
  '.editorconfig',
  '.mcp.json',
]);

export const KNOWN_DOTFILES: ReadonlySet<string> = new Set([
  '.gitignore',
  '.gitattributes',
  '.gitmodules',
  '.env',
  '.env.local',
  '.env.example',
  '.env.development',
  '.env.production',
  '.env.test',
  '.dockerignore',
  '.editorconfig',
  '.mcp.json',
  '.eslintrc',
  '.prettierrc',
  '.npmrc',
  '.nvmrc',
  '.node-version',
  '.bashrc',
  '.zshrc',
  '.profile',
  '.clang-format',
  '.rustfmt.toml',
]);

export const BARE_DOMAIN_TLDS: ReadonlySet<string> = new Set([
  'com', 'org', 'net', 'io', 'dev', 'ai', 'app', 'cn', 'edu', 'gov',
  'local', 'localdomain', 'co', 'uk', 'de', 'jp', 'fr', 'ru', 'eu',
  'info', 'biz', 'xyz', 'me', 'tv', 'cloud', 'tech', 'site', 'online',
  'store', 'vip', 'pro', 'cc', 'gg', 'so', 'to', 'nl', 'se', 'no',
]);

export const RUNTIME_OBJECT_ROOTS: ReadonlySet<string> = new Set([
  'console', 'process', 'window', 'document', 'globalthis',
  'this', 'self', 'super', 'err', 'error', 'req', 'res',
  'math', 'object', 'array', 'json', 'promise', 'reflect', 'proxy',
]);

export const RUNTIME_OBJECT_PAIRS: ReadonlySet<string> = new Set([
  'std.io', 'std.fs', 'std.fmt', 'std.env', 'std.mem', 'std.net',
  'os.path', 'os.environ', 'sys.exit', 'sys.argv', 'sys.stdout', 'sys.stderr',
]);

export const PROSE_SLASH_PAIRS: ReadonlySet<string> = new Set([
  'text/plain', 'text/html', 'text/css', 'text/csv', 'text/xml', 'text/javascript',
  'application/json', 'application/xml', 'application/pdf', 'application/octet-stream',
  'application/x-yaml', 'application/toml', 'application/javascript',
  'image/png', 'image/jpeg', 'image/webp', 'image/svg', 'image/gif',
  'audio/mpeg', 'video/mp4', 'multipart/form-data',
  'http/1.0', 'http/1.1', 'http/2', 'http/3',
  'yes/no', 'and/or', 'true/false', 'on/off', 'n/a', 'i/o', 'r/w', 'w/o',
  'ui/ux', 'ci/cd', 'read/write', 'input/output', 'client/server', 'tcp/ip',
]);

export const HTTP_ROUTE_PREFIXES: readonly string[] = [
  '/api/', '/v1/', '/v2/', '/v3/', '/graphql', '/ws', '/wss', '/mcp', '/health', '/metrics',
];

export const GIT_BRANCH_PREFIXES: readonly string[] = [
  'origin/', 'upstream/', 'refs/', 'feat/', 'fix/', 'chore/', 'docs/', 'refactor/', 'release/', 'hotfix/',
];

export const DEFAULT_EXTENSIONS: ReadonlySet<string> = new Set([
  // Source / scripts
  'ts', 'tsx', 'mts', 'cts', 'js', 'jsx', 'mjs', 'cjs',
  'rs', 'go', 'py', 'pyi', 'rb', 'java', 'kt', 'kts', 'scala', 'groovy',
  'c', 'h', 'cc', 'cpp', 'cxx', 'hpp', 'hxx', 'cs', 'fs', 'swift', 'm', 'mm',
  'php', 'pl', 'lua', 'r', 'jl', 'ex', 'exs', 'erl', 'hs', 'clj', 'cljs', 'elm',
  'zig', 'nim', 'dart', 'v', 'sol', 'move', 'sql', 'graphql', 'gql', 'proto',
  'sh', 'bash', 'zsh', 'fish', 'ps1', 'bat', 'cmd', 'awk', 'sed',
  'vue', 'svelte', 'astro', 'html', 'htm', 'xhtml', 'css', 'scss', 'sass', 'less',
  // Config / data / docs
  'json', 'jsonc', 'json5', 'jsonl', 'yaml', 'yml', 'toml', 'ini', 'cfg', 'conf',
  'env', 'properties', 'xml', 'plist', 'csv', 'tsv', 'ndjson',
  'md', 'mdx', 'markdown', 'rst', 'adoc', 'txt', 'text', 'log', 'out', 'err',
  'diff', 'patch', 'lock', 'sum', 'mod', 'cmake', 'mk', 'nix', 'tf', 'tfvars', 'hcl',
  'dockerfile', 'prisma', 'wasm', 'wat', 'map', 'snap', 'svg', 'png', 'jpg', 'jpeg',
  'gif', 'webp', 'ico', 'pdf', 'zip', 'tar', 'gz', 'bz2', 'xz', 'zst', 'whl',
  'pem', 'crt', 'key', 'pub', 'service', 'socket', 'timer', 'target',
  'spec', 'test', 'bench', 'example', 'sample', 'template', 'tmp', 'bak', 'swp',
]);
