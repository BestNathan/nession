import { atom } from 'jotai';
import type { AiResourcesDomainTab } from '../identity';
import type { SkillAdapterId } from '../SkillsPlugin';
import type { McpAdapterId } from '../McpConfigPlugin';

export type SkillSourceFilter = 'all' | SkillAdapterId;
export type McpSourceFilter = 'all' | McpAdapterId;

/** Active tab inside the AI Resources Workspace capability. */
export const aiActiveTabAtom = atom<AiResourcesDomainTab>('skills');

/** Strictly independent Skills search & source filter. */
export const skillsSearchAtom = atom<string>('');
export const skillsSourceFilterAtom = atom<SkillSourceFilter>('all');

/** Strictly independent MCP search & source filter. */
export const mcpConfigSearchAtom = atom<string>('');
export const mcpConfigSourceFilterAtom = atom<McpSourceFilter>('all');
