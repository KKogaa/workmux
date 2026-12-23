import { formatElapsed, line, localTime, relativeTime, repoName, SOON, STAMP, statusLabel } from "./format.js";

const CONTROLS = {
  pause: { label: "Pause", busy: "pausing", offered: (f) => f.state === "running" },
  resume: { label: "Resume", busy: "resuming", offered: (f) => f.state === "paused" || (f.state === "running" && f.sleeping) },
  stop: { label: "Stop", busy: "stopping", offered: (f) => f.state !== "stopped" },
};

const foremanState = (foreman, ctx) => {
  const pending = ctx.pending.get(foreman.loop_id);
  if (pending) return CONTROLS[pending.action].busy;
  if (foreman.state === "stopped") return foreman.loop_alive ? "stopping" : "stopped";
  const current = foreman.state === "running" && foreman.sleeping ? "sleeping" : foreman.state;
  return foreman.loop_alive ? current : "dead";
};

const itemList = (label, names) =>
  line("span", "muted", `${label}: ${names.join(", ") || "none"}`);

const controlButton = (loopId, action, ctx) => {
  const button = line("button", "", CONTROLS[action].label);
  button.type = "button";
  button.disabled = ctx.pending.has(loopId);
  button.addEventListener("click", () => ctx.controlForeman(loopId, action));
  return button;
};

const controlRow = (foreman, ctx) => {
  const row = line("div", "controls", "");
  const offered = Object.keys(CONTROLS).filter((action) => CONTROLS[action].offered(foreman));
  row.append(...offered.map((action) => controlButton(foreman.loop_id, action, ctx)));
  return row;
};

const inLocalTime = (words) =>
  words.text.replace("{time}", words.until ? localTime(words.until, SOON) : "later");

const wasOpen = (container, selector) => Boolean(container.querySelector(selector)?.open);

const decisionLine = (loopId, ctx) => (d) => {
  const entry = document.createElement("details");
  entry.dataset.decision = `${loopId}|${d.time}|${d.action}|${d.item ?? ""}`;
  entry.open = wasOpen(ctx.container, `details[data-decision="${entry.dataset.decision}"]`);
  entry.append(
    line("summary", "muted", `${localTime(d.time, STAMP)} · ${d.label} · ${inLocalTime(d)}`),
    line("span", "muted", `cycle ${d.cycle} · ${d.action} · ${d.reason}`),
    ...d.skipped.map((text) => line("span", "muted", text)),
  );
  return entry;
};

const decisionLog = (foreman, ctx) => {
  const log = document.createElement("details");
  log.dataset.loop = foreman.loop_id;
  log.open = wasOpen(ctx.container, `details[data-loop="${foreman.loop_id}"]`);
  log.append(
    line("summary", "muted", "Decisions"),
    ...foreman.decisions.toReversed().map(decisionLine(foreman.loop_id, ctx)),
  );
  return log;
};

const plainWords = (foreman) => {
  const now = foreman.items.map((item) => `#${item.item.split("#").pop()} ${item.title ?? ""}`.trim());
  const rows = [["Now", now.join("; ") || "nothing running"]];
  if (foreman.summary.next) rows.push(["Next", foreman.summary.next]);
  rows.push(["Waiting on", inLocalTime({ text: foreman.summary.waiting_on, until: foreman.summary.until })]);
  return rows.map(([name, text]) => line("span", "plain", `${name}: ${text}`));
};

const nestedRow = (role, agent, ctx) => {
  const button = line("button", `nested ${agent.status}${agent.stale ? " stale" : ""}`, "");
  button.type = "button";
  button.append(
    line("strong", "", `${role} · ${agent.worktree}`),
    line("span", "muted", statusLabel(agent, ctx.listAt)),
  );
  button.addEventListener("click", () => ctx.openAgent(agent));
  return button;
};

