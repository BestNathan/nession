import { describe, expect, it } from 'vitest';
import {
  failedLocationVerification,
  isBlockingLocationKind,
  locationVerificationMessage,
  unchangedLocationVerification,
  verifiedLocationVerification,
} from '@/product/project/model/locationVerification';
import { newProjectLocation } from '@/product/project/model/projectDraft';

const LOCATION = newProjectLocation('agent-a', '/srv/project');

describe('Project location verification (#4869)', () => {
  it('blocks known missing, file and denied paths but not transport uncertainty', () => {
    expect(isBlockingLocationKind('not_found')).toBe(true);
    expect(isBlockingLocationKind('not_a_directory')).toBe(true);
    expect(isBlockingLocationKind('permission_denied')).toBe(true);
    expect(isBlockingLocationKind('offline')).toBe(false);
    expect(isBlockingLocationKind('unsupported')).toBe(false);
    expect(isBlockingLocationKind('timeout')).toBe(false);
    expect(isBlockingLocationKind('failed')).toBe(false);
  });

  it('keeps an unchanged legacy declaration saveable even when its path is gone', () => {
    const verification = failedLocationVerification(
      LOCATION,
      'not_found',
      'not found',
      true,
    );
    expect(verification.status).toBe('unverified');
    expect(verification.kind).toBe('not_found');
    expect(locationVerificationMessage(verification, 'Agent A')).toContain(
      'Unchanged existing declaration',
    );
  });

  it('marks a newly changed missing path invalid', () => {
    const verification = failedLocationVerification(
      LOCATION,
      'not_found',
      'not found',
      false,
    );
    expect(verification.status).toBe('invalid');
    expect(locationVerificationMessage(verification, 'Agent A')).toBe(
      'This directory does not exist on Agent A.',
    );
  });

  it('states that offline and timeout paths remain saveable as unverified', () => {
    expect(locationVerificationMessage(
      failedLocationVerification(LOCATION, 'offline', 'offline', false),
      'Agent A',
    )).toContain('can still be saved');
    expect(locationVerificationMessage(
      failedLocationVerification(LOCATION, 'timeout', 'timeout', false),
      'Agent A',
    )).toContain('can still be saved as unverified');
  });

  it('verifies without inventing a persisted status', () => {
    const verification = verifiedLocationVerification(LOCATION);
    expect(verification.status).toBe('verified');
    expect(locationVerificationMessage(verification, 'Agent A')).toBe(
      'Verified directory on Agent A.',
    );
    expect(unchangedLocationVerification(LOCATION).status).toBe('unverified');
  });
});
