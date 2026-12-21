import assert from 'node:assert/strict';
import { nextTrustAnswer, terminalTrustPromptKey, trustPromptKey } from '../src/renderer/trust.mjs';

const screen = (...options) => ['Accessing workspace:', '', 'C:\\Windows\\Web', '', 'Security guide', '', ...options, '', 'Enter to confirm · Esc to cancel'];

assert.equal(trustPromptKey(screen('❯ No, exit', 'Yes, I trust this folder')), '\x1b[B');
assert.equal(trustPromptKey(screen('No, exit', '❯ Yes, I trust this folder')), '\r');
assert.equal(trustPromptKey(screen('> No, exit', 'Yes, I trust this folder')), '\x1b[B');
assert.equal(trustPromptKey(screen('No, exit', '> Yes, I trust this folder')), '\r');

// Newer Claude Code versions write the footer in lowercase.
assert.equal(trustPromptKey([...screen('> No, exit', 'Yes, I trust this folder').slice(0, -1), 'enter to confirm · esc to cancel']), '\x1b[B');

// A reworded prompt or a chat that merely quotes the option is left to the user.
assert.equal(trustPromptKey(screen('❯ Leave', 'Trust')), null);
assert.equal(trustPromptKey(['❯ Yes, I trust this folder']), null);
assert.equal(trustPromptKey(['Accessing workspace:', '❯ Yes, I trust this folder']), null);
assert.equal(trustPromptKey(screen('● ❯ Yes, I trust this folder')), null);

// Claude Code 2.1.346 on a 60-by-14 terminal scrolls the heading above the viewport.
const home = [
  '', '─'.repeat(60), 'Accessing workspace:', 'C:\\Users\\Guts',
  'Quick safety check: Is this a project you created or one',
  'you trust? (Like your own code, a well-known open source',
  'project, or work from your team). If not, take a moment to',
  "review what's in this folder first.",
  "Claude Code'll be able to read, edit, and execute files",
  'here. This is your home folder, so Yes lasts for this',
  'session only.', '', 'Trusting this folder loads .claude/settings.json.',
  'Security guide', '', '❯ No, exit', 'Yes, I trust this folder', '',
  'enter to confirm · esc to cancel',
];
const terminal = (lines) => ({
  rows: 14,
  buffer: { active: {
    baseY: lines.length - 14, viewportY: lines.length - 14,
    getLine: (row) => ({ translateToString: () => lines[row] }),
  } },
});
assert.equal(terminalTrustPromptKey(terminal(home)), '\x1b[B');
const selected = home.with(15, 'No, exit').with(16, '❯ Yes, I trust this folder');
assert.equal(terminalTrustPromptKey(terminal(selected)), '\r');
assert.equal(terminalTrustPromptKey(terminal([...home, 'Claude Code is ready'])), null);
assert.equal(terminalTrustPromptKey(terminal(home.with(4, 'A transcript quoting a trust screen'))), null);
assert.equal(terminalTrustPromptKey(terminal(home.with(16, 'Yes, I trust this folder and its repository'))), null);

