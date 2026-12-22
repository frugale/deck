import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { iconAbout, replacedCount } from '../src/renderer/projects.mjs';

const chat = (name) => ({ kind: 'chat', name, children: [] });
const group = (name, children = [], description = '') => ({ kind: 'group', name, description, children });
const chats = Array.from({ length: 10 }, (_, i) => chat('Chat ' + i));
const shop = { kind: 'workspace', name: 'Shop', description: 'Online store', children: [group('Orders', chats), group('Payments')] };
assert.equal(iconAbout(shop), ['Online store', 'Orders', 'Payments', ...chats.slice(0, 8).map((item) => item.name)].join('; '));
assert.equal(iconAbout(group('Outer', [group('Inner', [chat('Deep fix')]), chat('')])), 'Deep fix', 'a group sends chats, not group names');
assert.equal(iconAbout(group('Empty')), '');
assert.equal(iconAbout(group('Long', [], 'x'.repeat(1200))).length, 1000);
assert.equal(iconAbout(group('Pair', [], 'x'.repeat(999) + '😀')), 'x'.repeat(999), 'no half surrogate pair');

assert.equal(replacedCount([shop, shop.children[0]], () => undefined), 0);
assert.equal(replacedCount([shop, ...shop.children], (item) => (item.name === 'Orders' ? undefined : { type: 'icon' })), 2);

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const app = read('../src/renderer/app.js');

// Apply is one changeProject, so one Undo, with one sidebar_icon_set per checked item.
{
  const flow = app.slice(app.indexOf('async function applyAiIcons('), app.indexOf('function iconsWithAiDialog('));
  const changes = [];
  const calls = [];
  const stubs = {
    t: (key) => key,
    changeProject: async (message, write) => {
      changes.push(message);
      await write(async (pending) => { await pending; });
    },
    window: { __TAURI__: { core: { invoke: async (command, args) => { calls.push([command, args]); } } } },
  };
  const apply = new Function(...Object.keys(stubs), flow + '\nreturn applyAiIcons;')(...Object.values(stubs));
  await apply([
    { kind: 'workspace', name: 'Shop', icon: 'briefcase', color: 'cool' },
    { kind: 'workspace', name: 'Plain', icon: 'workspace', color: 'ink' },
    { kind: 'group', name: 'Bugs', icon: 'topic', color: 'ink' },
    { kind: 'group', name: 'Docs', icon: 'workspace', color: 'ink' },
  ]);
  assert.deepEqual(changes, ['projects.icons-updated']);
  const set = (kind, name, icon) => ['sidebar_icon_set', { kind, name, icon, upload: null }];
  assert.deepEqual(calls, [
    set('workspace', 'Shop', { type: 'icon', value: 'briefcase', color: 'cool' }),
    set('workspace', 'Plain', null),
    set('group', 'Bugs', null),
    set('group', 'Docs', { type: 'icon', value: 'workspace', color: 'ink' }),
  ]);
}

// The picker and the model command offer the same icons and tints.
{
  const rust = read('../src-tauri/src/index.rs');
  const names = (source) => [...source.matchAll(/['"]([a-z-]+)['"]/g)].map((match) => match[1]);
  const list = (source, start) => names(source.slice(source.indexOf(start) + start.length).split('];')[0]);
  const tints = Number(rust.match(/SIDEBAR_COLORS\.split_at\((\d+)\)/)[1]);
  assert.deepEqual(list(app, 'const sidebarIconNames = ['), list(rust, 'SIDEBAR_ICONS: &[&str] = &['));
  assert.deepEqual(list(app, 'const sidebarTints = ['), list(rust, 'SIDEBAR_COLORS: &[&str] = &[').slice(0, tints));
  const limit = Number(read('../src-tauri/src/organizer.rs').match(/^const ICON_ITEMS: usize = (\d+);/m)[1]);
  assert.equal(Number(app.match(/const batchSize = (\d+); \/\/ organizer\.rs ICON_ITEMS/)[1]), limit);
}

console.log('icons check ok');
