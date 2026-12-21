import { Button } from '@/components/ui/button'
import type { WorkspaceController } from './controller'
import type { Data } from './types'

export function ChromeContent({ data, navigate }: { data: Data; navigate: WorkspaceController['navigate'] }) {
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
