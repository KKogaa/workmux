import { graphs, type Graph } from './web-shots-graph';

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

const at = (offsetMs: number) => new Date(Date.now() + offsetMs).toISOString();

const agent = (id: number, fields: object = {}) => ({
  pane_id: `%${id}`,
  project: 'shop',
  worktree: `feat-${id}`,
  session: 'work',
  window_name: `wm-feat-${id}`,
  agent_kind: 'claude',
  status: 'working',
  stale: false,
  elapsed_secs: id * 95,
  title: null,
  role: 'worker',
  item: `acme/shop#${id}`,
  runtime: 'claude · opus · high',
  summary: 'Adding the coupon field to the checkout form and its tests.',
  waiting_reason: null,
  codemaxxing: false,
  remote_name: null,
  can_send_keys: true,
  ...fields,
});

const quotaWindow = (name: string, used_pct: number, resetsIn: number, fields: object = {}) => ({
  name,
  used_pct,
  cap_pct: null,
  resets_at: at(resetsIn),
  over_cap: false,
  ...fields,
});

const quota = (fields: { used?: number; age?: number; blocked?: boolean } = {}) => {
  const { used = 42, age = 2, blocked = false } = fields;
  const harness = (name: string, windows: object[]) => ({
    name,
    windows,
    skipped: blocked,
    skipped_until: blocked ? at(3 * HOUR) : null,
    age_minutes: age > 15 ? age : null,
  });
  return {
    harnesses: [
      harness('agy:gemini', [
        quotaWindow('5h', blocked ? 97 : used, 3 * HOUR, blocked ? { cap_pct: 90, over_cap: true } : {}),
        quotaWindow('weekly', used + 10, 90 * HOUR),
      ]),
      harness('claude-code', [quotaWindow('weekly', blocked ? 95 : used + 20, 50 * HOUR, blocked ? { cap_pct: 90, over_cap: true } : {})]),
    ],
    all_over_cap: blocked,
    all_over_cap_until: blocked ? at(3 * HOUR) : null,
  };
};

const decision = (cycle: number) => ({
  time: at(-cycle * 7 * MINUTE),
  cycle,
  state: 'running',
  action: 'dispatch',
  item: 'acme/shop#1',
  reason: 'ready and unblocked',
  label: 'Started',
  text: '#1 Coupon field',
  until: null,
  skipped: [],
});

const item = (issue: number, orchestrator: string | null, workers: string[], pr: object | null = null) => ({
  item: `acme/shop#${issue}`,
  url: `https://example.com/acme/shop/issues/${issue}`,
  title: 'Accept a coupon code at checkout',
  started_at: at(-40 * MINUTE),
  orchestrator,
  workers,
  pr,
});

const pr = {
  number: 31,
  url: 'https://example.com/acme/shop/pull/31',
  state: 'open',
  is_draft: false,
  review_decision: 'REVIEW_REQUIRED',
  merged_at: null,
  closed_at: null,
  checks: { passing: 4, failing: 1, running: 0, first_failing: 'unit tests' },
};

const foreman = (name: string, fields: object = {}) => ({
  loop_id: `loop-${name}`,
  repo: `/src/${name}`,
  objective: `Ship the ${name} backlog`,
  state: 'running',
  loop_alive: true,
  sleeping: false,
  cycle: 270,
  window: { name: 'foreman', session: 'work', pane_id: `%9${name.length}` },
  in_flight: [],
  items: [],
  parked: [],
  decisions: [decision(2), decision(1)],
  summary: { next: null, waiting_on: 'the next cycle to look for work', until: null },
  quota: quota(),
  ...fields,
});

const row = (name: string, state: string, fields: object = {}) => ({
  repo: `/src/${name}`,
  state,
  window_live: state === 'running',
  cycle: 270,
  last_decision: { time: at(-9 * MINUTE), action: 'dispatch' },
  orchestrator_without_foreman: false,
  ...fields,
});

const fourAgents = [
  agent(1, { status: 'waiting', role: 'orchestrator', worktree: 'coupons', summary: 'Which discount wins when two coupons apply?', waiting_reason: 'question' }),
  agent(2, { status: 'waiting', project: 'blog', worktree: 'rss-feed', item: null, summary: 'Ready to push the branch. Go ahead?', waiting_reason: 'permission' }),
  agent(3),
  agent(4, { project: 'docs', worktree: 'search', agent_kind: 'opencode', runtime: null, codemaxxing: true, summary: null }),
];

const threeForemen = [
  foreman('shop', { items: [item(1, '%1', ['%3'], pr)] }),
  foreman('blog', { state: 'paused', parked: ['acme/blog#7'] }),
  foreman('docs', { state: 'stopped', loop_alive: false, window: null, decisions: [] }),
];

