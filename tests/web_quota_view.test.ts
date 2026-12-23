import { expect, test } from 'bun:test';
import { quotaBadge, quotaBanner } from '../src/web/assets/quota-view.js';

const foreman = (all_over_cap: boolean) => ({ repo: '/src/shop', quota: { harnesses: [], all_over_cap, all_over_cap_until: null } });

test('the quota badge shows only while quota blocks a foreman', () => {
  expect(quotaBadge([])).toBe('');
  expect(quotaBadge([{ repo: '/src/shop', quota: null }, foreman(false)])).toBe('');
  expect(quotaBadge([foreman(false), foreman(true)])).toBe('!');
});

test('there is no quota banner while work can start', () => {
  expect(quotaBanner([{ repo: '/src/shop', quota: null }, foreman(false)], () => {})).toBeNull();
});
