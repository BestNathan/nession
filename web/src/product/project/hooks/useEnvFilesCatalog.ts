import { useEffect, useState } from 'react';
import { envApi } from '@/capabilities/env';
import type { EnvFileInfo } from '@/types';

/**
 * The global Server ENV catalog for the Project form's optional file refs.
 *
 * Read on open so a file created in the Environment capability is visible
 * without remounting the shell. A failed read is `error`, not an empty
 * catalog: refs must not be reported missing when the catalog could not be
 * read (#3089).
 */
export function useEnvFilesCatalog(isOpen: boolean) {
  const [envFiles, setEnvFiles] = useState<EnvFileInfo[]>([]);
  const [envFilesState, setEnvFilesState] = useState<
    'loading' | 'ready' | 'error'
  >('loading');

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    let active = true;
    setEnvFilesState('loading');
    envApi
      .listEnvFiles()
      .then((response) => {
        if (active) {
          setEnvFiles(response.files);
          setEnvFilesState('ready');
        }
      })
      .catch(() => {
        if (active) {
          setEnvFiles([]);
          setEnvFilesState('error');
        }
      });
    return () => {
      active = false;
    };
  }, [isOpen]);

  return { envFiles, envFilesState };
}
