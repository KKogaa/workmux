import { expect, test } from 'bun:test';
import { countsLabel, foremanStatus, foremenBadge, mergeForemanEntries, prStatus, waitReason } from '../src/web/assets/foremen-view.js';

const foreman = (repo: string, state: string, loop_alive = true) => ({ repo, state, loop_alive });
const row = (repo: string, orchestrator_without_foreman: boolean) => ({ repo, orchestrator_without_foreman });

test('the foremen badge counts each repo that needs attention once', () => {
  const foremen = [foreman('/a', 'running'), foreman('/b', 'paused'), foreman('/c', 'running', false), foreman('/d', 'stopped', false)];
  const rows = [row('/a', false), row('/c', true), row('/e', true)];
  expect(foremenBadge(foremen, rows)).toBe('3');
});

test('the foremen badge is empty when all is well', () => {
  expect(foremenBadge([foreman('/a', 'running')], [row('/a', false)])).toBe('');
});

test('each repo is listed once, with rows only for repos that have no foreman', () => {
  const entries = mergeForemanEntries(
    [foreman('/a', 'running')],
    [{ ...row('/a', false), state: 'running' }, { ...row('/b', true), state: 'never_started' }],
  );
  expect(entries.map(({ repo, status, isOrphan }) => [repo, status, isOrphan])).toEqual([
    ['/a', 'running', undefined],
    ['/b', 'never_started', true],
  ]);
});

test('the status tells a sleeping, dead or stopping foreman from a running one', () => {
  const status = (fields: object) => foremanStatus({ ...foreman('/a', 'running'), ...fields });
  expect(status({})).toBe('running');
  expect(status({ sleeping: true })).toBe('sleeping');
  expect(status({ loop_alive: false })).toBe('dead');
  expect(status({ state: 'stopped' })).toBe('stopping');
  expect(status({ state: 'stopped', loop_alive: false })).toBe('stopped');
});

test('counts leave out zeros', () => {
  expect(countsLabel({ items: [1, 2], parked: ['#7'] })).toBe('2 in progress · 1 parked');
  expect(countsLabel({ items: [], parked: ['#7'] })).toBe('1 parked');
  expect(countsLabel({ items: [], parked: [] })).toBe('');
});

const reason = (state: string, waiting_on: string, fields: { next?: string; until?: string; sleeping?: boolean } = {}) => {
  const { next = null, until = null, sleeping = false } = fields;
  return waitReason({ ...foreman('/a', state, state !== 'stopped'), sleeping, summary: { next, waiting_on, until } });
};

test('the wait reason leaves out what the state and buttons already say', () => {
  expect(reason('stopped', 'you to start it again')).toBe('');
  expect(reason('paused', 'you to resume')).toBe('');
  expect(reason('paused', 'you to resume (paused by user)')).toBe('');
  expect(reason('running', 'the running items to finish')).toBe('');
  expect(reason('running', 'the next cycle to look for work')).toBe('');
});

test('the wait reason names the next item once', () => {
  const slot = 'a free slot (2 of 2 in use); next is #8 on claude opus';
  expect(reason('running', slot, { next: '#8 on claude opus' })).toBe(`Waiting for ${slot}`);
  expect(reason('running', 'the next cycle to look for work', { next: '#8 on claude opus' })).toBe('Next: #8 on claude opus');
});

test('the wait reason says why a foreman is paused or sleeping', () => {
  expect(reason('paused', 'you to resume (the circuit breaker tripped)')).toBe('The circuit breaker tripped');
  expect(reason('running', 'usage limit until {time}', { until: '2026-12-22T10:00:00Z', sleeping: true })).toMatch(/^Usage limit until \w+,? \d\d:\d\d$/);
});

const UNAVAILABLE = 'All harnesses unavailable: agy:gemini (5h +44/30); claude-code (weekly 60/60); copilot (quota unknown (no 5h or weekly reading)) until {time}';

test('a sleeping foreman gives the headline without quota readings or outcomes', () => {
  const until = '2026-12-22T10:00:00Z';
  const asleep = (text: string) => reason('running', text, { until, sleeping: true });
  expect(asleep(UNAVAILABLE)).toMatch(/^All harnesses unavailable until \w+,? \d\d:\d\d$/);
  expect(asleep('nothing ready; outcomes: #7 merged until {time}')).toMatch(/^Nothing ready until \w+,? \d\d:\d\d$/);
  expect(asleep('quota: every harness over its cap until {time}')).toMatch(/^Quota: every harness over its cap until /);
});

test('a sleeping foreman leaves the quota block to the banner', () => {
  const summary = { next: null, waiting_on: UNAVAILABLE, until: '2026-12-22T10:00:00Z' };
  expect(waitReason({ ...foreman('/a', 'running'), sleeping: true, quota: { all_over_cap: true }, summary })).toBe('');
});

const openPr = (checks: object, fields: object = {}) => ({
  state: 'open', is_draft: false, review_decision: null, merged_at: null, closed_at: null,
  checks: { passing: 0, failing: 0, running: 0, first_failing: null, ...checks }, ...fields,
});

test('the PR status names only what stands out', () => {
  expect(prStatus(openPr({}))).toBe('');
  expect(prStatus(openPr({ passing: 4 }))).toBe('checks pass');
  expect(prStatus(openPr({ passing: 4, failing: 1, first_failing: 'lint' }, { review_decision: 'REVIEW_REQUIRED' }))).toBe('review required · 1 failing: lint');
});

test('a merged PR shows how long ago', () => {
  const merged_at = new Date(Date.now() - 2 * 3_600_000 - 1000).toISOString();
  expect(prStatus(openPr({}, { state: 'merged', merged_at }))).toBe('merged 2h ago');
});
