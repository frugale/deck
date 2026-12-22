import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { coalesce, PROJECT_ROOT, canPlace, cleanPath, duplicate, effectiveFolder, folderChange, folderNameError, nameError, ownerKey, ownsFolder, pathError } from '../src/renderer/projects.mjs';

const owners = new Map([['group:infra', {}], ['workspace:deck', {}]]);
assert.equal(nameError('   ', 'chat', owners), 'projects.error.title');
assert.equal(nameError('  F:/Draft?', 'chat', owners), '');
assert.equal(nameError('../Draft', 'group', owners), 'projects.error.name');
assert.equal(nameError('No GROUP', 'group', owners), 'projects.error.no-group');
assert.equal(nameError(' INFRA ', 'group', owners), 'projects.error.duplicate');
assert.equal(duplicate('Infra', 'group', owners, 'group:infra'), false);
assert.equal(duplicate('Deck', 'group', owners), false);
assert.equal(folderNameError('Folder.'), true);
assert.equal(folderNameError('Folder'), false);

assert.equal(cleanPath('  F:\\Work\\\\ '), 'F:/Work');
assert.equal(cleanPath('F:\\'), 'F:/');
assert.equal(cleanPath('~/'), '~/');
assert.equal(cleanPath('\\\\server\\share\\'), '//server/share/');
for (const path of ['F:/', 'F:/Work', '/work', '/', '~', '~/Code', '//server/share', '//server/share/folder']) {
  assert.equal(pathError(path), '', path);
}
for (const path of ['F:Work', '//server', 'F:/../test', '~/./Code', 'work/subdir', 'F:/Work?', 'F:/a\u0001']) {
  assert.equal(pathError(path), 'projects.error.path', path);
}

const defaults = { kind: 'workspace', name: 'Deck', folder: null };
assert.equal(effectiveFolder(defaults, '/parent', PROJECT_ROOT), PROJECT_ROOT + '/Deck');
assert.equal(effectiveFolder({ ...defaults, chatFolder: 'F:/Chat' }, '/parent', PROJECT_ROOT), 'F:/Chat');
assert.equal(effectiveFolder({ ...defaults, kind: 'group' }, '/parent', PROJECT_ROOT), '/parent');
assert.equal(effectiveFolder({ ...defaults, folder: 'F:\\Explicit' }, '/parent', PROJECT_ROOT), 'F:/Explicit');
assert.equal(ownsFolder(defaults, PROJECT_ROOT), false);
assert.equal(ownsFolder({ ...defaults, chatFolder: 'D:\\IdeaProjects' }, PROJECT_ROOT), true);
assert.equal(ownsFolder({ ...defaults, chatFolder: 'f:\\main\\deck' }, 'F:/Main'), false);
assert.equal(ownsFolder({ ...defaults, folder: 'F:/Explicit' }, PROJECT_ROOT), true);
assert.equal(ownsFolder({ ...defaults, kind: 'group', chatFolder: 'F:/Chat' }, PROJECT_ROOT), false);
assert.equal(folderChange(defaults, 'F:/Work', 'f:/work', 'f:/work'), 'projects.error.same-folder');
assert.equal(folderChange({ ...defaults, folder: 'F:/Work' }, 'F:/Work', 'f:/work', null), '');
assert.equal(folderChange(defaults, 'F:/', 'f:/Work', 'f:/Work'), 'projects.error.inside');
assert.equal(folderChange({ kind: 'group', folder: null }, 'F:/Work', 'F:/Work/Group', 'F:/Work/Group'), 'move');

const projectItem = (kind, name, parent = null, id = kind + ':' + name.toLowerCase()) => ({ id, kind, name, parent });
const outer = projectItem('workspace', 'Outer');
const inner = projectItem('workspace', 'Inner', outer);
const parent = projectItem('group', 'Parent', inner);
const child = projectItem('group', 'Child', parent);
const items = new Map([
  outer, inner, parent, child, projectItem('chat', '', child, 'chat:chain'), projectItem('chat', '', outer, 'chat:direct'), projectItem('chat', '', null, 'chat:loose'),
].map((item) => [item.id, item]));
assert.equal(canPlace([items.get('group:parent')], items.get('group:child'), items), false);
assert.equal(canPlace([items.get('group:parent')], items.get('group:parent'), items), false);
assert.equal(canPlace([items.get('workspace:inner')], items.get('workspace:outer'), items), false);
assert.equal(canPlace([items.get('workspace:inner')], null, items), true);
assert.equal(canPlace([items.get('chat:loose')], items.get('chat:direct'), items), false);
assert.equal(canPlace([items.get('chat:chain'), items.get('chat:loose')], items.get('group:parent'), items), true);

{
  const gates = [];
  let applied = 0;
  const read = coalesce(() => new Promise((done) => gates.push(done)).then(() => { applied++; }));
  const tick = () => new Promise((done) => setTimeout(done));
  const first = read();
  await tick();
  const second = read();
  assert.equal(read(), second);
  assert.equal(gates.length, 1);
  gates[0]();
  await first;
  assert.equal(applied, 1, 'a newer request must not discard the running read');
  await tick();
  assert.equal(gates.length, 2);
  gates[1]();
  await second;
  assert.equal(applied, 2);
}

{
  const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
  const app = read('../src/renderer/app.js');
  const limit = Number(read('../src-tauri/src/organizer.rs').match(/^const BATCH: usize = (\d+);/m)[1]);
  const flow = app.slice(app.indexOf('function convertWorkspaceDialog('), app.indexOf('function removeProjectDialog('));
  const node = () => ({
    append(...children) { this.children = children; },
    querySelector: () => ({}),
    classList: { add() {}, remove() {} },
  });
  const dialog = {
    replaceChildren(form) { this.form = form; },
    showModal() { this.open = true; },
    classList: { add() {} },
  };
  const calls = [];
  const invoke = async (command, { name, ids }) => {
    assert.equal(command, 'topics_propose');
    assert.equal(name, 'Source');
    calls.push(ids);
    if (!ids.length || ids.length > limit) return { error: 'Invalid request.' };
    return { items: ids.map((id) => ({ id, topic: 'Deployments' })) };
  };
  const stubs = {
    projectsFormDialog: dialog, projectBusy: false, node, projectIconButton: () => {},
    t: (key) => key, tp: (_, count) => String(count), ownerKey, nameError,
    projectModel: { items: new Map() }, projectConvertAuto: () => true, projectConvertMode: () => 'ai',
    requestAnimationFrame: () => {}, window: { __TAURI__: { core: { invoke } } },
  };
  const convert = new Function(...Object.keys(stubs), flow + '\nreturn convertWorkspaceDialog;')(...Object.values(stubs));
  const children = Array.from({ length: limit + 1 }, (_, i) => ({
    kind: 'chat', id: 'chat:chain-' + i, name: 'Chat ' + i,
    session: { id: 'head-' + i, chatId: 'chain-' + i, earlier: [{ id: 'old-' + i }] },
  }));
  convert({ name: 'Source', children });
  await new Promise(setImmediate);
  assert.deepEqual(calls.map((ids) => ids.length), [limit, 1]);
  assert.deepEqual(calls.flat(), children.map(({ session }) => session.id));
  assert.match(dialog.form.children[1].innerHTML, /data-move="0"/);
  assert.match(dialog.form.children[1].innerHTML, new RegExp('data-move="' + limit + '"'));
}

console.log('projects check ok');
