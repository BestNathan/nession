import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { ShieldAlert, Sparkles } from 'lucide-react';
import type { Agent, Session } from '@/types';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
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
import type { WorkCodingAgentProvider, WorkRuntimeBridge } from '../model/types';
import { WORK_ICON_SM, WORK_PANEL_CLASS } from './workStyles';

export type WorkDispatchPanelMode = 'bind' | 'new-session' | 'dispatch';

export interface WorkDispatchPanelProps {
  mode: WorkDispatchPanelMode;
  workRef: WorkRef;
  workTitle: string;
  workDescription?: string | null;
  agents: readonly Agent[];
  sessions: readonly Session[];
  defaultSessionId?: string;
  defaultAgentId?: string;
  runtime: WorkRuntimeBridge | undefined;
  onBindExisting: (params: {
    session: Session;
    relationState: WorkRelationState;
  }) => Promise<{ ok: boolean; message: string }>;
  onCreateAndBindSession: (params: {
    agentId: string;
    name: string;
    workingDir?: string;
  }) => Promise<{ ok: boolean; message: string }>;
  onDispatchComplete: (params: {
    session: Session;
    meta: WorkDispatchMeta;
    outcomeLabel: string;
  }) => Promise<void>;
  onClose: () => void;
}

type Receipt = { ok: boolean; text: string } | null;

