import { line } from "./format.js";
import { renderMarkdown } from "./markdown.js";

const NEAR_BOTTOM_PX = 24;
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

export const createAgentDetail = (onRawChange) => {
  const stream = createScroller($("output"), $("new-output"));
  const view = {
    raw: readRaw(),
    kind: null,
    output: null,
    dialog: null,
    chat: { pane: null, count: 0, list: null, tail: null, tailKey: null },
  };

  const wantsChat = (agent) => agent?.agent_kind === "claude" && !view.raw;

  const showRaw = () => {
    $("raw").setAttribute("aria-pressed", String(view.raw));
    $("raw").classList.toggle("on", view.raw);
  };

  const renderDialog = (dialog) => {
    view.dialog = dialog;
    $("dialog").hidden = !dialog || view.kind === "chat";
    $("question").textContent = dialog?.question ?? "";
    $("dialog-detail").textContent = dialog?.detail.join("\n") ?? "";
  };

  const startChat = (pane) => {
    const { chat } = view;
    chat.pane = pane;
    chat.count = 0;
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

  const renderOutput = (output) => {
    if (output === view.output && view.kind === "pane") return;
    view.output = output;
    view.kind = "pane";
    stream.render(outputNodes(output, view.raw));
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
    shownDialog: () => view.dialog,
    wantsChat,
    messagesAfter: (pane) => (view.kind === "chat" && view.chat.pane === pane ? view.chat.count : 0),
    reset() {
      view.output = null;
      view.kind = null;
      stream.reset();
      $("meta").textContent = "";
      $("reason").hidden = true;
      renderDialog(null);
    },
    render({ pane, agent, detail, conversation }) {
      const isChat = conversation?.source === "transcript";
      $("meta").textContent = detail.status;
      $("reason").hidden = !detail.waiting_reason;
      $("reason").textContent = detail.waiting_reason ?? "";
      $("note").hidden = !wantsChat(agent) || isChat;
      if (isChat) renderChat(pane, conversation, detail);
      else renderOutput(detail.output);
      renderDialog(detail.dialog);
    },
  };
};