const fourRows = [
  row('shop', 'running'),
  row('blog', 'paused'),
  row('docs', 'stopped'),
  row('site', 'never_started', { cycle: null, last_decision: null, orchestrator_without_foreman: true }),
];

const waiting = (waiting_on: string, next: string | null = null, until: string | null = null) => ({ next, waiting_on, until });

const UNAVAILABLE =
  'All harnesses unavailable: agy:gemini (5h +44/30); claude-code (weekly 60/60); agy:claude (weekly 90/85); copilot (quota unknown (no 5h or weekly reading)); opencode (5h +56/30)';

const asleep = {
  sleeping: true,
  decisions: [{
    ...decision(1),
    action: 'pause_until',
    item: null,
    reason: `until ${at(3 * HOUR)}: ${UNAVAILABLE}`,
    label: 'paused until later',
    text: `Paused until {time}: ${UNAVAILABLE}`,
    until: at(3 * HOUR),
  }],
  summary: waiting(`${UNAVAILABLE} until {time}`, null, at(3 * HOUR)),
};

const foremenInEveryState = [
  foreman('shop', {
    items: [item(1, '%1', ['%3'], pr), item(2, null, [])],
    parked: ['acme/shop#7'],
    summary: waiting('a free slot (2 of 2 in use); next is #8 on claude opus', '#8 on claude opus'),
  }),
  foreman('api', asleep),
  foreman('blog', { state: 'paused', summary: waiting('you to resume (the circuit breaker tripped after repeated failures)') }),
  foreman('mail', { loop_alive: false }),
  foreman('wiki', { state: 'paused', summary: waiting('you to resume (paused by user)') }),
  foreman('docs', { state: 'stopped', loop_alive: false, window: null, decisions: [], summary: waiting('you to start it again') }),
];

const LONG = 'migrate-every-customer-notification-template-to-the-new-rendering-pipeline';

const manyAgents = [
  ...Array.from({ length: 11 }, (_, index) => agent(index + 1, { status: ['working', 'done', 'waiting', 'check'][index % 4] })),
  agent(12, { stale: true }),
  agent(13, { project: `platform-${LONG}`, worktree: `feat-${LONG}`, summary: `Reading src/${LONG}/${LONG}.ts` }),
  agent(14, { stale: true, status: 'done' }),
];

const message = (id: number, role: string, kind: string, text: string, tool?: string) => ({ id: String(id), role, kind, text, ...(tool && { tool }) });

const workerPrompt = [
  'This session is a dotagents software-factory worker in its own workmux worktree, branch and tmux window.',
  ...Array.from({ length: 24 }, (_, index) => `- Rule ${index + 1}: keep the change small and verify it before you report it.`),
  '## Task',
  'Add a coupon field to the checkout form.',
].join('\n');

const compactedMessages = [
  message(0, 'user', 'text', workerPrompt),
  message(1, 'assistant', 'text', 'I will start with the checkout form.'),
  message(2, 'assistant', 'tool', 'rg -l coupon src', 'Bash'),
  message(3, 'user', 'tool', 'src/checkout/form.ts', 'Bash'),
  message(4, 'user', 'text', `This session is being continued from a previous conversation that ran out of context.\n${'The form reads its fields from the cart. '.repeat(30)}`),
  message(5, 'assistant', 'tool', 'bun test checkout', 'REPL'),
  message(6, 'user', 'tool', '(dispatched #12)', 'REPL'),
  message(7, 'assistant', 'text', 'Poll'),
  message(8, 'assistant', 'text', 'The coupon field works. **Two tests** cover a valid and an expired code.'),
];

const question = {
  questions: [
    {
      question: 'Which coupons should the form accept?',
      header: 'Coupons',
      multiSelect: false,
      options: [
        { label: 'One per order', description: 'Simplest rule' },
        { label: 'Several per order', description: 'Needs a stacking rule' },
      ],
    },
  ],
};

const askingMessages = [...compactedMessages, message(9, 'assistant', 'tool', `\n${JSON.stringify(question, null, 2)}`, 'AskUserQuestion')];

const approvalMessages = [
  ...compactedMessages,
  message(9, 'user', 'text', '<task-notification>\n<status>completed</status>\n<result>Coupon tests pass.</result>\n</task-notification>'),
  message(10, 'assistant', 'tool', '\n{\n  "plan": "Add a stacking rule"\n}', 'ExitPlanMode'),
];

