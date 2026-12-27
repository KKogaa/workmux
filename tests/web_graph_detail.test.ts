import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { createGraphDetail, detailFacts, orderText } from '../src/web/assets/graph-detail.js';
import { ActionError } from '../src/web/assets/agent-actions.js';
import { fakeGlobals, FakeElement, setUp } from './web_graph_dom';
import { ended, loose, run, team } from './web_graph_fixtures';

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

const findAll = (root: FakeElement, match: (element: FakeElement) => boolean): FakeElement[] => {
  const out: FakeElement[] = [];
  if (match(root)) out.push(root);
  for (const child of root.children) {
    if (child instanceof FakeElement) out.push(...findAll(child, match));
  }
  return out;
};

const findOne = (root: FakeElement, match: (element: FakeElement) => boolean) => findAll(root, match)[0];

const setupDetail = (act = async () => {}) => {
  const page = setUp();
  const root = page.part('detail');
  const opened: any[] = [];
  const selected: string[] = [];
  let closed = 0;
  const calls: { run: any; action: string; payload: any }[] = [];
  const detail = createGraphDetail({
    root,
    openAgent: (item: any) => opened.push(item),
    selectRun: (id: string) => selected.push(id),
    close: () => { closed += 1; },
    act: async (item: any, action: string, payload: any) => {
      calls.push({ run: item, action, payload });
      await act(item, action, payload);
    },
  });
  return { page, root, detail, opened, selected, calls, closed: () => closed };
};

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

const DIALOG = {
  id: 'dlg-42',
  question: 'Do you want to proceed?',
  detail: ['Bash command', 'git status'],
  options: [
    { key: '1', label: 'Yes' },
    { key: '2', label: 'No' },
  ],
};

describe('orderText and detailFacts', () => {
  test('orderText formats spawn position only for agents under an orchestrator', () => {
    const t = team('notes', [run('a', { spawn_number: 1 }), run('b', { spawn_number: 2 })]);
    expect(orderText(t.agents[1], t)).toBe('2 of 2');
    expect(orderText(t.orchestrator, t)).toBeNull();

    const none = loose('none', [run('solo', { spawn_number: null })]);
    expect(orderText(none.agents[0], none)).toBeNull();
  });

  test('detailFacts includes PR, branch, agent, project, spawned by, order, started and ended', () => {
    const done = ended('feat-1', {
      branch: 'feat/1',
      role: 'developer',
      model: 'opus',
      effort: 'high',
      pr: { number: 41, url: 'https://example.com/pr/41', state: 'open', is_draft: false, checks: { state: 'pass', passed: null, total: null, failing_name: null } },
      started_at: 400,
      ended_at: 700,
    });
    const t = team('notes', [done]);
    const labels = detailFacts(done, t, 1000).map((row) => row.label);
    expect(labels).toEqual(['PR', 'Branch', 'Agent', 'Project', 'Spawned by', 'Order', 'Started', 'Ended']);
  });

  test('an agent started by another agent names it', () => {
    const parent = run('lead');
    const child = run('sub', { spawned_by: { id: parent.id, name: parent.name } });
    const t = team('notes', [parent, child]);
    const spawner = detailFacts(child, t, 1000).find((row) => row.label === 'Spawned by');
    expect(spawner?.linkRun).toBe(parent);
  });
});

