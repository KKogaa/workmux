import { expect, test } from 'bun:test';
import { aggregateQuota, quotaBadge, quotaBanner, quotaWarning } from '../src/web/assets/quota-view.js';

const RESET = '2026-01-05T10:00:00Z';
const LATER = '2026-01-05T12:00:00Z';
const BEFORE_RESET = Date.parse('2026-01-05T09:00:00Z');
const AFTER_RESET = Date.parse('2026-01-05T11:00:00Z');

const window = (used_pct: number, fields: object = {}) => ({ name: '5h', used_pct, cap_pct: null, resets_at: RESET, over_cap: false, ...fields });
const harness = (windows: object[], age_minutes: number | null = null, name = 'claude') => ({ name, windows, age_minutes });
const reads = (repo: string, ...harnesses: object[]) => ({ repo: `/src/${repo}`, decisions: [] as object[], quota: { harnesses, all_over_cap: false, all_over_cap_until: null } });
const foreman = (repo: string, all_over_cap: boolean, all_over_cap_until: string | null = null) => ({
  repo: `/src/${repo}`,
  quota: { harnesses: [], all_over_cap, all_over_cap_until },
});
const unread = { repo: '/src/blog', decisions: [], quota: null };

test('foremen that agree share one entry per harness', () => {
  const quota = aggregateQuota([reads('shop', harness([window(42)]), harness([window(10)], null, 'codex')), reads('docs', harness([window(42.4)])), unread]);
  expect(quota.map(({ name, others }) => [name, others.length])).toEqual([['claude', 0], ['codex', 0]]);
});

test('the freshest reading wins and older ones are kept as differences', () => {
  const [claude] = aggregateQuota([reads('shop', harness([window(30)], 45)), reads('docs', harness([window(60)]))]);
  expect(claude.windows[0].used_pct).toBe(60);
  expect(claude.age_minutes).toBeNull();
  expect(claude.others.map(({ repo, age_minutes }) => [repo, age_minutes])).toEqual([['shop', 45]]);
});

test('without ages, the foreman that decided last wins', () => {
  const paused = { ...reads('shop', harness([window(61)])), decisions: [{ time: '2026-01-04T08:00:00Z' }] };
  const running = { ...reads('docs', harness([window(5)])), decisions: [{ time: '2026-01-05T08:00:00Z' }] };
  expect(aggregateQuota([paused, running])[0].windows[0].used_pct).toBe(5);
  expect(aggregateQuota([running, paused, reads('blog', harness([window(80)]))])[0].windows[0].used_pct).toBe(5);
});

test('only the windows that differ are listed', () => {
  const [claude] = aggregateQuota([
    reads('shop', harness([window(30), window(50, { name: 'weekly' })])),
    reads('docs', harness([window(30), window(70, { name: 'weekly' })])),
  ]);
  expect(claude.others[0].windows.map(({ name }) => name)).toEqual(['weekly']);
});

test('a different reset, cap or extra window counts as a difference, clock jitter does not', () => {
  const differences = (other: object[]) => aggregateQuota([reads('shop', harness([window(30)])), reads('docs', harness(other))])[0].others.length;
  expect(differences([window(30, { resets_at: '2026-01-05T10:00:05Z' })])).toBe(0);
  expect(differences([window(30, { resets_at: LATER })])).toBe(1);
  expect(differences([window(30, { resets_at: null })])).toBe(1);
  expect(differences([window(30, { cap_pct: 90 })])).toBe(1);
  expect(differences([window(30), window(5, { name: 'weekly' })])).toBe(1);
});

test('a difference repeats the reset only when the reset differs', () => {
  const [claude] = aggregateQuota([
    reads('shop', harness([window(30)])),
    reads('docs', harness([window(60)])),
    reads('blog', harness([window(60, { resets_at: LATER })])),
  ]);
  expect(claude.others.map(({ windows }) => windows[0].has_own_reset)).toEqual([false, true]);
});

test('an empty reading never hides a real one', () => {
  const [claude] = aggregateQuota([reads('shop', harness([])), reads('docs', harness([window(30)], 45))]);
  expect(claude.windows).toHaveLength(1);
  expect(aggregateQuota([reads('shop', harness([]))])[0].windows).toEqual([]);
});

test('the quota badge shows only while quota blocks a foreman', () => {
  expect(quotaBadge([])).toBe('');
  expect(quotaBadge([unread, foreman('shop', false)])).toBe('');
  expect(quotaBadge([foreman('docs', false), foreman('shop', true)])).toBe('!');
});

test('there is no quota banner while work can start', () => {
  expect(quotaBanner([unread, foreman('shop', false)], () => {})).toBeNull();
});

test('the warning names the blocked foremen unless all are blocked', () => {
  expect(quotaWarning([foreman('shop', true), foreman('docs', true)])?.text).toBe('Quota blocks new work');
  expect(quotaWarning([foreman('shop', true), foreman('docs', false), unread])?.text).toBe('Quota blocks shop');
});

test('the warning gives the earliest reset still ahead, if any is known', () => {
  const blocked = [foreman('shop', true, LATER), foreman('docs', true, RESET)];
  expect(quotaWarning(blocked, BEFORE_RESET)?.until).toBe(RESET);
  expect(quotaWarning(blocked, AFTER_RESET)?.until).toBe(LATER);
  expect(quotaWarning([foreman('shop', true)])?.until).toBeNull();
});
