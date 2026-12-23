import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { cleanPath, ownsFolder, pathError } from '../src/renderer/projects.mjs';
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
  const item = (id, kind, name) => [id, { id, kind, name, description: 'Keep this local', path: 'C:/Work/App', folder: null, chatFolder: kind === 'workspace' ? 'C:/Work/App' : undefined }];
  let emitStep;
  const context = vm.createContext({
    moveGroupOptions, setTimeout, clearTimeout, rebase, expandHome, chats, projectStarts,
    projectOwnsFolder: (item) => ownsFolder(item, 'C:/Projects'),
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
  assert.match(source, /moveFileButton\('import', t\('move\.import(\.button)?'\), importMoveChats/);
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
const goSource = view('function goMoveStep(', 'function moveStepper()');
const answer = (from, options, extra = {}) => {
  const conflict = options.conflict ?? 'merge';
  const model = reviewed({ from, to: destination[conflict].to, destination }).review;
  return { destination, conflict, model, error: null, checkError: null, destinationChanged: false,
    backToDestination: false, cancelled: false, approved: ['Editor'], ...extra };
};
function checkHarness(start = {}) {
  const calls = { destinations: [], checks: [], draws: 0, painted: 0 };
  const replies = { destination: async () => ({ destination, conflict: 'merge', error: null }),
    check: async (options) => answer(from, options) };
  const state = { item: workspace, from, to, phase: 'review', step: 1, seen: 1, check: 0, request: 0, valid: false,
    conflict: null, groups: selected, moveGroupFiles: true, model: null, checking: false, reviewKey: null, warmed: null,
    fresh: false, ...start };
  let progress;
  const context = vm.createContext({
    move: state, moveInputError: () => '', paintMoveCheck: () => {}, drawMove: () => calls.draws++,
    paintMoveProgress: () => calls.painted++, t: (key) => key, moveGroupOptions, setTimeout, clearTimeout,
    window: { __TAURI__: { event: { listen: (event, callback) => {
      assert.equal(event, 'projects:check-progress');
      progress = (payload) => callback({ payload: [payload] });
    } } } },
    deck: {
      checkMoveDestination: async (...args) => {
        calls.destinations.push(args);
        return replies.destination();
      },
      checkFolderMove: async (_from, _to, options) => {
        calls.checks.push(JSON.parse(JSON.stringify(options)));
        return replies.check(options);
      },
    },
  });
  vm.runInContext(optionsSource + checkSource + goSource, context);
  return { calls, context, replies, state, emit: (payload) => progress(payload) };
}

const { context: checks, state, calls: { checks: checkCalls, destinations } } = checkHarness();
await checks.checkFolderMove();
assert.equal(state.conflict, 'merge');
assert.equal(state.valid, true);
assert.equal(state.model, null, 'step 1 only looks at the destination');
assert.deepEqual(destinations, [[from, to, null]]);
assert.deepEqual(checkCalls, [{ conflict: 'merge', groupFolders: null, reviewing: false, check: 1, fresh: false }],
  'a valid destination warms the scan up in the background');
await checks.checkFolderMove();
assert.equal(checkCalls.length, 1, 'the same folder is warmed once');

for (const conflict of ['merge', 'replace', 'separate']) {
  const target = destination[conflict].to;
  state.conflict = conflict;
  state.step = 3;
  await checks.checkFolderMove();
  assert.deepEqual(checkCalls.at(-1), { conflict, groupFolders: groups, reviewing: true, check: state.check, fresh: false });
  assert.deepEqual([...state.approved], ['Editor']);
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
      { id: 'workspace:app', kind: 'workspace', name: 'App', path: from, folder: null, fromChats: true },
      { id: 'group:deploys', kind: 'group', name: 'Deploys', path: from, folder: null, fromChats: false },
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
  assert.equal(move.step, 5);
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
assert.match(view('function moveGroups()', 'function moveChatList()'), /\['stay', t\('move\.groups\.start-empty'\)\], \['move', t\('move\.groups\.move-files'\)\]/);
assert.match(view('function moveFooter()', 'function moveTitle()'), /if \(move\.step < 5\)/);
assert.match(view('function drawMove(', 'const movePause'), /move\.step === 2 \? moveGroups\(\) : moveChecked\(\)/);
assert.match(view('function moveChecked()', 'function moveConflicts()'), /move\.step === 3 \? moveChatStep\(\) : move\.step === 4 \? moveChanges\(\) : moveReview\(\)/);
assert.deepEqual([...view('function moveStepper()', 'function moveTree(').match(/const keys = \[(.*)\];/)[1].matchAll(/'([^']+)'/g)].map((match) => match[1]),
  ['move.destination', 'move.groups', 'move.tab.chats', 'move.tab.changes', 'move.step.review']);
assert.match(bridge, /checkMoveDestination: \(from, to, conflict\) => invoke\('projects:move-destination', \{ from, to, conflict \}\)/);
assert.match(bridge, /invoke\('projects:move-check', \{ from, to, conflict, groupFolders, reviewing, check, fresh \}\)/);
assert.match(bridge, /cancelFolderMove: \(\) => invoke\('projects:move-cancel'\)/);

const deferred = () => {
  let resolve;
  const promise = new Promise((done) => { resolve = done; });
  return { promise, resolve };
};

// A destination with an error is not warmed up and keeps Next off; the warm-up's own errors stay silent.
{
  const { calls, context, replies, state } = checkHarness();
  replies.destination = async () => ({ destination: null, conflict: null, error: 'No such drive' });
  await context.checkFolderMove();
  assert.equal(state.valid, false);
  assert.equal(state.error, 'No such drive');
  assert.equal(calls.checks.length, 0);
  replies.destination = async () => ({ destination, conflict: 'merge', error: null });
  replies.check = async () => { throw 'scan failed'; };
  await context.checkFolderMove();
  await settle();
  assert.equal(calls.checks.length, 1);
  assert.equal(state.valid, true);
  assert.equal(state.error, '');
}

// Steps 3 to 5 share one check; other options check again; an explicit retry scans again.
{
  const { calls, context, state } = checkHarness({ valid: true, groups: new Set(selected) });
  context.goMoveStep(3);
  await settle();
  const first = state.model;
  assert.ok(first);
  for (const step of [4, 5, 3, 2, 1, 3, 5]) context.goMoveStep(step);
  await settle();
  assert.equal(calls.checks.filter((call) => call.reviewing).length, 1, 'nothing changed, so nothing is checked again');
  assert.equal(state.model, first);
  context.goMoveStep(2);
  state.groups = new Set(['Team']);
  context.goMoveStep(5);
  await settle();
  assert.equal(calls.checks.filter((call) => call.reviewing).length, 2, 'other groups are checked again');
  await context.checkFolderMove({ fresh: true });
  assert.equal(calls.checks.at(-1).fresh, true);
  assert.equal(state.seen, 5);
}

// A failed check waits for Check again, or for a return from an earlier step.
{
  const { calls, context, replies, state } = checkHarness({ valid: true });
  replies.check = async () => { throw 'disk'; };
  context.goMoveStep(3);
  await settle();
  context.goMoveStep(4);
  context.goMoveStep(5);
  assert.equal(calls.checks.length, 1);
  assert.equal(state.reviewError, 'move.error.check');
  context.goMoveStep(2);
  context.goMoveStep(3);
  assert.equal(calls.checks.length, 2);
}

// Only the current check counts: late, cancelled and foreign answers change nothing.
{
  const { context, replies, state, emit, calls } = checkHarness({ valid: true });
  const [late, current] = [deferred(), deferred()];
  replies.check = () => late.promise;
  context.goMoveStep(3);
  const old = state.check;
  replies.check = () => current.promise;
  const running = context.checkFolderMove({ fresh: true });
  assert.ok(state.check > old, 'check numbers keep growing');
  late.resolve(answer(from, {}));
  await settle();
  assert.equal(state.model, null);
  assert.equal(state.checking, true);

  emit({ check: old, stage: 'apps', done: 1, total: 2, percent: 90 });
  assert.equal(state.progress.percent, 0, 'progress for another check is ignored');
  emit({ check: state.check, stage: 'chats', done: 3, total: 9, percent: 40 });
  emit({ check: state.check, stage: 'chats', done: 4, total: 9, percent: 30 });
  assert.equal(state.progress.percent, 40, 'percent never goes back');
  assert.equal(state.progress.counts.chats.done, 4);
  assert.equal(calls.painted, 2);

  current.resolve(answer(from, {}, { cancelled: true }));
  await running;
  assert.equal(state.model, null, 'a cancelled result is ignored');

  const last = state.check;
  context.move = { ...state, check: 0, step: 3 };
  replies.check = async (options) => answer(from, options);
  await context.checkFolderMove();
  assert.ok(context.move.check > last, 'and across dialogs');
}

// A review that blames the destination goes back to step 1 with its message.
{
  const { context, replies, state } = checkHarness({ valid: true });
  replies.check = async (options) => answer(from, options, { model: null, error: 'Inside the folder', backToDestination: true });
  context.goMoveStep(5);
  await settle();
  assert.equal(state.step, 1);
  assert.equal(state.valid, false);
  assert.equal(state.error, 'Inside the folder');
  assert.equal(state.reviewKey, null);
}

// A locked folder is a note while Deck chats are open there, and an error without them.
function footer(blockers, open) {
  const context = vm.createContext({
    move: { phase: 'review', step: 5, seen: 5, valid: true, model: { blockers }, approved: new Set(), wait: new Set(), rename: false, filing: null },
    moveChats: () => open, t: (key) => key, goMoveStep: () => {}, runFolderMove: () => {}, moveDialog: { close() {} },
    moveButton: (act, label, _handler, _class, disabled = false) => ({ act, label, disabled }),
  });
  vm.runInContext(view('function moveTarget()', 'function paintMoveCheck()') + view('function moveFooter()', 'function moveTitle()'), context);
  const go = context.moveFooter().find((button) => button.act === 'go');
  return { use: context.moveFolderUse(), why: context.moveBlockedText(), go };
}
{
  const lock = [{ app: 'Locked', pid: null, lock: true }];
  const noted = footer(lock, [{ id: 'one' }]);
  assert.equal(noted.use.lockNote, true);
  assert.equal(noted.use.lockError, false);
  assert.equal(noted.go.disabled, false);
  assert.equal(noted.why, '');
  const stopped = footer(lock, []);
  assert.equal(stopped.use.lockError, true);
  assert.equal(stopped.use.lockNote, false);
  assert.equal(stopped.go.disabled, true);
  assert.equal(stopped.why, 'move.blocked.lock');
  const app = footer([{ app: 'Rider', pid: 9 }], [{ id: 'one' }]);
  assert.equal(app.go.disabled, true);
  assert.equal(app.why, 'move.blocked.apps');
  assert.equal(app.go.label, 'move.move-close');
}
{
  const locked = reviewed({ from, to, blockers: [{ app: 'Locked', pid: null }] }).review;
  locked.blockers[0].lock = true;
  const { move } = await runReview({ openChats: [draft], reply: { status: 'unapproved', review: locked, apps: [], allHavePids: false } });
  assert.equal(move.notice, 'move.locked', 'a lock found with the chats closed is not put down to them');
}

// Closing without moving cancels the check.
for (const [phase, cancels] of [['review', 1], ['result', 0], ['failed', 0]]) {
  let close;
  let cancelled = 0;
  const context = vm.createContext({
    move: { phase }, clearTimeout, projectsVisible: () => false, offerFolderUndo: () => {},
    deck: { cancelFolderMove: async () => { cancelled++; } },
    moveDialog: { addEventListener: (_event, listener) => { close = listener; }, replaceChildren() {} },
  });
  vm.runInContext(view("moveDialog.addEventListener('close'", '// A group without a folder'), context);
  close();
  assert.equal(cancelled, cancels, phase);
}

// A pasted or browsed destination is a single edit: it is checked itself, not the folder it replaced.
{
  const where = view('function moveWhere()', 'input.oninput = update;');
  const context = vm.createContext({
    cleanPath: (path) => path, clearTimeout: () => {}, setTimeout: () => 1, paintMoveCheck: () => {},
    input: { value: 'D:/New' }, move: { from: 'C:/Old', to: 'C:/Old', request: 0 }, dropMoveReview: () => {},
    moveInputError: () => context.move.to === context.move.from ? 'same' : '',
  });
  vm.runInContext(where.slice(where.indexOf('const update = ')) + 'update();', context);
  assert.equal(context.move.to, 'D:/New');
  assert.equal(context.move.error, '');
  assert.equal(context.move.loading, true);
}

// A protected folder: its reason, no Retry, and an action that only saves the new folder.
{
  const saved = [];
  let closed = 0;
  let answered = { destination: null, conflict: null, error: null, protected: 'data' };
  const element = (_tag, _class, text) => ({ text });
  const context = vm.createContext({
    move: { id: 'workspace:app', item: workspace, name: 'App', from: 'C:/Users/a/.frugale', to: 'C:/Users/a/.frugale', home: 'C:/Users/a',
      step: 1, request: 0, edited: false, error: '', conflict: null, protected: null, warmed: null },
    cleanPath, expandHome, under, pathError, setTimeout, clearTimeout, moveChecks: 0,
    t: (key) => key, node: element, icon: (name) => ({ name }), checkFolderMove: () => {}, projectBusy: false,
    projectButton: (label) => ({ text: label }), moveButton: (act, label, handler, _class, disabled = false) => ({ act, label, handler, disabled }),
    paintMoveCheck: () => {}, moveDialog: { close: () => closed++ }, projectModel: { items: new Map() },
    runProjectAction: (action) => action(),
    changeProject: (message, writes) => saved.push([message, structuredClone(writes())]),
    deck: { checkMoveDestination: async () => answered, checkFolderMove: async () => assert.fail('nothing is scanned') },
  });
  vm.runInContext(view('function projectMetaWrite(', 'async function saveProjectDetails(')
    + view('function moveInputError()', 'const moveConflictModes')
    + view('async function checkMoveDestination', '// Only fills') + view('function moveAdvance()', 'function moveEntity()'), context);
  const state = context.move;
  const texts = () => [...context.moveValidity()].map((part) => part.text).filter(Boolean);
  const check = async (to) => {
    Object.assign(state, { to, edited: true });
    state.error = context.moveInputError();
    if (!state.error) await context.checkMoveDestination(state);
  };

  await context.checkMoveDestination(state);
  Object.assign(state, { error: context.moveInputError() });
  assert.equal(state.protected, 'data');
  assert.deepEqual(texts(), ['move.protected.data'], 'the reason shows before a folder is typed');
  assert.equal(context.moveAdvance().disabled, true, 'the current folder is not another one');

  await check('D:/New');
  assert.equal(state.valid, false, 'the move steps stay closed');
  assert.deepEqual(texts(), ['move.protected.data']);
  const use = context.moveAdvance();
  assert.equal(use.label, 'move.protected.use');
  assert.equal(use.disabled, false);

  await check('C:/Users/a/.frugale/deck/Projects/x');
  assert.equal(state.error, '', 'a folder inside a protected one is up to the backend');

  answered = { ...answered, error: 'this is a file, not a folder: D:/file' };
  await check('D:/file');
  assert.deepEqual(texts(), ['this is a file, not a folder: D:/file'], 'the reason, and no Retry');
  assert.equal(context.moveAdvance().disabled, true);

  state.to = 'D:/New';
  state.error = '';
  await context.useMoveFolder();
  assert.equal(closed, 1);
  assert.deepEqual(saved, [['projects.folder-updated', [{
    write: 'projects_meta_set', kind: 'workspace', name: 'App', description: workspace.description,
    folder: 'D:/New', position: workspace.position ?? null,
  }]]]);
}

// Steps 4 and 5 show the engine's file count, and nothing when there is none.
{
  const context = vm.createContext({ move: { model: {} }, currentLanguage: () => 'en-US', tp: (key, _count, vars) => `${key} ${vars.count}` });
  vm.runInContext(view('const moveFileCount', '// Step 4:'), context);
  const shown = (sourceFiles) => {
    context.move.model = { sourceFiles };
    return vm.runInContext("moveFileCount('move.files')", context);
  };
  assert.equal(shown(undefined), '');
  assert.equal(shown(null), '');
  assert.equal(shown(0), 'move.files 0');
  assert.equal(shown(1234), 'move.files 1,234');
  assert.match(view('function moveChanges()', '// Export first'), /moveFileCount\('move\.files'\)/);
  assert.match(view('function moveReview()', 'const moveStages'), /moveFileCount\('move\.review\.files'\)/);
}

console.log('move folder check ok');
