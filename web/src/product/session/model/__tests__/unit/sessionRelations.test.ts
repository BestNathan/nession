import { describe, expect, it } from 'vitest';
import { buildSessionRelations } from '@/product/session/model/sessionRelations';
import type { Session } from '@/types';

function session(
  name: string,
  instance: string | null,
  parent: Session['parent'] = null,
  agent = 'a1',
): Session {
  return {
    session_id: `${agent}:${name}`,
    agent_id: agent,
    session_name: name,
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    instance_id: instance,
    parent,
    last_activity: '2026-01-01T00:00:00Z',
  };
}

const parent = session('parent', '11111111-1111-4111-8111-111111111111');
const child = session('child', '22222222-2222-4222-8222-222222222222', {
  session_id: 'a1:parent',
  instance_id: '11111111-1111-4111-8111-111111111111',
});

describe('buildSessionRelations', () => {
  it('links only an exact address and incarnation', () => {
    const view = buildSessionRelations([parent, child], [], true);
    const relation = view.bySessionId.get('a1:child');
    expect(relation?.parentState).toBe('linked');
    expect(view.rows.map((row) => row.session.session_name)).toEqual([
      'parent',
      'child',
    ]);
    expect(view.rows[1].depth).toBe(1);
  });

  it('never attaches to a same-name replacement', () => {
    const replacement = session(
      'parent',
      '33333333-3333-4333-8333-333333333333',
    );
    const view = buildSessionRelations([replacement, child], [], true);
    expect(view.bySessionId.get('a1:child')?.parentState).toBe('replaced');
    expect(view.rows.map((row) => row.session.session_name)).toEqual([
      'parent',
      'child',
    ]);
    expect(view.rows.every((row) => row.depth === 0)).toBe(true);
  });

  it('keeps a child visible when the parent is missing', () => {
    const view = buildSessionRelations([child], [], true);
    expect(view.bySessionId.get('a1:child')?.parentState).toBe('missing');
    expect(view.rows).toHaveLength(1);
  });

  it('collapses children, and searching re-exposes them', () => {
    const collapsed = buildSessionRelations([parent, child], [], false);
    expect(collapsed.rows.map((row) => row.session.session_name)).toEqual([
      'parent',
    ]);
    const searched = buildSessionRelations([parent, child], [], true);
    expect(searched.rows.map((row) => row.session.session_name)).toEqual([
      'parent',
      'child',
    ]);
  });

  it('breaks a cycle into roots instead of looping', () => {
    const a = session('alpha', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', {
      session_id: 'a1:beta',
      instance_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
    });
    const b = session('beta', 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', {
      session_id: 'a1:alpha',
      instance_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
    });
    const view = buildSessionRelations([a, b], ['a1:alpha', 'a1:beta'], false);
    expect(view.rows).toHaveLength(2);
    expect(view.rows.every((row) => row.depth === 0)).toBe(true);
    expect(view.bySessionId.get('a1:alpha')?.parentState).toBe('cycle');
  });

  it('shows every row in a chain deeper than the indent cap', () => {
    const chain: Session[] = [];
    for (let index = 0; index < 15; index += 1) {
      chain.push(
        session(
          `deep-${index}`,
          null,
          index === 0
            ? null
            : {
                session_id: `a1:deep-${index - 1}`,
                instance_id: `instance-${index - 1}`,
              },
        ),
      );
      chain[chain.length - 1].instance_id = `instance-${index}`;
    }
    const view = buildSessionRelations(chain, chain.map((s) => s.session_id), false);
    expect(view.rows).toHaveLength(15);
    expect(view.rows[view.rows.length - 1]?.depth).toBe(12);
  });

  it('keeps independent Sessions in input order as roots', () => {
    const independent = session('scratch', '44444444-4444-4444-8444-444444444444');
    const view = buildSessionRelations([independent, parent, child], [], true);
    expect(view.rows.map((row) => row.session.session_name)).toEqual([
      'scratch',
      'parent',
      'child',
    ]);
  });
});
