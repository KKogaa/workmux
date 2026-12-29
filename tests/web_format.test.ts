import { describe, expect, test } from 'bun:test';
import { botFromHash, needsYou, paneFromHash, relativeTime, statusLabel, TABS, tabFromHash } from '../src/web/assets/format.js';

const NOW = Date.parse('2026-01-02T12:00:00Z');

describe('hash routes', () => {
  test('reads a known tab and ignores the rest', () => {
    expect(tabFromHash('#tab=quota')).toBe('quota');
    expect(tabFromHash('#tab=graph')).toBe('graph');
    expect(tabFromHash('#tab=bots')).toBe('bots');
    expect(tabFromHash('#tab=foremen')).toBe('bots');
    expect(tabFromHash('#tab=nope')).toBeNull();
    expect(tabFromHash('')).toBeNull();
    expect(tabFromHash('#agent=%2542')).toBeNull();
  });

  test('the graph comes right after the agents and bots replaces foremen', () => {
    expect(TABS.slice(0, 3)).toEqual(['agents', 'graph', 'bots']);
  });

  test('reads the pane of an agent link', () => {
    expect(paneFromHash('#agent=%2542')).toBe('%42');
    expect(paneFromHash('#tab=agents')).toBeNull();
  });
});

describe('relative time', () => {
  test.each([
    ['2026-01-02T11:55:00Z', '5m ago'],
    ['2026-01-02T15:30:00Z', 'in 3h'],
    ['2025-12-31T11:00:00Z', '2d ago'],
    ['2026-01-02T11:59:40Z', 'now'],
    ['later', 'later'],
  ])('%s reads as %s', (iso, words) => {
    expect(relativeTime(iso, NOW)).toBe(words);
  });
});

test.each([
  ['waiting', false, true],
  ['check', false, true],
  ['working', false, false],
  ['waiting', true, false],
])('%s with stale %s needs you: %s', (status, stale, isNeeded) => {
  expect(needsYou({ status, stale })).toBe(isNeeded);
});

test('an agent label names its kind only when the runtime is unknown', () => {
  const agent = { status: 'working', stale: false, elapsed_secs: null, agent_kind: 'claude', runtime: null, remote_name: null, codemaxxing: true };
  expect(statusLabel(agent, NOW)).toBe('working · claude · ⚡');
  expect(statusLabel({ ...agent, runtime: 'opus' }, NOW)).toBe('working · ⚡');
});

test('a bot link names its bot, and is neither a tab nor an agent', () => {
  expect(botFromHash('#bot=release%20helper')).toBe('release helper');
  expect(botFromHash('#tab=bots')).toBeNull();
  expect(botFromHash('#agent=%251')).toBeNull();
  expect(tabFromHash('#bot=a1')).toBeNull();
  expect(paneFromHash('#bot=a1')).toBeNull();
});
