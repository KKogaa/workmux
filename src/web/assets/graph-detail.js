import { formatElapsed, line } from "./format.js";
import { clock, icon, svg } from "./graph-draw.js";
import { lifeOf, lifelineSpan } from "./graph-layout.js";
import { isEnded, prText, shortName, stateText, toneOf } from "./graph-model.js";

const LIFE_WIDTH = 312;
const LIFE_LINE_Y = 9;
const LIFE_ACTIVE_WIDTH = 8;
const LIFE_OTHER_WIDTH = 4;
const LIFE_OTHER_COLOR = "#343949";
const LIFE_MIN_PX = 3;
const LIFE_LABEL_Y = 32;
const LIFE_LABEL_COLOR = "#9aa0b4";
const LIFE_LABEL_SIZE = 12;

export const orderText = (run, team) => {
  if (!team?.orchestrator || run === team.orchestrator || run.spawn_number === null) return null;
  return `${run.spawn_number} of ${team.agents.length}`;
};

const stampText = (time, now) => {
  if (time === null) return null;
  const elapsed = formatElapsed(Math.max(0, Math.floor(now - time)));
  return `${clock(time)}, ${elapsed} ago`;
};

const agentLabel = (run, isOrchestrator) => {
  const role = isOrchestrator ? "orchestrator" : run.role;
  const text = [role, run.model, run.effort].filter(Boolean).join(" · ");
  return text || null;
};

export const detailFacts = (run, team, now) => {
  const isOrchestrator = Boolean(team?.orchestrator && run === team.orchestrator);
  const rows = [];
  if (run.pr) {
    rows.push({ label: "PR", text: prText(run.pr), pr: run.pr });
  }
  if (!isOrchestrator && run.branch) {
    rows.push({ label: "Branch", text: run.branch });
  }
  const agent = agentLabel(run, isOrchestrator);
  if (agent) rows.push({ label: "Agent", text: agent });
  if (run.project) rows.push({ label: "Project", text: run.project });
  const spawner = team?.agents.find((member) => member.id === run.spawned_by?.id) ?? team?.orchestrator;
  if (!isOrchestrator && spawner) {
    rows.push({ label: "Spawned by", text: shortName(spawner), linkRun: spawner });
  }
  const order = orderText(run, team);
  if (order) rows.push({ label: "Order", text: order });
  const started = stampText(run.started_at, now);
  if (started) rows.push({ label: "Started", text: started });
  const ended = stampText(run.ended_at, now);
  if (ended) rows.push({ label: "Ended", text: ended });
  return rows;
};

const lifelineElement = (run, team, now) => {
  const span = lifelineSpan(run, team, now);
  if (!span) return null;
  const { from, to } = lifeOf(team, now);
  const box = document.createElement("div");
  box.className = "life";
  const graphic = svg("svg", {
    viewBox: `-4 0 ${LIFE_WIDTH + 8} 34`,
    role: "img",
    "aria-label": `Position in the life of ${shortName(team.orchestrator)}`,
  });
  let selectedLine = null;
  for (const sibling of team.agents) {
    const part = lifelineSpan(sibling, team, now);
    if (!part) continue;
    const isCurrent = sibling === run;
    const x1 = (part.left / 100) * LIFE_WIDTH;
    const x2 = Math.max(x1 + LIFE_MIN_PX, ((part.left + part.width) / 100) * LIFE_WIDTH);
    const segment = svg("line", {
      x1,
      x2,
      y1: LIFE_LINE_Y,
      y2: LIFE_LINE_Y,
      stroke: isCurrent ? `var(--${toneOf(sibling)})` : LIFE_OTHER_COLOR,
      "stroke-width": isCurrent ? LIFE_ACTIVE_WIDTH : LIFE_OTHER_WIDTH,
      "stroke-linecap": "round",
    });
    if (isCurrent) selectedLine = segment;
    else graphic.append(segment);
  }
  if (selectedLine) graphic.append(selectedLine);
  const left = svg("text", { x: 0, y: LIFE_LABEL_Y, fill: LIFE_LABEL_COLOR, "font-size": LIFE_LABEL_SIZE });
  left.textContent = clock(from);
  const right = svg("text", {
    x: LIFE_WIDTH,
    y: LIFE_LABEL_Y,
    fill: LIFE_LABEL_COLOR,
    "font-size": LIFE_LABEL_SIZE,
    "text-anchor": "end",
  });
  right.textContent = isEnded(team.orchestrator) ? clock(to) : "now";
  graphic.append(left, right);
  box.append(graphic);
  return box;
};

