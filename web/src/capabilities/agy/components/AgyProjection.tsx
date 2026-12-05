import { useEffect, useRef, useState } from 'react';
import type { CapabilityState } from '@/product/capability';
import type { AgyStatusResponse } from '@/generated/protocol/agy/status/v1';
import { Badge } from '@/components/ui/badge';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { agyApi } from '../AgyPlugin';

/**
 * Contextual Peek body for the Antigravity CLI (`agy`) capability (#4873 P3).
 *
 * Shows observed availability, version, process liveness, activity, and
 * fail-closed binding state. Zero authentication/login/Profile UI.
 */
export function AgyProjection({
  agentId,
  sessionId,
  state,
}: {
  agentId: string | undefined;
  sessionId: string | undefined;
  state: CapabilityState;
}) {
  const [status, setStatus] = useState<AgyStatusResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const genRef = useRef(0);

  useEffect(() => {
    const gen = ++genRef.current;
    if (!agentId || !sessionId) {
      setStatus(null);
      setLoading(false);
      return;
    }

    setLoading(true);
    void agyApi
      .status({ agent_id: agentId, session_id: sessionId })
      .then((reply) => {
        if (genRef.current === gen) {
          setStatus(reply);
          setLoading(false);
        }
      })
      .catch(() => {
        if (genRef.current === gen) {
          setStatus(null);
          setLoading(false);
        }
      });
  }, [agentId, sessionId]);

  const compat = status?.compatibility;
  const runtime = status?.runtime;
  const binding = status?.binding;

  return (
    <div className={cn('flex flex-col gap-[var(--nession-shell-space-2)] text-foreground', chromeSansRole('caption'))}>
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
        <span className={chromeSansRole('metadata')}>Antigravity CLI (agy)</span>
        <Badge variant="secondary">
          {loading
            ? 'Checking…'
            : compat
              ? `${compat.availability}${compat.version ? ` ${compat.version}` : ''}`
              : state}
        </Badge>
      </div>

      {runtime && (
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)] text-muted-foreground">
          <span>
            Process:{' '}
            <strong className="text-foreground">
              {runtime.process_live ? `live (${runtime.live_process_count})` : 'not running'}
            </strong>
          </span>
          <span>·</span>
          <span>
            Activity: <strong className="text-foreground">{runtime.activity}</strong>
          </span>
          {binding && (
            <>
              <span>·</span>
              <span>
                Binding: <strong className="text-foreground">{binding.state}</strong>
              </span>
            </>
          )}
        </div>
      )}

      {compat?.safe_error && <p className="text-destructive break-words">{compat.safe_error}</p>}

      <p className="text-muted-foreground">
        Read-only native observation. Authentication remains user-owned in the Session Terminal.
      </p>
    </div>
  );
}
