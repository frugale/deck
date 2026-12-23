// In-app notification settings, timing and rendering shared by the Deck windows.
export const KINDS = ['progress', 'chat', 'failed', 'update', 'account'];
const KIND_DEFAULTS = { progress: true, chat: true, failed: true, update: true, account: false };
export const POSITIONS = ['top-left', 'top-right', 'bottom-left', 'bottom-right'];
// Seconds a notice stays; 0 is until the person closes it.
export const DURATIONS = ['5', '8', '15', '0'];
export const MAX_VISIBLE = ['2', '3', '5'];
const DEFAULTS = { position: 'bottom-right', duration: '8', max: '3' };
// Progress ends on its own and a failure needs a decision, so neither closes by the clock.
const STICKY = new Set(['progress', 'failed']);
export const isSticky = (kind) => STICKY.has(kind);

// The settings, read from storage each time, like the summaries settings.
export function readSettings(storage) {
  const choose = (name, choices) => {
    const stored = storage.getItem(`notify.${name}`);
    return choices.includes(stored) ? stored : DEFAULTS[name];
  };
  const kinds = Object.fromEntries(KINDS.map((kind) => {
    const stored = storage.getItem(`notify.kind.${kind}`);
    return [kind, stored === null ? KIND_DEFAULTS[kind] : stored === 'true'];
  }));
  return {
    position: choose('position', POSITIONS),
    duration: Number(choose('duration', DURATIONS)),
    max: Number(choose('max', MAX_VISIBLE)),
    system: storage.getItem('notify.system') === 'true',
    kinds,
  };
}

// The stack, oldest first. The same key is the same event. Notices without a kind are always enabled.
// now, schedule and cancel stand in for Date.now, setTimeout and clearTimeout.
export function createNotifications({ storage, onChange = () => {}, now = Date.now, schedule = setTimeout, cancel = clearTimeout }) {
  let items = [];
  let expanded = false;
  let paused = false;
  let lastId = 0;
  const settings = () => readSettings(storage);
  const durationOf = (item) => item.sticky || isSticky(item.kind) ? null : item.duration ?? (settings().duration * 1000 || null);

  function arm(item) {
    cancel(item.timer);
    item.timer = null;
    if (item.remaining === null || paused) return;
    item.startedAt = now();
    item.timer = schedule(() => close(item.id), item.remaining);
  }
  function changed() {
    if (items.length <= settings().max) expanded = false;
    onChange();
  }
  function close(id, reason) {
    const item = items.find((entry) => entry.id === id);
    if (!item) return;
    cancel(item.timer);
    items = items.filter((entry) => entry !== item);
    changed();
    item.onClose?.(reason);
  }
  const closeWhere = (test) => {
    for (const item of items.filter(test)) close(item.id);
  };

  return {
    // Refreshing the same key restarts its clock. A duration override is in milliseconds. Returns null when the kind is off.
    show({ key, title, kind, tone = 'accent', body = '', actions = [], progress = null, sticky = false, duration,
      icon = null, meta = '', error = '', dismissible = true, onClose = null }) {
      if (kind !== undefined && !settings().kinds[kind]) return null;
      const spec = { key, title, kind, tone, body, actions, progress, sticky, duration, icon, meta, error, dismissible, onClose };
      let item = items.find((entry) => entry.key === key);
      if (item) Object.assign(item, spec);
      else {
        item = { id: ++lastId, ...spec, timer: null };
        items.push(item);
      }
      item.remaining = durationOf(item);
      arm(item);
      changed();
      return item.id;
    },
    // The summaries queue: one notice while it has work, gone when it ends. counts is { done, total, active }.
    syncProgress(counts, title, body = '') {
      if (!counts?.active || !(counts.total > 0)) return this.closeKey('progress');
      this.show({ key: 'progress', kind: 'progress', title, body, progress: { done: counts.done, total: counts.total } });
    },
    close,
    closeKey: (key) => closeWhere((item) => item.key === key),
    // After a settings change: what is switched off goes away.
    apply() {
      const { kinds } = settings();
      closeWhere((item) => item.kind !== undefined && !kinds[item.kind]);
      for (const item of items) {
        if (item.duration !== undefined || item.sticky || isSticky(item.kind)) continue;
        item.remaining = durationOf(item);
        arm(item);
      }
      changed();
    },
    // Time stops while the pointer is on the stack or the window is in the background.
    pause(on) {
      if (paused === on) return;
      paused = on;
      for (const item of items) {
        if (on && item.timer) {
          item.remaining = Math.max(0, item.remaining - (now() - item.startedAt));
          cancel(item.timer);
          item.timer = null;
        } else if (!on) arm(item);
      }
    },
    toggleExpanded() {
      expanded = !expanded;
      changed();
    },
    // What to draw, oldest first: the newest "max", and how many older ones the "+N more" row stands for.
    view() {
      const { max } = settings();
      const hidden = expanded ? 0 : Math.max(0, items.length - max);
      return { items: items.slice(hidden), more: hidden, collapsible: expanded && items.length > max };
    },
    has: (key) => items.some((item) => item.key === key),
  };
}


export function noticeDuration(text, hasAction) {
  const style = getComputedStyle(document.documentElement);
  const minimum = parseFloat(style.getPropertyValue('--dur-notice-min'));
  const perCharacter = parseFloat(style.getPropertyValue('--dur-notice-character'));
  return Math.max(minimum, text.length * perCharacter) + (hasAction ? minimum : 0);
}

