export const run = (id: string, fields: object = {}) => ({
  id,
  pane_id: `%${id}` as string | null,
  name: id,
  project: 'atlas',
  branch: null as string | null,
  role: 'developer' as string | null,
  model: null,
  effort: null,
  task: null as string | null,
  status: 'working',
  stale: false,
  status_since: 900 as number | null,
  waiting_reason: null,
  last_status: null as string | null,
  started_at: 500 as number | null,
  ended_at: null as number | null,
  spawned_by: null,
  spawn_number: 1 as number | null,
  can_send_keys: true,
  pr: null as object | null,
  ...fields,
});

export const ended = (id: string, fields: object = {}) =>
  run(id, { pane_id: null, status: 'ended', last_status: 'done', status_since: null, ended_at: 700, ...fields });

export const team = (id: string, agents: object[], fields: object = {}) => ({
  id,
  kind: 'orchestrator',
  orchestrator: run(`${id}-lead`, { name: `orchestrator-${id}`, role: 'orchestrator', started_at: 100, spawn_number: null }) as object | null,
  agents,
  ...fields,
});

export const loose = (kind: 'none' | 'unknown', agents: object[]) => team(kind, agents, { kind, orchestrator: null });

export const graph = (teams: object[], fields: object = {}) => ({ generated_at: 1000, history_error: null as string | null, teams, ...fields });
