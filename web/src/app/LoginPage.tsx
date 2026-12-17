import { useState } from 'react';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Checkbox } from '@/components/ui/checkbox';
import { LoginConnectionBadge } from '@/app/LoginConnectionBadge';
import { getRememberPreference, setRememberPreference } from './auth';
import type { ConnectionState } from '@/platform/socket';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';

interface LoginPageProps {
  connectionStatus: ConnectionState;
  serverUrl: string;
  setServerUrl: (url: string) => void;
  authToken: string;
  setAuthToken: (token: string) => void;
  onConnect: (remember: boolean) => void;
  onDisconnect: () => void;
}

const HELPER_TEXT: Record<ConnectionState, string> = {
  disconnected: 'Enter your auth token and click Connect to establish a WebSocket connection to the server.',
  connecting: 'Establishing connection to the server...',
  reconnecting: 'Connection lost — reconnecting to the server...',
  connected: '',
};

const FEATURES = [
  'Real-time dashboard with agents and sessions overview',
  'WebSocket connection management with auto-reconnect',
  'P2P and relay terminal session support',
  'Live agent and session updates via events',
  'Full-screen terminal with xterm.js',
  'Mobile-responsive dark theme UI',
];

export function LoginPage({
  connectionStatus,
  serverUrl,
  setServerUrl,
  authToken,
  setAuthToken,
  onConnect,
  onDisconnect,
}: LoginPageProps) {
  const isConnecting = connectionStatus !== 'disconnected';
  const [remember, setRemember] = useState(getRememberPreference());

  return (
    <div className="min-h-full flex flex-col items-center justify-center p-[var(--nession-shell-space-4)]">
      <h1 className={cn('mb-[var(--nession-shell-space-2)]', chromeSansRole('title'))}>Nession</h1>
      <p className={cn('text-muted-foreground mb-[calc(2*var(--nession-shell-space-4))]', chromeSansRole('secondary'))}>Distributed tmux Agent</p>

      <Card className="w-full max-w-md mb-[var(--nession-shell-space-5)]">
        <CardHeader>
          <CardTitle>Connect to Server</CardTitle>
        </CardHeader>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (!isConnecting) { onConnect(remember); }
          }}
        >
          <CardContent className="flex flex-col gap-[var(--nession-shell-space-4)]">
            <LoginConnectionBadge status={connectionStatus} />

            <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
              <Label htmlFor="serverUrl">Server URL</Label>
              <Input
                id="serverUrl"
                type="text"
                value={serverUrl}
                onChange={(e) => setServerUrl(e.target.value)}
                disabled={isConnecting}
                placeholder="ws://localhost:19090/ws"
              />
            </div>

            <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
              <Label htmlFor="authToken">Auth Token</Label>
              <Input
                id="authToken"
                type="password"
                value={authToken}
                onChange={(e) => setAuthToken(e.target.value)}
                disabled={isConnecting}
                placeholder="Enter your auth token"
              />
            </div>

            <div className="flex items-center gap-[var(--nession-shell-space-2)]">
              <Checkbox
                id="remember"
                checked={remember}
                onCheckedChange={(checked) => {
                  const value = checked === true;
                  setRemember(value);
                  setRememberPreference(value);
                }}
                disabled={isConnecting}
              />
              <label
                htmlFor="remember"
                className={cn('text-muted-foreground cursor-pointer', chromeSansRole('body'))}
              >
                Remember me
              </label>
            </div>

            <div className="flex gap-[var(--nession-shell-space-2)]">
              <Button type="submit" disabled={isConnecting} className="flex-1">
                Connect
              </Button>
              <Button
                type="button"
                onClick={onDisconnect}
                disabled={connectionStatus === 'disconnected'}
                variant="destructive"
                className="flex-1"
              >
                Disconnect
              </Button>
            </div>

            <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>{HELPER_TEXT[connectionStatus]}</p>
          </CardContent>
        </form>
      </Card>

      <Card data-testid="features-card" className="hidden md:block w-full max-w-md">
        <CardHeader>
          <CardTitle>Features</CardTitle>
        </CardHeader>
        <CardContent>
          <ul className={cn('gap-[var(--nession-shell-space-2)]', chromeSansRole('body'))}>
            {FEATURES.map((f) => (
              <li key={f} className="flex items-start gap-[var(--nession-shell-space-2)]">
                <span className="text-muted-foreground flex-shrink-0">&#10003;</span>
                {f}
              </li>
            ))}
          </ul>
        </CardContent>
      </Card>
    </div>
  );
}
