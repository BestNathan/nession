import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { createMockPluginSurface, type MockPluginSurface } from '@/test/mockPluginSurface';
import { imagesApi } from '../../ImagesPlugin';
import { ImagePullDialog } from '../../components/ImagePullDialog';

const DIGEST_SRC =
  'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const DIGEST_MAN =
  'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const DIGEST_CFG =
  'sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc';
const DIGEST_LYR =
  'sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd';

describe('ImagePullDialog (#4887)', () => {
  let surface: MockPluginSurface;
  let uninstall: () => void;

  beforeEach(() => {
    surface = createMockPluginSurface();
    uninstall = imagesApi.install(surface);
  });

  afterEach(() => {
    uninstall();
  });

  it('inspects metadata and distinguishes Pull only vs Pull and mount', async () => {
    const onPulled = vi.fn();
    const onPullAndMount = vi.fn();
    const onOpenChange = vi.fn();

    render(
      <ImagePullDialog
        open
        onOpenChange={onOpenChange}
        onPulled={onPulled}
        onPullAndMount={onPullAndMount}
      />,
    );

    fireEvent.change(screen.getByTestId('image-pull-reference'), {
      target: { value: 'ghcr.io/bestnathan/nession-toolchain:gh-2.105.0' },
    });
    fireEvent.click(screen.getByTestId('image-pull-resolve'));

    surface.resolveNext('server.image.pull.resolve', {
      success: true,
      resolution: {
        resolution_id: 'res-1',
        reference: 'ghcr.io/bestnathan/nession-toolchain:gh-2.105.0',
        source_registry: 'ghcr.io',
        source_repository: 'bestnathan/nession-toolchain',
        source_digest: DIGEST_SRC,
        source_media_type: 'application/vnd.oci.image.index.v1+json',
        selected_manifest_digest: DIGEST_MAN,
        config_digest: DIGEST_CFG,
        layer_digest: DIGEST_LYR,
        image_kind: 'oci-index-child-erofs',
        platform: 'linux/amd64',
        layer_size: 2048,
        already_present: false,
        suggested_repository: 'bestnathan/nession-toolchain',
        suggested_tag: 'gh-2.105.0',
        existing_tag_digest: null,
      },
      error: null,
      error_kind: null,
    });

    await waitFor(() => {
      expect(screen.getByTestId('image-pull-metadata')).toBeTruthy();
    });

    fireEvent.click(screen.getByTestId('image-pull-submit-only'));
    surface.resolveNext('server.image.pull.submit', {
      success: true,
      operation_id: 'pull-1',
      operation: {
        operation_id: 'pull-1',
        request_id: 'req-1',
        resolution_id: 'res-1',
        reference: 'ghcr.io/bestnathan/nession-toolchain:gh-2.105.0',
        local_repository: 'bestnathan/nession-toolchain',
        local_tag: 'gh-2.105.0',
        phase: 'ready',
        bytes_downloaded: 2048,
        total_bytes: 2048,
        source_digest: DIGEST_SRC,
        manifest_digest: DIGEST_MAN,
        config_digest: DIGEST_CFG,
        layer_digest: DIGEST_LYR,
        platform: 'linux/amd64',
        already_present: false,
        updated_at: 1762300000,
        error: null,
        error_kind: null,
      },
      current_tag_digest: null,
      error: null,
      error_kind: null,
    });

    await waitFor(() => {
      expect(screen.getByText(/Imported into Library\. No mount was created\./)).toBeTruthy();
    });
    expect(onPulled).toHaveBeenCalledTimes(1);
    expect(onPullAndMount).not.toHaveBeenCalled();
  });

  it('rejects unsupported tar-layer format and keeps Pull disabled', async () => {
    render(<ImagePullDialog open onOpenChange={() => {}} />);

    fireEvent.change(screen.getByTestId('image-pull-reference'), {
      target: { value: 'ghcr.io/bestnathan/tar-invalid:latest' },
    });
    fireEvent.click(screen.getByTestId('image-pull-resolve'));

    surface.resolveNext('server.image.pull.resolve', {
      success: false,
      resolution: null,
      error: 'Unsupported format: tar-layer Docker images are rejected',
      error_kind: 'unsupported_format',
    });

    await waitFor(() => {
      expect(screen.getByTestId('image-pull-error')).toBeTruthy();
    });
    expect((screen.getByTestId('image-pull-submit-only') as HTMLButtonElement).disabled).toBe(true);
  });
});