// Every window uses the same stack and settings. Draw only changed content so a refreshed notice keeps its entrance and focus.
export function mountNotifications(stack, t, { onChange, renderTitle } = {}) {
  const node = (tag, className, content = '') => {
    const element = document.createElement(tag);
    element.className = className;
    element.textContent = content;
    return element;
  };
  const icon = (id, className = 'icon') => {
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    const use = document.createElementNS(ns, 'use');
    svg.setAttribute('class', className);
    svg.setAttribute('aria-hidden', 'true');
    use.setAttribute('href', `#${id}`);
    svg.append(use);
    return svg;
  };
  const notifications = createNotifications({
    storage: localStorage,
    onChange: () => {
      drawNotifications();
      onChange?.();
    },
  });
  const moreButton = node('button', 'btn toast__more');
  moreButton.type = 'button';
  moreButton.onclick = () => notifications.toggleExpanded();
  let nodes = new Map();

  function makeToast() {
    const element = node('div', 'toast');
    const close = node('button', 'btn btn--icon btn--ghost toast__x');
    close.type = 'button';
    close.setAttribute('aria-label', t('notify.close'));
    close.dataset.tip = t('notify.close');
    close.append(icon('i-x'));
    const mark = node('span', 'toast__mark');
    mark.setAttribute('aria-hidden', 'true');
    const title = node('b', 'toast__title');
    const meta = node('span', 'toast__meta');
    const bar = node('div', 'toast__bar');
    bar.append(node('i', ''));
    const body = node('p', 'toast__body');
    const acts = node('div', 'toast__acts');
    const error = node('p', 'toast__body toast__error');
    error.setAttribute('role', 'alert');
    element.append(mark, title, meta, close, bar, body, acts, error);
    const toast = { element, close, mark, title, meta, bar, body, acts, error };
    close.onclick = () => notifications.close(toast.item.id);
    return toast;
  }

  function fillToast(toast, item) {
    toast.item = item;
    const { element, close, mark, title, meta, bar, body, acts, error } = toast;
    element.className = `toast toast--${item.tone}`;
    if (toast.icon !== item.icon) {
      mark.replaceChildren(item.icon ? icon(item.icon) : node('span', 'toast__dot'));
      toast.icon = item.icon;
    }
    if (toast.titleText !== item.title) {
      toast.clearTitle?.();
      title.textContent = item.title;
      toast.clearTitle = renderTitle?.(title, item);
      toast.titleText = item.title;
    }
    for (const [part, value] of [[body, item.body], [error, item.error],
      [meta, item.progress ? `${item.progress.done} / ${item.progress.total}` : item.meta]]) {
      if (part.textContent !== value) part.textContent = value;
      part.hidden = !value;
    }
    bar.hidden = !item.progress;
    close.hidden = !item.dismissible || Boolean(item.progress);
    if (item.progress) bar.firstChild.style.setProperty('--p', (item.progress.percent ?? 100 * item.progress.done / item.progress.total) / 100);

    const actions = JSON.stringify(item.actions.map(({ label, tip, icon }) => [label, tip, icon]));
    if (toast.actions === actions) return;
    toast.actions = actions;
    acts.replaceChildren(...item.actions.map((action, index) => {
      const button = node('button', index ? 'btn toast__btn' : 'btn btn--accent toast__btn', action.label);
      button.type = 'button';
      if (action.tip) button.dataset.tip = action.tip;
      if (action.icon) button.prepend(icon(action.icon, 'icon icon--sm'));
      button.onclick = () => {
        const current = toast.item.actions[index];
        if (!current.keep) notifications.close(toast.item.id, 'action');
        current.run(button);
      };
      return button;
    }));
  }

  function drawNotifications() {
    const { items, more, collapsible } = notifications.view();
    stack.dataset.position = readSettings(localStorage).position;
    const shown = new Map();
    for (const item of items) {
      const toast = nodes.get(item.id) ?? makeToast();
      fillToast(toast, item);
      shown.set(item.id, toast);
    }
    for (const [id, toast] of nodes) {
      if (shown.has(id)) continue;
      toast.clearTitle?.();
      toast.element.remove();
    }
    nodes = shown;
    moreButton.textContent = collapsible ? t('notify.fewer') : t('notify.more', { count: more });
    moreButton.setAttribute('aria-expanded', String(collapsible));
    if (!more && !collapsible) moreButton.remove();
    const list = [...(more || collapsible ? [moreButton] : []), ...[...shown.values()].map(({ element }) => element)];
    list.forEach((element, index) => {
      if (stack.children[index] !== element) stack.insertBefore(element, stack.children[index] ?? null);
    });
    syncPause();
  }

  const syncPause = () => notifications.pause(document.hidden || stack.matches(':hover, :focus-within'));
  for (const event of ['pointerenter', 'pointerleave', 'focusin', 'focusout']) {
    stack.addEventListener(event, () => queueMicrotask(syncPause));
  }
  document.addEventListener('visibilitychange', syncPause);
  window.addEventListener('storage', (event) => {
    if (event.key === null || event.key.startsWith('notify.')) notifications.apply();
  });
  drawNotifications();
  return notifications;
}
