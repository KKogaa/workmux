import { line } from "./format.js";
import { createCamera, fitTo, fitWidth, reveal } from "./graph-camera.js";
import { createGraphDetail } from "./graph-detail.js";
import { colorLink, createCard, createLink, drawCard, hoverParts, placeLink } from "./graph-draw.js";
import { boundsOf, layoutGraph } from "./graph-layout.js";
import { clockOffset, findRun, isEnded, matches, nextWaiting, projectHues, runsOf, waitingRuns, withProject } from "./graph-model.js";

const AGE_REFRESH = 5000;
const SLIDE = 320;
const FAR = 0.58;
const DOTS = 24;
const RESIZED = 40;
const ZOOM_STEP = 1.4;
const TEAM_FIT = { padding: 28, closest: 1.25 };
const NO_HISTORY = "Cannot read the run history. Showing running agents only.";

const asks = (query) => window.matchMedia(query).matches;
const isPhone = () => asks("(max-width: 700px)");
const isReduced = () => asks("(prefers-reduced-motion: reduce)");

const runsBehind = ({ kind, run, team }) => {
  if (kind === "agent") return [run];
  if (kind === "stack") return team.agents.filter(isEnded);
  return [team.orchestrator, ...team.agents].filter(Boolean);
};

const needText = (count) => (count === 1 && !isPhone() ? "1 needs you" : `${count} need you`);

const linkOpacity = ({ misses, isOtherTeam, isSibling }) => {
  if (misses) return 0.1;
  if (isOtherTeam) return 0.25;
  return isSibling ? 0.5 : 1;
};

const DEFAULT_TIMEOUT_MS = 5000;
const DEFAULT_REFRESH_MS = 300;
const DETAIL_WIDTH = 348;
const PHONE_TOP_SHARE = 0.44;

