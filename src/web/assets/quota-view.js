import { formatElapsed, line, localTime, pct, repoName, SOON } from "./format.js";

const quotaBar = (window) => {
  const row = line("div", `quota-window${window.over_cap ? " over" : ""}`, "");
  const cap = window.cap_pct === null ? "cap unknown" : `cap ${pct(window.cap_pct)}`;
  const reset = window.resets_at ? `resets ${localTime(window.resets_at, SOON)}` : "reset unknown";
  const bar = line("div", "quota-bar", "");
  bar.style.setProperty("--used", `${Math.min(window.used_pct, 100)}%`);
  if (window.cap_pct !== null) bar.style.setProperty("--cap", `${Math.min(window.cap_pct, 100)}%`);
  row.append(line("span", "", `${window.name}: ${pct(window.used_pct)} used · ${cap} · ${reset}`), bar);
  return row;
};

const quotaHarness = (harness) => {
  const box = line("div", "quota-harness", "");
  box.append(line("strong", "", harness.name));
  if (!harness.windows.length) {
    box.append(line("span", "muted", "no quota reading"));
    return box;
  }
  if (harness.skipped) {
    const until = harness.skipped_until ? `resets ${localTime(harness.skipped_until, SOON)}` : "reset unknown";
    box.append(line("span", "quota-skipped", `skipped by router · ${until}`));
  }
  box.append(...harness.windows.map(quotaBar));
  if (harness.age_minutes !== null) box.append(line("span", "muted", `reading is ${formatElapsed(harness.age_minutes * 60)} old`));
  return box;
};

const quotaSection = (foreman) => {
  const quota = foreman.quota;
  const box = line("div", `quota${quota.all_over_cap ? " all-over" : ""}`, "");
  if (quota.all_over_cap) {
    const until = quota.all_over_cap_until ? localTime(quota.all_over_cap_until, SOON) : "later";
    box.append(line("strong", "", `all harnesses over cap until ${until}`));
  }
  box.append(line("strong", "", `Quota ${repoName(foreman.repo)}`), ...quota.harnesses.map(quotaHarness));
  return box;
};

const blockedForeman = (foremen) => foremen.find((foreman) => foreman.quota?.all_over_cap);

export const quotaBadge = (foremen) => (blockedForeman(foremen) ? "!" : "");

export const quotaBanner = (foremen, onOpen) => {
  const blocked = blockedForeman(foremen);
  if (!blocked) return null;
  const until = blocked.quota.all_over_cap_until;
  const banner = line("button", "quota-banner", `Quota blocks new work until ${until ? localTime(until, SOON) : "later"}`);
  banner.type = "button";
  banner.addEventListener("click", onOpen);
  return banner;
};

export const renderQuotaTab = (container, ctx) => {
  const sections = ctx.foremen.filter((foreman) => foreman.quota).map(quotaSection);
  container.replaceChildren(...(sections.length ? sections : [line("p", "muted", "No quota readings.")]));
};
