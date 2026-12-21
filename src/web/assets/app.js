import { renderMarkdown } from "/markdown.js";

const LIST_MS = 2000;
const DETAIL_MS = 1500;
const HIDDEN_MS = 10000;
const RECONCILE_MS = 30000;
const SSE_RETRY_MIN_MS = 1000;
const SSE_RETRY_MAX_MS = 30000;
const SSE_COALESCE_MS = 50;

const NEAR_BOTTOM_PX = 24;
const KEYBOARD_PX = 120;
const RAW_KEY = "workmux.raw";

const $ = (id) => document.getElementById(id);

const readRaw = () => {
  try {
    return localStorage.getItem(RAW_KEY) === "1";
  } catch {
    return false;
  }
};

const state = {
  paired: true,
  timer: 0,
  generation: 0,
  sse: null,
  sseConnected: false,
  sseRetryMs: SSE_RETRY_MIN_MS,
  sseRetryTimer: 0,
  sseFlushTimer: 0,
  sseTopics: new Set(),
  list: null,
  listAt: 0,
  etags: new Map(),
  sending: false,
  input: null,
  dialog: null,
  draftPane: null,
  foremen: [],
  foremanRows: [],
  foremanTimeoutMs: 0,
  pending: new Map(),
  foremanError: "",
  foremanWarnings: [],
  foremanNotice: "",
  output: null,
  detail: null,
  view: null,
  chat: { pane: null, count: 0, list: null, tail: null, tailKey: null },
  offline: "",
  raw: readRaw(),
};

const FENCE = /^\s*```/;
const BOX = /[\u2500-\u259f]/;
const TABLE = /^\s*\|.*\|\s*$/;
const DIFF = /^(@@ |diff --git |index [0-9a-f]|\+\+\+ |--- |[+-]\S)/;
const INDENTED = /^( {4,}|\t)\S/;

const isCodeLine = (text) => BOX.test(text) || TABLE.test(text) || DIFF.test(text) || INDENTED.test(text);

const toBlocks = (output) => {
  const blocks = [];
  let fenced = false;
  for (const text of output.split("\n")) {
    const fence = FENCE.test(text);
    if (fence) fenced = !fenced;
    const code = fence || fenced || isCodeLine(text);
    const last = blocks.at(-1);
    const blank = text.trim() === "";
    if (last && (last.code === code || blank)) last.lines.push(text);
    else blocks.push({ code, lines: [text] });
  }
  return blocks;
};

const blockElement = ({ code, lines }) => {
  const element = document.createElement(code ? "pre" : "p");
  element.className = code ? "code" : "prose";
  element.textContent = lines.join("\n");
  return element;
};

const outputNodes = (output) => {
  if (!state.raw) return toBlocks(output).map(blockElement);
  const raw = line("pre", "code raw", output);
  return [raw];
};

const createScroller = (scroller, pill) => {
  let stuck = true;
  const atBottom = () =>
    scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= NEAR_BOTTOM_PX;
  const toBottom = () => {
    scroller.scrollTop = scroller.scrollHeight;
    stuck = true;
    pill.hidden = true;
  };
  scroller.addEventListener("scroll", () => {
    stuck = atBottom();
    if (stuck) pill.hidden = true;
  });
  pill.addEventListener("click", toBottom);
  return {
    render(nodes, announce = true) {
      const wasStuck = stuck;
      const top = scroller.scrollTop;
      scroller.replaceChildren(...nodes);
      if (wasStuck) return toBottom();
      scroller.scrollTop = top;
      pill.hidden = !announce;
    },
    reset() {
      scroller.replaceChildren();
      toBottom();
    },
    keepBottom() {
      if (stuck) toBottom();
    },
    appended() {
      if (stuck) toBottom();
      else pill.hidden = false;
    },
  };
};
const START_KEY = "workmux.start";

const paneFromHash = () => {
  const match = location.hash.match(/^#agent=(.*)$/);
  return match ? decodeURIComponent(match[1]) : null;
};

const setPill = (text, kind) => {
  $("pill").textContent = text;
  $("pill").className = `pill ${kind}`;
};

const show = (view) => {
  for (const id of ["pair", "list", "detail"]) $(id).hidden = id !== view;
  $("back").hidden = view !== "detail";
  if (view !== "detail") $("title").textContent = "workmux";
};

class Unpaired extends Error {}
class Gone extends Error {}

async function fetchChanged(url) {
  const known = state.etags.get(url);
  const response = await fetch(url, {
    cache: "no-store",
    signal: AbortSignal.timeout(10000),
    headers: known ? { "If-None-Match": known } : {},
  });
  if (response.status === 401) throw new Unpaired();
  if (response.status === 404) throw new Gone("This agent has exited.");
  if (response.status === 304) return null;
  const body = await response.json();
  if (!response.ok) throw new Error(body.error ?? response.statusText);
  state.etags.set(url, response.headers.get("ETag"));
  return body;
}

const formatElapsed = (secs) => {
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m`;
  return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
};