describe('createGraphDetail', () => {
  test('working agent shows prompt form, Open agent, facts, and lifeline last', () => {
    const { root, detail } = setupDetail();
    const worker = run('build', { branch: 'feat/build', model: 'opus', task: 'Build the thing', started_at: 500 });
    const t = team('notes', [worker]);
    detail.render(worker, t, { now: 1000 });

    expect(root.hidden).toBe(false);
    expect(root.textContent).toContain('Build the thing');
    expect(findOne(root, (el) => el.tag === 'button' && el.textContent === 'Open agent')?.hidden).toBe(false);
    expect(findOne(root, (el) => el.tag === 'form')?.hidden).toBe(false);
    const lastChild = root.children[root.children.length - 1];
    expect(lastChild.hidden).toBe(false);
    expect(lastChild.children[0].classes).toContain('life');
    const svg = findOne(lastChild, (el) => el.tag === 'svg');
    expect(svg?.getAttribute('aria-label')).toBe('Position in the life of notes');
  });

  test('waiting agent with dialog sends the shown dialog id on answer', async () => {
    const { root, detail, calls } = setupDetail();
    const worker = run('ask', { status: 'waiting', waiting_reason: 'question' });
    const t = team('notes', [worker]);
    detail.render(worker, t, { output: { dialog: DIALOG }, now: 1000 });

    expect(findOne(root, (el) => el.tag === 'form')?.hidden).toBe(true);
    const yes = findOne(root, (el) => el.tag === 'button' && el.dataset.choice === '1')!;
    expect(yes.textContent).toContain('Yes');
    yes.fire('click');
    await flush();

    expect(calls).toEqual([{ run: worker, action: 'key', payload: { key: '1', dialog: 'dlg-42' } }]);
  });

  test('failed answer shows reason under the dialog', async () => {
    const { root, detail } = setupDetail(async () => {
      throw new ActionError('The question changed.', 409);
    });
    const worker = run('ask', { status: 'waiting' });
    detail.render(worker, team('notes', [worker]), { output: { dialog: DIALOG }, now: 1000 });

    findOne(root, (el) => el.tag === 'button' && el.dataset.choice === '1')!.fire('click');
    await flush();

    const askBox = findOne(root, (el) => el.classes.includes('ask'))!;
    expect(askBox.hidden).toBe(false);
    expect(root.textContent).toContain('The question changed.');
  });

  test('404 on answer keeps error visible immediately and after redraw', async () => {
    const { root, detail } = setupDetail(async () => {
      throw new ActionError('This agent has exited.', 404);
    });
    const worker = run('ask', { status: 'waiting' });
    const t = team('notes', [worker]);
    detail.render(worker, t, { output: { dialog: DIALOG }, now: 1000 });

    findOne(root, (el) => el.tag === 'button' && el.dataset.choice === '1')!.fire('click');
    await flush();

    const errorEl = findOne(root, (el) => el.classes.includes('error') && el.textContent === 'This agent has exited.');
    expect(findOne(root, (el) => el.classes.includes('ask'))?.hidden).toBe(true);
    expect(errorEl?.hidden).toBe(false);

    detail.render(worker, t, { output: { dialog: DIALOG }, now: 1005 });
    expect(errorEl?.hidden).toBe(false);
  });

  test('404 on prompt keeps error visible after redraw', async () => {
    const { root, detail } = setupDetail(async () => {
      throw new ActionError('This agent has exited.', 404);
    });
    const worker = run('build');
    const t = team('notes', [worker]);
    detail.render(worker, t, { now: 1000 });

    const input = findOne(root, (el) => el.tag === 'input')!;
    input.value = 'Hello';
    findOne(root, (el) => el.tag === 'form')!.fire('submit');
    await flush();

    const errorEl = findOne(root, (el) => el.classes.includes('error') && el.textContent === 'This agent has exited.');
    expect(findOne(root, (el) => el.tag === 'form')?.hidden).toBe(true);
    expect(errorEl?.hidden).toBe(false);

    detail.render(worker, t, { now: 1005 });
    expect(errorEl?.hidden).toBe(false);
  });

  test('action completion keeps dialog buttons disabled when can_send_keys is false', async () => {
    const { root, detail } = setupDetail(async () => {});
    const worker = run('ask', { status: 'waiting', can_send_keys: false });
    detail.render(worker, team('notes', [worker]), { output: { dialog: DIALOG }, now: 1000 });

    const yes = findOne(root, (el) => el.tag === 'button' && el.dataset.choice === '1')!;
    expect(yes.disabled).toBe(true);
    yes.fire('click');
    await flush();
    expect(yes.disabled).toBe(true);
  });

  test('failed prompt keeps typed text and shows error under form', async () => {
    const { root, detail } = setupDetail(async () => {
      throw new ActionError('Timed out waiting for agent', 504);
    });
    const worker = run('build');
    detail.render(worker, team('notes', [worker]), { now: 1000 });

    const input = findOne(root, (el) => el.tag === 'input')!;
    const form = findOne(root, (el) => el.tag === 'form')!;
    input.value = 'Keep this text';
    form.fire('submit');
    await flush();

    expect(input.value).toBe('Keep this text');
    expect(root.textContent).toContain('Timed out waiting for agent');
  });

  test('404 removes actions and keeps details open', async () => {
    const { root, detail } = setupDetail(async () => {
      throw new ActionError('This agent has exited.', 404);
    });
    const worker = run('build');
    detail.render(worker, team('notes', [worker]), { now: 1000 });

    const input = findOne(root, (el) => el.tag === 'input')!;
    input.value = 'Hello';
    findOne(root, (el) => el.tag === 'form')!.fire('submit');
    await flush();

    expect(root.hidden).toBe(false);
    expect(findOne(root, (el) => el.tag === 'form')?.hidden).toBe(true);
    expect(findOne(root, (el) => el.classes.includes('go'))?.hidden).toBe(true);
    expect(root.textContent).toContain('This agent has exited.');
  });

  test('ended agent has no actions and still shows lifeline when under an orchestrator', () => {
    const { root, detail } = setupDetail();
    const past = ended('old', { started_at: 400, ended_at: 700 });
    detail.render(past, team('notes', [past]), { now: 1000 });

    expect(findOne(root, (el) => el.tag === 'form')?.hidden).toBe(true);
    expect(findOne(root, (el) => el.classes.includes('go'))?.hidden).toBe(true);
    expect(findOne(root, (el) => el.classes.includes('life'))?.hidden).toBe(false);
  });

  test('agent without orchestrator has no lifeline and no Order row', () => {
    const { root, detail } = setupDetail();
    const solo = run('solo', { spawn_number: null, started_at: 500 });
    detail.render(solo, loose('none', [solo]), { now: 1000 });

    expect(findOne(root, (el) => el.classes.includes('life'))).toBeUndefined();
    expect(root.textContent).not.toContain('Order');
  });

  test('orchestrator ends with its list of agents instead of a lifeline', () => {
    const { root, detail, selected } = setupDetail();
    const t = team('notes', [run('build', { spawn_number: 1 }), ended('old', { spawn_number: 2 })]);
    detail.render(t.orchestrator, t, { now: 1000 });

    expect(findOne(root, (el) => el.classes.includes('life'))).toBeUndefined();
    expect(root.textContent).toContain('Agents in spawn order');
    expect(findOne(root, (el) => el.tag === 'button' && el.textContent === 'Open orchestrator')?.hidden).toBe(false);

    const memberButton = findAll(root, (el) => el.tag === 'button' && el.textContent.includes('build'))[0];
    memberButton.fire('click');
    expect(selected).toEqual(['build']);
  });

  test('offline disables prompt and answer buttons', () => {
    const { root, detail } = setupDetail();
    const worker = run('ask', { status: 'waiting' });
    detail.render(worker, team('notes', [worker]), { output: { dialog: DIALOG }, isOffline: true, now: 1000 });

    const yes = findOne(root, (el) => el.tag === 'button' && el.dataset.choice === '1')!;
    expect(yes.disabled).toBe(true);
    const input = findOne(root, (el) => el.tag === 'input')!;
    expect(input.disabled).toBe(true);
  });

  test('redrawing preserves typed prompt text and focus', () => {
    const { page, root, detail } = setupDetail();
    const worker = run('build');
    const t = team('notes', [worker]);
    detail.render(worker, t, { now: 1000 });

    const input = findOne(root, (el) => el.tag === 'input')!;
    input.focus();
    input.value = 'Draft message';
    detail.render({ ...worker, status: 'done' }, t, { now: 1010 });

    expect(input.value).toBe('Draft message');
    expect(page.document.activeElement).toBe(input);
  });
});