export const createGraphView = ({
  root,
  openStart,
  openAgent = () => {},
  act = () => Promise.resolve(),
  fetchOutput = () => Promise.resolve(null),
}) => {
  const part = (name) => root.querySelector(`#graph-${name}`);
  const [stage, world, wires, cards, hover, find, detailRoot] =
    ["stage", "world", "wires", "cards", "hover", "find", "detail"].map(part);
  const items = new Map();
  const links = new Map();
  const openStacks = new Set();
  const state = {
    teams: null,
    historyError: null,
    offset: 0,
    lostAt: null,
    reason: "",
    query: "",
    showEnded: true,
    selected: null,
    output: null,
    outputPane: null,
    layout: null,
    fitted: null,
    isBehind: false,
  };
  let slideFrame = 0;
  let outputTimer = 0;
  let isSorting = false;
  let outputGeneration = 0;

  const now = () => state.lostAt ?? Date.now() / 1000 + state.offset;

  const camera = createCamera({
    stage,
    isReduced,
    onMove: ({ x, y, k }) => {
      const gap = DOTS * (k < 0.5 ? 2 * k : k);
      world.style.transform = `translate(${x}px, ${y}px) scale(${k})`;
      world.classList.toggle("far", k < FAR);
      stage.style.backgroundPosition = `${x}px ${y}px`;
      stage.style.backgroundSize = `${gap}px ${gap}px`;
    },
  });

  const area = () => {
    const y = part("top").offsetHeight + 4;
    const isOpen = Boolean(state.selected);
    if (isPhone()) {
      const h = (isOpen ? stage.clientHeight * PHONE_TOP_SHARE : stage.clientHeight) - y;
      return { x: 0, y, w: stage.clientWidth, h: Math.max(0, h) };
    }
    return { x: 0, y, w: stage.clientWidth - (isOpen ? DETAIL_WIDTH : 0), h: stage.clientHeight - y };
  };

  const fit = (duration) => {
    if (!state.layout) return;
    const { bounds } = state.layout;
    camera.fly(isPhone() ? fitWidth(bounds, area()) : fitTo(bounds, area()), duration);
  };

  const zoom = (factor) => {
    const { x, y, w, h } = area();
    camera.zoomBy(factor, { x: x + w / 2, y: y + h / 2 });
  };

  const selectedRun = () => (state.selected && state.teams ? findRun(state.teams, state.selected) : null);
  const teamOf = (run) => state.teams?.find((team) => runsOf([team]).includes(run)) ?? null;

  const drawDetail = () => {
    const run = selectedRun();
    const team = run && teamOf(run);
    root.classList.toggle("open", Boolean(run));
    const output = run && run.pane_id === state.outputPane ? state.output : null;
    detail.render(run, team, { output, isOffline: Boolean(state.reason), now: now() });
  };

  const refreshOutput = async () => {
    const run = selectedRun();
    if (!run || isEnded(run) || !run.pane_id || state.reason) return;
    const generation = ++outputGeneration;
    const pane = run.pane_id;
    try {
      const reply = await fetchOutput(pane);
      if (generation !== outputGeneration || selectedRun()?.pane_id !== pane) return;
      if (reply) {
        state.output = reply;
        state.outputPane = pane;
        drawDetail();
      }
    } catch (error) {
      if (generation !== outputGeneration || selectedRun()?.pane_id !== pane) return;
      if (error?.status === 404) {
        state.output = null;
        state.outputPane = null;
        drawDetail();
      }
    }
  };

  const scheduleOutputRefresh = (delayMs) => {
    clearTimeout(outputTimer);
    outputTimer = setTimeout(refreshOutput, delayMs);
  };

  const detail = createGraphDetail({
    root: detailRoot,
    openAgent,
    selectRun: (id) => select(id),
    close: () => clearSelection({ restoreFocus: true }),
    act: async (run, action, payload) => {
      const timeoutMs = (state.outputPane === run.pane_id && state.output?.input?.timeout_ms) || DEFAULT_TIMEOUT_MS;
      const refreshMs = (state.outputPane === run.pane_id && state.output?.input?.refresh_after_ms) || DEFAULT_REFRESH_MS;
      try {
        await act(run.pane_id, action, payload, timeoutMs);
      } catch (error) {
        if (error?.status === 409) scheduleOutputRefresh(refreshMs);
        throw error;
      }
      scheduleOutputRefresh(refreshMs);
    },
  });

  const mark = () => {
    const run = selectedRun();
    const team = run && teamOf(run);
    let hits = 0;
    for (const { card, element } of items.values()) {
      const misses = !runsBehind(card).some((behind) => matches(behind, state.query));
      const isOtherTeam = Boolean(team) && card.team !== team;
      const isSelected = Boolean(run) && card.run === run;
      const isSibling = Boolean(run) && run !== team.orchestrator && !isSelected;
      hits += misses ? 0 : 1;
      element.classList.toggle("dim", misses);
      element.classList.toggle("soft", !misses && isOtherTeam);
      element.classList.toggle("selected", isSelected);
      element[isSelected ? "setAttribute" : "removeAttribute"]("aria-current", "true");
      const link = links.get(card.id);
      if (link) link.element.style.opacity = linkOpacity({ misses, isOtherTeam, isSibling });
      if (link) link.edge.style.strokeWidth = isSelected ? 3 : "";
    }
    part("no-match").hidden = hits > 0 || !state.query.trim();
  };

  const draw = () => {
    const context = { now: now(), hues: projectHues(runsOf(state.teams).map((run) => run.project)) };
    for (const { card, element } of items.values()) drawCard(element, card, context);
    for (const [id, link] of links) colorLink(link, items.get(id).card, context.hues);
    mark();
    drawDetail();
  };

  const placeItems = (left) => {
    for (const item of items.values()) {
      item.x = item.card.x + (item.fromX - item.card.x) * left;
      item.y = item.card.y + (item.fromY - item.card.y) * left;
      item.element.style.transform = `translate(${item.x}px, ${item.y}px)`;
    }
    const placed = (id) => ({ ...items.get(id).card, x: items.get(id).x, y: items.get(id).y });
    for (const { from, to } of state.layout.links) placeLink(links.get(to), placed(from), placed(to), isPhone());
  };

  const slide = () => {
    cancelAnimationFrame(slideFrame);
    const startedAt = performance.now();
    const step = (time) => {
      const progress = Math.min(1, Math.max(0, (time - startedAt) / SLIDE));
      placeItems((1 - progress) ** 3);
      if (progress < 1) slideFrame = requestAnimationFrame(step);
    };
    const hasMoved = [...items.values()].some(({ card, fromX, fromY }) => card.x !== fromX || card.y !== fromY);
    if (hasMoved && !isReduced()) step(startedAt);
    else placeItems(0);
  };

  const addItem = (card, isInstant) => {
    const origin = isInstant ? card : items.get(card.origin) ?? card;
    const item = { element: createCard(card), x: origin.x, y: origin.y };
    items.set(card.id, item);
    if (!isInstant && !isReduced()) item.element.animate([{ opacity: 0 }, {}], SLIDE);
    return item;
  };

  const placeCard = (card, isInstant) => {
    const item = items.get(card.id) ?? addItem(card, isInstant);
    const { x, y } = isInstant ? card : item;
    Object.assign(item, { card, fromX: x, fromY: y });
  };

  const dropMissing = (kept, map) => {
    for (const [id, { element }] of map) {
      if (kept.has(id)) continue;
      element.remove();
      map.delete(id);
    }
  };

  const sortElements = () => {
    const focused = document.activeElement;
    isSorting = true;
    state.layout.cards.forEach(({ id }, index) => {
      const { element } = items.get(id);
      if (cards.children[index] !== element) cards.insertBefore(element, cards.children[index] ?? null);
    });
    if (cards.contains(focused) && focused !== document.activeElement) focused.focus({ preventScroll: true });
    isSorting = false;
  };

  const addLink = ({ to }) => {
    if (links.has(to)) return;
    const link = createLink();
    links.set(to, link);
    wires.append(link.element);
  };

  const dropHiddenSelection = () => {};

  const arrange = ({ isInstant = false, columns = state.layout.columns } = {}) => {
    state.layout = layoutGraph(state.teams, {
      width: stage.clientWidth,
      height: stage.clientHeight - 80,
      isPhone: isPhone(),
      columns,
      openStacks,
      showEnded: state.showEnded,
    });
    dropMissing(new Set(state.layout.cards.map(({ id }) => id)), items);
    dropMissing(new Set(state.layout.links.map(({ to }) => to)), links);
    state.layout.cards.forEach((card) => placeCard(card, isInstant));
    state.layout.links.forEach(addLink);
    sortElements();
    draw();
    slide();
    dropHiddenSelection();
  };

  const fitAll = () => {
    if (!state.layout) return;
    arrange({ columns: 0 });
    fit();
  };

  const showNotices = () => {
    const isEmpty = state.teams !== null && runsOf(state.teams).length === 0;
    const count = waitingRuns(state.teams ?? []).length;
    part("loading").hidden = state.teams !== null || Boolean(state.reason);
    part("empty").hidden = !isEmpty;
    part("need").hidden = count === 0;
    part("need").textContent = needText(count);
    part("history").hidden = !state.historyError;
    part("history").replaceChildren(line("span", "", NO_HISTORY), line("span", "muted", state.historyError ?? ""));
  };

  const needsFit = () => {
    const { fitted } = state;
    if (!fitted) return true;
    return fitted.isPhone !== isPhone() || Math.abs(fitted.width - stage.clientWidth) > RESIZED;
  };

  const update = () => {
    showNotices();
    if (!state.teams || !stage.clientWidth) return;
    state.isBehind = false;
    if (!needsFit()) return arrange();
    arrange({ isInstant: true, columns: 0 });
    if (!state.layout.cards.length) return;
    state.fitted = { width: stage.clientWidth, isPhone: isPhone() };
    fit(0);
  };

  const showSelected = () => {
    const item = state.selected && items.get(state.selected.id);
    if (!item) return;
    const { card } = item;
    const view = area();
    const current = camera.position();
    if (isPhone()) return camera.fly({ ...current, y: view.y + view.h / 2 - (card.y + card.h / 2) * current.k });
    const team = state.layout.cards.filter((other) => other.team === card.team);
    camera.fly(reveal(fitTo(boundsOf(team), view, TEAM_FIT), card, view));
  };

  const clearSelection = ({ restoreFocus = false } = {}) => {
    if (!state.selected) return;
    const previousId = state.selected.id;
    state.selected = null;
    state.output = null;
    state.outputPane = null;
    clearTimeout(outputTimer);
    outputGeneration += 1;
    mark();
    drawDetail();
    if (restoreFocus) items.get(previousId)?.element.focus({ preventScroll: true });
    if (!isPhone()) fit();
  };

  const select = (id, { focusPanel = true } = {}) => {
    const run = state.teams ? findRun(state.teams, { id, pane_id: null }) : null;
    if (!run) return clearSelection();
    const isSame = state.selected?.id === run.id;
    state.selected = { id: run.id, pane_id: run.pane_id };
    if (!isSame) {
      state.output = null;
      state.outputPane = null;
      clearTimeout(outputTimer);
      outputGeneration += 1;
    }
    if (!items.has(id) && state.showEnded) {
      openStacks.add(teamOf(run).id);
      arrange();
    }
    mark();
    drawDetail();
    showSelected();
    if (focusPanel && !isSame) detail.focus();
    refreshOutput();
  };

  const toggleStack = ({ team }) => {
    if (!openStacks.delete(team.id)) openStacks.add(team.id);
    arrange();
  };

  const goTo = (run) => {
    if (!run) return;
    select(run.id);
    showSelected();
  };

  const goToWaiting = () => goTo(nextWaiting(waitingRuns(state.teams ?? []), state.selected?.id));

  const step = (by) => {
    const runs = (state.layout?.cards ?? [])
      .filter(({ run }) => run && matches(run, state.query))
      .map(({ run }) => run);
    const at = runs.findIndex((run) => run.id === state.selected?.id);
    goTo(runs[at < 0 && by < 0 ? runs.length - 1 : (at + by + runs.length) % runs.length]);
  };

  const keepSelection = (teams) => {
    const run = state.selected && findRun(teams, state.selected);
    if (!run) {
      state.selected = null;
      return;
    }
    state.selected = { id: run.id, pane_id: run.pane_id ?? state.selected.pane_id };
    const team = teams.find(({ agents }) => agents.includes(run));
    if (team && isEnded(run)) openStacks.add(team.id);
  };

  const cardAt = (event) => items.get(event.target.closest(".node")?.dataset.card)?.card;

  const showHover = (event) => {
    const card = event.pointerType === "mouse" && !event.buttons && cardAt(event);
    hover.hidden = !card?.run;
    if (hover.hidden) return;
    hover.replaceChildren(...hoverParts(card, now()));
    const box = stage.getBoundingClientRect();
    const x = Math.min(event.clientX - box.left + 16, box.width - (state.selected ? DETAIL_WIDTH : 0) - hover.offsetWidth - 12);
    const y = Math.min(event.clientY - box.top + 16, box.height - hover.offsetHeight - 12);
    hover.style.transform = `translate(${x}px, ${y}px)`;
  };

  const hideHover = () => {
    hover.hidden = true;
  };

  const keys = {
    n: goToWaiting,
    j: () => step(1),
    ArrowDown: () => step(1),
    k: () => step(-1),
    ArrowUp: () => step(-1),
    "/": () => find.focus(),
    0: fitAll,
    "+": () => zoom(ZOOM_STEP),
    "=": () => zoom(ZOOM_STEP),
    "-": () => zoom(1 / ZOOM_STEP),
    Escape: () => clearSelection({ restoreFocus: true }),
  };

  document.addEventListener("keydown", (event) => {
    if (!stage.clientWidth || document.querySelector("dialog[open]")) return;
    if (event.target === find && event.key === "Escape") return find.blur();
    const isTaken = event.metaKey || event.ctrlKey || event.altKey || event.target.closest("input, textarea, select, [role=tab]");
    const act = keys[event.key];
    if (isTaken || !act) return;
    event.preventDefault();
    act();
  });

  stage.addEventListener("click", (event) => {
    const card = cardAt(event);
    if (!card) return clearSelection();
    if (card.kind === "stack") return toggleStack(card);
    if (card.run) select(card.id);
  });
  stage.addEventListener("pointermove", showHover);
  stage.addEventListener("pointerleave", hideHover);
  stage.addEventListener("pointerdown", hideHover);

  cards.addEventListener("focusin", ({ target }) => {
    if (isSorting) return;
    const { card } = items.get(target.dataset.card);
    if (target.matches(":focus-visible")) camera.fly(reveal(camera.position(), card, area()));
  });

  find.addEventListener("input", () => {
    state.query = find.value;
    if (state.teams) mark();
  });

  part("ended").addEventListener("click", () => {
    state.showEnded = !state.showEnded;
    part("ended").setAttribute("aria-pressed", String(state.showEnded));
    if (state.layout) arrange();
  });
  part("need").addEventListener("click", goToWaiting);
  part("start").addEventListener("click", openStart);
  part("in").addEventListener("click", () => zoom(ZOOM_STEP));
  part("out").addEventListener("click", () => zoom(1 / ZOOM_STEP));
  part("fit").addEventListener("click", fitAll);
  window.addEventListener("resize", update);
  setInterval(() => {
    if (state.layout && stage.clientWidth && state.lostAt === null) draw();
  }, AGE_REFRESH);

  return {
    render: (reply) => {
      const teams = reply.teams.map(withProject);
      keepSelection(teams);
      Object.assign(state, {
        teams,
        historyError: reply.history_error,
        offset: clockOffset(reply.generated_at),
        isBehind: true,
      });
      update();
      refreshOutput();
    },
    setConnection: (reason) => {
      if (reason === state.reason) return;
      state.lostAt = reason ? now() : null;
      state.reason = reason;
      root.classList.toggle("offline", Boolean(reason));
      part("offline").textContent = reason;
      part("offline").hidden = !reason;
      showNotices();
      if (state.layout) draw();
    },
    show: () => {
      if (state.isBehind || (state.teams && needsFit())) update();
    },
    hide: () => {
      clearTimeout(outputTimer);
    },
    select: (id) => select(id),
    selected: () => state.selected?.id ?? null,
  };
};
