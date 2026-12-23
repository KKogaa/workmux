import { line, localTime, relativeTime, repoName, SOON, statusLabel } from "./format.js";

const CONTROLS = {
  pause: { label: "Pause", busy: "pausing" },
  resume: { label: "Resume", busy: "resuming" },
  stop: { label: "Stop", busy: "stopping" },
};

const ACTIONS = {
  running: ["pause", "stop"],
  sleeping: ["resume", "stop"],
  paused: ["resume", "stop"],
  dead: ["start", "stop"],
  stopped: ["start"],
  never_started: ["start"],
  stopping: [],
};

const IMPLIED_WAITS = {
  "the next cycle to look for work": "",
  "the running items to finish": "",
};

export const foremanStatus = (foreman) => {
  if (foreman.state === "stopped") return foreman.loop_alive ? "stopping" : "stopped";
  if (!foreman.loop_alive) return "dead";
  return foreman.state === "running" && foreman.sleeping ? "sleeping" : foreman.state;
};

export const mergeForemanEntries = (foremen, rows) => {
  const shown = new Set(foremen.map((foreman) => foreman.repo));
  return [
    ...foremen.map((foreman) => ({ repo: foreman.repo, status: foremanStatus(foreman), foreman })),
    ...rows
      .filter((row) => !shown.has(row.repo))
      .map((row) => ({ repo: row.repo, status: row.state, isOrphan: row.orchestrator_without_foreman })),
  ];
};

export const countsLabel = ({ items, parked }) =>
  [[items.length, "in progress"], [parked.length, "parked"]]
    .filter(([count]) => count > 0)
    .map(([count, name]) => `${count} ${name}`)
    .join(" · ");

const capitalised = (text) => text.charAt(0).toUpperCase() + text.slice(1);

const inLocalTime = (words) =>
  words.text.replace("{time}", words.until ? localTime(words.until, SOON) : "later");

const QUOTA_READINGS_OR_OUTCOMES = /(: \S+ \(|; ).*(?= until \{time\}$)/;

const activeReason = ({ next, waiting_on, until }) => {
  const headline = waiting_on.replace(QUOTA_READINGS_OR_OUTCOMES, "");
  const wait = IMPLIED_WAITS[waiting_on] ?? inLocalTime({ text: headline, until });
  if (!wait) return next ? `Next: ${next}` : "";
  return /^(a|the|new) /.test(wait) ? `Waiting for ${wait}` : capitalised(wait);
};

export const waitReason = (foreman) => {
  const status = foremanStatus(foreman);
  if (status === "paused") return capitalised(foreman.summary.waiting_on.match(/\((?!paused by user\))(.*)\)$/)?.[1] ?? "");
  const isSaidByQuotaBanner = status === "sleeping" && foreman.quota?.all_over_cap;
  if (isSaidByQuotaBanner) return "";
  return status === "running" || status === "sleeping" ? activeReason(foreman.summary) : "";
};

export const prStatus = (pr) => {
  if (pr.state !== "open") {
    const endedAt = pr.state === "merged" ? pr.merged_at : pr.closed_at;
    return endedAt ? `${pr.state} ${relativeTime(endedAt)}` : pr.state;
  }
  const { passing, failing, running, first_failing } = pr.checks;
  const checks = [
    failing && `${failing} failing${first_failing ? `: ${first_failing}` : ""}`,
    running && `${running} running`,
  ].filter(Boolean);
  return [
    pr.is_draft && "draft",
    pr.review_decision?.toLowerCase().replaceAll("_", " "),
    ...(checks.length || !passing ? checks : ["checks pass"]),
  ].filter(Boolean).join(" · ");
};

const actionButton = (label, isDisabled, onClick) => {
  const button = line("button", "", label);
  button.type = "button";
  button.disabled = isDisabled;
  button.addEventListener("click", onClick);
  return button;
};

const entryButton = ({ repo, foreman }, ctx) => (action) =>
  action === "start"
    ? actionButton("Start", false, () => ctx.startForeman(repo))
    : actionButton(CONTROLS[action].label, ctx.pending.has(foreman.loop_id), () => ctx.controlForeman(foreman.loop_id, action));

const entryHead = (entry, ctx) => {
  const pending = ctx.pending.get(entry.foreman?.loop_id);
  const status = pending ? CONTROLS[pending.action].busy : entry.status.replace("_", " ");
  const name = line("div", "name", "");
  name.append(
    line("strong", "", repoName(entry.repo)),
    line("span", "state", entry.isOrphan ? "orchestrator without foreman" : status),
  );
  const head = line("div", "head", "");
  head.append(name, ...ACTIONS[entry.status].map(entryButton(entry, ctx)));
  return head;
};