const describe = (agent) => {
  const since = agent.elapsed_secs === null
    ? null
    : formatElapsed(agent.elapsed_secs + Math.floor((Date.now() - state.listAt) / 1000));
  return [
    agent.stale ? "stale" : agent.status,
    since,
    agent.runtime ? null : agent.agent_kind,
    agent.remote_name && `@${agent.remote_name}`,
    agent.codemaxxing && "⚡",
  ].filter(Boolean).join(" · ");
};

const identity = (agent) =>
  [agent.role, agent.item, agent.runtime].filter(Boolean).join(" · ") || "no role";

const line = (tag, className, text) => {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
};

const card = (agent) => {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `card ${agent.status}${agent.stale ? " stale" : ""}`;
  button.append(
    line("strong", "", `${agent.project} / ${agent.worktree}`),
    line("span", "muted", identity(agent)),
    line("span", "muted", describe(agent)),
    line("span", agent.summary ? "summary" : "summary muted", agent.summary || "no output yet"),
  );
  button.addEventListener("click", () => openAgent(agent));
  const item = document.createElement("li");
  item.append(button);
  return item;
};

const CONTROLS = {
  pause: { label: "Pause", busy: "pausing", offered: (f) => f.state === "running" },
  resume: { label: "Resume", busy: "resuming", offered: (f) => f.state === "paused" || (f.state === "running" && f.sleeping) },
  stop: { label: "Stop", busy: "stopping", offered: (f) => f.state !== "stopped" },
};

const foremanState = (foreman) => {
  const pending = state.pending.get(foreman.loop_id);
  if (pending) return CONTROLS[pending.action].busy;
  if (foreman.state === "stopped") return foreman.loop_alive ? "stopping" : "stopped";
  const current = foreman.state === "running" && foreman.sleeping ? "sleeping" : foreman.state;
  return foreman.loop_alive ? current : "dead";
};

const itemList = (label, names) =>
  line("span", "muted", `${label}: ${names.join(", ") || "none"}`);

const controlButton = (loopId, action) => {
  const button = line("button", "", CONTROLS[action].label);
  button.type = "button";
  button.disabled = state.pending.has(loopId);
  button.addEventListener("click", () => controlForeman(loopId, action));
  return button;
};

const controlRow = (foreman) => {
  const row = line("div", "controls", "");
  const offered = Object.keys(CONTROLS).filter((action) => CONTROLS[action].offered(foreman));
  row.append(...offered.map((action) => controlButton(foreman.loop_id, action)));
  return row;
};

const localTime = (iso, options) => {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString([], options);
};

const SOON = { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false };
const STAMP = { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false };

const inLocalTime = (words) =>
  words.text.replace("{time}", words.until ? localTime(words.until, SOON) : "later");

const wasOpen = (selector) => Boolean($("foreman").querySelector(selector)?.open);

const decisionLine = (loopId) => (d) => {
  const entry = document.createElement("details");
  entry.dataset.decision = `${loopId}|${d.time}|${d.action}|${d.item ?? ""}`;
  entry.open = wasOpen(`details[data-decision="${entry.dataset.decision}"]`);
  entry.append(
    line("summary", "muted", `${localTime(d.time, STAMP)} · ${d.label} · ${inLocalTime(d)}`),
    line("span", "muted", `cycle ${d.cycle} · ${d.action} · ${d.reason}`),
    ...d.skipped.map((text) => line("span", "muted", text)),
  );
  return entry;
};

