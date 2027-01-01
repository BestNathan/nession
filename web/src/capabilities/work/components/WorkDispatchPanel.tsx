import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { ShieldAlert, Sparkles } from 'lucide-react';
import type { Session } from '@/types';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import { Textarea } from '@/components/ui/textarea';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkDispatchMeta, WorkRelationState } from '../WorkPlugin';
import { buildWorkDispatchPrompt, type WorkRef } from '../model/workRef';
import { formatSmartSessionLabel, isSmartSession } from '../model/smartSession';
import type { WorkCodingAgentProvider, WorkRuntimeBridge } from '../model/types';
import { WORK_ICON_SM, WORK_PANEL_CLASS } from './workStyles';

export type WorkDispatchPanelMode = 'bind' | 'dispatch';

export interface WorkDispatchPanelProps {
  mode: WorkDispatchPanelMode;
  workRef: WorkRef;
  workTitle: string;
  sessions: readonly Session[];
  activeSession?: Session | null;
  defaultSessionId?: string;
  runtime: WorkRuntimeBridge | undefined;
  onBindExisting: (params: {
    session: Session;
    relationState: WorkRelationState;
  }) => Promise<{ ok: boolean; message: string }>;
  onDispatchComplete: (params: {
    session: Session;
    meta: WorkDispatchMeta;
    outcomeLabel: string;
  }) => Promise<void>;
  onClose: () => void;
}

type Receipt = { ok: boolean; text: string } | null;

const BOUNDED_SELECT_TRIGGER_CLASS = 'w-full min-w-0 max-w-full overflow-hidden';
const BOUNDED_SELECT_VALUE_CLASS = 'min-w-0 truncate';

function SmartSessionGuidance({
  activeSession,
  hasSmartSessions,
}: {
  activeSession: Session | null | undefined;
  hasSmartSessions: boolean;
}) {
  if (hasSmartSessions && (!activeSession || isSmartSession(activeSession))) {
    return null;
  }
  const message = !hasSmartSessions
    ? 'No active Smart Sessions running a Coding Agent are available. Use Dispatch with Worker to create a Smart Session, bind this Work, and dispatch.'
    : `Active Session "${activeSession?.session_name ?? activeSession?.session_id}" is a plain shell Session. Work bindings and dispatch require a Smart Session running a Coding Agent — select a Smart Session below or use Dispatch with Worker.`;
  return (
    <div
      data-testid="work-plain-shell-guidance"
      role="status"
      className={cn(
        'rounded-[var(--nession-radius-control)] border border-border bg-background/80 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-muted-foreground',
        chromeSansRole('caption'),
      )}
    >
      {message}
    </div>
  );
}

