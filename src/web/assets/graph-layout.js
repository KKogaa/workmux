import { isEnded } from "./graph-model.js";

const ORCHESTRATOR = { w: 190, h: 86 };
const AGENT = { w: 268, h: 70 };
const ENDED = { w: 268, h: 36 };
const STACK = { shut: 104, open: 130, h: 36, slot: 44 };
const HEADING = { w: 190, h: 22 };
const PHONE = { team: 350, agent: 310, indent: 40, underHead: 16 };
const UNDER_HEADING = 6;
const EDGE_GAP = 62;
const ROW_GAP = 11;
const TEAM_GAP = 34;
const COLUMN_GAP = 52;
const TEAM_WIDTH = ORCHESTRATOR.w + EDGE_GAP + AGENT.w;
const HEADINGS = { none: "No orchestrator", unknown: "Spawner unknown" };

const stackId = (team) => `stack:${team.id}`;

const agentRow = (run, { isPhone, origin }) => {
  const size = isEnded(run) ? ENDED : AGENT;
  return { id: run.id, kind: "agent", run, origin, w: isPhone ? PHONE.agent : size.w, h: size.h, slot: size.h };
};

const rowsOf = (team, { isPhone, openStacks, showEnded }) => {
  const ended = team.agents.filter(isEnded);
  const hasStack = showEnded && ended.length > 0;
  const isOpen = hasStack && openStacks.has(team.id);
  const shown = team.agents.filter((run) => !isEnded(run) || isOpen);
  const agents = shown.map((run) =>
    agentRow(run, { isPhone, origin: isEnded(run) ? stackId(team) : team.orchestrator?.id }));
  if (!hasStack) return agents;
  const stack = {
    id: stackId(team),
    kind: "stack",
    origin: team.orchestrator?.id,
    count: ended.length,
    isOpen,
    w: isOpen ? STACK.open : STACK.shut,
    h: STACK.h,
    slot: STACK.slot,
  };
  return [stack, ...agents];
};

const headOf = (team, isPhone) => {
  const { orchestrator: run } = team;
  if (!run) return { id: `heading:${team.id}`, kind: "heading", text: HEADINGS[team.kind], ...HEADING };
  return { id: run.id, kind: "orchestrator", run, ...ORCHESTRATOR, ...(isPhone && { w: PHONE.team }) };
};

const blockOf = (options) => (team) => {
  const rows = rowsOf(team, options);
  const head = headOf(team, options.isPhone);
  const rowsHeight = Math.max(0, rows.reduce((sum, row) => sum + row.slot + ROW_GAP, -ROW_GAP));
  const isStacked = options.isPhone || !team.orchestrator;
  const headGap = options.isPhone ? PHONE.underHead : UNDER_HEADING;
  const height = isStacked ? head.h + headGap + rowsHeight : Math.max(head.h, rowsHeight);
  return { team, head, rows, rowsHeight, height, isStacked, headGap };
};

const isShown = (showEnded) => ({ team, rows }) =>
  rows.length > 0 || (team.orchestrator !== null && (showEnded || !isEnded(team.orchestrator)));

const placeBlock = (block, { x, y, isPhone }) => {
  const { team, head, rows, rowsHeight, height, isStacked, headGap } = block;
  const rowsX = x + (isPhone ? PHONE.indent : ORCHESTRATOR.w + EDGE_GAP);
  const headX = isPhone || team.orchestrator ? x : rowsX;
  let top = isStacked ? y + head.h + headGap : y + (height - rowsHeight) / 2;
  const cards = [{ ...head, team, x: headX, y: isStacked ? y : y + (height - head.h) / 2 }];
  for (const { slot, ...row } of rows) {
    cards.push({ ...row, team, x: rowsX, y: top });
    top += slot + ROW_GAP;
  }
  return cards;
};

const pack = (blocks, count) => {
  const bottoms = Array(count).fill(0);
  const places = blocks.map((block) => {
    const slack = block.team.orchestrator ? 0 : AGENT.h;
    const column = bottoms.findIndex((bottom) => bottom <= Math.min(...bottoms) + slack);
    const place = { x: column * (TEAM_WIDTH + COLUMN_GAP), y: bottoms[column] };
    bottoms[column] += block.height + TEAM_GAP;
    return place;
  });
  return {
    count,
    places,
    w: count * (TEAM_WIDTH + COLUMN_GAP) - COLUMN_GAP,
    h: Math.max(0, Math.max(...bottoms) - TEAM_GAP),
  };
};

const largest = (blocks, { width, height }) => {
  const scaleOf = ({ w, h }) => Math.min(width / w, height / Math.max(1, h));
  return [1, 2, 3, 4]
    .map((count) => pack(blocks, count))
    .reduce((best, packed) => (scaleOf(packed) > scaleOf(best) ? packed : best));
};

const stackUp = (blocks) => {
  const single = pack(blocks, 1);
  return { ...single, w: PHONE.team };
};

export const layoutGraph = (teams, options) => {
  const { isPhone, columns, showEnded } = options;
  const blocks = teams.map(blockOf(options)).filter(isShown(showEnded));
  const packed = isPhone ? stackUp(blocks) : columns ? pack(blocks, columns) : largest(blocks, options);
  const cards = blocks.flatMap((block, index) => placeBlock(block, { ...packed.places[index], isPhone }));
  const links = cards
    .filter((card) => card.team.orchestrator && card.kind !== "orchestrator")
    .map((card) => ({ from: card.team.orchestrator.id, to: card.id }));
  return { cards, links, bounds: { x: 0, y: 0, w: packed.w, h: packed.h }, columns: packed.count };
};

export const boundsOf = (cards) => {
  const x = Math.min(...cards.map((card) => card.x));
  const y = Math.min(...cards.map((card) => card.y));
  return {
    x,
    y,
    w: Math.max(...cards.map((card) => card.x + card.w)) - x,
    h: Math.max(...cards.map((card) => card.y + card.h)) - y,
  };
};

export const curveOf = (from, to, isPhone) => {
  const x2 = to.x - 1;
  const y2 = to.y + to.h / 2;
  if (isPhone) {
    const x1 = from.x + 20;
    const y1 = from.y + from.h;
    return { x1, y1, x2, y2, path: `M${x1} ${y1}V${y2 - 14}C${x1} ${y2 - 2} ${x1 + 4} ${y2} ${x2} ${y2}` };
  }
  const x1 = from.x + from.w;
  const y1 = from.y + from.h / 2;
  const bend = (x2 - x1) * 0.55;
  return { x1, y1, x2, y2, path: `M${x1} ${y1}C${x1 + bend} ${y1} ${x2 - bend} ${y2} ${x2} ${y2}` };
};

export const lifeOf = ({ orchestrator, agents }, now) => {
  const starts = agents.map((run) => run.started_at).filter((time) => time !== null);
  const lastEnd = Math.max(...agents.map((run) => run.ended_at ?? now));
  return {
    from: orchestrator.started_at ?? Math.min(...starts),
    to: isEnded(orchestrator) ? orchestrator.ended_at ?? lastEnd : now,
  };
};

export const lifelineSpan = (run, team, now) => {
  if (!team.orchestrator || run.started_at === null) return null;
  const { from, to } = lifeOf(team, now);
  const life = Math.max(1, to - from);
  const at = (time) => Math.min(100, Math.max(0, (100 * (time - from)) / life));
  const left = Math.min(99, at(run.started_at));
  return { left, width: Math.max(1, at(run.ended_at ?? now) - left) };
};