const decisionLog = (foreman) => {
  const log = document.createElement("details");
  log.dataset.loop = foreman.loop_id;
  log.open = wasOpen(`details[data-loop="${foreman.loop_id}"]`);
  log.append(
    line("summary", "muted", "Decisions"),
    ...foreman.decisions.toReversed().map(decisionLine(foreman.loop_id)),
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

const openAgent = (agent) => {
  location.hash = `agent=${encodeURIComponent(agent.pane_id)}`;
};

const nestedRow = (role, agent) => {
  const button = line("button", `nested ${agent.status}${agent.stale ? " stale" : ""}`, "");
  button.type = "button";
  button.append(
    line("strong", "", `${role} · ${agent.worktree}`),
    line("span", "muted", describe(agent)),
  );
  button.addEventListener("click", () => openAgent(agent));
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

const itemRow = (item) => {
  const agents = state.list?.agents ?? [];
  const named = (pane) => agents.find((agent) => agent.pane_id === pane);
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
  if (orchestrator) row.append(nestedRow("orchestrator", orchestrator));
  row.append(...item.workers.map(named).filter(Boolean).map((agent) => nestedRow("worker", agent)));
  return row;
};

const pct = (n) => `${Math.round(n)}%`;

const quotaBar = (window) => {
  const row = line("div", `quota-window${window.over_cap ? " over" : ""}`, "");
  const cap = window.cap_pct === null ? "cap unknown" : `cap ${pct(window.cap_pct)}`;
  const reset = window.resets_at ? `resets ${localTime(window.resets_at, SOON)}` : "reset unknown";
  const bar = line("div", "quota-bar", "");
  bar.style.setProperty("--used", `${Math.min(window.used_pct, 100)}%`);
  if (window.cap_pct !== null) bar.style.setProperty("--cap", `${Math.min(window.cap_pct, 100)}%`);
  row.append(line("span", "", `${window.name}: ${pct(window.used_pct)} used · ${cap} · ${reset}`), bar);
  return row;
};

const quotaHarness = (harness) => {
  const box = line("div", "quota-harness", "");
  box.append(line("strong", "", harness.name));
  if (!harness.windows.length) {
    box.append(line("span", "muted", "no quota reading"));
    return box;
  }
  if (harness.skipped) {
    const until = harness.skipped_until ? `resets ${localTime(harness.skipped_until, SOON)}` : "reset unknown";
    box.append(line("span", "quota-skipped", `skipped by router · ${until}`));
  }
  box.append(...harness.windows.map(quotaBar));
  if (harness.age_minutes !== null) box.append(line("span", "muted", `reading is ${formatElapsed(harness.age_minutes * 60)} old`));
  return box;
};

const quotaSection = (foreman) => {
  const quota = foreman.quota;
  const box = line("div", `quota${quota.all_over_cap ? " all-over" : ""}`, "");
  if (quota.all_over_cap) {
    const until = quota.all_over_cap_until ? localTime(quota.all_over_cap_until, SOON) : "later";
    box.append(line("strong", "", `all harnesses over cap until ${until}`));
  }
  box.append(line("strong", "", `Quota ${foreman.repo.split("/").pop()}`), ...quota.harnesses.map(quotaHarness));
  return box;
};

const nestedPanes = () => new Set(state.foremen.flatMap((foreman) => [
  foreman.window?.pane_id,
  ...foreman.items.flatMap((item) => [item.orchestrator, ...item.workers]),
]));

const foremanCard = (foreman) => {
  const box = line("div", `card foreman ${foreman.state}`, "");
  const repo = foreman.repo.split("/").pop();
  const window = foreman.window ? `window ${foreman.window.name}` : "no window";
  box.append(
    line("strong", "", `Foreman ${repo}: ${foremanState(foreman)}`),
    line("span", "muted", `cycle ${foreman.cycle} · ${window}`),
    ...foreman.items.map(itemRow),
    ...(foreman.items.length ? [] : [itemList("In flight", [])]),
    itemList("Parked", foreman.parked),
    ...plainWords(foreman),
    ...(foreman.quota && !foreman.quota.all_over_cap ? [quotaSection(foreman)] : []),
    controlRow(foreman),
    decisionLog(foreman),
  );
  return box;
};

const foremanRow = (row) => {
  const name = row.repo.split("/").pop();
  const parts = [row.state.replace("_", " "), `window ${row.window_live ? "live" : "none"}`];
  if (row.cycle !== null) parts.push(`cycle ${row.cycle}`);
  if (row.last_decision) parts.push(`last ${row.last_decision.action} at ${row.last_decision.time}`);
  if (row.orchestrator_without_foreman) parts.push("orchestrator without foreman");
  return line("p", `foreman-row ${row.state}`, `${name}: ${parts.join(" · ")}`);
};

const renderForemen = () => {
  $("foreman-rows").replaceChildren(...state.foremanRows.map(foremanRow));
  $("quota").replaceChildren(...state.foremen.filter((f) => f.quota?.all_over_cap).map(quotaSection));
  $("foreman").replaceChildren(...state.foremen.map(foremanCard));
  renderAgents();
  $("foreman-error").textContent = state.foremanError || state.foremanNotice;
  $("foreman-warnings").replaceChildren(...state.foremanWarnings.map((text) => line("p", "muted", text)));
};

async function controlForeman(loopId, action) {
  const pending = { action, takenAt: null };
  state.pending.set(loopId, pending);
  state.foremanNotice = "";
  renderForemen();
  try {
    const response = await fetch(`/api/foreman/${action}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ loop_id: loopId }),
      signal: AbortSignal.timeout(state.foremanTimeoutMs),
    });
    if (response.status === 401) {
      state.pending.delete(loopId);
      return unpair();
    }
    const body = await response.json();
    if (!response.ok) throw new Error(body.error ?? response.statusText);
    pending.takenAt = Date.now();
  } catch (error) {
    state.pending.delete(loopId);
    state.foremanNotice = error.message;
    renderForemen();
  }
}

const settleControlsTakenBefore = (askedAt) => {
  for (const [loopId, { takenAt }] of state.pending) {
    if (takenAt !== null && takenAt < askedAt) state.pending.delete(loopId);
  }
};

async function refreshForeman() {
  const url = "/api/foreman";
  const askedAt = Date.now();
  try {
    const body = await fetchChanged(url);
    if (body) {
      state.foremen = body.foremen;
      state.foremanRows = body.rows;
      state.foremanWarnings = body.warnings;
      state.foremanTimeoutMs = body.timeout_ms;
    }
    state.foremanError = "";
    settleControlsTakenBefore(askedAt);
  } catch (error) {
    if (error instanceof Unpaired) throw error;
    state.etags.delete(url);
    if (error instanceof Gone) {
      state.foremen = [];
      state.foremanRows = [];
      state.foremanWarnings = [];
    }
    state.foremanError = error instanceof Gone ? "" : `Foreman: ${error.message}`;
  }
  renderForemen();
}

function renderAgents() {
  const nested = nestedPanes();
  const agents = (state.list?.agents ?? []).filter((agent) => !nested.has(agent.pane_id));
  $("empty").hidden = (state.list?.agents ?? []).length > 0;
  $("other").hidden = !(state.foremen.length && agents.length);
  $("agents").replaceChildren(...agents.map(card));
}

async function refreshList() {
  const body = await fetchChanged("/api/agents");
  if (body) {
    state.list = body;
    state.listAt = Date.now();
  }
  renderForemen();
}

const renderDialog = (dialog) => {
  state.dialog = dialog;
  $("dialog").hidden = !dialog || state.view === "chat";
  $("question").textContent = dialog?.question ?? "";
  $("dialog-detail").textContent = dialog?.detail.join("\n") ?? "";
};

const enableActions = () => {
  const agent = state.list?.agents.find((a) => a.pane_id === paneFromHash());
  const noKeys = agent?.can_send_keys === false;
  const busy = state.sending || !state.input || Boolean(state.offline);
  for (const button of $("keys").children) button.disabled = busy || noKeys;
  $("send").disabled = busy;
};

const refreshSoon = () => {
  clearTimeout(state.timer);
  state.timer = setTimeout(poll, state.input.refresh_after_ms);
};

async function post(pane, action, payload) {
  if (state.sending) return false;
  state.sending = true;
  enableActions();
  $("action-error").textContent = "";
  try {
    const response = await fetch(`/api/agents/${encodeURIComponent(pane)}/${action}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(state.input.timeout_ms),
    });
    if (response.status === 401) {
      unpair();
      return false;
    }
    if (!response.ok) {
      const body = await response.json().catch(() => ({}));
      throw new Error(body.error ?? response.statusText);
    }
    refreshSoon();
    return true;
  } catch (error) {
    if (pane === paneFromHash()) $("action-error").textContent = error.message;
    return false;
  } finally {
    state.sending = false;
    enableActions();
  }
}

const toolBubble = (message) => {
  const [first, ...rest] = message.text.split("\n");
  const result = message.role === "user";
  const body = result ? message.text : rest.join("\n");
  const summary = document.createElement("summary");
  summary.append(line("strong", "", result ? `${message.tool} result` : message.tool));
  summary.append(line("span", "muted", ` ${first || (result ? "(empty)" : "")}`));
  const details = document.createElement("details");
  details.className = `tool ${result ? "result" : "call"}`;
  details.append(summary);
  if (body.trim()) details.append(line("pre", "code", body));
  else summary.classList.add("flat");
  return details;
};

const bubble = (message) => {
  if (message.kind === "tool") return toolBubble(message);
  const element = document.createElement("div");
  element.className = `bubble ${message.role}`;
  if (message.role === "user") element.textContent = message.text;
  else element.append(...renderMarkdown(message.text));
  return element;
};

const tailNodes = (detail) => {
  const nodes = [];
  if (detail.dialog) {
    const card = line("div", "reason", "");
    card.append(line("strong", "", detail.dialog.question));
    card.append(line("pre", "", detail.dialog.detail.join("\n")));
    for (const [key, label] of [["yes", "Yes"], ["no", "No"]]) {
      const button = line("button", "", label);
      button.type = "button";
      button.dataset.key = key;
      card.append(button);
    }
    nodes.push(card);
  }
  if (detail.status === "working") {
    const typing = line("div", "typing", "● ● ●");
    typing.setAttribute("role", "status");
    typing.setAttribute("aria-label", "Working");
    nodes.push(typing);
  }
  return nodes;
};

const startChat = (pane) => {
  const chat = state.chat;
  chat.pane = pane;
  chat.count = 0;
  chat.tailKey = null;
  chat.list = line("div", "chat", "");
  chat.tail = line("div", "chat-tail", "");
  state.view = "chat";
  stream.render([chat.list, chat.tail], false);
};

const renderChat = (pane, conversation, detail) => {
  const chat = state.chat;
  if (state.view !== "chat" || chat.pane !== pane) startChat(pane);
  const first = conversation.messages[0];
  if (first && Number(first.id) < chat.count) startChat(pane);
  const fresh = conversation.messages.filter((message) => Number(message.id) >= chat.count);
  chat.list.append(...fresh.map(bubble));
  chat.count = Number(conversation.cursor) || chat.count;
  const tailKey = JSON.stringify([detail.status, detail.dialog]);
  const tailChanged = tailKey !== chat.tailKey;
  if (tailChanged) {
    chat.tailKey = tailKey;
    chat.tail.replaceChildren(...tailNodes(detail));
  }
  if (fresh.length || tailChanged) stream.appended();
};

async function fetchMessages(pane) {
  const after = state.view === "chat" && state.chat.pane === pane ? state.chat.count : 0;
  const response = await fetch(`/api/agents/${encodeURIComponent(pane)}/messages?after=${after}`, {
    cache: "no-store",
    signal: AbortSignal.timeout(10000),
  });
  if (response.status === 401) throw new Unpaired();
  if (response.status === 404) throw new Gone("This agent has exited.");
  return response.ok ? response.json().catch(() => null) : null;
}

async function refreshDetail(pane) {
  const body = await fetchChanged(`/api/agents/${encodeURIComponent(pane)}/output`);
  if (body) state.detail = body;
  if (pane !== paneFromHash() || !state.detail) return;
  const agent = state.list?.agents.find((a) => a.pane_id === pane);
  const wantsChat = agent?.agent_kind === "claude" && !state.raw;
  const conversation = wantsChat ? await fetchMessages(pane) : null;
  if (pane !== paneFromHash()) return;
  const detail = state.detail;
  show("detail");
  $("title").textContent = agent ? `${agent.project} / ${agent.worktree}` : pane;
  $("meta").textContent = detail.status;
  $("reason").hidden = !detail.waiting_reason;
  $("reason").textContent = detail.waiting_reason ?? "";
  const chat = conversation?.source === "transcript";
  $("note").hidden = !wantsChat || chat;
  if (chat) renderChat(pane, conversation, detail);
  else renderOutput(detail.output);
  renderDialog(detail.dialog);
  state.input = detail.input;
}

const renderOutput = (output) => {
  if (output === state.output && state.view === "pane") return;
  state.output = output;
  state.view = "pane";
  stream.render(outputNodes(output));
};

const setOffline = (message) => {
  state.offline = message;
  $("offline").hidden = !message;
  $("offline").textContent = message;
  enableActions();
  stream.keepBottom();
};

const showRaw = () => {
  $("raw").setAttribute("aria-pressed", String(state.raw));
  $("raw").classList.toggle("on", state.raw);
};

const fitViewport = () => {
  const view = window.visualViewport;
  if (!view) return;
  document.documentElement.style.setProperty("--vh", `${view.height}px`);
  document.body.classList.toggle("keyboard", window.innerHeight - view.height > KEYBOARD_PX);
  window.scrollTo(0, 0);
  stream.keepBottom();
};

const pollInterval = (pane) => {
  if (document.hidden) return state.sseConnected ? RECONCILE_MS : HIDDEN_MS;
  if (pane) return DETAIL_MS;
  return state.sseConnected ? RECONCILE_MS : LIST_MS;
};

const schedulePoll = () => {
  clearTimeout(state.timer);
  if (!state.paired) return;
  state.timer = setTimeout(poll, pollInterval(paneFromHash()));
};

const clearEventTimers = () => {
  clearTimeout(state.sseRetryTimer);
  state.sseRetryTimer = 0;
  clearTimeout(state.sseFlushTimer);
  state.sseFlushTimer = 0;
  state.sseTopics.clear();
};

const disconnectEvents = () => {
  if (state.sse) {
    state.sse.onopen = null;
    state.sse.onerror = null;
    state.sse.close();
    state.sse = null;
  }
  state.sseConnected = false;
  clearTimeout(state.sseFlushTimer);
  state.sseFlushTimer = 0;
  state.sseTopics.clear();
};

const scheduleEventReconnect = () => {
  if (!state.paired || state.sseRetryTimer) return;
  const delay = state.sseRetryMs;
  state.sseRetryMs = Math.min(state.sseRetryMs * 2, SSE_RETRY_MAX_MS);
  state.sseRetryTimer = setTimeout(() => {
    state.sseRetryTimer = 0;
    connectEvents();
  }, delay);
};

async function flushEventTopics() {
  state.sseFlushTimer = 0;
  if (!state.paired) return;
  const generation = state.generation;
  const topics = new Set(state.sseTopics);
  state.sseTopics.clear();
  if (topics.has("resync")) return poll();
  const pane = paneFromHash();
  try {
    if (pane) {
      if (topics.has("agent-status") || topics.has("pane-lifecycle") || topics.has("git-pr")) {
        await refreshDetail(pane);
        if (generation !== state.generation || !state.paired) return;
        show("detail");
        setOffline("");
        setPill("live", "live");
      }
      return;
    }
    const tasks = [];
    if (topics.has("agent-status") || topics.has("pane-lifecycle") || topics.has("git-pr")) {
      tasks.push(refreshList());
    }
    if (topics.has("foreman") || topics.has("git-pr")) {
      tasks.push(refreshForeman());
    }
    if (tasks.length) {
      await Promise.all(tasks);
      if (generation !== state.generation || !state.paired) return;
      show("list");
      setPill("live", "live");
    }
  } catch (error) {
    if (generation !== state.generation || !state.paired) return;
    if (error instanceof Unpaired) return unpair();
    const link = error instanceof Gone ? "live" : "offline";
    setPill(link, link);
    if (pane) setOffline(error instanceof Gone ? error.message : `Server unreachable: ${error.message}`);
  }
}

const onBusEvent = (topic) => {
  state.sseTopics.add(topic);
  if (!state.sseFlushTimer) {
    state.sseFlushTimer = setTimeout(flushEventTopics, SSE_COALESCE_MS);
  }
};

const connectEvents = () => {
  if (!state.paired || state.sse || typeof EventSource === "undefined") return;
  clearTimeout(state.sseRetryTimer);
  state.sseRetryTimer = 0;
  const source = new EventSource("/api/events");
  state.sse = source;
  source.onopen = () => {
    state.sseConnected = true;
    state.sseRetryMs = SSE_RETRY_MIN_MS;
    poll();
  };
  for (const topic of ["agent-status", "pane-lifecycle", "foreman", "git-pr", "resync"]) {
    source.addEventListener(topic, () => onBusEvent(topic));
  }
  source.onerror = () => {
    disconnectEvents();
    schedulePoll();
    scheduleEventReconnect();
  };
};

const unpair = () => {
  state.paired = false;
  clearTimeout(state.timer);
  disconnectEvents();
  clearEventTimers();
  state.sseRetryMs = SSE_RETRY_MIN_MS;
  state.etags.clear();
  show("pair");
  setPill("unpaired", "offline");
};

async function poll() {
  const generation = ++state.generation;
  clearTimeout(state.timer);
  if (!state.paired) return;
  const pane = paneFromHash();
  try {
    await (pane ? refreshDetail(pane) : Promise.all([refreshList(), refreshForeman()]));
    if (generation !== state.generation) return;
    show(pane ? "detail" : "list");
    if (pane) setOffline("");
    setPill("live", "live");
  } catch (error) {
    if (generation !== state.generation) return;
    if (error instanceof Unpaired) return unpair();
    const link = error instanceof Gone ? "live" : "offline";
    setPill(link, link);
    show(pane ? "detail" : "list");
    if (pane) setOffline(error instanceof Gone ? error.message : `Server unreachable: ${error.message}`);
  }
  state.timer = setTimeout(poll, pollInterval(pane));
}

const openViewFresh = () => {
  state.etags.clear();
  state.output = null;
  state.detail = null;
  state.view = null;
  stream.reset();
  setOffline("");
  $("meta").textContent = "";
  $("reason").hidden = true;
  renderDialog(null);
  $("action-error").textContent = "";
  // A draft stays with the agent it was written for.
  const pane = paneFromHash();
  if (pane && pane !== state.draftPane) {
    $("prompt").value = "";
    state.draftPane = pane;
  }
  enableActions();
  connectEvents();
  poll();
};

$("pair-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const input = $("pair-input").value.trim();
  const token = input.includes("token=") ? input.split("token=").pop() : input;
  const response = await fetch("/auth", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token }),
  }).catch(() => null);
  $("pair-error").textContent = response?.ok ? "" : response ? "Wrong token." : "Server unreachable.";
  if (!response?.ok) return;
  $("pair-input").value = "";
  state.paired = true;
  openViewFresh();
});