const fold = (key, label, children, ctx) => {
  const details = document.createElement("details");
  details.dataset.key = key;
  details.open = ctx.openFolds.has(key);
  details.append(line("summary", "muted", label), ...children);
  return details;
};

const externalLink = (text, url) => {
  const link = line("a", "", text);
  link.href = url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  return link;
};

const nestedRow = (role, agent, ctx) => {
  const button = line("button", `nested ${agent.status}${agent.stale ? " stale" : ""}`, "");
  button.type = "button";
  button.append(
    line("span", "who", `${role} · ${agent.worktree}`),
    line("span", "muted", statusLabel(agent, ctx.listAt)),
  );
  button.addEventListener("click", () => ctx.openAgent(agent));
  return button;
};

const prLine = (pr) => {
  const isFailing = pr.state === "open" && pr.checks.failing > 0;
  const row = line("span", `pr${isFailing ? " failing" : ""}`, "PR ");
  const status = prStatus(pr);
  row.append(externalLink(`#${pr.number}`, pr.url), status && ` · ${status}`);
  return row;
};

const itemRow = (ctx) => (item) => {
  const named = (pane) => ctx.agents.find((agent) => agent.pane_id === pane);
  const heading = line("strong", "", "");
  heading.append(
    item.url ? externalLink(`#${item.item.split("#").pop()}`, item.url) : item.item,
    ` ${item.title ?? ""}`,
  );
  const row = line("div", "item", "");
  row.append(heading, line("span", "muted", `started ${relativeTime(item.started_at)}`));
  if (item.pr) row.append(prLine(item.pr));
  const orchestrator = named(item.orchestrator);
  if (orchestrator) row.append(nestedRow("orchestrator", orchestrator, ctx));
  row.append(...item.workers.map(named).filter(Boolean).map((agent) => nestedRow("worker", agent, ctx)));
  return row;
};

const itemsFold = (foreman, ctx) =>
  fold(`${foreman.loop_id}|items`, countsLabel(foreman), [
    ...foreman.items.map(itemRow(ctx)),
    ...(foreman.parked.length ? [line("span", "muted", `Parked: ${foreman.parked.map((item) => `#${item.split("#").pop()}`).join(", ")}`)] : []),
  ], ctx);

const REASON_MISSING_FROM_TEXT = ["failed", "merged"];

const decisionFold = (loopId, ctx) => (decision) => {
  const reason = REASON_MISSING_FROM_TEXT.includes(decision.action) ? ` · ${decision.reason}` : "";
  return fold(
    `${loopId}|${decision.time}|${decision.action}|${decision.item ?? ""}`,
    `${relativeTime(decision.time)} · ${inLocalTime(decision)}`,
    [`cycle ${decision.cycle}${reason}`, ...decision.skipped].map((words) => line("span", "muted", words)),
    ctx,
  );
};

const detailsFold = (foreman, ctx) => {
  const facts = [
    foreman.repo,
    foreman.objective,
    [`cycle ${foreman.cycle}`, foreman.window && `window ${foreman.window.name}`].filter(Boolean).join(" · "),
  ];
  return fold(`${foreman.loop_id}|details`, "Details", [
    ...facts.map((text) => line("span", "muted", text)),
    ...foreman.decisions.toReversed().map(decisionFold(foreman.loop_id, ctx)),
  ], ctx);
};

const foremanBody = (foreman, ctx) => {
  const reason = ctx.pending.has(foreman.loop_id) ? "" : waitReason(foreman);
  return [
    ...(reason ? [line("span", "wait", reason)] : []),
    ...(countsLabel(foreman) ? [itemsFold(foreman, ctx)] : []),
    detailsFold(foreman, ctx),
  ];
};

const entryCard = (ctx) => (entry) => {
  const box = line("div", `card foreman ${entry.status}`, "");
  box.append(entryHead(entry, ctx), ...(entry.foreman ? foremanBody(entry.foreman, ctx) : []));
  return box;
};

const needsAttention = (foreman) =>
  foreman.state === "paused" || (foreman.state !== "stopped" && !foreman.loop_alive);

export const foremenBadge = (foremen, rows) => {
  const repos = new Set([
    ...foremen.filter(needsAttention).map((foreman) => foreman.repo),
    ...rows.filter((row) => row.orchestrator_without_foreman).map((row) => row.repo),
  ]);
  return repos.size ? String(repos.size) : "";
};

export const renderForemenTab = (container, ctx) => {
  const openFolds = new Set([...container.querySelectorAll("details[open]")].map((details) => details.dataset.key));
  const entries = mergeForemanEntries(ctx.foremen, ctx.rows);
  container.replaceChildren(
    ...entries.map(entryCard({ ...ctx, openFolds })),
    ...(entries.length ? [] : [line("p", "muted", "No foremen yet.")]),
    ...ctx.warnings.map((text) => line("p", "muted", text)),
  );
};
