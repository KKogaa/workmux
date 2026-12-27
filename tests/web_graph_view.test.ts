import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { createGraphView } from '../src/web/assets/graph-view.js';
import { fakeGlobals, finishFrames, pendingFrames, setUp, type FakeElement } from './web_graph_dom';
import { ended, graph, loose, run, team } from './web_graph_fixtures';

const names = Object.keys(fakeGlobals) as (keyof typeof fakeGlobals)[];
const saved = names.map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const);

beforeAll(() => {
  names.forEach((name) => Object.defineProperty(globalThis, name, { value: fakeGlobals[name], configurable: true, writable: true }));
});

afterAll(() => {
  saved.forEach(([name, descriptor]) => {
    if (descriptor) return Object.defineProperty(globalThis, name, descriptor);
    delete (globalThis as Record<string, unknown>)[name];
  });
});

const TEAMS = [
  team('notes', [ended('old'), run('build', { spawn_number: 2 }), run('ask', { spawn_number: 3, status: 'waiting', status_since: 700 })]),
  team('maps', [run('verify', { project: 'harbor', status: 'check', status_since: 400 })]),
];

const open = (settings: { phone?: boolean; reduced?: boolean } = {}) => {
  const page = setUp(settings);
  let starts = 0;
  const view = createGraphView({ root: page.root, openStart: () => { starts += 1; } });
  const card = (id: string): FakeElement => page.part('cards').children.find((element: FakeElement) => element.dataset.card === id);
  const ids = () => page.part('cards').children.map((element: FakeElement) => element.dataset.card);
  const click = (id: string) => page.part('stage').fire('click', { target: card(id) });
  const press = (key: string, target: FakeElement = page.document.body) => page.document.fire('keydown', { key, target });
  const camera = () => page.part('world').style.transform;
  const selected = () => page.part('cards').children.filter((element: FakeElement) => element.classes.includes('selected')).map((element: FakeElement) => element.dataset.card);
  const type = (query: string) => {
    page.part('find').value = query;
    page.part('find').fire('input');
  };
  return { ...page, view, card, ids, click, press, camera, selected, type, starts: () => starts };
};

const loaded = (settings: { phone?: boolean; reduced?: boolean } = {}, teams: object[] = TEAMS) => {
  const page = open(settings);
  page.view.render(graph(teams));
  finishFrames();
  return page;
};

const child = (element: FakeElement, className: string): FakeElement | undefined =>
  element.children.find((part) => part.classes?.includes(className));

describe('states', () => {
  test('loading ends with the first graph', () => {
    const page = open();
    page.view.setConnection('');
    expect(page.part('loading').hidden).toBe(false);
    page.view.render(graph(TEAMS));
    expect(page.part('loading').hidden).toBe(true);
    expect(page.part('empty').hidden).toBe(true);
  });

  test('no agents offers a new orchestrator', () => {
    const page = loaded({}, []);
    expect(page.part('empty').hidden).toBe(false);
    page.part('start').fire('click');
    expect(page.starts()).toBe(1);
  });

  test('a history that cannot be read says why and still draws the agents', () => {
    const page = open();
    page.view.render(graph([loose('unknown', [run('build', { spawn_number: null, started_at: null })])], { history_error: 'database is locked' }));
    expect(page.part('history').hidden).toBe(false);
    expect(page.part('history').textContent).toContain('Cannot read the run history. Showing running agents only.');
    expect(page.part('history').textContent).toContain('database is locked');
    expect(page.card('heading:unknown').textContent).toBe('Spawner unknown');
    expect(page.card('build').classes).toContain('agent');
  });

  test('a lost connection keeps the graph, stops its clock and clears with the next good poll', () => {
    const page = loaded();
    page.view.setConnection('Server unreachable: refused');
    expect(page.part('offline').textContent).toBe('Server unreachable: refused');
    expect(page.part('offline').hidden).toBe(false);
    expect(page.root.classes).toContain('offline');
    expect(page.ids()).toContain('build');
    page.view.setConnection('');
    expect(page.part('offline').hidden).toBe(true);
    expect(page.root.classes).not.toContain('offline');
  });

  test('a first load that fails replaces Loading', () => {
    const page = open();
    page.view.setConnection('Server unreachable: refused');
    expect(page.part('loading').hidden).toBe(true);
    expect(page.part('offline').hidden).toBe(false);
  });
});

