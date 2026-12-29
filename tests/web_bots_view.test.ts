import { expect, test } from 'bun:test';
import { askTitle, askWhen, foremanStatus, offlineNotice, prStatus, waitReason } from '../src/web/assets/bots-view.js';

const foreman = (repo: string, state: string, loop_alive = true) => ({ repo, state, loop_alive });

test('the status tells a sleeping, dead or stopping foreman from a running one', () => {
  const status = (fields: object) => foremanStatus({ ...foreman('/a', 'running'), ...fields });
  expect(status({})).toBe('running');
  expect(status({ sleeping: true })).toBe('sleeping');
  expect(status({ loop_alive: false })).toBe('dead');
  expect(status({ state: 'stopped' })).toBe('stopping');
  expect(status({ state: 'stopped', loop_alive: false })).toBe('stopped');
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

test('offline notice includes the last good reply age when known', () => {
  expect(offlineNotice(null)).toBe('Connection lost. Buttons work again when it is back.');
  expect(offlineNotice(40)).toBe('Connection lost. This is what it looked like 40s ago. Buttons work again when it is back.');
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

test('a chat bot card is titled by its own question, or by who asks', () => {
  const ask = (fields: object) => askTitle({ who: 'worker changelog', is_own: false, question: null, ...fields });
  expect(ask({ who: 'its chat', is_own: true, question: 'Remove it?' })).toBe('Remove it?');
  expect(ask({ who: 'its chat', is_own: true })).toBe('Its chat asks you something');
  expect(ask({ question: 'By date?' })).toBe('worker changelog asks: By date?');
  expect(ask({})).toBe('worker changelog waits for your answer');
});

test('a chat bot card says how old the question is and that others follow', () => {
  expect(askWhen({ total: 2, age: '4m' })).toBe('1 of 2 · 4m ago');
  expect(askWhen({ total: 1, age: '4m' })).toBe('4m ago');
  expect(askWhen({ total: 1, age: null })).toBe('');
});
