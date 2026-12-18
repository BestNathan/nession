import { useState } from 'react'
import { Button } from '@/components/ui/button'
import type { SessionInventoryItem } from '../observationTypes'

function sessionTitle(session: SessionInventoryItem) {
  return session.metadata?.summary?.title || session.name
}

export function SessionInventoryView({ items, stale, openCapture, agentId }: { items: SessionInventoryItem[]; stale: boolean; openCapture: (name: string, instance: string) => void; agentId?: string }) {
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState('all')
  const [sort, setSort] = useState('asc')
  const sessions = items.filter(session => {
    const searchable = [sessionTitle(session), session.name, session.foreground_command, session.project_id, ...(session.metadata?.summary?.tags ?? [])]
    return searchable.join(' ').toLowerCase().includes(query.toLowerCase()) &&
      (filter === 'all' || Boolean(session.attached_clients) === (filter === 'attached'))
  }).sort((a, b) => sessionTitle(a).localeCompare(sessionTitle(b)) * (sort === 'asc' ? 1 : -1))
  return <>
    {stale && <p role="alert">Agent unavailable. Session inventory may be stale or incomplete.</p>}
    <div className="toolbar">
      <input type="search" aria-label="Search Sessions" placeholder="Search Sessions" value={query} onChange={event => setQuery(event.target.value)} />
      <select aria-label="Attachment filter" value={filter} onChange={event => setFilter(event.target.value)}>
        <option value="all">All Sessions</option><option value="attached">With attached clients</option><option value="detached">Without attached clients</option>
      </select>
      <select aria-label="Sort Sessions" value={sort} onChange={event => setSort(event.target.value)}>
        <option value="asc">Name A–Z</option><option value="desc">Name Z–A</option>
      </select>
    </div>
    {!sessions.length && <p>{items.length ? 'No Sessions match these filters.' : stale ? 'Live inventory unavailable.' : 'No Sessions on this Agent.'}</p>}
    <ul className="rows">{sessions.map(session => {
      const exact = typeof agentId === 'string' && session.instance_id && session.session_id === `${agentId}:${session.name}`
      return <li key={session.session_id}>
        <div className="row">
          <div><strong>{sessionTitle(session)}</strong><p className="secondary">{session.name} · {session.window_count} windows · {session.attached_clients} attached clients</p></div>
          <Button variant="outline" size="sm" disabled={!exact || stale} onClick={() => { if (exact && session.instance_id) { openCapture(session.name, session.instance_id) } }}>Open capture</Button>
        </div>
        <p className="secondary">{session.foreground_command || 'Command unavailable'} · {session.project_id === undefined ? 'Project unknown' : session.project_id ?? 'No project'} · {session.metadata?.state === 'available' ? session.metadata.summary?.tags.join(', ') || 'No tags' : 'Metadata unavailable'}</p>
        {!exact && <p className="secondary">Session identity unavailable for capture</p>}
      </li>
    })}</ul>
  </>
}
