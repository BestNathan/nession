import type { McpAdapterId, McpGroup, McpTransportKind } from './McpConfigPlugin';
import type { McpSourceFilter } from './state/aiResourcesAtom';

export const MCP_ADAPTER_IDS: readonly McpAdapterId[] = ['global', 'claude', 'codex', 'agy'];

export function mcpAdapterLabel(id: McpAdapterId): string {
  switch (id) {
    case 'global':
      return 'Global (Nession)';
    case 'claude':
      return 'Claude';
    case 'codex':
      return 'Codex';
    case 'agy':
      return 'AGY';
  }
}

export function mcpTransportLabel(kind: McpTransportKind): string {
  switch (kind) {
    case 'stdio':
      return 'stdio';
    case 'http':
      return 'HTTP';
    case 'sse':
      return 'SSE';
  }
}

export function filterMcpGroups(
  groups: readonly McpGroup[],
  sourceFilter: McpSourceFilter,
  query: string,
): McpGroup[] {
  const needle = query.trim().toLowerCase();
  return groups.filter((group) => {
    const matchesSource =
      sourceFilter === 'all' || group.instances.some((inst) => inst.adapter === sourceFilter);
    if (!matchesSource) {
      return false;
    }
    if (!needle) {
      return true;
    }
    return (
      group.name.toLowerCase().includes(needle) ||
      group.instances.some(
        (inst) =>
          mcpAdapterLabel(inst.adapter).toLowerCase().includes(needle) ||
          (inst.endpoint_preview ?? '').toLowerCase().includes(needle) ||
          inst.config_path.toLowerCase().includes(needle),
      )
    );
  });
}