// Claude Code 2.1.347 adds a plugin warning, ends the text with "Security guide" and starts on "No, exit".
const newer = [
  '', '─'.repeat(60), 'Accessing workspace:', 'C:\\Users\\Guts',
  'Quick safety check: Is this a project you created or one',
  'you trust? (Like your own code, a well-known open source',
  'project, or work from your team). If not, take a moment to',
  "review what's in this folder first.",
  "Claude Code'll be able to read, edit, and execute files",
  'here. This is your home folder, so Yes lasts for this',
  'session only.', '', '! This folder configures plugins',
  'Trusting this folder loads .claude/settings.json.',
  'Files here can run code and change settings without',
  'asking. Security guide', '', '❯ No, exit', 'Yes, I trust this folder', '',
  'Enter to confirm · esc to cancel',
];
const at = (lines, text) => lines.findIndex((line) => line.endsWith(text));
assert.equal(terminalTrustPromptKey(terminal(newer)), '\x1b[B');
const newerYes = newer.with(at(newer, 'No, exit'), 'No, exit').with(at(newer, 'Yes, I trust this folder'), '❯ Yes, I trust this folder');
assert.equal(terminalTrustPromptKey(terminal(newerYes)), '\r');
// Yes listed first, with the cursor on either option.
const swapped = newer.with(at(newer, 'No, exit'), 'Yes, I trust this folder').with(at(newer, 'Yes, I trust this folder'), 'No, exit');
assert.equal(trustPromptKey(swapped.with(at(swapped, 'Yes, I trust this folder'), '❯ Yes, I trust this folder')), '\r');
assert.equal(trustPromptKey(swapped.with(at(swapped, 'No, exit'), '❯ No, exit')), '\x1b[A');
// The old prompt (cursor on Yes) and the cursor on No never confirm "No, exit".
assert.equal(trustPromptKey(screen('No, exit', '❯ Yes, I trust this folder')), '\r');
assert.notEqual(trustPromptKey(newer), '\r');
assert.equal(trustPromptKey(newer.with(at(newer, 'Yes, I trust this folder'), 'Yes, I trust this folder and more')), null);

// Cursor drawn as '›' and the guide line ending in its URL.
const arrow = newer.map((line) => line.replace(/^❯ /, '› ')).with(at(newer, 'asking. Security guide'), 'asking. Security guide: https://code.claude.com/docs/en/security');
assert.equal(terminalTrustPromptKey(terminal(arrow)), '\x1b[B');
assert.equal(trustPromptKey(screen('No, exit', '› Yes, I trust this folder')), '\r');

// Claude Code 2.1.353 rewrote the prompt: "Trust this folder?", or "repository" from a subfolder of one.
const asks = (subject, no, yes, learn = 'Learn more') => [
  '', '─'.repeat(60), `Trust this ${subject}?`, '', 'C:\\Users\\Guts', '',
  'This is your home folder, so Yes lasts for this session', 'only.',
  `Files here can run code without asking. ${learn}`, '', no, yes, '', 'enter to confirm · esc to cancel',
];
for (const subject of ['folder', 'repository']) {
  const yes = `Yes, I trust this ${subject}`;
  assert.equal(trustPromptKey(asks(subject, '❯ No, exit', yes)), '\x1b[B');
  assert.equal(trustPromptKey(asks(subject, 'No, exit', `> ${yes}`)), '\r');
  assert.equal(terminalTrustPromptKey(terminal(['shell line', ...asks(subject, 'No, exit', `❯ ${yes}`)])), '\r');
}
assert.equal(trustPromptKey(asks('folder', 'No, exit', '> Yes, I trust this folder', 'Learn more: https://code.claude.com/docs/en/permissions')), '\r');
// Trust that reaches past the opened folder, a mismatched option or a missing warning is left to the user.
assert.equal(trustPromptKey(asks('repository and your home folder', 'No, exit', '❯ Yes, I trust this repository and my home folder')), null);
assert.equal(trustPromptKey(asks('folder', 'No, exit', '❯ Yes, I trust this repository')), null);
assert.equal(trustPromptKey(asks('folder', 'No, exit', '❯ Yes, I trust this folder').filter((line) => !line.startsWith('Files'))), null);

let trustState = {};
const answer = (key, now) => {
  const { state, send } = nextTrustAnswer(trustState, key, now);
  trustState = state;
  return send;
};
assert.equal(answer('\x1b[B', 0), '\x1b[B');
assert.equal(answer('\x1b[B', 999), null);
assert.equal(answer('\x1b[B', 1000), '\x1b[B');
assert.equal(answer('\r', 1100), null);
assert.equal(answer('\r', 1599), null);
assert.equal(answer('\x1b[B', 1600), null);
assert.equal(answer('\r', 1700), null);
assert.equal(answer('\r', 2199), null);
assert.equal(answer('\r', 2200), '\r');

console.log('trust ok');
