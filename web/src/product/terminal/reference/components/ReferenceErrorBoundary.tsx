import { Component, type ErrorInfo, type ReactNode } from 'react';
import { Button } from '@/components/ui/button';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';

interface Props {
  capabilityId: string;
  onError?: (error: Error) => void;
  onBack: () => void;
  onClose: () => void;
  children: ReactNode;
}

interface State {
  error: Error | null;
}

/**
 * Per-view error boundary owned by Nession's Reference host (#4877 SC-08).
 * A throwing plugin View never crashes sibling capabilities or the Terminal.
 */
export class ReferenceErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    void info;
    this.props.onError?.(error);
  }

  componentDidUpdate(prevProps: Props): void {
    if (prevProps.capabilityId !== this.props.capabilityId && this.state.error) {
      this.setState({ error: null });
    }
  }

  render(): ReactNode {
    if (!this.state.error) {
      return this.props.children;
    }
    return (
      <div
        role="alert"
        data-testid="terminal-reference-error-boundary"
        className="flex flex-col gap-[var(--nession-shell-space-2)] p-[var(--nession-shell-space-2)]"
      >
        <p className={cn('text-foreground', chromeSansRole('primary'))}>
          Unable to render {this.props.capabilityId}
        </p>
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          This capability view encountered an error. Other capabilities remain available.
        </p>
        <div className="flex gap-[var(--nession-shell-space-2)]">
          <Button type="button" size="sm" variant="outline" onClick={this.props.onBack}>
            Back to choices
          </Button>
          <Button type="button" size="sm" variant="ghost" onClick={this.props.onClose}>
            Close
          </Button>
        </div>
      </div>
    );
  }
}
