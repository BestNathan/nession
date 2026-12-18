import { useState } from 'react';
import {
  ChevronDown, ChevronUp, Globe, Play, Plus, RefreshCw, Square, Trash2, Unplug,
} from 'lucide-react';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent,
  AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '@/components/ui/alert-dialog';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import type { Agent } from '@/types';
import type { ChromeInstanceView } from '../contracts';
import { allowedLifecycleOperations, isExternalInstance } from '../model';
import {
  CHROME_BTN_ICON_SM, CHROME_BTN_SM, CHROME_GAP_1, CHROME_GAP_2, CHROME_ICON_SM,
  CHROME_PAD_BAR, CHROME_PAD_COMPACT, CHROME_PAD_ROW, CHROME_RADIUS_CONTROL,
  CHROME_TEXT_CAPTION, CHROME_TEXT_METADATA, CHROME_TEXT_PRIMARY,
} from './chromeStyles';

export interface ChromeInstanceBarProps {
  activeAgentId: string | null;
  chromeAgents: readonly Agent[];
  instances: readonly ChromeInstanceView[];
  selectedInstance: ChromeInstanceView | null;
  instanceReplaced: boolean;
  busy: boolean;
  onSelectAgent: (agentId: string) => void;
  onSelectInstance: (instance: ChromeInstanceView) => void;
  onAcceptReplaced: () => void;
  onRefresh: () => void;
  onOpenCreate: () => void;
  onStart: (instance: ChromeInstanceView) => void;
  onStop: (instance: ChromeInstanceView) => void;
  onDelete: (instance: ChromeInstanceView, confirmPurge: boolean) => void;
  onDisconnect: (instance: ChromeInstanceView) => void;
}

function InstanceLifecycleButtons({
  instance, busy, onStart, onStop, onDisconnect, onRequestDelete,
}: {
  instance: ChromeInstanceView;
  busy: boolean;
  onStart: (inst: ChromeInstanceView) => void;
  onStop: (inst: ChromeInstanceView) => void;
  onDisconnect: (inst: ChromeInstanceView) => void;
  onRequestDelete: (inst: ChromeInstanceView) => void;
}) {
  const ops = allowedLifecycleOperations(instance);
  return (
    <>
      {ops.includes('start') ? (
        <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} data-testid="chrome-instance-start-btn" disabled={busy} onClick={() => onStart(instance)}>
          <Play className={CHROME_ICON_SM} /> Start
        </Button>
      ) : null}
      {ops.includes('stop') ? (
        <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} data-testid="chrome-instance-stop-btn" disabled={busy} onClick={() => onStop(instance)}>
          <Square className={CHROME_ICON_SM} /> Stop
        </Button>
      ) : null}
      {ops.includes('disconnect') ? (
        <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} data-testid="chrome-instance-disconnect-btn" disabled={busy} onClick={() => onDisconnect(instance)}>
          <Unplug className={CHROME_ICON_SM} /> Disconnect
        </Button>
      ) : null}
      {ops.includes('delete') && !isExternalInstance(instance) ? (
        <Button type="button" variant="ghost" size="icon" className={cn(CHROME_BTN_ICON_SM, 'text-destructive hover:text-destructive')} aria-label="Delete managed Chrome instance" data-testid="chrome-instance-delete-btn" disabled={busy} onClick={() => onRequestDelete(instance)}>
          <Trash2 className={CHROME_ICON_SM} />
        </Button>
      ) : null}
    </>
  );
}

function InstanceDropdownList({
  instances, selectedChromeId, onPick,
}: {
  instances: readonly ChromeInstanceView[];
  selectedChromeId: string | null;
  onPick: (inst: ChromeInstanceView) => void;
}) {
  return (
    <div data-testid="chrome-instance-list" className={cn('flex flex-col border-t border-border bg-background/70', CHROME_GAP_1, CHROME_PAD_ROW)}>
      {instances.length === 0 ? (
        <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
          No Chrome instances registered on this Agent yet. Create a managed instance or pair a local Chrome browser with the Nession Chrome extension.
        </p>
      ) : (
        instances.map((inst) => (
          <button
            key={inst.chrome_id}
            type="button"
            data-testid={`chrome-instance-item-${inst.chrome_id}`}
            onClick={() => onPick(inst)}
            className={cn(
              'flex w-full items-center justify-between border text-left transition-colors',
              CHROME_GAP_2, CHROME_PAD_COMPACT, CHROME_RADIUS_CONTROL, CHROME_TEXT_METADATA,
              inst.chrome_id === selectedChromeId ? 'border-border bg-accent text-accent-foreground' : 'border-transparent hover:bg-muted/60',
            )}
          >
            <div className="min-w-0">
              <p className={cn('truncate text-foreground', CHROME_TEXT_PRIMARY)}>{inst.display_name}</p>
              <p className={cn('truncate text-muted-foreground', CHROME_TEXT_CAPTION)}>
                {inst.ownership} · {inst.mode} · {inst.persistence} · {inst.lifecycle} / {inst.connection}
              </p>
            </div>
            <Badge variant="outline" className="shrink-0">{inst.shared_tabs.length} tabs</Badge>
          </button>
        ))
      )}
    </div>
  );
}

