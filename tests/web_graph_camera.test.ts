import { expect, test } from 'bun:test';
import { fitTo, fitWidth, pinch, reveal, zoomAt } from '../src/web/assets/graph-camera.js';

const AREA = { x: 0, y: 60, w: 1280, h: 600 };
const camera = { x: 40, y: -20, k: 0.8 };
const onScreen = ({ x, y, k }: typeof camera, point: { x: number; y: number }) => ({ x: x + point.x * k, y: y + point.y * k });
const under = ({ x, y, k }: typeof camera, point: { x: number; y: number }) => ({ x: (point.x - x) / k, y: (point.y - y) / k });

test('zooming keeps the point under the pointer', () => {
  const pointer = { x: 300, y: 200 };
  const [before, after] = [under(camera, pointer), under(zoomAt(camera, pointer, 1.4), pointer)];
  expect(after.x).toBeCloseTo(before.x);
  expect(after.y).toBeCloseTo(before.y);
});

test('zoom stops at 25% and at 220%', () => {
  expect(zoomAt(camera, { x: 0, y: 0 }, 0.001).k).toBe(0.25);
  expect(zoomAt(camera, { x: 0, y: 0 }, 1000).k).toBe(2.2);
});

test('fit shows all of the graph under the toolbar', () => {
  const bounds = { x: 0, y: 0, w: 1664, h: 1200 };
  const fitted = fitTo(bounds, AREA);
  const [start, end] = [onScreen(fitted, { x: 0, y: 0 }), onScreen(fitted, { x: bounds.w, y: bounds.h })];
  expect(start.x).toBeGreaterThanOrEqual(24);
  expect(start.y).toBeGreaterThanOrEqual(84 - 1e-6);
  expect(end.x).toBeLessThanOrEqual(1256);
  expect(end.y).toBeLessThanOrEqual(636 + 1e-6);
  expect(fitTo({ x: 0, y: 0, w: 100, h: 100 }, AREA).k).toBe(1.15);
});

test('a graph too tall for the farthest zoom starts at its top', () => {
  const fitted = fitTo({ x: 0, y: 0, w: 500, h: 90_000 }, AREA);
  expect(fitted.k).toBe(0.25);
  expect(fitted.y).toBe(84);
});

test('on a phone the graph takes the full width, from the top', () => {
  const fitted = fitWidth({ x: 0, y: 0, w: 350, h: 9000 }, { x: 0, y: 68, w: 390, h: 700 });
  expect(fitted.x).toBeCloseTo(16);
  expect(fitted.y).toBe(68);
  expect(350 * fitted.k).toBeCloseTo(358);
});

test('a pinch zooms and moves with the fingers', () => {
  const before = [{ x: 100, y: 100 }, { x: 200, y: 100 }];
  const after = [{ x: 90, y: 150 }, { x: 240, y: 150 }];
  const pinched = pinch(camera, before, after);
  expect(pinched.k).toBeCloseTo(1.2);
  expect(under(pinched, { x: 165, y: 150 }).x).toBeCloseTo(under(camera, { x: 150, y: 100 }).x);
  expect(under(pinched, { x: 165, y: 150 }).y).toBeCloseTo(under(camera, { x: 150, y: 100 }).y);
});

test('a card out of view is brought in, and one in view stays', () => {
  const still = { x: 0, y: 60, k: 1 };
  expect(reveal(still, { x: 10, y: 10, w: 268, h: 70 }, AREA)).toEqual(still);
  expect(reveal(still, { x: 1200, y: 900, w: 268, h: 70 }, AREA)).toEqual({ k: 1, x: -188, y: -310 });
  expect(reveal(still, { x: -50, y: -100, w: 268, h: 70 }, AREA)).toEqual({ k: 1, x: 50, y: 160 });
});
