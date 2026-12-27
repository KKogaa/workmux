import { afterEach, describe, expect, test } from 'bun:test';
import { ActionError, postAgent, UnpairedError } from '../src/web/assets/agent-actions.js';

const originalFetch = globalThis.fetch;

afterEach(() => {
  globalThis.fetch = originalFetch;
});

describe('postAgent', () => {
  test('posts JSON to the encoded pane action route and returns the reply', async () => {
    let seenUrl = '';
    let seenInit: RequestInit | undefined;
    globalThis.fetch = (async (url: string, init?: RequestInit) => {
      seenUrl = url;
      seenInit = init;
      return Response.json({ ok: true });
    }) as typeof fetch;

    const reply = await postAgent('%12', 'key', { key: '1', dialog: 'd7' }, 5000);
    expect(reply).toEqual({ ok: true });
    expect(seenUrl).toBe('/api/agents/%2512/key');
    expect(seenInit?.method).toBe('POST');
    expect(JSON.parse(String(seenInit?.body))).toEqual({ key: '1', dialog: 'd7' });
  });

  test('throws UnpairedError on 401', async () => {
    globalThis.fetch = (async () => new Response('', { status: 401 })) as typeof fetch;
    await expect(postAgent('%1', 'send', { text: 'hi' }, 5000)).rejects.toBeInstanceOf(UnpairedError);
  });

  test('throws ActionError with server reason and status on failure', async () => {
    globalThis.fetch = (async () =>
      Response.json({ error: 'dialog changed' }, { status: 409 })) as typeof fetch;

    let caught: unknown;
    try {
      await postAgent('%1', 'key', { key: '1', dialog: 'old' }, 5000);
    } catch (error) {
      caught = error;
    }
    expect(caught).toBeInstanceOf(ActionError);
    expect((caught as ActionError).status).toBe(409);
    expect((caught as ActionError).message).toBe('dialog changed');
  });

  test('falls back to statusText when error body is not JSON', async () => {
    globalThis.fetch = (async () =>
      new Response('not json', { status: 422, statusText: 'Unprocessable Entity' })) as typeof fetch;

    let caught: unknown;
    try {
      await postAgent('%1', 'send', { text: 'hi' }, 5000);
    } catch (error) {
      caught = error;
    }
    expect(caught).toBeInstanceOf(ActionError);
    expect((caught as ActionError).status).toBe(422);
    expect((caught as ActionError).message).toBe('Unprocessable Entity');
  });
});
