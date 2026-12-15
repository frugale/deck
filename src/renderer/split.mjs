// Split view: up to four chats on screen at once. The layout is a binary tree: a leaf holds a chat id,
// a branch splits its box in a row (side by side) or a col (stacked) at ratio r, the share of its first side.
// Pure logic for app.js: where a dropped tab lands, closing a pane, the presets, the saved layout, the geometry and the shortcuts.

export const MAX_PANES = 4;
// Below this width a pane's own details become a drawer, closed until asked for.
export const NARROW_PANE = 520;
// In px: the gap between panes and the smallest pane the splitters allow.
export const PANE_SIZES = { gap: 6, minW: 240, minH: 170 };
export const ZONES = ['left', 'right', 'top', 'bottom', 'center'];
// The split button's layouts and how many chats each shows.
export const PRESETS = { one: 1, cols: 2, rows: 2, three: 3, grid: 4 };

export const leaf = (chat) => ({ chat });
export const branch = (dir, a, b, r = 0.5) => ({ dir, a, b, r });
export const isLeaf = (tree) => typeof tree?.chat === 'string';
const clampRatio = (r) => (Number.isFinite(r) ? Math.min(0.9, Math.max(0.1, r)) : 0.5);

// The chats in pane order, depth first: pane 1 is the first leaf.
export function paneIds(tree) {
  if (!tree) return [];
  return isLeaf(tree) ? [tree.chat] : [...paneIds(tree.a), ...paneIds(tree.b)];
}

function mapLeaf(tree, id, change) {
  if (isLeaf(tree)) return tree.chat === id ? change(tree) : tree;
  return { ...tree, a: mapLeaf(tree.a, id, change), b: mapLeaf(tree.b, id, change) };
}

// The tree without a chat's pane: its sibling takes the parent's place. Null once no pane is left.
export function without(tree, id) {
  if (!tree) return null;
  if (isLeaf(tree)) return tree.chat === id ? null : tree;
  const a = without(tree.a, id);
  const b = without(tree.b, id);
  if (!a || !b) return a ?? b;
  return { ...tree, a, b };
}

// Why a chat cannot land on a zone of target's pane: 'same' for its own pane, 'limit' for a fifth pane, '' when it can.
// The center puts the chat in that pane, or swaps two panes, so it never adds one.
export function refusal(tree, id, target, zone) {
  if (zone === 'center') return '';
  if (id === target) return 'same';
  const open = paneIds(tree);
  return !open.includes(id) && open.length >= MAX_PANES ? 'limit' : '';
}

// The tree once a chat lands on a zone of the pane that holds target, or null when it cannot.
// left, right, top and bottom split that pane; a chat that already had a pane leaves it first.
export function place(tree, id, target, zone) {
  const open = paneIds(tree);
  if (!open.includes(target) || !ZONES.includes(zone) || refusal(tree, id, target, zone)) return null;
  if (zone === 'center') {
    if (id === target) return tree;
    if (!open.includes(id)) return mapLeaf(tree, target, () => leaf(id));
    const swap = (node) => (isLeaf(node) ? leaf(node.chat === id ? target : node.chat === target ? id : node.chat) : { ...node, a: swap(node.a), b: swap(node.b) });
    return swap(tree);
  }
  const dir = zone === 'left' || zone === 'right' ? 'row' : 'col';
  const first = zone === 'left' || zone === 'top';
  return mapLeaf(without(tree, id), target, (old) => (first ? branch(dir, leaf(id), old) : branch(dir, old, leaf(id))));
}

// The zone under a point, given as fractions of the pane's width and height: a quarter on each side, 28% above and below.
export const zoneAt = (x, y) => (x < 0.25 ? 'left' : x > 0.75 ? 'right' : y < 0.28 ? 'top' : y > 0.72 ? 'bottom' : 'center');

// The tree once a pane closes, and the chat to focus: the same one, or the pane that took the closed one's place.
export function afterClose(tree, id, focus) {
  const before = paneIds(tree);
  const next = without(tree, id);
  const after = paneIds(next);
  if (!before.includes(id) || !after.length) return { tree, focus };
  return { tree: next, focus: after.includes(focus) ? focus : after[Math.min(before.indexOf(id), after.length - 1)] };
}

// The next chat in tab order after from that has no pane, wrapping around; null when every chat has one.
export function nextChat(order, tree, from) {
  const open = new Set(paneIds(tree));
  const start = order.indexOf(from);
  for (let step = 1; step <= order.length; step++) {
    const id = order[(start + step) % order.length];
    if (!open.has(id)) return id;
  }
  return null;
}

// A preset filled from pool (the focused chat first, then the other panes, then the other tabs); null when pool is too short.
export function preset(kind, pool) {
  const need = PRESETS[kind];
  const ids = [...new Set(pool)].filter(Boolean).slice(0, need);
  if (!need || ids.length < need) return null;
  const [a, b, c, d] = ids.map(leaf);
  if (kind === 'one') return a;
  if (kind === 'cols') return branch('row', a, b);
  if (kind === 'rows') return branch('col', a, b);
  if (kind === 'three') return branch('row', a, branch('col', b, c), 0.58);
  return branch('row', branch('col', a, c), branch('col', b, d));
}