const sinceStart = (startedAt) => {
  const secs = Math.floor((Date.now() - Date.parse(startedAt)) / 1000);
  return Number.isFinite(secs) ? `in flight ${formatElapsed(Math.max(secs, 0))}` : "";
};

const prTime = (pr) => {
  const iso = pr.state === "merged" ? pr.merged_at : pr.closed_at;
  return iso ? ` ${localTime(iso, STAMP)}` : "";
};

const prLine = (pr) => {
  if (!pr) return line("span", "muted pr", "no PR yet");
  const isFailing = pr.state === "open" && pr.checks.failing > 0;
  const row = line("span", `pr${isFailing ? " failing" : ""}`, "");
  const link = line("a", "", `#${pr.number}`);
  link.href = pr.url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  if (pr.state === "merged" || pr.state === "closed") {
    row.append("PR ", link, ` ${pr.state}${prTime(pr)}`);
    return row;
  }
  const parts = [pr.is_draft ? "draft" : "ready"];
  if (pr.review_decision) parts.push(pr.review_decision.toLowerCase().replaceAll("_", " "));
  const { passing, failing, running } = pr.checks;
  const counts = [];
  if (passing) counts.push(`${passing} passing`);
  if (failing) counts.push(`${failing} failing`);
  if (running) counts.push(`${running} running`);
  parts.push(counts.length ? counts.join(" · ") : "no checks");
  if (isFailing && pr.checks.first_failing) parts.push(`failing: ${pr.checks.first_failing}`);
  row.append("PR ", link, ` · ${parts.join(" · ")}`);
  return row;
};

const itemRow = (ctx) => (item) => {
  const named = (pane) => ctx.agents.find((agent) => agent.pane_id === pane);
  const row = line("div", "item", "");
  const issue = item.item.split("#").pop();
  const heading = line("strong", "", "");
  if (item.url) {
    const link = line("a", "", `#${issue}`);
    link.href = item.url;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    heading.append(link, ` ${item.title ?? ""}`);
  } else {
    heading.textContent = `${item.item} ${item.title ?? ""}`;
  }
  row.append(heading, line("span", "muted", sinceStart(item.started_at)), prLine(item.pr));
  const orchestrator = named(item.orchestrator);
  if (orchestrator) row.append(nestedRow("orchestrator", orchestrator, ctx));
  row.append(...item.workers.map(named).filter(Boolean).map((agent) => nestedRow("worker", agent, ctx)));
  return row;
};

const foremanCard = (ctx) => (foreman) => {
  const box = line("div", `card foreman ${foreman.state}`, "");
  const window = foreman.window ? `window ${foreman.window.name}` : "no window";
  box.append(
    line("strong", "", `Foreman ${repoName(foreman.repo)}: ${foremanState(foreman, ctx)}`),
    line("span", "muted", `cycle ${foreman.cycle} · ${window}`),
    ...foreman.items.map(itemRow(ctx)),
    ...(foreman.items.length ? [] : [itemList("In flight", [])]),
    itemList("Parked", foreman.parked),
    ...plainWords(foreman),
    controlRow(foreman, ctx),
    decisionLog(foreman, ctx),
  );
  return box;
};

const foremanRow = (row) => {
  const parts = [row.state.replace("_", " "), `window ${row.window_live ? "live" : "none"}`];
  if (row.cycle !== null) parts.push(`cycle ${row.cycle}`);
  if (row.last_decision) parts.push(`last ${row.last_decision.action} ${relativeTime(row.last_decision.time)}`);
  if (row.orchestrator_without_foreman) parts.push("orchestrator without foreman");
  return line("p", `foreman-row ${row.state}`, `${repoName(row.repo)}: ${parts.join(" · ")}`);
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
  const view = { ...ctx, container };
  const nodes = [
    ...ctx.rows.map(foremanRow),
    ...ctx.foremen.map(foremanCard(view)),
    ...ctx.warnings.map((text) => line("p", "muted", text)),
  ];
  container.replaceChildren(...nodes);
};
