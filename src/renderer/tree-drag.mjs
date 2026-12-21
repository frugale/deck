// Drag and drop for the sidebar tree: a port of kitTreeDrag and kitTreeFlip from the v3 kit (previews/deck-ui-v2/kit.js).
// Pointer events, no native drag image. Styles: "tree drag and drop" in app.css.
//
// treeDrag(root, opts) -> { flip(fn), cancel(), destroy() }
//   Markup      items are <details class="tree" data-kind="ws|grp" data-id> (the summary is the grab handle), .navrow[data-kind="chat"][data-id],
//               or a .chat-chain[data-kind="chat"][data-id] whose first child is the chat's row. Hierarchy: ws > grp > chat. A ws holds groups
//               then loose chats; a grp holds chats. Top level: [data-zone="ws"], [data-zone="grp"], [data-zone="none"] (chats without a topic);
//               a .nav__label inside a zone is part of it. Multi-selection: chat rows with aria-selected="true" drag together.
//   Rules       chat: into a group or workspace row, between chats, onto the No topic zone. group: into a workspace, between groups, onto the
//               Groups zone. workspace: between workspaces, or into one (opts.accept decides). Anything else shows "not allowed".
//   onMove(m)   m = { kind, ids, parentKind, parentId, beforeId, into }. Return false to refuse, or a promise to glide after rendering.
//   accept(m, T) optional: false makes that drop target "not allowed" (the data model has no such move).
//   Optional    canDrag(kind, id, el); onStart({kind, ids}); onEnd(); onOutside(d|null) -> bool and onDropOutside(d) for drops outside the list
//               (d = {kind, ids, x, y, el}; the split-view drop zones use them).
const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
const tokNum = (n) => parseFloat(getComputedStyle(document.documentElement).getPropertyValue(n)) || 0;
const tokStr = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
const ITEM = '[data-kind][data-id]';
const itemKey = (el) => el.dataset.kind + ':' + el.dataset.id;
const rowOf = (item) => (item.matches('details') ? item.querySelector(':scope > summary') : item.matches('.chat-chain') ? item.firstElementChild : item);

// Runs fn (a re-render) and animates every item from its old to its new position.
export function treeFlip(root, fn, o = {}) {
  const first = new Map();
  root.querySelectorAll(ITEM).forEach((el) => { const r = el.getBoundingClientRect(); if (r.height >= 1) first.set(itemKey(el), { left: r.left, top: r.top }); });
  if (o.from) o.from.forEach((v, k) => first.set(k, v));
  const animate = () => {
    if (reduced() || (o.abort && o.abort())) return;
    const els = [...root.querySelectorAll(ITEM)], delta = new Map();
    els.forEach((el) => { const f = first.get(itemKey(el)); if (!f) return; const l = el.getBoundingClientRect(); delta.set(el, { x: f.left - l.left, y: f.top - l.top }); });
    const lifted = o.from ? new Set(o.from.keys()) : new Set();
    els.forEach((el) => {
      const d = delta.get(el); if (!d) return;
      const anc = el.parentElement && el.parentElement.closest(ITEM), a = (anc && delta.get(anc)) || { x: 0, y: 0 };
      const x = d.x - a.x, y = d.y - a.y, up = lifted.has(itemKey(el));
      if (Math.abs(x) < 1 && Math.abs(y) < 1 && !up) return;
      const zoom = el.currentCSSZoom || 1;
      const from = { translate: (x / zoom) + 'px ' + (y / zoom) + 'px' }, to = { translate: '0px 0px' };
      if (up) { from.scale = String(tokNum('--drag-lift')); from.opacity = '0.7'; to.scale = '1'; to.opacity = '1'; }
      el.animate([from, to], { duration: tokNum('--dur-tree'), easing: tokStr('--ease-out') });
    });
  };
  const result = fn();
  if (result?.then) return result.then(animate);
  animate();
}

