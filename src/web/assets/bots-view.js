import { dialogButtons } from "./agent-detail.js";
import { formatElapsed, line, localTime, pct, relativeTime, repoName, SOON, statusLabel } from "./format.js";

const CONTROLS = {
  pause: { label: "Pause", busy: "Pausing" },
  resume: { label: "Resume", busy: "Resuming" },
  stop: { label: "Stop", busy: "Stopping" },
  start: { label: "Start", busy: "Starting" },
};

const IMPLIED_WAITS = {
  "the next cycle to look for work": "",
  "the running items to finish": "",
};

const REASON_MISSING_FROM_TEXT = ["failed", "merged"];
const QUOTA_READINGS_OR_OUTCOMES = /(: \S+ \(|; ).*(?= until \{time\}$)/;

export const foremanStatus = (foreman) => {
  if (foreman.state === "stopped") return foreman.loop_alive ? "stopping" : "stopped";
  if (!foreman.loop_alive) return "dead";
  return foreman.state === "running" && foreman.sleeping ? "sleeping" : foreman.state;
};

const capitalised = (text) => text.charAt(0).toUpperCase() + text.slice(1);

const inLocalTime = (words) =>
  words.text.replace("{time}", words.until ? localTime(words.until, SOON) : "later");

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

const externalLink = (text, url) => {
  const link = line("a", "", text);
  link.href = url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  return link;
};

const prLine = (pr) => {
  const isFailing = pr.state === "open" && pr.checks.failing > 0;
  const row = line("span", `pr${isFailing ? " failing" : ""}`, "PR ");
  const status = prStatus(pr);
  row.append(externalLink(`#${pr.number}`, pr.url), status ? ` · ${status}` : "");
  return row;
};

const actionButton = (label, isDisabled, onClick, className = "") => {
  const button = line("button", className, label);
  button.type = "button";
  button.disabled = isDisabled;
  button.addEventListener("click", onClick);
  return button;
};

const borderClass = (bot) => {
  if (bot.state.text === "loop died") return "border-error";
  if (bot.needs_you) return "border-waiting";
  return `border-${bot.state.tone}`;
};

const asksNote = (bot, isOpen) => {
  const note = line("p", "bot-note", "");
  if (!isOpen && bot.asks?.question) {
    note.append(line("strong", "asks", `${bot.asks.who} asks you:`), ` ${bot.asks.question}`);
    return note;
  }
  const split = bot.note.indexOf(" asks you");
  if (split >= 0) {
    note.append(line("strong", "asks", bot.note.slice(0, split + " asks you".length)), bot.note.slice(split + " asks you".length));
    return note;
  }
  note.append(line("strong", "asks", `${bot.asks.who} asks you`));
  return note;
};

const botNote = (bot, ctx) => {
  const pending = ctx.pending.get(bot.id);
  if (pending) return line("p", "bot-note muted", `${CONTROLS[pending.action].busy}...`);
  const failure = ctx.failures.get(bot.id);
  if (failure) {
    const still = failure.stateText ? ` It is still ${failure.stateText}.` : "";
    return line("p", "bot-note error", `Could not ${failure.action} it: ${failure.message}.${still}`);
  }
  if (bot.kind === "chat") return bot.asks || !bot.note ? null : line("p", "bot-note", bot.note);
  if (bot.asks) return asksNote(bot, ctx.openFolds.has(`${bot.id}|open`));
  if (bot.foreman) {
    const status = foremanStatus(bot.foreman);
    if (status === "running" || status === "sleeping") {
      const reason = waitReason(bot.foreman) || bot.note;
      return reason ? line("p", "bot-note", reason) : null;
    }
  }
  return bot.note ? line("p", "bot-note", bot.note) : null;
};

const botHead = (bot, ctx) => {
  const head = line("div", "bot-head", "");
  const title = line("div", "bot-title", "");
  const meta = line("div", "bot-meta", `${bot.kind} bot · `);
  meta.append(line("span", `bot-state state-${bot.state.tone}`, bot.state.text));
  title.append(line("strong", "bot-name", bot.name), meta);
  head.append(title);
  if (bot.main_action) {
    const isDisabled = ctx.isOffline || ctx.pending.has(bot.id);
    head.append(actionButton(CONTROLS[bot.main_action].label, isDisabled, () => ctx.controlBot(bot, bot.main_action), "bot-main"));
  }
  return head;
};

export const deletesLine = () => line("p", "error bot-deletes", "This deletes something.");

const openAsker = (asks, ctx) => {
  const agent = ctx.agents.find((entry) => entry.pane_id === asks.pane_id);
  if (!agent) return [];
  const shortWho = asks.who.replace(/^(worker|orch) /, "");
  return [actionButton(`Open ${shortWho}`, ctx.isOffline, () => ctx.openAgent(agent), "bot-open-agent")];
};

const asksCard = (asks, ctx) => {
  const box = line("div", "reason bot-asks", "");
  const text = line("p", "", "");
  if (asks.question) {
    text.append(line("strong", "", `${asks.who} asks:`), ` ${asks.question}`);
  } else {
    text.append(line("strong", "", `${asks.who} asks you`));
  }
  box.append(text, ...(asks.deletes ? [deletesLine()] : []), ...openAsker(asks, ctx));
  return box;
};

export const askTitle = ({ is_own, who, question }) => {
  if (is_own) return question ?? "Its chat asks you something";
  return question ? `${who} asks: ${question}` : `${who} waits for your answer`;
};

export const askWhen = ({ total, age }) =>
  [total > 1 && `1 of ${total}`, age && `${age} ago`].filter(Boolean).join(" · ");

const answerButtons = (bot, ctx) => {
  const isDisabled = ctx.isOffline || Boolean(ctx.answers.get(bot.id)?.isSending);
  const buttons = dialogButtons(bot.asks.dialog, true).map(({ key, label }) =>
    actionButton(label, isDisabled, () => ctx.answerBot(bot, key)));
  if (!buttons.length) return [];
  const row = line("div", "bot-answers", "");
  row.append(...buttons);
  return [row];
};

const chatAsksCard = (bot, ctx) => {
  const { asks } = bot;
  const box = line("div", "reason bot-asks chat-ask", "");
  const head = line("div", "bot-ask-head", "");
  head.append(line("strong", "", askTitle(asks)), line("span", "muted", askWhen(asks)));
  box.append(head);
  if (asks.deletes) box.append(deletesLine());
  if (asks.detail.length) box.append(line("pre", asks.deletes ? "error" : "muted", asks.detail.join("\n")));
  box.append(...(asks.is_own ? answerButtons(bot, ctx) : openAsker(asks, ctx)));
  const answer = ctx.answers.get(bot.id);
  const failed = answer?.pane === asks.pane_id ? answer.error : "";
  if (failed) box.append(line("p", "error", failed));
  return box;
};

const liveStatus = (agent, row, ctx) => statusLabel(agent, ctx.listAt);
const botStatus = (agent, row) => row.state.text;

const agentRow = (role, row, ctx, words = liveStatus) => {
  const agent = row.pane_id ? ctx.agents.find((entry) => entry.pane_id === row.pane_id) : null;
  const cls = `nested border-${row.state.tone}${agent?.stale ? " stale" : ""}`;
  if (!agent) {
    const box = line("div", `${cls} static`, "");
    box.append(
      line("span", "who", `${role} · ${row.name}`),
      line("span", `muted state-${row.state.tone}`, row.state.text),
    );
    return box;
  }
  const button = line("button", cls, "");
  button.type = "button";
  button.disabled = ctx.isOffline;
  button.append(
    line("span", "who", `${role} · ${row.name}`),
    line("span", `muted state-${row.state.tone}`, words(agent, row, ctx)),
  );
  button.addEventListener("click", () => ctx.openAgent(agent));
  return button;
};

const askedUnder = (row, asks) => {
  if (!asks || asks.is_own || row.pane_id !== asks.pane_id) return [];
  const question = asks.question ? [line("p", "muted bot-row-ask", asks.question)] : [];
  return [...question, ...(asks.deletes ? [deletesLine()] : [])];
};

/** A chat bot's work, in the terminal's words: each orchestrator with the workers it leads. */
export const workRows = (bot, ctx) =>
  bot.rows.flatMap((row) => {
    const element = agentRow(row.role, row, ctx, botStatus);
    if (row.is_led) element.classList.add("led");
    return [element, ...askedUnder(row, bot.asks)];
  });

const itemRow = (ctx) => (item) => {
  const box = line("div", "item", "");
  box.append(agentRow("orchestrator", item.orchestrator, ctx));
  const label = line("span", "item-label", "");
  const short = `#${item.item.split("#").pop()}`;
  label.append(item.url ? externalLink(short, item.url) : short, item.title ? ` ${item.title}` : "");
  if (item.pr) {
    label.append(" · ", prLine(item.pr));
  } else {
    label.append(" · no pull request yet");
  }
  box.append(label);
  box.append(...item.workers.map((worker) => agentRow("worker", worker, ctx)));
  return box;
};

const decisionFold = (botId, ctx) => (decision) => {
  const reason = REASON_MISSING_FROM_TEXT.includes(decision.action) ? ` · ${decision.reason}` : "";
  const details = document.createElement("details");
  const key = `${botId}|${decision.time}|${decision.action}|${decision.item ?? ""}`;
  details.dataset.key = key;
  details.open = ctx.openFolds.has(key);
  details.append(
    line("summary", "muted", `${relativeTime(decision.time)} · ${inLocalTime(decision)}`),
    line("span", "muted", `cycle ${decision.cycle}${reason}`),
    ...decision.skipped.map((words) => line("span", "muted", words)),
  );
  return details;
};

const quotaSummary = (quota) => {
  if (!quota?.harnesses?.length) return null;
  const parts = quota.harnesses.map((harness) => {
    const windows = harness.windows.map((w) => `${w.name} ${pct(w.used_pct)}${w.cap_pct === null ? "" : `/${pct(w.cap_pct)}`}`).join(", ");
    return `${harness.name}: ${windows || "no reading"}`;
  });
  return `Quota: ${parts.join(" · ")}`;
};

const detailsFold = (bot, ctx) => {
  const foreman = bot.foreman;
  if (!foreman) return null;
  const key = `${bot.id}|details`;
  const details = document.createElement("details");
  details.dataset.key = key;
  details.open = ctx.openFolds.has(key);
  const facts = [
    foreman.objective,
    foreman.repo,
    [`cycle ${foreman.cycle}`, foreman.window && `window ${foreman.window.name}`].filter(Boolean).join(" · "),
    quotaSummary(foreman.quota),
  ].filter(Boolean);
  details.append(line("summary", "muted", "Details"), ...facts.map((text) => line("span", "muted", text)));
  return details;
};

export const countsLine = (agentCounts) => {
  const counts = line("span", "bot-counts", "");
  agentCounts.forEach(([count, label], index) => {
    if (index > 0) counts.append(" · ");
    const cls = label === "waiting" ? "state-waiting" : label === "working" ? "state-working" : "muted";
    counts.append(line("span", cls, `${count} ${label}`));
  });
  return counts;
};

const agentsSummary = (agents) => {
  const summary = line("summary", "bot-agents-summary", "");
  if (!agents.counts.length) {
    summary.append(line("span", "muted", "No agents"));
    return summary;
  }
  summary.append(countsLine(agents.counts));
  if (agents.names.length) summary.append(line("span", "bot-agent-names muted", agents.names.join(", ")));
  return summary;
};

const foremanDetails = (bot, ctx) => {
  const key = `${bot.id}|open`;
  const details = document.createElement("details");
  details.className = "bot-agents";
  details.dataset.key = key;
  details.open = ctx.openFolds.has(key);
  details.append(agentsSummary(bot.agents));

  const body = line("div", "bot-body", "");
  if (bot.asks) body.append(asksCard(bot.asks, ctx));
  if (bot.items.length) {
    const running = bot.max_items ? `Its work, ${bot.items.length} of ${bot.max_items}` : "Its work";
    body.append(line("h3", "bot-section", running), ...bot.items.map(itemRow(ctx)));
  }
  if (bot.parked.length) {
    body.append(
      line("h3", "bot-section", "Parked"),
      ...bot.parked.map((entry) => {
        const short = `#${entry.item.split("#").pop()}`;
        const why = entry.reason ? `, ${entry.reason}` : "";
        return line("p", "muted bot-parked", `${short}${why}. Unpark it in the terminal.`);
      }),
    );
  }
  const decisions = bot.foreman?.decisions ?? [];
  if (decisions.length) {
    body.append(line("h3", "bot-section", "Last decisions"), ...decisions.toReversed().map(decisionFold(bot.id, ctx)));
  }
  const facts = detailsFold(bot, ctx);
  if (facts) body.append(facts);
  if (bot.actions.length) {
    const controls = line("div", "controls", "");
    const isDisabled = ctx.isOffline || ctx.pending.has(bot.id);
    controls.append(...bot.actions.map((action) => actionButton(CONTROLS[action].label, isDisabled, () => ctx.controlBot(bot, action))));
    body.append(controls);
  }
  details.append(body);
  return details;
};

const chatDetails = (bot, ctx) => {
  const key = `${bot.id}|open`;
  const details = document.createElement("details");
  details.className = "bot-agents";
  details.dataset.key = key;
  details.open = ctx.openFolds.has(key);
  const body = line("div", "bot-body", "");
  // The question card above already shows what is asked.
  body.append(...workRows({ ...bot, asks: null }, ctx));
  details.append(agentsSummary(bot.agents), body);
  return details;
};

const botCard = (ctx) => (bot) => {
  const card = line("article", `card bot ${borderClass(bot)}`, "");
  card.append(botHead(bot, ctx));
  const note = botNote(bot, ctx);
  if (note) card.append(note);
  if (bot.kind === "chat" && bot.asks) card.append(chatAsksCard(bot, ctx));
  if (bot.agents) card.append(bot.kind === "foreman" ? foremanDetails(bot, ctx) : chatDetails(bot, ctx));
  if (bot.chat) card.append(actionButton("Open chat", ctx.isOffline, () => ctx.openBotChat(bot), "bot-open-chat"));
  return card;
};

const unreadableCard = (entry) => {
  const card = line("article", "card bot border-muted", "");
  const title = line("div", "bot-title", "");
  const meta = line("div", "bot-meta", "");
  meta.append(line("span", "bot-state state-error", "can't read it"));
  title.append(line("strong", "bot-name", entry.name), meta);
  card.append(title, line("p", "bot-note muted", entry.error));
  return card;
};

const orphanCard = (ctx) => (repo) => {
  const card = line("article", "card bot border-muted", "");
  const head = line("div", "bot-head", "");
  const title = line("div", "bot-title", "");
  title.append(
    line("strong", "bot-name", repoName(repo)),
    line("div", "bot-meta muted", "orchestrator without foreman"),
  );
  head.append(title, actionButton("Start", ctx.isOffline, () => ctx.startForeman(repo), "bot-main"));
  card.append(head);
  return card;
};

const emptyState = () => {
  const box = line("div", "bots-empty", "");
  box.append(
    line("h2", "", "No bots yet"),
    line("p", "", "A bot keeps working on a job you give it. It starts workers and orchestrators, follows them, and comes back to you when it needs an answer."),
  );
  const list = line("dl", "bots-kinds", "");
  list.append(
    line("dt", "muted", "Chat bot"),
    line("dd", "", "You talk to it. It starts work on its own, in the repositories you choose and two at once. It asks before it deletes or works anywhere else. Create one in the terminal with workmux bot create."),
    line("dt", "muted", "Foreman bot"),
    line("dd", "", "A command you wrote picks the next issue of one repository. There is no chat with it."),
  );
  box.append(list);
  return box;
};

export const offlineNotice = (ageSecs) =>
  ageSecs === null
    ? "Connection lost. Buttons work again when it is back."
    : `Connection lost. This is what it looked like ${formatElapsed(ageSecs)} ago. Buttons work again when it is back.`;

export const renderBotsTab = (container, ctx) => {
  const openFolds = new Set([...container.querySelectorAll("details[open]")].map((details) => details.dataset.key));
  const merged = { ...ctx, openFolds };
  const hasAny = ctx.bots.length || ctx.unreadable.length || ctx.orphans.length;
  if (!hasAny) {
    container.replaceChildren(emptyState());
    return;
  }
  const parts = [];
  if (ctx.needYou > 0) {
    const label = ctx.needYou === 1 ? "1 needs you" : `${ctx.needYou} need you`;
    parts.push(line("p", "bots-need", label));
  }
  const grid = line("div", "bots-grid", "");
  grid.append(
    ...ctx.bots.map(botCard(merged)),
    ...ctx.orphans.map(orphanCard(merged)),
    ...ctx.unreadable.map(unreadableCard),
  );
  parts.push(grid);
  container.replaceChildren(...parts);
};
