export type ClaudeConfigFocusScope = 'global' | 'project';
export type ClaudeConfigSection = 'permissions' | 'hooks' | 'environment' | 'plugins';

export interface ClaudeConfigFocusTarget {
  readonly scope: ClaudeConfigFocusScope;
  readonly path: string;
  readonly section?: ClaudeConfigSection;
}

export interface ClaudeConfigMatchInfo {
  readonly scope: ClaudeConfigFocusScope;
  readonly relativePath: string;
  readonly label: string;
}

const VALID_SECTIONS = new Set<ClaudeConfigSection>([
  'permissions',
  'hooks',
  'environment',
  'plugins',
]);

const GLOBAL_CONFIG_PATTERNS: readonly { suffix: string; relativePath: string; label: string }[] = [
  { suffix: '~/.claude/settings.json', relativePath: 'settings.json', label: 'User Settings' },
  { suffix: '~/.claude/settings.local.json', relativePath: 'settings.local.json', label: 'User Local Settings' },
  { suffix: '~/.claude.json', relativePath: 'claude.json', label: 'User Claude Config' },
  { suffix: '~/.claude/CLAUDE.md', relativePath: 'CLAUDE.md', label: 'User Instructions' },
  { suffix: '/.claude/settings.json', relativePath: 'settings.json', label: 'User Settings' },
  { suffix: '/.claude/settings.local.json', relativePath: 'settings.local.json', label: 'User Local Settings' },
  { suffix: '/.claude/CLAUDE.md', relativePath: 'CLAUDE.md', label: 'User Instructions' },
];

const PROJECT_CONFIG_PATTERNS: readonly { match: string; relativePath: string; label: string }[] = [
  { match: '.claude/settings.json', relativePath: 'settings.json', label: 'Project Settings' },
  { match: '.claude/settings.local.json', relativePath: 'settings.local.json', label: 'Project Local Settings' },
  { match: '.claude/CLAUDE.md', relativePath: 'CLAUDE.md', label: 'Project Instructions' },
  { match: 'CLAUDE.md', relativePath: 'CLAUDE.md', label: 'Project Instructions' },
  { match: '.mcp.json', relativePath: '.mcp.json', label: 'Project MCP Config' },
];

/** Match a normalized path candidate against known Claude Code configuration resources. */
export function matchClaudeConfigPath(normalizedPath: string): ClaudeConfigMatchInfo | null {
  const clean = normalizedPath.trim().replace(/^\.\//, '');
  for (const item of GLOBAL_CONFIG_PATTERNS) {
    if (clean === item.suffix || (item.suffix.startsWith('/') && clean.endsWith(item.suffix))) {
      return {
        scope: 'global',
        relativePath: item.relativePath,
        label: item.label,
      };
    }
  }
  for (const item of PROJECT_CONFIG_PATTERNS) {
    if (clean === item.match || clean.endsWith(`/${item.match}`)) {
      return {
        scope: 'project',
        relativePath: item.relativePath,
        label: item.label,
      };
    }
  }
  return null;
}

export function formatClaudeConfigFocus(target: ClaudeConfigFocusTarget): string {
  const sectionSuffix = target.section ? `#${target.section}` : '';
  return `config:${target.scope}:${target.path}${sectionSuffix}`;
}

export function parseClaudeConfigFocus(resourceId: string | undefined): ClaudeConfigFocusTarget | null {
  if (!resourceId || !resourceId.startsWith('config:')) {
    return null;
  }
  const rest = resourceId.slice('config:'.length);
  const hashIdx = rest.indexOf('#');
  const head = hashIdx >= 0 ? rest.slice(0, hashIdx) : rest;
  const rawSection = hashIdx >= 0 ? rest.slice(hashIdx + 1) : undefined;
  const colonIdx = head.indexOf(':');
  if (colonIdx <= 0) {
    return null;
  }
  const scope = head.slice(0, colonIdx);
  const path = head.slice(colonIdx + 1);
  if ((scope !== 'global' && scope !== 'project') || !path) {
    return null;
  }
  const section = rawSection && VALID_SECTIONS.has(rawSection as ClaudeConfigSection)
    ? (rawSection as ClaudeConfigSection)
    : undefined;
  return { scope, path, ...(section ? { section } : {}) };
}

export interface ClaudeConfigSectionSummary {
  readonly section: ClaudeConfigSection;
  readonly label: string;
  readonly description: string;
  readonly detail: string;
}

function asObject(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function summarizePermissions(parsed: Record<string, unknown> | null): string {
  const permissions = asObject(parsed?.permissions);
  if (!permissions) {
    return 'No permission rules configured';
  }
  const allowCount = Array.isArray(permissions.allow) ? permissions.allow.length : 0;
  const denyCount = Array.isArray(permissions.deny) ? permissions.deny.length : 0;
  return `${allowCount} allow · ${denyCount} deny`;
}

function summarizeEnvKeys(parsed: Record<string, unknown> | null): string {
  const env = asObject(parsed?.env);
  const envKeys = env ? Object.keys(env) : [];
  if (envKeys.length === 0) {
    return 'No env keys configured';
  }
  const overflow = envKeys.length > 4 ? ` (+${envKeys.length - 4})` : '';
  return `Keys: ${envKeys.slice(0, 4).join(', ')}${overflow}`;
}

/**
 * Derive safe structural summaries from Claude JSON settings.
 *
 * Security invariant (#4877 SC-10): environment entries expose **key names only**
 * — never secret values!
 */
export function summarizeClaudeConfigContent(rawContent: string): ClaudeConfigSectionSummary[] {
  let parsed: Record<string, unknown> | null = null;
  try {
    parsed = asObject(JSON.parse(rawContent));
  } catch {
    parsed = null;
  }

  const hooksObj = asObject(parsed?.hooks);
  const hooks = hooksObj ? Object.keys(hooksObj).length : 0;
  const pluginsObj = asObject(parsed?.enabledPlugins);
  const plugins = pluginsObj ? Object.keys(pluginsObj).length : 0;

  return [
    {
      section: 'permissions',
      label: 'Permissions',
      description: 'Tool access',
      detail: summarizePermissions(parsed),
    },
    {
      section: 'hooks',
      label: 'Hooks',
      description: 'Lifecycle',
      detail: hooks > 0 ? `${hooks} hook ${hooks === 1 ? 'event' : 'events'}` : 'No hooks configured',
    },
    {
      section: 'environment',
      label: 'Environment',
      description: 'Names only',
      detail: summarizeEnvKeys(parsed),
    },
    {
      section: 'plugins',
      label: 'Plugins',
      description: 'Extensions',
      detail: plugins > 0 ? `${plugins} ${plugins === 1 ? 'plugin' : 'plugins'}` : 'No plugins configured',
    },
  ];
}