export function treeDrag(root, opts = {}) {
  if (!root) return null;
  root.classList.add('tree-dnd');
  const ZONE = { ws: 'ws', grp: 'grp', chat: 'none' };
  let st = null, press = null;
  const scale = () => root.currentCSSZoom || 1;

  const ty = (el) => { const t = getComputedStyle(el).translate; if (!t || t === 'none') return 0; return parseFloat(t.split(' ')[1] || '0') || 0; };
  // layout rect without the translate of the gap and glide effects, so rows do not jump under the pointer while they slide
  const baseRect = (el) => {
    let off = ty(el), a = el.parentElement;
    while (a && a !== root) { if (a.matches(ITEM)) off += ty(a); a = a.parentElement; }
    const r = el.getBoundingClientRect();
    off *= scale();
    return { top: r.top - off, bottom: r.bottom - off, left: r.left, width: r.width, height: r.height };
  };
  const parentOf = (item) => item.parentElement.closest('details.tree[data-kind]');
  const hostOf = (item) => parentOf(item) || item.parentElement;
  const sibs = (host, kind) => [...(host.matches('details') ? host.querySelector(':scope > .tree__kids') : host).querySelectorAll(':scope > [data-kind="' + kind + '"][data-id]')];
  const topOf = (kind) => root.querySelector('[data-zone="' + ZONE[kind] + '"]');
  const scrollerOf = () => { let a = root; while (a && a !== document.documentElement) { const o = getComputedStyle(a).overflowY; if (o === 'auto' || o === 'scroll') return a; a = a.parentElement; } return null; };

  const collect = () => {
    const rows = [];
    root.querySelectorAll(ITEM).forEach((item) => {
      const par = parentOf(item);
      if (par && st.kind === 'ws') return;
      for (let a = par; a; a = parentOf(a)) if (!a.open) return;
      const row = rowOf(item), r = baseRect(row);
      if (r.height < 1) return;
      for (let a = par; a; a = parentOf(a)) if (r.bottom > baseRect(a).bottom + 1) return;
      rows.push({ item, row, par, kind: item.dataset.kind, self: st.items.some((d) => d === item || d.contains(item)), ...r });
    });
    return rows;
  };

  const T_NONE = null;
  const between = (rec, rel, kind) => {
    const host = hostOf(rec.item), all = sibs(host, kind);
    let i = all.indexOf(rec.item) + (rel < 0.5 ? 0 : 1);
    while (i < all.length && st.items.includes(all[i])) i++;
    return { ok: true, host, kind, before: i < all.length ? all[i] : null, mode: 'between' };
  };
  const into = (rec) => ({ ok: true, host: rec.item, kind: st.kind, before: null, mode: 'into', mark: rec.row });
  const no = (rec) => ({ ok: false, mark: rec.row });
  const appendGroups = (host) => ({ ok: true, host, kind: 'grp', before: null, mode: 'between' });

  const rawTarget = (x, y) => {
    const K = st.kind, rows = collect();
    const hit = rows.find((r) => y >= r.top - 1 && y <= r.bottom + 1);
    if (hit) {
      if (hit.self) return T_NONE;
      const rel = Math.min(1, Math.max(0, (y - hit.top) / (hit.bottom - hit.top)));
      const Rk = hit.kind;
      if (K === 'chat') return Rk === 'chat' ? between(hit, rel, 'chat') : into(hit);
      if (K === 'grp') {
        if (Rk === 'ws') return into(hit);
        if (Rk === 'grp') return between(hit, rel, 'grp');
        const host = hostOf(hit.item);
        if (host.matches('details') && host.dataset.kind === 'grp') {
          const gr = rows.find((r) => r.item === host); if (!gr) return T_NONE;
          const b = baseRect(host);
          return between(gr, y < (b.top + b.bottom) / 2 ? 0 : 1, 'grp');
        }
        const gh = host.matches('details') ? host : topOf('grp');
        return gh ? appendGroups(gh) : T_NONE;
      }
      if (Rk === 'ws') return rel > 0.35 && rel < 0.65 ? into(hit) : between(hit, rel, 'ws');
      return no(hit);
    }
    for (const lab of root.querySelectorAll('.nav__label')) {
      const r = baseRect(lab), z = lab.closest('[data-zone]');
      if (z && y >= r.top && y <= r.bottom && z.dataset.zone === ZONE[K] && K !== 'ws') return { ok: true, host: z, kind: K, before: null, mode: 'zone', mark: lab };
    }
    const last = rows.length ? Math.max(...rows.map((r) => r.bottom)) : -Infinity;
    if (y > last && K !== 'ws') { const z = topOf(K); if (z) return { ok: true, host: z, kind: K, before: null, mode: 'between' }; }
    return T_NONE;
  };

  const payloadOf = (T) => {
    const h = T.host, isItem = h.matches('details');
    return { kind: st.kind, ids: st.ids.slice(), parentKind: isItem ? h.dataset.kind : null, parentId: isItem ? h.dataset.id : null, beforeId: T.before ? T.before.dataset.id : null, into: T.mode === 'into' };
  };
  const markOf = (T) => T.mark || (T.before ? rowOf(T.before) : T.host.matches('details') ? rowOf(T.host) : null);
  const evaluate = (x, y) => {
    const T = rawTarget(x, y);
    if (!T || !T.ok || !opts.accept || opts.accept(payloadOf(T), T) !== false) return T;
    return { ok: false, mark: markOf(T) };
  };

  const lineOf = (T) => {
    if (T.mode !== 'between') return null;
    if (T.before) { const r = baseRect(rowOf(T.before)); return { y: r.top - 1, x: r.left, w: r.width }; }
    const all = sibs(T.host, T.kind);
    if (all.length) { const L = all[all.length - 1], rr = baseRect(rowOf(L)), b = baseRect(L); return { y: b.bottom + 1, x: rr.left, w: rr.width }; }
    const other = sibs(T.host, 'chat')[0];
    if (other) { const r = baseRect(other); return { y: r.top - 1, x: r.left, w: r.width }; }
    return null;
  };
  const gapOf = (T) => {
    if (T.mode !== 'between') return [];
    const all = sibs(T.host, T.kind);
    if (T.before) { const p = T.before.previousElementSibling; return [p && p.matches(ITEM) ? [p, 'up'] : null, [T.before, 'down']].filter(Boolean); }
    return all.length ? [[all[all.length - 1], 'up']] : [];
  };
  const isNoop = (T) => {
    const h = T.host, cur = sibs(h, st.kind);
    if (!st.items.every((d) => hostOf(d) === h)) return false;
    const rest = cur.filter((e) => !st.items.includes(e)), i = T.before ? rest.indexOf(T.before) : rest.length;
    const next = [...rest.slice(0, i), ...st.items, ...rest.slice(i)];
    return next.length === cur.length && next.every((e, k) => e === cur[k]);
  };

  // ---- visuals
  const clearMarks = () => {
    root.querySelectorAll('[data-drop]').forEach((e) => e.removeAttribute('data-drop'));
    root.querySelectorAll('[data-gap]').forEach((e) => e.removeAttribute('data-gap'));
  };
  const setLine = (L) => {
    const el = st.line;
    if (!L) { el.classList.remove('is-on'); return; }
    const wasOn = el.classList.contains('is-on');
    if (!wasOn) el.classList.add('is-instant');
    const zoom = scale();
    el.style.setProperty('--x', (L.x / zoom) + 'px');
    el.style.setProperty('--y', (L.y / zoom) + 'px');
    el.style.setProperty('--sx', String(L.w / (st.lineW * zoom)));
    if (!wasOn) { void el.offsetWidth; el.classList.add('is-on'); requestAnimationFrame(() => el.classList.remove('is-instant')); }
  };
  const paint = (T) => {
    const sig = !T ? '' : T.ok ? [T.mode, T.host.dataset.id || T.host.dataset.zone, T.before && T.before.dataset.id].join('|') : 'no';
    if (T && T.ok && T.mode === 'between') setLine(lineOf(T)); else setLine(null);
    const mk = T ? T.mark || null : null;
    if (sig === st.sig && mk === st.mark) return;
    st.sig = sig; st.mark = mk; clearMarks();
    clearTimeout(st.openT);
    if (T) {
      if (T.mark) T.mark.setAttribute('data-drop', T.ok ? 'into' : 'no');
      if (T.ok) gapOf(T).forEach(([e, d]) => e.setAttribute('data-gap', d));
      if (T.ok && T.mode === 'into' && T.host.matches('details') && !T.host.open) st.openT = setTimeout(() => { if (st) T.host.open = true; }, tokNum('--dur-sweep'));
    }
    st.ghost.dataset.state = T && !T.ok ? 'no' : '';
    document.documentElement.classList.toggle('is-kit-no', !!(T && !T.ok));
  };
  const place = () => {
    const zoom = scale();
    st.ghost.style.translate = (st.x / zoom + st.dx) + 'px ' + (st.y / zoom + st.dy) + 'px';
  };

  const outsideInfo = () => ({ kind: st.kind, ids: st.ids.slice(), x: st.x, y: st.y, el: document.elementFromPoint(st.x, st.y) });
  const insideArea = () => { const r = (st.scroller || root).getBoundingClientRect(); return st.x >= r.left && st.x <= r.right && st.y >= r.top && st.y <= r.bottom; };

  const step = () => {
    if (!st) return;
    if (st.scroller) {
      const zoom = scale();
      const r = st.scroller.getBoundingClientRect(), e = st.edge * zoom;
      if (st.x >= r.left && st.x <= r.right) {
        if (st.y < r.top + e && st.y >= r.top) st.scroller.scrollTop -= Math.ceil((r.top + e - st.y) / (4 * zoom));
        else if (st.y > r.bottom - e && st.y <= r.bottom) st.scroller.scrollTop += Math.ceil((st.y - (r.bottom - e)) / (4 * zoom));
      }
    }
    if (insideArea()) {
      if (st.out) { st.out = false; if (opts.onOutside) opts.onOutside(null); }
      st.T = evaluate(st.x, st.y); paint(st.T);
    } else {
      if (st.T || st.sig) { st.T = null; paint(null); }
      st.out = true; st.accept = !!(opts.onOutside && opts.onOutside(outsideInfo()));
      st.ghost.dataset.state = '';
      document.documentElement.classList.remove('is-kit-no');
    }
    st.raf = requestAnimationFrame(step);
  };

  const NO_ICON = '<svg class="icon icon--sm tree-ghost__no" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="10"/><path d="m4.9 4.9 14.2 14.2"/></svg>';

  const begin = (item, e) => {
    const kind = item.dataset.kind;
    let items = [item];
    if (kind === 'chat' && rowOf(item).getAttribute('aria-selected') === 'true') {
      const sel = [...root.querySelectorAll('[data-kind="chat"][data-id]')].filter((c) => rowOf(c).getAttribute('aria-selected') === 'true');
      if (sel.length > 1) items = sel;
    }
    const row = rowOf(item), rr = row.getBoundingClientRect();
    const ghost = document.createElement('div');
    ghost.className = 'tree-ghost' + (items.length > 1 ? ' tree-ghost--multi' : '');
    const ic = row.querySelector(':scope > .tree__glyph, :scope > .st, :scope > .icon:not(.tree__chev)');
    const title = row.querySelector('.navrow__t');
    ghost.innerHTML = (ic ? ic.outerHTML : '') + '<span class="tree-ghost__t"></span>' + (items.length > 1 ? '<span class="chip chip--accent num"></span>' : '') + NO_ICON;
    ghost.querySelector('.tree-ghost__t').textContent = title ? title.textContent : '';
    if (items.length > 1) ghost.querySelector('.chip').textContent = String(items.length);
    document.body.append(ghost);
    const line = document.createElement('div'); line.className = 'tree-drop-line'; line.setAttribute('aria-hidden', 'true'); document.body.append(line);
    const rootR = root.getBoundingClientRect();
    st = {
      kind, items, ids: items.map((i) => i.dataset.id), ghost, line, lineW: rootR.width / scale(), x: e.clientX, y: e.clientY,
      dx: tokNum('--space-md'), dy: tokNum('--space-xs'), srcRect: rr, T: null, sig: '', mark: null, out: false, accept: false,
      scroller: scrollerOf(), edge: tokNum('--size-row'), openT: 0, raf: 0,
    };
    line.style.width = st.lineW + 'px';
    place();
    items.forEach((i) => i.classList.add('is-drag-source'));
    root.dataset.drag = kind; root.classList.add('is-tree-dragging');
    document.documentElement.classList.add('is-kit-dragging');
    try { root.setPointerCapture(e.pointerId); } catch (_) { /* pointer already gone */ }
    if (opts.onStart) opts.onStart({ kind, ids: st.ids.slice() });
    st.raf = requestAnimationFrame(step);
  };

  const cleanup = () => {
    cancelAnimationFrame(st.raf); clearTimeout(st.openT); clearMarks();
    st.items.forEach((i) => i.classList.remove('is-drag-source'));
    delete root.dataset.drag; root.classList.remove('is-tree-dragging');
    document.documentElement.classList.remove('is-kit-dragging', 'is-kit-no');
    st.line.remove();
  };
  // The click that follows a drag must not open a chat or toggle a group.
  const stopClick = () => { const f = (ev) => { ev.preventDefault(); ev.stopPropagation(); }; document.addEventListener('click', f, true); setTimeout(() => document.removeEventListener('click', f, true), 0); };
  const flyBack = (ghost, srcRect) => {
    if (reduced()) { ghost.remove(); return; }
    const cur = ghost.style.translate;
    const zoom = scale();
    const a = ghost.animate([{ translate: cur, opacity: 1 }, { translate: (srcRect.left / zoom) + 'px ' + (srcRect.top / zoom) + 'px', opacity: 0, scale: '1' }], { duration: tokNum('--dur-short'), easing: tokStr('--ease-out'), fill: 'forwards' });
    a.onfinish = () => ghost.remove();
  };
  const end = (mode) => {
    const s = st; if (!s) return;
    unlisten();
    if (mode === 'drop' && s.T && s.T.ok && insideArea()) {
      const T = s.T, m = payloadOf(T);
      if (isNoop(T)) mode = 'cancel';
      else {
        const gr = s.ghost.getBoundingClientRect(), from = new Map();
        s.items.forEach((i) => from.set(itemKey(i), { left: gr.left, top: gr.top }));
        let res;
        cleanup(); st = null;
        const flip = treeFlip(root, () => (res = opts.onMove?.(m)), { from, abort: () => res === false });
        if (res === false) flyBack(s.ghost, s.srcRect);
        else if (flip) {
          const removeGhost = () => s.ghost.remove();
          flip.then(removeGhost, removeGhost);
        } else s.ghost.remove();
        stopClick(); if (opts.onEnd) opts.onEnd(); return;
      }
    } else if (mode === 'drop' && s.out && s.accept && opts.onDropOutside && opts.onDropOutside(outsideInfo()) !== false) {
      cleanup(); st = null; s.ghost.remove(); stopClick(); if (opts.onEnd) opts.onEnd(); return;
    } else mode = 'cancel';
    cleanup(); st = null;
    if (s.out && opts.onOutside) opts.onOutside(null);
    flyBack(s.ghost, rowOf(s.items[0]).getBoundingClientRect());
    stopClick(); if (opts.onEnd) opts.onEnd();
  };
  const onMoveDoc = (e) => {
    if (press && !st) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < tokNum('--space-2xs')) return;
      const item = press.item; press = null; begin(item, e);
    }
    if (!st) return;
    st.x = e.clientX; st.y = e.clientY; place();
  };
  const unlisten = () => { removeEventListener('pointermove', onMoveDoc, true); removeEventListener('pointerup', onUp, true); removeEventListener('pointercancel', onCancel, true); removeEventListener('keydown', onKey, true); };
  const onUp = (e) => {
    if (press && !st) { press = null; unlisten(); return; }
    if (st) { st.x = e.clientX; st.y = e.clientY; if (insideArea()) st.T = evaluate(st.x, st.y); end('drop'); }
  };
  const onCancel = () => { if (press && !st) { press = null; unlisten(); return; } end('cancel'); };
  const onKey = (e) => { if (e.key === 'Escape' && (st || press)) { if (st) { e.preventDefault(); e.stopPropagation(); end('cancel'); } else { press = null; unlisten(); } } };

  const onDown = (e) => {
    if (e.button !== 0 || e.pointerType === 'touch' || e.ctrlKey || e.metaKey || e.shiftKey || st) return;
    const row = e.target.closest('.navrow'); if (!row || !root.contains(row)) return;
    const ctl = e.target.closest('input, textarea, select, button, a, [contenteditable], [data-nodrag]');
    if (ctl && ctl !== row && row.contains(ctl)) return;
    const chain = row.parentElement.matches('.chat-chain') && row === row.parentElement.firstElementChild;
    const item = row.matches('summary') ? row.parentElement : chain ? row.parentElement : row;
    if (!item.matches(ITEM) || !['ws', 'grp', 'chat'].includes(item.dataset.kind)) return;
    if (opts.canDrag && opts.canDrag(item.dataset.kind, item.dataset.id, item) === false) return;
    press = { item, x: e.clientX, y: e.clientY };
    addEventListener('pointermove', onMoveDoc, true); addEventListener('pointerup', onUp, true); addEventListener('pointercancel', onCancel, true); addEventListener('keydown', onKey, true);
  };
  root.addEventListener('pointerdown', onDown);
  root.addEventListener('dragstart', (e) => { if (press || st) e.preventDefault(); });

  return {
    flip: (fn) => treeFlip(root, fn),
    cancel: () => { if (st) end('cancel'); },
    destroy: () => { root.removeEventListener('pointerdown', onDown); root.classList.remove('tree-dnd'); },
  };
}
