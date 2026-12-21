import { ChromeFrame } from './ChromeFrame'
import { ChromeContent } from './ChromeContent'
import { chromeTitles, isChromeEntry } from './chrome'
import { Button } from '@/components/ui/button'
import { AgentRegistryView } from '@/product/agent/components/AgentRegistryView'
import { SessionInventoryView } from '@/product/session/components/SessionInventoryView'
import { SessionSnapshotView } from '@/product/session/components/SessionSnapshotView'
import type { WorkspaceController, View } from './controller'

type Actions = WorkspaceController

function viewTitle(view: View) {
  return isChromeEntry(view.kind) ? chromeTitles[view.kind] : view.kind === 'agent-list' ? 'Agents' : view.kind === 'session-list' ? 'Sessions' : String(view.args.name ?? 'Session Capture')
}

export function Workspace({ view, actions, canBack, display }: { view: View; actions: Actions; canBack: boolean; display?: { expanded: boolean; toggle: () => void } }) {
  const title = viewTitle(view)
  const scope = typeof view.args.agent_id === 'string' ? view.args.agent_id : undefined
  const data = view.data
  return <main className="mcp-workspace">
    <header className="row">
      {canBack && <Button variant="ghost" size="sm" onClick={() => actions.back()}>Back</Button>}
      <div className="heading"><h1>{title}</h1>{scope && <p className="secondary">{scope}</p>}</div>
      {display && <Button variant="ghost" size="sm" onClick={() => display.toggle()}>{display.expanded ? 'Compact' : 'Expand'}</Button>}
      <Button variant="outline" size="sm" disabled={view.pending || view.stopped || (view.kind !== 'agent-list' && !scope)} onClick={() => actions.refresh()}>Refresh</Button>
    </header>
    {view.pending && <p role="status">{data ? 'Refreshing…' : 'Loading…'}</p>}
    {view.error && <p role="alert" className="problem">{data ? 'Showing stale data. ' : ''}{view.stopped ? 'Session identity changed or is unavailable. Select a current Session in its Agent list. ' : ''}{view.error}</p>}
    {view.kind === 'chrome-view' && data && <ChromeFrame key={String(view.args.tab_id)} view={view} controller={actions} />}
    {data && <ChromeContent data={data} navigate={(kind, args) => actions.navigate(kind, args)} />}
    {data?.kind === 'agent-list' && <AgentRegistryView agents={data.agents} openSessions={agentId => actions.navigate('session-list', { agent_id: agentId })} />}
    {data?.kind === 'session-list' && <SessionInventoryView key={scope} items={data.sessions} stale={data.stale_agents.length > 0} agentId={scope} openCapture={(name, instance) => actions.navigate('session-capture', { agent_id: scope, name, expected_instance_id: instance, mode: 'both' })} />}
    {data?.kind === 'session-capture' && <SessionSnapshotView key={String(view.args.expected_instance_id)} capture={data.capture} png={data.png} refresh={history => actions.refresh(history)} pending={view.pending} stopped={view.stopped} />}
  </main>
}
