import { expect, test } from 'bun:test';
import { Glob } from 'bun';

const ASSETS = `${import.meta.dir}/../src/web/assets`;

test('the service worker caches every script the page can load', async () => {
  const worker = await Bun.file(`${ASSETS}/sw.js`).text();
  const scripts = [...new Glob('*.js').scanSync(ASSETS)].filter((name) => name !== 'sw.js');
  expect(scripts.filter((name) => !worker.includes(`"/${name}"`))).toEqual([]);
});
