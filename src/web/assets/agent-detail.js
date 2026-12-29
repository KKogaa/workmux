import { line } from "./format.js";
import { renderMarkdown } from "./markdown.js";

const NEAR_BOTTOM_PX = 24;
const DETAIL_LINES = 6;
const RAW_KEY = "workmux.raw";

const $ = (id) => document.getElementById(id);

const readRaw = () => {
  try {
    return localStorage.getItem(RAW_KEY) === "1";
  } catch {
    return false;
  }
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

const outputNodes = (output, raw) => {
  if (!raw) return toBlocks(output).map(blockElement);
  return [line("pre", "code raw", output)];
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
  scroller.addEventListener("toggle", () => {
    stuck = atBottom();
  }, true);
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

const PASTE = "(?:<pasted_content[^>]*>\\s*)?";
const ORIGINS = [
  { kind: "compaction", pattern: /^This session is being continued from a previous conversation/ },
  { kind: "compaction", pattern: /Your REPL VM state was kept across this compaction/ },
  { kind: "prompt", pattern: new RegExp(`^${PASTE}This session is a dotagents software-factory worker`) },
  { kind: "prompt", pattern: new RegExp(`^${PASTE}Load the fleet skill and act as `) },
  { kind: "prompt", pattern: new RegExp(`^${PASTE}Autonomy: \\w+\\nItem: `) },
  { kind: "tool", pattern: /^<task-notification>/ },
];
const TASK_HEADING = /^## Task$/m;
const TASK_PROMPT_CHARS = 600;

const userKind = (text, isFirst) => {
  const origin = ORIGINS.find(({ pattern }) => pattern.test(text));
  if (origin) return origin.kind;
  return isFirst && text.length > TASK_PROMPT_CHARS && TASK_HEADING.test(text) ? "prompt" : "human";
};

export const classifyMessage = (message, isFirst = false) => {
  const { role, kind, tool, text } = message;
  if (kind === "tool") return tool === "AskUserQuestion" && role === "assistant" ? "question" : "tool";
  if (role === "user") return userKind(text, isFirst);
  return text.trim() === "Poll" ? "tool" : "assistant";
};

export const shouldShowYesNo = (detail, lastKind = null) =>
  Boolean(detail.dialog) || (lastKind !== "question" && (detail.status === "waiting" || detail.status === "check"));

export const collapseDetail = (lines, expanded) => {
  const hidden = lines.length - DETAIL_LINES;
  if (hidden <= 0) return { text: lines.join("\n"), more: null };
  return expanded
    ? { text: lines.join("\n"), more: "Show less" }
    : { text: lines.slice(0, DETAIL_LINES).join("\n"), more: `Show more (${hidden} more lines)` };
};

const QUESTION = /"question": ("(?:[^"\\]|\\.)*")/g;

const parseQuestions = (json) => {
  try {
    return JSON.parse(json).questions ?? [];
  } catch {
    return [...json.matchAll(QUESTION)].map(([, question]) => ({ question: JSON.parse(question), options: [{ label: "Open Raw to see the options" }] }));
  }
};

export const questionText = (message) => {
  const json = message.text.slice(message.text.indexOf("\n") + 1);
  const blocks = parseQuestions(json).map(({ question, options = [] }) =>
    [`**${question}**`, ...options.map(({ label }) => `- ${label}`)].join("\n"));
  return blocks.join("\n\n") || "Asking a question. Open Raw to read it.";
};

export const dialogButtons = (dialog, isPermissionCard = false) => {
  const options = dialog?.options ?? [];
  const isPermission = options.length > 0 && options.every(({ label }) => /^(Yes|No)\b/.test(label));
  if (isPermissionCard && isPermission) return [{ key: "yes", label: "Allow once" }, { key: "no", label: "Deny" }];
  return options.map(({ key, label }) => ({ key, label: `${key}. ${label}` }));
};

export const agentFacts = (agent) => [
  ["Role", agent.role],
  ["Item", agent.item],
  ["Runs", agent.runtime ?? agent.agent_kind],
  ["Session", agent.session],
  ["Window", agent.window_name],
  ["Remote", agent.remote_name],
].filter(([, value]) => value);

const toolBubble = (message) => {
  const [first, ...rest] = message.text.split("\n");
  const result = message.role === "user";
  const body = result ? message.text : rest.join("\n");
  const summary = document.createElement("summary");
  summary.append(line("strong", "", result ? `${message.tool ?? "Task"} result` : message.tool));
  summary.append(line("span", "muted", ` ${first || (result ? "(empty)" : "")}`));
  const details = document.createElement("details");
  details.className = `tool ${result ? "result" : "call"}`;
  details.append(summary);
  if (body.trim()) details.append(line("pre", "code", body));
  else summary.classList.add("flat");
  return details;
};

const collapsed = (label, text) => {
  const details = line("details", "collapsed-msg", "");
  details.append(line("summary", "", label), line("p", "prose", text));
  return details;
};

const assistantBubble = (text) => {
  const element = line("div", "bubble assistant", "");
  element.append(...renderMarkdown(text));
  return element;
};

const BUBBLES = {
  tool: toolBubble,
  question: (message) => assistantBubble(questionText(message)),
  prompt: ({ text }) => collapsed(`Start prompt (${text.split("\n").length} lines)`, text),
  compaction: ({ text }) => collapsed("Context summary", text),
  human: ({ text }) => line("div", "bubble user", text),
  assistant: ({ text }) => assistantBubble(text),
};

const tailNodes = (detail) => {
  if (detail.status !== "working") return [];
  const typing = line("div", "typing", "● ● ●");
  typing.setAttribute("role", "status");
  typing.setAttribute("aria-label", "Working");
  return [typing];
};

const createToggle = (id, label, onToggle) => {
  const button = line("button", "", label);
  button.id = id;
  button.type = "button";
  const press = (on) => button.setAttribute("aria-pressed", String(on));
  press(false);
  button.addEventListener("click", () => {
    const on = button.getAttribute("aria-pressed") !== "true";
    press(on);
    onToggle(on);
  });
  return button;
};

export const createAgentDetail = (onRawChange) => {
  const stream = createScroller($("output"), $("new-output"));
  const view = {
    raw: readRaw(),
    kind: null,
    output: null,
    dialog: null,
    asking: false,
    showDetails: false,
    showTools: false,
    showKeys: false,
    chat: { pane: null, count: 0, tools: 0, firstUser: null, lastKind: null, list: null, tail: null, tailKey: null },
  };

  const facts = line("dl", "", "");
  facts.id = "facts";
  $("bar").after(facts);

  const showKeys = () => {
    const yesNo = view.asking && !view.dialog?.options?.length;
    for (const button of $("keys").querySelectorAll("[data-key]")) {
      const answers = button.dataset.key === "yes" || button.dataset.key === "no";
      button.hidden = answers ? !yesNo : !view.showKeys;
    }
    $("keys").hidden = !yesNo && !view.showKeys;
    stream.keepBottom();
  };

  const showFacts = () => {
    facts.hidden = !view.showDetails || !facts.childElementCount;
    stream.keepBottom();
  };

  const showTools = () => {
    view.chat.list?.classList.toggle("show-tools", view.showTools);
    tools.hidden = view.kind !== "chat" || view.chat.tools === 0;
    tools.textContent = `Tools (${view.chat.tools})`;
    stream.keepBottom();
  };

  const details = createToggle("details", "Details", (on) => {
    view.showDetails = on;
    showFacts();
  });
  const tools = createToggle("tools", "Tools", (on) => {
    view.showTools = on;
    showTools();
  });
  $("raw").before(details, tools);
  $("prompt").before(createToggle("keys-toggle", "Keys", (on) => {
    view.showKeys = on;
    showKeys();
  }));

  const renderFacts = (agent) => {
    const entries = agent ? agentFacts(agent) : [];
    details.hidden = entries.length === 0;
    facts.replaceChildren(...entries.flatMap(([name, value]) => [line("dt", "", name), line("dd", "", value)]));
    showFacts();
  };

  const wantsChat = (agent) => agent?.agent_kind === "claude" && !view.raw;

  const showRaw = () => {
    $("raw").setAttribute("aria-pressed", String(view.raw));
  };

  const renderDetail = (lines, expanded) => {
    const { text, more } = collapseDetail(lines, expanded);
    const toggle = $("dialog-more");
    $("dialog-detail").textContent = text;
    toggle.hidden = !more;
    toggle.textContent = more ?? "";
    toggle.onclick = () => renderDetail(lines, !expanded);
  };

  const choiceButton = ({ key, label }) => {
    const button = line("button", "", label);
    button.type = "button";
    button.dataset.choice = key;
    return button;
  };

  const renderDialog = (dialog, isPermissionCard = false) => {
    if (dialog && dialog.id === view.dialog?.id) return;
    view.dialog = dialog;
    $("dialog").hidden = !dialog;
    $("question").textContent = dialog?.question ?? "";
    $("dialog-deletes").hidden = !dialog?.deletes;
    $("dialog").classList.toggle("deletes", Boolean(dialog?.deletes));
    renderDetail(dialog?.detail ?? [], false);
    $("choices").replaceChildren(...dialogButtons(dialog, isPermissionCard).map(choiceButton));
  };

  const startChat = (pane) => {
    const { chat } = view;
    chat.pane = pane;
    chat.count = 0;
    chat.tools = 0;
    chat.firstUser = null;
    chat.lastKind = null;
    chat.tailKey = null;
    chat.list = line("div", "chat", "");
    chat.tail = line("div", "chat-tail", "");
    view.kind = "chat";
    stream.render([chat.list, chat.tail], false);
  };

  const renderChat = (pane, conversation, detail) => {
    const { chat } = view;
    if (view.kind !== "chat" || chat.pane !== pane) startChat(pane);
    const first = conversation.messages[0];
    if (first && Number(first.id) < chat.count) startChat(pane);
    const fresh = conversation.messages.filter((message) => Number(message.id) >= chat.count);
    chat.firstUser ??= fresh.find(({ role, kind }) => role === "user" && kind === "text")?.id ?? null;
    const kinds = fresh.map((message) => classifyMessage(message, message.id === chat.firstUser));
    const toolCount = kinds.filter((kind) => kind === "tool").length;
    chat.list.append(...fresh.map((message, index) => BUBBLES[kinds[index]](message)));
    chat.tools += toolCount;
    chat.lastKind = kinds.at(-1) ?? chat.lastKind;
    showTools();
    chat.count = Number(conversation.cursor) || chat.count;
    const tailKey = detail.status;
    const tailChanged = tailKey !== chat.tailKey;
    if (tailChanged) {
      chat.tailKey = tailKey;
      chat.tail.replaceChildren(...tailNodes(detail));
    }
    const visible = view.showTools ? fresh.length : fresh.length - toolCount;
    if (visible || tailChanged) stream.appended();
  };

  const renderOutput = (output) => {
    if (output === view.output && view.kind === "pane") return;
    view.output = output;
    view.kind = "pane";
    stream.render(outputNodes(output, view.raw));
    showTools();
  };

  $("raw").addEventListener("click", () => {
    view.raw = !view.raw;
    try {
      localStorage.setItem(RAW_KEY, view.raw ? "1" : "0");
    } catch {
      showRaw();
    }
    showRaw();
    view.output = null;
    view.kind = null;
    onRawChange();
  });
  showRaw();

  return {
    keepBottom: stream.keepBottom,
    shownDialog: () => view.dialog?.id ?? null,
    wantsChat,
    messagesAfter: (pane) => (view.kind === "chat" && view.chat.pane === pane ? view.chat.count : 0),
    reset() {
      view.output = null;
      view.kind = null;
      stream.reset();
      $("meta").textContent = "";
      $("reason").hidden = true;
      renderFacts(null);
      showTools();
      view.asking = false;
      showKeys();
      renderDialog(null);
    },
    render({ pane, agent, detail, conversation, meta = detail.status, facts = true, isPermissionCard = false }) {
      const isChat = conversation?.source === "transcript";
      $("meta").textContent = meta;
      $("reason").hidden = !detail.waiting_reason || Boolean(detail.dialog);
      $("reason").textContent = detail.waiting_reason ?? "";
      $("note").hidden = !wantsChat(agent) || isChat;
      if (isChat) renderChat(pane, conversation, detail);
      else renderOutput(detail.output);
      renderDialog(detail.dialog, isPermissionCard);
      renderFacts(facts ? agent : null);
      view.asking = shouldShowYesNo(detail, isChat ? view.chat.lastKind : null);
      view.chat.list?.classList.toggle("unread-question", view.asking && !detail.dialog);
      showKeys();
    },
  };
};
