const FARTHEST = 0.25;
const CLOSEST = 2.2;
const PHONE_CLOSEST = 1.1;
const PHONE_MARGIN = 16;
const DRAG_SLOP = 4;
const TRAVEL = 520;
const STEP_TRAVEL = 260;
const FRICTION = 0.995;

const clamp = (value, low, high) => Math.min(high, Math.max(low, value));

export const zoomAt = ({ x, y, k }, point, factor) => {
  const zoom = clamp(k * factor, FARTHEST, CLOSEST);
  const ratio = zoom / k;
  return { k: zoom, x: point.x - (point.x - x) * ratio, y: point.y - (point.y - y) * ratio };
};

const centered = (start, size, room, padding) =>
  size > room - padding ? padding - start : (room - size) / 2 - start;

export const fitTo = (bounds, area, { padding = 24, closest = 1.15 } = {}) => {
  const widest = (area.w - padding * 2) / bounds.w;
  const tallest = (area.h - padding * 2) / bounds.h;
  const k = clamp(Math.min(widest, tallest), FARTHEST, closest);
  return {
    k,
    x: area.x + centered(bounds.x * k, bounds.w * k, area.w, padding),
    y: area.y + centered(bounds.y * k, bounds.h * k, area.h, padding),
  };
};

export const fitWidth = (bounds, area) => {
  const k = clamp((area.w - PHONE_MARGIN * 2) / bounds.w, FARTHEST, PHONE_CLOSEST);
  return { k, x: area.x + (area.w - bounds.w * k) / 2 - bounds.x * k, y: area.y - bounds.y * k };
};

const nudge = (start, size, low, room) =>
  start < low ? low - start : Math.min(0, Math.max(low - start, low + room - start - size));

export const reveal = ({ x, y, k }, card, area) => ({
  k,
  x: x + nudge(x + card.x * k, card.w * k, area.x, area.w),
  y: y + nudge(y + card.y * k, card.h * k, area.y, area.h),
});

const middle = ([a, b]) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
const spread = ([a, b]) => Math.max(1, Math.hypot(a.x - b.x, a.y - b.y));

export const pinch = (camera, before, after) => {
  const from = middle(before);
  const to = middle(after);
  const moved = { k: camera.k, x: camera.x + to.x - from.x, y: camera.y + to.y - from.y };
  return zoomAt(moved, to, spread(after) / spread(before));
};

const between = (from, to, progress) => {
  const k = from.k * (to.k / from.k) ** progress;
  const share = to.k === from.k ? progress : (k - from.k) / (to.k - from.k);
  return { k, x: from.x + (to.x - from.x) * share, y: from.y + (to.y - from.y) * share };
};

const wheelFactor = ({ deltaY, ctrlKey }) => Math.exp(-clamp(deltaY, -120, 120) * (ctrlKey ? 0.01 : 0.0018));

const isSideways = ({ shiftKey, ctrlKey, deltaX, deltaY }) =>
  shiftKey || (!ctrlKey && Math.abs(deltaX) > Math.abs(deltaY));

export const createCamera = ({ stage, onMove, isReduced }) => {
  const pointers = new Map();
  let camera = { x: 0, y: 0, k: 1 };
  let frame = 0;
  let travelled = 0;
  let speed = { x: 0, y: 0 };
  let movedAt = 0;

  const set = (next) => {
    camera = next;
    onMove(camera);
  };

  const stop = () => cancelAnimationFrame(frame);

  const fly = (target, duration = TRAVEL) => {
    stop();
    if (isReduced() || !duration) return set(target);
    const from = camera;
    const startedAt = performance.now();
    const step = (now) => {
      const progress = clamp((now - startedAt) / duration, 0, 1);
      set(between(from, target, 1 - (1 - progress) ** 4));
      if (progress < 1) frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
  };

  const glide = () => {
    let last = performance.now();
    const step = (now) => {
      const passed = Math.max(0, now - last);
      last = now;
      set({ k: camera.k, x: camera.x + speed.x * passed, y: camera.y + speed.y * passed });
      const slowed = FRICTION ** passed;
      speed = { x: speed.x * slowed, y: speed.y * slowed };
      if (Math.hypot(speed.x, speed.y) > 0.02) frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
  };

  const pointOf = (event) => {
    const box = stage.getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top };
  };

  const drag = (from, to) => {
    if (travelled <= DRAG_SLOP) return;
    stage.classList.add("dragging");
    const now = performance.now();
    const passed = Math.max(1, now - movedAt);
    const blend = (old, moved) => old * 0.6 + (moved / passed) * 0.4;
    speed = { x: blend(speed.x, to.x - from.x), y: blend(speed.y, to.y - from.y) };
    movedAt = now;
    set({ k: camera.k, x: camera.x + to.x - from.x, y: camera.y + to.y - from.y });
  };

  stage.addEventListener("wheel", (event) => {
    event.preventDefault();
    stop();
    if (!isSideways(event)) return set(zoomAt(camera, pointOf(event), wheelFactor(event)));
    const down = event.shiftKey ? 0 : event.deltaY;
    set({ k: camera.k, x: camera.x - (event.deltaX || event.deltaY), y: camera.y - down });
  }, { passive: false });

  stage.addEventListener("pointerdown", (event) => {
    if (event.button) return;
    stop();
    pointers.set(event.pointerId, pointOf(event));
    travelled = 0;
    speed = { x: 0, y: 0 };
    movedAt = performance.now();
  });

  window.addEventListener("pointermove", (event) => {
    const from = pointers.get(event.pointerId);
    if (!from) return;
    const to = pointOf(event);
    pointers.set(event.pointerId, to);
    travelled += Math.hypot(to.x - from.x, to.y - from.y);
    if (pointers.size === 1) return drag(from, to);
    const [, other] = [...pointers].find(([id]) => id !== event.pointerId);
    set(pinch(camera, [from, other], [to, other]));
  });

  const release = (event) => {
    if (!pointers.delete(event.pointerId) || pointers.size) return;
    stage.classList.remove("dragging");
    const isFlick = travelled > DRAG_SLOP && performance.now() - movedAt < 60;
    if (isFlick && !isReduced()) glide();
  };
  window.addEventListener("pointerup", release);
  window.addEventListener("pointercancel", release);

  stage.addEventListener("click", (event) => {
    if (event.detail && travelled > DRAG_SLOP) event.stopPropagation();
  }, { capture: true });

  stage.addEventListener("dblclick", (event) => fly(zoomAt(camera, pointOf(event), 1.7), STEP_TRAVEL));

  return {
    fly,
    position: () => camera,
    zoomBy: (factor, point) => fly(zoomAt(camera, point, factor), STEP_TRAVEL),
  };
};
