import { formatElapsed, line } from "./format.js";

const GROUPS = [
  { name: "Needs you", status: "waiting", holds: (agent) => ["waiting", "check"].includes(agent.status) },
  { name: "Working", status: "working", holds: (agent) => agent.status === "working" },
  { name: "Done", status: "done", holds: () => true },
];
const STALE = { name: "Stale", status: null };
const CROWDED = 8;

const groupOf = (agent) => (agent.stale ? STALE : GROUPS.find((group) => group.holds(agent)));

export const groupAgents = (agents) => {
  const active = agents.filter((agent) => !agent.stale).length;
  return [...GROUPS, STALE]
    .map(({ name, status }) => ({
      name,
      status,
      collapsed: name === "Stale" || (name === "Done" && active > CROWDED),
      agents: agents.filter((agent) => groupOf(agent).name === name),
    }))
    .filter((group) => group.agents.length);
};

const isSamePlace = (agent) => (other) =>
  other.pane_id !== agent.pane_id && other.project === agent.project && other.worktree === agent.worktree;

export const cardText = (agent, { agents, group, listAt, now = Date.now() }) => {
  const age = agent.elapsed_secs === null
    ? null
    : formatElapsed(agent.elapsed_secs + Math.floor((now - listAt) / 1000));
  const remote = agent.remote_name && `@${agent.remote_name}`;
  const isShared = agents.some(isSamePlace(agent));
  return {
    project: agent.project,
    worktree: agent.worktree,
    state: [agent.codemaxxing && "⚡", agent.status !== group.status && agent.status, age].filter(Boolean).join(" "),
    summary: agent.summary,
    apart: isShared ? [agent.role ?? agent.runtime, remote].filter(Boolean).join(" · ") : "",
  };
};

const card = (group, ctx) => (agent) => {
  const text = cardText(agent, { agents: ctx.agents, group, listAt: ctx.listAt });
  const name = line("strong", "agent-name", "");
  name.append(line("span", "", text.project), line("span", "", `/ ${text.worktree}`));
  const head = line("span", "agent-head", "");
  head.append(name, line("span", "muted", text.state));
  const button = line("button", `card agent ${agent.status}${agent.stale ? " stale" : ""}`, "");
  button.type = "button";
  button.append(head);
  if (text.apart) button.append(line("span", "muted apart", text.apart));
  if (text.summary) button.append(line("span", "summary", text.summary));
  button.addEventListener("click", () => ctx.openAgent(agent));
  const item = document.createElement("li");
  item.append(button);
  return item;
};

const section = (container, ctx) => (group) => {
  const list = document.createElement("ul");
  list.append(...group.agents.map(card(group, ctx)));
  if (!group.collapsed) {
    const open = line("section", "agent-group", "");
    open.append(line("h2", "muted", group.name), list);
    return open;
  }
  const folded = line("details", "agent-group", "");
  folded.dataset.group = group.name;
  folded.open = Boolean(container.querySelector(`details[data-group="${group.name}"]`)?.open);
  folded.append(line("summary", "muted", `${group.name} (${group.agents.length})`), list);
  return folded;
};

export const renderAgentsTab = (container, ctx) => {
  if (!ctx.agents.length) {
    container.replaceChildren(line("p", "muted", "No active agents."));
    return;
  }
  container.replaceChildren(...groupAgents(ctx.agents).map(section(container, ctx)));
};
