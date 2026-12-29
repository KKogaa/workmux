import { formatElapsed, line } from "./format.js";
import { countsLine, workRows } from "./bots-view.js";
import { renderStartPanel } from "./chat-view.js";

const IDLE_HINT = "It goes on with the last conversation, if there is one. Its agents keep running either way.";
const PAUSED_NOTICE = "You paused it. It starts no new work. Running work goes on, and you can still talk to it.";
const LABELS = { pause: "Pause", resume: "Resume" };
const BUSY = { pause: "Pausing...", resume: "Resuming..." };

export const backCount = (needYou, bot) => Math.max(0, needYou - (bot?.needs_you ? 1 : 0));

const barWords = (bot, chat, now) => {
  if (chat.isStarting) return { text: "starting", tone: "muted" };
  const { status } = chat;
  if (!status) return { text: bot.name, tone: "muted" };
  if (!status.supported) return { text: "can't tell", tone: "muted" };
  if (status.chat) return { text: bot.state.text, tone: bot.state.tone, note: bot.needs_you ? "needs your answer" : "" };
  if (!chat.failure) return { text: "not running", tone: "muted" };
  if (!chat.endedAt) return { text: "not started", tone: "error" };
  return { text: `chat ended ${formatElapsed(Math.max(0, Math.floor((now - chat.endedAt) / 1000)))}`, tone: "error" };
};

export const botBar = (bot, chat, now = Date.now()) => {
  const action = chat.status?.supported === false ? undefined : bot.actions.find((name) => LABELS[name]);
  return {
    note: "",
    ...barWords(bot, chat, now),
    button: action ? { action, label: LABELS[action] } : null,
    notice: bot.chat?.is_paused ? bot.chat.pause_reason ?? PAUSED_NOTICE : "",
  };
};

export const renderBackButton = (button, needYou) => {
  const onBot = needYou !== null;
  const count = onBot && needYou > 0 ? [line("span", "badge", String(needYou))] : [];
  button.replaceChildren("\u2190", ...count);
  const waiting = count.length ? ` (${needYou} ${needYou === 1 ? "other needs" : "others need"} you)` : "";
  button.setAttribute("aria-label", onBot ? `Back to bots${waiting}` : "Back to agents");
};

const part = (container, id) => container.querySelector(`#${id}`);

export const renderBotBar = (container, { bot, chat, isOffline, pending, failure, agents, openAgent }) => {
  container.hidden = !bot;
  if (!bot) return;
  const bar = botBar(bot, chat);
  const state = line("span", `state-${bar.tone}`, bar.text);
  part(container, "bot-state").replaceChildren(state, ...(bar.note ? [` · ${bar.note}`] : []));
  const counts = part(container, "bot-counts");
  counts.hidden = !bot.agents;
  counts.replaceChildren(...(bot.agents ? [countsLine(bot.agents.counts)] : []));
  part(container, "bot-work").replaceChildren(...workRows(bot, { agents, openAgent, isOffline }));
  const button = part(container, "bot-pause");
  button.hidden = !bar.button;
  button.textContent = bar.button?.label ?? "";
  button.dataset.action = bar.button?.action ?? "";
  button.disabled = isOffline || Boolean(pending);
  const still = failure?.stateText ? ` It is still ${failure.stateText}.` : "";
  const failed = failure ? `Could not ${failure.action} it: ${failure.message}.${still}` : "";
  const result = part(container, "bot-result");
  result.hidden = !pending && !failed;
  result.className = pending ? "muted" : "error";
  result.textContent = pending ? BUSY[pending.action] : failed;
  part(container, "bot-settings").textContent = bot.chat?.settings ?? "";
  const notice = part(container, "bot-paused");
  notice.hidden = !bar.notice;
  notice.textContent = bar.notice;
};

export const setBotFold = (container, isOpen) => {
  part(container, "bot-fold").setAttribute("aria-expanded", String(isOpen));
  part(container, "bot-more").hidden = !isOpen;
};

export const renderBotPanel = (container, { bot, chat, isLoaded, error, onStart }) => {
  if (!bot) {
    const words = error || (isLoaded ? "This bot no longer exists." : "Loading...");
    container.replaceChildren(line("p", error ? "error" : "muted", words));
    return;
  }
  if (!chat.status) return container.replaceChildren(line("p", "muted", "Loading..."));
  if (!chat.status.supported) return container.replaceChildren(line("p", "muted", bot.note));
  renderStartPanel(container, {
    isKnown: true,
    starting: chat.isStarting,
    failure: chat.failure,
    onStart,
    id: "bot-chat-start",
    idleHint: IDLE_HINT,
  });
};
