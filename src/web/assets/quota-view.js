import { formatElapsed, line, localTime, pct, relativeTime, repoName, SOON } from "./format.js";

const RESET_JITTER_MS = 60_000;

const isSameReset = (a, b) => a === b || Math.abs(Date.parse(a) - Date.parse(b)) < RESET_JITTER_MS;

const isSameWindow = (a, b) =>
  Math.abs(a.used_pct - b.used_pct) < 1 && a.cap_pct === b.cap_pct && isSameReset(a.resets_at, b.resets_at);

const differingWindows = (reading, shown) =>
  reading.windows
    .map((window) => ({ window, match: shown.windows.find(({ name }) => name === window.name) }))
    .filter(({ window, match }) => !match || !isSameWindow(window, match))
    .map(({ window, match }) => ({ ...window, has_own_reset: !match || !isSameReset(window.resets_at, match.resets_at) }));

const mergeReadings = (name, readings) => {
  const [shown, ...rest] = readings
    .filter((reading) => reading.windows.length)
    .sort((a, b) => (a.age_minutes ?? 0) - (b.age_minutes ?? 0) || b.last_decision_ms - a.last_decision_ms);
  if (!shown) return { name, windows: [], age_minutes: null, others: [] };
  const others = rest
    .map((reading) => ({ repo: reading.repo, age_minutes: reading.age_minutes, windows: differingWindows(reading, shown) }))
    .filter((reading) => reading.windows.length);
  return { name, windows: shown.windows, age_minutes: shown.age_minutes, others };
};

const lastDecisionMs = ({ decisions }) => Math.max(0, ...decisions.map(({ time }) => Date.parse(time) || 0));

const foremanReadings = (foreman) => {
  const source = { repo: repoName(foreman.repo), last_decision_ms: lastDecisionMs(foreman) };
  return (foreman.quota?.harnesses ?? []).map((harness) => ({ ...harness, ...source }));
};

export const aggregateQuota = (foremen) => {
  const readings = foremen.flatMap(foremanReadings);
  const names = [...new Set(readings.map(({ name }) => name))];
  return names.map((name) => mergeReadings(name, readings.filter((reading) => reading.name === name)));
};

const resetText = (iso) => `${Date.parse(iso) < Date.now() ? "reset" : "resets"} ${relativeTime(iso)}`;

const usedText = ({ used_pct, cap_pct }) => `${pct(used_pct)} used${cap_pct === null ? "" : ` · cap ${pct(cap_pct)}`}`;

const ageText = (minutes) => `${formatElapsed(minutes * 60)} old`;

const quotaWindow = (window) => {
  const row = line("div", `quota-window${window.over_cap ? " over" : ""}`, "");
  const reset = window.resets_at ? `${resetText(window.resets_at)} · ${localTime(window.resets_at, SOON)}` : "—";
  const bar = line("div", "quota-bar", "");
  bar.style.setProperty("--used", `${Math.min(window.used_pct, 100)}%`);
  if (window.cap_pct !== null) bar.style.setProperty("--cap", `${Math.min(window.cap_pct, 100)}%`);
  row.append(line("span", "", `${window.name} ${usedText(window)}`), line("span", "muted", reset), bar);
  return row;
};

const otherReading = ({ repo, age_minutes, windows }) => {
  const readings = windows.map((window) => {
    const reset = window.has_own_reset ? `, ${window.resets_at ? resetText(window.resets_at) : "reset unknown"}` : "";
    return `${window.name} ${usedText(window)}${reset}`;
  });
  const age = age_minutes === null ? [] : [ageText(age_minutes)];
  return line("p", "muted", `${repo}: ${[...readings, ...age].join(" · ")}`);
};

const disagreement = (harness, container) => {
  const details = document.createElement("details");
  details.dataset.harness = harness.name;
  details.open = [...container.querySelectorAll("details[open]")].some(({ dataset }) => dataset.harness === harness.name);
  details.append(line("summary", "muted", "Differs by foreman bot"), ...harness.others.map(otherReading));
  return details;
};

const quotaHarness = (harness, container) => {
  const box = line("section", "quota-harness", "");
  const head = line("div", "quota-head", "");
  head.append(line("strong", "", harness.name));
  if (!harness.windows.length) head.append(line("span", "muted", "no reading"));
  if (harness.age_minutes !== null) head.append(line("span", "muted", ageText(harness.age_minutes)));
  box.append(head, ...harness.windows.map(quotaWindow));
  if (harness.others.length) box.append(disagreement(harness, container));
  return box;
};

const blockedForemen = (foremen) => foremen.filter((foreman) => foreman.quota?.all_over_cap);

export const quotaWarning = (foremen, nowMs = Date.now()) => {
  const blocked = blockedForemen(foremen);
  if (!blocked.length) return null;
  const resets = blocked.map(({ quota }) => quota.all_over_cap_until).filter((until) => Date.parse(until) > nowMs);
  const who = blocked.length === foremen.length ? "new work" : blocked.map(({ repo }) => repoName(repo)).join(", ");
  return {
    text: `Quota blocks ${who}`,
    until: resets.sort((a, b) => Date.parse(a) - Date.parse(b))[0] ?? null,
  };
};

export const quotaBadge = (foremen) => (blockedForemen(foremen).length ? "!" : "");

export const quotaBanner = (foremen, onOpen) => {
  const warning = quotaWarning(foremen);
  if (!warning) return null;
  const banner = line("button", "quota-banner", "");
  banner.type = "button";
  banner.append(line("span", "", warning.text));
  if (warning.until) banner.append(line("span", "muted", resetText(warning.until)));
  banner.addEventListener("click", onOpen);
  return banner;
};

const capNote = (windows) => {
  const unknown = windows.filter(({ cap_pct }) => cap_pct === null).length;
  if (!unknown) return null;
  return line("p", "muted", unknown === windows.length ? "Caps unknown." : "Some caps unknown.");
};

export const renderQuotaTab = (container, { foremen, error }) => {
  const harnesses = aggregateQuota(foremen);
  const warning = quotaWarning(foremen);
  const empty = error ? null : line("p", "muted", "No quota readings.");
  const nodes = [
    error && line("p", "error", harnesses.length ? "Couldn't refresh quota." : "Couldn't load quota."),
    warning && line("p", "quota-blocked", warning.text),
    ...(harnesses.length ? harnesses.map((harness) => quotaHarness(harness, container)) : [empty]),
    capNote(harnesses.flatMap(({ windows }) => windows)),
  ];
  container.replaceChildren(...nodes.filter(Boolean));
};
