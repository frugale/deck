import assert from 'node:assert/strict';
import {
  MAX_PANES, NARROW_PANE, PANE_SIZES, afterClose, branch, geometry, isLeaf, layoutName, leaf, nextChat, paneIds, paneShortcut,
  place, preset, ratioAt, ratioOf, refusal, restoreLayout, sizeDetails, typesText, without, zoneAt,
} from '../src/renderer/split.mjs';

// Splitting: a side zone splits the target's pane, the new chat on that side; the center replaces its chat.
const one = leaf('a');
const cols = place(one, 'b', 'a', 'right');
assert.deepEqual(cols, branch('row', leaf('a'), leaf('b')));
assert.deepEqual(place(one, 'b', 'a', 'left'), branch('row', leaf('b'), leaf('a')));
assert.deepEqual(place(one, 'b', 'a', 'top'), branch('col', leaf('b'), leaf('a')));
assert.deepEqual(place(one, 'b', 'a', 'bottom'), branch('col', leaf('a'), leaf('b')));
assert.deepEqual(place(one, 'b', 'a', 'center'), leaf('b'));
assert.equal(place(one, 'b', 'a', 'middle'), null);
assert.equal(place(one, 'b', 'x', 'right'), null, 'the target must have a pane');
const three = place(cols, 'c', 'b', 'bottom');
assert.deepEqual(paneIds(three), ['a', 'b', 'c']);
assert.deepEqual(three, branch('row', leaf('a'), branch('col', leaf('b'), leaf('c'))));
assert.deepEqual(paneIds(cols), ['a', 'b'], 'placing never changes the tree it was given');

// A chat already in a pane moves: the center swaps two panes, a side leaves the old pane first.
assert.deepEqual(paneIds(place(three, 'c', 'a', 'center')), ['c', 'b', 'a']);
assert.deepEqual(place(three, 'a', 'c', 'right'), branch('col', leaf('b'), branch('row', leaf('c'), leaf('a'))));
assert.equal(place(three, 'b', 'b', 'center'), three);

// The limit: four panes at most; a fifth is refused on the sides, the center still replaces a chat.
const four = place(three, 'd', 'a', 'bottom');
assert.equal(paneIds(four).length, MAX_PANES);
assert.equal(refusal(four, 'e', 'a', 'right'), 'limit');
assert.equal(place(four, 'e', 'a', 'right'), null);
assert.deepEqual(paneIds(place(four, 'e', 'a', 'center')), ['e', 'd', 'b', 'c']);
assert.equal(refusal(four, 'b', 'a', 'left'), '', 'a chat with a pane moves within the four');
assert.equal(refusal(cols, 'a', 'a', 'left'), 'same');
assert.equal(refusal(cols, 'a', 'a', 'center'), '');

// Closing: the sibling takes the closed pane's place; the focus stays, or moves to the pane that took its place.
assert.deepEqual(without(three, 'b'), branch('row', leaf('a'), leaf('c')));
assert.equal(without(one, 'a'), null);
assert.deepEqual(afterClose(three, 'b', 'b'), { tree: branch('row', leaf('a'), leaf('c')), focus: 'c' });
assert.deepEqual(afterClose(three, 'c', 'c').focus, 'b');
assert.deepEqual(afterClose(three, 'a', 'c').focus, 'c');
assert.deepEqual(afterClose(cols, 'b', 'b'), { tree: leaf('a'), focus: 'a' });
assert.deepEqual(afterClose(cols, 'x', 'a'), { tree: cols, focus: 'a' });

// Ctrl+\ splits with the next tab that has no pane, wrapping around.
assert.equal(nextChat(['a', 'b', 'c', 'd'], cols, 'a'), 'c');
assert.equal(nextChat(['c', 'a', 'd', 'b'], cols, 'b'), 'c');
assert.equal(nextChat(['a', 'b'], cols, 'a'), null);
assert.equal(nextChat(['a', 'b'], null, 'x'), 'a');

// Presets and the layout a tree shows.
assert.deepEqual(preset('cols', ['a', 'b', 'c']), cols);
assert.deepEqual(preset('rows', ['a', 'b']), branch('col', leaf('a'), leaf('b')));
assert.deepEqual(preset('one', ['a', 'b']), leaf('a'));
assert.equal(preset('grid', ['a', 'b', 'b', 'c']), null, 'a repeated chat does not count twice');
assert.equal(preset('nope', ['a']), null);
assert.deepEqual(paneIds(preset('grid', ['a', 'b', 'c', 'd'])), ['a', 'c', 'b', 'd']);
assert.deepEqual(['one', 'cols', 'rows', 'three', 'grid'].map((kind) => layoutName(preset(kind, ['a', 'b', 'c', 'd']))), ['one', 'cols', 'rows', 'three', 'grid']);
assert.equal(layoutName(branch('row', leaf('a'), branch('row', leaf('b'), leaf('c')))), '');
assert.equal(layoutName(four), 'grid');
assert.equal(layoutName(branch('row', leaf('a'), branch('row', leaf('b'), branch('col', leaf('c'), leaf('d'))))), '');
assert.equal(layoutName(null), '');

