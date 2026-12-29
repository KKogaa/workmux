import { postAgent, UnpairedError } from "./agent-actions.js";
import { createAgentDetail } from "./agent-detail.js";
import { renderAgentsTab } from "./agents-view.js";
import { chatMeta, newChatWarning, renderStartPanel } from "./chat-view.js";
import { backCount, renderBackButton, renderBotBar, renderBotPanel, setBotFold } from "./bot-page.js";
import { offlineNotice, renderBotsTab } from "./bots-view.js";
import { botFromHash, line, needsYou, paneFromHash, TABS, tabFromHash } from "./format.js";
import { createGraphView } from "./graph-view.js";
import { quotaBadge, quotaBanner, renderQuotaTab } from "./quota-view.js";

const LIST_MS = 2000;
const DETAIL_MS = 1500;
const HIDDEN_MS = 10000;
const RECONCILE_MS = 30000;
// lint-allow(hardcoded-limit): matches the fetch timeout used for panel reads in app.js
const FETCH_TIMEOUT_MS = 10000;
const SSE_RETRY_MIN_MS = 1000;
const SSE_RETRY_MAX_MS = 30000;
const SSE_COALESCE_MS = 50;

const KEYBOARD_PX = 120;
// lint-allow(hardcoded-limit): a start waits for tmux and the harness, past any poll timeout
const CHAT_START_MS = 60000;
const START_KEY = "workmux.start";

const $ = (id) => document.getElementById(id);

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
  draftPane: null,
  bots: [],
  unreadable: [],
  orphans: [],
  botsNeedYou: 0,
  botsTimeoutMs: 0,
  botsLastGoodAt: 0,
  pending: new Map(),
  failures: new Map(),
  answers: new Map(),
  botsError: "",
  isOffline: false,
  detail: null,
  offline: "",
  tab: TABS[0],
  chats: new Map(),
  chatPane: null,
};

const detailView = createAgentDetail(() => poll());
const graphView = createGraphView({
  root: $("panel-graph"),
  openStart: () => openStart(),
  openAgent: (agent) => openAgent(agent),
  act: async (pane, action, payload, timeoutMs) => {
    try {
      return await postAgent(pane, action, payload, timeoutMs);
    } catch (error) {
      if (error instanceof UnpairedError) unpair();
      throw error;
    }
  },
  fetchOutput: async (pane) => {
    const response = await fetch(`/api/agents/${encodeURIComponent(pane)}/output`, {
      cache: "no-store",
      signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
    });
    if (response.status === 401) {
      unpair();
      return null;
    }
    const body = await response.json().catch(() => ({}));
    if (!response.ok) {
      const error = new Error(body.error ?? response.statusText);
      error.status = response.status;
      throw error;
    }
    return body;
  },
});

const setPill = (text, kind) => {
  $("pill").textContent = text;
  $("pill").className = `pill ${kind}`;
};

const onChatTab = () => paneFromHash() === null && state.tab === "chat";
const onGraphTab = () => paneFromHash() === null && state.tab === "graph";

const chatFor = (key) => {
  if (!state.chats.has(key)) {
    state.chats.set(key, { key, status: null, at: 0, isStarting: false, failure: "", notice: "" });
  }
  return state.chats.get(key);
};

const onBotPage = () => botFromHash() !== null;
const botKey = (id) => `bot:${id}`;
const openBot = () => state.bots.find((bot) => bot.kind === "chat" && bot.id === botFromHash()) ?? null;

const openChat = () => {
  if (onBotPage()) return chatFor(botKey(botFromHash()));
  return onChatTab() ? chatFor("main") : null;
};

const chatUrl = (key) =>
  key === "main" ? "/api/chat" : `/api/bots/${encodeURIComponent(key.slice(botKey("").length))}/chat`;

const currentPane = () => {
  const pane = paneFromHash();
  if (pane !== null) return pane;
  const chat = openChat();
  return chat && !chat.isStarting ? chat.status?.chat?.pane_id ?? null : null;
};

