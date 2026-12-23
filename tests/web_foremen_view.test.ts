import { expect, test } from 'bun:test';
import { foremenBadge } from '../src/web/assets/foremen-view.js';

const foreman = (repo: string, state: string, loop_alive = true) => ({ repo, state, loop_alive });
const row = (repo: string, orchestrator_without_foreman: boolean) => ({ repo, orchestrator_without_foreman });

test('the foremen badge counts each repo that needs attention once', () => {
  const foremen = [foreman('/a', 'running'), foreman('/b', 'paused'), foreman('/c', 'running', false), foreman('/d', 'stopped', false)];
  const rows = [row('/a', false), row('/c', true), row('/e', true)];
  expect(foremenBadge(foremen, rows)).toBe('3');
});

test('the foremen badge is empty when all is well', () => {
  expect(foremenBadge([foreman('/a', 'running')], [row('/a', false)])).toBe('');
});
