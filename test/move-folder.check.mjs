import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { closePlan, deckAccount, expandHome, groupMessages, ownerMoves, rebase, reviewModel, runOutcome, under } from '../src/renderer/move-folder.mjs';

const dry = {
  from: 'C:\\work\\move me', to: 'D:\\moved', backup: 'C:\\backup', transcripts: 3,
  open_chats: ['idle', 'running'],
  busy_chats: [{ session: 'running', account: '.claude-claude-5x', pid: null, last_write_s: 18 }],
  blockers: [{ app: 'Editor', pid: 71, exe: 'C:\\Editor.exe', restartable: true }],
  updates: [
    { app: 'Claude transcripts', how: 'rewrite', files: ['a.jsonl', 'b.jsonl'], needs_click: false, note: '' },
    { app: 'Git', how: 'rewrite', files: ['.gitconfig'], needs_click: false, note: '' },
    { app: 'GitHub Desktop', how: 're-add', files: ['db'], needs_click: true, note: 'The old entry stays as missing.' },
  ],
  manual: [{ app: 'GitHub Desktop', why: 'x', steps: 'y' }, { app: 'Rider', why: 'Locked.', steps: 'Reopen it.' }],
};
const model = reviewModel(dry);
assert.deepEqual(model.rewrites.map((row) => row.app), ['Claude transcripts', 'Git', 'GitHub Desktop']);
assert.equal(model.rewrites[0].transcripts, 3);
assert.equal(model.rewrites[2].needsClick, true);
assert.equal(model.rewrites[2].note, 'The old entry stays as missing.');
assert.deepEqual(model.notes, [{ app: 'Rider', why: 'Locked.', steps: 'Reopen it.' }]);
assert.deepEqual(model.chats, [
  { session: 'idle', busy: false, account: null },
  { session: 'running', busy: true, account: '.claude-claude-5x' },
]);
assert.deepEqual(model.blockers, [{ app: 'Editor', pid: 71, exe: 'C:\\Editor.exe', restartable: true }]);
assert.deepEqual(reviewModel({}), { from: '', to: '', backup: '', rewrites: [], chats: [], blockers: [], notes: [] });

assert.deepEqual(closePlan(model.blockers, new Set(['Editor'])), { pids: [71], unapproved: [] });
assert.deepEqual(closePlan(model.blockers, new Set()), { pids: [], unapproved: ['Editor'] });

assert.equal(deckAccount([{ id: 'main', configDir: 'C:\\Users\\a\\.claude' }, { id: '5x', configDir: 'C:\\Users\\a\\.claude-claude-5x' }], '.claude-claude-5x').id, '5x');
assert.equal(deckAccount([], '.claude'), null);
assert.equal(deckAccount([{ id: 'main', configDir: 'C:\\Users\\a\\.claude' }, { id: 'work', configDir: 'C:\\x' }], 'work').id, 'work');
const home = { id: 'personal', name: 'Personal', configDir: 'C:\\Users\\a\\.claude\\' };
assert.equal(deckAccount([{ id: 'main', configDir: 'C:\\elsewhere' }, home], 'main'), home);
assert.equal(deckAccount([{ id: 'main', name: 'Renamed' }], 'main').name, 'Renamed');
assert.equal(deckAccount([{ id: 'x', name: 'Main', configDir: 'C:\\x' }], 'main'), null);
assert.equal(deckAccount([home], '.claude'), home);
assert.equal(deckAccount([home], null), null);
assert.deepEqual(reviewModel({ busy_chats: [{ session: 's', account: 'main', pid: null }] }).chats, [{ session: 's', busy: true, account: 'main' }]);
assert.deepEqual(reviewModel({
  updates: [{ app: 'Codex', how: 'rewrite', files: ['config.toml'] }],
  manual: [{ app: 'Codex', why: 'state.db is open.', steps: 'Close Codex.' }],
}).notes, [{ app: 'Codex', why: 'state.db is open.', steps: 'Close Codex.' }]);

assert.equal(under('C:/Work/App/src', 'c:\\work\\app'), true);
assert.equal(under('C:/Work/App2', 'C:/Work/App'), false);
assert.equal(under('', 'C:/Work'), false);
assert.equal(rebase('C:\\Work\\App\\src', 'c:/work/app', 'D:/New'), 'D:/New/src');
assert.equal(rebase('C:/Other', 'C:/Work', 'D:/New'), 'C:/Other');
assert.equal(expandHome('~/Code', 'C:/Users/a'), 'C:/Users/a/Code');