const findAgent = (pane) =>
  [...state.chats.values()].find((chat) => chat.status?.chat?.pane_id === pane)?.status.chat ??
  state.list?.agents.find((a) => a.pane_id === pane);

const renderBotChrome = () => {
  const isBot = onBotPage() && state.paired;
  const bot = isBot ? openBot() : null;
  document.body.classList.toggle("bot-page", isBot);
  renderBackButton($("back"), isBot ? backCount(state.botsNeedYou, bot) : null);
  renderBotBar($("bot-bar"), {
    bot,
    chat: bot && chatFor(botKey(bot.id)),
    isOffline: state.isOffline,
    pending: state.pending.get(bot?.id),
    failure: state.failures.get(bot?.id),
    agents: state.list?.agents ?? [],
    openAgent,
  });
  if (isBot) $("title").textContent = bot?.name ?? "Bot";
  $("prompt").placeholder = bot ? `Message ${bot.name}` : "Send a prompt";
};

const placeDetailBar = (view) => {
  const home = onBotPage() ? $("bot-more") : $("detail");
  if ($("bar").parentElement !== home) home.prepend($("bar"));
  $("bar").hidden = onBotPage() && view !== "detail";
};

const show = (view) => {
  const onBot = onBotPage() && view !== "pair";
  const chatting = view === "detail" && (onChatTab() || onBot);
  const notice = chatting ? openChat().notice : "";
  for (const id of ["pair", "list", "detail"]) $(id).hidden = id !== view;
  $("back").hidden = !onBot && (view !== "detail" || chatting);
  $("tabs").hidden = onBot || (view !== "list" && !chatting);
  $("chat-new").hidden = !chatting;
  $("chat-notice").hidden = !notice;
  $("chat-notice").textContent = notice;
  if (view !== "detail" || chatting) $("title").textContent = "workmux";
  placeDetailBar(view);
  renderBotChrome();
  if (view === "list" && onGraphTab()) graphView.show();
  else graphView.hide();
};

const tabButton = (tab) => $(`tab-${tab}`);

const showTab = () => {
  const onBot = onBotPage();
  const tab = onBot ? "bots" : tabFromHash() ?? state.tab;
  if (tab !== state.tab) $("main").scrollTop = 0;
  state.tab = tab;
  for (const name of TABS) {
    const selected = name === tab;
    $(`panel-${name}`).hidden = onBot || !selected;
    tabButton(name).setAttribute("aria-selected", String(selected));
    tabButton(name).tabIndex = selected ? 0 : -1;
  }
  $("panel-bot").hidden = !onBot;
  $("quota-banner").hidden = onBot || ["graph", "quota", "chat"].includes(tab);
  if (state.paired && onGraphTab()) show("list");
};

const openTab = (tab) => {
  location.hash = `tab=${tab}`;
};

const setBadge = (tab, text) => {
  $(`badge-${tab}`).textContent = text;
  $(`badge-${tab}`).hidden = !text;
};

class Unpaired extends Error {}
class Gone extends Error {}
class ServerError extends Error {}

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
  if (!response.ok) throw new ServerError(body.error ?? response.statusText);
  state.etags.set(url, response.headers.get("ETag"));
  return body;
}

const openAgent = (agent) => {
  location.hash = `agent=${encodeURIComponent(agent.pane_id)}`;
};

const openBotChat = (bot) => {
  location.hash = `bot=${encodeURIComponent(bot.id)}`;
};

const botForemen = () => state.bots.map((bot) => bot.foreman).filter(Boolean);

const stopKeepRunning = (bot) => {
  const parts = [
    bot.orchestrator_count > 0 && `${bot.orchestrator_count} ${bot.orchestrator_count === 1 ? "orchestrator" : "orchestrators"}`,
    bot.worker_count > 0 && `${bot.worker_count} ${bot.worker_count === 1 ? "worker" : "workers"}`,
  ].filter(Boolean);
  if (!parts.length) return "";
  const verb = bot.orchestrator_count + bot.worker_count === 1 ? "keeps" : "keep";
  return ` Its ${parts.join(" and ")} ${verb} running.`;
};