describe('cards', () => {
  test('each card is a button named with its name and status, in spawn order', () => {
    const page = loaded();
    expect(page.ids()).toEqual(['notes-lead', 'stack:notes', 'build', 'ask', 'maps-lead', 'verify']);
    expect(page.card('build').tag).toBe('button');
    expect(page.card('build').getAttribute('aria-label')).toMatch(/^build, working \d/);
    expect(page.card('stack:notes').getAttribute('aria-expanded')).toBe('false');
  });

  test('a stale agent says so, has no beads and does not wait for you', () => {
    const page = loaded({}, [team('notes', [run('quiet', { status: 'waiting', stale: true })])]);
    expect(page.card('quiet').classes).toContain('stale');
    expect(page.card('quiet').textContent).toContain('stale ');
    expect(page.part('need').hidden).toBe(true);
    const [, , bead] = page.part('wires').children[0].children;
    expect(bead.style.display).toBe('none');
  });

  test('a card without an orchestrator has no number, lifeline or curve', () => {
    const page = loaded({}, [loose('none', [run('alone')]), team('notes', [run('build')])]);
    expect([child(page.card('alone'), 'order'), child(page.card('alone'), 'bar')]).toEqual([undefined, undefined]);
    expect([child(page.card('build'), 'order')?.textContent, child(page.card('build'), 'bar')?.tag]).toEqual(['1', 'span']);
    expect(page.part('wires').children.length).toBe(1);
  });

  test('the stack opens and folds, and Ended hides it', () => {
    const page = loaded();
    page.click('stack:notes');
    expect(page.ids()).toContain('old');
    page.click('stack:notes');
    expect(page.ids()).not.toContain('old');
    page.part('ended').fire('click');
    expect(page.ids()).not.toContain('stack:notes');
    expect(page.part('ended').getAttribute('aria-pressed')).toBe('false');
  });
});

describe('a live update', () => {
  test('leaves the view, the focus, the filter, the stacks and the selection alone', () => {
    const page = loaded();
    page.click('stack:notes');
    page.click('build');
    page.type('build');
    finishFrames();
    page.card('build').focus();
    finishFrames();
    const [camera, element] = [page.camera(), page.card('build')];

    page.view.render(graph([team('new', [run('first')]), team('notes', [...TEAMS[0].agents, run('later')]), TEAMS[1]]));
    finishFrames();

    expect(page.camera()).toBe(camera);
    expect(page.card('build')).toBe(element);
    expect(page.document.activeElement).toBe(element);
    expect(page.selected()).toEqual(['build']);
    expect(page.ids()).toContain('old');
    expect(page.card('later').classes).toContain('dim');
  });

  test('that moves the focused card leaves the view where it was dragged', () => {
    const page = loaded();
    page.card('verify').focus();
    finishFrames();
    ['+', '+', '+', '+'].forEach((key) => {
      page.press(key);
      finishFrames();
    });
    const camera = page.camera();

    page.view.render(graph([...TEAMS].reverse()));
    finishFrames();

    expect(page.ids()[0]).toBe('maps-lead');
    expect(page.document.activeElement).toBe(page.card('verify'));
    expect(page.camera()).toBe(camera);
  });

  test('keeps details open when a selected agent ends with Ended off', () => {
    const page = loaded();
    page.part('ended').fire('click');
    page.click('build');
    page.view.render(graph([team('notes', [ended('build')]), TEAMS[1]]));
    expect(page.view.selected()).toBe('build');
    expect(page.part('detail').hidden).toBe(false);
    expect(page.part('detail').textContent).toContain('ended, done');
  });

  test('that adds teams keeps the columns until Fit', () => {
    const page = loaded({}, [TEAMS[0]]);
    const more = Array.from({ length: 9 }, (_, index) => team(`t${index}`, [run(`a${index}`), run(`b${index}`), run(`c${index}`)]));
    page.view.render(graph([TEAMS[0], ...more]));
    finishFrames();
    const lefts = () => new Set(page.ids().filter((id) => id.endsWith('-lead')).map((id) => page.card(id).style.transform.split(',')[0]));
    expect(lefts().size).toBe(1);
    page.part('fit').fire('click');
    finishFrames();
    expect(lefts().size).toBeGreaterThan(1);
  });

  test('keeps a selected agent in sight when it ends', () => {
    const page = loaded();
    page.click('build');
    page.view.render(graph([team('notes', [ended('old'), ended('build', { spawn_number: 2 })])]));
    expect(page.selected()).toEqual(['build']);
  });

  test('finds the selected agent by its pane when its id changes', () => {
    const page = loaded();
    page.click('build');
    page.view.render(graph([loose('unknown', [run('pane:build', { pane_id: '%build' })])]));
    expect(page.selected()).toEqual(['pane:build']);
  });

  test('that arrives while another view is open is drawn on return', () => {
    const page = open();
    page.part('stage').clientWidth = 0;
    page.view.render(graph(TEAMS));
    expect(page.ids()).toEqual([]);
    page.part('stage').clientWidth = 1280;
    page.view.show();
    expect(page.ids()).toContain('build');
  });
});