const prValue = (pr) => {
  const wrapper = document.createElement("span");
  const summary = prText(pr);
  const prefix = `#${pr.number}`;
  if (!pr.url) {
    wrapper.textContent = summary;
    return wrapper;
  }
  const link = line("a", "", prefix);
  link.href = pr.url;
  link.target = "_blank";
  link.rel = "noreferrer";
  wrapper.append(link, summary.slice(prefix.length));
  return wrapper;
};

const factElements = (run, team, now, selectRun) => {
  const items = [];
  for (const row of detailFacts(run, team, now)) {
    const dt = line("dt", "", row.label);
    const dd = document.createElement("dd");
    if (row.pr) dd.append(prValue(row.pr));
    else if (row.linkRun) {
      const link = line("a", "", row.text);
      link.href = `#`;
      link.addEventListener("click", (event) => {
        event.preventDefault();
        selectRun(row.linkRun.id);
      });
      dd.append(link);
    } else dd.textContent = row.text;
    items.push(dt, dd);
  }
  return items;
};

const ageLabel = (run, now) => {
  if (isEnded(run)) {
    if (run.started_at === null || run.ended_at === null) return "";
    return `ran ${formatElapsed(Math.max(0, Math.floor(run.ended_at - run.started_at)))}`;
  }
  if (run.status_since === null) return "";
  return formatElapsed(Math.max(0, Math.floor(now - run.status_since)));
};