let stopTarget = null;

const openStopDialog = (bot) => {
  stopTarget = bot;
  $("bot-stop-title").textContent = `Stop ${bot.name}?`;
  $("bot-stop-text").textContent = `It will not start new work until you start it again.${stopKeepRunning(bot)}`;
  $("bot-stop").showModal();
};

const controlBot = (bot, action) => {
  if (state.isOffline) return;
  if (action === "start") {
    if (bot.foreman) openForemanStart(bot.foreman.repo);
    return;
  }
  if (action === "stop") {
    openStopDialog(bot);
    return;
  }
  return postBotAction(bot.id, action);
};

const renderList = () => {
  const { bots, unreadable, orphans, botsNeedYou, listAt, pending, failures, isOffline, botsLastGoodAt } = state;
  const foremen = botForemen();
  const agents = state.list?.agents ?? [];
  const ageSecs = botsLastGoodAt ? Math.max(0, Math.floor((Date.now() - botsLastGoodAt) / 1000)) : null;
  renderAgentsTab($("agents"), { agents, listAt, openAgent });
  renderBotsTab($("bots"), {
    bots,
    unreadable,
    orphans,
    needYou: botsNeedYou,
    agents,
    listAt,
    pending,
    failures,
    answers: state.answers,
    isOffline,
    controlBot,
    answerBot,
    startForeman: openForemanStart,
    openAgent,
    openBotChat,
  });
  renderQuotaTab($("quota"), { foremen, error: state.botsError });
  $("quota-banner").replaceChildren(...[quotaBanner(foremen, () => openTab("quota"))].filter(Boolean));
  setBadge("agents", state.list?.agents.filter(needsYou).length || "");
  setBadge("bots", botsNeedYou || "");
  setBadge("quota", quotaBadge(foremen));
  $("bots-offline").hidden = !isOffline;
  $("bots-offline").textContent = isOffline ? offlineNotice(ageSecs) : "";
  $("new-foreman").disabled = isOffline;
  $("bots-error").textContent = state.botsError;
  renderBotChrome();
};

const setConnection = (isLost) => {
  state.isOffline = isLost;
  if (isLost) setPill("offline", "offline");
  else if (state.paired) setPill("live", "live");
  renderList();
};

const refreshStateTextFor = async (botId) => {
  try {
    await refreshBots();
    if (state.botsError) return null;
    setConnection(false);
    const bot = state.bots.find((entry) => entry.id === botId);
    return bot ? bot.state.text : null;
  } catch (error) {
    if (error instanceof Unpaired) throw error;
    return null;
  }
};

async function postBotAction(botId, action) {
  const pending = { action, takenAt: null };
  state.failures.delete(botId);
  state.pending.set(botId, pending);
  renderList();
  try {
    const isChatBot = state.bots.find((bot) => bot.id === botId)?.kind === "chat";
    const url = isChatBot ? `/api/bots/${encodeURIComponent(botId)}/${action}` : `/api/foreman/${action}`;
    const response = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: isChatBot ? undefined : JSON.stringify({ loop_id: botId }),
      signal: AbortSignal.timeout(state.botsTimeoutMs || FETCH_TIMEOUT_MS),
    });
    if (response.status === 401) {
      state.pending.delete(botId);
      return unpair();
    }
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new ServerError(body.error ?? response.statusText);
    pending.takenAt = Date.now();
    await refreshBots().catch((error) => {
      if (error instanceof Unpaired) throw error;
      setConnection(true);
    });
  } catch (error) {
    if (error instanceof Unpaired) {
      state.pending.delete(botId);
      return unpair();
    }
    state.pending.delete(botId);
    if (!(error instanceof ServerError)) setConnection(true);
    const stateText = await refreshStateTextFor(botId).catch((refreshError) => {
      if (refreshError instanceof Unpaired) {
        unpair();
        return undefined;
      }
      return null;
    });
    if (stateText === undefined) return;
    state.failures.set(botId, { action, message: error.message, stateText });
    renderList();
  }
}

