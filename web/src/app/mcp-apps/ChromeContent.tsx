import { Button } from '@/components/ui/button'
import type { WorkspaceController } from './controller'
import type { Data } from './types'

function formatAllowlistSummary(enabled: boolean, domains: readonly string[]): string {
  if (!enabled) {return 'off (all http/https domains allowed)'}
  return domains.length > 0 ? `${domains.length} allowed` : 'enabled (empty — blocked)'
}

function ChromeAuthSummary({ data, navigate }: { data: Extract<Data, { kind: 'chrome-auth' }>; navigate: WorkspaceController['navigate'] }) {
  const status = data.status
  const rc = status.remote_control
  const readiness = rc?.readiness ?? (status.outcome === 'unsupported' ? 'unsupported' : status.outcome)
  const allowlistEnabled = rc?.domain_allowlist_enabled ?? false
  const allowedDomains = rc?.allowed_domains ?? []
  return <div>
    <p>Readiness: {readiness}{status.error ? ` (${status.error})` : ''}</p>
    {rc && <p className="secondary">Default profile: {rc.default_profile ? 'yes' : 'no'} · Owned background tabs: {rc.owned_tab_count}</p>}
    {rc && <p className="secondary">Domain allowlist: {formatAllowlistSummary(allowlistEnabled, allowedDomains)}</p>}
    {rc && allowlistEnabled && allowedDomains.length > 0 && <ul className="rows">{allowedDomains.map(domain => <li key={domain} className="row">
      <span>{domain}</span>
    </li>)}</ul>}
    {status.instance_id && readiness === 'ready' && <Button variant="outline"
      onClick={() => navigate('chrome-tabs', { agent_id: data.agent, chrome_id: status.chrome_id, expected_instance_id: status.instance_id })}>Open tabs</Button>}
  </div>
}

export function ChromeContent({ data, navigate }: { data: Data; navigate: WorkspaceController['navigate'] }) {
  if (data.kind === 'chrome-auth') {
    return <ChromeAuthSummary data={data} navigate={navigate} />
  }
  if (data.kind === 'chrome-list') {
    if (!data.instances.length) {return <p>No Chrome instances.</p>}
    return <ul className="rows">{data.instances.map(instance => <li key={instance.chrome_id} className="row">
      <span>{instance.display_name} · {instance.connection}</span>
      <Button variant="outline" disabled={!instance.instance_id || instance.connection !== 'connected'}
        onClick={() => navigate('chrome-tabs', { agent_id: data.agent, chrome_id: instance.chrome_id, expected_instance_id: instance.instance_id })}>Open tabs</Button>
    </li>)}</ul>
  }
  if (data.kind !== 'chrome-tabs') {return null}
  if (!data.tabs.length) {return <p>No authorized tabs.</p>}
  return <ul className="rows">{data.tabs.map(tab => <li key={tab.handle.tab_id} className="row">
    <span>{tab.title || tab.origin} · {tab.access === 'interactive' ? 'Interactive grant' : 'Read only'}</span>
    <Button variant="outline" onClick={() => navigate('chrome-view', { agent_id: data.agent, chrome_id: tab.handle.chrome_id,
      expected_instance_id: tab.handle.instance_id, tab_id: tab.handle.tab_id, document_epoch: tab.document_epoch })}>View tab</Button>
  </li>)}</ul>
}
