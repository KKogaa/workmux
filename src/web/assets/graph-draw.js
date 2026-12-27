import { line } from "./format.js";
import { curveOf, lifelineSpan } from "./graph-layout.js";
import { ageOf, isEnded, isFailing, prText, shortName, stateOf, stateText, toneOf } from "./graph-model.js";

const SVG = "http://www.w3.org/2000/svg";
const SOLID = { fill: "currentColor" };
const OUTLINE = { fill: "none", stroke: "currentColor", "stroke-width": 2 };
const DASHED = ["circle", { cx: 8, cy: 8, r: 5, ...OUTLINE, "stroke-dasharray": "2.6 2.63" }];
const TICK = { ...OUTLINE, "stroke-width": 2.4, "stroke-linecap": "round", "stroke-linejoin": "round" };
const SHAPES = {
  working: ["circle", { cx: 8, cy: 8, r: 5.5, ...SOLID }],
  waiting: ["path", { d: "M8 1.5 14.5 8 8 14.5 1.5 8Z", ...SOLID }],
  check: ["path", { d: "M8 2 15 14H1Z", ...SOLID }],
  done: ["path", { d: "m2.5 8.5 3.7 3.7 7.3-8", ...TICK }],
  idle: DASHED,
  stale: DASHED,
  ended: ["circle", { cx: 8, cy: 8, r: 4.8, ...OUTLINE }],
};
const STACK_LINE = "#4a5168";

export const svg = (tag, attributes = {}) => {
  const element = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  return element;
};

export const icon = (run) => {
  const element = svg("svg", { viewBox: "0 0 16 16", "aria-hidden": "true", class: `tone-${toneOf(run)}` });
  element.append(svg(...(SHAPES[stateOf(run)] ?? DASHED)));
  return element;
};

const row = (className, ...children) => {
  const element = document.createElement("span");
  element.className = className;
  element.append(...children);
  return element;
};

const lifeline = (run, team, now) => {
  const span = lifelineSpan(run, team, now);
  if (!span) return null;
  const mark = document.createElement("i");
  mark.className = `tone-${toneOf(run)}`;
  mark.style.left = `${span.left}%`;
  mark.style.width = `${span.width}%`;
  return row("bar", mark);
};

const besideState = (run) => {
  if (run.pr) return line("span", isFailing(run.pr) ? "bad" : "", prText(run.pr));
  return run.role && line("span", "", run.role);
};

const agentParts = ({ run, team }, now) => {
  const age = ageOf(run, now);
  const hasOrder = team.orchestrator && run.spawn_number !== null;
  return [
    icon(run),
    line("span", "name", run.name),
    hasOrder && line("span", "order", run.spawn_number),
    isEnded(run)
      ? age && line("span", "ran", `ran ${age}`)
      : row("sub", ...[line("b", `tone-${toneOf(run)}`, stateText(run, now)), besideState(run)].filter(Boolean)),
    lifeline(run, team, now),
  ];
};

const orchestratorParts = ({ run, team }, now) => [
  line("span", "name", shortName(run)),
  row("sub", icon(run), line("span", "", [run.project, isEnded(run) ? "ended" : stateText(run, now)].filter(Boolean).join(" · "))),
  row("dots", ...team.agents.map(icon)),
];

const stackParts = ({ count, isOpen }) =>
  isOpen ? [`Hide ${count} ended`] : [line("b", "", count), " ended"];

const PARTS = {
  agent: agentParts,
  orchestrator: orchestratorParts,
  stack: stackParts,
  heading: ({ text }) => [line("span", "name", text)],
};

const stateClass = ({ run, isOpen, kind }) => {
  if (kind === "stack") return isOpen ? "" : "shut";
  if (!run) return "";
  if (run.stale) return "stale";
  return isEnded(run) ? "ended" : ["waiting", "check"].includes(run.status) ? "needs" : "";
};

export const createCard = ({ id, kind }) => {
  const element = document.createElement(kind === "heading" ? "div" : "button");
  if (kind !== "heading") element.type = "button";
  element.dataset.card = id;
  return element;
};

const hueOf = (hues, project) => (hues.has(project) ? `var(--project-${hues.get(project)})` : "var(--muted)");

export const drawCard = (element, card, { now, hues }) => {
  const { run, kind } = card;
  element.className = `node ${kind} ${stateClass(card)}`.trim();
  element.style.width = `${card.w}px`;
  element.style.height = `${card.h}px`;
  element.replaceChildren(...PARTS[kind](card, now).filter(Boolean));
  if (kind === "stack") element.setAttribute("aria-expanded", String(card.isOpen));
  if (!run) return;
  element.setAttribute("aria-label", `${kind === "agent" ? run.name : shortName(run)}, ${stateText(run, now)}`);
  element.style.setProperty("--p", hueOf(hues, run.project));
};

let linkCount = 0;

export const createLink = () => {
  linkCount += 1;
  const id = `graph-link-${linkCount}`;
  const [start, end] = [svg("stop", { offset: 0, "stop-opacity": 0.75 }), svg("stop", { offset: 1 })];
  const gradient = svg("linearGradient", { id, gradientUnits: "userSpaceOnUse" });
  const edge = svg("path", { class: "edge", stroke: `url(#${id})` });
  const bead = svg("path", { class: "bead" });
  const element = svg("g");
  gradient.append(start, end);
  element.append(gradient, edge, bead);
  return { element, gradient, start, end, edge, bead };
};

export const colorLink = ({ start, end, edge, bead }, { run, team }, hues) => {
  const isLive = Boolean(run) && !isEnded(run);
  start.style.setProperty("stop-color", hueOf(hues, team.orchestrator.project));
  end.style.setProperty("stop-color", run ? `var(--${toneOf(run)})` : STACK_LINE);
  end.setAttribute("stop-opacity", isLive ? 1 : 0.6);
  edge.style.strokeDasharray = run && isEnded(run) ? "2 6" : "";
  bead.style.display = run && stateOf(run) === "working" ? "" : "none";
};

export const placeLink = ({ gradient, edge, bead }, from, to, isPhone) => {
  const { path, x1, y1, x2, y2 } = curveOf(from, to, isPhone);
  edge.setAttribute("d", path);
  bead.setAttribute("d", path);
  const ends = { x1, x2, y1: isPhone ? y1 : 0, y2: isPhone ? y2 : 0 };
  for (const [name, value] of Object.entries(ends)) gradient.setAttribute(name, value);
};

export const clock = (time) =>
  new Date(time * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });

const whenText = ({ run, team }) => {
  if (run.started_at === null) return "";
  if (run === team.orchestrator) return `${team.agents.length} ${team.agents.length === 1 ? "agent" : "agents"}, started ${clock(run.started_at)}`;
  const order = team.orchestrator && run.spawn_number !== null ? `${run.spawn_number} of ${team.agents.length} · ` : "";
  return `${order}${clock(run.started_at)} to ${run.ended_at === null ? "now" : clock(run.ended_at)}`;
};

export const hoverParts = (card, now) => {
  const { run } = card;
  const when = whenText(card);
  return [
    line("b", "", card.kind === "agent" ? run.name : shortName(run)),
    line("div", `tone-${toneOf(run)}`, stateText(run, now)),
    when && line("div", "muted", when),
    run.pr && line("div", "muted", prText(run.pr)),
  ].filter(Boolean);
};