const settleControlsTakenBefore = (askedAt) => {
  for (const [botId, { takenAt }] of state.pending) {
    if (takenAt !== null && takenAt <= askedAt) state.pending.delete(botId);
  }
};

/** Sends the key for the question the card showed; the server refuses a changed prompt. */
async function answerBot(bot, key) {
  if (state.sending) return;
  const { pane_id: pane, dialog } = bot.asks;
  state.answers.set(bot.id, { isSending: true, error: "" });
  renderList();
  let failure = "";
  await post(pane, "key", { key, dialog: dialog.id }, (_, message) => {
    failure = message;
  });
  state.answers.set(bot.id, { isSending: false, error: failure, pane });
  renderList();
}

const clearAnsweredFailures = () => {
  const asking = new Set(state.bots.filter((bot) => bot.asks).map((bot) => bot.id));
  for (const botId of state.answers.keys()) {
    if (!asking.has(botId)) state.answers.delete(botId);
  }
};

const clearStaleFailures = () => {
  for (const [botId, failure] of state.failures) {
    const bot = state.bots.find((entry) => entry.id === botId);
    if (!bot || (failure.stateText !== null && bot.state.text !== failure.stateText)) {
      state.failures.delete(botId);
    }
  }
};

async function refreshBots() {
  const url = "/api/bots";
  const askedAt = Date.now();
  try {
    const body = await fetchChanged(url);
    if (body) {
      state.bots = body.bots;
      state.unreadable = body.unreadable;
      state.orphans = body.orphans;
      state.botsNeedYou = body.need_you;
      state.botsTimeoutMs = body.timeout_ms;
    }
    state.botsLastGoodAt = Date.now();
    state.botsError = "";
    settleControlsTakenBefore(askedAt);
    clearStaleFailures();
    clearAnsweredFailures();
  } catch (error) {
    if (error instanceof ServerError) {
      state.etags.delete(url);
      state.botsError = `Bots: ${error.message}`;
      renderList();
      return;
    }
    throw error;
  }
  renderList();
}

async function refreshList() {
  const body = await fetchChanged("/api/agents");
  if (body) {
    state.list = body;
    state.listAt = Date.now();
  }
  renderList();
}

async function refreshGraph() {
  const reply = await fetchChanged("/api/graph");
  if (reply) graphView.render(reply);
}

async function refreshChatStatus(chat) {
  chat.readError = null;
  const body = await fetchChanged(chatUrl(chat.key)).catch((error) => {
    const isBotAnswer = chat.key !== "main" && (error instanceof Gone || error instanceof ServerError);
    if (!isBotAnswer) throw error;
    chat.readError = error;
    chat.status = null;
    return null;
  });
  if (body) {
    chat.status = body;
    chat.at = Date.now();
  }
  $("tab-chat").hidden = !state.chats.get("main")?.status?.supported;
}

const renderChatStart = (chat) => {
  if (chat.key !== "main") {
    return renderBotPanel($("panel-bot"), {
      bot: openBot(),
      chat,
      isLoaded: state.botsLastGoodAt > 0,
      error: state.botsError,
      onStart: () => startChat(chat, false),
    });
  }
  return renderStartPanel($("panel-chat"), {
    isKnown: Boolean(chat.status),
    starting: chat.isStarting,
    failure: chat.failure,
    onStart: () => startChat(chat, false),
  });
};

const switchChatPane = (pane) => {
  if (pane === state.chatPane) return;
  state.chatPane = pane;
  state.detail = null;
  state.etags.clear();
  detailView.reset();
  if (pane && pane !== state.draftPane) {
    $("prompt").value = "";
    state.draftPane = pane;
  }
};