describe('finding agents', () => {
  test('need you goes to the longest wait, then to the next one', () => {
    const page = loaded();
    expect(page.part('need').textContent).toBe('2 need you');
    page.part('need').fire('click');
    expect(page.selected()).toEqual(['verify']);
    page.press('n');
    expect(page.selected()).toEqual(['ask']);
    page.press('n');
    expect(page.selected()).toEqual(['verify']);
  });

  test('the filter fades the rest, and says when nothing matches', () => {
    const page = loaded();
    page.type('harbor');
    expect(page.card('build').classes).toContain('dim');
    expect(page.card('verify').classes).not.toContain('dim');
    expect(page.card('maps-lead').classes).not.toContain('dim');
    expect(page.part('no-match').hidden).toBe(true);
    page.type('nothing like this');
    expect(page.part('no-match').hidden).toBe(false);
  });

  test('arrows walk the agents that match, and Escape lets go', () => {
    const page = loaded();
    page.press('j');
    expect(page.selected()).toEqual(['notes-lead']);
    page.press('ArrowDown');
    expect(page.selected()).toEqual(['build']);
    page.press('k');
    page.press('k');
    expect(page.selected()).toEqual(['verify']);
    page.press('Escape');
    expect(page.selected()).toEqual([]);
  });

  test('keys wait while a dialog is open or a text field has them', () => {
    const page = loaded();
    page.press('j', page.part('find'));
    page.document.hasDialog = true;
    page.press('j');
    expect(page.selected()).toEqual([]);
  });

  test('a tap on the background lets go', () => {
    const page = loaded();
    page.click('build');
    page.part('stage').fire('click');
    expect(page.selected()).toEqual([]);
  });
});

test('on a phone the graph opens at full width from the top', () => {
  const page = loaded({ phone: true });
  expect(page.camera()).toMatch(/^translate\(16px, 60px\) scale\(1\.02/);
});

test('with reduced motion nothing moves', () => {
  const page = open({ reduced: true });
  page.view.render(graph(TEAMS));
  page.view.render(graph([team('notes', [...TEAMS[0].agents, run('later')]), TEAMS[1]]));
  page.click('build');
  page.press('+');
  expect(pendingFrames()).toBe(0);
  expect(page.card('later').animations).toBe(0);
});

test('a new card slides out of its orchestrator', () => {
  const page = loaded();
  page.view.render(graph([TEAMS[0], team('maps', [...TEAMS[1].agents, run('later')])]));
  expect(page.card('later').animations).toBe(1);
  expect(page.card('later').style.transform).toBe(page.card('maps-lead').style.transform);
  finishFrames();
  expect(page.card('later').style.transform).not.toBe(page.card('maps-lead').style.transform);
});
