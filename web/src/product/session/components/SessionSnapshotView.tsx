import { useState } from 'react'
import { Button } from '@/components/ui/button'
import type { SessionSnapshot } from '../observationTypes'

export function SessionSnapshotView({ capture, png, refresh, pending, stopped }: { capture: SessionSnapshot; png?: string; refresh: (history: number) => void; pending: boolean; stopped?: boolean }) {
  const [tab, setTab] = useState(png ? 'screen' : 'text')
  const showImage = png && (tab === 'screen' || !capture.text)
  return <>
    <p className="secondary">{capture.cols} columns × {capture.rows} rows · Captured {capture.captured_at}</p>
    <div className="toolbar">
      <Button variant="outline" size="sm" aria-pressed={Boolean(showImage)} disabled={!png} onClick={() => setTab('screen')}>Screen</Button>
      <Button variant="outline" size="sm" aria-pressed={!showImage && Boolean(capture.text)} disabled={!capture.text} onClick={() => setTab('text')}>Text</Button>
    </div>
    {!png && <p className="secondary">Screen image unavailable in this result.</p>}
    {!capture.text && <p className="secondary">Text unavailable in this result.</p>}
    {showImage ? <img className="snapshot" src={png} alt="Terminal snapshot" /> : capture.text && <pre>{capture.text.screen}</pre>}
    {capture.text && <details>
      <summary>Earlier output</summary>
      {capture.text.history_omitted ? <p>History unavailable on the alternate screen.</p> : <>
        <pre>{capture.text.history || 'No history returned.'}</pre>
        {capture.history_truncated && <p>Earlier rows omitted.</p>}
        <Button variant="outline" size="sm" disabled={pending || stopped} onClick={() => refresh(200)}>Load last 200 lines</Button>
      </>}
    </details>}
    <p className="secondary">{capture.cursor?.known ? `Cursor row ${capture.cursor.row + 1}, column ${capture.cursor.col + 1}` : 'Cursor position unavailable'}</p>
  </>
}