function BindExistingForm({
  sessions,
  selectedSessionId,
  onSelectSession,
  bindState,
  onBindStateChange,
  busy,
  onSubmit,
  onClose,
}: {
  sessions: readonly Session[];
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
        <h3 className={cn('text-foreground', chromeSansRole('primary'))}>Bind existing Session (Flow A-1)</h3>
        <Button type="button" variant="ghost" size="sm" onClick={() => onClose()}>Close</Button>
      </div>
      <div className="grid gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wb-session">Session</Label>
          <Select value={selectedSessionId} onValueChange={(value) => { if (value) { onSelectSession(value); } }}>
            <SelectTrigger id="wb-session" data-testid="wb-session"><SelectValue placeholder="Choose a Session" /></SelectTrigger>
            <SelectContent>
              {sessions.map((s) => (
                <SelectItem key={s.session_id} value={s.session_id}>{s.session_name} ({s.agent_id})</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wb-state">Relation state</Label>
          <Select value={bindState} onValueChange={(value) => { if (value) { onBindStateChange(value as WorkRelationState); } }}>
            <SelectTrigger id="wb-state" data-testid="wb-state"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectItem value="active">active</SelectItem>
              <SelectItem value="queued">queued</SelectItem>
              <SelectItem value="done">done</SelectItem>
            </SelectContent>
          </Select>
        </div>
      </div>
      <div className="flex justify-end">
        <Button type="submit" size="sm" disabled={busy || !selectedSessionId} data-testid="work-bind-submit">
          {busy ? 'Binding…' : 'Bind Session'}
        </Button>
      </div>
    </form>
  );
}

function NewSessionBindForm({
  agents,
  newSessionAgent,
  onAgentChange,
  newSessionName,
  onNameChange,
  newSessionCwd,
  onCwdChange,
  busy,
  onSubmit,
  onClose,
}: {
  agents: readonly Agent[];
  newSessionAgent: string;
  onAgentChange: (value: string) => void;
  newSessionName: string;
  onNameChange: (value: string) => void;
  newSessionCwd: string;
  onCwdChange: (value: string) => void;
  busy: boolean;
  onSubmit: (event: FormEvent) => void;
  onClose: () => void;
}) {
  return (
    <form data-testid="work-new-session-form" onSubmit={onSubmit} className="flex flex-col gap-[var(--nession-shell-space-3)]">
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('primary'))}>New Session & auto-bind (Flow A-2)</h3>
        <Button type="button" variant="ghost" size="sm" onClick={() => onClose()}>Close</Button>
      </div>
      <div className="grid gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wns-agent">Agent</Label>
          <Select value={newSessionAgent} onValueChange={(value) => { if (value) { onAgentChange(value); } }}>
            <SelectTrigger id="wns-agent" data-testid="wns-agent"><SelectValue placeholder="Choose an Agent" /></SelectTrigger>
            <SelectContent>
              {agents.map((a) => (
                <SelectItem key={a.agent_id} value={a.agent_id}>{a.display_name || a.hostname || a.agent_id}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wns-name">Session name</Label>
          <Input id="wns-name" data-testid="wns-name" value={newSessionName} onChange={(e) => onNameChange(e.target.value)} placeholder="fix-2541" disabled={busy} required />
        </div>
      </div>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="wns-cwd">Working directory (optional)</Label>
        <Input id="wns-cwd" data-testid="wns-cwd" value={newSessionCwd} onChange={(e) => onCwdChange(e.target.value)} placeholder="~/workspace/nession" disabled={busy} />
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
        Auto-binds as <strong>active</strong> only after Session creation returns a verified incarnation instance_id.
      </p>
      <div className="flex justify-end">
        <Button type="submit" size="sm" disabled={busy || !newSessionAgent} data-testid="work-new-session-submit">
          {busy ? 'Creating…' : 'Create & Bind Session'}
        </Button>
      </div>
    </form>
  );
}

function CodingAgentDispatchForm({
  sessions,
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
      <div className="grid gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wd-session">Target Session</Label>
          <Select value={selectedSessionId} onValueChange={(value) => { if (value) { onSelectSession(value); } }}>
            <SelectTrigger id="wd-session" data-testid="wd-session"><SelectValue placeholder="Choose a Session" /></SelectTrigger>
            <SelectContent>
              {sessions.map((s) => (
                <SelectItem key={s.session_id} value={s.session_id}>{s.session_name} ({s.agent_id})</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="wd-provider">Provider</Label>
          <Select value={selectedProviderId} onValueChange={(value) => { if (value) { onSelectProvider(value); } }} disabled={providers.length === 0}>
            <SelectTrigger id="wd-provider" data-testid="wd-provider"><SelectValue placeholder="Select provider" /></SelectTrigger>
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
        <Textarea id="wd-prompt" data-testid="wd-prompt" value={prompt} onChange={(e) => onPromptChange(e.target.value)} rows={6} disabled={busy} />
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
          disabled={busy || !selectedSessionId || !confirmed || providers.length === 0}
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
  const { mode, workRef, workTitle, workDescription, agents, sessions, defaultSessionId, defaultAgentId, runtime, onClose } = props;
  const initialSessionId = useMemo(() => defaultSessionId || sessions[0]?.session_id || '', [defaultSessionId, sessions]);
  const [selectedSessionId, setSelectedSessionId] = useState(initialSessionId);
  const [bindState, setBindState] = useState<WorkRelationState>('active');
  const [newSessionAgent, setNewSessionAgent] = useState(defaultAgentId || agents[0]?.agent_id || '');
  const [newSessionName, setNewSessionName] = useState('');
  const [newSessionCwd, setNewSessionCwd] = useState('');
  const [prompt, setPrompt] = useState(() => buildWorkDispatchPrompt({ ref: workRef, title: workTitle, description: workDescription }));
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [receipt, setReceipt] = useState<Receipt>(null);
  const selectedSession = useMemo(() => sessions.find((s) => s.session_id === selectedSessionId) ?? null, [selectedSessionId, sessions]);
  const { providers, selectedProviderId, setSelectedProviderId } = useDispatchProviders(mode, runtime, selectedSession?.agent_id);

  const runBind = async (event: FormEvent) => {
    event.preventDefault();
    if (!selectedSession) { setReceipt({ ok: false, text: 'Select a Session to bind.' }); return; }
    setBusy(true);
    const result = await props.onBindExisting({ session: selectedSession, relationState: bindState });
    setBusy(false);
    setReceipt({ ok: result.ok, text: result.message });
    if (result.ok) { onClose(); }
  };

  const runCreateSession = async (event: FormEvent) => {
    event.preventDefault();
    const trimmed = newSessionName.trim();
    if (!trimmed || !newSessionAgent) { setReceipt({ ok: false, text: 'Agent and Session name are required.' }); return; }
    setBusy(true);
    const result = await props.onCreateAndBindSession({ agentId: newSessionAgent, name: trimmed, workingDir: newSessionCwd.trim() || undefined });
    setBusy(false);
    setReceipt({ ok: result.ok, text: result.message });
    if (result.ok) { onClose(); }
  };

  const runDispatch = async (event: FormEvent) => {
    event.preventDefault();
    const providerId = selectedProviderId || providers[0]?.provider_id || '';
    if (!runtime || !selectedSession || !selectedSession.instance_id || !providerId || !prompt.trim() || !confirmed) {
      setReceipt({ ok: false, text: 'Verify target Session incarnation, provider, prompt, and confirmation checkbox.' });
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
    <div className={cn(WORK_PANEL_CLASS, 'flex flex-col gap-[var(--nession-shell-space-3)]')}>
      {mode === 'bind' ? <BindExistingForm sessions={sessions} selectedSessionId={selectedSessionId} onSelectSession={setSelectedSessionId} bindState={bindState} onBindStateChange={setBindState} busy={busy} onSubmit={(e) => { void runBind(e); }} onClose={onClose} /> : null}
      {mode === 'new-session' ? <NewSessionBindForm agents={agents} newSessionAgent={newSessionAgent} onAgentChange={setNewSessionAgent} newSessionName={newSessionName} onNameChange={setNewSessionName} newSessionCwd={newSessionCwd} onCwdChange={setNewSessionCwd} busy={busy} onSubmit={(e) => { void runCreateSession(e); }} onClose={onClose} /> : null}
      {mode === 'dispatch' ? <CodingAgentDispatchForm sessions={sessions} selectedSessionId={selectedSessionId} onSelectSession={setSelectedSessionId} providers={providers} selectedProviderId={selectedProviderId} onSelectProvider={setSelectedProviderId} prompt={prompt} onPromptChange={(v) => { setPrompt(v); setConfirmed(false); }} confirmed={confirmed} onConfirmedChange={setConfirmed} busy={busy} onSubmit={(e) => { void runDispatch(e); }} onClose={onClose} /> : null}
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
