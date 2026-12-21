import { useEffect, useState } from 'react'
import { usePullRefresh } from '@/platform/refresh'
import type { WorkspaceController, View } from './controller'

export function ChromeFrame({ view, controller }: { view: View; controller: WorkspaceController }) {
  const [visible, setVisible] = useState(!document.hidden)
  const data = view.data
  const epoch = data?.kind === 'chrome-view' ? data.epoch : undefined
  useEffect(() => {
    const changed = () => {
      setVisible(!document.hidden)
      if (document.hidden) {controller.invalidateFrame(view, 'Refresh to view the current document.')}
    }
    document.addEventListener('visibilitychange', changed)
    return () => document.removeEventListener('visibilitychange', changed)
  }, [controller, view])
  const { status } = usePullRefresh({
    context: [view.args.agent_id, view.args.chrome_id, view.args.expected_instance_id, view.args.tab_id, epoch],
    active: visible && epoch !== undefined,
    pull: () => controller.frameAuthorized(view, epoch),
    apply: authorized => {
      if (!authorized) {controller.invalidateFrame(view, 'Tab access or document changed.')}
    },
    policy: { intervalMs: 2000, timeoutMs: 2000, onActivate: true, onForeground: true, onReconnect: true },
  })
  useEffect(() => {
    if (status.error) {controller.invalidateFrame(view, 'Tab authorization is unavailable.')}
  }, [controller, status.error, view])
  if (!visible || status.stale || !status.lastSuccessAt || data?.kind !== 'chrome-view') {return null}
  return <figure><img className="snapshot" src={data.png} width={data.width} height={data.height} alt="Captured browser viewport"
    onError={() => controller.invalidateFrame(view, 'The host could not display the PNG image.')} />
    <figcaption>{data.width} × {data.height} px · Document {epoch}</figcaption></figure>
}