const chatEnded = (chat) => {
  chat.failure = "The chat ended.";
  chat.endedAt = Date.now();
  chat.notice = "";
  switchChatPane(null);
};

async function refreshChat(chat) {
  await Promise.all([refreshChatStatus(chat), refreshList(), refreshBots()]);
  if (openChat() !== chat) return;
  if (chat.key !== "main" && !openBot()) {
    chat.status = null;
    switchChatPane(null);
    return renderChatStart(chat);
  }
  if (chat.readError) throw chat.readError;
  const pane = currentPane();
  if (!pane) {
    if (state.chatPane && !chat.isStarting) chatEnded(chat);
    return renderChatStart(chat);
  }
  chat.failure = "";
  chat.endedAt = 0;
  switchChatPane(pane);
  try {
    await refreshDetail(pane);
  } catch (error) {
    if (!(error instanceof Gone)) throw error;
    chat.status = { ...chat.status, chat: null };
    chatEnded(chat);
    renderChatStart(chat);
  }
}

async function startChat(chat, isNew) {
  if (chat.isStarting) return;
  chat.isStarting = true;
  chat.failure = "";
  chat.endedAt = 0;
  chat.notice = "";
  switchChatPane(null);
  show("list");
  renderChatStart(chat);
  try {
    const response = await fetch(`${chatUrl(chat.key)}/start`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ new: isNew }),
      signal: AbortSignal.timeout(CHAT_START_MS),
    });
    if (response.status === 401) return unpair();
    const reply = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(reply.error ?? response.statusText);
    chat.notice = reply.notice ?? "";
  } catch (error) {
    chat.failure = error.message;
    chat.notice = error.message;
  } finally {
    chat.isStarting = false;
  }
  if (state.paired) poll();
}

const enableActions = () => {
  const agent = findAgent(currentPane());
  const noKeys = agent?.can_send_keys === false;
  const busy = state.sending || !state.input || Boolean(state.offline);
  for (const button of document.querySelectorAll("#keys [data-key], #choices button")) button.disabled = busy || noKeys;
  $("send").disabled = busy;
};

const refreshSoon = () => {
  clearTimeout(state.timer);
  state.timer = setTimeout(poll, state.input?.refresh_after_ms ?? LIST_MS);
};

const showActionError = (pane, message) => {
  if (pane === currentPane()) $("action-error").textContent = message;
};

async function post(pane, action, payload, report = showActionError) {
  if (state.sending) return false;
  state.sending = true;
  enableActions();
  $("action-error").textContent = "";
  try {
    await postAgent(pane, action, payload, state.input?.timeout_ms ?? (state.botsTimeoutMs || FETCH_TIMEOUT_MS));
    refreshSoon();
    return true;
  } catch (error) {
    if (error instanceof UnpairedError) {
      unpair();
      return false;
    }
    if (error?.status === 409) refreshSoon();
    report(pane, error.message);
    return false;
  } finally {
    state.sending = false;
    enableActions();
  }
}

async function fetchMessages(pane) {
  const after = detailView.messagesAfter(pane);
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
  if (pane !== currentPane() || !state.detail) return;
  const agent = findAgent(pane);
  const conversation = detailView.wantsChat(agent) ? await fetchMessages(pane) : null;
  if (pane !== currentPane()) return;
  const detail = state.detail;
  show("detail");
  const chatting = onChatTab() || onBotPage();
  if (!chatting) $("title").textContent = agent ? `${agent.project} / ${agent.worktree}` : pane;
  const meta = chatting ? chatMeta(detail.status, agent, openChat().at) : undefined;
  detailView.render({ pane, agent, detail, conversation, meta, facts: !chatting, isPermissionCard: onBotPage() });
  state.input = detail.input;
}

const setOffline = (message) => {
  state.offline = message;
  $("offline").hidden = !message;
  $("offline").textContent = message;
  enableActions();
  detailView.keepBottom();
};

const showFailure = (pane, error) => {
  const message = error instanceof Gone ? error.message : `Server unreachable: ${error.message}`;
  if (pane) setOffline(message);
  if (onGraphTab()) graphView.setConnection(message);
};