const dialog = {
  id: 'a1',
  question: 'Do you want to proceed?',
  detail: ['Bash command', 'touch probe-file.txt'],
  yes_key: '1',
  options: [
    { key: '1', label: 'Yes' },
    { key: '2', label: "Yes, and don't ask again for touch commands in /code/shop/.worktrees/coupons" },
    { key: '3', label: 'No, and tell Claude what to do differently (esc)' },
  ],
};

const longDialog = { ...dialog, id: 'a2', detail: ['Bash command', ...Array.from({ length: 12 }, (_, index) => `  touch probe-file-${index}.txt`)] };

const output = (fields: object = {}) => ({
  pane_id: '%1',
  status: 'working',
  waiting_reason: null,
  output: 'Checking the checkout form\n\n  touch probe-file.txt\n\nDo you want to proceed?',
  dialog: null,
  input: { refresh_after_ms: 300, timeout_ms: 5000 },
  ...fields,
});

const place = (name: string, codemaxxing: boolean) => ({ id: name, session: 'work', dir: `/code/${name}`, label: `work · ${name}`, codemaxxing, orchestrators: [] });

const startOptions = {
  places: [place('shop', true), place('docs', false)],
  harnesses: [{ name: 'claude', models: ['opus', 'sonnet'], efforts: ['low', 'medium', 'high'], default_model: 'opus' }],
  default_harness: 'claude',
  default_effort: 'high',
};

const chatCard = (fields: object = {}) =>
  agent(20, { project: 'home', worktree: 'chat', session: 'wm-chat', window_name: 'chat', role: null, item: null, summary: null, elapsed_secs: 6, ...fields });

const chatStatus = (chat: object | null = chatCard()) => ({ supported: true, harness: 'Claude', chat });

type Reply = { status: number; body: object } | 'never';

const started = (notice: string | null = null): Reply => ({ status: 200, body: { pane_id: '%20', notice } });

const chatMessages = [
  message(0, 'user', 'text', 'What is ready to merge?'),
  message(1, 'assistant', 'text', 'Two pull requests passed review: shop #41 and blog #12.'),
];

const chatScenario = (fields: object = {}) =>
  scenario({ messages: chatMessages, output: output({ status: 'done', waiting_reason: null }), ...fields });

const botState = (text: string, tone: string) => ({ text, tone });

const agentRow = (name: string, pane_id: string | null, text: string, tone: string, role = 'worker', is_led = false) => ({
  name,
  pane_id,
  state: botState(text, tone),
  role,
  is_led,
});

const botView = (name: string, fields: object = {}) => ({
  id: `bot-${name}`,
  name,
  kind: 'foreman',
  state: botState('running', 'working'),
  needs_you: false,
  note: '',
  asks: null,
  agents: { counts: [], names: [] },
  items: [],
  max_items: null,
  parked: [],
  orchestrator_count: 0,
  worker_count: 0,
  actions: ['pause', 'stop'],
  main_action: null,
  foreman: foreman(name),
  ...fields,
});

const chatBotView = (name: string, fields: object = {}) => ({
  id: `chat-${name}`,
  name,
  kind: 'chat',
  state: botState('working 2m', 'working'),
  needs_you: false,
  note: 'Keeping releases moving',
  asks: null,
  agents: null,
  rows: [],
  items: [],
  max_items: null,
  parked: [],
  orchestrator_count: 0,
  worker_count: 0,
  actions: [],
  main_action: null,
  foreman: null,
  chat: {
    is_paused: false,
    pause_reason: null,
    settings: 'up to 2 at once · harbor (codemaxxing on), lantern · starts work on its own. Change them in the terminal.',
  },
  ...fields,
});

const botsResponse = (bots: object[], fields: object = {}) => ({
  bots,
  unreadable: [],
  orphans: [],
  need_you: bots.filter((entry: any) => entry.needs_you).length,
  timeout_ms: 5000,
  ...fields,
});

const lanternBot = botView('lantern', {
  id: 'loop-shop',
  needs_you: true,
  note: 'worker coupons asks you, 6m',
  asks: {
    who: 'worker coupons',
    pane_id: '%1',
    question: 'Which discount wins when two coupons apply?',
    detail: [],
    deletes: false,
    dialog: null,
    is_own: false,
    age: '6m',
    total: 1,
  },
  agents: {
    counts: [[1, 'waiting'], [1, 'working'], [1, 'parked']],
    names: ['coupons', 'feat-3'],
  },
  items: [
    {
      item: 'acme/shop#1',
      title: 'Accept a coupon code at checkout',
      url: 'https://example.com/acme/shop/issues/1',
      started_at: at(-40 * MINUTE),
      pr,
      orchestrator: agentRow('coupons', '%1', 'waiting 6m', 'waiting'),
      workers: [agentRow('feat-3', '%3', 'working 3m', 'working')],
    },
  ],
  max_items: 2,
  parked: [{ item: 'acme/shop#7', reason: 'failed 3 times' }],
  orchestrator_count: 1,
  worker_count: 1,
  foreman: foreman('shop', {
    items: [item(1, '%1', ['%3'], pr)],
    parked: ['acme/shop#7'],
  }),
});

