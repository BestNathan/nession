import { atom } from 'jotai';
import type { NativeWorkStatus } from '@/generated/protocol/core/server-work-list/v1';
import type { WorkRef } from '../model/workRef';
import type { WorkGithubStateFilter, WorkSourceTab } from '../model/types';

/**
 * UI-only selection atoms so switching Workspace capabilities (Work -> Files ->
 * Git -> Work) preserves the active source tab and selected Work reference.
 *
 * Pure-reference boundary: ZERO external GitHub Issue content is stored here.
 */
export const workSourceTabAtom = atom<WorkSourceTab>('nession');
export const workSelectedRefAtom = atom<WorkRef | null>(null);
export const workNativeStatusFilterAtom = atom<'all' | NativeWorkStatus>('all');
export const workGithubStateFilterAtom = atom<WorkGithubStateFilter>('open');
export const workGithubRemoteAtom = atom<string | undefined>(undefined);