// The preset a tree matches, or '' for a layout the presets do not make.
export function layoutName(tree) {
  const count = paneIds(tree).length;
  if (count === 1) return 'one';
  if (count === 2) return tree.dir === 'row' ? 'cols' : 'rows';
  if (count === 3) return (isLeaf(tree.a) ? tree.b : tree.a).dir !== tree.dir ? 'three' : '';
  if (count === 4 && !isLeaf(tree.a) && !isLeaf(tree.b) && tree.a.dir === tree.b.dir && tree.a.dir !== tree.dir) return 'grid';
  return '';
}

// A layout read back from storage: well-formed branches only, chats that still exist, each once, at most MAX_PANES.
// Null when fewer than two panes are left: one chat is the plain view.
export function restoreLayout(saved, exists) {
  if (!saved || typeof saved !== 'object') return null;
  const seen = new Set();
  const walk = (node, depth) => {
    if (!node || typeof node !== 'object' || depth > 2 * MAX_PANES) return null;
    if (typeof node.chat === 'string') {
      if (seen.has(node.chat) || seen.size >= MAX_PANES || !exists(node.chat)) return null;
      seen.add(node.chat);
      return leaf(node.chat);
    }
    if (node.dir !== 'row' && node.dir !== 'col') return null;
    const a = walk(node.a, depth + 1);
    const b = walk(node.b, depth + 1);
    if (!a || !b) return a ?? b;
    return branch(node.dir, a, b, clampRatio(node.r));
  };
  const tree = walk(saved.tree, 0);
  if (!tree || isLeaf(tree)) return null;
  const ids = paneIds(tree);
  return { tree, focus: ids.includes(saved.focus) ? saved.focus : ids[0] };
}

function minSize(tree, sizes) {
  if (isLeaf(tree)) return { w: sizes.minW, h: sizes.minH };
  const a = minSize(tree.a, sizes);
  const b = minSize(tree.b, sizes);
  return tree.dir === 'row' ? { w: a.w + b.w + sizes.gap, h: Math.max(a.h, b.h) } : { w: Math.max(a.w, b.w), h: a.h + b.h + sizes.gap };
}

// A branch's ratio, bent so both sides keep their smallest size; a box too small for both shares it in proportion to those sizes.
export function ratioOf(tree, size, sizes = PANE_SIZES) {
  const key = tree.dir === 'row' ? 'w' : 'h';
  const room = size - sizes.gap;
  if (room <= 0) return 0.5;
  const low = minSize(tree.a, sizes)[key];
  const rest = minSize(tree.b, sizes)[key];
  if (low + rest > room) return low / (low + rest);
  return Math.min(room - rest, Math.max(low, clampRatio(tree.r) * room)) / room;
}

// Pane boxes and splitter bars for a deck w by h. A bar keeps the branch it moves and the span it moves along.
export function geometry(tree, w, h, sizes = PANE_SIZES) {
  const panes = [];
  const bars = [];
  const walk = (node, x, y, width, height) => {
    if (isLeaf(node)) return void panes.push({ id: node.chat, x, y, w: width, h: height });
    const row = node.dir === 'row';
    const size = row ? width : height;
    const first = Math.round((size - sizes.gap) * ratioOf(node, size, sizes));
    if (row) {
      walk(node.a, x, y, first, height);
      walk(node.b, x + first + sizes.gap, y, width - first - sizes.gap, height);
      bars.push({ node, dir: 'row', x: x + first - 1, y, w: sizes.gap + 2, h: height, start: x, size });
    } else {
      walk(node.a, x, y, width, first);
      walk(node.b, x, y + first + sizes.gap, width, height - first - sizes.gap);
      bars.push({ node, dir: 'col', x, y: y + first - 1, w: width, h: sizes.gap + 2, start: y, size });
    }
  };
  if (tree) walk(tree, 0, 0, Math.round(w), Math.round(h));
  return { panes, bars };
}

// The ratio a bar takes when dragged to pos, measured from the deck's edge along its direction.
export function ratioAt(bar, pos, sizes = PANE_SIZES) {
  const raw = (pos - bar.start - sizes.gap / 2) / (bar.size - sizes.gap);
  return ratioOf({ ...bar.node, r: Math.min(0.9, Math.max(0.1, raw)) }, bar.size, sizes);
}

// A pane's own details as its width changes: crossing NARROW_PANE closes them in a narrow pane and opens them in a wide one.
// Otherwise they stay as the user left them.
export function sizeDetails(state, width) {
  const narrow = width < NARROW_PANE;
  return state?.narrow === narrow ? state : { narrow, open: !narrow };
}

// The pane shortcut in a keydown, or null to leave the key to the terminal. Ctrl+\ splits right, also from one pane;
// with two panes or more, Ctrl+1 to Ctrl+4 focus one and Ctrl+W closes the focused one.
export function paneShortcut(event, panes) {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return null;
  if (event.code === 'Backslash' || event.key === '\\') return { action: 'split' };
  if (panes < 2) return null;
  const digit = Number(/^Digit([1-4])$/.exec(event.code)?.[1]);
  if (digit) return digit <= panes ? { action: 'focus', index: digit - 1 } : null;
  return event.code === 'KeyW' ? { action: 'close' } : null;
}

// A key that types a character: with nothing focused to take it, it belongs to the focused pane.
export const typesText = (event) => !event.ctrlKey && !event.altKey && !event.metaKey && event.key.length === 1 && event.key !== ' ';
