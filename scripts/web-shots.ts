#!/usr/bin/env bun
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { scenarios, shots, type Scenario } from './web-shots-fixtures';

const usage = 'usage: bun scripts/web-shots.ts <out-dir> [assets-dir] [--only <part of a shot name>]';
const { values, positionals } = parseArgs({ args: Bun.argv.slice(2), options: { only: { type: 'string' } }, allowPositionals: true });
const [outDir, assetsDir = join(import.meta.dir, '../src/web/assets')] = positionals;
if (!outDir) {
  console.error(usage);
  process.exit(2);
}
const wanted = shots.filter((shot) => shot.name.includes(values.only ?? ''));
if (!wanted.length) {
  console.error(`no shot name contains "${values.only}". Shots: ${shots.map((shot) => shot.name).join(', ')}`);
  process.exit(2);
}
const assets = resolve(assetsDir);
const chromePath = process.env.CHROME ?? Bun.which('google-chrome-stable') ?? Bun.which('google-chrome') ?? Bun.which('chromium');
if (!chromePath) throw new Error('Chrome not found: set CHROME to its path');

const SIZES = [
  { size: 'phone', width: 390, height: 844, deviceScaleFactor: 2, mobile: true },
  { size: 'desktop', width: 1280, height: 800, deviceScaleFactor: 1, mobile: false },
];

const OPEN_FOLDS = "document.querySelectorAll('details').forEach((fold) => { fold.open = true; })";

const audit = (view: string, width: number, pill: string) => `(() => {
  const shown = [...document.querySelectorAll('button')].filter((button) => button.checkVisibility() && !button.closest('#graph-world'));
  const main = document.querySelector('main');
  return {
    ready: document.getElementById('pill').textContent === '${pill}' && !document.getElementById('${view}').hidden,
    overflow: Math.max(document.documentElement.scrollWidth - ${width}, main.scrollWidth - main.clientWidth),
    height: main.scrollHeight,
    small: shown.filter((button) => button.getBoundingClientRect().height < 44).map((button) => button.textContent),
  };
})()`;

const api = (scenario: Scenario, path: string) => {
  if (path === '/api/start-options') return scenario.startOptions;
  if (path === '/api/graph') return scenario.graph;
  if (path === '/api/chat') return scenario.chat;
  if (/^\/api\/bots\/[^/]+\/chat$/.test(path)) return scenario.botChat;
  if (path === '/api/agents') return { generated_at: 0, agents: scenario.agents };
  if (path === '/api/bots') return scenario.bots;
  if (path === '/api/foreman') return { foremen: scenario.foremen, rows: scenario.rows, warnings: [], timeout_ms: 5000 };
  if (path.endsWith('/output')) return scenario.output;
  if (path.endsWith('/messages')) return { messages: scenario.messages, cursor: String(scenario.messages.length), source: 'transcript' };
  return null;
};

const reply = (answer: NonNullable<Scenario['sendReply']>) =>
  answer === 'never' ? new Promise<Response>(() => {}) : Response.json(answer.body, { status: answer.status });

const serve = (scenario: Scenario) => {
  let graphReads = 0;
  let botsOffline = false;
  return Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    idleTimeout: 0,
    async fetch(request) {
      const { pathname } = new URL(request.url);
      if (pathname === '/__shots/offline') {
        botsOffline = true;
        return Response.json({ ok: true });
      }
      if (pathname === '/api/events') {
        return new Response(new ReadableStream({ start: (stream) => stream.enqueue(': connected\n\n') }), {
          headers: { 'Content-Type': 'text/event-stream' },
        });
      }
      if (pathname === '/api/bots') {
        if (scenario.foremanError) return Response.json({ error: scenario.foremanError }, { status: 500 });
        if (botsOffline) return Response.error();
      }
      if (pathname === '/api/foreman' && scenario.foremanError) return Response.json({ error: scenario.foremanError }, { status: 500 });
      if (pathname === '/api/foreman/pause' && scenario.pauseReply) return reply(scenario.pauseReply);
      if (pathname.endsWith('/chat/start')) return reply(scenario.chatStart);
      if (pathname.endsWith('/send') && scenario.sendReply) return reply(scenario.sendReply);
      if (pathname === '/api/graph') {
        graphReads += 1;
        if (scenario.graph === 'never') return reply('never');
        if (scenario.isGraphLost && graphReads > 1) return Response.json({ error: 'connection refused' }, { status: 503 });
      }
      const body = api(scenario, pathname);
      if (body) return Response.json(body);
      const asset = Bun.file(join(assets, pathname === '/' ? 'index.html' : pathname));
      return (await asset.exists()) ? new Response(asset) : new Response('not found', { status: 404 });
    },
  });
};

const connect = async (url: string) => {
  const socket = new WebSocket(url);
  const pending = new Map<number, (reply: any) => void>();
  const errors: string[] = [];
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(String(data));
    pending.get(message.id)?.(message);
    pending.delete(message.id);
    if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description ?? 'exception');
  };
  await new Promise((done, fail) => {
    socket.onopen = done;
    socket.onerror = fail;
  });
  let id = 0;
  const send = (method: string, params: object = {}, sessionId?: string) =>
    new Promise<any>((done, fail) => {
      id += 1;
      pending.set(id, (reply) => (reply.error ? fail(new Error(`${method}: ${reply.error.message}`)) : done(reply.result)));
      socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  return { send, errors, close: () => socket.close() };
};

const poll = async <T>(what: string, read: () => Promise<T | null>): Promise<T> => {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const value = await read();
    if (value) return value;
    await Bun.sleep(100);
  }
  throw new Error(`timed out waiting for ${what}`);
};