const removeDialog = {
  ...dialog,
  id: 'b1',
  question: 'Remove the worktree retry-login?',
  detail: ['Bash command', 'workmux remove retry-login'],
  options: [
    { key: '1', label: 'Yes' },
    { key: '2', label: "Yes, and don't ask again for workmux commands" },
    { key: '3', label: 'No, and tell Claude what to do differently (esc)' },
  ],
  deletes: true,
};

const chatWork = {
  agents: { counts: [[1, 'waiting'], [2, 'working'], [1, 'done']], names: ['changelog', 'release-1.9'] },
  rows: [
    agentRow('changelog', '%1', 'waiting 2m', 'waiting'),
    agentRow('release-1.9', '%2', 'working 3m', 'working', 'orchestrator'),
    agentRow('bump-version', '%3', 'working 1m', 'working', 'worker', true),
    agentRow('retry-login', null, 'ended', 'muted'),
  ],
};

const ownAsk = {
  who: 'its chat',
  pane_id: '%9',
  question: removeDialog.question,
  detail: removeDialog.detail,
  deletes: true,
  dialog: removeDialog,
  is_own: true,
  age: '4m',
  total: 2,
};

const workerAsk = {
  who: 'worker changelog',
  pane_id: '%1',
  question: 'Group the entries by package or by date?',
  detail: [],
  deletes: false,
  dialog: null,
  is_own: false,
  age: '2m',
  total: 1,
};

const releaseHelperBot = chatBotView('release helper', {
  state: botState('waiting 4m', 'waiting'),
  needs_you: true,
  asks: ownAsk,
  ...chatWork,
});

const tidepoolBot = botView('tidepool', {
  id: 'loop-tidepool',
  state: botState('loop died', 'error'),
  needs_you: true,
  note: 'It is not picking up new work, and nobody follows its agents.',
  agents: { counts: [[2, 'working']], names: ['tidepool-5', 'chart-export'] },
  orchestrator_count: 1,
  worker_count: 1,
  actions: ['start', 'stop'],
  main_action: 'start',
  foreman: foreman('tidepool', { loop_alive: false }),
});

const mossworkBot = botView('mosswork', {
  id: 'loop-mosswork',
  note: 'Waiting for #31 to finish',
  agents: { counts: [[2, 'working']], names: ['mosswork-31', 'sync-queue'] },
  orchestrator_count: 1,
  worker_count: 1,
  foreman: foreman('mosswork', { summary: waiting('a free slot (1 of 2 in use); next is #32', '#32') }),
});

const defaultBots = botsResponse([lanternBot, releaseHelperBot, tidepoolBot, mossworkBot], {
  orphans: ['/src/site'],
});

const chatBot = (fields: object = {}) =>
  chatBotView('release helper', {
    state: botState('working 2m', 'working'),
    actions: ['pause'],
    ...fields,
  });

const idleBot = chatBot({ state: botState('not running', 'muted'), actions: [] });

const botsWith = (bot: object) => botsResponse([lanternBot, bot, tidepoolBot, mossworkBot]);

const botChatScenario = (bot: object = chatBot(), fields: object = {}) =>
  chatScenario({ bots: botsWith(bot), botChat: chatStatus(chatCard({ status: 'done' })), ...fields });

const scenario = (fields: object = {}) => ({
  botChat: chatStatus(null),
  chat: chatStatus(null),
  chatStart: started(),
  sendReply: null as Reply | null,
  pauseReply: null as Reply | null,
  agents: fourAgents,
  foremen: threeForemen,
  rows: fourRows,
  bots: defaultBots,
  output: output(),
  messages: compactedMessages,
  startOptions,
  foremanError: null as string | null,
  graph: graphs.teams() as Graph | 'never',
  isGraphLost: false,
  isBotsLost: false,
  ...fields,
});

export type Scenario = ReturnType<typeof scenario>;

