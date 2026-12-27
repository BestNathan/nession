import type { NativeWorkspaceState } from '../model/streamReducer';

const nativeWorkspaceCache = new Map<string, NativeWorkspaceState>();

export function buildNativeSessionKey(
  agentId: string,
  sessionName: string,
  instanceId?: string | null,
): string {
  return `${agentId}:${sessionName}:${instanceId ?? ''}`;
}

export function getCachedNativeState(key: string): NativeWorkspaceState | undefined {
  return nativeWorkspaceCache.get(key);
}

export function setCachedNativeState(key: string, state: NativeWorkspaceState): void {
  nativeWorkspaceCache.set(key, state);
}

export function clearNativeWorkspaceCache(): void {
  nativeWorkspaceCache.clear();
}