const pressKey = (event) => {
  const { key } = event.target.dataset;
  if (!key) return;
  const dialog = key === "yes" || key === "no" ? state.dialog : null;
  post(paneFromHash(), "key", { key, dialog });
};
$("keys").addEventListener("click", pressKey);
$("output").addEventListener("click", pressKey);

$("composer").addEventListener("submit", async (event) => {
  event.preventDefault();
  const pane = paneFromHash();
  const text = $("prompt").value;
  if (!text.trim()) return;
  const sent = await post(pane, "send", { text });
  if (sent && $("prompt").value === text && state.draftPane === pane) $("prompt").value = "";
});

const savedStart = () => {
  try {
    return JSON.parse(localStorage.getItem(START_KEY)) ?? {};
  } catch {
    return {};
  }
};

const startState = { options: null, place: null, step: "place" };

const setOptions = (select, values, wanted) => {
  select.replaceChildren(...values.map((value) => new Option(value, value)));
  select.value = values.includes(wanted) ? wanted : values[0] ?? "";
};

const currentHarness = () =>
  startState.options.harnesses.find((h) => h.name === $("start-harness").value);

const fillModels = (saved) => {
  const harness = currentHarness();
  const remembered = saved.harness === harness.name;
  setOptions($("start-model"), harness.models, remembered ? saved.model : harness.default_model);
  const efforts = harness.efforts;
  $("start-effort-row").hidden = efforts.length === 0;
  setOptions(
    $("start-effort"),
    efforts,
    remembered ? saved.effort : startState.options.default_effort,
  );
};

