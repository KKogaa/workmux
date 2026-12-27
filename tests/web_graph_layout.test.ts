import { expect, test } from 'bun:test';
import { curveOf, layoutGraph, lifelineSpan } from '../src/web/assets/graph-layout.js';
import { ended, loose, run, team } from './web_graph_fixtures';

const DESKTOP = { width: 1280, height: 660, isPhone: false, openStacks: new Set<string>(), showEnded: true };
const PHONE = { ...DESKTOP, width: 390, isPhone: true };

const agents = (prefix: string, count: number) => Array.from({ length: count }, (_, index) => run(`${prefix}${index}`));
const teams = (count: number, size = 3) => Array.from({ length: count }, (_, index) => team(`t${index}`, agents(`t${index}-`, size)));

type Card = { id: string; x: number; y: number; w: number; h: number };
const overlap = (a: Card, b: Card) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
const overlaps = (cards: Card[]) =>
  cards.flatMap((a, index) => cards.slice(index + 1).filter((b) => overlap(a, b)).map((b) => [a.id, b.id]));
const byId = (cards: Card[], id: string) => cards.find((card) => card.id === id)!;

test('agents stand in spawn order at the right of their orchestrator, each with a link', () => {
  const { cards, links } = layoutGraph([team('notes', agents('a', 3))], DESKTOP);
  expect(cards.map(({ id }) => id)).toEqual(['notes-lead', 'a0', 'a1', 'a2']);
  const [lead, ...rows] = cards;
  expect(rows.every((row) => row.x === lead.x + 252)).toBe(true);
  expect(rows.map(({ y }) => y)).toEqual([0, 81, 162]);
  expect(lead.y + lead.h / 2).toBe(rows[1].y + rows[1].h / 2);
  expect(links.map(({ to }) => to)).toEqual(['a0', 'a1', 'a2']);
});

test('the number of columns is the one that shows the cards largest, unless it is given', () => {
  const columns = (count: number, size: number, options: object = {}) => layoutGraph(teams(count, size), { ...DESKTOP, ...options }).columns;
  expect(columns(1, 3)).toBe(1);
  expect(columns(4, 3)).toBe(2);
  expect(columns(12, 6)).toBe(4);
  expect(columns(12, 6, { columns: 2 })).toBe(2);
});

test('on a phone the teams are one column, with the agents indented under their orchestrator', () => {
  const { cards, bounds, columns } = layoutGraph(teams(3), PHONE);
  expect(columns).toBe(1);
  expect(bounds.w).toBe(350);
  expect(cards.map(({ x, w }) => [x, w]).slice(0, 2)).toEqual([[0, 350], [40, 310]]);
  expect(cards.map(({ y }) => y)).toEqual(cards.map(({ y }) => y).sort((a, b) => a - b));
});

test('ended agents fold into a stack that opens and that Ended hides', () => {
  const graph = [team('notes', [ended('old1'), ended('old2'), run('new')]), team('past', [ended('old3')], { orchestrator: ended('past-lead') })];
  const ids = (options: object) => layoutGraph(graph, { ...DESKTOP, ...options }).cards.map(({ id }) => id);
  expect(ids({})).toEqual(['notes-lead', 'stack:notes', 'new', 'past-lead', 'stack:past']);
  expect(ids({ openStacks: new Set(['notes']) })).toEqual(['notes-lead', 'stack:notes', 'old1', 'old2', 'new', 'past-lead', 'stack:past']);
  expect(ids({ showEnded: false })).toEqual(['notes-lead', 'new']);
});

test('an ended orchestrator stays while one of its agents runs', () => {
  const graph = [team('past', [run('orphan')], { orchestrator: ended('past-lead') })];
  expect(layoutGraph(graph, { ...DESKTOP, showEnded: false }).cards.map(({ id }) => id)).toEqual(['past-lead', 'orphan']);
});

test('agents without an orchestrator stand under a heading, with no links', () => {
  const { cards, links } = layoutGraph([loose('none', [run('a')]), loose('unknown', [run('b')])], DESKTOP);
  expect(cards.filter(({ kind }) => kind === 'heading').map(({ text }) => text)).toEqual(['No orchestrator', 'Spawner unknown']);
  expect(links).toEqual([]);
  expect(byId(cards, 'a').y).toBeGreaterThan(byId(cards, 'heading:none').y);
});

test.each([['desktop', DESKTOP], ['phone', PHONE]])('two hundred agents never overlap on %s', (_, options) => {
  const crowd = [...teams(16, 11), team('past', agents('p', 4).map(({ id }) => ended(id))), loose('none', agents('n', 20))];
  const { cards, bounds } = layoutGraph(crowd, { ...options, openStacks: new Set(['past']) });
  expect(cards.length).toBeGreaterThan(200);
  expect(overlaps(cards)).toEqual([]);
  expect(cards.filter((card) => card.x + card.w > bounds.w || card.y + card.h > bounds.h)).toEqual([]);
});

test('a curve starts at the orchestrator and ends at the card', () => {
  const from = { x: 0, y: 0, w: 190, h: 86 };
  const to = { x: 252, y: 100, w: 268, h: 70 };
  expect(curveOf(from, to, false).path).toBe('M190 43C223.55 43 217.45 135 251 135');
  expect(curveOf(from, to, true).path).toBe('M20 86V121C20 133 24 135 251 135');
});

test('the lifeline is the part of the orchestrator life in which the agent ran', () => {
  const spanOf = (agent: ReturnType<typeof run>) =>
    lifelineSpan(agent, team('t', [agent], { orchestrator: run('lead', { started_at: 0 }) }), 1000);
  expect(spanOf(run('a', { started_at: 250 }))).toEqual({ left: 25, width: 75 });
  expect(spanOf(ended('a', { started_at: 250, ended_at: 500 }))).toEqual({ left: 25, width: 25 });
  expect(spanOf(run('a', { started_at: 1000 }))).toEqual({ left: 99, width: 1 });
  expect(spanOf(run('a', { started_at: null }))).toBeNull();
  expect(lifelineSpan(run('a'), loose('none', [run('a')]), 1000)).toBeNull();
});

test('with no known orchestrator start or end, the lifeline runs from its first agent to its last', () => {
  const agents = [ended('a', { started_at: 200, ended_at: 400 }), ended('b', { started_at: 400, ended_at: 600 })];
  const live = team('t', agents, { orchestrator: run('lead', { started_at: null }) });
  const over = team('t', agents, { orchestrator: run('lead', { status: 'ended', started_at: null }) });
  expect(lifelineSpan(agents[1], live, 1000)).toEqual({ left: 25, width: 25 });
  expect(lifelineSpan(agents[1], over, 1000)).toEqual({ left: 50, width: 50 });
});
