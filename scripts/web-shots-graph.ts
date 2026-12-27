const minutesAgo = (minutes: number) => Math.floor(Date.now() / 1000) - minutes * 60;

type Run = ReturnType<typeof live>;

const live = (name: string, start: number, status: string, since: number, fields: object = {}) => ({
  id: name,
  pane_id: `%${name}` as string | null,
  name,
  project: 'shop',
  branch: name,
  role: 'developer',
  model: 'opus',
  effort: 'high',
  task: null as string | null,
  status,
  stale: false,
  status_since: minutesAgo(since) as number | null,
  waiting_reason: null as string | null,
  last_status: null as string | null,
  started_at: minutesAgo(start) as number | null,
  ended_at: null as number | null,
  spawned_by: null,
  spawn_number: null as number | null,
  can_send_keys: true,
  pr: null as object | null,
  ...fields,
});

const past = (name: string, start: number, end: number, fields: object = {}) =>
  live(name, start, 'ended', 0, { pane_id: null, status_since: null, ended_at: minutesAgo(end), last_status: 'done', ...fields });

const pr = (number: number, state: 'pass' | 'fail' | 'pending' | null, fields: object = {}) => ({
  number,
  url: `https://example.com/acme/shop/pull/${number}`,
  state: 'open',
  is_draft: false,
  checks: state && { state, passed: state === 'pending' ? 2 : null, total: 5, failing_name: state === 'fail' ? 'unit tests' : null },
  ...fields,
});

const merged = (number: number) => ({ pr: pr(number, null, { state: 'merged' }) });

const team = (project: string, lead: Run, runs: Run[]) => ({
  id: lead.id,
  kind: 'orchestrator',
  orchestrator: { ...lead, project, role: 'orchestrator' },
  agents: runs.map((run, index) => ({ ...run, project, spawn_number: index + 1 })),
});

const loose = (kind: 'none' | 'unknown', agents: Run[]) => ({ id: kind, kind, orchestrator: null, agents });

const graph = (teams: object[], history_error: string | null = null) => ({ generated_at: minutesAgo(0), history_error, teams });

const coupons = team('shop', live('orchestrator-coupons', 402, 'working', 12, { task: 'Coupons at checkout' }), [
  past('plan-12-coupons', 395, 368, { role: 'planner' }),
  live('design-12-coupon-banner', 392, 'waiting', 26, { role: 'designer', waiting_reason: 'question', task: 'Design the expired coupon banner' }),
  past('feat-12-coupon-field', 366, 290, merged(31)),
  past('feat-12-coupon-api', 362, 301, merged(32)),
  past('feat-14-banner-copy', 285, 262, { last_status: 'working' }),
  past('fix-15-rounding', 219, 171, merged(36)),
  live('fix-16-retry-cap', 114, 'done', 18, { task: 'Cap the retry delay', pr: pr(41, 'pass') }),
  live('feat-18-coupon-states', 96, 'check', 6, { task: 'Show used and expired coupons', pr: pr(43, 'fail') }),
  live('feat-18-coupon-icons', 44, 'working', 2, { task: 'Draw the coupon icons', pr: pr(44, 'pending') }),
  live('e2e-12-checkout', 23, 'waiting', 4, { role: 'e2e', waiting_reason: 'permission', task: 'Run the checkout suite' }),
]);

const feed = team('blog', live('orchestrator-feed', 290, 'working', 3, { task: 'A feed for every tag' }), [
  past('plan-20-tag-feed', 283, 262, { role: 'planner' }),
  past('feat-20-feed-header', 258, 201, merged(51)),
  past('feat-20-feed-items', 255, 188, merged(52)),
  past('fix-22-dates', 132, 118, { last_status: 'working' }),
  live('fix-22-date-zones', 110, 'done', 31, { task: 'Dates in the reader time zone', pr: pr(54, 'pass') }),
  live('feat-24-feed-export', 62, 'working', 1, { task: 'Export a feed', pr: pr(56, 'pending', { is_draft: true }) }),
]);

const search = team('docs', live('orchestrator-search', 205, 'working', 1, { task: 'Search in the docs' }), [
  past('plan-30-search', 198, 180, { role: 'planner' }),
  past('feat-30-index', 176, 121, merged(61)),
  live('feat-31-shortcuts', 52, 'working', 9, { task: 'Open search with a key' }),
  live('feat-32-synonyms', 31, 'working', 40, { stale: true, task: 'Match synonyms' }),
]);

const launch = team('site', live('orchestrator-launch', 330, 'idle', 140, { task: 'Launch page' }), [
  past('plan-40-launch', 325, 309, { role: 'planner' }),
  past('feat-40-hero', 305, 233, merged(71)),
]);

const finished = team('shop', past('orchestrator-receipts', 380, 212, { task: 'Email receipts' }), [
  past('feat-50-receipt-mail', 372, 318, merged(81)),
  past('docs-50-receipts', 236, 219),
]);

const alone = loose('none', [
  past('docs-glossary', 214, 196),
  live('scratch-bench', 80, 'idle', 47, { project: 'docs', task: 'Benchmark the cache' }),
  live('fix-pricing-typo', 35, 'done', 22, { project: 'site', task: 'Fix the pricing typo' }),
]);

const many = Array.from({ length: 6 }, (_, index) =>
  team(
    ['shop', 'blog', 'docs', 'site'][index % 4],
    live(`orchestrator-many-${index}-with-a-very-long-name`, 300 + index, 'working', index),
    Array.from({ length: 4 + index * 2 }, (_, spot) =>
      live(`feat-${index}${spot}-migrate-every-notification-template`, 200 - spot * 9, ['working', 'done', 'idle', 'waiting'][spot % 4], spot),
    ).map((run) => ({ ...run, id: `${index}-${run.id}` })),
  ),
);

export type Graph = ReturnType<typeof graph>;

export const graphs = {
  teams: () => graph([coupons, feed, search, launch, finished, alone]),
  empty: () => graph([]),
  historyError: () =>
    graph(
      [loose('unknown', [coupons, feed].flatMap(({ agents }) => agents).filter(({ pane_id }) => pane_id).map((run) => ({ ...run, spawn_number: null, started_at: null })))],
      'database disk image is malformed',
    ),
  many: () => graph(many),
};