const showStartStep = (step) => {
  startState.step = step;
  $("start-place").hidden = step !== "place";
  $("start-existing").hidden = step !== "existing";
  $("start-choices").hidden = step !== "choices";
  $("start-confirm").hidden = step !== "confirm";
  $("start-back").hidden = step === "place";
  $("start-go").hidden = step !== "choices" && step !== "confirm";
  $("start-go").textContent = step === "confirm" ? "Confirm and start" : "Start";
  $("start-error").textContent = "";
};

const chooseHarnessAndModel = (place) => {
  startState.place = place;
  $("start-where").textContent = place.label;
  showStartStep("choices");
};

const chooseRunning = (place) => {
  $("start-existing-note").textContent = `${place.label} already has an orchestrator.`;
  $("start-running").replaceChildren(
    ...place.orchestrators.map((running) => {
      const open = line("button", "", `Open ${running.window_name}`);
      open.type = "button";
      open.addEventListener("click", () => {
        $("start").close();
        location.hash = `agent=${encodeURIComponent(running.pane_id)}`;
      });
      return open;
    }),
  );
  startState.place = place;
  showStartStep("existing");
};

const choosePlace = (place) => {
  if (place.orchestrators.length) chooseRunning(place);
  else chooseHarnessAndModel(place);
};

