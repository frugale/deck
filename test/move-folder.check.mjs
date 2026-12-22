import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { cleanPath } from '../src/renderer/projects.mjs';
import { deckAccount, expandHome, groupMessages, moveGroupOptions, moveGroupTree, rebase, under } from '../src/renderer/move-folder.mjs';

// The fields Rust adds to each answer (folder_move/view.rs, tested there).
const reviewed = (dry) => ({ ...dry, review: {
  from: dry.from ?? '', to: dry.to ?? '', backup: '', destination: dry.destination ?? null, groupFolders: dry.group_folders ?? {},
  rewrites: [], chats: [], blockers: dry.blockers ?? [], notes: [],
} });
const finished = (result, review, owners) => ({
  status: 'finished', from: result.from ?? review.from, to: result.to ?? review.to, review, owners, saveError: result.saveError ?? null,
  outcome: {
    ok: result.ok === true, rolledBack: result.rolled_back === true, app: '', error: '', restored: [], skipped: [], notes: [], backup: '',
  },
});

assert.equal(deckAccount([{ id: 'main', configDir: 'C:\\Users\\a\\.claude' }, { id: '5x', configDir: 'C:\\Users\\a\\.claude-claude-5x' }], '.claude-claude-5x').id, '5x');
assert.equal(deckAccount([], '.claude'), null);
assert.equal(deckAccount([{ id: 'main', configDir: 'C:\\Users\\a\\.claude' }, { id: 'work', configDir: 'C:\\x' }], 'work').id, 'work');
const home = { id: 'personal', name: 'Personal', configDir: 'C:\\Users\\a\\.claude\\' };
assert.equal(deckAccount([{ id: 'main', configDir: 'C:\\elsewhere' }, home], 'main'), home);
assert.equal(deckAccount([{ id: 'main', name: 'Renamed' }], 'main').name, 'Renamed');
assert.equal(deckAccount([{ id: 'x', name: 'Main', configDir: 'C:\\x' }], 'main'), null);
assert.equal(deckAccount([home], '.claude'), home);
assert.equal(deckAccount([home], null), null);

assert.equal(under('C:/Work/App/src', 'c:\\work\\app'), true);
assert.equal(under('C:/Work/App2', 'C:/Work/App'), false);
assert.equal(under('', 'C:/Work'), false);
assert.equal(rebase('C:\\Work\\App\\src', 'c:/work/app', 'D:/New'), 'D:/New/src');
assert.equal(rebase('C:/Other', 'C:/Work', 'D:/New'), 'C:/Other');
assert.equal(expandHome('~/Code', 'C:/Users/a'), 'C:/Users/a/Code');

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
const view = (start, end) => app.slice(app.indexOf(start), app.indexOf(end));
const optionsSource = view('const moveConflictModes', 'async function checkFolderMove');
const checkSource = view('async function checkFolderMove', 'function moveTarget');
const flow = optionsSource + view('const movePause =', "moveDialog.addEventListener('cancel'");
const stepSource = view("window.__TAURI__.event.listen('projects:move-step'", 'function moveChats');
const chatSource = view('function startChat(', 'const sessionsById') + view('function restoreTabPosition(', '// Tabs that come back');
function moveHarness({ reply, result = { ok: true }, owners = [], openChats = [] } = {}) {
  const calls = { moves: [], steps: [], offers: [], opened: [] };
  const chats = new Map(openChats.map((chat) => [chat.id, { ...chat, state: 'running' }]));
  const projectStarts = new Map(openChats.filter((chat) => !chat.messaged).map(({ id, cwd }) => [id, { cwd }]));
  const item = (id, kind, name) => [id, { id, kind, name, description: 'Keep this local', path: 'C:/Work/App', folder: null }];
  let emitStep;
  const context = vm.createContext({
    moveGroupOptions, setTimeout, rebase, expandHome, chats, projectStarts,
    $: () => ({ append() {} }),
    tabOrder: () => [...chats.keys()],
    tabElement: () => ({
      before() {},
      classList: { toggle(_name, pinned) { this.pinned = pinned; } },
    }),
    chatPlace: ({ group, space }) => ({ group, space }),
    closeChat: async (id) => chats.delete(id),
    openChat: async ({ tab, ...chat }) => {
      calls.opened.push({ ...chat, pinned: tab.classList.pinned });
      chats.set(chat.id, { ...chat, state: 'running', pinned: tab.classList.pinned, tab });
      return { ok: true };
    },
    window: { __TAURI__: { event: { listen: (event, callback) => {
      assert.equal(event, 'projects:move-step');
      emitStep = (step) => callback({ payload: [step] });
    } } } },
    move: null, projectBusy: false, projectSignature: '',
    moveDialog: { open: false, showModal() { this.open = true; } },
    projectModel: { items: new Map([
      item('workspace:app', 'workspace', 'App'), item('group:deploys', 'group', 'Deploys'), item('chat:one', 'chat', 'Chat'),
    ]) },
    t: (key) => key,
    moveChats: () => [...chats.values()],
    drawMove: () => {
      const step = vm.runInContext('move.steps?.[move.at]', context);
      if (step === 'apps') calls.steps.push(step);
    },
    refreshAfterProjectChange: async () => {},
    projectUndo: (message, undo) => calls.offers.push({ message, undo }),
    deck: {
      kill: (id) => { chats.get(id).state = 'exited'; },
      getAllSessions: async () => [],
      debugLog: () => {},
      runFolderMove: async (request) => {
        calls.moves.push(JSON.parse(JSON.stringify(request)));
        const step = () => vm.runInContext('move.steps[move.at]', context);
        calls.steps.push(step());
        if (reply) return reply;
        emitStep(request.undo ? 'undo-move' : 'run');
        calls.steps.push(step());
        if (result.ok) {
          emitStep(request.undo ? 'undo-reopen' : 'save');
          calls.steps.push(step());
        }
        const review = reviewed({ from: request.from, to: request.to, ...result }).review;
        return finished(result, review, request.undo ?? owners);
      },
    },
  });
  vm.runInContext(flow + stepSource + chatSource, context);
  const done = {
    id: 'workspace:app', name: 'App', rename: false, home: 'C:/Users/a', from: 'C:/Work/App', to: 'D:/App', approved: ['Editor'],
    owners: [{ id: 'workspace:app', previous: null, folder: 'D:/App' }, { id: 'group:deploys', previous: 'C:/Work/App/Deploys', folder: 'D:/App/Deploys' }],
  };
  return { calls, context, done };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));

