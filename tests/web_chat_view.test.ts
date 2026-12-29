import { expect, test } from 'bun:test';
import { chatMeta, newChatWarning, startPanel } from '../src/web/assets/chat-view.js';

test('the start button names what a press will do', () => {
  expect(startPanel({ starting: false, failure: '' })).toMatchObject({ label: 'Start chat', disabled: false });
  expect(startPanel({ starting: true, failure: '' })).toMatchObject({ label: 'Starting...', disabled: true });
  expect(startPanel({ starting: false, failure: 'The chat ended.' })).toMatchObject({ label: 'Try again', error: 'The chat ended.' });
});

test('a bot gives the idle start panel its own words', () => {
  expect(startPanel({ starting: false, failure: '', idleHint: 'Its agents keep running.' })).toMatchObject({ hint: 'Its agents keep running.' });
});

test('a new chat warns about the reply only while one is in progress', () => {
  expect(newChatWarning(true, 'Claude')).toBe("The reply in progress will stop. This chat stays in Claude's own history.");
  expect(newChatWarning(false, 'Claude')).toBe("This chat stays in Claude's own history.");
});

test('the chat bar shows the status and how long it has held', () => {
  expect(chatMeta('working', { elapsed_secs: 4 }, 1000, 3000)).toBe('working · 6s');
  expect(chatMeta('unknown', { elapsed_secs: null }, 1000, 3000)).toBe('unknown');
});
