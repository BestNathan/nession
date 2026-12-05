import { describe, expect, it } from 'vitest';
import {
  breadcrumbsOf,
  childPath,
  parentOf,
  typedParent,
} from '@/product/project/model/directoryPath';
import type { FileEntry } from '@/generated/protocol/core/server-agent-directory-list/v1';

function entry(name: string, fullPath = ''): FileEntry {
  return {
    name,
    path: name,
    full_path: fullPath,
    is_dir: true,
    size: 0,
    modified: 0,
    mime_type: 'inode/directory',
    is_binary: false,
  };
}

describe('typedParent', () => {
  it('splits a partial name from its parent', () => {
    expect(typedParent('/Users/nathan/code/ne')).toEqual({
      parent: '/Users/nathan/code',
      base: 'ne',
    });
  });

  it('keeps the root as an absolute parent', () => {
    expect(typedParent('/us')).toEqual({ parent: '/', base: 'us' });
    expect(typedParent('/')).toEqual({ parent: '/', base: '' });
  });

  it('does not offer suggestions for a relative or empty value', () => {
    expect(typedParent('')).toBeNull();
    expect(typedParent('relative/path')).toEqual({
      parent: 'relative',
      base: 'path',
    });
    expect(typedParent('plain')).toBeNull();
  });
});

describe('parentOf', () => {
  it('walks up without losing the root', () => {
    expect(parentOf('/Users/nathan/code')).toBe('/Users/nathan');
    expect(parentOf('/Users/')).toBe('/');
    expect(parentOf('/')).toBeNull();
    expect(parentOf('')).toBeNull();
  });
});

describe('childPath', () => {
  it('prefers the canonical absolute path the Agent returned', () => {
    expect(childPath('/a', entry('b', '/a/b'))).toBe('/a/b');
  });

  it('joins from the root without a double slash', () => {
    expect(childPath('/', entry('b'))).toBe('/b');
    expect(childPath('/a', entry('b'))).toBe('/a/b');
  });
});

describe('breadcrumbsOf', () => {
  it('lists the root and each segment', () => {
    expect(breadcrumbsOf('/Users/nathan')).toEqual([
      { label: '/', path: '/' },
      { label: 'Users', path: '/Users' },
      { label: 'nathan', path: '/Users/nathan' },
    ]);
  });

  it('has no breadcrumbs for an unset path', () => {
    expect(breadcrumbsOf('')).toEqual([]);
  });
});
