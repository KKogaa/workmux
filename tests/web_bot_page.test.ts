import { expect, test } from 'bun:test';
import { backCount, botBar } from '../src/web/assets/bot-page.js';

const bot = (fields: object = {}) => ({
  name: 'release helper',
  state: { text: 'waiting 4m', tone: 'waiting' },
  needs_you: false,
  actions: ['pause'],
  chat: { is_paused: false, pause_reason: null, settings: '' },
  ...fields,
});
const chat = (fields: object = {}) => ({ isStarting: false, failure: '', endedAt: 0, status: { supported: true, chat: null }, ...fields });
const running = { supported: true, chat: { pane_id: '%1' } };

test('the bar names what the chat is doing', () => {
  const words = (fields: object, shown: object = bot(), now = 0) => botBar(shown, chat(fields), now);
  expect(words({ status: null })).toMatchObject({ text: 'release helper' });
  expect(words({})).toMatchObject({ text: 'not running', tone: 'muted' });
  expect(words({ isStarting: true })).toMatchObject({ text: 'starting' });
  expect(words({ failure: 'no tmux' })).toMatchObject({ text: 'not started', tone: 'error' });
  expect(words({ failure: 'The chat ended.', endedAt: 1000 }, bot(), 481_000)).toMatchObject({ text: 'chat ended 8m', tone: 'error' });
  expect(words({ status: running }, bot({ needs_you: true }))).toMatchObject({ text: 'waiting 4m', tone: 'waiting', note: 'needs your answer' });
  expect(words({ status: { supported: false, chat: null } })).toMatchObject({ text: "can't tell", button: null });
});

test('the bar offers the action the server names', () => {
  expect(botBar(bot(), chat({ status: running })).button).toEqual({ action: 'pause', label: 'Pause' });
  expect(botBar(bot({ actions: ['resume'] }), chat()).button).toEqual({ action: 'resume', label: 'Resume' });
  expect(botBar(bot({ actions: [] }), chat()).button).toBeNull();
});

test('a paused bot says why', () => {
  const notice = (pause_reason: string | null) => botBar(bot({ chat: { is_paused: true, pause_reason } }), chat()).notice;
  expect(notice(null)).toStartWith('You paused it.');
  expect(notice('Quota is used up.')).toBe('Quota is used up.');
  expect(botBar(bot(), chat()).notice).toBe('');
});

test('the back button counts the other bots that need you', () => {
  expect(backCount(3, bot({ needs_you: true }))).toBe(2);
  expect(backCount(1, bot())).toBe(1);
  expect(backCount(0, null)).toBe(0);
});
