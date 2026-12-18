import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';

export const CHROME_ICON_SM = 'h-[var(--nession-icon-sm)] w-[var(--nession-icon-sm)] shrink-0';
export const CHROME_ICON_MD = 'h-[var(--nession-icon-md)] w-[var(--nession-icon-md)] shrink-0';
export const CHROME_BTN_SM = 'h-[var(--nession-control-sm)]';
export const CHROME_BTN_ICON_SM = 'h-[var(--nession-control-sm)] w-[var(--nession-control-sm)]';
export const CHROME_BTN_ICON_MD = 'h-[var(--nession-control-md)] w-[var(--nession-control-md)]';
export const CHROME_ROW_TOUCH = 'min-h-[var(--nession-control-lg)]';

export const CHROME_GAP_1 = 'gap-[length:var(--nession-shell-space-1)]';
export const CHROME_GAP_2 = 'gap-[length:var(--nession-shell-space-2)]';
export const CHROME_GAP_3 = 'gap-[length:var(--nession-shell-space-3)]';

export const CHROME_PAD_PANEL = 'p-[length:var(--nession-panel-padding)]';
export const CHROME_PAD_BAR =
  'px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-1)]';
export const CHROME_PAD_ROW =
  'px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]';
export const CHROME_PAD_COMPACT =
  'px-[length:var(--nession-shell-space-2)] py-[length:var(--nession-shell-space-1)]';

export const CHROME_RADIUS_CONTROL = 'rounded-[var(--nession-radius-control)]';
export const CHROME_RADIUS_SURFACE = 'rounded-[var(--nession-radius-surface)]';

export const CHROME_TEXT_PRIMARY = chromeSansRole('primary');
export const CHROME_TEXT_BODY = chromeSansRole('body');
export const CHROME_TEXT_SECONDARY = chromeSansRole('secondary');
export const CHROME_TEXT_METADATA = chromeSansRole('metadata');
export const CHROME_TEXT_CAPTION = chromeSansRole('caption');
export const CHROME_TEXT_CODE = chromeMonoRole('code');

export const CHROME_EMPTY_STATE = cn(
  'flex min-h-0 flex-1 flex-col items-center justify-center text-center',
  CHROME_GAP_3,
  CHROME_PAD_PANEL,
);
