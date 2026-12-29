export const line = (tag, className, text) => {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
};

export const formatElapsed = (secs) => {
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m`;
  return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
};

const AGE_UNITS = [["d", 86400], ["h", 3600], ["m", 60]];

export const relativeTime = (iso, nowMs = Date.now()) => {
  const secs = Math.round((Date.parse(iso) - nowMs) / 1000);
  if (Number.isNaN(secs)) return iso;
  const unit = AGE_UNITS.find(([, size]) => Math.abs(secs) >= size);
  if (!unit) return "now";
  const age = `${Math.floor(Math.abs(secs) / unit[1])}${unit[0]}`;
  return secs > 0 ? `in ${age}` : `${age} ago`;
};

export const localTime = (iso, options) => {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString([], options);
};

export const SOON = { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false };
export const STAMP = { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false };

export const pct = (n) => `${Math.round(n)}%`;

export const repoName = (path) => path.split("/").pop();

export const statusLabel = (agent, listAt) => {
  const since = agent.elapsed_secs === null
    ? null
    : formatElapsed(agent.elapsed_secs + Math.floor((Date.now() - listAt) / 1000));
  return [
    agent.stale ? "stale" : agent.status,
    since,
    agent.runtime ? null : agent.agent_kind,
    agent.remote_name && `@${agent.remote_name}`,
    agent.codemaxxing && "⚡",
  ].filter(Boolean).join(" · ");
};

export const needsYou = ({ status, stale }) => !stale && ["waiting", "check"].includes(status);

export const TABS = ["agents", "graph", "bots", "quota", "chat"];

const TAB_ALIASES = { foremen: "bots" };

export const tabFromHash = (hash = location.hash) => {
  const raw = hash.match(/^#tab=(.*)$/)?.[1];
  const tab = TAB_ALIASES[raw] ?? raw;
  return TABS.includes(tab) ? tab : null;
};

export const paneFromHash = (hash = location.hash) => {
  const match = hash.match(/^#agent=(.*)$/);
  return match ? decodeURIComponent(match[1]) : null;
};

export const botFromHash = (hash = location.hash) => {
  const match = hash.match(/^#bot=(.*)$/);
  return match ? decodeURIComponent(match[1]) : null;
};