const owners = [
  { id: 'workspace:app', kind: 'workspace', name: 'App', folder: null, path: '~/Projects/App' },
  { id: 'group:infra', kind: 'group', name: 'Infra', folder: null, path: '~/Projects/App' },
  { id: 'group:deploys', kind: 'group', name: 'Deploys', folder: 'C:/Users/a/Projects/App/Deploys', path: 'C:/Users/a/Projects/App/Deploys' },
  { id: 'group:far', kind: 'group', name: 'Far', folder: 'D:/Far', path: 'D:/Far' },
  { id: 'chat:1', kind: 'chat', name: 'Chat' },
];
assert.deepEqual(ownerMoves(owners, '~/Projects/App', 'D:/Work/App', 'C:/Users/a').map(({ id, how, folder, path }) => [id, how, folder, path]), [
  ['workspace:app', 'default', 'D:/Work/App', 'D:/Work/App'],
  ['group:infra', 'inherited', null, 'D:/Work/App'],
  ['group:deploys', 'subfolder', 'D:/Work/App/Deploys', 'D:/Work/App/Deploys'],
]);

const sample = {
  ok: false, rolled_back: true,
  items: [{ app: 'Claude transcripts', item: 'x', status: 'failed', error: 'in use' }, { app: 'Git', item: '.gitconfig', status: 'restored' }],
};
assert.deepEqual(runOutcome(sample), { ok: false, rolledBack: true, app: 'Claude transcripts', error: 'in use', restored: [sample.items[1]], skipped: [] });
assert.deepEqual(runOutcome({ ok: false, rolled_back: true, skipped: ['D:/moved kept'] }).skipped, ['D:/moved kept']);
assert.equal(runOutcome({ error: 'target exists', blockers: [] }).error, 'target exists');
assert.equal(runOutcome({ ok: true, items: [] }).ok, true);

const locked = (name) => `Frugal: C:\\Deck data\\EBWebView\\${name}: could not check saved paths: [Errno 13] Permission denied: 'C:\\\\Deck data\\\\EBWebView\\\\${name}'`;
assert.deepEqual(groupMessages([locked('lockfile'), 'Rider: Locked.', locked('Cookies'), '/home/a/x: busy', '/home/a/y: busy']), [
  { text: locked('lockfile'), count: 2 }, { text: 'Rider: Locked.', count: 1 }, { text: '/home/a/x: busy', count: 2 },
]);
assert.equal(groupMessages(['C:/a: could not read', 'C:/a: could not write']).length, 2);
for (const [a, b] of [['C:\\a\\x.json', 'C:\\a\\y.json'], ['/home/a/x.json', '/home/a/y.json']]) {
  const denied = (path) => `Could not copy: Permission denied: ${path}`;
  assert.deepEqual(groupMessages([denied(a), denied(b)]), [{ text: denied(a), count: 2 }]);
}
assert.deepEqual(groupMessages([]), []);

// Undo, run for real from app.js with the app around it stubbed out.
const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const app = read('../src/renderer/app.js');
const flow = app.slice(app.indexOf('const movePause ='), app.indexOf("moveDialog.addEventListener('cancel'"));
function undoHarness({ blockers = [], result = { ok: true, items: [] } } = {}) {
  const calls = { moves: [], saved: [], recorded: [], steps: [], offers: [] };
  const item = (id, kind, name) => [id, { id, kind, name, description: '' }];
  const context = vm.createContext({
    closePlan, expandHome, ownerMoves, reviewModel, runOutcome, setTimeout,
    move: null, projectBusy: false, projectSignature: '',
    moveDialog: { open: false, showModal() { this.open = true; } },
    projectModel: { items: new Map([item('workspace:app', 'workspace', 'App'), item('group:deploys', 'group', 'Deploys')]) },
    t: (key) => key,
    moveChats: () => [],
    drawMove: () => {},
    refreshAfterProjectChange: async () => {},
    projectUndo: (message, undo) => calls.offers.push({ message, undo }),
    setProjectMeta: async (target, name, description, folder) => calls.saved.push([target.id, folder]),
    deck: {
      recordFolderMove: async (from, to) => calls.recorded.push([from, to]),
      moveFolder: async (from, to, options = {}) => {
        calls.moves.push([from, to, Boolean(options.dryRun), [...options.closeApps ?? []]]);
        calls.steps.push(vm.runInContext('move.steps[move.at]', context));
        return options.dryRun ? { from, to, blockers } : result;
      },
    },
  });
  vm.runInContext(flow, context);
  const done = {
    id: 'workspace:app', name: 'App', rename: false, home: 'C:/Users/a', from: 'C:/Work/App', to: 'D:/App', approved: ['Editor'],
    owners: [{ id: 'workspace:app', previous: null, folder: 'D:/App' }, { id: 'group:deploys', previous: 'C:/Work/App/Deploys', folder: 'D:/App/Deploys' }],
  };
  return { calls, context, done };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));

