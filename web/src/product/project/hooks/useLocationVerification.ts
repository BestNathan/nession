import { useCallback, useEffect, useRef, useState } from 'react';
import { agentDirectoryApi, AgentDirectoryError } from '@/product/agent';
import {
  checkingLocationVerification,
  failedLocationVerification,
  idleLocationVerification,
  isBlockingLocationKind,
  locationVerificationMessage,
  unchangedLocationVerification,
  verifiedLocationVerification,
  type LocationVerification,
} from '@/product/project/model/locationVerification';
import { locationDeclarationKey } from '@/product/project/model/projectDraft';
import type {
  ProjectDraft,
  ProjectLocationDraft,
} from '@/product/project/types';

type VerificationMap = Record<string, LocationVerification>;
type Publish = (next: VerificationMap) => void;

interface VerificationStore {
  verification: VerificationMap;
  baseline: Record<string, string>;
  revision: Record<string, number>;
  locations: ProjectLocationDraft[];
}

function isBaselineUnchanged(
  store: VerificationStore,
  location: ProjectLocationDraft,
): boolean {
  return (
    store.baseline[location.client_id] ===
    locationDeclarationKey(location.agent_id, location.path)
  );
}

function bumpRevision(store: VerificationStore, clientId: string) {
  store.revision[clientId] = (store.revision[clientId] ?? 0) + 1;
}

function isCurrent(
  store: VerificationStore,
  location: ProjectLocationDraft,
  revision: number,
  connectionKey: string,
): boolean {
  return (
    store.locations.some((live) => live.client_id === location.client_id) &&
    store.revision[location.client_id] === revision &&
    agentDirectoryApi.connectionKey() === connectionKey
  );
}

/**
 * Invalidate exactly the rows whose `(agent_id, path)` changed, and forget
 * rows that were removed. The revision bump is synchronous, so a verification
 * started by the same event can never outrun the edit.
 */
function noteDraftChange(
  store: VerificationStore,
  next: ProjectDraft,
  publish: Publish,
) {
  const previous = new Map(
    store.locations.map((location) => [location.client_id, location]),
  );
  const nextIds = new Set(next.locations.map((location) => location.client_id));
  const nextVerification = { ...store.verification };
  let changed = false;
  for (const clientId of Object.keys(store.baseline)) {
    if (!nextIds.has(clientId)) {
      delete store.baseline[clientId];
      delete store.revision[clientId];
      changed = true;
    }
  }
  for (const clientId of Object.keys(nextVerification)) {
    if (!nextIds.has(clientId)) {
      delete nextVerification[clientId];
      changed = true;
    }
  }
  for (const location of next.locations) {
    const before = previous.get(location.client_id);
    if (
      !before ||
      before.agent_id !== location.agent_id ||
      before.path !== location.path
    ) {
      bumpRevision(store, location.client_id);
      nextVerification[location.client_id] = isBaselineUnchanged(store, location)
        ? unchangedLocationVerification(location)
        : idleLocationVerification(location);
      changed = true;
    }
  }
  store.locations = next.locations;
  if (changed) {
    publish(nextVerification);
  }
}

function resetVerification(
  store: VerificationStore,
  locations: ProjectLocationDraft[],
  kind: 'create' | 'settings',
  publish: Publish,
) {
  store.locations = locations;
  store.baseline = {};
  store.revision = {};
  const next: VerificationMap = {};
  for (const location of locations) {
    if (kind === 'settings') {
      store.baseline[location.client_id] = locationDeclarationKey(
        location.agent_id,
        location.path,
      );
      next[location.client_id] = unchangedLocationVerification(location);
    } else {
      next[location.client_id] = idleLocationVerification(location);
    }
  }
  publish(next);
}