const fitViewport = () => {
  const view = window.visualViewport;
  if (!view) return;
  document.documentElement.style.setProperty("--vh", `${view.height}px`);
  document.body.classList.toggle("keyboard", window.innerHeight - view.height > KEYBOARD_PX);
  window.scrollTo(0, 0);
  detailView.keepBottom();
};

const pollInterval = (pane) => {
  if (document.hidden) return state.sseConnected ? RECONCILE_MS : HIDDEN_MS;
  if (pane) return DETAIL_MS;
  if (onChatTab() || onBotPage()) return LIST_MS;
  return state.sseConnected ? RECONCILE_MS : LIST_MS;
};

const schedulePoll = () => {
  clearTimeout(state.timer);
  if (!state.paired) return;
  state.timer = setTimeout(poll, pollInterval(currentPane()));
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
  if (topics.has("resync") || onChatTab() || onBotPage()) return poll();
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
    const hasAgentNews = ["agent-status", "pane-lifecycle", "git-pr"].some((topic) => topics.has(topic));
    if (hasAgentNews) {
      tasks.push(refreshList(), refreshChatStatus(chatFor("main")));
      if (onGraphTab()) tasks.push(refreshGraph());
    }
    if (topics.has("foreman") || topics.has("git-pr")) {
      tasks.push(refreshBots());
    }
    if (tasks.length) {
      await Promise.all(tasks);
      if (generation !== state.generation || !state.paired) return;
      show("list");
      setConnection(false);
      if (hasAgentNews) graphView.setConnection("");
    }
  } catch (error) {
    if (generation !== state.generation || !state.paired) return;
    if (error instanceof Unpaired) return unpair();
    if (error instanceof Gone) setPill("live", "live");
    else setConnection(true);
    showFailure(pane, error);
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

const refreshView = () => {
  const pane = paneFromHash();
  if (pane) return refreshDetail(pane);
  if (openChat()) return refreshChat(openChat());
  const chat = refreshChatStatus(chatFor("main")).catch((error) => {
    if (error instanceof Unpaired) throw error;
  });
  return Promise.all([refreshList(), refreshBots(), chat, onGraphTab() && refreshGraph()]);
};

async function poll() {
  const generation = ++state.generation;
  clearTimeout(state.timer);
  if (!state.paired) return;
  try {
    await refreshView();
    if (generation !== state.generation) return;
    const pane = currentPane();
    show(pane ? "detail" : "list");
    if (pane) setOffline("");
    setConnection(false);
    graphView.setConnection("");
  } catch (error) {
    if (generation !== state.generation) return;
    if (error instanceof Unpaired) return unpair();
    if (error instanceof Gone) setPill("live", "live");
    else setConnection(true);
    const pane = currentPane();
    show(pane ? "detail" : "list");
    showFailure(pane, error);
  }
  state.timer = setTimeout(poll, pollInterval(currentPane()));
}

const openViewFresh = () => {
  state.etags.clear();
  state.detail = null;
  state.chatPane = null;
  showTab();
  detailView.reset();
  setBotFold($("bot-bar"), false);
  if (onBotPage() && state.paired) {
    show("list");
    renderChatStart(openChat());
  }
  setOffline("");
  $("action-error").textContent = "";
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
  const dialog = key === "yes" || key === "no" ? detailView.shownDialog() : null;
  post(currentPane(), "key", { key, dialog });
};
$("keys").addEventListener("click", pressKey);

$("choices").addEventListener("click", (event) => {
  const { choice } = event.target.dataset;
  const dialog = detailView.shownDialog();
  if (!choice || !dialog) return;
  post(currentPane(), "key", { key: choice, dialog });
});

$("composer").addEventListener("submit", async (event) => {
  event.preventDefault();
  const pane = currentPane();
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
  $("start-codemaxxing").checked = place.codemaxxing;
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
  botForemen().find((foreman) => foreman.repo === foremanStart.place.dir);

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
  $("fs-recorded").textContent = recorded ? `Goal: ${recorded.objective}` : "";
  $("fs-objective-row").hidden = Boolean(recorded);
  $("fs-objective").value = "";
  showForemanStep("details");
};

const openForemanStart = async (repo) => {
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
  const wanted = foremanStart.places.find((place) => place.dir === repo);
  if (wanted) chooseForemanPlace(wanted);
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
    await refreshBots();
    renderList();
  } catch (error) {
    $("fs-error").textContent = error.message;
  } finally {
    $("fs-go").disabled = false;
  }
}

$("new-foreman").addEventListener("click", () => openForemanStart());
$("fs-cancel").addEventListener("click", () => $("foreman-start").close());
$("fs-back").addEventListener("click", () =>
  showForemanStep(foremanStart.step === "confirm" ? "details" : "place"));
$("foreman-start-form").addEventListener("submit", (event) => {
  event.preventDefault();
  if (foremanStart.step === "details") {
    if (!recordedForeman() && !$("fs-objective").value.trim()) {
      $("fs-error").textContent = "The goal is required.";
      return;
    }
    $("fs-confirm-text").textContent =
      `The foreman bot for ${foremanStart.place.label} starts orchestrators in codemaxxing mode inside its run window. Those orchestrators run without permission prompts.`;
    return showForemanStep("confirm");
  }
  startForeman();
});

$("bot-stop-cancel").addEventListener("click", () => {
  stopTarget = null;
  $("bot-stop").close();
});
$("bot-stop-form").addEventListener("submit", (event) => {
  event.preventDefault();
  const target = stopTarget;
  stopTarget = null;
  $("bot-stop").close();
  if (target) postBotAction(target.id, "stop");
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

$("chat-new").addEventListener("click", () => {
  const { chat, harness } = openChat().status;
  $("chat-confirm-text").textContent = newChatWarning(chat?.status === "working", harness);
  $("chat-confirm").returnValue = "";
  $("chat-confirm").showModal();
});
$("chat-confirm").addEventListener("close", () => {
  const chat = openChat();
  if (chat && $("chat-confirm").returnValue === "start") startChat(chat, true);
});
$("back").addEventListener("click", () => openTab(state.tab));
$("bot-fold").addEventListener("click", () => {
  setBotFold($("bot-bar"), $("bot-fold").getAttribute("aria-expanded") !== "true");
  detailView.keepBottom();
});
$("bot-pause").addEventListener("click", () => {
  const bot = openBot();
  if (bot) controlBot(bot, $("bot-pause").dataset.action);
});
$("tabs").addEventListener("click", (event) => {
  const { tab } = event.target.closest("[role=tab]")?.dataset ?? {};
  if (tab) openTab(tab);
});
$("tabs").addEventListener("keydown", (event) => {
  const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
  if (!step) return;
  const shown = TABS.filter((name) => !tabButton(name).hidden);
  const next = shown.at((shown.indexOf(state.tab) + step) % shown.length);
  openTab(next);
  tabButton(next).focus();
});
window.visualViewport?.addEventListener("resize", fitViewport);
window.addEventListener("hashchange", (event) => {
  const wasTab = paneFromHash(new URL(event.oldURL).hash) === null;
  const touchesChat = state.tab === "chat" || tabFromHash() === "chat";
  const touchesBot = onBotPage() || botFromHash(new URL(event.oldURL).hash) !== null;
  if (!wasTab || paneFromHash() !== null || touchesChat || touchesBot) return openViewFresh();
  showTab();
  if (onGraphTab()) poll();
});
window.addEventListener("offline", () => setConnection(true));
window.addEventListener("online", () => {
  setConnection(false);
  poll();
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) poll();
});

if (!tabFromHash() && paneFromHash() === null && !onBotPage()) history.replaceState(null, "", `#tab=${state.tab}`);
fitViewport();
if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js");
openViewFresh();