const openStart = async () => {
  $("start-error").textContent = "";
  showStartStep("place");
  $("start-places").replaceChildren();
  $("start").showModal();
  try {
    const response = await fetch("/api/start-options", { cache: "no-store", signal: AbortSignal.timeout(10000) });
    if (response.status === 401) {
      $("start").close();
      return unpair();
    }
    const body = await response.json();
    if (!response.ok) throw new Error(body.error ?? response.statusText);
    startState.options = body;
  } catch (error) {
    $("start-error").textContent = error.message;
    return;
  }
  const { places, harnesses } = startState.options;
  if (!places.length || !harnesses.length) {
    $("start-error").textContent = places.length ? "No harness has models configured." : "No known tmux session or repository.";
    return;
  }
  const saved = savedStart();
  const ordered = [...places].sort((a, b) => (b.id === saved.place) - (a.id === saved.place));
  $("start-places").replaceChildren(
    ...ordered.map((place) => {
      const button = line("button", "", place.label);
      button.type = "button";
      button.addEventListener("click", () => choosePlace(place));
      return button;
    }),
  );
  const names = harnesses.map((h) => h.name);
  setOptions($("start-harness"), names, names.includes(saved.harness) ? saved.harness : startState.options.default_harness);
  fillModels(saved);
  $("start-codemaxxing").checked = false;
  showStartStep("place");
  $("start-place").hidden = false;
};