function BindExistingForm({
  sessions,
  activeSession,
  selectedSessionId,
  onSelectSession,
  bindState,
  onBindStateChange,
  busy,
  onSubmit,
  onClose,
}: {
  sessions: readonly Session[];
  activeSession: Session | null | undefined;
  selectedSessionId: string;
  onSelectSession: (id: string) => void;
  bindState: WorkRelationState;
  onBindStateChange: (state: WorkRelationState) => void;
  busy: boolean;
  onSubmit: (event: FormEvent) => void;
  onClose: () => void;
}) {
  return (
    <form data-testid="work-bind-form" onSubmit={onSubmit} className="flex flex-col gap-[var(--nession-shell-space-3)]">
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('primary'))}>Bind existing Smart Session</h3>
        <Button type="button" variant="ghost" size="sm" onClick={() => onClose()}>Close</Button>
      </div>
      <SmartSessionGuidance activeSession={activeSession} hasSmartSessions={sessions.length > 0} />
      <div className="grid gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wb-session">Smart Session</Label>
          <Select
            value={selectedSessionId}
            onValueChange={(value) => { if (value) { onSelectSession(value); } }}
            disabled={sessions.length === 0}
          >
            <SelectTrigger id="wb-session" data-testid="wb-session" className={BOUNDED_SELECT_TRIGGER_CLASS}>
              <SelectValue className={BOUNDED_SELECT_VALUE_CLASS} placeholder={sessions.length === 0 ? 'No Smart Sessions' : 'Choose a Smart Session'} />
            </SelectTrigger>
            <SelectContent width="content">
              {sessions.map((s) => (
                <SelectItem key={s.session_id} value={s.session_id}>
                  {formatSmartSessionLabel(s)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wb-state">Relation state</Label>
          <Select value={bindState} onValueChange={(value) => { if (value) { onBindStateChange(value as WorkRelationState); } }}>
            <SelectTrigger id="wb-state" data-testid="wb-state" className={BOUNDED_SELECT_TRIGGER_CLASS}>
              <SelectValue className={BOUNDED_SELECT_VALUE_CLASS} />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="active">active</SelectItem>
              <SelectItem value="queued">queued</SelectItem>
              <SelectItem value="done">done</SelectItem>
            </SelectContent>
          </Select>
        </div>
      </div>
      <div className="flex justify-end">
        <Button type="submit" size="sm" disabled={busy || !selectedSessionId || sessions.length === 0} data-testid="work-bind-submit">
          {busy ? 'Binding…' : 'Bind Session'}
        </Button>
      </div>
    </form>
  );
}

function CodingAgentDispatchForm({
  sessions,
  activeSession,
  selectedSessionId,
  onSelectSession,
  providers,
  selectedProviderId,
  onSelectProvider,
  prompt,
  onPromptChange,
  confirmed,
  onConfirmedChange,
  busy,
  onSubmit,
  onClose,
}: {
  sessions: readonly Session[];
  activeSession: Session | null | undefined;
  selectedSessionId: string;
  onSelectSession: (id: string) => void;
  providers: readonly WorkCodingAgentProvider[];
  selectedProviderId: string;
  onSelectProvider: (id: string) => void;
  prompt: string;
  onPromptChange: (value: string) => void;
  confirmed: boolean;
  onConfirmedChange: (value: boolean) => void;
  busy: boolean;
  onSubmit: (event: FormEvent) => void;
  onClose: () => void;
}) {
  return (
    <form data-testid="work-dispatch-form" onSubmit={onSubmit} className="flex flex-col gap-[var(--nession-shell-space-3)]">
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex items-center gap-[var(--nession-shell-space-2)]">
          <Sparkles className={cn(WORK_ICON_SM, 'text-primary')} aria-hidden />
          <h3 className={cn('text-foreground', chromeSansRole('primary'))}>Dispatch to Coding Agent (Flow B)</h3>
        </div>
        <Button type="button" variant="ghost" size="sm" onClick={() => onClose()}>Close</Button>
      </div>
      <SmartSessionGuidance activeSession={activeSession} hasSmartSessions={sessions.length > 0} />
      <div className="grid gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wd-session">Target Session</Label>
          <Select
            value={selectedSessionId}
            onValueChange={(value) => { if (value) { onSelectSession(value); } }}
            disabled={sessions.length === 0}
          >
            <SelectTrigger id="wd-session" data-testid="wd-session" className={BOUNDED_SELECT_TRIGGER_CLASS}>
              <SelectValue className={BOUNDED_SELECT_VALUE_CLASS} placeholder={sessions.length === 0 ? 'No Smart Sessions' : 'Choose a Smart Session'} />
            </SelectTrigger>
            <SelectContent width="content">
              {sessions.map((s) => (
                <SelectItem key={s.session_id} value={s.session_id}>
                  {formatSmartSessionLabel(s)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wd-provider">Provider</Label>
          <Select
            value={selectedProviderId}
            onValueChange={(value) => { if (value) { onSelectProvider(value); } }}
            disabled={providers.length === 0 || sessions.length === 0}
          >
            <SelectTrigger id="wd-provider" data-testid="wd-provider" className={BOUNDED_SELECT_TRIGGER_CLASS}>
              <SelectValue className={BOUNDED_SELECT_VALUE_CLASS} placeholder="Select provider" />
            </SelectTrigger>
            <SelectContent>
              {providers.map((p) => (
                <SelectItem key={p.provider_id} value={p.provider_id}>{p.display_name}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      </div>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="wd-prompt">Editable prompt (human review required)</Label>
        <Textarea id="wd-prompt" data-testid="wd-prompt" value={prompt} onChange={(e) => onPromptChange(e.target.value)} rows={4} disabled={busy} />
      </div>
      <label className="flex items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-background/70 p-[var(--nession-shell-space-2)]">
        <input type="checkbox" data-testid="wd-confirm-checkbox" checked={confirmed} onChange={(e) => onConfirmedChange(e.target.checked)} />
        <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          <ShieldAlert className={cn(WORK_ICON_SM, 'inline text-destructive')} aria-hidden />{' '}
          I reviewed this prompt content and authorize dispatching it to the selected Coding Agent. Binding updates to <strong>active</strong> only after a successful receipt.
        </span>
      </label>
      <div className="flex justify-end">
        <Button
          type="submit"
          size="sm"
          disabled={busy || !selectedSessionId || !confirmed || providers.length === 0 || sessions.length === 0}
          data-testid="work-dispatch-submit"
        >
          {busy ? 'Dispatching…' : 'Confirm & Dispatch'}
        </Button>
      </div>
    </form>
  );
}

function useDispatchProviders(mode: WorkDispatchPanelMode, runtime: WorkRuntimeBridge | undefined, agentId: string | undefined) {
  const [providers, setProviders] = useState<WorkCodingAgentProvider[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState('');
  useEffect(() => {
    if (mode !== 'dispatch' || !runtime || !agentId) {
      return;
    }
    let cancelled = false;
    void runtime.codingAgent
      .listProviders(agentId)
      .then((list) => {
        if (cancelled) { return; }
        setProviders(list);
        setSelectedProviderId((prev) => (list.some((p) => p.provider_id === prev) ? prev : list[0]?.provider_id ?? ''));
      })
      .catch(() => { if (!cancelled) { setProviders([]); } });
    return () => { cancelled = true; };
  }, [agentId, mode, runtime]);
  return { providers, selectedProviderId, setSelectedProviderId };
}

export function WorkDispatchPanel(props: WorkDispatchPanelProps) {
  const { mode, workRef, workTitle, sessions, activeSession, defaultSessionId, runtime, onClose } = props;
  const smartSessions = useMemo(() => sessions.filter(isSmartSession), [sessions]);
  const initialSessionId = useMemo(() => {
    if (defaultSessionId && smartSessions.some((s) => s.session_id === defaultSessionId)) {
      return defaultSessionId;
    }
    if (activeSession && isSmartSession(activeSession) && smartSessions.some((s) => s.session_id === activeSession.session_id)) {
      return activeSession.session_id;
    }
    return smartSessions[0]?.session_id ?? '';
  }, [activeSession, defaultSessionId, smartSessions]);
  const [selectedSessionId, setSelectedSessionId] = useState(initialSessionId);
  const [bindState, setBindState] = useState<WorkRelationState>('active');
  const [prompt, setPrompt] = useState(() => buildWorkDispatchPrompt({ ref: workRef, title: workTitle }));
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [receipt, setReceipt] = useState<Receipt>(null);

  useEffect(() => {
    setSelectedSessionId((prev) =>
      smartSessions.some((s) => s.session_id === prev) ? prev : initialSessionId,
    );
  }, [initialSessionId, smartSessions]);

  const selectedSession = useMemo(
    () => smartSessions.find((s) => s.session_id === selectedSessionId) ?? null,
    [selectedSessionId, smartSessions],
  );
  const { providers, selectedProviderId, setSelectedProviderId } = useDispatchProviders(mode, runtime, selectedSession?.agent_id);

  const runBind = async (event: FormEvent) => {
    event.preventDefault();
    if (!selectedSession) { setReceipt({ ok: false, text: 'Select a Smart Session to bind.' }); return; }
    setBusy(true);
    const result = await props.onBindExisting({ session: selectedSession, relationState: bindState });
    setBusy(false);
    setReceipt({ ok: result.ok, text: result.message });
    if (result.ok) { onClose(); }
  };

  const runDispatch = async (event: FormEvent) => {
    event.preventDefault();
    const providerId = selectedProviderId || providers[0]?.provider_id || '';
    if (!runtime || !selectedSession || !selectedSession.instance_id || !providerId || !prompt.trim() || !confirmed) {
      setReceipt({ ok: false, text: 'Verify target Smart Session incarnation, provider, prompt, and confirmation checkbox.' });
      return;
    }
    setBusy(true);
    setReceipt(null);
    const result = await runtime.codingAgent.dispatchPrompt({ agentId: selectedSession.agent_id, session: selectedSession, providerId, prompt: prompt.trim() });
    if (!result.ok) {
      setBusy(false);
      setReceipt({ ok: false, text: `Refused (${result.code}): ${result.message} No binding was created or modified.` });
      return;
    }
    await props.onDispatchComplete({
      session: selectedSession,
      meta: { provider_id: result.providerId, operation_request_id: result.operationRequestId, dispatched_at: result.dispatchedAt },
      outcomeLabel: result.outcomeLabel,
    });
    setBusy(false);
    setReceipt({ ok: true, text: `${result.outcomeLabel} (${result.operationRequestId}): ${result.providerId} dispatched to ${selectedSession.session_name}. Binding updated to active.` });
  };

  return (
    <div className={cn(WORK_PANEL_CLASS, 'flex min-w-0 flex-col gap-[var(--nession-shell-space-3)]')}>
      {mode === 'bind' ? (
        <BindExistingForm
          sessions={smartSessions}
          activeSession={activeSession}
          selectedSessionId={selectedSessionId}
          onSelectSession={setSelectedSessionId}
          bindState={bindState}
          onBindStateChange={setBindState}
          busy={busy}
          onSubmit={(e) => { void runBind(e); }}
          onClose={onClose}
        />
      ) : null}
      {mode === 'dispatch' ? (
        <CodingAgentDispatchForm
          sessions={smartSessions}
          activeSession={activeSession}
          selectedSessionId={selectedSessionId}
          onSelectSession={setSelectedSessionId}
          providers={providers}
          selectedProviderId={selectedProviderId}
          onSelectProvider={setSelectedProviderId}
          prompt={prompt}
          onPromptChange={(v) => { setPrompt(v); setConfirmed(false); }}
          confirmed={confirmed}
          onConfirmedChange={setConfirmed}
          busy={busy}
          onSubmit={(e) => { void runDispatch(e); }}
          onClose={onClose}
        />
      ) : null}
      {receipt ? (
        <div
          data-testid="dispatch-receipt"
          role={receipt.ok ? 'status' : 'alert'}
          className={cn(
            'rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]',
            chromeSansRole('caption'),
            receipt.ok ? 'border-border bg-background text-foreground' : 'border-destructive/40 bg-destructive/10 text-destructive',
          )}
        >
          {receipt.text}
        </div>
      ) : null}
    </div>
  );
}
