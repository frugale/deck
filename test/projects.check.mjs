import assert from 'node:assert/strict';
import { coalesce, emptyOwners, PROJECT_ROOT, buildProjects, canPlace, cleanPath, duplicate, effectiveFolder, folderChange, folderNameError, nameError, ownsFolder, pathError } from '../src/renderer/projects.mjs';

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

const model = buildProjects({
  projectMeta: { workspace: { Empty: { position: 1 } }, group: { Empty: { position: 1 } }, chat: { recent: { description: 'Latest' }, old: { position: 2 }, loose: { position: 1 } } },
  workspaceParents: { Inner: 'Outer' },
  groupParents: { Child: 'Parent' },
  workspaces: { Parent: 'Inner' },
  sessions: [
    { id: 'recent', chatId: 'chain', userGroup: 'CHILD', lastAt: '2026-12-16', cwd: 'F:\\Chat', tags: [] },
    { id: 'old', chatId: 'chain', lastAt: '2026-12-15', cwd: 'F:\\Old', tags: [] },
    { id: 'direct', chatId: 'direct', space: 'Outer', topic: 'AutoTopic', lastAt: '2026-12-14', cwd: 'F:\\Direct', tags: [] },
    { id: 'loose', chatId: 'loose', noGroup: true, lastAt: '2026-12-13', cwd: 'F:\\Loose', tags: [] },
  ],
}, PROJECT_ROOT);
assert.equal(model.count, 3);
assert.equal(model.items.get('group:parent').count, 1);
assert.equal(model.items.get('workspace:outer').path, 'F:/Chat');
assert.equal(model.items.get('group:child').path, 'F:/Chat');
assert.equal(model.items.get('chat:chain').session.earlier[0].id, 'old');
assert.equal(model.items.get('chat:chain').description, 'Latest');
assert.equal(model.items.get('chat:direct').parent.id, 'workspace:outer');
assert.equal(model.items.get('chat:loose').parent, null);
assert.equal(model.items.get('workspace:empty').path, PROJECT_ROOT + '/Empty');
const { items } = model;
assert.equal(items.get('chat:chain').position, 2);
assert.equal(items.get('chat:loose').position, 1);
assert.equal(canPlace([items.get('group:parent')], items.get('group:child'), items), false);
assert.equal(canPlace([items.get('group:parent')], items.get('group:parent'), items), false);
assert.equal(canPlace([items.get('workspace:inner')], items.get('workspace:outer'), items), false);
assert.equal(canPlace([items.get('workspace:inner')], null, items), true);
assert.equal(canPlace([items.get('chat:loose')], items.get('chat:direct'), items), false);
assert.equal(canPlace([items.get('chat:chain'), items.get('chat:loose')], items.get('group:parent'), items), true);
{
  const empty = buildProjects({
    projectMeta: { workspace: { Blank: { position: 1 }, Busy: { position: 2 } }, group: { Solo: { folder: 'F:/own', position: 1 } } },
    sessions: [{ id: 'one', chatId: 'one', space: 'Busy', lastAt: '2026-12-16', cwd: 'F:/Chat' }],
  });
  assert.deepEqual(emptyOwners(empty).map((item) => item.id), ['workspace:blank', 'group:solo']);
  assert.equal(empty.items.get('group:solo').path, 'F:/own');
}
console.log('projects check ok');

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