export const createGraphDetail = ({ root, openAgent, selectRun, close, act }) => {
  let currentId = null;
  let shownDialogId = null;
  let currentRun = null;
  let currentDialog = null;
  let isBusy = false;
  let isGone = false;

  const top = document.createElement("div");
  top.className = "top";
  const title = document.createElement("h2");
  const closeButton = line("button", "x", "×");
  closeButton.type = "button";
  closeButton.setAttribute("aria-label", "Close details");
  closeButton.addEventListener("click", close);
  top.append(title, closeButton);

  const stateRow = document.createElement("p");
  stateRow.className = "state";
  const task = document.createElement("p");
  task.className = "task";

  const askBox = document.createElement("div");
  askBox.className = "ask";
  const askQuestion = document.createElement("strong");
  const askDetail = document.createElement("code");
  const askOptions = document.createElement("div");
  const answerError = line("p", "error", "");
  answerError.setAttribute("role", "alert");
  askBox.append(askQuestion, askDetail, askOptions);

  const openButton = line("button", "go main", "Open agent");
  openButton.type = "button";
  openButton.addEventListener("click", () => {
    if (currentRun?.pane_id) openAgent(currentRun);
  });

  const promptForm = document.createElement("form");
  const promptInput = document.createElement("input");
  promptInput.type = "text";
  promptInput.placeholder = "Send a prompt";
  promptInput.setAttribute("aria-label", "Prompt");
  const sendButton = line("button", "", "Send");
  sendButton.type = "submit";
  promptForm.append(promptInput, sendButton);

  const promptError = line("p", "error", "");
  promptError.setAttribute("role", "alert");

  const facts = document.createElement("dl");
  const teamHeading = line("h3", "", "Agents in spawn order");
  const teamList = document.createElement("ul");
  teamList.className = "team";
  const lifeHost = document.createElement("div");

  root.replaceChildren(
    top,
    stateRow,
    task,
    askBox,
    answerError,
    openButton,
    promptForm,
    promptError,
    facts,
    teamHeading,
    teamList,
    lifeHost,
  );

  const clearErrors = () => {
    answerError.textContent = "";
    answerError.hidden = true;
    promptError.textContent = "";
    promptError.hidden = true;
  };

  const showError = (target, message) => {
    target.textContent = message;
    target.hidden = !message;
  };

  const setDisabled = (isDisabled, noKeys = false) => {
    for (const button of askOptions.children) button.disabled = isDisabled || noKeys;
    promptInput.disabled = isDisabled;
    sendButton.disabled = isDisabled;
  };

  const handleAction = async (action, payload, errorTarget) => {
    if (!currentRun?.pane_id || isBusy) return false;
    const runId = currentRun.id;
    isBusy = true;
    setDisabled(true);
    showError(errorTarget, "");
    try {
      await act(currentRun, action, payload);
      return true;
    } catch (error) {
      if (currentId === runId) {
        if (error?.status === 404) {
          isGone = true;
          hideActions();
        }
        showError(errorTarget, error?.message ?? String(error));
      }
      return false;
    } finally {
      isBusy = false;
      setDisabled(Boolean(lastOffline) || isBusy, currentRun?.can_send_keys === false);
    }
  };

  let lastOffline = false;

  const hideActions = () => {
    askBox.hidden = true;
    openButton.hidden = true;
    promptForm.hidden = true;
  };

  const renderAsk = (dialog, canSendKeys) => {
    if (!dialog) {
      askBox.hidden = true;
      shownDialogId = null;
      currentDialog = null;
      return;
    }
    askBox.hidden = false;
    currentDialog = dialog;
    if (dialog.id === shownDialogId) {
      for (const button of askOptions.children) button.disabled = lastOffline || isBusy || !canSendKeys;
      return;
    }
    shownDialogId = dialog.id;
    askQuestion.textContent = dialog.question;
    const detailText = (dialog.detail ?? []).join("\n");
    askDetail.textContent = detailText;
    askDetail.hidden = !detailText;
    const buttons = (dialog.options ?? []).map((option, index) => {
      const button = document.createElement("button");
      button.type = "button";
      button.dataset.choice = option.key;
      button.disabled = lastOffline || isBusy || !canSendKeys;
      const number = line("b", "", option.key ?? String(index + 1));
      button.append(number, option.label);
      button.addEventListener("click", () => {
        if (!currentDialog) return;
        handleAction("key", { key: option.key, dialog: currentDialog.id }, answerError);
      });
      return button;
    });
    askOptions.replaceChildren(...buttons);
    showError(answerError, "");
  };

  promptForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    const text = promptInput.value;
    if (!text.trim() || !currentRun) return;
    const runId = currentRun.id;
    const sent = await handleAction("send", { text }, promptError);
    if (sent && currentId === runId && promptInput.value === text) promptInput.value = "";
  });

  const renderTeamList = (team, now) => {
    const rows = team.agents.map((member, index) => {
      const li = document.createElement("li");
      const button = document.createElement("button");
      button.type = "button";
      button.addEventListener("click", () => selectRun(member.id));
      const number = member.spawn_number ?? index + 1;
      button.append(
        line("i", "", String(number)),
        icon(member),
        line("span", "", member.name),
        line("em", "", ageLabel(member, now)),
      );
      li.append(button);
      return li;
    });
    teamList.replaceChildren(...rows);
  };

  const render = (run, team, { output = null, isOffline = false, now = Date.now() / 1000 } = {}) => {
    if (!run) {
      root.hidden = true;
      currentId = null;
      currentRun = null;
      shownDialogId = null;
      currentDialog = null;
      isGone = false;
      clearErrors();
      return;
    }

    const isNew = run.id !== currentId;
    if (isNew) {
      currentId = run.id;
      shownDialogId = null;
      currentDialog = null;
      isGone = false;
      promptInput.value = "";
      clearErrors();
      root.scrollTop = 0;
    }
    currentRun = run;
    lastOffline = Boolean(isOffline);
    root.hidden = false;

    const isOrchestrator = Boolean(team?.orchestrator && run === team.orchestrator);
    title.textContent = isOrchestrator ? shortName(run) : run.name;
    stateRow.className = `state tone-${toneOf(run)}`;
    stateRow.replaceChildren(
      icon(run),
      line("span", "", isOrchestrator && isEnded(run) ? "ended" : stateText(run, now)),
    );
    task.textContent = run.task ?? "";
    task.hidden = !run.task;

    const live = !isEnded(run) && Boolean(run.pane_id) && !isGone;
    const dialog = live ? output?.dialog ?? null : null;
    if (!live) {
      hideActions();
      shownDialogId = null;
      currentDialog = null;
    } else {
      renderAsk(dialog, run.can_send_keys !== false);
      openButton.hidden = false;
      openButton.textContent = isOrchestrator ? "Open orchestrator" : "Open agent";
      promptForm.hidden = Boolean(dialog);
      promptInput.disabled = lastOffline || isBusy;
      sendButton.disabled = lastOffline || isBusy;
    }
    answerError.hidden = (!isGone && askBox.hidden) || !answerError.textContent;
    promptError.hidden = (!isGone && promptForm.hidden) || !promptError.textContent;

    facts.replaceChildren(...factElements(run, team, now, selectRun));

    if (isOrchestrator && team.agents.length > 0) {
      teamHeading.hidden = false;
      teamList.hidden = false;
      renderTeamList(team, now);
      lifeHost.hidden = true;
      lifeHost.replaceChildren();
    } else {
      teamHeading.hidden = true;
      teamList.hidden = true;
      teamList.replaceChildren();
      const life = isOrchestrator ? null : lifelineElement(run, team, now);
      lifeHost.hidden = !life;
      lifeHost.replaceChildren(...(life ? [life] : []));
    }
  };

  return {
    render,
    focus: () => closeButton.focus({ preventScroll: true }),
    clearErrors,
    resetDraft: () => {
      promptInput.value = "";
    },
  };
};