const startBody = (isNew) => ({
  place: startState.place.id,
  harness: $("start-harness").value,
  model: $("start-model").value,
  effort: $("start-effort-row").hidden ? null : $("start-effort").value,
  codemaxxing: $("start-codemaxxing").checked,
  new: isNew,
});

async function startOrchestrator() {
  const body = startBody(startState.place.orchestrators.length > 0);
  $("start-go").disabled = true;
  $("start-error").textContent = "";
  try {
    const response = await fetch("/api/orchestrators", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(30000),
    });
    if (response.status === 401) {
      $("start").close();
      return unpair();
    }
    const reply = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(reply.error ?? response.statusText);
    localStorage.setItem(
      START_KEY,
      JSON.stringify({ place: body.place, harness: body.harness, model: body.model, effort: body.effort }),
    );
    $("start").close();
    location.hash = `agent=${encodeURIComponent(reply.pane_id)}`;
  } catch (error) {
    showStartStep("choices");
    $("start-error").textContent = error.message;
  } finally {
    $("start-go").disabled = false;
  }
}

const foremanStart = { places: [], place: null, step: "place" };

const recordedForeman = () =>
  state.foremen.find((foreman) => foreman.repo === foremanStart.place.dir);

const showForemanStep = (step) => {
  foremanStart.step = step;
  $("fs-place").hidden = step !== "place";
  $("fs-details").hidden = step !== "details";
  $("fs-confirm").hidden = step !== "confirm";
  $("fs-back").hidden = step === "place";
  $("fs-go").hidden = step === "place";
  $("fs-go").textContent = step === "confirm" ? "Confirm and start" : "Continue";
  $("fs-error").textContent = "";
};