export const scenarios: Record<string, () => Scenario> = {
  default: () => scenario(),
  'quota-blocked': () => {
    const blockedForeman = (name: string) => foreman(name, { ...asleep, quota: quota({ blocked: true }) });
    return scenario({
      foremen: threeForemen.map((entry) => ({ ...entry, ...(entry.state === 'running' ? asleep : {}), quota: quota({ blocked: true }) })),
      bots: botsResponse([
        botView('lantern', { id: 'loop-shop', foreman: blockedForeman('shop'), state: botState('sleeping', 'quiet'), note: 'Quota used up until 14:00', actions: ['resume', 'stop'], main_action: null }),
        botView('mosswork', { id: 'loop-mosswork', foreman: blockedForeman('mosswork'), state: botState('sleeping', 'quiet'), note: 'Quota used up until 14:00', actions: ['resume', 'stop'], main_action: null }),
      ]),
    });
  },
  'quota-stale-divergent': () => {
    const foremen = threeForemen.map((entry, index) => ({ ...entry, quota: quota({ used: 30 + index * 15, age: 45 * index }) }));
    return scenario({
      foremen,
      bots: botsResponse(foremen.map((entry, index) => botView(`bot-${index}`, { id: entry.loop_id, foreman: entry }))),
    });
  },
  empty: () => scenario({ agents: [], foremen: [], rows: [], bots: botsResponse([]), graph: graphs.empty() }),
  'many-and-long': () =>
    scenario({
      agents: manyAgents,
      foremen: [...threeForemen, foreman(LONG)],
      rows: [...fourRows, row(LONG, 'running')],
      bots: botsResponse([
        lanternBot,
        releaseHelperBot,
        tidepoolBot,
        botView(LONG, { id: `loop-${LONG}`, agents: { counts: [[2, 'working']], names: [LONG, 'retry-uploads'] }, foreman: foreman(LONG) }),
        mossworkBot,
        chatBotView('docs tidy', { state: botState('done', 'done'), note: 'Tidy documentation links' }),
        botView('fernway', { id: 'loop-fernway', state: botState('stopped', 'muted'), note: 'Start it to go on', actions: ['start'], main_action: 'start', foreman: foreman('fernway', { state: 'stopped', loop_alive: false, window: null, decisions: [] }) }),
      ], {
        unreadable: [{ name: 'old-broken-bot', error: 'missing field `loop_id`' }],
        orphans: ['/src/site'],
      }),
    }),
  'agent-worker-compacted': () => scenario(),
  'agent-dialog': () => scenario({ output: output({ status: 'waiting', waiting_reason: 'permission', dialog }) }),
  'agent-dialog-long': () => scenario({ output: output({ status: 'waiting', waiting_reason: 'permission', dialog: longDialog }) }),
  'shared-worktree': () => scenario({ agents: [...fourAgents, agent(5, { worktree: 'coupons', role: 'reviewer' }), agent(6, { status: 'done' })] }),
  'agent-question': () => scenario({ output: output({ status: 'waiting' }), messages: askingMessages }),
  'agent-approval': () => scenario({ output: output({ status: 'waiting' }), messages: approvalMessages }),
  'quota-partly-blocked': () => {
    const foremen = [foreman('shop', { quota: quota({ blocked: true }) }), foreman(LONG, { quota: quota({ blocked: true }) }), foreman('docs')];
    return scenario({ foremen, rows: [], bots: botsResponse(foremen.map((entry, index) => botView(`bot-${index}`, { id: entry.loop_id, foreman: entry }))) });
  },
  'quota-error': () => scenario({ foremanError: 'state file is unreadable' }),
  'chat-none': () => chatScenario(),
  'chat-starting': () => chatScenario({ chatStart: 'never' }),
  'chat-failed': () => chatScenario({ chatStart: { status: 409, body: { error: 'The chat could not start: claude: command not found' } } }),
  'chat-running': () => chatScenario({ chat: chatStatus(chatCard({ status: 'working' })), output: output({ status: 'working', waiting_reason: null }) }),
  'chat-permission': () =>
    chatScenario({ chat: chatStatus(chatCard({ status: 'waiting', elapsed_secs: 20 })), output: output({ status: 'waiting', waiting_reason: 'permission', dialog }) }),
  'chat-refused': () =>
    chatScenario({
      chat: chatStatus(chatCard({ status: 'done', elapsed_secs: 120 })),
      sendReply: {
        status: 409,
        body: { error: 'Not sent. The dashboard has unsent text in this chat. Send or clear it there, then try again.' },
      },
    }),
  'chat-not-resumed': () => chatScenario({ chat: chatStatus(), messages: [], chatStart: started('The last chat could not be resumed, so this is a new one.') }),
  'bot-chat-not-running': () => botChatScenario(idleBot, { botChat: chatStatus(null) }),
  'bot-chat-starting': () => botChatScenario(idleBot, { botChat: chatStatus(null), chatStart: 'never' }),
  'bot-chat-failed': () =>
    botChatScenario(idleBot, {
      botChat: chatStatus(null),
      chatStart: { status: 409, body: { error: 'The chat could not start: claude: command not found' } },
    }),
  'bot-chat-running': () => botChatScenario(),
  'bot-chat-permission': () =>
    botChatScenario(chatBot({ state: botState('waiting 4m', 'waiting'), needs_you: true }), {
      botChat: chatStatus(chatCard({ status: 'waiting', elapsed_secs: 240 })),
      output: output({ status: 'waiting', waiting_reason: 'permission', dialog: removeDialog }),
    }),
  'bot-chat-work': () =>
    botChatScenario(chatBot({ state: botState('waiting 4m', 'waiting'), needs_you: true, asks: workerAsk, ...chatWork })),
  'bots-chat-question': () =>
    scenario({ bots: botsResponse([releaseHelperBot, chatBotView('docs tidy', { state: botState('waiting 1m', 'waiting'), needs_you: true, asks: workerAsk, ...chatWork })]) }),
  'bot-chat-unsent': () =>
    botChatScenario(chatBot(), {
      sendReply: {
        status: 409,
        body: { error: 'Not sent: there is unsent text in the terminal dashboard. Send or clear it there, then try again.' },
      },
    }),
  'bot-chat-paused': () =>
    botChatScenario(
      chatBot({
        state: botState('done 10m', 'done'),
        actions: ['resume'],
        main_action: 'resume',
        chat: { is_paused: true, pause_reason: null, settings: 'up to 2 at once · harbor · starts work on its own. Change them in the terminal.' },
      }),
    ),
  'bots-states': () => scenario({
    bots: botsResponse([
      lanternBot,
      releaseHelperBot,
      tidepoolBot,
      botView('saffron', { id: 'loop-saffron', state: botState('paused', 'paused'), needs_you: true, note: '5 failures in a row. Nothing new starts until you resume it.', actions: ['resume', 'stop'], main_action: 'resume', foreman: foreman('saffron', { state: 'paused' }) }),
      chatBotView('bug triage', { state: botState('working 40s', 'working'), note: 'Triage new issues' }),
      chatBotView('docs tidy', { state: botState('done 20m', 'done'), note: 'Fix broken links' }),
      chatBotView('notes helper', { state: botState('idle', 'quiet'), note: 'Keep release notes current' }),
      chatBotView('stopped chat', { state: botState('not running', 'muted'), note: 'Start in terminal' }),
      botView('harbor', { id: 'loop-harbor', state: botState('sleeping', 'quiet'), note: 'outside its working hours', actions: ['pause', 'stop'], main_action: null, foreman: foreman('harbor', asleep) }),
      botView('quillpost', { id: 'loop-quillpost', state: botState('paused', 'paused'), note: 'You paused it 2h ago', actions: ['resume', 'stop'], main_action: 'resume', foreman: foreman('quillpost', { state: 'paused' }) }),
      botView('drain', { id: 'loop-drain', state: botState('stopping', 'muted'), note: 'finishing its last cycle', actions: [], main_action: null, foreman: foreman('drain', { state: 'stopped', loop_alive: true }) }),
      botView('fernway', { id: 'loop-fernway', state: botState('stopped', 'muted'), note: 'Start it to go on', actions: ['start'], main_action: 'start', foreman: foreman('fernway', { state: 'stopped', loop_alive: false, window: null, decisions: [] }) }),
    ], {
      unreadable: [{ name: 'bad-state', error: 'invalid json' }],
      orphans: ['/src/site'],
    }),
  }),
  'bots-paused': () => scenario({
    bots: botsResponse([
      lanternBot,
      releaseHelperBot,
      botView('saffron', { id: 'loop-saffron', state: botState('paused', 'paused'), needs_you: true, note: '5 failures in a row. Nothing new starts until you resume it.', actions: ['resume', 'stop'], main_action: 'resume', foreman: foreman('saffron', { state: 'paused' }) }),
    ]),
  }),
  'bots-died': () => scenario({ bots: botsResponse([lanternBot, releaseHelperBot, tidepoolBot]) }),
  'bots-failed': () => scenario({ pauseReply: { status: 409, body: { error: 'another action is running' } } }),
  'bots-offline': () => scenario({ isBotsLost: true }),
  'graph-loading': () => scenario({ graph: 'never' }),
  'graph-history-error': () => scenario({ graph: graphs.historyError() }),
  'graph-lost': () => scenario({ isGraphLost: true }),
  'graph-many': () => scenario({ graph: graphs.many() }),
  'graph-dialog': () => scenario({ output: output({ status: 'waiting', waiting_reason: 'permission', dialog }) }),
};