const profile = await mkdtemp(join(tmpdir(), 'web-shots-'));
const chrome = Bun.spawn(
  [chromePath, '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--hide-scrollbars', 'about:blank'],
  { stdout: 'ignore', stderr: 'ignore', env: { ...process.env, TMPDIR: profile } },
);

const removeChrome = async () => {
  chrome.kill();
  await chrome.exited;
  await rm(profile, { recursive: true, force: true });
};
let stopped: Promise<void> | undefined;
const stop = () => (stopped ??= removeChrome());
['SIGINT', 'SIGTERM', 'SIGHUP'].forEach((signal) => process.on(signal, () => stop().then(() => process.exit(130))));

const capture = async (browser: Awaited<ReturnType<typeof connect>>, shot: (typeof shots)[number], viewport: (typeof SIZES)[number]) => {
  const { size, ...metrics } = viewport;
  const name = `${shot.name}-${size}`;
  const server = serve(scenarios[shot.scenario]());
  const { targetId } = await browser.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await browser.send('Target.attachToTarget', { targetId, flatten: true });
  const page = (method: string, params: object = {}) => browser.send(method, params, sessionId);
  try {
    await page('Runtime.enable');
    await page('Emulation.setDeviceMetricsOverride', metrics);
    await page('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
    const load = (view: string, pill = 'live') =>
      poll(`${name} to load`, async () => {
        const { result } = await page('Runtime.evaluate', { expression: audit(view, metrics.width, pill), returnByValue: true });
        return result.value?.ready ? result.value : null;
      });
    await page('Page.addScriptToEvaluateOnNewDocument', { source: 'delete Navigator.prototype.serviceWorker' });
    const open = async () => {
      await page('Page.navigate', { url: server.url.href });
      await load('list');
    };
    await open().catch((error) => {
      console.error(`${error.message}, retrying once`);
      return open();
    });
    await page('Runtime.evaluate', { expression: `location.hash = '${shot.hash}'` });
    const view = shot.view ?? (shot.hash.startsWith('#agent=') ? 'detail' : 'list');
    await load(view);
    if (scenarios[shot.scenario]().isBotsLost) {
      await fetch(new URL('/__shots/offline', server.url).href, { method: 'POST' });
      await page('Runtime.evaluate', { expression: "document.dispatchEvent(new Event('visibilitychange'))" });
    }
    if (shot.isOpen) await page('Runtime.evaluate', { expression: OPEN_FOLDS });
    const click = (selector: string) =>
      poll(`${name} to show ${selector}`, async () => {
        const expression = `(() => { const target = document.querySelector('${selector}'); target?.click(); return Boolean(target); })()`;
        const { result } = await page('Runtime.evaluate', { expression, returnByValue: true });
        return result.value;
      });
    if (shot.fill) {
      const [selector, text] = shot.fill;
      await page('Runtime.evaluate', { expression: `(() => { const field = document.querySelector('${selector}'); field.value = ${JSON.stringify(text)}; field.dispatchEvent(new Event('input', { bubbles: true })); })()` });
    }
    await (shot.tap ?? []).reduce((earlier, selector) => earlier.then(() => click(selector)), Promise.resolve(true));
    if (shot.until) {
      await poll(`${name} to show ${shot.until}`, async () => {
        const expression = `Boolean(document.querySelector('${shot.until}')?.checkVisibility())`;
        const { result } = await page('Runtime.evaluate', { expression, returnByValue: true });
        return result.value;
      });
    }
    const layout = await load(shot.tap?.some((selector) => selector.endsWith('chat-start')) ? 'list' : view, shot.pill);
    if (shot.isOpen) await page('Runtime.evaluate', { expression: OPEN_FOLDS });
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    await Bun.write(join(outDir, `${name}.png`), Buffer.from(data, 'base64'));
    const problems = [
      ...(layout.overflow > 0 ? [`overflows sideways by ${layout.overflow}px`] : []),
      ...layout.small.map((label: string) => `"${label}" is under 44px tall`),
    ];
    console.log(`${name}: ${layout.height}px tall${problems.map((problem) => `, ${problem}`).join('')}`);
    return problems.length;
  } finally {
    await browser.send('Target.closeTarget', { targetId });
    await server.stop(true);
  }
};

let failures = 0;
try {
  await mkdir(outDir, { recursive: true });
  const [port, path] = await poll('Chrome', async () => {
    const file = Bun.file(join(profile, 'DevToolsActivePort'));
    return (await file.exists()) ? (await file.text()).split('\n') : null;
  });
  const browser = await connect(`ws://127.0.0.1:${port}${path}`);
  for (const shot of wanted) {
    const found = await Promise.all(SIZES.map((viewport) => capture(browser, shot, viewport)));
    failures += found.reduce((sum, count) => sum + count, 0);
  }
  browser.errors.forEach((error) => console.error(error));
  failures += browser.errors.length;
  browser.close();
} finally {
  await stop();
}
process.exit(failures ? 1 : 0);