const chooseForemanPlace = (place) => {
  foremanStart.place = place;
  const recorded = recordedForeman();
  $("fs-where").textContent = place.label;
  $("fs-recorded").hidden = !recorded;
  $("fs-recorded").textContent = recorded ? `Objective: ${recorded.objective}` : "";
  $("fs-objective-row").hidden = Boolean(recorded);
  $("fs-objective").value = "";
  showForemanStep("details");
};

const openForemanStart = async () => {
  showForemanStep("place");
  $("fs-places").replaceChildren();
  $("foreman-start").showModal();
  try {
    const response = await fetch("/api/start-options", { cache: "no-store", signal: AbortSignal.timeout(10000) });
    if (response.status === 401) {
      $("foreman-start").close();
      return unpair();
    }
    const body = await response.json();
    if (!response.ok) throw new Error(body.error ?? response.statusText);
    foremanStart.places = body.places;
  } catch (error) {
    $("fs-error").textContent = error.message;
    return;
  }
  if (!foremanStart.places.length) {
    $("fs-error").textContent = "No known tmux session or repository.";
    return;
  }
  $("fs-places").replaceChildren(
    ...foremanStart.places.map((place) => {
      const button = line("button", "", place.label);
      button.type = "button";
      button.addEventListener("click", () => chooseForemanPlace(place));
      return button;
    }),
  );
};

async function startForeman() {
  const objective = $("fs-objective").value.trim();
  const body = { place: foremanStart.place.id };
  if (!recordedForeman()) body.objective = objective;
  $("fs-go").disabled = true;
  $("fs-error").textContent = "";
  try {
    const response = await fetch("/api/foreman/start", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(30000),
    });
    if (response.status === 401) {
      $("foreman-start").close();
      return unpair();
    }
    const reply = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(reply.error ?? response.statusText);
    $("foreman-start").close();
    state.foremanNotice = reply.message ?? "";
    await refreshForeman();
    renderForemen();
  } catch (error) {
    $("fs-error").textContent = error.message;
  } finally {
    $("fs-go").disabled = false;
  }
}

$("new-foreman").addEventListener("click", openForemanStart);
$("fs-cancel").addEventListener("click", () => $("foreman-start").close());
$("fs-back").addEventListener("click", () =>
  showForemanStep(foremanStart.step === "confirm" ? "details" : "place"));
$("foreman-start-form").addEventListener("submit", (event) => {
  event.preventDefault();
  if (foremanStart.step === "details") {
    if (!recordedForeman() && !$("fs-objective").value.trim()) {
      $("fs-error").textContent = "The objective is required.";
      return;
    }
    $("fs-confirm-text").textContent =
      `Foreman for ${foremanStart.place.label} dispatches orchestrators in codemaxxing mode inside its run window. Those orchestrators run without permission prompts.`;
    return showForemanStep("confirm");
  }
  startForeman();
});

$("new-orchestrator").addEventListener("click", openStart);
$("start-cancel").addEventListener("click", () => $("start").close());
$("start-another").addEventListener("click", () => chooseHarnessAndModel(startState.place));
$("start-harness").addEventListener("change", () => fillModels({}));
$("start-back").addEventListener("click", () => {
  if (startState.step === "confirm") return showStartStep("choices");
  if (startState.step === "choices" && startState.place.orchestrators.length) return showStartStep("existing");
  showStartStep("place");
});
$("start-form").addEventListener("submit", (event) => {
  event.preventDefault();
  if (startState.step === "choices" && $("start-codemaxxing").checked) {
    const flag = currentHarness().name;
    $("start-confirm-text").textContent =
      `This orchestrator runs ${flag} with its skip-permissions flag, and every agent it adds inherits it. Nothing is asked before a command runs.`;
    return showStartStep("confirm");
  }
  startOrchestrator();
});

$("back").addEventListener("click", () => {
  location.hash = "";
});
$("raw").addEventListener("click", () => {
  state.raw = !state.raw;
  try {
    localStorage.setItem(RAW_KEY, state.raw ? "1" : "0");
  } catch {
    showRaw();
  }
  showRaw();
  state.output = null;
  state.view = null;
  poll();
});
window.visualViewport?.addEventListener("resize", fitViewport);
window.addEventListener("hashchange", openViewFresh);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) poll();
});

const stream = createScroller($("output"), $("new-output"));
showRaw();
fitViewport();
if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js");
openViewFresh();