type Shot = {
  name: string;
  scenario: string;
  hash: string;
  view?: 'list' | 'detail';
  fill?: [string, string];
  tap?: string[];
  until?: string;
  isOpen?: boolean;
  pill?: string;
};

const BOT_HASH = '#bot=chat-release%20helper';

export const shots: Shot[] = [
  { name: 'default-agents', scenario: 'default', hash: '#tab=agents' },
  { name: 'default-bots', scenario: 'default', hash: '#tab=bots' },
  { name: 'default-quota', scenario: 'default', hash: '#tab=quota' },
  { name: 'quota-blocked-agents', scenario: 'quota-blocked', hash: '#tab=agents' },
  { name: 'quota-blocked-bots', scenario: 'quota-blocked', hash: '#tab=bots' },
  { name: 'quota-blocked-quota', scenario: 'quota-blocked', hash: '#tab=quota' },
  { name: 'quota-stale-divergent-quota', scenario: 'quota-stale-divergent', hash: '#tab=quota' },
  { name: 'empty-agents', scenario: 'empty', hash: '#tab=agents' },
  { name: 'empty-bots', scenario: 'empty', hash: '#tab=bots' },
  { name: 'empty-quota', scenario: 'empty', hash: '#tab=quota' },
  { name: 'many-and-long-agents', scenario: 'many-and-long', hash: '#tab=agents' },
  { name: 'bots-many', scenario: 'many-and-long', hash: '#tab=bots' },
  { name: 'agent-worker-compacted', scenario: 'agent-worker-compacted', hash: '#agent=%251' },
  { name: 'agent-dialog', scenario: 'agent-dialog', hash: '#agent=%251' },
  { name: 'agent-dialog-long', scenario: 'agent-dialog-long', hash: '#agent=%251' },
  { name: 'agent-dialog-long-expanded', scenario: 'agent-dialog-long', hash: '#agent=%251', tap: ['#dialog-more'] },
  { name: 'shared-worktree-agents', scenario: 'shared-worktree', hash: '#tab=agents' },
  { name: 'agent-question', scenario: 'agent-question', hash: '#agent=%251' },
  { name: 'agent-approval', scenario: 'agent-approval', hash: '#agent=%251' },
  { name: 'agent-expanded', scenario: 'agent-worker-compacted', hash: '#agent=%251', tap: ['#details', '#tools', '#keys-toggle'] },
  { name: 'agent-long-names', scenario: 'many-and-long', hash: '#agent=%2513', tap: ['#details'] },
  { name: 'quota-partly-blocked-agents', scenario: 'quota-partly-blocked', hash: '#tab=agents' },
  { name: 'quota-partly-blocked-quota', scenario: 'quota-partly-blocked', hash: '#tab=quota' },
  { name: 'quota-error-quota', scenario: 'quota-error', hash: '#tab=quota' },
  { name: 'bots-open', scenario: 'default', hash: '#tab=bots', isOpen: true },
  { name: 'start-project-codemaxxing', scenario: 'default', hash: '#tab=agents', tap: ['#new-orchestrator', '#start-places button'] },
  { name: 'bots-states', scenario: 'bots-states', hash: '#tab=bots' },
  { name: 'bots-paused', scenario: 'bots-paused', hash: '#tab=bots' },
  { name: 'bots-died', scenario: 'bots-died', hash: '#tab=bots' },
  { name: 'bots-failed', scenario: 'bots-failed', hash: '#tab=bots', tap: ['.bot-agents-summary', '.controls button'], until: '.bot-note.error' },
  { name: 'bots-stop', scenario: 'default', hash: '#tab=bots', tap: ['.bot-agents-summary', '.controls button:last-child'], until: '#bot-stop[open]' },
  { name: 'bots-start', scenario: 'default', hash: '#tab=bots', tap: ['#new-foreman'], until: '#foreman-start[open]' },
  { name: 'bots-offline', scenario: 'bots-offline', hash: '#tab=bots', until: '#bots-offline:not([hidden])', pill: 'offline' },
  { name: 'bots-old-link', scenario: 'default', hash: '#tab=foremen', until: '#tab-bots[aria-selected="true"]' },
  { name: 'chat-0-not-running', scenario: 'chat-none', hash: '#tab=chat', until: '#chat-start' },
  { name: 'chat-1-starting', scenario: 'chat-starting', hash: '#tab=chat', tap: ['#chat-start'], until: '#chat-start:disabled' },
  { name: 'chat-2-running', scenario: 'chat-running', hash: '#tab=chat', view: 'detail', until: '.bubble' },
  { name: 'chat-3-permission', scenario: 'chat-permission', hash: '#tab=chat', view: 'detail', until: '#choices button' },
  { name: 'chat-4-failed', scenario: 'chat-failed', hash: '#tab=chat', tap: ['#chat-start'], until: '#panel-chat .error' },
  { name: 'chat-5-new-chat', scenario: 'chat-running', hash: '#tab=chat', view: 'detail', tap: ['#chat-new'], until: '#chat-confirm[open]' },
  { name: 'chat-6-refused', scenario: 'chat-refused', hash: '#tab=chat', view: 'detail', fill: ['#prompt', 'Merge shop #41'], tap: ['#send'], until: '#action-error:not(:empty)' },
  { name: 'chat-8-not-resumed', scenario: 'chat-not-resumed', hash: '#tab=chat', view: 'detail', tap: ['#chat-new', '#chat-confirm button[value="start"]'], until: '#chat-notice:not([hidden])' },
  { name: 'bot-chat-not-running', scenario: 'bot-chat-not-running', hash: BOT_HASH, until: '#bot-chat-start' },
  { name: 'bot-chat-starting', scenario: 'bot-chat-starting', hash: BOT_HASH, tap: ['#bot-chat-start'], until: '#bot-chat-start:disabled' },
  { name: 'bot-chat-failed', scenario: 'bot-chat-failed', hash: BOT_HASH, tap: ['#bot-chat-start'], until: '#panel-bot .error' },
  { name: 'bot-chat-running', scenario: 'bot-chat-running', hash: BOT_HASH, view: 'detail', until: '.bubble' },
  { name: 'bot-chat-permission', scenario: 'bot-chat-permission', hash: BOT_HASH, view: 'detail', until: '#choices button' },
  { name: 'bot-chat-unsent', scenario: 'bot-chat-unsent', hash: BOT_HASH, view: 'detail', fill: ['#prompt', 'Merge shop #41'], tap: ['#send'], until: '#action-error:not(:empty)' },
  { name: 'bot-chat-paused', scenario: 'bot-chat-paused', hash: BOT_HASH, view: 'detail', until: '#bot-paused' },
  { name: 'bot-chat-work', scenario: 'bot-chat-work', hash: BOT_HASH, view: 'detail', tap: ['#bot-fold'], until: '#bot-work .nested' },
  { name: 'bots-chat-question', scenario: 'bots-chat-question', hash: '#tab=bots', isOpen: true },
  { name: 'bot-chat-open-bar', scenario: 'bot-chat-running', hash: BOT_HASH, view: 'detail', tap: ['#bot-fold'], until: '#bot-settings' },
  { name: 'graph-0-loading', scenario: 'graph-loading', hash: '#tab=graph', until: '#graph-loading' },
  { name: 'graph-1-opening', scenario: 'default', hash: '#tab=graph', until: '.node' },
  { name: 'graph-2-fit', scenario: 'default', hash: '#tab=graph', until: '.node', tap: ['#graph-loading[hidden] ~ #graph-zoom #graph-fit'] },
  { name: 'graph-3-selected', scenario: 'default', hash: '#tab=graph', until: '.node', tap: ['[data-card="feat-18-coupon-icons"]'] },
  { name: 'graph-4-stack-open', scenario: 'default', hash: '#tab=graph', until: '.node', tap: ['[data-card="stack:orchestrator-coupons"]'] },
  { name: 'graph-5-need-you', scenario: 'default', hash: '#tab=graph', until: '.selected', tap: ['#graph-need:not([hidden])'] },
  { name: 'graph-6-filter', scenario: 'default', hash: '#tab=graph', until: '.dim', fill: ['#graph-find', 'blog'] },
  { name: 'graph-7-no-match', scenario: 'default', hash: '#tab=graph', until: '#graph-no-match', fill: ['#graph-find', 'nothing'] },
  { name: 'graph-8-ended-off', scenario: 'default', hash: '#tab=graph', until: '[aria-pressed="false"]', tap: ['#graph-ended'] },
  { name: 'graph-9-empty', scenario: 'empty', hash: '#tab=graph', until: '#graph-empty' },
  { name: 'graph-10-history-error', scenario: 'graph-history-error', hash: '#tab=graph', until: '#graph-history' },
  { name: 'graph-11-lost', scenario: 'graph-lost', hash: '#tab=graph', until: '#graph-offline', tap: ['.node', '#tab-agents', '#tab-graph'], pill: 'offline' },
  { name: 'graph-12-many', scenario: 'graph-many', hash: '#tab=graph', until: '.node', tap: ['#graph-loading[hidden] ~ #graph-zoom #graph-fit'] },
  { name: 'graph-13-dialog', scenario: 'graph-dialog', hash: '#tab=graph', until: '#graph-detail .ask:not([hidden])', tap: ['#graph-need:not([hidden])'] },
];