// The saved layout: only chats that still exist, each once, four at most, a fallback focus, one chat is the plain view.
const live = new Set(['a', 'b', 'c', 'd', 'e']);
const exists = (id) => live.has(id);
const saved = JSON.parse(JSON.stringify({ tree: four, focus: 'c' }));
assert.deepEqual(restoreLayout(saved, exists), { tree: four, focus: 'c' });
assert.deepEqual(restoreLayout(saved, (id) => id !== 'b'), { tree: branch('row', branch('col', leaf('a'), leaf('d')), leaf('c')), focus: 'c' });
assert.deepEqual(restoreLayout({ ...saved, focus: 'gone' }, exists).focus, 'a');
assert.equal(restoreLayout(saved, (id) => id === 'a'), null);
assert.equal(restoreLayout({ tree: leaf('a'), focus: 'a' }, exists), null);
assert.deepEqual(paneIds(restoreLayout({ tree: branch('row', leaf('a'), leaf('a')) }, exists)?.tree), []);
assert.deepEqual(paneIds(restoreLayout({ tree: branch('row', branch('row', leaf('a'), leaf('b')), branch('row', leaf('c'), branch('col', leaf('d'), leaf('e')))) }, exists).tree), ['a', 'b', 'c', 'd']);
assert.equal(restoreLayout({ tree: { dir: 'diagonal', a: leaf('a'), b: leaf('b') } }, exists), null);
assert.equal(restoreLayout({ tree: branch('row', leaf('a'), { chat: 7 }) }, exists), null);
assert.equal(restoreLayout(null, exists), null);
assert.equal(restoreLayout('{"tree":1}', exists), null);
assert.equal(restoreLayout({ tree: branch('row', leaf('a'), leaf('b'), 4) }, exists).tree.r, 0.9);
assert.equal(restoreLayout({ tree: branch('row', leaf('a'), leaf('b'), 'x') }, exists).tree.r, 0.5);

// Geometry: the gap between panes, the ratio, and a minimum pane width the splitters cannot cross.
const { panes, bars } = geometry(cols, 1006, 600);
assert.deepEqual(panes, [{ id: 'a', x: 0, y: 0, w: 500, h: 600 }, { id: 'b', x: 506, y: 0, w: 500, h: 600 }]);
assert.equal(bars.length, 1);
assert.equal(bars[0].dir, 'row');
assert.equal(bars[0].node, cols);
assert.equal(ratioOf(branch('row', leaf('a'), leaf('b'), 0.05), 1006), PANE_SIZES.minW / 1000);
assert.equal(ratioOf(branch('row', leaf('a'), leaf('b'), 0.95), 1006), 1 - PANE_SIZES.minW / 1000);
assert.equal(ratioOf(branch('row', leaf('a'), branch('row', leaf('b'), leaf('c'))), 400), 240 / (240 + 486));
assert.equal(ratioAt(bars[0], 253), 0.25, 'the pointer sits mid-gap');
assert.equal(ratioAt(bars[0], 10), PANE_SIZES.minW / 1000);
const grid = geometry(preset('grid', ['a', 'b', 'c', 'd']), 806, 606);
assert.deepEqual(grid.panes.map(({ id, x, y }) => [id, x, y]), [['a', 0, 0], ['c', 0, 306], ['b', 406, 0], ['d', 406, 306]]);
assert.equal(grid.bars.length, 3);
assert.deepEqual(geometry(null, 100, 100), { panes: [], bars: [] });

// A pane's own details close when it gets narrow and open when it gets wide; in between they stay as left.
const wide = sizeDetails(undefined, 800);
assert.deepEqual(wide, { narrow: false, open: true });
assert.equal(sizeDetails({ narrow: false, open: false }, 900).open, false);
assert.deepEqual(sizeDetails(wide, NARROW_PANE - 1), { narrow: true, open: false });
assert.deepEqual(sizeDetails({ narrow: true, open: true }, NARROW_PANE), { narrow: false, open: true });

// Drop zones: a quarter on each side, 28% above and below, the center in between.
assert.deepEqual([zoneAt(0.1, 0.5), zoneAt(0.9, 0.5), zoneAt(0.5, 0.1), zoneAt(0.5, 0.9), zoneAt(0.5, 0.5)], ['left', 'right', 'top', 'bottom', 'center']);

// Focus routing: pane shortcuts need Ctrl alone; with one pane only the split is taken, the rest stays with the terminal.
const key = (code, extra = {}) => ({ code, key: '', ctrlKey: true, ...extra });
assert.deepEqual(paneShortcut(key('Backslash'), 1), { action: 'split' });
assert.deepEqual(paneShortcut(key('IntlBackslash', { key: '\\' }), 2), { action: 'split' });
assert.equal(paneShortcut(key('Digit1'), 1), null);
assert.equal(paneShortcut(key('KeyW'), 1), null, 'Ctrl+W stays with the terminal in the single view');
assert.deepEqual(paneShortcut(key('Digit2'), 2), { action: 'focus', index: 1 });
assert.equal(paneShortcut(key('Digit3'), 2), null);
assert.equal(paneShortcut(key('Digit5'), 4), null);
assert.deepEqual(paneShortcut(key('KeyW'), 3), { action: 'close' });
assert.deepEqual(paneShortcut(key('KeyW', { ctrlKey: false, metaKey: true }), 3), { action: 'close' });
assert.equal(paneShortcut(key('KeyW', { shiftKey: true }), 3), null);
assert.equal(paneShortcut(key('Digit1', { altKey: true }), 3), null);
assert.equal(paneShortcut(key('KeyW', { ctrlKey: false }), 3), null);
assert.equal(typesText({ key: 'a' }), true);
assert.equal(typesText({ key: ' ' }), false);
assert.equal(typesText({ key: 'Enter' }), false);
assert.equal(typesText({ key: 'v', ctrlKey: true }), false);
assert.equal(isLeaf(leaf('a')), true);
assert.equal(isLeaf(cols), false);

console.log('split ok');