{
  const { calls, context, done } = undoHarness({ blockers: [{ app: 'Editor', pid: 7 }] });
  context.startFolderUndo(done);
  assert.equal(context.moveDialog.open, true);
  assert.equal(context.move.phase, 'progress', 'undo goes straight to progress, with no review');
  assert.deepEqual([...context.move.steps], ['undo-chats', 'undo-restore', 'undo-move', 'undo-reopen']);
  await settle();
  assert.equal(context.move.phase, 'undone');
  assert.deepEqual(calls.moves, [['D:/App', 'C:/Work/App', true, []], ['D:/App', 'C:/Work/App', false, [7]]]);
  assert.deepEqual(calls.steps, ['undo-restore', 'undo-move']);
  assert.deepEqual(calls.recorded, [['D:/App', 'C:/Work/App']]);
  assert.deepEqual(calls.saved, [['workspace:app', null], ['group:deploys', 'C:/Work/App/Deploys']]);
  assert.equal(context.move.to, 'C:/Work/App');
}
{
  const { calls, context, done } = undoHarness({ blockers: [{ app: 'Rider', pid: 9 }] });
  context.startFolderUndo(done);
  await settle();
  assert.equal(context.move.phase, 'failed', 'an app the move never closed stops the undo');
  assert.equal(context.move.outcome.error, 'move.error.undo-apps');
  assert.equal(calls.moves.some(([, , dry]) => !dry), false);
  assert.deepEqual(calls.saved, []);
}
{
  const { calls, context, done } = undoHarness({ result: { ok: false, rolled_back: true, items: [] } });
  context.startFolderUndo(done);
  await settle();
  assert.equal(context.move.phase, 'failed');
  assert.deepEqual(calls.saved, []);
}
{
  const { calls, context, done } = undoHarness();
  context.projectBusy = true;
  context.startFolderUndo(done);
  assert.equal(context.move, null);
  assert.equal(calls.offers[0].message, 'move.bar.moved');
  context.projectBusy = false;
  calls.offers[0].undo();
  assert.equal(context.move.phase, 'progress', 'Undo in the bar starts the reverse move');
  await settle();
  assert.equal(context.move.phase, 'undone');
}

// Export first and Import chats… reach their commands, from the review and the failure view.
const bridge = read('../src-tauri/src/deck.js');
const main = read('../src-tauri/src/main.rs');
assert.match(bridge, /exportChats: \(from, date\) => invoke\('chats:export'/);
assert.match(bridge, /importChats: \(\) => invoke\('chats:import'\)/);
assert.match(main, /chats_export::chats_export,/);
assert.match(main, /chats_export::chats_import,/);
assert.match(app, /deck\.exportChats\(state\.from, date\)/);
assert.match(app, /await deck\.importChats\(\)/);
assert.match(app, /if \(move\.phase === 'result'\) return \[moveButton\('undo', t\('common\.undo'\), \(\) => startFolderUndo\(move\.undoable\)/);
assert.match(app, /if \(move\?\.phase === 'result' && move\.undoable\) offerFolderUndo\(move\.undoable\);/);
const view = (start, end) => app.slice(app.indexOf(start), app.indexOf(end));
for (const source of [view('function moveReview()', 'function moveWhere()'), view('function moveResult()', 'function moveButton(')]) {
  assert.match(source, /moveFileButton\('import', t\('move\.import'\), importMoveChats/);
}
assert.match(view('function moveReview()', 'function moveWhere()'), /moveFileButton\('export', t\('move\.export'\), exportMoveChats/);

console.log('move folder check ok');
