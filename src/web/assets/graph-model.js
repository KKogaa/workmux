import { formatElapsed, needsYou } from "./format.js";

const HUES = [1, 2, 3, 4];
const TONES = { working: "working", waiting: "waiting", check: "waiting", done: "done" };

export const isEnded = (run) => run.status === "ended";

export const stateOf = (run) => (run.stale ? "stale" : run.status);

export const toneOf = (run) => {
  if (isEnded(run)) return run.last_status === "done" ? "done" : "muted";
  return TONES[stateOf(run)] ?? "muted";
};

export const shortName = (run) => run.name.replace(/^orchestrator-(?=.)/, "");

const span = (from, to) =>
  from === null || to === null ? null : formatElapsed(Math.max(0, Math.floor(to - from)));

export const ageOf = (run, now) =>
  isEnded(run) ? span(run.started_at, run.ended_at) : span(run.status_since, now);

export const stateText = (run, now) => {
  const age = ageOf(run, now);
  if (!isEnded(run)) return [stateOf(run), age].filter(Boolean).join(" ");
  const outcome = run.last_status === "done" ? "ended, done" : "ended, not done";
  return age ? `${outcome} · ran ${age}` : outcome;
};

const checksText = ({ state, passed, total }) => {
  if (state === "pass") return "checks pass";
  if (state === "pending") return "checks running";
  return total - passed === 1 ? "1 check failing" : "checks failing";
};

export const prText = (pr) => {
  if (pr.state !== "open") return `#${pr.number} ${pr.state}`;
  if (pr.is_draft) return `#${pr.number} draft`;
  return pr.checks ? `#${pr.number} ${checksText(pr.checks)}` : `#${pr.number} open`;
};

export const isFailing = (pr) => pr.state === "open" && pr.checks?.state === "fail";

export const matches = (run, query) => {
  const wanted = query.trim().toLowerCase();
  const pr = run.pr && `#${run.pr.number}`;
  return [run.name, run.role, run.project, run.task, pr, stateOf(run)]
    .some((value) => value?.toLowerCase().includes(wanted));
};

export const withProject = (team) => {
  const { orchestrator, agents } = team;
  const projects = new Set(agents.map((run) => run.project));
  if (!orchestrator || orchestrator.project || projects.size !== 1) return team;
  return { ...team, orchestrator: { ...orchestrator, project: agents[0].project } };
};

export const runsOf = (teams) =>
  teams.flatMap((team) => [team.orchestrator, ...team.agents].filter(Boolean));

export const waitingRuns = (teams) =>
  runsOf(teams)
    .filter(needsYou)
    .sort((a, b) => (a.status_since ?? Infinity) - (b.status_since ?? Infinity) || 0);

export const nextWaiting = (runs, currentId) =>
  runs[(runs.findIndex((run) => run.id === currentId) + 1) % runs.length] ?? null;

export const findRun = (teams, { id, pane_id }) => {
  const runs = runsOf(teams);
  return runs.find((run) => run.id === id)
    ?? runs.find((run) => pane_id !== null && run.pane_id === pane_id)
    ?? null;
};

const hashOf = (text) => [...text].reduce((hash, char) => (hash * 31 + char.codePointAt(0)) >>> 0, 7);

export const projectHues = (projects) => {
  const hues = new Map();
  for (const project of [...new Set(projects.filter(Boolean))].sort()) {
    const taken = [...hues.values()];
    const start = hashOf(project) % HUES.length;
    const byPreference = [...HUES.slice(start), ...HUES.slice(0, start)];
    hues.set(project, byPreference.find((hue) => !taken.includes(hue)) ?? byPreference[0]);
  }
  return hues;
};

export const clockOffset = (generatedAt, nowMs = Date.now()) => generatedAt - nowMs / 1000;
