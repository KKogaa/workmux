import { expect, test } from 'bun:test';
import { needsYou } from '../src/web/assets/format.js';
import { clockOffset, findRun, matches, nextWaiting, prText, projectHues, shortName, stateText, toneOf, waitingRuns, withProject } from '../src/web/assets/graph-model.js';
import { ended, loose, run, team } from './web_graph_fixtures';

const pr = (fields: object = {}) => ({ number: 418, url: null, state: 'open', is_draft: false, checks: null, ...fields });
const checks = (state: string, passed: number | null = null, total: number | null = null) => pr({ checks: { state, passed, total, failing_name: null } });

test.each([
  [run('a', { status: 'waiting', status_since: 760 }), 'waiting 4m'],
  [run('a', { status: 'waiting', stale: true, status_since: 700 }), 'stale 5m'],
  [run('a', { status_since: null }), 'working'],
  [run('a', { status_since: 1200 }), 'working 0s'],
  [ended('a'), 'ended, done · ran 3m'],
  [ended('a', { last_status: 'working', started_at: null }), 'ended, not done'],
])('a card says its state and time', (agent, text) => {
  expect(stateText(agent, 1000)).toBe(text);
});

test.each([
  [pr({ state: 'merged' }), '#418 merged'],
  [pr({ is_draft: true }), '#418 draft'],
  [pr(), '#418 open'],
  [checks('pass'), '#418 checks pass'],
  [checks('pending', 2, 5), '#418 checks running'],
  [checks('fail', 4, 5), '#418 1 check failing'],
  [checks('fail', 1, 5), '#418 checks failing'],
])('a pull request is one short line', (value, text) => {
  expect(prText(value)).toBe(text);
});

test('the filter reads name, role, project, task, pull request and status', () => {
  const agent = run('feat-banner', { role: 'designer', project: 'harbor', task: 'Draw the Tide icon', status: 'check', pr: pr() });
  expect(['BANNER', 'design', 'harb', 'tide', '#418', ' check ', ''].filter((query) => !matches(agent, query))).toEqual([]);
  expect(matches(agent, 'atlas')).toBe(false);
  expect(matches(run('a', { role: null, stale: true }), 'stale')).toBe(true);
});

test('the longest wait comes first, and stale agents do not wait', () => {
  const teams = [
    team('notes', [run('late', { status: 'check', status_since: 950 }), run('stale', { status: 'waiting', stale: true, status_since: 1 })]),
    loose('none', [run('early', { status: 'waiting', status_since: 200 }), run('unknown', { status: 'waiting', status_since: null })]),
  ];
  const waiting = waitingRuns(teams);
  expect(waiting.map(({ id }) => id)).toEqual(['early', 'late', 'unknown']);
  expect(waiting.every(needsYou)).toBe(true);
  expect(nextWaiting(waiting, null)?.id).toBe('early');
  expect(nextWaiting(waiting, 'early')?.id).toBe('late');
  expect(nextWaiting(waiting, 'unknown')?.id).toBe('early');
  expect(nextWaiting([], 'early')).toBeNull();
});

test('up to four projects get four hues, and a fifth repeats one', () => {
  const four = projectHues(['harbor', 'atlas', 'ledger', 'tidepool', 'atlas']);
  expect([...four.values()].sort()).toEqual([1, 2, 3, 4]);
  expect(projectHues(['tidepool', 'ledger', 'atlas', 'harbor'])).toEqual(four);
  expect([1, 2, 3, 4]).toContain(projectHues(['a', 'b', 'c', 'd', 'e']).get('e')!);
});

test('an orchestrator with no project takes the one its agents share', () => {
  const lead = { orchestrator: ended('lead', { project: '' }) };
  const projectOf = (agents: object[], fields: object = lead) => withProject(team('t', agents, fields)).orchestrator?.project;
  expect(projectOf([run('a'), run('b')])).toBe('atlas');
  expect(projectOf([run('a'), run('b', { project: 'harbor' })])).toBe('');
  expect(projectOf([run('a', { project: 'harbor' })], {})).toBe('atlas');
  expect(projectHues(['']).size).toBe(0);
});

test('a selected run is found again by id, then by pane', () => {
  const teams = [team('notes', [run('a', { pane_id: '%7' }), ended('b')])];
  expect(findRun(teams, { id: 'a', pane_id: null })?.id).toBe('a');
  expect(findRun(teams, { id: 'gone', pane_id: '%7' })?.id).toBe('a');
  expect(findRun(teams, { id: 'gone', pane_id: null })).toBeNull();
});

test('ages use the clock of the server', () => {
  expect(clockOffset(1000, 940_000)).toBe(60);
});

test('colors follow the status, and an ended run keeps only done', () => {
  expect([run('a'), run('a', { status: 'check' }), run('a', { stale: true }), run('a', { status: 'idle' }), ended('a'), ended('a', { last_status: 'waiting' })].map(toneOf))
    .toEqual(['working', 'waiting', 'muted', 'muted', 'done', 'muted']);
});

test('an orchestrator is shown without its prefix', () => {
  expect(shortName({ name: 'orchestrator-notes' })).toBe('notes');
  expect(shortName({ name: 'orchestrator-' })).toBe('orchestrator-');
  expect(shortName({ name: 'fix-orchestrator-loop' })).toBe('fix-orchestrator-loop');
});
