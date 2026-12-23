import { line, statusLabel } from "./format.js";

const identity = (agent) =>
  [agent.role, agent.item, agent.runtime].filter(Boolean).join(" · ") || "no role";

const card = (ctx) => (agent) => {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `card ${agent.status}${agent.stale ? " stale" : ""}`;
  button.append(
    line("strong", "", `${agent.project} / ${agent.worktree}`),
    line("span", "muted", identity(agent)),
    line("span", "muted", statusLabel(agent, ctx.listAt)),
    line("span", agent.summary ? "summary" : "summary muted", agent.summary || "no output yet"),
  );
  button.addEventListener("click", () => ctx.openAgent(agent));
  const item = document.createElement("li");
  item.append(button);
  return item;
};

export const renderAgentsTab = (container, ctx) => {
  if (!ctx.agents.length) {
    container.replaceChildren(line("p", "muted", "No active agents."));
    return;
  }
  const list = document.createElement("ul");
  list.append(...ctx.agents.map(card(ctx)));
  container.replaceChildren(list);
};
