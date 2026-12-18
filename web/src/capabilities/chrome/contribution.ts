import { Globe } from 'lucide-react';
import type { WorkspaceViewBinding } from '@/app/workspace/workspaceContext';
import { CHROME_CAPABILITY_ID, CHROME_TITLE, resolveChromeState } from './model';
import { ChromeWebWorkspace } from './components/ChromeWebWorkspace';
import { ChromeAppWorkspace } from './components/ChromeAppWorkspace';

export { CHROME_CAPABILITY_ID, CHROME_TITLE, resolveChromeState };

/**
 * Workspace view binding for the Chrome capability (#5310 SC-01).
 *
 * Workspace-only in MVP: no Terminal Peek and no permanent global chrome.
 * Declares `appScroll: 'bounded'` so App lists and the remote viewport own
 * their internal scrollports cleanly under `AppWorkspaceBoundedRegion`.
 */
export const chromeView: WorkspaceViewBinding = {
  id: CHROME_CAPABILITY_ID,
  icon: Globe,
  layout: {
    web: ChromeWebWorkspace,
    app: ChromeAppWorkspace,
  },
  appScroll: 'bounded',
};