export function ChromeInstanceBar(props: ChromeInstanceBarProps) {
  const { activeAgentId, chromeAgents, instances, selectedInstance, instanceReplaced, busy } = props;
  const [expanded, setExpanded] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<ChromeInstanceView | null>(null);

  return (
    <>
      <div data-testid="chrome-instance-bar" className="shrink-0 border-b border-border bg-card">
        <div className={cn('flex flex-wrap items-center justify-between', CHROME_GAP_2, CHROME_PAD_BAR)}>
          <div className={cn('flex min-w-0 flex-wrap items-center', CHROME_GAP_2)}>
            {chromeAgents.length > 1 && activeAgentId ? (
              <Select value={activeAgentId} onValueChange={(v) => { if (v) { props.onSelectAgent(v); } }}>
                <SelectTrigger data-testid="chrome-agent-select" className={cn(CHROME_BTN_SM, CHROME_TEXT_METADATA)} aria-label="Select Chrome Agent">
                  <SelectValue placeholder="Agent" />
                </SelectTrigger>
                <SelectContent>
                  {chromeAgents.map((agent) => (
                    <SelectItem key={agent.agent_id} value={agent.agent_id} className={CHROME_TEXT_METADATA}>
                      {agent.display_name || agent.hostname || agent.agent_id}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            ) : null}

            <Button type="button" variant="ghost" size="sm" className={cn(CHROME_BTN_SM, CHROME_GAP_1, CHROME_TEXT_PRIMARY)} data-testid="chrome-instance-toggle" aria-expanded={expanded} onClick={() => setExpanded((v) => !v)}>
              <Globe className={CHROME_ICON_SM} />
              <span className="truncate">{selectedInstance ? selectedInstance.display_name : 'No Chrome selected'}</span>
              {selectedInstance ? <Badge variant="outline" className="capitalize">{selectedInstance.ownership}</Badge> : null}
              {expanded ? <ChevronUp className={CHROME_ICON_SM} /> : <ChevronDown className={CHROME_ICON_SM} />}
            </Button>

            {selectedInstance ? (
              <span className={cn('hidden text-muted-foreground md:inline', CHROME_TEXT_METADATA)}>
                {selectedInstance.mode} · {selectedInstance.persistence} · {selectedInstance.connection}
              </span>
            ) : null}
          </div>

          <div className={cn('flex items-center', CHROME_GAP_1)}>
            {selectedInstance ? (
              <InstanceLifecycleButtons instance={selectedInstance} busy={busy} onStart={props.onStart} onStop={props.onStop} onDisconnect={props.onDisconnect} onRequestDelete={setDeleteTarget} />
            ) : null}
            <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} data-testid="chrome-new-instance-btn" disabled={busy} onClick={() => props.onOpenCreate()}>
              <Plus className={CHROME_ICON_SM} /> New
            </Button>
            <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_SM} aria-label="Refresh Chrome instances" data-testid="chrome-refresh-instances-btn" disabled={busy} onClick={() => props.onRefresh()}>
              <RefreshCw className={CHROME_ICON_SM} />
            </Button>
          </div>
        </div>

        {instanceReplaced && selectedInstance ? (
          <div role="alert" data-testid="chrome-instance-replaced-banner" className={cn('flex items-center justify-between border-t border-border bg-muted/60', CHROME_GAP_2, CHROME_PAD_BAR, CHROME_TEXT_METADATA)}>
            <span>Instance <strong>{selectedInstance.display_name}</strong> restarted with a new generation. Nession will not silently retarget your previous tab.</span>
            <Button type="button" variant="default" size="sm" className={CHROME_BTN_SM} data-testid="chrome-accept-replaced-btn" onClick={() => props.onAcceptReplaced()}>Switch to new generation</Button>
          </div>
        ) : null}

        {expanded ? (
          <InstanceDropdownList
            instances={instances}
            selectedChromeId={selectedInstance?.chrome_id ?? null}
            onPick={(inst) => { props.onSelectInstance(inst); setExpanded(false); }}
          />
        ) : null}
      </div>

      <AlertDialog open={deleteTarget !== null} onOpenChange={(open) => { if (!open) { setDeleteTarget(null); } }}>
        <AlertDialogContent data-testid="chrome-delete-confirm">
          <AlertDialogHeader>
            <AlertDialogTitle>Delete managed Chrome instance?</AlertDialogTitle>
            <AlertDialogDescription>
              {deleteTarget?.persistence === 'persistent'
                ? `This will delete "${deleteTarget.display_name}" and permanently purge its persistent profile directory.`
                : `This will stop and delete the ephemeral managed instance "${deleteTarget?.display_name ?? ''}".`}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction data-testid="chrome-delete-confirm-btn" onClick={() => { if (deleteTarget) { props.onDelete(deleteTarget, deleteTarget.persistence === 'persistent'); setDeleteTarget(null); } }}>
              {deleteTarget?.persistence === 'persistent' ? 'Delete & purge profile' : 'Delete'}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