async function verifyLocation(
  store: VerificationStore,
  location: ProjectLocationDraft,
  publish: Publish,
): Promise<'verified' | 'invalid' | 'unverified' | 'idle' | 'stale'> {
  const agentId = location.agent_id.trim();
  const path = location.path.trim();
  if (!agentId || !path) {
    bumpRevision(store, location.client_id);
    publish({
      ...store.verification,
      [location.client_id]: idleLocationVerification(location),
    });
    return 'idle';
  }
  const revision = (store.revision[location.client_id] ?? 0) + 1;
  store.revision[location.client_id] = revision;
  const connectionKey = agentDirectoryApi.connectionKey();
  publish({
    ...store.verification,
    [location.client_id]: checkingLocationVerification(location),
  });
  try {
    await agentDirectoryApi.listDirectories(agentId, path, 1);
    if (!isCurrent(store, location, revision, connectionKey)) {
      return 'stale';
    }
    publish({
      ...store.verification,
      [location.client_id]: verifiedLocationVerification(location),
    });
    return 'verified';
  } catch (cause) {
    const kind = cause instanceof AgentDirectoryError ? cause.kind : 'failed';
    const detail = cause instanceof Error ? cause.message : String(cause);
    if (!isCurrent(store, location, revision, connectionKey)) {
      return 'stale';
    }
    const verification = failedLocationVerification(
      location,
      kind,
      detail,
      isBaselineUnchanged(store, location),
    );
    publish({ ...store.verification, [location.client_id]: verification });
    if (verification.status === 'invalid') {
      return 'invalid';
    }
    return verification.status === 'unverified' ? 'unverified' : 'idle';
  }
}

async function validateForSubmit(
  store: VerificationStore,
  locations: ProjectLocationDraft[],
  publish: Publish,
): Promise<string | null> {
  for (const [index, location] of locations.entries()) {
    if (isBaselineUnchanged(store, location)) {
      continue;
    }
    const agentId = location.agent_id.trim();
    if (!agentId || !location.path.trim()) {
      continue;
    }
    const current = store.verification[location.client_id];
    const matches =
      current?.agent_id === agentId && current.path === location.path.trim();
    if (matches && isBlockingLocationKind(current.kind)) {
      return `Location ${index + 1}: ${locationVerificationMessage(current, agentId)}`;
    }
    if (matches && (current.status === 'verified' || current.status === 'unverified')) {
      continue;
    }
    const outcome = await verifyLocation(store, location, publish);
    if (outcome === 'stale') {
      return 'The Existing Locations changed while saving. Review them and try again.';
    }
    const latest = store.verification[location.client_id];
    if (latest && latest.status === 'invalid') {
      return `Location ${index + 1}: ${locationVerificationMessage(latest, agentId)}`;
    }
  }
  return null;
}

/** A reconnect invalidates every transient answer, not just in-flight ones. */
function invalidateAll(store: VerificationStore, publish: Publish) {
  const next: VerificationMap = {};
  for (const location of store.locations) {
    bumpRevision(store, location.client_id);
    next[location.client_id] = isBaselineUnchanged(store, location)
      ? unchangedLocationVerification(location)
      : idleLocationVerification(location);
  }
  publish(next);
}

/**
 * The Project form's transient Agent-directory verification (#4869).
 *
 * Verification gates one submission; it is never persisted with the Project.
 * Unchanged legacy declarations skip re-checking, so an old declaration that is
 * unreachable today remains editable and removable.
 */
export function useLocationVerification() {
  const [verification, setVerification] = useState<VerificationMap>({});
  const storeRef = useRef<VerificationStore | null>(null);
  if (!storeRef.current) {
    storeRef.current = {
      verification: {},
      baseline: {},
      revision: {},
      locations: [],
    };
  }
  const publish = useCallback((next: VerificationMap) => {
    const store = storeRef.current as VerificationStore;
    store.verification = next;
    setVerification(next);
  }, []);

  useEffect(() => {
    return agentDirectoryApi.onConnectionChange(() => {
      invalidateAll(storeRef.current as VerificationStore, publish);
    });
  }, [publish]);

  const noteDraftChangeFor = useCallback(
    (next: ProjectDraft) => {
      noteDraftChange(storeRef.current as VerificationStore, next, publish);
    },
    [publish],
  );
  const verifyLocationFor = useCallback(
    (location: ProjectLocationDraft) =>
      verifyLocation(storeRef.current as VerificationStore, location, publish),
    [publish],
  );
  const resetFor = useCallback(
    (locations: ProjectLocationDraft[], kind: 'create' | 'settings') =>
      resetVerification(
        storeRef.current as VerificationStore,
        locations,
        kind,
        publish,
      ),
    [publish],
  );
  const validateFor = useCallback(
    (locations: ProjectLocationDraft[]) =>
      validateForSubmit(storeRef.current as VerificationStore, locations, publish),
    [publish],
  );

  return {
    locationVerification: verification,
    noteDraftChange: noteDraftChangeFor,
    verifyLocation: verifyLocationFor,
    resetVerification: resetFor,
    validateLocationsForSubmit: validateFor,
  };
}
