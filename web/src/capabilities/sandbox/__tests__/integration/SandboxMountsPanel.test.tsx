import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { createMockPluginSurface, type MockPluginSurface } from '@/test/mockPluginSurface';
import { sandboxApi } from '../../SandboxPlugin';
import { imagesApi } from '@/capabilities/images';
import { SandboxImagesPanel } from '../../components/SandboxImagesPanel';

const DIGEST_A =
  'sha256:1111111111111111111111111111111111111111111111111111111111111111';
const DIGEST_B =
  'sha256:2222222222222222222222222222222222222222222222222222222222222222';

describe('SandboxMountsPanel (#4887)', () => {
  let surface: MockPluginSurface;
  let uninstallSandbox: () => void;
  let uninstallImages: () => void;

  beforeEach(() => {
    surface = createMockPluginSurface();
    uninstallSandbox = sandboxApi.install(surface);
    uninstallImages = imagesApi.install(surface);
  });

  afterEach(() => {
    uninstallSandbox();
    uninstallImages();
  });

  it('displays manual, sandbox, and capability uses with manual-only release', async () => {
    render(<SandboxImagesPanel experience="web" sessionId="agent-1:sess-a" />);

    surface.resolveNext('server.image.library.list', {
      entries: [],
      total: 0,
      next_offset: null,
    });
    surface.resolveNext('server.image.build.list', {
      builds: [],
      total: 0,
      next_offset: null,
    });
    surface.resolveNext('server.session.image.mounts', {
      success: true,
      session_instance_id: 'inst-1',
      observed_at: 1762300000,
      completeness: 'complete',
      uses: [
        {
          mount_id: 'mnt-manual-1',
          consumer_id: 'manual:inst-1:mnt-manual-1',
          image_digest: DIGEST_A,
          resolved_manifest_digest: DIGEST_A,
          mount_digest: DIGEST_A,
          generation: 'gen-1',
          source: 'manual',
          role: 'directory',
          execution_id: null,
          capability_id: null,
          physical_path: '/var/lib/nession/erofs-mounts/111111111111',
          access_path: '/var/lib/nession/session-mounts/inst-1/tools',
          target: 'tools',
          access_scope: 'native_host',
          accessibility: 'verified',
          state: 'mounted',
          mounted: true,
          read_only: true,
          consumer_count: 2,
          can_release: true,
          reason: null,
        },
        {
          mount_id: 'cap-1',
          consumer_id: 'capability:inst-1:cap-1',
          image_digest: DIGEST_B,
          resolved_manifest_digest: null,
          mount_digest: DIGEST_B,
          generation: 'gen-2',
          source: 'capability',
          role: 'toolchain',
          execution_id: null,
          capability_id: 'generic-tool',
          physical_path: '/var/lib/nession/erofs-mounts/222222222222',
          access_path: '/var/lib/nession/erofs-mounts/222222222222',
          target: null,
          access_scope: 'native_host',
          accessibility: 'verified',
          state: 'mounted',
          mounted: true,
          read_only: true,
          consumer_count: 1,
          can_release: false,
          reason: null,
        },
      ],
      error: null,
      error_kind: null,
    });

    fireEvent.click(screen.getByTestId('images-section-mounts'));

    await waitFor(() => {
      expect(screen.getAllByTestId('sandbox-mount-row')).toHaveLength(2);
    });
    expect(screen.getByText(/Shared \(2 active leases\)/)).toBeTruthy();
    // Only the manual mount has a Release button
    expect(screen.getAllByTestId('sandbox-mount-release')).toHaveLength(1);

    fireEvent.click(screen.getByTestId('sandbox-mount-release'));
    expect(screen.getByTestId('sandbox-mount-release-dialog')).toBeTruthy();
    expect(screen.getByText(/1 other active consumer\(s\) share the physical mount/)).toBeTruthy();
  });

  it('distinguishes offline error from empty state', async () => {
    render(<SandboxImagesPanel experience="web" sessionId="agent-1:sess-offline" />);

    surface.resolveNext('server.image.library.list', {
      entries: [],
      total: 0,
      next_offset: null,
    });
    surface.resolveNext('server.image.build.list', {
      builds: [],
      total: 0,
      next_offset: null,
    });
    surface.resolveNext('server.session.image.mounts', {
      success: false,
      session_instance_id: null,
      observed_at: 1762300000,
      completeness: 'unavailable',
      uses: [],
      error: 'Agent is offline',
      error_kind: 'unavailable',
    });

    fireEvent.click(screen.getByTestId('images-section-mounts'));

    await waitFor(() => {
      expect(screen.getByTestId('sandbox-mounts-error')).toBeTruthy();
    });
    expect(screen.queryByTestId('sandbox-mounts-empty')).toBeNull();
  });
});
