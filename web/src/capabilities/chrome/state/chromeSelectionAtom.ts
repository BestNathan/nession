import { atom } from 'jotai';

export type ChromeAppDepth = 'instances' | 'tabs' | 'page';

/**
 * Local UI selection state preserved across Workspace capability switches
 * (#5310 SC-02). Stores exact `(agentId, chromeId, instanceId, tabId)` scope;
 * never grants authority and never silently retargets a replaced instance.
 */
export interface ChromeWorkspaceSelection {
  agentId: string | null;
  chromeId: string | null;
  expectedInstanceId: string | null;
  tabId: string | null;
  appDepth: ChromeAppDepth;
  inspectorOpen: boolean;
}

export const DEFAULT_CHROME_SELECTION: ChromeWorkspaceSelection = {
  agentId: null,
  chromeId: null,
  expectedInstanceId: null,
  tabId: null,
  appDepth: 'instances',
  inspectorOpen: false,
};

export const chromeSelectionAtom = atom<ChromeWorkspaceSelection>(DEFAULT_CHROME_SELECTION);