{
  const { calls, context, done } = moveHarness();
  context.startFolderUndo(done);
  assert.equal(context.moveDialog.open, true);
  assert.equal(context.move.phase, 'progress', 'undo goes straight to progress, with no review');
  assert.deepEqual([...context.move.steps], ['undo-chats', 'undo-restore', 'undo-move', 'undo-reopen']);
  await settle();
  assert.equal(context.move.phase, 'undone');
  assert.deepEqual(calls.moves, [{
    from: 'D:/App', to: 'C:/Work/App', conflict: null, groupFolders: null,
    owners: [], reopen: true, approved: ['Editor'], reviewed: null, undo: done.owners, chatFolders: [],
  }]);
  assert.deepEqual(calls.steps, ['undo-restore', 'undo-move', 'undo-reopen']);
  assert.equal(context.move.to, 'C:/Work/App');
}
{
  const { calls, context, done } = moveHarness({ reply: { status: 'unapproved', apps: ['Rider'], allHavePids: true } });
  context.startFolderUndo(done);
  await settle();
  assert.equal(context.move.phase, 'failed', 'an app the move never closed stops the undo');
  assert.equal(context.move.outcome.error, 'move.error.undo-apps');
  assert.deepEqual(calls.steps, ['undo-restore']);
}
{
  const { calls, context, done } = moveHarness({ result: { ok: false, rolled_back: true } });
  context.startFolderUndo(done);
  await settle();
  assert.equal(context.move.phase, 'failed');
  assert.equal(context.move.outcome.rolledBack, true);
  assert.deepEqual(calls.steps, ['undo-restore', 'undo-move']);
}
{
  const { calls, context, done } = moveHarness();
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
for (const source of [view('function moveReview()', 'function moveWhere()'), view('function moveResult()', 'function moveButton(')]) {
  assert.match(source, /moveFileButton\('import', t\('move\.import'\), importMoveChats/);
}
assert.match(view('function moveReview()', 'function moveWhere()'), /moveFileButton\('export', t\('move\.export'\), exportMoveChats/);

const from = 'C:/Work/App';
const to = 'D:/App';
const workspace = {
  id: 'workspace:app', name: 'App', kind: 'workspace', path: from, children: [
    { name: 'Team', kind: 'group', path: from, children: [
      { name: 'Web', kind: 'group', path: from, children: [{ kind: 'chat' }] },
    ] },
    { name: 'External', kind: 'group', folder: 'E:/External', path: 'E:/External', children: [
      { name: 'Inherited external', kind: 'group', path: 'E:/External' },
    ] },
    { kind: 'chat' },
  ],
};
const selected = new Set(['Team', 'Web', 'External', 'Inherited external']);
const groups = { workspace: 'App', groups: ['Team', 'Web'], moveFiles: true };
assert.deepEqual(moveGroupOptions(workspace, selected, true), groups);
assert.deepEqual(moveGroupOptions(workspace, selected, false), { ...groups, moveFiles: false });
assert.equal(moveGroupOptions(workspace, new Set(['External']), false), null);
assert.equal(moveGroupOptions(workspace.children[1], selected, false), null);
const tree = moveGroupTree(workspace, from, to, '', selected, { Web: 'D:/App/Team/Web (2)' });
assert.deepEqual(tree.eligible, ['Team', 'Web']);
assert.equal(tree.root.count, 2);
assert.equal(tree.root.loose, 1);
assert.equal(tree.root.groups[0].candidate, 'D:/App/Team');
assert.equal(tree.root.groups[0].groups[0].candidate, 'D:/App/Team/Web');
assert.equal(tree.root.groups[0].groups[0].path, 'D:/App/Team/Web (2)');
assert.equal(tree.root.groups[1].groups[0].path, 'E:/External');
const destination = {
  path: to, files: 37, folders: 4,
  merge: { to, files_clashing: 2, backup: true },
  replace: { to, files_clashing: 2, files_replaced: 37, backup: true },
  separate: { to: to + '/App (2)', files_clashing: 0, backup: false },
};
const checkCalls = [];
const state = { item: workspace, from, to, step: 1, check: 0, conflict: null, groups: selected, moveGroupFiles: true };
const checks = vm.createContext({
  move: state, moveInputError: () => '', paintMoveCheck: () => {}, t: (key) => key, moveGroupOptions,
  deck: { checkFolderMove: async (from, to, options) => {
    checkCalls.push(JSON.parse(JSON.stringify(options)));
    const conflict = options.conflict ?? 'merge';
    const model = reviewed({ from, to: destination[conflict].to, destination }).review;
    return { destination, conflict, model, error: null, checkError: null, destinationChanged: false, backToDestination: false, approved: ['Editor'] };
  } },
});
vm.runInContext(optionsSource + checkSource, checks);
await checks.checkFolderMove();
assert.equal(state.conflict, 'merge');
assert.deepEqual([...state.approved], ['Editor']);
assert.deepEqual(checkCalls, [{ conflict: null, groupFolders: null, reviewing: false }]);

for (const conflict of ['merge', 'replace', 'separate']) {
  const target = destination[conflict].to;
  state.conflict = conflict;
  state.step = 3;
  await checks.checkFolderMove();
  assert.deepEqual(checkCalls.at(-1), { conflict, groupFolders: groups, reviewing: true });
  assert.equal(state.model.to, target);
  assert.equal(state.model.destination[conflict].backup, conflict !== 'separate');

  const dry = { from, to: target, destination, group_folders: { Team: target + '/Team' } };
  const owners = [{ id: 'workspace:app', previous: null, folder: target }];
  const { context, calls } = moveHarness({ result: { ok: true, ...dry }, owners });
  context.move = { ...state, phase: 'review', model: reviewed(dry).review, approved: new Set(['Editor']), reopen: true };
  await context.runFolderMove();
  assert.equal(context.move.phase, 'result');
  assert.deepEqual(calls.moves, [{
    from, to, conflict, groupFolders: groups, reopen: true, approved: ['Editor'], undo: null, chatFolders: [],
    reviewed: { destination, to: target, groupFolders: dry.group_folders },
    owners: [
      { id: 'workspace:app', kind: 'workspace', name: 'App', path: from, folder: null },
      { id: 'group:deploys', kind: 'group', name: 'Deploys', path: from, folder: null },
    ],
  }]);
  assert.deepEqual(calls.steps, ['chats', 'run', 'save']);
  assert.equal(context.move.undoable.to, target);
  context.startFolderUndo(context.move.undoable);
  await settle();
  assert.deepEqual(calls.moves[1], {
    from: target, to: from, conflict: null, groupFolders: null, reopen: true, approved: ['Editor'],
    reviewed: null, undo: owners, owners: [], chatFolders: [],
  });
}

const fresh = reviewed({ from, to, blockers: [{ app: 'Rider', pid: 9 }] }).review;
async function runReview(options, model = fresh) {
  const { context, calls } = moveHarness(options);
  context.move = { ...state, phase: 'review', model, home: 'C:/Users/a', approved: new Set(['Editor']), wait: new Set(), own: new Set(), reopen: true };
  await context.runFolderMove();
  assert.equal(calls.moves.length, 1);
  return { move: context.move, calls, context };
}
{
  const { move, calls } = await runReview({ reply: { status: 'destinationChanged', destination } });
  assert.equal(move.phase, 'review');
  assert.equal(move.step, 1);
  assert.equal(move.destination, destination);
  assert.equal(move.model, null);
  assert.equal(move.error, 'move.destination.changed');
  assert.deepEqual(calls.steps, ['chats']);
}
for (const allHavePids of [true, false]) {
  const { move, calls } = await runReview({ reply: { status: 'unapproved', review: fresh, apps: ['Rider'], allHavePids } });
  assert.equal(move.phase, 'review');
  assert.equal(move.step, 3);
  assert.equal(move.model, fresh);
  assert.equal(move.notice, allHavePids ? 'move.apps.new' : '');
  assert.deepEqual(calls.steps, ['chats']);
}
for (const unknown of [false, true]) {
  const { move } = await runReview({ reply: { status: 'error', error: 'Move failed', unknown } });
  assert.equal(move.phase, 'failed');
  assert.equal(move.outcome.error, 'Move failed');
  assert.equal(move.outcome.unknown, unknown);
}
{
  const { move, calls } = await runReview({ result: { ok: true, saveError: 'Database locked' } });
  assert.equal(move.phase, 'result');
  assert.equal(move.warning, 'move.error.deck');
  assert.deepEqual(calls.steps, ['chats', 'apps', 'run', 'save']);
}
{
  const { move, calls } = await runReview({ result: { ok: false, rolled_back: true } });
  assert.equal(move.phase, 'failed');
  assert.equal(move.outcome.rolledBack, true);
  assert.deepEqual(calls.steps, ['chats', 'apps', 'run']);
}

const draft = { id: 'empty', cwd: 'C:\\Work\\App\\src', name: 'Draft', group: 'Deploys', space: 'App', pinned: true };
const { move: moved, calls: movedCalls, context: movedContext } = await runReview({ openChats: [draft] });
assert.deepEqual(movedCalls.moves[0].chatFolders, [draft.cwd]);
assert.deepEqual(movedCalls.opened, [{ ...draft, cwd: 'D:/App/src', resume: false }]);
assert.equal(moved.reopened, 1);
assert.equal(moved.warning, '');
assert.equal(movedContext.projectStarts.get(draft.id).cwd, 'D:/App/src');
movedContext.startFolderUndo(moved.undoable);
await settle();
assert.equal(movedContext.move.phase, 'undone');
assert.deepEqual(movedCalls.opened.at(-1), { ...draft, cwd: 'C:/Work/App/src', resume: false });
assert.equal(movedContext.move.warning, '');

for (const result of [{ ok: false }, { ok: false, rolled_back: true }]) {
  const { move, calls } = await runReview({ openChats: [draft], result });
  assert.equal(move.phase, 'failed');
  assert.deepEqual(calls.opened, [{ ...draft, resume: false }]);
  assert.equal(move.warning, '');
}
{
  const { move, calls } = await runReview({ openChats: [{ ...draft, messaged: true }] });
  assert.deepEqual(calls.opened, []);
  assert.equal(move.warning, 'move.error.reopen');
}

assert.match(bridge, /runFolderMove: \(movement\) => invoke\('projects:move-run', \{ movement \}\)/);
assert.match(main, /projects_move::projects_move_run,/);
assert.match(view('function moveGroups()', 'function moveSection('), /for \(const value of \['empty', 'files'\]\)/);
assert.match(view('function moveFooter()', 'function moveTitle()'), /if \(move\.step === 3\) checkFolderMove\(\);/);
assert.match(view('function drawMove(', 'const movePause'), /move\.step === 2 \? moveGroups\(\) : moveReview\(\)/);

console.log('move folder check ok');

// A pasted or browsed destination is a single edit: it is checked itself, not the folder it replaced.
{
  const where = view('function moveWhere()', 'input.oninput = update;');
  const context = vm.createContext({
    cleanPath: (path) => path, clearTimeout: () => {}, setTimeout: () => 1, paintMoveCheck: () => {},
    input: { value: 'D:/New' }, move: { from: 'C:/Old', to: 'C:/Old', check: 0 },
    moveInputError: () => context.move.to === context.move.from ? 'same' : '',
  });
  vm.runInContext(where.slice(where.indexOf('const update = ')) + 'update();', context);
  assert.equal(context.move.to, 'D:/New');
  assert.equal(context.move.error, '');
  assert.equal(context.move.loading, true);
}
