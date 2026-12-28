import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';

export const AI_ICON_SM = 'h-[var(--nession-icon-sm)] w-[var(--nession-icon-sm)] shrink-0';
export const AI_ICON_MD = 'h-[var(--nession-icon-md)] w-[var(--nession-icon-md)] shrink-0';

export const AI_GAP_1 = 'gap-[length:var(--nession-shell-space-1)]';
export const AI_GAP_2 = 'gap-[length:var(--nession-shell-space-2)]';
export const AI_GAP_3 = 'gap-[length:var(--nession-shell-space-3)]';

export const AI_PAD_PANEL = 'p-[length:var(--nession-shell-space-3)]';
export const AI_PAD_DETAIL = 'p-[length:var(--nession-shell-space-4)]';
export const AI_PAD_ROW =
  'px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]';
export const AI_PAD_COMPACT =
  'px-[length:var(--nession-shell-space-2)] py-[length:var(--nession-shell-space-1)]';

export const AI_RADIUS_CONTROL = 'rounded-[var(--nession-radius-control)]';
export const AI_RADIUS_SURFACE = 'rounded-[var(--nession-radius-surface)]';

export const AI_SELECT_CLASS =
  'flex h-[var(--nession-control-md)] w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-1)] text-foreground';

export const AI_TEXT_PRIMARY = chromeSansRole('primary');
export const AI_TEXT_SECONDARY = chromeSansRole('secondary');
export const AI_TEXT_CAPTION = chromeSansRole('caption');
export const AI_TEXT_LABEL_META = chromeLabelRole('metadata');
export const AI_TEXT_MONO_META = chromeMonoRole('metadata');
export const AI_TEXT_MONO_CODE = chromeMonoRole('code');
