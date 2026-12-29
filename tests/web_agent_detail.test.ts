import { expect, test } from 'bun:test';
import { agentFacts, classifyMessage, collapseDetail, dialogButtons, questionText, shouldShowYesNo } from '../src/web/assets/agent-detail.js';

const message = (role: string, kind: string, text: string, tool?: string) => ({ id: '0', role, kind, text, tool });
const user = (text: string) => message('user', 'text', text);
const LONG_TASK = `Rules\n${'Keep it small.\n'.repeat(60)}## Task\nAdd a coupon field.`;

test.each([
  ['This session is a dotagents software-factory worker in its own worktree.', 'prompt'],
  ['<pasted_content id="1a2b">\nLoad the fleet skill and act as the orchestrator.', 'prompt'],
  ['Autonomy: codemaxxing\nItem: acme/shop#7 "Coupons"', 'prompt'],
  ['<pasted_content id="1a2b">\nAutonomy: codemaxxing\nItem: acme/shop#7', 'prompt'],
  ['<task-notification>\n<status>completed</status>', 'tool'],
  ['This session is being continued from a previous conversation that ran out of context.', 'compaction'],
  ['Summary\n\nYour REPL VM state was kept across this compaction.', 'compaction'],
  ['approved, go ahead', 'human'],
])('a user message %j is shown as %s', (text, kind) => {
  expect(classifyMessage(user(text))).toBe(kind);
});

test('a long task is a prompt only when it opens the conversation', () => {
  expect(classifyMessage(user(LONG_TASK), true)).toBe('prompt');
  expect(classifyMessage(user(LONG_TASK), false)).toBe('human');
  expect(classifyMessage(user('## Task\nFix the typo'), true)).toBe('human');
});

test('tool calls, their results and poll echoes are tool noise, replies are not', () => {
  expect(classifyMessage(message('assistant', 'tool', 'bun test', 'Bash'))).toBe('tool');
  expect(classifyMessage(message('user', 'tool', '(dispatched #12)', 'REPL'))).toBe('tool');
  expect(classifyMessage(message('assistant', 'text', 'Poll'))).toBe('tool');
  expect(classifyMessage(message('assistant', 'text', 'Poll the server again.'))).toBe('assistant');
});

test('a question the agent asks through a tool stays in the chat', () => {
  expect(classifyMessage(message('assistant', 'tool', '', 'AskUserQuestion'))).toBe('question');
  expect(classifyMessage(message('user', 'tool', 'answered', 'AskUserQuestion'))).toBe('tool');
});

test('a question lists its options, and survives a cut-off call', () => {
  const json = JSON.stringify({ questions: [{ question: 'Which "one"?', options: [{ label: 'A' }, { label: 'B' }] }] }, null, 2);
  const ask = (text: string) => questionText(message('assistant', 'tool', `\n${text}`, 'AskUserQuestion'));
  expect(ask(json)).toBe('**Which "one"?**\n- A\n- B');
  expect(ask(`${json.slice(0, -12)}…`)).toBe('**Which "one"?**\n- Open Raw to see the options');
  expect(ask('{}')).toContain('Open Raw');
});

test('yes and no show only while the agent is asking', () => {
  const dialog = { question: 'Proceed?', detail: [], yes_key: '1' };
  expect(shouldShowYesNo({ status: 'working', dialog: null })).toBe(false);
  expect(shouldShowYesNo({ status: 'done', dialog: null })).toBe(false);
  expect(shouldShowYesNo({ status: 'working', dialog })).toBe(true);
  expect(shouldShowYesNo({ status: 'waiting', dialog: null })).toBe(true);
  expect(shouldShowYesNo({ status: 'check', dialog: null })).toBe(true);
  expect(shouldShowYesNo({ status: 'waiting', dialog: null }, 'question')).toBe(false);
  expect(shouldShowYesNo({ status: 'waiting', dialog }, 'question')).toBe(true);
});

test('details leave out empty facts and name the harness once', () => {
  const agent = { role: 'worker', item: null, runtime: 'claude · opus', agent_kind: 'claude', session: 'work', window_name: 'wm-a', remote_name: null };
  expect(agentFacts(agent)).toEqual([['Role', 'worker'], ['Runs', 'claude · opus'], ['Session', 'work'], ['Window', 'wm-a']]);
});

test('a dialog detail longer than six lines is collapsed until expanded', () => {
  const lines = ['1', '2', '3', '4', '5', '6', '7', '8'];
  expect(collapseDetail(lines.slice(0, 6), false)).toEqual({ text: '1\n2\n3\n4\n5\n6', more: null });
  expect(collapseDetail(lines, false)).toEqual({ text: '1\n2\n3\n4\n5\n6', more: 'Show more (2 more lines)' });
  expect(collapseDetail(lines, true)).toEqual({ text: lines.join('\n'), more: 'Show less' });
});

const options = (...labels: string[]) => ({ options: labels.map((label, index) => ({ key: String(index + 1), label })) });

test('a permission prompt on a bot page is Allow once or Deny', () => {
  const prompt = options('Yes', "Yes, and don't ask again for touch commands", 'No, and tell Claude what to do differently (esc)');
  expect(dialogButtons(prompt, true)).toEqual([{ key: 'yes', label: 'Allow once' }, { key: 'no', label: 'Deny' }]);
  expect(dialogButtons(prompt).map(({ label }) => label)[0]).toBe('1. Yes');
});

test('any other question on a bot page keeps its numbered choices', () => {
  expect(dialogButtons(options('Yes', 'Type a message', 'No'), true).map(({ key }) => key)).toEqual(['1', '2', '3']);
  expect(dialogButtons(null, true)).toEqual([]);
});
