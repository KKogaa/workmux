import { describe, expect, test } from 'bun:test';
import { cardText, groupAgents } from '../src/web/assets/agents-view.js';

const NOW = Date.parse('2026-01-02T12:00:00Z');

const agent = (pane_id: string, fields: object = {}) => ({
  pane_id,
  project: 'shop',
  worktree: `feat-${pane_id}`,
  status: 'working',
  stale: false,
  elapsed_secs: 60,
  role: 'worker',
  item: '#1',
  runtime: 'claude · opus',
  agent_kind: 'claude',
  summary: 'Adding the coupon field.',
  codemaxxing: false,
  remote_name: null,
  ...fields,
});

const names = (agents: object[]) =>
  groupAgents(agents).map((group) => [group.name, group.agents.map((entry: { pane_id: string }) => entry.pane_id)]);

const text = (entry: ReturnType<typeof agent>, others: object[] = []) => {
  const agents = [entry, ...others];
  const group = groupAgents([entry])[0];
  return cardText(entry, { agents, group, listAt: NOW - 120_000, now: NOW });
};

describe('groups', () => {
  test('agents that need an answer come first and every agent appears once', () => {
    const agents = [
      agent('a', { status: 'done' }),
      agent('b'),
      agent('c', { status: 'check' }),
      agent('d', { status: 'unknown' }),
      agent('e', { status: 'waiting' }),
      agent('f', { status: 'done', stale: true }),
    ];
    expect(names(agents)).toEqual([
      ['Needs you', ['c', 'e']],
      ['Working', ['b']],
      ['Done', ['a', 'd']],
      ['Stale', ['f']],
    ]);
  });

  test('there are no groups without agents', () => {
    expect(names([])).toEqual([]);
    expect(names([agent('a')])).toEqual([['Working', ['a']]]);
  });

  const collapsed = (agents: object[]) => groupAgents(agents).filter((group) => group.collapsed).map((group) => group.name);
  const crowd = (count: number) => Array.from({ length: count }, (_, index) => agent(String(index), { status: index ? 'working' : 'done' }));

  test('done folds only past eight active agents, stale always', () => {
    const stale = agent('old', { stale: true });
    expect(collapsed([...crowd(8), stale])).toEqual(['Stale']);
    expect(collapsed([...crowd(9), stale])).toEqual(['Done', 'Stale']);
  });
});

describe('card text', () => {
  test('leaves role, item and runtime to the detail view', () => {
    expect(text(agent('a'))).toEqual({ project: 'shop', worktree: 'feat-a', state: '3m', summary: 'Adding the coupon field.' });
  });

  test('names the status only when the group heading does not say it', () => {
    expect(text(agent('a', { status: 'waiting' })).state).toBe('3m');
    expect(text(agent('a', { status: 'check' })).state).toBe('check · 3m');
    expect(text(agent('a', { status: 'unknown', elapsed_secs: null })).state).toBe('unknown');
    expect(text(agent('a', { stale: true })).state).toBe('working · 3m');
  });

  test('marks codemaxxing agents', () => {
    expect(text(agent('a', { codemaxxing: true })).state).toBe('⚡ 3m');
  });

  test('tells apart agents that share a worktree', () => {
    const twin = agent('b', { worktree: 'feat-a' });
    expect(text(agent('a', { remote_name: 'box' }), [twin]).state).toBe('worker · @box · 3m');
    expect(text(agent('a', { role: null }), [twin]).state).toBe('claude · 3m');
  });
});
