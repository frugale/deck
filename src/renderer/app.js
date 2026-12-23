import { Terminal } from '../../node_modules/@xterm/xterm/lib/xterm.mjs';
import { FitAddon } from '../../node_modules/@xterm/addon-fit/lib/addon-fit.mjs';
import { matchSessions } from './palette.mjs';
import { applySessions, groupChats, indexedHistory } from './chats.mjs';
import { RULE_KEYS, withChain, setActive, emptyDiff, hasRules, chainOf, rulesRoot } from './rules.mjs';
import { parseMarkdown } from './markdown.mjs';
import { catalog, shortModel, sortByScore, unavailableModels } from './opencode-models.mjs';
import { nextTrustAnswer, terminalTrustPromptKey } from './trust.mjs';
import { loginNotices } from './notices.mjs';
import { trimSilence, encodeWav, joinChunks, dictatedText, afterLeftover, promptRow } from './voice.mjs';
import { loadLocale, applyI18n, t, tp, languages, currentLanguage, pickLanguage, ago } from './i18n.mjs';
import { initTooltips, tooltipPlacement } from './tips.mjs';
import { createSummaries, lineCapacity, lineChars, lineRoom, visualLines, LINE_MIN, NEEDED_LINES, SUMMARY_ITEMS, TOKENS_PER_TEXT, taskItem, commandItem } from './summaries.mjs';
import { mountNotifications, noticeDuration, readSettings as readNotifySettings } from './notifications.mjs';
import { capPassed, capReached, passCap, switchTarget } from './caps.mjs';
import { deckFrugalItems, fallbackFrugalRows, frugalItem, isFrugalServer, isFrugalSettingsCommand, itemText, optionEntry, parseFrugalValue, projectFolders, projectName, serializeFrugalValue } from './frugal-settings.mjs';

import { deckAccount, expandHome, groupMessages, moveGroupOptions, moveGroupTree, rebase, under } from './move-folder.mjs';
import { PROJECT_ROOT, canPlace, cleanPath, coalesce, effectiveFolder, folderChange, folderNameError, iconAbout, joinFolder, nameError, ownerKey, ownsFolder, pathError, replacedCount, sessionsHome } from './projects.mjs';
import * as Split from './split.mjs';
import { treeDrag } from './tree-drag.mjs';

await loadLocale();
deck.setLanguage(currentLanguage()).catch((error) => console.warn('i18n:language', error));
applyI18n();

const $ = (id) => document.getElementById(id);
const stage = $('stage');
const settingsDialog = $('settings-dialog');
const chats = new Map();
const ZOOM_MIN = 80;
const ZOOM_MAX = 150;
const ZOOM_STEP = 10;
const ZOOM_DEFAULT = 100;
const BASE_TERM_FONT_SIZE = 14;

function readZoom(key) {
  const percent = Number(localStorage.getItem(key));
  return percent >= ZOOM_MIN && percent <= ZOOM_MAX && percent % ZOOM_STEP === 0 ? percent : ZOOM_DEFAULT;
}

let deckZoom = readZoom('deckZoom');
let terminalZoom = readZoom('terminalZoom');
let terminalFollowsDeck = localStorage.getItem('terminalFollowsDeck') !== 'false';
const deckScale = () => deckZoom / ZOOM_DEFAULT;
const terminalScale = () => terminalZoom / deckZoom;
const termFontSize = () => BASE_TERM_FONT_SIZE * terminalScale();
let activeId = null;
const CLAUDE_UPDATE_NOTICE = 'update:claude-code';
const CLAUDE_LAST_SEEN = 'update.claude.lastSeen';
let claudeVersion;
let claudeHadOldChats = false;
let claudeUpdateWithoutNotice = false;
let deckUpdateAvailable = false;

const token = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('class', 'icon');
  svg.setAttribute('aria-hidden', 'true');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.append(use);
  return svg;
}

// Copies the symbol's shapes in place of <use>, so CSS can reach them: the working icon animates its levels.
function inlineIcon(name) {
  const symbol = $(`i-${name}`);
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', symbol.getAttribute('viewBox'));
  svg.append(...[...symbol.children].map((shape) => shape.cloneNode(true)));
  return svg;
}

const STATUS_LABEL = { working: t('chat.status.working'), waiting: t('chat.status.waiting'), replied: t('chat.status.replied'), compacted: t('chat.status.compacted') };
// Chats in the middle of a turn, highlighted in the tabs while the switch dialog asks about them.
let switchBusy = new Set();

function disclosure() {
  const chevron = icon('chevron');
  chevron.classList.add('disclosure');
  return chevron;
}
// Scale HTML layers so the working mark can animate on the compositor.
function workingIcon() {
  const pulse = document.createElement('span');
  pulse.className = 'pulse';
  const svg = inlineIcon('working');
  for (const path of [...svg.children]) {
    const level = document.createElement('span');
    const bar = svg.cloneNode(false);
    bar.append(path);
    level.append(bar);
    pulse.append(level);
  }
  return pulse;
}

function statusIcon(status) {
  if (!status) return icon('terminal');
  const mark = status === 'working' ? workingIcon() : inlineIcon(status === 'compacted' ? 'compact' : status);
  mark.classList.add('icon', 'status', `status--${status}`);
  mark.setAttribute('role', 'img');
  mark.setAttribute('aria-label', STATUS_LABEL[status]);
  return mark;
}

// A chat at work shows the kit's working icon in its tab: the terminal frame with three moving levels. Other states keep their marks.
function tabStatusIcon(status) {
  if (status !== 'working') return statusIcon(status);
  const ns = 'http://www.w3.org/2000/svg';
  const draw = (tag, attrs) => {
    const svg = document.createElementNS(ns, 'svg');
    svg.setAttribute('viewBox', '0 0 16 16');
    svg.setAttribute('aria-hidden', 'true');
    const shape = document.createElementNS(ns, tag);
    for (const [name, value] of Object.entries(attrs)) shape.setAttribute(name, value);
    svg.append(shape);
    return svg;
  };
  const mark = node('span', 'st st--frame is-running');
  mark.setAttribute('role', 'img');
  mark.setAttribute('aria-label', STATUS_LABEL.working);
  const pulse = node('span', 'pulse');
  for (const d of ['M5 6.5v3', 'M8 5v6', 'M11 6v4']) {
    const level = node('span');
    level.append(draw('path', { d }));
    pulse.append(level);
  }
  mark.append(draw('rect', { x: '1.75', y: '2.5', width: '12.5', height: '11', rx: '2.5' }), pulse);
  return mark;
}

// Intersection accounts for clipped tabs, collapsed sections and scrolled-out rows.
const animatedStatus = '.status--working, .st:is(.is-running, .is-retrying, .is-background, .is-live), .btn[aria-busy="true"]';
const statusVisibility = new IntersectionObserver((entries) => {
  for (const { target, intersectionRatio } of entries) {
    target.classList.toggle('is-animating', target.isConnected && intersectionRatio >= 0.001 && target.matches(animatedStatus));
  }
}, { threshold: 0.001 });
function watchStatus(element) {
  if (element.isConnected && element.matches(animatedStatus)) statusVisibility.observe(element);
  else {
    statusVisibility.unobserve(element);
    element.classList.remove('is-animating');
  }
}
function watchStatusTree(element) {
  if (element.nodeType !== Node.ELEMENT_NODE) return;
  if (element.matches(animatedStatus)) watchStatus(element);
  if (element.firstElementChild) element.querySelectorAll(animatedStatus).forEach(watchStatus);
}
const statusChanges = new MutationObserver((records) => {
  for (const record of records) {
    if (record.type === 'attributes') watchStatus(record.target);
    else {
      record.removedNodes.forEach(watchStatusTree);
      record.addedNodes.forEach(watchStatusTree);
    }
  }
});
function observeStatus(container) {
  watchStatusTree(container);
  statusChanges.observe(container, { childList: true, subtree: true, attributes: true, attributeFilter: ['aria-busy'] });
}
document.querySelectorAll('#tabs, #groups, #info-panel, #stage-head, dialog, [popover]').forEach(observeStatus);

const ROW_STATE = { working: 'is-running', waiting: 'is-waiting', replied: 'is-replied' };
function setRowStatus(row, status) {
  row.classList.toggle('is-attention', Boolean(chats.get(row.dataset.session)?.attention));
  // A sidebar row always leads with its status mark; an earlier session has none.
  if (row.classList.contains('navrow')) {
    if (row.classList.contains('session--earlier')) return;
    const id = row.dataset.session;
    // Only an open chat's mark needs its session: looking up every row took half a second with thousands of chats.
    const session = (chats.has(id) && currentIndex?.sessions?.find((s) => s.id === id)) || { id };
    row.firstElementChild.replaceWith(sideChatStatus(session));
    const shown = chats.get(id)?.status;
    for (const [name, state] of Object.entries(ROW_STATE)) row.classList.toggle(state, name === shown);
    return;
  }
  row.querySelector('.session__status')?.remove();
  if (!status) return;
  const svg = statusIcon(status);
  svg.classList.add('session__status');
  row.prepend(svg);
}

// A chat at work shows the kit's working icon in the sidebar as in its tab; other states keep their marks.
// One source for the tab, the stage head and the sidebar row: an idle chat shows the terminal icon.
function sideChatStatus(session) {
  const chat = chats.get(session.id);
  if (chat?.state === 'exited' && chat.exitCode) return projectChatStatus({ session });
  return tabStatusIcon(chat?.status ?? null);
}

function drawStatus(chat) {
  chat.tab?.querySelector('.tab__open').firstElementChild.replaceWith(tabStatusIcon(chat.status));
  for (const row of $('groups').querySelectorAll(`[data-session="${chat.id}"]`)) setRowStatus(row, chat.status);
  drawProjectStatus(chat.id);
  render();
}

// Moving a tab re-inserts it, which would replay its entrance; is-sorting turns that off for the move.
// The other tabs then slide from where they were, so a drag shows where the tab lands.
function moveTab(move) {
  const tabs = $('tabs');
  const was = new Map([...tabs.querySelectorAll('.tab')].map((tab) => [tab, tab.getBoundingClientRect().left]));
  tabs.classList.add('is-sorting');
  move();
  tabs.getBoundingClientRect();
  tabs.classList.remove('is-sorting');
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  for (const [tab, left] of was) {
    const dx = (left - tab.getBoundingClientRect().left) / deckScale();
    if (dx) tab.animate([{ translate: `${dx}px 0` }, { translate: '0 0' }], { duration: 160, easing: 'cubic-bezier(0.2, 0, 0, 1)' });
  }
}

function togglePin(chat) {
  chat.pinned = !chat.pinned;
  moveTab(() => {
    const lastPinned = [...$('tabs').querySelectorAll('.tab.is-pinned')].filter((tab) => tab !== chat.tab).pop();
    if (lastPinned) lastPinned.after(chat.tab);
    else $('tabs').prepend(chat.tab);
  });
  chat.tab.classList.toggle('is-pinned', chat.pinned);
  render();
}

let draggedTab = null;

const STATE_LABEL = {
  starting: () => t('chat.state.starting'),
  running: () => t('chat.state.running'),
  exited: (chat) => t('chat.state.exited', { code: chat.exitCode }),
  error: () => t('chat.state.failed'),
};

function tabElement(chat) {
  const tab = document.createElement('div');
  tab.className = 'navrow tab';
  tab.chat = chat; // A handoff in the same tab hands the element to the new chat.
  const open = document.createElement('button');
  open.type = 'button';
  open.className = 'tab__open';
  const label = document.createElement('span');
  label.className = 'tab__label';
  open.append(statusIcon(null), label);
  open.onclick = () => activate(tab.chat.id);
  const close = document.createElement('button');
  close.type = 'button';
  close.className = 'tab__close btn btn--ghost btn--xs btn--icon';
  const closeMark = icon('x');
  closeMark.classList.add('icon--sm');
  close.append(closeMark);
  close.onclick = () => closeChat(tab.chat.id);
  close.dataset.tip = t('tab.close.tip');
  tab.addEventListener('auxclick', (event) => {
    if (event.button !== 1) return;
    event.preventDefault();
    closeChat(tab.chat.id);
  });
  tab.addEventListener('mousedown', (event) => {
    if (event.button === 1) event.preventDefault();
  });
  tab.addEventListener('contextmenu', (event) => {
    event.preventDefault();
    const { chat } = tab;
    openMenu(event.clientX, event.clientY, [
      ...tabSplitItems(chat),
      { label: chat.pinned ? t('tab.unpin') : t('tab.pin'), run: () => togglePin(chat) },
      { label: t('common.close'), run: () => closeChat(chat.id) },
    ], tab);
  });
  tab.draggable = true;
  tab.addEventListener('dragstart', (event) => {
    draggedTab = tab;
    event.dataTransfer.effectAllowed = 'move';
    tab.classList.add('is-dragging');
  });
  tab.addEventListener('dragend', () => {
    tab.classList.remove('is-dragging');
    draggedTab = null;
    syncTabGroup(); // A tab dropped into or out of the split block goes back to where its chat belongs.
  });
  // Pinned tabs sort among themselves, the rest after them.
  tab.addEventListener('dragover', (event) => {
    if (!draggedTab || draggedTab === tab || draggedTab.classList.contains('is-pinned') !== tab.classList.contains('is-pinned')) return;
    event.preventDefault();
    // A sliding tab's box is mid-flight, and measuring it would swap the pair back.
    if (tab.getAnimations().length) return;
    const { left, width } = tab.getBoundingClientRect();
    const before = event.clientX < left + width / 2;
    if ((before ? tab.previousElementSibling : tab.nextElementSibling) !== draggedTab) moveTab(() => tab[before ? 'before' : 'after'](draggedTab));
  });
  tab.addEventListener('drop', (event) => event.preventDefault());
  const acts = node('span', 'navrow__acts');
  acts.append(close);
  tab.append(open, acts);
  return tab;
}

// In split view the tabs of the split chats join one block, placed where the first of them was.
let tabGroup;
function tabGroupElement() {
  if (tabGroup) return tabGroup;
  tabGroup = node('div', 'tabgrp');
  tabGroup.setAttribute('role', 'group');
  tabGroup.setAttribute('aria-label', t('tab.group.tip'));
  tabGroup.mark = node('span', 'tabgrp__mark');
  tabGroup.mark.dataset.tip = t('tab.group.tip');
  const glyph = icon('layout-cols');
  glyph.classList.add('icon--sm');
  tabGroup.mark.append(glyph);
  return tabGroup;
}
function syncTabGroup() {
  const tabs = $('tabs');
  const flat = [...tabs.querySelectorAll('.tab')];
  const wanted = new Set(split ? splitIds().map((id) => chats.get(id)?.tab) : []);
  let want = flat.filter((tab) => wanted.has(tab));
  if (want.length < 2) want = [];
  const have = tabGroup?.isConnected ? [...tabGroup.querySelectorAll(':scope > .tab')] : [];
  if (!want.length && tabGroup?.isConnected && !have.length) tabGroup.remove();
  if (want.length === have.length && want.every((tab, i) => tab === have[i]) && (!want.length || tabGroup.parentElement === tabs)) return;
  moveTab(() => {
    const rest = flat.filter((tab) => !want.includes(tab));
    if (!want.length) {
      tabGroup.remove();
      tabs.append(...rest);
      return;
    }
    const group = tabGroupElement();
    const before = flat.slice(0, flat.indexOf(want[0])).filter((tab) => !want.includes(tab)).length;
    group.replaceChildren(group.mark, ...want);
    tabs.append(...rest.slice(0, before), group, ...rest.slice(before));
  });
}

// Tabs that do not fit at their minimum width go into the More tabs menu; the active tab always stays visible.
const tabsMore = $('tabs-more');
const tabsMoreMenu = $('m-tabs');
const moreList = $('m-tabs-list');
const moreCount = $('tabs-more-n');
let overTabs = [];
let fitFrame = 0;
function fitTabs() {
  const tabs = $('tabs');
  const all = [...tabs.querySelectorAll('.tab')];
  const active = chats.get(activeId)?.tab;
  const exceedsWidth = (element) => element.scrollWidth > element.clientWidth;
  const overflowing = () => exceedsWidth(tabs) || (tabGroup?.isConnected && exceedsWidth(tabGroup));
  for (const tab of all) tab.classList.remove('is-over');
  tabsMore.hidden = true;
  const over = [];
  if (overflowing()) {
    tabsMore.hidden = false;
    moreCount.textContent = '1';
    for (let i = all.length - 1; i >= 0 && overflowing(); i--) {
      if (all[i] === active) continue;
      all[i].classList.add('is-over');
      over.unshift(all[i]);
      moreCount.textContent = over.length;
    }
    tabsMore.hidden = !over.length;
  }
  const changed = over.length !== overTabs.length || over.some((tab, i) => tab !== overTabs[i]);
  overTabs = over;
  if (!tabsMoreMenu.matches(':popover-open')) return;
  if (!over.length) tabsMoreMenu.hidePopover();
  else if (changed) drawMoreTabs();
}
const fitTabsSoon = () => { fitFrame ||= requestAnimationFrame(() => { fitFrame = 0; fitTabs(); }); };
new ResizeObserver(fitTabsSoon).observe(tabsMore.parentElement);
new MutationObserver(fitTabsSoon).observe($('tabs'), { childList: true, subtree: true });

function drawMoreTabs() {
  const restoreFocus = moreList.contains(document.activeElement);
  moreList.replaceChildren(...overTabs.map((tab, i) => {
    const item = node('button', 'menu__item');
    item.type = 'button';
    item.role = 'menuitem';
    item.autofocus = i === 0;
    item.append(tabStatusIcon(tab.chat.status), node('span', 'navrow__t', tab.chat.name));
    item.onclick = () => {
      tabsMoreMenu.hidePopover();
      activate(tab.chat.id);
    };
    return item;
  }));
  if (restoreFocus) moreList.firstElementChild?.focus();
}
tabsMoreMenu.addEventListener('beforetoggle', (event) => {
  if (event.newState === 'open') drawMoreTabs();
});


// Rows play row-out before the redraw that takes them away.
async function leaveRows(rows) {
  if (!rows.length || !motionAllowed()) return;
  for (const row of rows) row.classList.add('is-row-out');
  await Promise.allSettled(rows.flatMap((row) => row.getAnimations().map((animation) => animation.finished)));
}

function fadeOut(element) {
  element.classList.add('leaving');
  Promise.allSettled(element.getAnimations().map((animation) => animation.finished)).then(() => element.remove());
}

function render() {
  if (claudeVersion) drawClaudeRestarts();
  syncSplit();
  saveOpenChats();
  // Tabs persist between renders: rebuilding them would replay the fade-in on every state change.
  for (const chat of chats.values()) {
    chat.name = currentIndex?.sessions?.find((s) => s.id === chat.id)?.title ?? chat.name;
    if (chat.mic) drawMic(chat, chat.state === 'running' || chat.state === 'starting');
    if (chat.id === activeId) drawInfo(chat);
    chat.tab ??= $('tabs').appendChild(tabElement(chat));
    const open = chat.tab.querySelector('.tab__open');
    const close = chat.tab.querySelector('.tab__close');
    const label = open.querySelector('.tab__label');
    summaryTitle(label, 'tabs', chat.name, 'tab');
    open.dataset.tip = [chat.name, [chat.cwd, STATUS_LABEL[chat.status]].filter(Boolean).join(' \u00b7 ')].join('\n');
    open.setAttribute('aria-label', chat.name);
    for (const el of [open, chat.tab]) {
      if (chat.id === activeId) el.setAttribute('aria-current', 'true');
      else el.removeAttribute('aria-current');
    }
    chat.tab.classList.toggle('tab--busy', switchBusy.has(chat.id) || Boolean(chat.pluginRefresh));
    close.setAttribute('aria-label', t('tab.close.label', { name: chat.name }));
    if (chat.editPanel) chat.editPanel.hidden = chat.id !== activeId && !paneEls.has(chat.id);
    if (chat.composer) chat.composer.hidden = chat.id !== activeId && !paneEls.has(chat.id);
  }
  syncTabGroup();
  fitTabsSoon();
  // Again once every chat has its tab and its current name.
  paintPanes();
  paintPaneBadges();
  syncPaneDetailsClock();

  const chat = chats.get(activeId);
  $('empty').hidden = Boolean(chat);
  drawStageHead(chat);
  $('readout').hidden = !chat && $('record').getAttribute('aria-pressed') !== 'true';
  syncInfoPanel();
  const notice = chat?.error ?? (chat?.pluginRefresh ? t(chat.refreshWhy === 'rules' ? 'rules.restart.when-idle' : 'update.restart.when-idle') : '');
  $('notice').hidden = !notice;
  bindSummary($('notice'), 'errors', notice);
  drawHandoff();
  drawCap();
  $('mcp-servers').disabled = !chat;
  $('path').disabled = !chat;
  $('path').querySelector('span').textContent = chat?.cwd ?? '';
  if (!chat) return;
  drawMeters();
}

// The stage's head row follows the active chat: its mark, its title and, past one session, how many it went through. Panes carry their own heads, so a split hides it.
function drawStageHead(chat) {
  const head = $('stage-head');
  head.hidden = !chat || Boolean(split);
  if (head.hidden) return;
  const earlier = chatsById.get(currentIndex?.sessions?.find((s) => s.id === chat.id)?.chatId);
  const count = earlier ? earlier.earlier.length + 1 : 0;
  const signature = JSON.stringify([chat.id, chat.status, chat.name, count]);
  if (head.painted === signature) return;
  head.painted = signature;
  const mark = $('st-mark');
  const status = tabStatusIcon(chat.status);
  mark.replaceChildren(status);
  $('st-title').textContent = chat.name;
  const chip = $('st-chip');
  chip.hidden = count < 2;
  if (count < 2) return;
  chip.replaceChildren(icon('topic'), t('stage.sessions', { count }));
  chip.dataset.tip = t('stage.sessions.tip', { count });
}

const notifyStack = $('notify-stack');
const notifications = mountNotifications(notifyStack, t, {
  onChange: drawUpdateBadge,
  renderTitle: (title, item) => {
    if (item.key !== 'undo') return;
    bindSummary(title, 'notifications', item.title);
    return () => boundSummaries.delete(title);
  },
});

// Only the topmost modal accepts clicks. Keep the stack there and use the top layer to clear the dialog's clip and scale.
const notifyDialogs = new Set();
document.addEventListener('beforetoggle', (event) => {
  const dialog = event.target;
  if (!(dialog instanceof HTMLDialogElement)) return;
  notifyDialogs.delete(dialog);
  if (event.newState === 'open') notifyDialogs.add(dialog);
  queueMicrotask(() => {
    const host = [...notifyDialogs].findLast((candidate) => candidate.matches('dialog:modal')) ?? document.body;
    if (notifyStack.parentElement === host) return;
    if (notifyStack.matches(':popover-open')) notifyStack.hidePopover();
    if (host === document.body) notifyStack.removeAttribute('popover');
    else notifyStack.setAttribute('popover', 'manual');
    if (notifyStack.isConnected) host.moveBefore(notifyStack, null);
    else host.append(notifyStack);
    if (host !== document.body) notifyStack.showPopover();
  });
}, true);

// A system notification as well, when the window is minimized or not in front and the webview allows it.
const systemNotices = () => typeof Notification !== 'undefined';
function systemNotice(title, body, open) {
  if (!readNotifySettings(localStorage).system || !systemNotices() || Notification.permission !== 'granted') return;
  if (!document.hidden && document.hasFocus()) return;
  try {
    const popup = new Notification(title, { body });
    popup.onclick = () => {
      window.focus();
      open?.();
      popup.close();
    };
  } catch { /* The webview refused it: the in-app notice is still there. */ }
}

// System notifications can invoke the first action when that action does not need to keep the notice open.
function notify(spec) {
  const id = notifications.show(spec);
  const [first] = spec.actions ?? [];
  if (id !== null) systemNotice(spec.title, spec.body, first && !first.keep ? first.run : undefined);
  return id;
}

// Kind 1: the summaries queue, one notice while it has work.
function syncSummaryNotice() {
  notifications.syncProgress(summaries.progress(), t('notify.summary.title'), t('notify.summary.body', { tokens: TOKENS_PER_TEXT.toLocaleString(currentLanguage()) }));
}

// Kind 1 too: chats moving to another account or restarting, one notice until the last one is back.
function chatsProgress(total, title) {
  let done = 0;
  const draw = () => notifications.show({ key: 'chats-progress', kind: 'progress', title, progress: { done, total } });
  if (total) draw();
  return {
    step() { done += 1; draw(); },
    end() { notifications.closeKey('chats-progress'); },
  };
}

// Kind 2: where the chime plays. Looking at the chat, or the window coming back to it, closes the notice.
function noticeChat(chat, status) {
  notify({
    key: `chat:${chat.id}:${status}`,
    kind: 'chat',
    tone: status === 'waiting' ? 'accent' : 'ok',
    title: t(status === 'waiting' ? 'notify.chat.waiting' : 'notify.chat.done', { name: chat.name }),
    body: chat.cwd ? folderName(chat.cwd) : '',
    actions: [{ label: t('notify.chat.open'), run: () => activate(chat.id) }],
  });
}
function closeChatNotices(id) {
  notifications.closeKey(`chat:${id}:waiting`);
  notifications.closeKey(`chat:${id}:replied`);
}

// Kind 3: failed tasks, delegates and commands in the chat whose details are open. The first read only learns what already failed.
// A notice holds its builder, so a summary that arrives later replaces the reason it shows.
const failureNotices = new Map();
const commandKey = (command) => `${command.shell}:${command.taskId ?? ''}:${command.at}:${command.command}`;
const failedTask = (task) => ['failed', 'timeout', 'changed'].includes(taskState(task));
const failedCommand = (command) => command.status === 'failed' || command.status === 'timeout';
function taskFailure(chat, task) {
  const type = task.key.includes(':agent-') && task.key.endsWith('.jsonl') ? 'subagent' : task.kind === 'run' ? 'run' : 'delegate';
  const title = activityTitle(task);
  const reason = triesOf(task).at(-1)?.reason || task.result || '';
  return {
    key: `failed:${chat.id}:${task.key}`,
    kind: 'failed',
    tone: 'bad',
    title: t(`notify.failed.${type === 'run' ? 'command' : type === 'subagent' ? 'task' : 'delegate'}`, { title }),
    body: reason ? summaries.view(task.cause === 'account' ? 'errors' : 'failures', reason) : t('notify.failed.no-reason'),
    actions: [{ label: t('notify.failed.details'), run: () => showFailure(chat.id, task.key) }],
  };
}
function commandFailure(chat, command) {
  return {
    key: `failed:${chat.id}:${commandKey(command)}`,
    kind: 'failed',
    tone: 'bad',
    title: t('notify.failed.command', { title: activityTitle(command) }),
    body: command.exit != null ? t('info.status.exit', { code: command.exit }) : TASK_STATUS.failed,
    actions: [{ label: t('notify.failed.details'), run: () => showFailure(chat.id, commandKey(command)) }],
  };
}
function noticeFailures(chat, tasks, commands) {
  const found = [
    ...tasks.filter(failedTask).map((task) => [task.key, () => taskFailure(chat, task)]),
    ...commands.filter(failedCommand).map((command) => [commandKey(command), () => commandFailure(chat, command)]),
  ];
  const first = !chat.failSeen;
  chat.failSeen ??= new Set();
  for (const [key, build] of found) {
    if (chat.failSeen.has(key)) continue;
    chat.failSeen.add(key);
    if (first) continue;
    const spec = build();
    failureNotices.set(spec.key, build);
    notify(spec);
  }
}
function refreshFailureNotices() {
  for (const [key, build] of failureNotices) {
    if (notifications.has(key)) notifications.show(build());
    else failureNotices.delete(key);
  }
}
// Opens the chat's details panel at its Tasks section, scrolls to the row of one task and flashes it.
async function showTask(chatId, id) {
  if (!chats.has(chatId)) return;
  if (chatId !== activeId) activate(chatId);
  if (!infoPanelOpen) $('info-toggle').click();
  $('info-subagents').open = true;
  const key = `${chatId}:${id}`;
  const find = () => [...$('info-panel').querySelectorAll('[data-card]')].find((row) => row.dataset.card === key || row.dataset.card.endsWith(`:${id}`));
  for (let tries = 0; tries < 10; tries++) {
    infoTasksExpanded = true;
    drawSubagents(infoTasks, infoCommands);
    const row = find();
    if (row) {
      row.scrollIntoView({ block: 'nearest' });
      row.classList.remove('is-flash');
      void row.offsetWidth;
      row.classList.add('is-flash');
      row.addEventListener('animationend', () => row.classList.remove('is-flash'), { once: true });
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

// Opens the chat, its details panel and the row's card, waiting for the first read of a panel that was closed.
async function showFailure(chatId, key) {
  if (!chats.has(chatId)) return;
  activate(chatId);
  if (!infoPanelOpen) $('info-toggle').click();
  for (const id of ['info-subagents', 'info-commands']) $(id).open = true;
  const find = () => [...$('info-panel').querySelectorAll('[data-card]')].find((row) => row.dataset.card === key);
  for (let tries = 0; tries < 10; tries++) {
    infoTasksExpanded = infoCommandsExpanded = infoMonitorsExpanded = true;
    drawSubagents(infoTasks, infoCommands);
    drawCommands(infoCommands);
    const row = find();
    if (row) {
      row.scrollIntoView({ block: 'nearest' });
      return openCard(row, true);
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

// Kind 4: an update to install, once per build or release.
let noticedUpdate = '';
function noticeUpdate(found) {
  const source = found?.local?.path ?? found?.remote?.url;
  const id = found?.local ? `local:${found.local.built}` : found?.remote?.version;
  if (!source || id === noticedUpdate) return;
  const shown = notify({
    key: `update:${id}`,
    kind: 'update',
    tone: 'ok',
    title: found.local ? t('notify.update.local') : t('notify.update.title', { version: found.remote.version }),
    body: t('notify.update.body'),
    actions: [{ label: t('update.restart-and-update'), keep: true, run: (button) => installUpdate(source, button) }],
  });
  if (shown !== null) noticedUpdate = id;
}

// Kind 5: the primary account changed, or an account reached a limit. The first read of the accounts only learns the state.
const limitedAccounts = new Set();
let accountsKnown = false;
function noticeAccounts(before, after) {
  const known = accountsKnown;
  accountsKnown = true;
  const nameOf = (id) => [...after.accounts, ...after.others].find((account) => account.id === id)?.name ?? id;
  if (known && before.primary && after.primary && before.primary !== after.primary) {
    notify({ key: `account:primary:${after.primary}`, kind: 'account', title: t('notify.account.switched', { name: nameOf(after.primary) }) });
  }
  const limited = new Map();
  for (const account of after.accounts) {
    for (const [label, limit] of accountLimits(account)) {
      if (limit?.pct >= 100) limited.set(`${account.id}:${label}`, [account.name, [label, limit.resetsAt && resetLabel(limit.resetsAt)].filter(Boolean).join(' · ')]);
    }
  }
  for (const account of after.others) {
    if (account.exhaustedUntil && !['errors', 'config'].includes(account.benchReason)) limited.set(`${account.id}:bench`, [account.name, resetLabel(account.exhaustedUntil)]);
  }
  for (const [key, [name, body]] of limited) {
    if (known && !limitedAccounts.has(key)) notify({ key: `account:limit:${key}`, kind: 'account', tone: 'bad', title: t('notify.account.limit', { name }), body });
  }
  limitedAccounts.clear();
  for (const key of limited.keys()) limitedAccounts.add(key);
}

// A segmented control shows a value by checking its radio; none matches when the value is unset.
const checkSeg = (seg, value) => { for (const radio of seg.querySelectorAll('input[type=radio]')) radio.checked = radio.value === String(value); };

// Settings > Notifications.
function syncNotifySettings() {
  const settings = readNotifySettings(localStorage);
  checkSeg($('settings-notify-position'), settings.position);
  $('settings-notify-duration').value = String(settings.duration);
  $('settings-notify-max').value = String(settings.max);
  for (const input of document.querySelectorAll('[data-notify-kind]')) input.checked = settings.kinds[input.dataset.notifyKind];
  $('notify-system-row').hidden = !systemNotices();
  $('settings-notify-system').checked = settings.system && systemNotices() && Notification.permission === 'granted';
  $('notify-system-warn').hidden = true;
}
const setNotify = (name, value) => {
  localStorage.setItem(`notify.${name}`, value);
  syncNotifySettings();
  notifications.apply();
  syncSummaryNotice();
};
$('settings-notify-position').onchange = (event) => setNotify('position', event.target.value);
$('settings-notify-duration').onchange = (event) => setNotify('duration', event.target.value);
$('settings-notify-max').onchange = (event) => setNotify('max', event.target.value);
for (const input of document.querySelectorAll('[data-notify-kind]')) input.onchange = () => setNotify(`kind.${input.dataset.notifyKind}`, input.checked);
$('settings-notify-system').onchange = async (event) => {
  const toggle = event.target;
  if (toggle.checked && Notification.permission !== 'granted') {
    const answer = await Notification.requestPermission().catch(() => 'denied');
    if (answer !== 'granted') {
      toggle.checked = false;
      $('notify-system-warn').hidden = false;
      return localStorage.setItem('notify.system', false);
    }
  }
  $('notify-system-warn').hidden = true;
  localStorage.setItem('notify.system', toggle.checked);
};

// Summaries: a summarized title keeps the original in its tip, a summarized detail gets a link to it.
// Settings > Providers > Usage > Deck AI features: the model each feature runs on, kept by ai_models.rs. Summaries use AI
// unless this says local, so the queue reads it as its AI switch instead of keeping a second one.
const aiChoices = { summaries: 'local', titles: 'sonnet', ask: 'haiku', mcp: 'haiku' };
let aiFallback = true;
const summaries = createSummaries({
  storage: { getItem: (key) => (key === 'summaries.ai' ? String(aiChoices.summaries !== 'local') : localStorage.getItem(key)) },
  lookup: (items) => window.__TAURI__.core.invoke('summary_lookup', { items }),
  make: (text, mode) => window.__TAURI__.core.invoke('summary_make', { text, mode }),
  onChange: () => drawSummaries(),
  onProgress: syncSummaryNotice,
  onError: (error) => deck.debugLog('ui', `summary failed: ${error}`),
});
const shownInFull = new Set(); // The details the person opened with "Show original".
const boundSummaries = new Map(); // Elements outside the redrawn lists.
let summaryRedraw = 0;
let accountState = { primary: null, accounts: [], others: [] };
let accountsLoading = null;
let accountsError = '';
const WARN_PCT = 80;
const DAY_MS = 86400000;
const resetDay = new Intl.DateTimeFormat('en-US', { weekday: 'short', hour: 'numeric', minute: '2-digit' });
const failureLabels = {
  causes: { account: t('clean.col.account'), env: t('task.cause.environment'), brief: t('task.cause.brief'), code: t('task.cause.code'), frugal: t('settings.frugal.title') },
  limit: (time) => t('usage.limit-until', { time }),
  errors: (time) => t('usage.errors-until', { time }),
  config: (time) => t('usage.config-until', { time }),
};
const benchTime = resetDay;
const resetExact = new Intl.DateTimeFormat('en-US', { dateStyle: 'medium', timeStyle: 'short' });
const compact = new Intl.NumberFormat('en-US', { notation: 'compact' });
const usd = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' });

// A reading whose window already reset says nothing about the current one.
const liveLimit = (limit) => (limit && (!limit.resetsAt || limit.resetsAt * 1000 > Date.now()) ? limit : null);

function spanText(ms) {
  const minutes = Math.max(1, Math.round(ms / 60000));
  if (minutes < 60) return tp('time.minutes', minutes);
  if (minutes < 1440) {
    const hours = tp('time.hours', Math.floor(minutes / 60));
    return minutes % 60 ? t('time.hours-minutes', { hours, minutes: tp('time.minutes', minutes % 60) }) : hours;
  }
  return t('time.days-hours', { days: tp('time.days', Math.floor(minutes / 1440)), hours: tp('time.hours', Math.floor((minutes % 1440) / 60)) });
}

function resetLabel(resetsAt) {
  const ms = resetsAt * 1000 - Date.now();
  return t('usage.resets', { time: ms < DAY_MS ? t('usage.reset-in', { duration: spanText(ms) }) : resetDay.format(resetsAt * 1000) });
}

const limitTip = (label, limit) => (limit.resetsAt ? t('usage.reset-time', { label, time: resetExact.format(limit.resetsAt * 1000) }) : t('usage.no-reset', { label }));

function node(tag, className, text) {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (text !== undefined) element.textContent = text;
  return element;
}

function resetNode(tag, className, limit) {
  const element = node(tag, className, limit.resetsAt ? resetLabel(limit.resetsAt) : '');
  if (limit.resetsAt) element.dataset.reset = limit.resetsAt;
  return element;
}

// The `.empty` pattern for a panel's loading, empty and error states; an error passes retry to get a Retry button.
function emptyState(text, retry, retryLabel = t('common.retry')) {
  const box = node('div', 'empty');
  box.append(node('p', '', text));
  if (retry) {
    const button = node('button', 'btn', retryLabel);
    button.type = 'button';
    button.onclick = retry;
    box.append(button);
  }
  return box;
}

// The loading state of a list or panel: the same box as an empty one, with a spinner.
function loadingState(text = t('common.loading')) {
  const box = emptyState(text);
  box.setAttribute('role', 'status');
  box.firstChild.classList.add('is-loading');
  return box;
}

function usageMeter(label, limit) {
  const meter = Object.assign(node('meter'), { min: 0, max: 100, low: 60, high: 80, optimum: 0, value: limit.pct });
  meter.setAttribute('aria-label', t('usage.meter.used', { label }));
  return meter;
}

function askRename(account) {
  ask({
    title: t('account.rename.title'),
    text: t('account.rename.hint'),
    value: account.name,
    action: t('common.rename'),
    run: (name) => deck.renameAccount(account.id, name),
  });
}

function accountName(account, details) {
  const button = node('button', 'btn btn--ghost account__name', account.name);
  button.type = 'button';
  button.dataset.tip = [account.email, ...details, t('account.rename.tip')].filter(Boolean).join('\n');
  button.onclick = () => askRename(account);
  return button;
}

function report(result) {
  if (!result?.error) return;
  ask({ title: t('clean.col.account'), text: result.error, action: t('common.close'), run: () => {} });
  bindSummary($('ask-text'), 'errors', result.error);
}

// Voice: the dock's mic records here, whisper.cpp transcribes in the main process, and the text lands at the cursor unsent.
const VOICE_RATE = 16000;
const voiceMode = () => localStorage.getItem('voiceMode') ?? 'off';
const voiceModel = () => localStorage.getItem('voiceModel') ?? 'medium';
const voiceLanguage = () => localStorage.getItem('voiceLanguage') ?? 'en';
const voiceDevice = () => localStorage.getItem('voiceDevice');
// Answered from Settings, so WebView2 never shows its own permission prompt.
const allowsMic = () => localStorage.getItem('allowMic') !== 'false';
const allowsClipboard = () => localStorage.getItem('allowClipboard') !== 'false';
const applyPermissions = () => deck.setPermissions(allowsMic(), allowsClipboard());
applyPermissions();
// tokens.css derives every accent shade from --accent-hue, --accent-l and --accent-c, so a new color repaints the app at once;
// terminals keep their own copy. Each entry is [name, hue, lightness, chroma]; the hue is what is saved, so it must be unique.
const ACCENTS = [
  [t('settings.appearance.accent.rose'), 12.5],
  [t('settings.appearance.accent.deep-red'), 25, '70%', 0.18],
  [t('settings.appearance.accent.red'), 35],
  [t('settings.appearance.accent.orange'), 57.5],
  [t('settings.appearance.accent.yellow'), 80],
  [t('settings.appearance.accent.lime'), 102.5],
  [t('settings.appearance.accent.chartreuse'), 125],
  [t('settings.appearance.accent.green'), 147.5],
  [t('settings.appearance.accent.emerald'), 170],
  [t('settings.appearance.accent.teal'), 192.5],
  [t('settings.appearance.accent.cyan'), 215],
  [t('settings.appearance.accent.sky'), 237.5],
  [t('settings.appearance.accent.blue'), 260],
  [t('settings.appearance.accent.deep-indigo'), 270, '68%', 0.17],
  [t('settings.appearance.accent.indigo'), 282.5],
  [t('settings.appearance.accent.violet'), 305],
  [t('settings.appearance.accent.magenta'), 327.5],
  [t('settings.appearance.accent.deep-magenta'), 335, '70%', 0.22],
  [t('settings.appearance.accent.pink'), 350],
  [t('settings.appearance.accent.slate'), 250, '76%', 0.025],
];
const savedAccent = () => ACCENTS.find(([, hue]) => String(hue) === localStorage.getItem('accentHue'));
const accentHue = () => {
  const hue = Number(localStorage.getItem('accentHue'));
  return savedAccent()?.[1] ?? (localStorage.getItem('accentHue') !== null && hue >= 0 && hue <= 360 ? hue : 80);
};
const applyAccent = () => {
  const [, hue = accentHue(), lightness = '82%', chroma = 0.15] = savedAccent() ?? [];
  document.documentElement.style.setProperty('--accent-hue', hue);
  document.documentElement.style.setProperty('--accent-l', lightness);
  document.documentElement.style.setProperty('--accent-c', chroma);
  for (const chat of chats.values()) chat.term.options.theme = { ...chat.term.options.theme, selectionBackground: token('--color-accent-soft') };
  paintWindowIcon().catch((error) => console.warn('window icon', error));
};
// deck-icon.svg with the green (#3FD99C) swapped for the accent; the OS wants plain RGBA pixels.
const iconSvg = (green) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256"><rect width="256" height="256" rx="56" fill="#15171C"/><g transform="translate(28,28) scale(2)"><defs><mask id="g" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100"><rect width="100" height="100" fill="#fff"/><rect x="8" y="24" width="68" height="68" rx="14" fill="#000" stroke="#000" stroke-width="10"/></mask><mask id="f" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100"><rect width="100" height="100" fill="#fff"/><g transform="translate(42,58) scale(0.56) translate(-50,-50)"><path d="M46,90 V40 A22,22 0 0 1 68,18 H80" fill="none" stroke="#000" stroke-width="16"/><path d="M20,48 H38" fill="none" stroke="#000" stroke-width="16"/></g></mask></defs><rect x="24" y="8" width="68" height="68" rx="14" fill="#FFFFFF" mask="url(#g)"/><rect x="8" y="24" width="68" height="68" rx="14" fill="${green}" mask="url(#f)"/></g></svg>`;
let iconPaint = 0;
const paintWindowIcon = async () => {
  const paint = ++iconPaint;
  const probe = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  probe.canvas.width = probe.canvas.height = 1;
  probe.fillStyle = token('--color-accent');
  probe.fillRect(0, 0, 1, 1);
  const [r, g, b] = probe.getImageData(0, 0, 1, 1).data;
  const image = new Image();
  image.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(iconSvg(`rgb(${r},${g},${b})`))}`;
  await image.decode();
  if (paint !== iconPaint) return;
  const context = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  context.canvas.width = context.canvas.height = 256;
  context.drawImage(image, 0, 0, 256, 256);
  const { data, width, height } = context.getImageData(0, 0, 256, 256);
  await window.__TAURI__.core.invoke('set_window_icon', { rgba: Array.from(data), width, height });
};
applyAccent();
const decimal = new Intl.NumberFormat('en-US', { maximumFractionDigits: 1 });
const sizeText = (bytes, unit = 1000) => (bytes >= unit ** 3 ? t('voice.size-gb', { size: decimal.format(bytes / unit ** 3) }) : t('voice.size-mb', { size: decimal.format(bytes / unit ** 2) }));
const voiceError = (text) => ask({ title: t('settings.voice.title'), text, action: t('common.close'), run: () => {} });
let recording = null;
let downloadingFor = null;
// Whether the chosen local model is on disk; null until checked or when local dictation is off.
let voiceReady = null;

async function checkVoice() {
  deck.setVoiceMode(voiceMode());
  const status = voiceMode() === 'local' ? await deck.voiceStatus(voiceModel()) : null;
  voiceReady = status ? !status.error && status.needs === 0 : null;
  for (const chat of chats.values()) drawChat(chat);
}

function setVoice(chat, state, percent) {
  chat.voice = state;
  chat.voicePercent = percent;
  drawChat(chat);
  const mic = chat.editPanel?.querySelector('.editor__mic');
  if (!mic) return;
  mic.setAttribute('aria-pressed', String(state === 'listening' && recording?.area?.form === chat.editPanel));
  mic.disabled = Boolean(state) && state !== 'listening';
}

deck.onVoiceProgress((received, total) => {
  if (downloadingFor) setVoice(downloadingFor, 'downloading', Math.floor((received / total) * 100));
});

// Claude Code records while Space is held, and a terminal sends a held key as repeated presses (checked with 2.1.322).
const HOLD_MS = 30;

// Opens the microphone and draws its live spectrum on the chat's voice control while it records.
async function openMic(chat) {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { deviceId: voiceDevice() ? { exact: voiceDevice() } : undefined, channelCount: 1, echoCancellation: true, noiseSuppression: true } });
  const context = new AudioContext({ sampleRate: VOICE_RATE });
  const source = context.createMediaStreamSource(stream);
  // The live spectrum: 128 bins of 62.5 Hz at 16 kHz, and speech lives in the first 64 (up to 4 kHz).
  const analyser = context.createAnalyser();
  analyser.fftSize = 256;
  analyser.smoothingTimeConstant = 0.6;
  source.connect(analyser);
  const bins = new Uint8Array(analyser.frequencyBinCount);
  const wave = chat.mic.querySelector('.term-mic__wave');
  const paint = wave.getContext('2d');
  const BARS = 16;
  const meter = () => {
    paint.clearRect(0, 0, wave.width, wave.height);
    if (recording?.context !== context) return;
    analyser.getByteFrequencyData(bins);
    paint.fillStyle = getComputedStyle(wave).color;
    const slot = wave.width / BARS;
    for (let bar = 0; bar < BARS; bar++) {
      const peak = Math.max(...bins.subarray(bar * 4, bar * 4 + 4));
      const height = Math.max(4, (peak / 255) * wave.height);
      paint.fillRect(bar * slot + 2, (wave.height - height) / 2, slot - 4, height);
    }
    requestAnimationFrame(meter);
  };
  requestAnimationFrame(meter);
  return { stream, context, source };
}

async function holdToTalk(chat) {
  if (!chat.voiceOn) {
    const result = await switchChatProcess(chat, { id: chat.id, accountId: chat.account, cols: chat.cols, rows: chat.rows, bypass: chat.bypassOn, admin: chat.adminOn });
    if (result.stopped) chat.state = 'error';
    if (result.error) chat.error = result.error;
    if (result.stopped || result.error) render();
    if (result.error && !result.stopped) setTimeout(() => {
      if (chat.error !== result.error) return;
      chat.error = null;
      render();
    }, 5000);
    return;
  }
  let mic = {};
  try {
    mic = await openMic(chat);
  } catch {} // Only the spectrum needs it: Claude Code records on its own.
  recording = { chat, stream: mic.stream, context: mic.context, hold: setInterval(() => deck.input(chat.id, ' '), HOLD_MS) };
  setVoice(chat, 'listening');
}

// Claude Code reads the prompt file back and redraws before it takes the held Space.
const EDIT_SETTLE_MS = 500;

// area: the Ctrl+G panel's text, which takes local dictation in place of the terminal.
async function toggleDictation(chat, area) {
  if (recording) return stopDictation();
  if (chat.voice) return;
  if (voiceMode() === 'anthropic') {
    if (!area) return holdToTalk(chat);
    // Claude Code waits on this editor, so the text goes back to its prompt and the dictation follows it there.
    area.form.requestSubmit();
    return setTimeout(() => holdToTalk(chat), EDIT_SETTLE_MS);
  }
  const model = voiceModel();
  const status = await deck.voiceStatus(model);
  if (status.error) return voiceError(status.error);
  if (status.needs > 0) {
    const size = sizeText(status.needs);
    const message = status.cli
      ? t('voice.download.model', { model, size })
      : t('voice.download.files', { model, size });
    if (!await askConfirm(t('voice.download.title'), message, t('voice.download.action'))) return;
    downloadingFor = chat;
    setVoice(chat, 'downloading');
    const result = await deck.voicePrepare(model);
    downloadingFor = null;
    setVoice(chat, null);
    checkVoice();
    if (result.error) return voiceError(result.error);
  }
  try {
    const { stream, context, source } = await openMic(chat);
    // frugal: ScriptProcessorNode is deprecated; an AudioWorklet module from 'self' is the upgrade.
    const processor = context.createScriptProcessor(4096, 1, 1);
    const chunks = [];
    processor.onaudioprocess = (event) => chunks.push(new Float32Array(event.inputBuffer.getChannelData(0)));
    source.connect(processor);
    processor.connect(context.destination);
    recording = { chat, stream, context, chunks, area };
    setVoice(chat, 'listening');
  } catch (error) {
    voiceError(t('voice.mic-unavailable', { error: error.message }));
  }
}

async function stopDictation() {
  const { chat, stream, context, chunks, hold, area } = recording;
  recording = null;
  clearInterval(hold);
  for (const track of stream?.getTracks() ?? []) track.stop();
  await context?.close();
  // Claude Code transcribes once the spaces stop, and types the text into its prompt.
  if (hold) {
    setVoice(chat, null);
    return chat.term.focus();
  }
  const samples = trimSilence(joinChunks(chunks), VOICE_RATE);
  if (!samples.length) {
    setVoice(chat, null);
    return voiceError(t('voice.no-speech'));
  }
  setVoice(chat, 'transcribing');
  const result = await deck.voiceTranscribe({ audio: encodeWav(samples, VOICE_RATE), model: voiceModel(), language: voiceLanguage() });
  setVoice(chat, null);
  if (result.error) return voiceError(result.error);
  if (!result.text || !chats.has(chat.id)) return;
  if (area?.isConnected) {
    area.focus();
    insertText(area, result.text);
  } else {
    chat.term.paste(result.text);
    chat.term.focus();
  }
}

function showVoiceOptions() {
  for (const row of document.querySelectorAll('.settings__voice')) row.hidden = voiceMode() !== 'local';
}

async function confirmAccountAction(title, message, action, run) {
  const confirmed = await askConfirm(title, message, action, true);
  if (confirmed) report(await run());
}

// Free OpenCode models and API keys have no sign-in.
const freeModel = (model) => /[-:]free$/.test(model);
const delegateSignsIn = (account) => {
  const models = account.models?.length ? account.models : [account.model ?? ''];
  return !keyKind(account.kind) && !(account.kind === 'opencode' && models.every(freeModel));
};

// Claude accounts sign in, sign out and delete their config folder; delegates sign in again when logged out and are removed from frugal.
function accountMenu(account, opener) {
  if (account.kind === HIGGSFIELD) return [
    { label: t('account.key.change'), run: () => changeKey(account, opener) },
    { separator: true },
    { label: t('account.key.delete.action'), danger: true, run: () => confirmAccountAction(
      t('account.key.delete.title', { name: account.name }),
      t('account.key.delete.text'),
      t('account.key.delete.action'),
      async () => { await deck.higgsfieldDeleteKey(); setAccounts(await deck.getAccounts()); },
    ) },
  ];
  const items = [{ label: t('account.rename.menu'), run: () => askRename(account) }];
  if ('kind' in account) {
    if (!account.signedIn && ACCOUNT_KINDS.has(account.kind) && delegateSignsIn(account)) items.push({ label: t('account.steps.sign-in'), run: () => signInAccount(account, opener) });
    if (account.capsApply === 'ok') items.push({ label: t('account.limits.menu'), run: () => askLimits(account, opener) });
    if (keyKind(account.kind)) items.push({ label: t('account.key.change'), run: () => changeKey(account, opener) }, { label: t('account.spend.menu'), run: () => askSpend(account, opener) });
    if (account.kind === 'opencode') items.push({ label: t('account.models.view'), run: () => askModels(account, opener) });
    items.push({ separator: true }, { label: t('account.remove.action'), danger: true, run: () => confirmAccountAction(
      t('account.remove.title', { name: account.name }),
      t('account.remove.text'),
      t('account.remove.action'),
      () => removeDelegate(account),
    ) });
    return items;
  }
  if (account.signedIn === false) items.push({ label: t('account.steps.sign-in'), run: () => signInAccount(account, opener) });
  else if (account.signedIn) items.push({ label: t('account.sign-out.action'), run: () => confirmAccountAction(
    t('account.sign-out.title', { name: account.name }),
    t(account.id === 'main' ? 'account.sign-out.main' : 'account.sign-out.text'),
    t('account.sign-out.action'),
    () => deck.logout(account.id),
  ) });
  if (account.capsApply === 'ok') items.push({ label: t('account.limits.menu'), run: () => askLimits(account, opener) });
  if (account.configDir && account.id !== 'main') items.push({ separator: true }, { label: t('account.delete.action'), danger: true, run: () => confirmAccountAction(
    t('account.delete.title', { name: account.name }),
    t('account.delete.text', { folder: account.configDir }),
    t('account.delete.action'),
    () => deck.removeAccount(account.id),
  ) });
  return items;
}

// The menu opens from the more button or a right-click anywhere on the account, over the panel, which stays open.
function withMenu(target, account) {
  const button = moreButton(account.name, () => accountMenu(account, button));
  button.classList.replace('group__new', 'account__more');
  button.classList.toggle('btn--ghost', target.classList.contains('acct'));
  button.dataset.account = account.id;
  target.oncontextmenu = (event) => {
    event.preventDefault();
    openMenu(event.clientX, event.clientY, accountMenu(account, button), target);
  };
  return button;
}

// What the panel says under a name: that there is no login, and a warning when another account shares it. The email is in the name's tooltip.
function loginLines(account) {
  const lines = account.signedIn ? [] : [node('span', 'account__email', t('account.signed-out'))];
  if (account.sameLogin.length) lines.push(node('span', 'account__detail is-warn', t('account.same-sign-in', { names: account.sameLogin.join(', ') })));
  return lines;
}

const accountLimits = (account) => [
  [t('usage.five-hour'), liveLimit(account.limits?.fiveHour)],
  [t('usage.weekly'), liveLimit(account.limits?.sevenDay)],
];

// One limit as a label, its reset and percent on a line, with a full-width bar under them.
function limitRow(label, limit) {
  const row = node('div', 'limit');
  row.dataset.tip = limitTip(label, limit);
  const used = node('span', 'limit__pct', t('common.percent', { percent: Math.round(limit.pct) }));
  used.classList.toggle('is-warn', limit.pct >= WARN_PCT);
  row.append(node('span', 'limit__label', label), resetNode('span', 'limit__reset', limit), used, usageMeter(label, limit));
  return row;
}

// The slider and the number mirror each other; the Limits dialog saves the number.
function capControl(account, field, label) {
  const value = account.caps?.[field] ?? 100;
  const row = node('label', 'cap');
  const slider = Object.assign(node('input'), { type: 'range', min: 0, max: 100, step: 5, value });
  slider.setAttribute('aria-label', label);
  const number = Object.assign(node('input'), { type: 'number', min: 0, max: 100, step: 5, value, name: field, required: true });
  number.setAttribute('aria-label', label);
  slider.oninput = () => { number.value = slider.value; };
  number.oninput = () => { slider.value = number.value; };
  row.append(node('span', 'cap__label', label), slider, number);
  return row;
}

const limitsDialog = $('limits-dialog');
let limitsFor = null;

function askLimits(account, opener) {
  limitsFor = { account, opener };
  $('limits-title').textContent = t('account.limits.title', { name: account.name });
  $('limits-error').textContent = '';
  $('limits-caps').replaceChildren(capControl(account, 'fiveHour', t('usage.max-five-hour')), capControl(account, 'sevenDay', t('usage.max-weekly')));
  limitsDialog.showModal();
}

$('limits-form').onsubmit = async (event) => {
  event.preventDefault();
  const { account } = limitsFor;
  const { fiveHour, sevenDay } = event.target.elements;
  const caps = { fiveHour: Number(fiveHour.value), sevenDay: Number(sevenDay.value) };
  const save = $('limits-save');
  save.disabled = true;
  save.setAttribute('aria-busy', 'true');
  try {
    for (const [field, value] of Object.entries(caps)) await deck.setAccountCap(account.id, field, value);
    limitsDialog.close();
    const text = t('account.limits.saved', { name: account.name });
    if (settingsDialog.open) showStatus('accounts-status', text);
    else showUndo(text, () => { for (const field of Object.keys(caps)) deck.setAccountCap(account.id, field, account.caps?.[field] ?? 100); });
  } catch (error) {
    $('limits-error').textContent = t('account.limits.error', { error });
  } finally {
    save.disabled = false;
    save.removeAttribute('aria-busy');
  }
};
$('limits-cancel').onclick = () => limitsDialog.close();
// The panel redraws on every status line, so focus goes back to the same account's More button if the first one is gone.
limitsDialog.addEventListener('close', () => {
  const { account, opener } = limitsFor;
  (opener.isConnected ? opener : settingsDialog.querySelector(`.account__more[data-account="${CSS.escape(account.id)}"]`))?.focus();
});

// The first local day of the spend period, as frugal writes spend.since: YYYY-MM-DD.
function periodStart(period, now = new Date()) {
  const day = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  if (period === 'week') day.setDate(day.getDate() - (day.getDay() + 6) % 7);
  else if (period === 'month') day.setDate(1);
  else if (period === 'quarter') day.setMonth(day.getMonth() - day.getMonth() % 3, 1);
  else if (period === 'year') day.setMonth(0, 1);
  const pad = (n) => String(n).padStart(2, '0');
  return `${day.getFullYear()}-${pad(day.getMonth() + 1)}-${pad(day.getDate())}`;
}

// An API key's spend this period as a limit row: against its spend limit with a bar, or the amount alone. Spend from an earlier period counts as none.
function spendRow(account) {
  const period = account.spendPeriod ?? 'month';
  const spent = account.spend?.since === periodStart(period) ? Number(account.spend.usd) || 0 : 0;
  const label = t('account.spend.label');
  const row = node('div', 'limit');
  if (typeof account.spendLimit !== 'number') {
    row.append(node('span', 'limit__label', label), node('span', 'limit__reset', t(`account.spend.this.${period}`, { spent: usd.format(spent) })));
    return row;
  }
  const pct = account.spendLimit > 0 ? Math.min(100, (spent / account.spendLimit) * 100) : 100;
  const used = node('span', 'limit__pct', t('common.percent', { percent: Math.round(pct) }));
  used.classList.toggle('is-warn', pct >= WARN_PCT);
  row.append(node('span', 'limit__label', label),
    node('span', 'limit__reset', t(`account.spend.of.${period}`, { spent: usd.format(spent), limit: usd.format(account.spendLimit) })),
    used, usageMeter(label, { pct }));
  return row;
}

const spendDialog = $('spend-dialog');
let spendFor = null;

function askSpend(account, opener) {
  spendFor = { account, opener };
  $('spend-title').textContent = t('account.spend.title', { name: account.name });
  $('spend-error').textContent = '';
  $('spend-amount').value = account.spendLimit ?? '';
  $('spend-period').value = account.spendPeriod ?? 'month';
  $('spend-remove').disabled = typeof account.spendLimit !== 'number';
  spendDialog.showModal();
}

// Saving or removing the limit shows at once in the account's spend row.
async function saveSpend(args, button) {
  const { account } = spendFor;
  button.disabled = true;
  button.setAttribute('aria-busy', 'true');
  try {
    const result = await deck.accountCli(['limit', account.id, ...args]);
    if (result.code !== 0) throw new Error(result.last || t('account.error.command-exit', { code: result.code }));
    spendDialog.close();
    setAccounts(await deck.getAccounts());
  } catch (error) {
    $('spend-error').textContent = t('account.spend.error', { error: error?.message ?? String(error) });
  } finally {
    button.disabled = false;
    button.removeAttribute('aria-busy');
  }
}

$('spend-form').onsubmit = (event) => {
  event.preventDefault();
  saveSpend([$('spend-amount').value.trim(), $('spend-period').value], $('spend-save'));
};
$('spend-remove').onclick = () => saveSpend(['off'], $('spend-remove'));
$('spend-cancel').onclick = () => spendDialog.close();
spendDialog.addEventListener('close', () => {
  const { account, opener } = spendFor;
  (opener.isConnected ? opener : settingsDialog.querySelector(`.account__more[data-account="${CSS.escape(account.id)}"]`))?.focus();
});

// Model ids as [provider, names] pairs in the order the providers first appear.
function groupModels(models) {
  const groups = new Map();
  for (const model of models) {
    const [provider, ...rest] = model.split('/');
    if (!groups.has(provider)) groups.set(provider, []);
    groups.get(provider).push(rest.join('/'));
  }
  return groups;
}

// The last list `opencode models` returned, shared by the pickers and the accounts list; null until one succeeds.
let opencodeListed = null;
let opencodeListing = null;
let opencodeAsked = false;

function listOpencodeModels(force = false) {
  if (!force && opencodeListed) return Promise.resolve(opencodeListed);
  if (!force && opencodeListing) return opencodeListing;
  opencodeAsked = true;
  opencodeListing = deck.opencodeModels(force)
    .then((models) => { opencodeListed = models; drawAccounts(); return models; })
    .finally(() => { opencodeListing = null; });
  return opencodeListing;
}


// A model's data policy badge and benchmark score, where the catalog knows them.
function modelFacts(id) {
  const { policy, benchmark } = catalog.models[id] ?? {};
  const facts = policy ? [node('span', `tag ${policy === 'trains' ? 'tag--warn' : 'tag--cause'}`, t(`account.models.policy.${policy}`))] : [];
  if (benchmark) {
    const link = Object.assign(node('a', 'model-score', t('common.label-value', { label: benchmark.name, value: benchmark.score })), { href: benchmark.source });
    link.dataset.tip = benchmark.source;
    link.onclick = (event) => { event.preventDefault(); openLink(benchmark.source); };
    facts.push(link);
  }
  return facts;
}

// The models the installed OpenCode lists, as checkboxes grouped by provider with a filter. The first one picked is the account's default.
// The backend lists them on start() and again on Refresh, so the picker only shows loading, error and the list.
function modelPicker(root) {
  const picked = new Set();
  let error = '';
  let loading = false;
  let disabled = false;
  const filter = Object.assign(node('input'), { type: 'search', autocomplete: 'off', spellcheck: false, placeholder: t('account.models.filter') });
  filter.setAttribute('aria-label', t('account.models.filter'));
  const filterField = node('label', 'organize__field');
  filterField.append(filter);
  const refresh = node('button', 'btn', t('account.models.refresh'));
  refresh.type = 'button';
  const list = node('div', 'models__list');
  list.setAttribute('role', 'group');
  list.setAttribute('aria-label', t('account.models.label'));
  const bar = node('div', 'models__bar');
  bar.append(filterField, refresh);
  const asOf = new Date(`${catalog.asOf}T00:00`).toLocaleDateString(currentLanguage(), { dateStyle: 'medium' });
  const sources = node('p', 'models__hint', t('account.models.sources', { date: asOf }));
  root.replaceChildren(node('span', 'models__label', t('account.models.label')), bar, list, node('p', 'models__hint', t('account.models.hint')), sources);
  root.classList.add('models');

  function draw() {
    refresh.disabled = loading || disabled;
    refresh.toggleAttribute('aria-busy', loading);
    if (loading) return list.replaceChildren(loadingState());
    if (error) return list.replaceChildren(emptyState(error, () => load(false)));
    const query = filter.value.trim().toLowerCase();
    const shown = [...new Set([...(opencodeListed ?? []), ...picked])].filter((model) => model.toLowerCase().includes(query));
    if (!shown.length) return list.replaceChildren(emptyState(t(query ? 'account.models.no-match' : 'account.models.empty')));
    list.replaceChildren(...[...groupModels(shown)].map(([provider, names]) => {
      const group = node('div', 'models__group');
      group.setAttribute('role', 'group');
      group.setAttribute('aria-label', provider);
      group.append(node('span', 'models__provider', provider));
      const ids = names.map((name) => `${provider}/${name}`);
      for (const id of provider === 'opencode' ? sortByScore(ids) : ids) {
        const name = id.slice(provider.length + 1);
        const row = node('label', 'organize__check');
        const box = Object.assign(node('input'), { type: 'checkbox', checked: picked.has(id), disabled });
        box.onchange = () => { box.checked ? picked.add(id) : picked.delete(id); };
        row.append(box, node('span', '', name));
        const line = node('div', 'model-line');
        line.append(row, ...(provider === 'opencode' ? modelFacts(id) : []));
        group.append(line);
      }
      return group;
    }));
  }

  async function load(force) {
    loading = true;
    error = '';
    draw();
    try { await listOpencodeModels(force); } catch (cause) { error = t('account.models.error', { error: cause?.message ?? String(cause) }); }
    loading = false;
    draw();
  }

  refresh.onclick = () => load(true);
  filter.oninput = draw;
  draw();
  return {
    start() {
      if (loading) return;
      if (!opencodeListed) { if (!error) load(false); } else if (error) { error = ''; draw(); }
    },
    selected: () => [...picked],
    // Replaces the selection and clears the filter; the fetched list stays.
    reset(selection = []) { picked.clear(); selection.forEach((model) => picked.add(model)); filter.value = ''; draw(); },
    setDisabled(value) { if (disabled !== value) { disabled = value; draw(); } },
  };
}

const modelsDialog = $('models-dialog');
let modelsFor = null;

// The dialog edits a draft: a removed model stays in the list, struck through, until Save, so Undo puts it back where it was.
function drawModelsDraft() {
  const { draft } = modelsFor;
  const gone = new Set(unavailableModels(draft.map((entry) => entry.id), opencodeListed));
  $('models-list').replaceChildren(...draft.map((entry) => {
    // As the preview's models dialog: a model removed from the draft is .is-gone; one OpenCode no longer offers is .is-stale.
    const item = node('li');
    item.classList.toggle('is-gone', entry.removed);
    const name = shortModel(entry.id);
    const label = t(entry.removed ? 'account.models.undo-remove' : 'account.models.remove', { name });
    const toggle = node('button', 'btn btn--icon btn--ghost');
    toggle.type = 'button';
    toggle.dataset.tip = label;
    toggle.setAttribute('aria-label', label);
    const mark = icon(entry.removed ? 'undo' : 'trash');
    mark.classList.add('icon--sm');
    toggle.append(mark);
    toggle.onclick = () => { entry.removed = !entry.removed; drawModelsDraft(); $('models-list').children[draft.indexOf(entry)].querySelector('button').focus(); };
    const facts = node('small');
    facts.append(...modelFacts(entry.id));
    item.append(node('span', gone.has(entry.id) ? 'is-stale' : '', name), facts, toggle);
    if (gone.has(entry.id)) item.dataset.tip = t('account.models.gone');
    return item;
  }));
  const taken = new Set(draft.map((entry) => entry.id));
  const select = $('models-new');
  select.replaceChildren(...[...groupModels((opencodeListed ?? []).filter((id) => !taken.has(id)))].map(([provider, names]) => {
    const group = node('optgroup');
    group.label = provider;
    const ids = names.map((name) => `${provider}/${name}`);
    group.append(...(provider === 'opencode' ? sortByScore(ids) : ids).map((id) => new Option(id.slice(provider.length + 1), id)));
    return group;
  }));
  $('models-add').disabled = select.disabled = !select.options.length;
}

async function loadModelsList(force = false) {
  const { draft } = modelsFor;
  drawState($('models-state'), t('common.loading'), false);
  try {
    await listOpencodeModels(force);
    drawState($('models-state'), opencodeListed?.length ? '' : t('account.models.empty'), false);
  } catch (cause) {
    drawState($('models-state'), t('account.models.error', { error: cause?.message ?? String(cause) }), true);
  }
  if (modelsFor?.draft === draft) drawModelsDraft();
}

function askModels(account, opener) {
  modelsFor = { account, opener, draft: (account.models ?? []).map((id) => ({ id, removed: false })) };
  $('models-title').textContent = t('account.models.title', { name: account.name });
  $('models-error').textContent = '';
  drawModelsDraft();
  modelsDialog.showModal();
  loadModelsList();
}

$('models-state').querySelector('button').onclick = () => loadModelsList(true);
$('models-add').onclick = () => {
  modelsFor.draft.push({ id: $('models-new').value, removed: false });
  drawModelsDraft();
  $('models-new').focus();
};

$('models-form').onsubmit = async (event) => {
  if (event.submitter?.value === 'cancel') return; // Close and Cancel let the dialog close without saving.
  event.preventDefault();
  const models = modelsFor.draft.filter((entry) => !entry.removed).map((entry) => entry.id);
  if (!models.length) { $('models-error').textContent = t('account.models.required'); return; }
  const button = $('models-save');
  button.disabled = true;
  button.setAttribute('aria-busy', 'true');
  try {
    await deck.setAccountModels(modelsFor.account.id, models);
    modelsDialog.close();
    setAccounts(await deck.getAccounts());
  } catch (error) {
    $('models-error').textContent = t('account.models.save-error', { error: error?.message ?? String(error) });
  } finally {
    button.disabled = false;
    button.removeAttribute('aria-busy');
  }
};
modelsDialog.addEventListener('close', () => {
  const { account, opener } = modelsFor;
  (opener.isConnected ? opener : settingsDialog.querySelector(`.account__more[data-account="${CSS.escape(account.id)}"]`))?.focus();
});

function useButton(account, label = t('account.use')) {
  const button = node('button', 'btn', label);
  button.type = 'button';
  button.dataset.tip = switchable(account).length ? t('account.use.restart-tip') : t('account.use.new-tip');
  button.onclick = () => useAccount(account);
  return button;
}

function delegateState(other) {
  let state = t('account.steps.ready');
  if (other.exhaustedUntil) {
    const until = other.exhaustedUntil * 1000;
    const reason = other.benchReason;
    state = reason === 'limit' || reason === 'errors' || reason === 'config'
      ? failureLabels[reason](benchTime.format(until))
      : t('usage.until', { time: resetDay.format(until) });
  }
  return other.usedToday ? tp('usage.used-today', other.usedToday, { state }) : state;
}

// The muted line under a Claude account: no sign-in, a shared sign-in, today's delegated work, or a missing reading.
function claudeNotes(account) {
  const notes = account.signedIn ? [] : [t('account.signed-out')];
  if (account.sameLogin.length) notes.push(node('span', 'is-warn', t('account.same-sign-in', { names: account.sameLogin.join(', ') })));
  if (account.usedToday) notes.push(tp('account.delegated-today', account.usedToday));
  if (!accountLimits(account).some(([, limit]) => limit) && !accountsLoading && !accountsError) {
    notes.push(t(account.signedIn ? 'account.no-reading.signed-in' : 'account.no-reading.signed-out'));
  }
  return notes;
}

// How an account stands, as a dot colour, a short label and the full text for its tooltip.
function accountStatus(account, supported, defaultGone) {
  if (!supported) return ['bad', t('account.status.attention'), t('account.unsupported')];
  if (keyKind(account.kind) && account.needsLogin) return ['bad', t('account.status.invalid'), t('account.key.invalid-note')];
  if (!account.signedIn) return ['warn', t('account.signed-out')];
  if (defaultGone) return ['warn', t('account.status.attention'), t('account.models.default-gone')];
  if (trainingBlocked(account)) return ['bad', t('account.status.blocked'), t('account.training-blocked')];
  if (account.exhaustedUntil) return ['warn', t('account.status.limit'), delegateState(account)];
  if (accountLimits(account).some(([, limit]) => limit?.pct >= 100)) return ['warn', t('account.status.limit'), ''];
  return ['ok', t('account.steps.ready'), 'kind' in account ? delegateState(account) : ''];
}

// A limit as a preview line: its label, reset, percent and a thin bar. A window with no reading, or one that has already reset, is 0% until it is used.
function limitLine(label, limit) {
  const pct = Math.min(100, Math.round(limit?.pct ?? 0));
  const line = node('div', 'lim2');
  line.classList.toggle('is-high', pct >= WARN_PCT);
  line.style.setProperty('--v', `${pct}%`);
  line.style.setProperty('--f', pct / 100);
  line.dataset.tip = limitTip(label, limit ?? {});
  line.append(node('span', '', label), limit?.resetsAt ? resetNode('small', '', limit) : node('small', '', t('usage.resets-when-used')), node('b', '', t('common.percent', { percent: pct })), node('i'));
  return line;
}

// An API key's spend this period as a line: against its spend limit with a bar, or the amount alone. Spend from an earlier period counts as none.
function spendLine(account) {
  const period = account.spendPeriod ?? 'month';
  const spent = account.spend?.since === periodStart(period) ? Number(account.spend.usd) || 0 : 0;
  const capped = typeof account.spendLimit === 'number';
  const pct = capped ? Math.min(100, Math.round(account.spendLimit > 0 ? (spent / account.spendLimit) * 100 : 100)) : 0;
  const line = node('div', 'lim2');
  line.classList.toggle('is-high', pct >= WARN_PCT);
  line.style.setProperty('--v', `${pct}%`);
  line.style.setProperty('--f', pct / 100);
  line.dataset.tip = capped
    ? t(`account.spend.of.${period}`, { spent: usd.format(spent), limit: usd.format(account.spendLimit) })
    : t(`account.spend.this.${period}`, { spent: usd.format(spent) });
  line.append(node('span', '', t(`account.spend.label.${period}`)), node('small', '', capped ? t('account.spend.cap', { limit: usd.format(account.spendLimit) }) : t('account.spend.no-cap')), node('b', '', usd.format(spent)), node('i'));
  return line;
}

// Settings shows one card per account: its kind mark, name, kind, plan and state, its limits, then its actions.
// A Claude or Codex account always shows its 5-hour and weekly limits, 0% when unused; other kinds show the limits they report.
function accountRow(account, claude) {
  const card = node('article', 'box acct');
  const primary = account.id === accountState.primary;
  const kind = claude ? 'claude' : account.kind;
  const supported = claude || ACCOUNT_KINDS.has(account.kind);
  const defaultGone = account.kind === 'opencode' && unavailableModels((account.models ?? []).slice(0, 1), opencodeListed).length > 0;
  card.classList.toggle('is-main', primary);
  const invalid = keyKind(account.kind) && account.needsLogin === true;
  card.classList.toggle('is-out', !account.signedIn || invalid);
  const age = account.limits?.at ? t('account.read-ago', { duration: spanText(Date.now() - account.limits.at) }) : '';
  const tile = node('span', `ent__tile k-${kind}`);
  tile.setAttribute('aria-label', kindName(kind));
  tile.append(kindIcon(kind));
  const title = node('span', '', account.name);
  const tip = [account.email, claude ? account.configDir : account.kind === 'opencode' ? '' : account.model, age].filter(Boolean).join('\n');
  if (tip) title.dataset.tip = tip;
  const name = node('span', 'acct__name');
  name.append(title);
  if (primary) name.append(node('span', 'chip chip--accent', t('account.primary')));
  const [tone, label, stateTip] = accountStatus(account, supported, defaultGone);
  const state = node('span', 'acct__state');
  state.append(node('span', `dot dot--${tone}`), label);
  if (stateTip) state.dataset.tip = stateTip;
  const plan = [kindName(kind), account.plan ?? (claude ? account.email : account.kind === 'opencode' ? '' : account.model)].filter(Boolean).join(' · ');
  const meta = node('span', 'meta acct__meta', plan ? `${plan} · ` : '');
  if (account.plan && account.planSource === 'google-429') meta.dataset.tip = t('account.plan.google-429');
  meta.append(state);
  const id = node('div', 'acct__id');
  id.append(name, meta);
  if (account.sameLogin?.length) id.append(node('span', 'meta is-warn', t('account.same-sign-in', { names: account.sameLogin.join(', ') })));
  const head = node('header', 'acct__head');
  head.append(tile, id);
  const always = account.signedIn && (kind === 'claude' || kind === 'codex');
  // A benched account without a reading would show 0%: its note says why and until when instead.
  const benched = Boolean(account.exhaustedUntil);
  const lines = node('div', 'acct__lims');
  lines.append(...accountLimits(account).filter(([, limit]) => (always && !benched) || limit).map(([limitLabel, limit]) => limitLine(limitLabel, limit)));
  if (keyKind(account.kind) && !invalid) lines.append(spendLine(account));
  // Only a provider that trains on its traffic turns the dot red on a supported account; the note says where to allow it.
  const blocked = supported && tone === 'bad' && !invalid;
  const signable = claude || (ACCOUNT_KINDS.has(account.kind) && delegateSignsIn(account));
  const acts = node('div', 'acct__acts');
  const note = (text, parent = lines) => parent.append(node('p', 'acct__note', text));
  if (blocked) note(t('account.training-note'));
  if (invalid) note(t('account.key.invalid-note'));
  else if (!account.signedIn && supported) note(signable ? t('account.sign-in-note') : t('account.signed-out'));
  // Beside the actions when there are limits above it, so the card gets no line more than its neighbour.
  else if (benched && !blocked) note(delegateState(account), lines.childElementCount ? acts : lines);
  else if (!blocked && !lines.childElementCount && !accountsLoading && !accountsError) {
    note(!supported ? t('account.unsupported') : claude ? t(account.signedIn ? 'account.no-reading.signed-in' : 'account.no-reading.signed-out') : delegateState(account));
  }
  const act = (label, mark, kinds, run) => {
    const button = node('button', `btn btn--xs ${kinds}`);
    button.type = 'button';
    button.append(icon(mark), label);
    button.querySelector('.icon').classList.add('icon--sm');
    button.onclick = () => run(button);
    acts.append(button);
    return button;
  };
  if (claude && account.signedIn && !primary) {
    const use = useButton(account, t('account.use-primary'));
    use.classList.add('btn--xs');
    use.prepend(icon('check'));
    use.firstChild.classList.add('icon--sm');
    acts.append(use);
  }
  if (account.kind === 'opencode') act(t('account.models.view'), 'box', '', (button) => askModels(account, button));
  if (invalid) act(t('account.key.change'), 'key-round', 'btn--accent', (button) => changeKey(account, button));
  else if (!account.signedIn && supported && signable) act(t('account.steps.sign-in'), 'log-in', 'btn--accent', (button) => signInAccount(account, button));
  else if (claude && account.signedIn) act(t('account.sign-out.action'), 'log-out', 'btn--ghost', () => confirmAccountAction(
    t('account.sign-out.title', { name: account.name }),
    t(account.id === 'main' ? 'account.sign-out.main' : 'account.sign-out.text'),
    t('account.sign-out.action'),
    () => deck.logout(account.id),
  ));
  acts.append(withMenu(card, account));
  card.append(head, lines, acts);
  return card;
}

// Higgsfield is not a delegate: its key lives in a Deck-only file, never in frugal's account list, so its card has no spend line and always reads Unused.
function higgsfieldCard(state) {
  const account = { id: HIGGSFIELD, name: HIGGSFIELD, kind: HIGGSFIELD };
  const card = node('article', 'box acct');
  const tile = node('span', `ent__tile k-${HIGGSFIELD}`);
  tile.setAttribute('aria-label', 'Higgsfield');
  tile.append(icon('kind-api'));
  const name = node('span', 'acct__name');
  name.append(node('span', '', account.name), node('span', 'chip chip--neutral', t('account.higgsfield.badge')));
  const status = node('span', 'acct__state');
  status.append(node('span', 'dot dot--off'), t('account.status.unused'));
  const meta = node('span', 'meta acct__meta', 'Higgsfield · ');
  if (state.tail) meta.append(node('span', 'path', `…${state.tail}`), ' · ');
  meta.append(status);
  const id = node('div', 'acct__id');
  id.append(name, meta);
  const head = node('header', 'acct__head');
  head.append(tile, id);
  const lines = node('div', 'acct__lims');
  lines.append(node('p', 'acct__note', t('account.higgsfield.note')));
  const acts = node('div', 'acct__acts');
  acts.append(withMenu(card, account));
  card.append(head, lines, acts);
  return card;
}

// Settings lists accounts by kind in this order; the keys match the kind options in the Add account dialog.
const ACCOUNT_KINDS = new Map([['claude', 'Claude'], ['codex', 'Codex'], ['grok', 'Grok'], ['antigravity', 'Antigravity'], ['opencode', t('account.kind.opencode')], ['openrouter', 'OpenRouter'], ['deepseek', 'DeepSeek'], ['api', t('account.kind.api')]]);
// Kinds of their own that are paid by API key with the provider fixed, and where each one's key comes from. frugal stores them as `api` accounts of that provider; Deck lists them under their own kind.
const KEY_PAGES = { openrouter: 'https://openrouter.ai/settings/keys', deepseek: 'https://platform.deepseek.com/api_keys' };
const HIGGSFIELD = 'higgsfield';
const keyKind = (kind) => kind === 'api' || Object.hasOwn(KEY_PAGES, kind);
// Providers > API keys lists the accounts whose kind is a typed-in key; OpenRouter signs in through the browser and lists with Accounts.
const keyListed = (account) => account.kind === 'api' || account.kind === 'deepseek';
// frugal's order and training lists name every key account `api`; the account list knows its own kind.
const listedKind = (entry) => accountState?.others.find((other) => other.id === entry.id)?.kind ?? entry.kind;
const kindName = (kind) => ACCOUNT_KINDS.get(kind) ?? kind;
const kindIcon = (kind) => icon(ACCOUNT_KINDS.has(kind) ? `kind-${kind}` : 'puzzle');

function drawState(panel, status, failed, loading = false) {
  const message = panel.querySelector('[role="status"]');
  message.textContent = status;
  message.classList.toggle('is-loading', loading);
  panel.hidden = !status;
  panel.querySelector('button').hidden = !failed;
}

// A refresh keeps the readings on screen: the loading line is for a first read only, so the lists do not move down and back.
function drawAccountStatus(panel, empty) {
  const shown = accountState.accounts.length > 0 || accountState.others.length > 0;
  const loading = Boolean(accountsLoading) && !shown;
  drawState(panel, loading ? t('account.loading') : accountsError || empty, Boolean(accountsError), loading);
}

// Every chat meter update asks for the account lists too: a quiet call redraws only when what they show changed, or a minute passed
// (reading ages and reset times), so open menus, focus, hover and scroll in the lists stay put.
let accountsDrawn = '';
function drawAccounts(quiet = false) {
  const { accounts, primary, others } = accountState;
  const main = accounts.find((account) => account.id === primary);
  const currentId = chats.get(activeId)?.account;
  const current = accounts.find((account) => account.id === currentId) ?? main;
  const shown = settingsDialog.open && !$('settings-accounts').closest('[data-section]').hidden;
  const drawn = JSON.stringify([accountState, current?.id, shown, Boolean(accountsLoading), accountsError, opencodeListed, Math.floor(Date.now() / 60_000)]);
  if (quiet && drawn === accountsDrawn) return;
  accountsDrawn = drawn;
  if (!settingsDialog.open || $('settings-accounts').closest('[data-section]').hidden) return;
  drawAccountStatus($('settings-accounts-state'), accounts.length ? '' : t('account.empty'));
  const ordered = main ? [main, ...accounts.filter((account) => account !== main)] : accounts;
  const kinds = [...ACCOUNT_KINDS.keys()];
  const rank = (other) => (kinds.includes(other.kind) ? kinds.indexOf(other.kind) : kinds.length);
  const rest = others.filter((other) => other.kind !== 'claude' && !keyListed(other)).sort((a, b) => rank(a) - rank(b));
  const keys = others.filter(keyListed).sort((a, b) => rank(a) - rank(b));
  // A failed listing marks nothing; the model picker's Retry asks again.
  if (!opencodeAsked && others.some((other) => other.kind === 'opencode')) listOpencodeModels().catch((error) => console.warn('opencode:models', error));
  $('settings-accounts-claude').replaceChildren(...ordered.map((account) => accountRow(account, true)));
  $('settings-accounts-other').replaceChildren(...rest.map((account) => accountRow(account, false)));
  $('settings-accounts-other-empty').hidden = rest.length > 0;
  drawAccountStatus($('settings-keys-state'), '');
  drawAccountStatus($('settings-use-state'), '');
  const higgsfield = accountState.higgsfield ? [higgsfieldCard(accountState.higgsfield)] : [];
  $('settings-keys').replaceChildren(...keys.map((account) => accountRow(account, false)), ...higgsfield);
  $('settings-keys-empty').hidden = keys.length + higgsfield.length > 0 || Boolean(accountsLoading || accountsError);
  for (const [sub, total] of [['accounts', ordered.length + rest.length], ['keys', keys.length + higgsfield.length]]) {
    const count = settingsTab('accounts', sub)?.querySelector('.n');
    if (!count) continue;
    count.textContent = total;
    count.hidden = false;
  }
  drawOrder();
  applySettingsFilter();
}

// The delegation order loads with the Accounts section; a move or a mode change saves at once, then reloads it.
const delegationOrder = { list: null, error: '' };

async function loadOrder() {
  if (!delegationOrder.list || delegationOrder.error) {
    delegationOrder.error = '';
    drawOrder();
  }
  try { delegationOrder.list = await deck.accountsOrder(); } catch (error) { delegationOrder.error = String(error); }
  drawOrder();
}

async function setOrder(mode, ids) {
  try { await deck.setAccountsOrder(mode, ids); } catch (error) {
    delegationOrder.error = String(error);
    return drawOrder();
  }
  loadOrder();
}

// The list shows every account, the primary too, each in its saved place: changing the primary never reorders it.
function delegateOrder() {
  return [delegationOrder.list ?? [], []];
}

function moveOrder(index, step) {
  const [list, primary] = delegateOrder();
  orderMoved = list[index].id;
  [list[index], list[index + step]] = [list[index + step], list[index]];
  delegationOrder.list = [...list, ...primary];
  drawOrder();
  setOrder('custom', delegationOrder.list.map((entry) => entry.id));
}

// Custom order: drag a row or press the arrow keys on its grip. Each list sorts only its own rows; an OpenCode account's models sort inside its row.
let orderDragging = false;
let orderMoved = null;
function sortable(list, save) {
  let dragged = null;
  const clear = () => { for (const item of list.children) item.classList.remove('is-over-top', 'is-over-bot'); };
  const upper = (item, event) => { const box = item.getBoundingClientRect(); return event.clientY < box.top + box.height / 2; };
  for (const item of list.children) {
    item.draggable = true;
    item.ondragstart = (event) => {
      event.stopPropagation();
      dragged = item;
      orderDragging = true;
      item.classList.add('is-drag');
      event.dataTransfer.effectAllowed = 'move';
      event.dataTransfer.setData('text/plain', item.dataset.id);
    };
    item.ondragend = (event) => {
      event.stopPropagation();
      item.classList.remove('is-drag');
      clear();
      dragged = null;
      orderDragging = false;
    };
    item.ondragover = (event) => {
      if (!dragged) return;
      event.stopPropagation();
      if (dragged === item) return;
      event.preventDefault();
      clear();
      item.classList.add(upper(item, event) ? 'is-over-top' : 'is-over-bot');
    };
    item.ondrop = (event) => {
      if (!dragged) return;
      event.stopPropagation();
      event.preventDefault();
      clear();
      orderDragging = false;
      if (dragged === item) return;
      item[upper(item, event) ? 'before' : 'after'](dragged);
      orderMoved = dragged.dataset.id;
      save([...list.children].map((child) => child.dataset.id));
    };
  }
}

function gripButton(id, name, move) {
  const grip = node('button', 'grip');
  grip.type = 'button';
  grip.dataset.move = id;
  grip.setAttribute('aria-label', t('settings.accounts.order.grip', { name }));
  const mark = icon('grip');
  mark.classList.add('icon--sm');
  grip.append(mark);
  grip.onkeydown = (event) => {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    event.preventDefault();
    move(event.key === 'ArrowUp' ? -1 : 1);
  };
  return grip;
}

// The models' order is the account's model list; the first one is its default.
async function reorderModels(account, ids) {
  account.models = ids;
  drawOrder();
  try {
    await deck.setAccountModels(account.id, ids);
  } catch (error) {
    showStatus('accounts-status', t('account.models.save-error', { error: error?.message ?? String(error) }), true);
  }
  setAccounts(await deck.getAccounts());
}

function orderModels(entry, delegate, name, custom) {
  const list = node('ol', 'sub');
  list.setAttribute('aria-label', t('settings.accounts.order.models', { name }));
  delegate.models.forEach((model, index) => {
    const item = node('li');
    item.dataset.id = model;
    item.append(node('span', 'ord__name', shortModel(model)), node('span', 'status'), gripButton(`model:${entry.id}:${model}`, shortModel(model), (step) => {
      const ids = delegate.models.slice();
      const to = index + step;
      if (to < 0 || to >= ids.length) return;
      [ids[index], ids[to]] = [ids[to], ids[index]];
      orderMoved = model;
      reorderModels(delegate, ids);
    }));
    list.append(item);
  });
  if (custom) sortable(list, (ids) => reorderModels(delegate, ids));
  return list;
}

const ORDER_OPEN = 'deck.order-open';
function orderOpen() {
  try { return new Set(JSON.parse(localStorage.getItem(ORDER_OPEN) ?? '[]')); } catch { return new Set(); }
}

function orderRow(entry, index, count, custom) {
  const name = accountLabel(entry.id);
  const row = node('li');
  row.dataset.id = entry.id;
  const label = node('span', 'ord__name');
  const mark = kindIcon(listedKind(entry));
  mark.classList.add('icon--sm', `k-${listedKind(entry)}`);
  const delegate = accountState.others.find((other) => other.id === entry.id);
  const models = entry.kind === 'opencode' && delegate?.models?.length ? orderModels(entry, delegate, name, custom) : null;
  if (models) {
    // The account row is the toggle; its models are the indented sub-rows below, remembered per account.
    const open = orderOpen().has(entry.id);
    const toggle = node('button', 'ord__toggle');
    toggle.type = 'button';
    toggle.setAttribute('aria-expanded', String(open));
    toggle.setAttribute('aria-controls', models.id = `ord-models-${entry.id}`);
    const chevron = icon('chevron');
    chevron.classList.add('icon--sm', 'chev');
    toggle.append(chevron, mark, name);
    toggle.onclick = () => {
      const now = toggle.getAttribute('aria-expanded') !== 'true';
      toggle.setAttribute('aria-expanded', String(now));
      models.hidden = !now;
      const ids = orderOpen();
      ids[now ? 'add' : 'delete'](entry.id);
      localStorage.setItem(ORDER_OPEN, JSON.stringify([...ids]));
    };
    models.hidden = !open;
    label.append(toggle);
  } else label.append(mark, name);
  // The primary keeps its place; it takes delegated work only when chats may delegate to their own account.
  if (entry.id === accountState.primary) {
    const chip = node('span', 'chip chip--accent', t('account.primary'));
    chip.dataset.tip = t('settings.accounts.order.primary-tip');
    label.append(chip);
  }
  const stats = entry.tries
    ? t('settings.accounts.order.stats', { ok: entry.ok, tries: entry.tries, rate: Math.round((entry.rate ?? 0) * 100) })
    : t('settings.accounts.order.no-tasks');
  row.append(label, node('span', 'status', stats), gripButton(entry.id, name, (step) => {
    if (index + step < 0 || index + step >= count) return;
    orderMoved = entry.id;
    moveOrder(index, step);
  }));
  if (models) row.append(models);
  return row;
}

// A redraw keeps keyboard focus on the same grip. It waits for a drag to end, so the dragged row is not replaced under the pointer.
function drawOrder() {
  if (orderDragging) return;
  const { list, error } = delegationOrder;
  const [shown] = delegateOrder();
  const mode = list?.[0]?.mode === 'custom' ? 'custom' : 'recommended';
  drawState($('settings-order-state'), error || (!list ? t('common.loading') : shown.length ? '' : t('settings.accounts.other-empty')), Boolean(error));
  for (const radio of document.getElementsByName('order-mode')) {
    radio.checked = radio.value === mode;
    radio.disabled = Boolean(error) || !shown.length;
  }
  $('settings-order-hint').textContent = t(`settings.accounts.order.${mode}-hint`);
  $('settings-order-hint').hidden = Boolean(error) || !shown.length;
  const box = $('settings-order');
  box.classList.toggle('is-locked', mode !== 'custom');
  const focused = box.contains(document.activeElement) ? document.activeElement.dataset.move : null;
  box.replaceChildren(...(error || !list ? [] : shown.map((entry, index) => orderRow(entry, index, shown.length, mode === 'custom'))));
  if (mode === 'custom') {
    sortable(box, (ids) => {
      delegationOrder.list = [...ids.map((id) => shown.find((entry) => entry.id === id)), ...delegateOrder()[1]];
      drawOrder();
      setOrder('custom', delegationOrder.list.map((entry) => entry.id));
    });
  }
  if (orderMoved) {
    box.querySelector(`[data-id="${CSS.escape(orderMoved)}"]`)?.classList.add('is-moved');
    orderMoved = null;
  }
  if (focused) box.querySelector(`[data-move="${CSS.escape(focused)}"]`)?.focus();
}

// Model training: frugal skips accounts whose provider may train on their traffic until the user allows them here.
const training = { state: null, error: '', applyError: '', busy: false, someView: false, seq: 0 };
// "Allow only on selected" with nothing checked is stored as off; someView keeps the list on screen.
const trainingMode = () => (training.state?.mode === 'off' && training.someView ? 'some' : training.state?.mode ?? 'off');

// A candidate the current mode does not allow is skipped by frugal, so its row must not say Ready.
function trainingBlocked(account) {
  const { mode, allowed = [], candidates = [] } = training.state ?? {};
  return candidates.some((candidate) => candidate.id === account.id) && (mode === 'off' || (mode === 'some' && !allowed.includes(account.id)));
}

async function loadTraining() {
  const seq = ++training.seq;  // overlapping loads (open, add, apply): only the newest one draws
  training.error = '';
  if (!training.state) drawTraining();
  try {
    const result = await deck.accountCli(['training']);
    if (seq !== training.seq) return;
    if (!result?.training) throw new Error(t('error.update-frugal-for-training'));
    training.state = result.training;
  } catch (error) {
    if (seq !== training.seq) return;
    training.state = null;
    training.error = t('settings.accounts.training.error.load', { error: error?.message ?? String(error) });
  }
  drawTraining();
  drawAccounts();
}

function trainingRow(candidate, allowed) {
  const name = accountState?.others.find((other) => other.id === candidate.id)?.name ?? candidate.id;
  const row = node('div', 'ent ent--plain');
  const text = node('div', 'ent__text');
  const title = node('span', 'ent__name');
  const mark = kindIcon(listedKind(candidate));
  mark.classList.add('icon--sm', `k-${listedKind(candidate)}`);
  title.append(mark, node('span', '', name));
  text.append(title, node('span', 'ent__sub', [candidate.model, candidate.reason].filter(Boolean).join(' · ')));
  const box = node('input', 'switch');
  box.type = 'checkbox';
  box.setAttribute('role', 'switch');
  box.setAttribute('aria-label', name);
  box.value = candidate.id;
  box.checked = allowed.has(candidate.id);
  box.disabled = training.busy;
  box.onchange = () => toggleTraining(box, name);
  const controls = node('div', 'ent__ctl');
  controls.append(box);
  row.append(text, controls);
  return row;
}

function drawTraining() {
  const { state, error, applyError, busy } = training;
  const candidates = state?.candidates ?? [];
  const mode = trainingMode();
  const select = $('settings-training');
  select.value = mode;
  select.disabled = busy || !state || (!candidates.length && mode === 'off');
  $('settings-training-warn').hidden = !state || mode === 'off';
  $('settings-training-state').classList.toggle('row__warn', Boolean(error));
  $('settings-training-state').classList.toggle('row__hint', !error);
  drawState($('settings-training-state'), error || (!state ? t('common.loading') : candidates.length ? '' : t('settings.accounts.training.empty')), Boolean(error));
  const list = $('settings-training-list');
  const allowed = new Set(state?.allowed ?? []);
  list.hidden = mode !== 'some' || !candidates.length;
  list.replaceChildren(...(list.hidden ? [] : candidates.map((candidate) => trainingRow(candidate, allowed))));
  $('settings-training-error').textContent = applyError;
}

async function applyTraining(args) {
  training.busy = true;
  training.applyError = '';
  drawTraining();
  try {
    const result = await deck.accountCli(['training', ...args]);
    if (result.code !== 0) throw new Error(result.last || t('account.error.command-exit', { code: result.code }));
  } catch (error) {
    training.applyError = t('settings.accounts.training.error.save', { error: error?.message ?? String(error) });
  }
  training.busy = false;
  await loadTraining();
}

const askTraining = (title) => askConfirm(title, t('settings.accounts.training.warn'), t('settings.accounts.training.confirm.action'), true);
// `training some` needs at least one id, so an empty selection applies as off.
const someArgs = (ids) => (ids.length ? ['some', ...ids] : ['off']);

$('settings-training').onchange = async () => {
  const select = $('settings-training');
  const mode = select.value;
  const before = trainingMode();
  if (before === 'off' && !await askTraining(t('settings.accounts.training.confirm.title'))) {
    select.value = before;
    return;
  }
  training.someView = mode === 'some';
  const { allowed, candidates } = training.state;
  applyTraining(mode === 'some' ? someArgs(allowed.filter((id) => candidates.some((candidate) => candidate.id === id))) : [mode]);
};

async function toggleTraining(box, name) {
  if (box.checked && !await askTraining(t('settings.accounts.training.confirm.account', { name }))) {
    box.checked = false;
    return;
  }
  training.someView = true;
  applyTraining(someArgs([...$('settings-training-list').querySelectorAll('input:checked')].map((input) => input.value)));
}

$('settings-training-state').querySelector('button').onclick = loadTraining;

for (const radio of document.getElementsByName('order-mode')) radio.onchange = () => setOrder(radio.value, delegateOrder().flat().map((entry) => entry.id));
$('settings-order-state').querySelector('button').onclick = loadOrder;

// Open chats on another account.
const restartable = () => [...chats.values()].filter((chat) => chat.account && chat.state === 'running');
const switchable = (account) => restartable().filter((chat) => chat.account !== account.id);
const isWorking = (chat) => chat.status === 'working' || chat.status === 'waiting';
// A delegate runs inside its chat's frugal server, so a restart ends it with no result: a chat waiting on one is busy too.
async function busyChats(open) {
  const delegating = new Set((await deck.allTasks()).filter((task) => task.running).map((task) => task.chat));
  return open.filter((chat) => isWorking(chat) || delegating.has(chat.id));
}

// Switching accounts moves every open chat with --resume. Busy chats (working, or waiting for an answer) lose their
// turn, so the dialog lists them: switch all, switch only the idle ones (busy ones stay on their account), or cancel.
async function useAccount(account) {
  const open = switchable(account);
  const busy = await busyChats(open);
  let moving = open;
  if (busy.length) {
    const name = account.email || account.id;
    const choice = await askBusy(busy, busy.length < open.length, {
      title: t('account.switch.title', { name }),
      message: t('account.switch.message', { name }),
      cancel: t('account.switch.cancel-tip'),
      idle: [t('account.switch.idle'), t('account.switch.idle-tip')],
      all: [t('account.switch.all'), t('account.switch.all-tip')],
    });
    if (choice !== 'all' && choice !== 'idle') return;
    if (choice === 'idle') {
      moving = open.filter((chat) => !busy.includes(chat));
      const labels = busy.map((chat) => chat.name).join(', ');
      deck.activityAdd('states', `Busy chats stayed on their account: ${labels}`);
    }
  }
  const primary = await deck.setPrimary(account.id).catch((error) => ({ error: String(error) }));
  if (primary.error) return report(primary);
  const progress = chatsProgress(moving.length, t('notify.chats.switch', { name: account.email || account.id }));
  const results = await Promise.allSettled(moving.map((chat) => switchChat(chat, account, busy.includes(chat), false, true).finally(progress.step)))
    .finally(progress.end);
  for (const result of results) {
    if (result.status === 'rejected') deck.debugLog('chat', `Could not switch account: ${result.reason}`);
  }
}

// Busy chats lose their turn on a restart, so they are listed: restart all, only the idle ones, or cancel.
function askBusy(busy, someIdle, text) {
  const dialog = $('switch-dialog');
  $('switch-title').textContent = text.title;
  $('switch-message').textContent = tp('dialog.busy.message', busy.length, { message: text.message });
  $('switch-cancel').dataset.tip = text.cancel;
  [$('switch-idle').textContent, $('switch-idle').dataset.tip] = text.idle;
  [$('switch-all').textContent, $('switch-all').dataset.tip] = text.all;
  $('switch-list').replaceChildren(...busy.map((chat) => {
    const item = node('button', 'row row--interactive');
    item.type = 'button';
    const main = node('span', 'row__main');
    main.append(node('span', 'row__name', chat.name));
    const controls = node('span', 'row__controls');
    controls.append(node('span', 'row__meta', isWorking(chat) ? STATUS_LABEL[chat.status] : t('task.waiting')));
    item.append(main, controls);
    item.onclick = () => activate(chat.id);
    return item;
  }));
  $('switch-idle').hidden = !someIdle;
  switchBusy = new Set(busy.map((chat) => chat.id));
  render();
  dialog.returnValue = '';
  dialog.showModal();
  return new Promise((resolve) => {
    dialog.onclose = () => {
      switchBusy = new Set();
      render();
      resolve(dialog.returnValue);
    };
  });
}

async function switchChatProcess(chat, options) {
  const result = await deck.switchAccount(options);
  if (!result.error) catchUpSize(chat, options);
  if (chats.get(chat.id) === chat && (Object.hasOwn(result, 'claudeVersion') || result.stopped)) {
    chat.claudeVersion = result.claudeVersion;
    drawClaudeRestarts();
  }
  return result;
}

// restart: the user chose to stop this chat's turn, or to restart it on its own account.
// empty: nothing was sent in this chat yet, so it starts over on the other account.
async function switchChat(chat, account, restart = false, whenIdle = false, keepPrimary = false, empty = false) {
  const bypass = whenIdle ? chat.bypassOn : chatBypass(chat, null);
  const admin = whenIdle ? chat.adminOn : await confirmAdmin(bypass, chatAdmin(chat, null));
  if (chats.get(chat.id) !== chat) return;
  const result = await switchChatProcess(chat, { id: chat.id, accountId: account.id, cols: chat.cols, rows: chat.rows, bypass, admin, restart, whenIdle, keepPrimary, empty });
  if (chats.get(chat.id) !== chat) {
    if (result.ok && !chats.has(chat.id)) deck.kill(chat.id);
    return result;
  }
  if (result.retry) return result;
  if (!result.error) chat.adminOn = admin;
  chat.error = result.error ?? null;
  if (result.stopped) chat.state = 'error';
  if (result.account) chat.account = result.account;
  render();
  if (!result.error || result.stopped) return result;
  setTimeout(() => {
    if (chat.error !== result.error) return;
    chat.error = null;
    render();
  }, 5000);
  return result;
}

let pluginRefreshPending = false;
async function refreshChatPlugins() {
  try {
    const open = restartable().filter((chat) => chat.pluginRefresh);
    if (!open.length) return;
    const busy = new Set(await busyChats(open));
    for (const chat of open) {
      if (busy.has(chat) || isWorking(chat) || chats.get(chat.id) !== chat || chat.state !== 'running') continue;
      const refresh = chat.pluginRefresh;
      const result = await switchChat(chat, { id: chat.account }, false, true);
      if (!result.retry && chat.pluginRefresh === refresh) chat.pluginRefresh = null;
    }
  } catch (error) {
    deck.debugLog('chat', `Could not refresh chat plugins: ${error}`);
  } finally {
    pluginRefreshPending = [...chats.values()].some((chat) => chat.pluginRefresh && ['running', 'starting'].includes(chat.state));
    if (pluginRefreshPending) setTimeout(refreshChatPlugins, 2000);
    render();
  }
}

// Plugins and a chat's own rules load at launch: the chats they touch restart once idle.
function queueChatRefresh(list, why = 'plugins') {
  const refresh = Symbol();
  for (const chat of list) {
    if (!['running', 'starting'].includes(chat.state)) continue;
    chat.pluginRefresh = refresh;
    chat.refreshWhy = why;
  }
  render();
  if (pluginRefreshPending) return;
  pluginRefreshPending = true;
  void refreshChatPlugins();
}
deck.onPluginsChanged(() => queueChatRefresh(chats.values()));

// frugal: readings refresh with each status line, so an idle chat keeps the last one until its next turn.
function drawMeters() {
  paintPanes();
  const chat = chats.get(activeId);
  const limits = accountState.accounts.find((account) => account.id === chat?.account)?.limits ?? {};
  const fiveHour = liveLimit(limits.fiveHour);
  const sevenDay = liveLimit(limits.sevenDay);
  drawDockPicks(chat);
  const context = chat?.context ?? null;
  const tracksTokens = chat?.inputTokens !== null && chat?.inputTokens !== undefined || chat?.outputTokens !== null && chat?.outputTokens !== undefined;
  const tokenText = tracksTokens ? t('usage.tokens.in-out', { input: compact.format(chat.inputTokens ?? 0), output: compact.format(chat.outputTokens ?? 0) }) : '';
  const sized = chat?.contextTokens !== null && chat?.contextTokens !== undefined && chat?.contextSize !== null && chat?.contextSize !== undefined;
  const button = $('usage-open');
  button.dataset.dockLabel = t('usage.label');
  button.hidden = !chat?.account && !tracksTokens;
  const worst = Math.max(fiveHour?.pct ?? 0, sevenDay?.pct ?? 0);
  const warning = worst >= WARN_PCT;
  button.classList.toggle('is-warn', warning);
  button.dataset.tip = warning ? t('usage.limit-warning.tip')
    : [sized ? t('dock.context.tip', { used: compact.format(chat.contextTokens), total: compact.format(chat.contextSize) }) : '', tokenText].filter(Boolean).join('\n')
      || t('usage.open.tip');
  const meter = button.querySelector('.meter');
  meter.hidden = warning || context === null;
  if (context !== null) meter.style.setProperty('--v', String(Math.min(1, Math.max(0, context / 100))));
  const reading = warning ? t('usage.limit-percent', { percent: Math.round(worst) })
    : context === null ? t('usage.label') : t('common.percent', { percent: Math.round(context) });
  button.querySelector('.num').textContent = reading;
  button.setAttribute('aria-label', t('prompt.reading', { label: t('usage.label'), value: reading }));
  drawAccounts(true);
}

// Split view. split is the layout tree while two chats or more share the stage, and null in the plain view.
// The focused pane is the active chat, so the bottom bar and the details panel follow it. Layout rules live in split.mjs.
let split = null;
let splitBars = [];
let splitDrag = null;
let splitCollapsed = false;
let splitFrame = 0;
let pendingDrop = null; // A dropped sidebar chat that has no tab yet: it lands once openChat activates it.
const paneEls = new Map();
const paneSizers = new Map();
const paneDetails = new Map();
const paneActivity = new Map();
const LOW_PRIORITY_MS = 500;
const splitMode = () => (localStorage.getItem('splitDetails') === 'pane' ? 'pane' : 'focus');
const splitIds = () => Split.paneIds(split);
const splitBase = () => split ?? (chats.has(activeId) ? Split.leaf(activeId) : null);
const tabOrder = () => [...new Set([...$('tabs').querySelectorAll('.tab')].map((tab) => tab.chat?.id))].filter((id) => chats.has(id));

// The layout once chat becomes the active one: its own pane, the zone it was dropped on, the pane of the chat
// that hands over its tab, or else the focused pane.
function splitFor(chat) {
  const drop = pendingDrop?.id === chat.id ? pendingDrop : null;
  if (drop) pendingDrop = null;
  const base = split ?? (drop ? splitBase() : null);
  if (!base) return null;
  const ids = Split.paneIds(base);
  if (ids.includes(chat.id)) return base;
  const placed = drop && Split.place(base, chat.id, drop.target, drop.zone);
  if (placed) return placed;
  if (!split) return null;
  const owner = ids.find((id) => chat.tab && chats.get(id)?.tab === chat.tab);
  return Split.place(base, chat.id, owner ?? (ids.includes(activeId) ? activeId : ids[0]), 'center');
}

// Takes a closing chat out of the layout and returns the chat to focus. A chat that shares its tab (a handoff) inherits the pane.
function splitWithout(chat) {
  if (!split || !splitIds().includes(chat.id)) return null;
  const heir = [...chats.values()].find((other) => other !== chat && other.tab === chat.tab && !splitIds().includes(other.id));
  if (heir) {
    split = Split.place(split, heir.id, chat.id, 'center');
    return heir.id;
  }
  const closed = Split.afterClose(split, chat.id, activeId);
  split = closed.tree;
  return closed.focus;
}

// Unfocused panes repaint a couple of times a second; the focused one gets its output as it arrives.
function flushLow(chat) {
  clearTimeout(chat.lowTimer);
  chat.lowTimer = 0;
  const data = chat.low;
  chat.low = null;
  if (data) chat.term.write(data, () => answerTrustPrompt(chat));
}

function writeOutput(chat, data) {
  if (chat.held) {
    chat.held.push(data);
  } else if (chat.id !== activeId && paneEls.has(chat.id)) {
    chat.low = (chat.low ?? '') + data;
    chat.lowTimer ||= setTimeout(() => flushLow(chat), LOW_PRIORITY_MS);
  } else {
    flushLow(chat);
    chat.term.write(data, () => answerTrustPrompt(chat));
  }
}

function paneFoot(id) {
  return paneEls.get(id)?.querySelector('.pane__foot') ?? null;
}

function makePane(id) {
  const el = node('section', 'pane is-entering');
  el.addEventListener('animationend', (event) => {
    if (event.target === el) el.classList.remove('is-entering');
  });
  const head = node('header', 'ph');
  const text = node('div', 'ph__txt');
  text.append(node('span', 'ph__t'), node('span', 'ph__m'));
  const prio = node('span', 'prio', t('split.priority'));
  prio.dataset.tip = t('split.priority.tip');
  const details = node('button', 'btn btn--icon btn--ghost ph__btn');
  details.type = 'button';
  details.dataset.act = 'details';
  details.append(icon('panel'));
  const close = node('button', 'btn btn--icon btn--ghost ph__btn');
  close.type = 'button';
  close.append(icon('x'));
  close.setAttribute('aria-label', t('split.close-pane'));
  close.dataset.tip = t('split.close-pane');
  close.dataset.kbd = 'Ctrl+W';
  close.onclick = () => closePane(id);
  head.append(node('span', 'pane-num'), text, prio, details, close);
  const main = node('div', 'pane__main');
  const stageBox = node('div', 'pane__stage');
  const body = node('div', 'pane__body');
  stageBox.append(body, node('div', 'pane__foot'));
  main.append(head, stageBox);
  const pinfo = node('aside', 'pinfo');
  pinfo.hidden = true;
  el.append(main, pinfo);
  let wasFocused = true;
  el.addEventListener('pointerdown', () => {
    wasFocused = activeId === id;
    if (!wasFocused) activate(id);
  }, true);
  body.addEventListener('focusin', () => {
    if (activeId !== id && chats.has(id)) activate(id);
  });
  details.onclick = () => {
    if (splitMode() === 'pane') togglePaneDetails(id);
    // From another pane the button only brings the panel to this one.
    else if (wasFocused || !infoPanelOpen) $('info-toggle').click();
    wasFocused = true;
  };
  let frame = 0;
  const sizer = new ResizeObserver(() => {
    if (frame || splitDrag) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      const chat = chats.get(id);
      if (chat && paneEls.has(id) && !splitDrag) syncSize(chat);
    });
  });
  sizer.observe(body);
  paneSizers.set(id, sizer);
  paneEls.set(id, el);
  $('term-area').append(el);
  return el;
}

function releasePane(id, el) {
  const area = $('term-area');
  const button = $('to-terminal');
  if (el.contains(button)) area.append(button);
  const chat = chats.get(id);
  if (chat) {
    if (el.contains(chat.root)) moveChatRoot(chat, area);
    chat.root.hidden = id !== activeId;
    if (chat.editPanel) $('editor-slot').append(chat.editPanel);
    if (chat.composer) $('editor-slot').append(chat.composer);
    flushLow(chat);
  }
  paneSizers.get(id)?.disconnect();
  paneSizers.delete(id);
  paneEls.delete(id);
  el.remove();
}

// Re-parenting resets a history chat's scroll position, so it is put back where it was.
function moveChatRoot(chat, parent) {
  const back = chat.shell && !chat.root.hidden ? fromEnd(chat.shell) : null;
  parent.append(chat.root);
  if (back !== null) chat.shell.scrollTop = chat.shell.scrollHeight - chat.shell.clientHeight - back;
}

function syncSplit() {
  if (split) {
    for (const id of splitIds()) if (!chats.has(id)) split = Split.without(split, id);
    if (!split || Split.isLeaf(split)) split = null;
  }
  if (split && chats.has(activeId) && !splitIds().includes(activeId)) split = Split.place(split, activeId, splitIds()[0], 'center');
  const area = $('term-area');
  area.classList.toggle('is-split', Boolean(split));
  splitCollapsed = Boolean(split) && area.clientWidth > 0 && area.clientWidth < Split.NARROW_PANE;
  const shown = !split || !chats.has(activeId) ? [] : splitCollapsed ? [activeId] : splitIds();
  for (const [id, el] of [...paneEls]) if (!shown.includes(id)) releasePane(id, el);
  for (const id of [...paneDetails.keys()]) if (!splitIds().includes(id)) { paneDetails.delete(id); paneActivity.delete(id); }
  for (const chat of chats.values()) if (!shown.includes(chat.id) && chat.id !== activeId) chat.root.hidden = true;
  for (const id of shown) {
    const chat = chats.get(id);
    const el = paneEls.get(id) ?? makePane(id);
    const body = el.querySelector('.pane__body');
    chat.root.hidden = false;
    if (chat.root.parentElement !== body) moveChatRoot(chat, body);
    const foot = paneFoot(id);
    if (chat.editPanel && chat.editPanel.parentElement !== foot) foot.append(chat.editPanel);
    if (chat.editPanel) chat.editPanel.hidden = false;
    if (chat.composer && chat.composer.parentElement !== foot) foot.append(chat.composer);
    if (chat.composer) chat.composer.hidden = false;
  }
  const button = $('to-terminal');
  const home = paneEls.get(activeId)?.querySelector('.pane__body') ?? area;
  if (button.parentElement !== home) home.append(button);
  $('split-keys').hidden = !split;
  $('split-view').disabled = !chats.has(activeId);
  $('split-view').setAttribute('aria-pressed', String(Boolean(split)));
  layoutPanes();
  paintPanes();
  paintPaneBadges();
}

function layoutPanes() {
  const area = $('term-area');
  const tree = !split ? null : splitCollapsed ? Split.leaf(activeId) : split;
  const { panes, bars } = Split.geometry(tree, area.clientWidth, area.clientHeight);
  splitBars = bars;
  for (const { id, x, y, w, h } of panes) {
    const el = paneEls.get(id);
    if (!el) continue;
    Object.assign(el.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
    paneDetails.set(id, Split.sizeDetails(paneDetails.get(id), w));
    syncPaneDetails(id);
  }
  const handles = [...area.querySelectorAll(':scope > .splitter')];
  while (handles.length > bars.length) handles.pop().remove();
  bars.forEach((bar, index) => {
    const handle = handles[index] ?? makeSplitter();
    handle.dataset.index = index;
    handle.dataset.dir = bar.dir;
    handle.setAttribute('aria-orientation', bar.dir === 'row' ? 'vertical' : 'horizontal');
    handle.setAttribute('aria-valuenow', Math.round(Split.ratioOf(bar.node, bar.size) * 100));
    Object.assign(handle.style, { left: `${bar.x}px`, top: `${bar.y}px`, width: `${bar.w}px`, height: `${bar.h}px` });
  });
}

function makeSplitter() {
  const handle = node('button', 'splitter');
  handle.type = 'button';
  handle.setAttribute('role', 'separator');
  handle.setAttribute('aria-label', t('split.resize.label'));
  handle.setAttribute('aria-valuemin', '10');
  handle.setAttribute('aria-valuemax', '90');
  handle.dataset.tip = t('common.resize.tip');
  const barOf = () => splitBars[Number(handle.dataset.index)];
  let frame = 0;
  let pos = 0;
  const apply = () => {
    frame = 0;
    const bar = barOf();
    if (!bar) return;
    bar.node.r = Split.ratioAt(bar, pos);
    layoutPanes();
  };
  handle.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    splitDrag = handle;
    handle.setPointerCapture(event.pointerId);
    handle.classList.add('is-dragging');
    aimTooltip(null);
  });
  handle.addEventListener('pointermove', (event) => {
    if (splitDrag !== handle) return;
    const rect = $('term-area').getBoundingClientRect();
    pos = (handle.dataset.dir === 'row' ? event.clientX - rect.left : event.clientY - rect.top) / deckScale();
    frame ||= requestAnimationFrame(apply);
  });
  const end = () => {
    if (splitDrag !== handle) return;
    if (frame) {
      cancelAnimationFrame(frame);
      apply();
    }
    splitDrag = null;
    handle.classList.remove('is-dragging');
    // The terminals take their new size once, here: resizing a PTY on every frame would redraw Claude Code all along the drag.
    for (const id of paneEls.keys()) if (chats.has(id)) syncSize(chats.get(id));
    saveOpenChats();
  };
  handle.addEventListener('pointerup', end);
  handle.addEventListener('pointercancel', end);
  handle.addEventListener('lostpointercapture', end);
  handle.addEventListener('dblclick', () => {
    const bar = barOf();
    bar.node.r = 0.5;
    layoutPanes();
    saveOpenChats();
  });
  handle.addEventListener('keydown', (event) => {
    const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const bar = barOf();
    bar.node.r = Split.ratioOf(bar.node, bar.size) + step * 0.03;
    layoutPanes();
    saveOpenChats();
  });
  $('term-area').append(handle);
  return handle;
}

function paintPanes() {
  const ids = splitIds();
  for (const [id, el] of paneEls) {
    const chat = chats.get(id);
    if (!chat) continue;
    const number = ids.indexOf(id) + 1;
    el.classList.toggle('is-focused', id === activeId);
    el.setAttribute('aria-label', t('split.pane.label', { number, name: chat.name }));
    const badge = el.querySelector('.ph > .pane-num');
    badge.textContent = number;
    badge.classList.toggle('is-on', id === activeId);
    const state = chat.status === 'working' ? 'busy' : chat.status === 'waiting' ? 'waiting' : 'idle';
    const account = [...accountState.accounts, ...accountState.others].find((entry) => entry.id === chat.account);
    const context = chat.context == null ? null : Math.round(chat.context);
    const signature = JSON.stringify([chat.name, state, account?.name, account?.kind, chat.model, context]);
    if (el.painted !== signature) {
      el.painted = signature;
      el.querySelector('.ph__t').textContent = chat.name;
      const status = node('span');
      const dot = node('i', 'pane-dot');
      dot.dataset.s = state;
      status.append(dot, t(`split.state.${state}`));
      const meta = [status];
      if (account) {
        const who = node('span', 'ph__acct');
        const mark = node('i', 'ph__mark');
        mark.dataset.p = account.kind ?? 'claude';
        who.append(mark, account.name);
        meta.push(who);
      }
      if (chat.model) meta.push(node('span', '', chat.model));
      if (context !== null) {
        const used = node('span');
        used.dataset.tip = t('split.context.tip');
        const meter = node('span', 'ph__meter');
        meter.style.setProperty('--v', Math.min(100, Math.max(0, context)) / 100);
        meter.append(node('i'));
        used.append(meter, t('common.percent', { percent: context }));
        meta.push(used);
      }
      el.querySelector('.ph__m').replaceChildren(...meta);
    }
    syncPaneDetails(id);
  }
}

function paintPaneBadges() {
  const ids = splitIds();
  const paint = (holder, id) => {
    const number = ids.indexOf(id) + 1;
    let badge = holder.querySelector(':scope > .pane-num');
    if (!number) return badge?.remove();
    badge ??= holder.appendChild(node('span', 'pane-num'));
    if (badge.textContent !== String(number)) badge.textContent = number;
    badge.classList.toggle('is-on', id === activeId);
  };
  for (const chat of chats.values()) {
    const open = chat.tab?.querySelector('.tab__open');
    if (open && chat.tab.chat === chat) paint(open, chat.id);
  }
  for (const row of $('groups').querySelectorAll('[data-session]')) paint(row, row.dataset.session);
}

function syncPaneDetails(id) {
  const el = paneEls.get(id);
  const state = paneDetails.get(id);
  if (!el || !state) return;
  const own = splitMode() === 'pane';
  const box = el.querySelector('.pinfo');
  box.hidden = !own;
  box.dataset.mode = state.narrow ? 'drawer' : 'column';
  box.classList.toggle('is-open', own && state.open);
  if (own && state.open) drawPaneDetails(id, box);
  const on = own ? state.open : infoPanelOpen && id === activeId;
  const label = on ? t('info.hide') : t('info.show');
  const button = el.querySelector('[data-act="details"]');
  button.setAttribute('aria-pressed', String(on));
  button.setAttribute('aria-label', label);
  button.dataset.tip = own && state.narrow && !state.open ? t('split.details.narrow', { width: Split.NARROW_PANE }) : label;
}

function togglePaneDetails(id) {
  const state = paneDetails.get(id);
  if (!state) return;
  paneDetails.set(id, { ...state, open: !state.open });
  syncPaneDetails(id);
  syncInfoPanel();
  syncPaneDetailsClock(true);
}

// A pane's own details: the chat's facts, and its tasks and commands as of the last read. The full cards stay in the details panel.
function drawPaneDetails(id, box) {
  const chat = chats.get(id);
  if (!chat) return;
  const activity = paneActivity.get(id) ?? { tasks: [], commands: [] };
  const account = [...accountState.accounts, ...accountState.others].find((entry) => entry.id === chat.account);
  const rows = [
    ['topic', t('info.task'), chat.name],
    ['activity', t('info.state'), STATE_LABEL[chat.state](chat)],
    ['terminal', t('info.session'), chat.id.split('-')[0]],
    ['user', t('clean.col.account'), account?.name ?? chat.account],
    ['sparkle', t('account.model.label'), chat.model],
    ['context', t('usage.context.label'), chat.context == null ? '' : t('common.percent', { percent: Math.round(chat.context) })],
  ].filter(([, , value]) => value != null && value !== '');
  const tasks = activity.tasks.slice(0, ACTIVITY_SHOWN);
  const commands = [...activity.commands].reverse().slice(0, ACTIVITY_SHOWN);
  const signature = JSON.stringify([rows, tasks, commands]);
  if (box.painted === signature) return;
  box.painted = signature;
  box.setAttribute('aria-label', t('split.details.label', { name: chat.name }));
  const section = (glyph, label, body) => {
    const details = node('details', 'sec');
    details.open = true;
    const summary = node('summary');
    const chevron = icon('chevron');
    chevron.classList.add('icon--sm', 'chev');
    summary.append(icon(glyph), label, chevron);
    details.append(summary, body);
    return details;
  };
  const facts = node('dl', 'kv');
  facts.append(...rows.flatMap((row) => infoRow(...row)));
  // The details panel's rows without their buttons: the hover card belongs to that panel.
  const list = (entries, row) => {
    const items = node('ul', 'acts');
    items.append(...entries.map((entry) => {
      const built = row(entry);
      const still = node('span', `${built.className} act--static`);
      still.append(...built.childNodes);
      return listItem(still);
    }));
    return items;
  };
  box.replaceChildren(section('chat', t('task.chat'), facts));
  if (tasks.length) box.append(section('tasks', t('menu.tasks'), list(tasks, taskRow)));
  if (commands.length) box.append(section('terminal', t('info.commands.label'), list(commands, commandRow)));
}

let paneDetailsTimer = 0;
let paneDetailsKey = '';
function syncPaneDetailsClock(force = false) {
  const ids = document.hidden || splitMode() !== 'pane' ? [] : [...paneEls.keys()].filter((id) => paneDetails.get(id)?.open);
  const key = ids.length ? `${detailsRefresh()} ${ids.sort().join(' ')}` : '';
  if (key === paneDetailsKey && !force) return;
  paneDetailsKey = key;
  clearInterval(paneDetailsTimer);
  paneDetailsTimer = 0;
  if (!ids.length) return;
  let polling = false;
  const read = async () => {
    if (polling || document.hidden) return;
    const requests = ids.flatMap((id) => {
      const chat = chats.get(id);
      return chat ? [{ id, cwd: chat.cwd, sig: paneActivity.get(id)?.sig }] : [];
    });
    if (!requests.length) return;
    polling = true;
    try {
      const snapshots = await deck.chatActivity(requests, false);
      if (document.hidden || paneDetailsTimer !== timer) return;
      for (const { id, sig, data } of snapshots) {
        if (!data || !chats.has(id) || !paneEls.has(id)) continue;
        paneActivity.set(id, { ...data, sig });
        syncPaneDetails(id);
      }
    } catch (error) {
      deck.debugLog('split', `${ids.join(', ')}: could not read activity: ${error}`);
    } finally {
      polling = false;
    }
  };
  const timer = setInterval(read, DETAILS_REFRESH[detailsRefresh()]);
  paneDetailsTimer = timer;
  read();
}
document.addEventListener('visibilitychange', () => syncPaneDetailsClock());

// Puts a chat on a zone of the pane that holds target, and focuses it.
function splitWith(zone, id, target = activeId) {
  const base = splitBase();
  if (!base) return;
  if (!id) return showUndo(t('split.none-left'), null, true);
  const why = Split.refusal(base, id, target, zone);
  if (why) return showUndo(t(why === 'limit' ? 'split.limit' : 'split.zone.same'), null, true);
  const next = Split.place(base, id, target, zone);
  if (!next) return;
  split = next;
  activate(id);
}

function closePane(id) {
  if (!split || !splitIds().includes(id)) return;
  const el = paneEls.get(id);
  if (el?.classList.contains('is-leaving')) return;
  el?.classList.add('is-leaving');
  const wait = matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : parseFloat(token('--dur-short')) || 0;
  setTimeout(() => {
    el?.classList.remove('is-leaving');
    if (!split || !splitIds().includes(id)) return;
    const before = split;
    const closed = Split.afterClose(split, id, activeId);
    split = closed.tree;
    activate(closed.focus);
    showUndo(t('split.closed'), () => {
      if (!Split.paneIds(before).every((pane) => chats.has(pane))) return;
      split = before;
      activate(id);
    });
  }, wait);
}

function applyPreset(kind) {
  const next = Split.preset(kind, [activeId, ...splitIds(), ...tabOrder()]);
  if (!next) return;
  split = next;
  activate(activeId);
}

// The split entries of a tab's context menu. On the active chat they split with the next tab that has no pane.
function tabSplitItems(chat) {
  const base = splitBase();
  if (!base) return [];
  const ids = Split.paneIds(base);
  const number = ids.indexOf(chat.id) + 1;
  const self = chat.id === activeId;
  const other = self ? Split.nextChat(tabOrder(), base, activeId) : chat.id;
  const off = number && !(self && other) ? (split ? t('split.in-pane', { number }) : t('split.none-left'))
    : !number && ids.length >= Split.MAX_PANES ? t('split.limit')
    : self && ids.length >= Split.MAX_PANES ? t('split.limit') : '';
  return [
    { label: t('split.right'), icon: 'layout-cols', off, run: () => splitWith('right', other) },
    { label: t('split.down'), icon: 'layout-rows', off, run: () => splitWith('bottom', other) },
    ...(split ? [
      { label: t('split.open-here'), icon: 'layout-one', off: self ? t('split.in-focused') : '', run: () => splitWith('center', chat.id) },
      { label: t('split.close-pane'), icon: 'x', off: number ? '' : t('split.close-pane.not-in'), run: () => closePane(chat.id) },
    ] : []),
    { separator: true },
  ];
}

// v3: one click splits the active chat with the next tab, the next click goes back to one chat.
// Three and four panes come from dragging a tab or a sidebar chat onto the stage.
$('split-view').onclick = () => {
  if (split) return applyPreset('one');
  splitWith('right', Split.nextChat(tabOrder(), splitBase(), activeId));
};

for (const radio of document.querySelectorAll('input[name="split-details"]')) {
  radio.checked = radio.value === splitMode();
  radio.onchange = () => {
    localStorage.setItem('splitDetails', radio.value);
    paneDetails.clear();
    render();
  };
}

new ResizeObserver(() => {
  if (!split || splitFrame) return;
  splitFrame = requestAnimationFrame(() => {
    splitFrame = 0;
    if (!split) return;
    const area = $('term-area');
    if ((area.clientWidth > 0 && area.clientWidth < Split.NARROW_PANE) !== splitCollapsed) render();
    else {
      layoutPanes();
      syncPaneDetailsClock();
    }
  });
}).observe($('term-area'));

// Drop zones: a tab or a sidebar chat dragged over the stage splits the pane under the pointer, or opens in it.
const dropBox = node('div', 'drop');
const ZONE_LABELS = { left: 'split.zone.left', right: 'split.right', top: 'split.zone.top', bottom: 'split.down', center: 'split.zone.center' };
dropBox.append(...Split.ZONES.map((zone) => {
  const span = node('span', 'zone');
  span.dataset.z = zone;
  return span;
}));
$('term-area').append(dropBox);
let dropAt = null;
function endPaneDrop() {
  dropBox.classList.remove('is-on');
  dropAt = null;
}
function draggedChatId() {
  return draggedTab?.chat?.id ?? null;
}
function paneDropAt(event) {
  const area = $('term-area').getBoundingClientRect();
  const boxes = split ? [...paneEls].map(([id, el]) => [id, el.getBoundingClientRect()]) : [[activeId, area]];
  for (const [target, rect] of boxes) {
    if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) continue;
    return { target, zone: Split.zoneAt((event.clientX - rect.left) / rect.width, (event.clientY - rect.top) / rect.height), box: { left: rect.left - area.left, top: rect.top - area.top, width: rect.width, height: rect.height } };
  }
  return null;
}
// Paints the drop zones for chat id at a point; chat is a sidebar chat that is not open yet. Returns where it would land, or null.
function showPaneDrop(x, y, id, chat) {
  const at = paneDropAt({ clientX: x, clientY: y });
  if (!at) return endPaneDrop();
  const base = splitBase();
  dropAt = { ...at, id, chat };
  const z = deckScale();
  Object.assign(dropBox.style, { left: `${at.box.left / z}px`, top: `${at.box.top / z}px`, width: `${at.box.width / z}px`, height: `${at.box.height / z}px` });
  for (const zone of dropBox.children) {
    const why = Split.refusal(base, id, at.target, zone.dataset.z);
    zone.textContent = t(why === 'same' ? 'split.zone.same' : why ? 'split.zone.max' : ZONE_LABELS[zone.dataset.z]);
    zone.classList.toggle('is-no', Boolean(why));
    zone.classList.toggle('is-over', zone.dataset.z === at.zone);
  }
  dropBox.classList.add('is-on');
  return at;
}
$('term-area').addEventListener('dragover', (event) => {
  const id = draggedChatId();
  if (!id || !chats.has(activeId)) return;
  event.preventDefault();
  const at = showPaneDrop(event.clientX, event.clientY, id, null);
  if (at) event.dataTransfer.dropEffect = Split.refusal(splitBase(), id, at.target, at.zone) ? 'none' : 'move';
}, true);
$('term-area').addEventListener('dragleave', (event) => {
  if (!$('term-area').contains(event.relatedTarget)) endPaneDrop();
});
// Opens the chat dropped on a pane: split the pane, or resume a sidebar chat that is not open.
function dropOnPanes(at) {
  if (!at || !chats.has(activeId)) return;
  if (chats.has(at.id)) return splitWith(at.zone, at.id, at.target);
  if (!at.chat) return;
  if (Split.refusal(splitBase(), at.id, at.target, at.zone)) return showUndo(t('split.limit'), null, true);
  pendingDrop = { id: at.id, target: at.target, zone: at.zone };
  resumeSession(at.chat);
}
$('term-area').addEventListener('drop', (event) => {
  if (!draggedChatId()) return;
  event.preventDefault();
  event.stopPropagation();
  const at = dropAt;
  endPaneDrop();
  dropOnPanes(at);
}, true);
// A refused zone gets no drop event, so it says why here.
function refusedPaneDrop(at) {
  if (!at || !chats.has(activeId)) return;
  const why = Split.refusal(splitBase(), at.id, at.target, at.zone);
  if (why) showUndo(t(why === 'limit' ? 'split.limit' : 'split.zone.same'), null, true);
}
document.addEventListener('dragend', () => {
  const at = dropAt;
  endPaneDrop();
  refusedPaneDrop(at);
}, true);

// Capture phase: xterm must never see these keys. With one chat on screen, only Ctrl+\ is taken from the terminal.
window.addEventListener('keydown', (event) => {
  if (recordingShortcut || !chats.has(activeId) || document.querySelector('dialog:modal')) return;
  if (event.target.closest?.('input, textarea:not(.xterm-helper-textarea), select, [contenteditable="true"]')) return;
  const shortcut = Split.paneShortcut(event, split ? splitIds().length : 1);
  if (!shortcut) {
    if (split && event.target === document.body && Split.typesText(event)) chats.get(activeId).term.focus();
    return;
  }
  event.preventDefault();
  event.stopPropagation();
  if (event.repeat) return;
  if (shortcut.action === 'focus') activate(splitIds()[shortcut.index]);
  else if (shortcut.action === 'close') closePane(activeId);
  else splitWith('right', Split.nextChat(tabOrder(), splitBase(), activeId));
}, true);

function markActiveSession() {
  paintPaneBadges();
  for (const button of $('groups').querySelectorAll('[data-session][aria-current]')) {
    if (button.dataset.session !== activeId) button.removeAttribute('aria-current');
  }
  if (activeId) {
    for (const button of $('groups').querySelectorAll(`[data-session="${CSS.escape(activeId)}"]:not([aria-current])`)) {
      button.setAttribute('aria-current', 'true');
    }
  }
}

function activate(id) {
  deck.debugLog('ui', `activate ${id}`);
  const previous = chats.get(activeId);
  const chat = chats.get(id);
  const wasShown = paneEls.has(id);
  if (chat) {
    split = splitFor(chat);
    flushLow(chat);
  }
  if (previous !== chat && previous) {
    // A hidden history chat keeps how far it was from the bottom.
    if (previous.shell) previous.fromBottom = fromEnd(previous.shell);
    previous.root.hidden = true;
  }
  if (chat) chat.root.hidden = false;
  activeId = id;
  loadNotices();
  render();
  markActiveSession();
  if (!chat) return syncTerminalButton();
  setAttention(chat, false);
  closeChatNotices(chat.id);
  if (chat.status === 'replied' || chat.status === 'compacted') setStatus(chat, null);
  if (chat.shell && !wasShown) chat.shell.scrollTop = chat.shell.scrollHeight - chat.shell.clientHeight - (chat.fromBottom ?? 0);
  syncTerminalButton();
  syncSize(chat);
  chat.term.focus();
}

// ConPTY repaints the whole screen after every resize, so a chat takes its new size once, when it has stopped changing.
const RESIZE_SETTLE_MS = 150;

function syncSize(chat) {
  clearTimeout(chat.sizeTimer);
  if (document.hidden || chat.root.hidden) return;
  if (!chat.cols) return applySize(chat);
  const size = chat.fit.proposeDimensions();
  if (!size || (size.cols === chat.term.cols && size.rows === chat.term.rows && size.cols === chat.cols && size.rows === chat.rows)) return;
  chat.sizeTimer = setTimeout(() => applySize(chat), RESIZE_SETTLE_MS);
}

function applySize(chat) {
  if (document.hidden || chat.root.hidden || chats.get(chat.id) !== chat) return;
  const apply = () => {
    if (document.hidden || chat.root.hidden || chats.get(chat.id) !== chat) return;
    chat.fit.fit();
    if (chat.state === 'error' || (chat.term.cols === chat.cols && chat.term.rows === chat.rows)) return;
    chat.cols = chat.term.cols;
    chat.rows = chat.term.rows;
    deck.resize(chat.id, chat.cols, chat.rows);
  };
  const cols = chat.fit.proposeDimensions()?.cols;
  if (!cols || cols === chat.cols || chat.state !== 'running' || chat.held || chat.term.buffer.active.type !== 'normal') return apply();
  // Before a width change the screen is erased: xterm would rewrap Claude Code's frame and push a stale copy of it into
  // the scrollback, above the repaint. frugal: history rows that no longer fit the screen at the new width are not kept.
  flushLow(chat);
  chat.term.write('\x1b[m\x1b[H\x1b[2J', apply);
}

// A new size that arrives while Claude Code starts finds no process to take it: it is applied again once there is one.
function catchUpSize(chat, { cols, rows }) {
  if (chats.get(chat.id) !== chat || (chat.cols === cols && chat.rows === rows)) return;
  chat.cols = cols;
  chat.rows = rows;
  applySize(chat);
}

// Ctrl+_ is the undo key of the Claude Code prompt; its TUI has no redo action (2.1.287).
const TUI_UNDO = '\x1f';
// chat:imagePaste of the Claude Code prompt: Alt+V on Windows, Ctrl+V elsewhere (2.1.287).
const TUI_IMAGE_PASTE = navigator.platform === 'Win32' ? '\x1bv' : '\x16';

function handleTerminalKey(chat, event) {
  if (event.type !== 'keydown' || !event.ctrlKey || event.altKey || event.shiftKey || event.metaKey) return true;
  const key = event.key.toLowerCase();
  if (key === 'c' && chat.term.hasSelection()) {
    navigator.clipboard.writeText(chat.term.getSelection());
    chat.term.clearSelection();
  } else if (key === 'v') {
    navigator.clipboard.readText().catch(() => '').then((text) => {
      if (text) chat.term.paste(text);
      else deck.input(chat.id, TUI_IMAGE_PASTE);
      backToTerminal(chat);
    });
  } else if (key === 'z') {
    deck.input(chat.id, TUI_UNDO);
    backToTerminal(chat);
  } else {
    return true;
  }
  event.preventDefault();
  return false;
}

const folderName = (cwd) => cwd.split(/[\\/]/).filter(Boolean).pop() ?? cwd;

let infoPanelOpen = true;
try {
  infoPanelOpen = localStorage.getItem('infoPanel') !== 'closed';
} catch {}
let infoElapsedClock = 0;
let infoAgentsClock = 0;
let infoRefresh;
// Settings > Chats > Refresh chat details, in ms. 'live' reads every second.
const DETAILS_REFRESH = { live: 1000, 2: 2000, 5: 5000, 10: 10000, 30: 30000 };
const detailsRefresh = () => {
  const saved = localStorage.getItem('detailsRefresh');
  return Object.hasOwn(DETAILS_REFRESH, saved) ? saved : '5';
};
function startInfoElapsed() {
  clearInterval(infoElapsedClock);
  if (document.hidden || !infoChatId || !$('info-chat').open) return;
  const chat = chats.get(infoChatId);
  const tick = () => {
    const detail = $('info-elapsed');
    const text = elapsed(chat);
    if (detail && detail.textContent !== text) detail.textContent = text;
  };
  tick();
  infoElapsedClock = setInterval(tick, 1000);
}

function startInfoClock() {
  clearInterval(infoAgentsClock);
  if (document.hidden || !infoChatId) return;
  infoRefresh();
  infoAgentsClock = setInterval(infoRefresh, DETAILS_REFRESH[detailsRefresh()]);
}
let infoChatId = null;
let infoGeneration = 0;

function elapsed(chat) {
  if (!chat.startedAt) return '';
  const seconds = Math.max(0, Math.floor((Date.now() - chat.startedAt) / 1000));
  const minutes = Math.floor(seconds / 60);
  return minutes < 60 ? `${minutes}:${String(seconds % 60).padStart(2, '0')}` : `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`;
}

const INFO_MODEL_MARKS = { haiku: 'zap', sonnet: 'gauge', opus: 'brain', fable: 'sparkle' };
const INFO_EFFORT_MARKS = { low: 'signal-low', medium: 'signal-medium', high: 'signal-high', xhigh: 'signal', max: 'rocket' };

function chatEffort(chat) {
  const effort = chat.effort?.toLowerCase();
  return Object.hasOwn(INFO_EFFORT_MARKS, effort) ? t(`common.effort.${effort}`) : chat.effort;
}

// The dock's Model and Effort selects list the same families and levels the details panel knows.
const DOCK_MODELS = Object.keys(INFO_MODEL_MARKS);
const DOCK_EFFORTS = Object.keys(INFO_EFFORT_MARKS);
const DOCK_PICK_MS = 8000;
const dockModelKey = (model) => model?.toLowerCase().match(/\b(haiku|sonnet|opus|fable)\b/)?.[0] ?? null;

function fillDockPick(select, values, marks, label, tip) {
  select.replaceChildren(select.firstElementChild, ...values.map((value) => {
    const option = document.createElement('option');
    option.value = value;
    option.dataset.tip = tip(value);
    option.append(icon(marks[value]), label(value));
    return option;
  }));
}
fillDockPick($('dock-model'), DOCK_MODELS, INFO_MODEL_MARKS, (key) => key[0].toUpperCase() + key.slice(1), (key) => t(`dock.model.${key}.tip`));
fillDockPick($('dock-effort'), DOCK_EFFORTS, INFO_EFFORT_MARKS, (key) => t(`common.effort.${key}`), (key) => t(`dock.effort.${key}.tip`));
// Settings > Chats > New chats: empty keeps Claude Code's own default.
fillDockPick($('settings-default-model'), DOCK_MODELS, INFO_MODEL_MARKS, (key) => key[0].toUpperCase() + key.slice(1), (key) => t(`dock.model.${key}.tip`));
$('settings-default-model').firstElementChild.after(Object.assign(document.createElement('option'), { value: '', textContent: t('settings.chats.model.default') }));
const defaultModel = () => (DOCK_MODELS.includes(localStorage.getItem('defaultModel')) ? localStorage.getItem('defaultModel') : '');
const defaultEffort = () => (DOCK_EFFORTS.includes(localStorage.getItem('defaultEffort')) ? localStorage.getItem('defaultEffort') : '');
const taskDisplay = () => (localStorage.getItem('taskDisplay') === 'one' ? 'one' : 'two');

// What the chat reports wins; a choice just made shows until the status line catches up, or for a few seconds.
function dockPicked(chat, kind, real) {
  const wanted = chat?.dockPick?.[kind];
  if (!wanted) return real;
  if (wanted === real || Date.now() - chat.dockPick.at > DOCK_PICK_MS) {
    delete chat.dockPick[kind];
    return real;
  }
  return wanted;
}

function drawDockPick(select, label, value, text, off) {
  let other = select.querySelector('option[data-other]');
  if (value) other?.remove();
  else if (!other) {
    other = document.createElement('option');
    other.dataset.other = '';
    other.value = '';
    other.disabled = true;
    select.append(other);
  }
  if (!value && other.textContent !== text) other.textContent = text;
  if (!select.matches(':open')) select.value = value ?? '';
  select.disabled = off;
  select.dataset.tip = t('prompt.reading', { label, value: text });
}

function drawDockPicks(chat) {
  const live = Boolean(chat) && chat.state === 'running' && chat.status !== 'working';
  const family = dockModelKey(chat?.model);
  const modelKey = dockPicked(chat, 'model', family);
  const effort = chat?.effort?.toLowerCase();
  const effortKey = dockPicked(chat, 'effort', Object.hasOwn(INFO_EFFORT_MARKS, effort) ? effort : null);
  const models = $('dock-model');
  for (const option of models.querySelectorAll('option[value]:not([data-other])')) {
    const name = option.value[0].toUpperCase() + option.value.slice(1);
    const text = option.value === family ? shortModel(chat.model) : name;
    if (option.lastChild.textContent !== text) option.lastChild.textContent = text;
  }
  drawDockPick(models, t('account.model.label'), modelKey, (chat?.model && shortModel(chat.model)) || '–', !live || !family);
  drawDockPick($('dock-effort'), t('sort.effort.label'), effortKey, (chat && chatEffort(chat)) || '–', !live || !family);
}

function switchDockPick(kind, value) {
  const chat = chats.get(activeId);
  if (!chat || chat.state !== 'running') return drawDockPicks(chat);
  chat.dockPick = { ...chat.dockPick, [kind]: value, at: Date.now() };
  // Ctrl+U clears what was typed, so a draft cannot turn the command into a prompt.
  deck.input(chat.id, `\x15/${kind} ${value}\r`);
  chat.term.focus();
}

function drawInfo(chat) {
  if (document.hidden || !infoPanelOpen || !chat || chat.id !== activeId || !$('info-chat').open) return;
  const account = [...accountState.accounts, ...accountState.others].find((entry) => entry.id === chat.account);
  const context = [chat.context != null ? t('common.percent', { percent: Math.round(chat.context) }) : '', chat.contextTokens != null && chat.contextSize != null ? t('usage.context.ratio', { used: compact.format(chat.contextTokens), total: compact.format(chat.contextSize) }) : ''].filter(Boolean).join(' \u00b7 ');
  const tokens = chat.inputTokens != null || chat.outputTokens != null ? t('info.tokens.in-out', { input: compact.format(chat.inputTokens ?? 0), output: compact.format(chat.outputTokens ?? 0) }) : '';
  const canSwitch = (chat.state === 'running' || chat.state === 'starting') && chat.account;
  const permissions = [chat.adminOn && t('badge.admin.label'), chat.bypassOn && t('info.permissions.bypass')].filter(Boolean).join(' \u00b7 ') || t('info.permissions.default');
  const permissionActions = [
    canSwitch && !chat.bypassOn && !bypassOn() && infoAction('shield', t('badge.bypass.tip'), () => toggleBypass(chat)),
    canSwitch && !chat.adminOn && !adminOn() && infoAction('lock', t('badge.admin.tip'), () => toggleAdmin(chat)),
  ].filter(Boolean);
  const effort = chat.effort?.toLowerCase();
  const effortLabel = chatEffort(chat);
  const model = chat.model?.toLowerCase().match(/\b(haiku|sonnet|opus|fable)\b/)?.[0];
  const stateMark = chat.status === 'working' || chat.status === 'compacted' ? tabStatusIcon(chat.status)
    : chat.state === 'running' ? icon(chat.status === 'waiting' ? 'chat' : 'moon') : null;
  const rows = [
    ['topic', t('info.task'), chat.name, 'info-title', [], infoTitleTip(chat)],
    ['activity', t('info.state'), STATUS_LABEL[chat.status] ?? STATE_LABEL[chat.state](chat), null, [], null, stateMark],
    ['terminal', t('info.session'), chat.id.split('-')[0], 'info-session'],
    ['user', t('clean.col.account'), account?.name ?? chat.account],
    ['sparkle', t('account.model.label'), chat.model, null, [], null, icon(INFO_MODEL_MARKS[model] ?? 'sparkle')],
    ['gauge', t('sort.effort.label'), effortLabel, null, [], null, icon(INFO_EFFORT_MARKS[effort] ?? 'signal-medium')],
    [permissions === t('info.permissions.default') ? 'lock' : 'shield', t('settings.permissions.title'), permissions, null, permissionActions],
    ['clock', t('info.elapsed'), elapsed(chat), 'info-elapsed'],
    ['context', t('usage.context.label'), context],
    ['hash', t('info.tokens'), tokens],
    ['coin', t('info.cost'), chat.cost > 0 ? t('common.cost-usd', { amount: chat.cost.toFixed(2) }) : ''],  // Claude Code may report 0 for a chat it did not price
  ];
  const session = currentIndex?.sessions?.find((s) => s.id === chat.id);
  const parent = session?.parentId && currentIndex.sessions.find((s) => s.id === session.parentId);
  const earlier = session && chatsById.get(session.chatId);
  const sessionCount = earlier ? earlier.earlier.length + 1 : 0;
  const links = [
    session && infoLink('link', t('chat.link.linked'), parent ? (chatsById.get(parent.chatId) ?? parent).title : t('info.link.none'), parent ? `${(chatsById.get(parent.chatId) ?? parent).title}
${t('chat.link.linked-tip')}` : t('chat.link.tip'), linkChat),
    sessionCount >= 2 && infoLink('topic', t('info.sessions'), String(sessionCount), t('info.sessions.tip'), showChatHistory),
  ].filter(Boolean);
  // The kept rows' buttons act on the chat they were built for.
  const details = $('info-details');
  if (details.owner !== chat) details.replaceChildren();
  details.owner = chat;
  patchChildren(details, [...rows.filter(([, , value]) => value != null && value !== '').flatMap((row) => infoRow(...row)), ...links.flat()]);
  const sessionId = $('info-session');
  if (sessionId) sessionId.dataset.tip = chat.id;
}
// A key-value pair of the details panel: icon and label at the start, value at the end.
function infoRow(name, label, value, id, actions = [], tip, valueMark) {
  const term = node('dt', '', label);
  const mark = icon(name);
  mark.classList.add('icon--sm');
  term.prepend(mark);
  const detail = node('dd');
  const text = node('span', 'kv__v', value);
  if (id) text.id = id;
  if (tip) text.dataset.tip = tip;
  if (valueMark) {
    // The working mark keeps its 16px frame, as in the v3 details panel.
    if (!valueMark.classList.contains('st')) valueMark.classList.add('icon--sm');
    valueMark.setAttribute('aria-hidden', 'true');
    detail.append(valueMark);
  }
  detail.append(text, ...actions);
  return [term, detail];
}
// A details value that is itself the control.
function infoLink(name, label, value, tip, run) {
  const [term, detail] = infoRow(name, label, '');
  const button = node('button', 'kv__v kv__link', value);
  button.type = 'button';
  button.dataset.tip = tip;
  button.onclick = () => run(button);
  detail.replaceChildren(button);
  return [term, detail];
}
// A small icon action at the end of a details value.
function infoAction(name, tip, run) {
  const button = node('button', 'btn btn--icon btn--ghost');
  button.type = 'button';
  const mark = icon(name);
  mark.classList.add('icon--sm');
  button.append(mark);
  button.dataset.tip = tip;
  button.setAttribute('aria-label', tip);
  button.onclick = run;
  return button;
}

const TASK_STATUS = { running: t('chat.state.running'), retrying: t('info.status.retrying'), done: t('info.done.label'), failed: t('info.failed.label'), changed: t('info.status.changed'), timeout: t('info.status.timeout'), cancelled: t('info.cancelled.label'), interrupted: t('info.status.interrupted'), background: t('info.status.background'), stopped: t('info.status.stopped'), killed: t('info.status.killed'), 'not delegated': t('task.not-delegated') };

// Accounts go by the name the usage panel shows; a run job with no account ran its command here, with no model.
const accountLabel = (id) => [...accountState.accounts, ...accountState.others].find((account) => account.id === id)?.name ?? id.replace(/^oc-/, '');
// Local: subagents of the chat and run jobs that ran here. A delegate job's account is logged only when it ends, so its kind marks it while it runs.
const isLocal = (task) => !task.account && (!task.kind || task.kind === 'run');
const taskAccount = (task) => (task.account ? accountLabel(task.account) : task.kind === 'run' ? t('info.local.label') : '');
const taskSpan = (seconds) => (seconds == null ? '' : seconds < 60 ? tp('time.seconds', seconds) : spanText(seconds * 1000));
// A run job's command names it, without the cd, export and set steps around it.
const commandTitle = (check) => check.split(/;|&&/).map((part) => part.trim()).filter((part) => part && !/^(set|export|cd|taskkill)\b|^\w+=/.test(part)).join(' && ') || check;
// The one title a task, delegate, command or monitor shows: list row, card heading, its tip, notices and the token estimate.
// From what the item was asked to do, never its result, so every place summarizes the same text.
const activityTitle = (entry) => ('shell' in entry ? entry.description || commandTitle(entry.command) : entry.kind === 'run' && entry.check ? commandTitle(entry.check) : String(entry.description || entry.name).trim().split(/\r?\n/)[0]);
// The text its description says what it is about.
const activityAbout = (entry) => ('shell' in entry ? entry.command || entry.description : entry.check || entry.description || entry.name);

// jobs.jsonl is written by other programs: `failures` may be a count or anything else instead of the list of tries.
const triesOf = (task) => (Array.isArray(task.failures) ? task.failures.filter((entry) => entry && typeof entry === 'object') : []);
const isFailed = (task) => task.status === 'failed' || task.status === 'not delegated';
// An edit whose check failed with no error, or the same way twice: the check or the brief was wrong, the changes stay in the tree.
const checkFailed = (task) => task.status === 'failed' && task.kind === 'edit' && task.cause === 'brief';
const taskStatus = (task) => (checkFailed(task) ? t('task.check-failed') : TASK_STATUS[task.status] ?? task.status);
const TASK_CAUSES = ['account', 'env', 'brief', 'code', 'frugal'];
const timedOut = (text) => /timed out/i.test(text ?? '');
// Earlier failed tries make a running task retrying and a finished one done after retries; a failure that left changes in the tree is its own state.
function taskState(task) {
  if (task.cut === true) return 'cut';
  const retries = triesOf(task).length;
  if (task.running) return retries ? 'retrying' : 'running';
  if (task.status === 'cancelled') return 'cancelled';
  if (!isFailed(task)) return retries ? 'retried' : 'done';
  if (checkFailed(task) || /after changing/.test(task.result ?? '')) return 'changed';
  return timedOut(task.result) || timedOut(triesOf(task).at(-1)?.reason) ? 'timeout' : 'failed';
}
const stateLabel = (state, task) => (state === 'cut' ? t('info.tasks.cut') : state === 'retried' ? tp('info.status.retried', triesOf(task).length) : TASK_STATUS[state]);
const STATUS_MARK = { cut: 'cancel', live: 'live', done: 'check', retried: 'check-retry', changed: 'alert', timeout: 'clock', failed: 'x', cancelled: 'cancel', interrupted: 'cancel', stopped: 'cancel', killed: 'cancel', background: 'moon' };
const TASK_RANK = { running: 0, retrying: 0, cut: 1, failed: 1, changed: 1, timeout: 1, cancelled: 2, done: 2, retried: 2 };
function statusMark(state, label) {
  if (state === 'running' || state === 'retrying') {
    const mark = tabStatusIcon('working');
    mark.setAttribute('aria-label', label);
    return mark;
  }
  const mark = node('span', `st is-${state}`);
  // Inlined, so CSS can move the parts: loops while work goes on, once for failed, timeout and changed, still when done.
  const image = inlineIcon(STATUS_MARK[state]);
  image.setAttribute('aria-hidden', 'true');
  mark.append(image);
  mark.setAttribute('role', 'img');
  mark.setAttribute('aria-label', label);
  return mark;
}
const typeChip = (type, label) => node('span', `chip chip--${type}`, label);
const listItem = (child) => {
  const item = node('li');
  item.append(child);
  return item;
};

// Every activity row has a detail card: a hover or keyboard focus shows it beside the row, a click pins it there
// until a click outside or Escape. A row carries its card's key in data-card and builds the content in row.card().
const card = node('div', 'card');
card.popover = 'manual';
document.body.append(card);
observeStatus(card);
const CARD_DELAY = 250;
let cardRow = null;
let cardPinned = false;
let cardTimer = 0;
const rowControl = (row) => (row.matches('button') ? row : row.querySelector('button'));

// A one-line title is measured where it is drawn; only one that overflows asks for a summary, sized to the characters that fit.
// A description is asked for every item, sized to the line it has, whether or not its source fits.
const fitted = new Map(); // slot, item and text -> the characters last asked for
const titled = new WeakMap();
const wrapped = new Set(); // detail blocks measured wrapping past NEEDED_LINES, asked for as needed:wrapped
let fitTimer = 0;
let resizeTimer = 0;
const fitKey = ({ slot, item, original }) => `${slot}\n${item}\n${original}`;
// A description shows only once summarized: until then its source is on screen already, as the title or the command.
// Kept in place with no height, so its overflow is still measured and asks for one.
// Every item the open chats' details hold is queued at once, so the progress shows the real total and drawing then reads the cache.
// Drawing alone asked one at a time: only a row or card on screen was measured, and the queue's count restarted with each.
// A line item not drawn yet takes the room last measured for its kind of row; a description before any card was open, a row's.
const rooms = new Map(); // slot -> the characters one line of it held when last measured
const slotOf = (item) => (item === 'tabs' ? 'tab' : item === 'descriptions' ? 'about' : 'row');
let prefetchTimer = 0;
function prefetchSummaries() {
  clearTimeout(prefetchTimer);
  prefetchTimer = setTimeout(async () => {
    if (!summaries.enabled() || !summaries.ai()) return;
    const pairs = await openChatTexts().catch(() => []);
    summaries.prefetch(pairs.map(([item, original]) => {
      if (!summaries.oneLine(item)) return [item, original];
      const slot = slotOf(item);
      const key = fitKey({ slot, item, original });
      const chars = fitted.get(key) ?? lineChars(item, original, rooms.get(slot) ?? rooms.get('row'));
      if (chars === null) return null;
      fitted.set(key, chars);
      return [item, original, chars];
    }).filter(Boolean));
  }, 300);
}
const quietAbout = (element, item, original) => element.classList.toggle('is-quiet', item === 'descriptions' && element.textContent === original);

function summaryTitle(element, item, original, slot = 'row') {
  const info = { item, original, slot };
  titled.set(element, info);
  element.dataset.fit = '';
  const text = summaries.view(item, original, fitted.get(fitKey(info)));
  if (element.textContent !== text) element.textContent = text;
  quietAbout(element, item, original);
  // One line holds also while the summary is pending or after it failed.
  element.classList.toggle('is-line', summaries.oneLine(item));
  fitTimer ||= setTimeout(fitTitles, 60);
}

function fitTitles() {
  fitTimer = 0;
  if (!summaries.enabled()) return;
  for (const element of card.querySelectorAll('[data-wrap]')) {
    const key = element.dataset.wrap;
    if (wrapped.has(key)) continue;
    const style = getComputedStyle(element);
    const lines = visualLines(element.getBoundingClientRect().height / (element.currentCSSZoom || 1), parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.4);
    if (lines <= NEEDED_LINES) continue;
    wrapped.add(key);
    if (cardRow?.isConnected) {
      drawCard();
      placeCard();
    }
  }
  for (const element of document.querySelectorAll('[data-fit]')) {
    const info = titled.get(element);
    if (!info || !summaries.oneLine(info.item)) continue;
    const full = element.textContent === info.original;
    const room = lineRoom(element.clientWidth, element.scrollWidth, element.textContent.length);
    if (room !== null) {
      // The first measure of a kind of row lets the rest of the open chats be asked with it.
      if (!rooms.has(info.slot)) prefetchSummaries();
      rooms.set(info.slot, room);
    }
    let chars = lineCapacity(element.clientWidth, element.scrollWidth, element.textContent.length);
    if (chars === null && info.item === 'descriptions' && full) chars = room;
    if (chars === null) continue;
    const key = fitKey(info);
    const last = fitted.get(key);
    if (last !== undefined) {
      // The original waits for its summary, so only a narrower box asks again; a summary that still overflows asks for fewer.
      if (full ? chars >= last : last <= LINE_MIN) continue;
      if (!full) chars = Math.min(chars, last - 1);
    }
    fitted.set(key, chars);
    element.textContent = summaries.view(info.item, info.original, chars);
    quietAbout(element, info.item, info.original);
  }
}

// A drag of the details panel fires this for every pixel: wait for it to settle before asking.
const refit = new ResizeObserver(() => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => (fitTimer ||= setTimeout(fitTitles, 0)), 250);
});
refit.observe($('info-panel'));
refit.observe($('tabs'));
refit.observe(card);

function originalButton(open, toggle) {
  const button = node('button', 'fail__orig', t(open ? 'summary.show-summary' : 'summary.show-original'));
  button.type = 'button';
  button.dataset.tip = t(open ? 'summary.show-summary.tip' : 'summary.show-original.tip');
  button.onclick = (event) => {
    event.stopPropagation(); // The redraw detaches the button, which would read as a click outside the card.
    toggle();
  };
  return button;
}

// The link inside the open card; its key names the box it opens.
function originalLink(key) {
  const button = originalButton(shownInFull.has(key), () => {
    if (!shownInFull.delete(key)) shownInFull.add(key);
    if (!cardRow) return;
    drawCard();
    placeCard();
    card.querySelector(`[data-act="${CSS.escape(key)}"]`)?.focus();
  });
  button.dataset.act = key;
  // Part of the markup, so a redraw never keeps a link bound to another box.
  button.dataset.open = shownInFull.has(key);
  return button;
}

function summaryBlock({ outItem, outKey, outLabel, out }) {
  const short = summaries.view(outItem, out);
  const block = cardBlock(outLabel, shownInFull.has(outKey) ? out : short);
  if (short !== out) block.append(originalLink(outKey));
  return block;
}

function bindSummary(element, item, original) {
  const bound = boundSummaries.get(element);
  const open = bound?.original === original && bound.open;
  boundSummaries.set(element, { item, original, open });
  drawBound(element);
}

function drawBound(element) {
  const bound = boundSummaries.get(element);
  // Something else wrote here since: the element is no longer ours.
  if (bound.drawn !== undefined && element.textContent !== bound.drawn) return void boundSummaries.delete(element);
  const short = summaries.view(bound.item, bound.original);
  element.textContent = bound.open ? bound.original : short;
  if (short !== bound.original) {
    element.append(' ', originalButton(bound.open, () => {
      bound.open = !bound.open;
      drawBound(element);
      element.querySelector('button')?.focus();
    }));
  }
  bound.drawn = element.textContent;
}

// Summaries finish one by one; one redraw covers those that land together.
function drawSummaries() {
  clearTimeout(summaryRedraw);
  summaryRedraw = setTimeout(() => {
    for (const chat of chats.values()) {
      const label = chat.tab?.querySelector('.tab__label');
      if (label) summaryTitle(label, 'tabs', chat.name, 'tab');
    }
    // The Tasks list in Settings is drawn once, so its titles change in place.
    for (const row of $('tasks-list').querySelectorAll('[data-card]')) summaryTitle(row.querySelector('.act__t'), ...row.summary);
    drawSubagents(infoTasks, infoCommands);
    drawCommands(infoCommands);
    refreshFailureNotices();
    for (const element of [...boundSummaries.keys()]) drawBound(element);
    if (cardRow?.isConnected) {
      drawCard();
      placeCard();
    }
  }, 50);
}

// The [item, text] pairs the open chats show now, for the token estimate.
async function openChatTexts() {
  const pairs = [];
  await Promise.all([...chats.values()].map(async (chat) => {
    pairs.push(['tabs', chat.name]);
    const [tasks, commands] = await Promise.all([deck.subagents(chat.id, chat.cwd), deck.commands(chat.id, chat.cwd)]).catch(() => [[], []]);
    for (const task of tasks.slice(-20)) {
      const delegate = !/:agent-[^:]+\.jsonl$/.test(task.key) && task.kind !== 'run';
      pairs.push([taskItem(task, delegate), activityTitle(task)]);
      pairs.push(['descriptions', activityAbout(task)]);
      for (const f of triesOf(task)) pairs.push([f.cause === 'account' ? 'errors' : 'failures', f.reason]);
      if (!triesOf(task).length && task.result && ['failed', 'not delegated', 'cancelled', 'interrupted'].includes(task.status)) {
        pairs.push([task.cause === 'account' ? 'errors' : 'failures', task.result]);
      }
      pairs.push([task.cause === 'account' && isFailed(task) ? 'errors' : 'results', task.result]);
    }
    for (const command of commands.slice(-20)) {
      pairs.push([commandItem(command), activityTitle(command)]);
      pairs.push(['descriptions', activityAbout(command)]);
    }
  }));
  return pairs;
}

function syncSummarySettings() {
  const on = summaries.enabled();
  const ai = summaries.ai();
  $('settings-summaries').checked = on;
  for (const [item] of SUMMARY_ITEMS) {
    for (const radio of document.getElementsByName(`summary-${item}`)) {
      radio.checked = radio.value === summaries.mode(item);
      // A description is new text, which only AI can write.
      radio.disabled = !on || (item === 'descriptions' && !ai);
    }
  }
}

function setSummaries(on) {
  localStorage.setItem('summaries', on);
  syncSummarySettings();
  summaries.reset();
  if (on) prefetchSummaries();
}

$('settings-summaries').onchange = (event) => setSummaries(event.target.checked);
const AI_MODELS = { haiku: 'Haiku', sonnet: 'Sonnet', opus: 'Opus' };
const AI_CHOICES = {
  summaries: ['local', ...Object.keys(AI_MODELS)], titles: Object.keys(AI_MODELS), ask: Object.keys(AI_MODELS), mcp: ['local', ...Object.keys(AI_MODELS)],
};
function aiOption(value) {
  const option = new Option('', value);
  const label = node('span', 'opt', value === 'local' ? t('settings.ai.local') : AI_MODELS[value]);
  label.append(node('small', '', t(`settings.ai.${value}.hint`)));
  option.append(label, node('span', 'opt__meta', t(value === 'local' ? 'settings.ai.meta.local' : 'settings.ai.meta.account')));
  return option;
}
function drawAiModels() {
  drawAiLocal();
  $('settings-ai-fallback').checked = aiFallback;
}
for (const [feature, values] of Object.entries(AI_CHOICES)) {
  const select = $(`settings-ai-${feature}`);
  select.append(...values.map(aiOption));
  select.onchange = async () => {
    const before = aiChoices[feature];
    const value = select.value;
    // Summarizing the open chats spends tokens, so the first AI choice for summaries asks, as the old switch did.
    if (feature === 'summaries' && before === 'local' && !value.includes('@') && chats.size) {
      select.disabled = true;
      // A failed count still asks, with what the tabs alone would cost.
      const count = await openChatTexts().then((pairs) => summaries.pending(pairs)).catch(() => chats.size);
      select.disabled = false;
      const tokens = (count * TOKENS_PER_TEXT).toLocaleString(currentLanguage());
      if (count && !await askConfirm(t('summary.confirm.title'), tp('summary.confirm.text', chats.size, { tokens }), t('summary.confirm.action'))) {
        select.value = before;
        return;
      }
    }
    try {
      await deck.aiModelSet(feature, value);
    } catch (error) {
      select.value = before;
      return showStatus('settings-ai-status', t('settings.ai.error', { error }), true);
    }
    aiChoices[feature] = value;
    if (feature !== 'summaries') return;
    syncSummarySettings();
    summaries.reset();
    if (value !== 'local') prefetchSummaries();
  };
}
$('settings-ai-fallback').onchange = (event) => {
  const on = event.target.checked;
  deck.aiFallbackSet(on).then(() => { aiFallback = on; }, (error) => {
    event.target.checked = aiFallback;
    showStatus('settings-ai-status', t('settings.ai.error', { error }), true);
  });
};
// Settings > Providers > Local models: Ollama, LM Studio and llama.cpp on this PC and on machines the person added (local_models.rs). The
// models they list are offered in the Deck AI features' selects above, as "<server> <host>" and the model's name.
const SERVER_NAMES = { ollama: 'Ollama', lmstudio: 'LM Studio', llamacpp: 'llama.cpp' };
const LOCAL_PORTS = { ollama: 11434, lmstudio: 1234, llamacpp: 8080 };
const localState = { loaded: false, loading: false, error: '', pc: [], machines: [], exposed: null };
let localRun = 0;
let localFound = null;
const localGroup = (id) => $(id).closest('.group__rows');
const localServers = () => [...localState.pc, ...localState.machines];
const localCount = (server) => tp('settings.local.count', server.models.length);
const localError = (code) => t(`settings.local.err.${['invalid', 'timeout', 'refused', 'dns', 'none', 'exists'].includes(code) ? code : code === 'http' ? 'none' : 'failed'}`);
// The address as the person reads it: no port when it is the server's own.
const localHost = (server) => {
  const [host, port] = server.addr.startsWith('[') ? [server.addr.slice(0, server.addr.indexOf(']') + 1), server.addr.slice(server.addr.indexOf(']') + 2)] : server.addr.split(':');
  return Number(port) === LOCAL_PORTS[server.kind] ? host : server.addr;
};
const localDetail = (model) => {
  const gigabytes = model.size ? `${new Intl.NumberFormat(currentLanguage(), { maximumFractionDigits: 1 }).format(model.size / 1e9)} GB` : '';
  return [gigabytes, model.quant, model.params].filter(Boolean).join(' · ');
};

function localDot(className, text) { return node('span', `dot ${className}`, text); }
function localHint(text) { return node('p', 'row__hint', text); }
function localWarn(text, bad = false) {
  const warn = node('p', bad ? 'row__warn row__warn--bad' : 'row__warn');
  const mark = icon('warn');
  mark.classList.add('icon--sm');
  warn.append(mark, node('span', '', text));
  return warn;
}
function localSwitch(checked, disabled, onchange) {
  const input = node('input', 'switch');
  input.type = 'checkbox';
  input.setAttribute('role', 'switch');
  input.checked = checked;
  input.disabled = disabled;
  input.onchange = () => onchange(input);
  return input;
}
function localToggle(name, checked, disabled, id) {
  const input = localSwitch(checked, disabled, (box) => localUse(id, box));
  input.setAttribute('aria-label', t('settings.local.use-named', { name }));
  const label = node('label', 'sw');
  label.append(node('span', '', t('settings.local.use')), input);
  return label;
}
function localRow(name, status, sub, controls, ...rest) {
  const row = node('div', 'ent ent--plain');
  const text = node('div', 'ent__text');
  const title = node('span', 'ent__name');
  title.append(node('span', '', name), ...status);
  const line = node('span', 'ent__sub');
  line.append(...sub);
  text.append(title, line);
  const ctl = node('div', 'ent__ctl');
  ctl.append(...controls);
  row.append(text, ctl, ...rest);
  return row;
}

async function localUse(id, input) {
  const on = input.checked;
  input.disabled = true;
  try {
    await deck.localUseSet(id, on);
  } catch (error) {
    input.checked = !on;
    input.disabled = false;
    return showStatus('pv-status', t('settings.ai.error', { error }), true);
  }
  for (const server of localServers()) {
    if (server.id === id) server.off = !on;
    for (const model of server.models) if (model.ref === id) model.off = !on;
  }
  drawLocal();
  refreshAiChoices();
}

function pcRow(server) {
  const name = SERVER_NAMES[server.kind];
  const exposed = server.kind === 'ollama' && server.running && localState.exposed;
  const address = exposed ? (/:\d+$/.test(exposed.replace(/^[a-z]+:\/\//i, '')) ? exposed.replace(/^[a-z]+:\/\//i, '') : `${exposed.replace(/^[a-z]+:\/\//i, '')}:${LOCAL_PORTS.ollama}`) : server.addr;
  const sub = [node('span', 'path', address)];
  if (server.running && server.version) sub.push(node('span', 'ver', `v${server.version}`));
  if (server.running) sub.push(node('span', '', localCount(server)));
  const status = [server.running ? (exposed || server.cve ? localDot('dot--warn', t('settings.local.warned')) : localDot('dot--ok', t('settings.local.running'))) : localDot('dot--off', t('settings.local.stopped'))];
  const hint = server.running ? t(`settings.local.${server.kind}.hint`) : t(`settings.local.${server.kind}.off`);
  const rest = [localHint(hint)];
  if (exposed) rest.push(localWarn(t('settings.local.warn-net', { host: exposed })));
  if (server.cve) rest.push(localWarn(t('settings.local.warn-cve', { version: server.version })));
  return localRow(name, status, sub, [localToggle(name, !server.off, !server.running, server.id)], ...rest);
}

function machineRow(server) {
  const name = SERVER_NAMES[server.kind];
  const sub = [node('span', 'path', server.addr)];
  if (server.running && server.version) sub.push(node('span', 'ver', `v${server.version}`));
  if (server.running) sub.push(node('span', '', localCount(server)));
  const controls = [];
  if (!server.running) {
    const retry = node('button', 'btn btn--xs', t('common.retry'));
    retry.type = 'button';
    retry.onclick = () => retryMachine(server, retry);
    controls.push(retry);
  }
  const remove = node('button', 'btn btn--xs btn--ghost', t('settings.local.remove'));
  remove.type = 'button';
  remove.onclick = () => removeMachine(server);
  controls.push(remove, localToggle(server.addr, !server.off, !server.running, server.id));
  const date = server.added ? new Intl.DateTimeFormat(currentLanguage(), { dateStyle: 'medium' }).format(server.added * 1000) : '';
  const rest = server.running ? [localHint(t('settings.local.responded', { ms: server.ms, date }))] : [localWarn(localError(server.error), true)];
  if (server.running && server.cve) rest.push(localWarn(t('settings.local.warn-cve', { version: server.version })));
  return localRow(name, [server.running ? localDot(server.cve ? 'dot--warn' : 'dot--ok', t(server.cve ? 'settings.local.warned' : 'settings.local.verified')) : localDot('dot--bad', t('settings.local.offline'))], sub, controls, ...rest);
}

function modelRow(server, model) {
  const sub = [node('span', '', `${SERVER_NAMES[server.kind]} ${localHost(server)}`)];
  const detail = localDetail(model);
  if (detail) sub.push(node('span', 'path', detail));
  const input = localSwitch(!model.off, server.off, (box) => localUse(model.ref, box));
  input.setAttribute('aria-label', t('settings.local.use-named', { name: model.name }));
  input.dataset.tip = t('settings.local.use');
  return localRow(model.name, [], sub, [input]);
}

// One state per group: normal, loading, empty or error, shown as the preview does with data-st.
function localSt(rows, state) {
  for (const part of rows.querySelectorAll(':scope > [data-st]')) part.hidden = !part.dataset.st.split(' ').includes(state);
}

function drawLocal() {
  const failed = Boolean(localState.error);
  const loading = localState.loading && !localState.loaded;
  const running = localServers().filter((server) => server.running);
  const models = running.flatMap((server) => server.models.map((model) => [server, model]));
  const pcState = loading ? 'loading' : failed ? 'error' : localState.pc.some((server) => server.running) ? 'normal' : 'empty';
  $('pv-pc').replaceChildren(...localState.pc.map(pcRow));
  localSt(localGroup('pv-pc'), pcState);
  $('pv-pc-error').textContent = t('settings.local.error', { error: localState.error });
  $('pv-nrows').replaceChildren(...localState.machines.map(machineRow));
  localSt(localGroup('pv-nrows'), loading ? 'loading' : failed || !localState.machines.length ? 'empty' : 'normal');
  $('pv-models').replaceChildren(...models.map(([server, model]) => modelRow(server, model)));
  localSt(localGroup('pv-models'), loading ? 'loading' : models.length ? 'normal' : 'empty');
  $('pv-rescan').disabled = localState.loading;
  for (const button of document.querySelectorAll('[data-pv-rescan]')) button.disabled = localState.loading;
  const count = settingsTab('accounts', 'local')?.querySelector('.n');
  if (count) {
    count.textContent = models.length;
    count.hidden = !localState.loaded;
  }
  drawAiLocal();
  drawDownload();
  applySettingsFilter();
}

async function loadLocalModels() {
  if (!settingsDialog.open) return;
  const run = ++localRun;
  localState.loading = true;
  $('pv-scanning').textContent = t('settings.local.scanning', { ollama: LOCAL_PORTS.ollama, lmstudio: LOCAL_PORTS.lmstudio, llamacpp: LOCAL_PORTS.llamacpp });
  if (!recState.loaded) loadRecommended();
  drawLocal();
  let reply = null;
  let error = '';
  try {
    reply = await deck.localScan();
    if (reply?.error) error = reply.detail || localError(reply.error);
  } catch (failure) {
    error = String(failure);
  }
  if (run !== localRun) return;
  localState.loading = false;
  localState.error = error;
  if (!error) Object.assign(localState, { pc: reply.pc, machines: reply.machines, exposed: reply.exposed, loaded: true });
  drawLocal();
  refreshAiChoices();
}

async function retryMachine(server, button) {
  button.disabled = true;
  button.setAttribute('aria-busy', 'true');
  try {
    const reply = await deck.localModels(server.kind, server.addr);
    if (reply.server) localState.machines = localState.machines.map((machine) => (machine.id === server.id ? { ...reply.server, added: machine.added } : machine));
  } catch (error) {
    deck.debugLog('ui', `local models retry failed: ${error}`);
  }
  drawLocal();
  refreshAiChoices();
}

async function removeMachine(server) {
  try {
    await deck.localMachineRemove(server.kind, server.addr);
  } catch (error) {
    return showStatus('pv-status', t('settings.ai.error', { error }), true);
  }
  localState.machines = localState.machines.filter((machine) => machine.id !== server.id);
  drawLocal();
  refreshAiChoices();
  showUndo(t('settings.local.removed', { addr: server.addr }), async () => {
    try {
      await deck.localMachineRestore(server.kind, server.addr, server.added ?? 0);
    } catch (error) {
      showStatus('pv-status', t('settings.ai.error', { error }), true);
    }
    loadLocalModels();
  });
}

// The add form: verify finds out what answers and lists its models; Add saves it.
const localForm = { addr: $('pv-naddr'), type: $('pv-ntype'), verify: $('pv-nverify'), add: $('pv-nadd'), res: $('pv-nres'), hint: $('pv-nhint'), panel: $('pv-npanel'), open: $('pv-nopen') };
function localFormReset() {
  localForm.res.replaceChildren();
  localForm.add.disabled = true;
  localFound = null;
  localForm.hint.hidden = false;
}
function localFormClose() {
  localForm.panel.hidden = true;
  localForm.open.setAttribute('aria-expanded', 'false');
  localForm.open.focus();
}
function localFormError(code, detail) {
  localForm.res.replaceChildren(localWarn(code === 'failed' && detail ? detail : localError(code), true));
}
localForm.open.onclick = () => {
  const opening = localForm.panel.hidden;
  localForm.panel.hidden = !opening;
  localForm.open.setAttribute('aria-expanded', opening);
  if (opening) {
    localFormReset();
    localForm.addr.focus();
  } else {
    localForm.open.focus();
  }
};
$('pv-ncancel').onclick = localFormClose;
localForm.addr.oninput = () => {
  localForm.verify.disabled = !localForm.addr.value.trim();
  localFormReset();
};
localForm.addr.onkeydown = (event) => {
  if (event.key === 'Enter' && !localForm.verify.disabled) localForm.verify.click();
};
localForm.type.onchange = localFormReset;
localForm.verify.onclick = async () => {
  const host = localForm.addr.value.trim();
  localFormReset();
  localForm.verify.disabled = true;
  localForm.verify.setAttribute('aria-busy', 'true');
  localForm.hint.hidden = true;
  localForm.res.replaceChildren(node('p', 'status', t('settings.local.connecting', { addr: host })));
  let reply;
  try {
    reply = await deck.localMachineVerify(host, localForm.type.value);
  } catch (error) {
    reply = { error: 'failed', detail: String(error) };
  }
  localForm.verify.removeAttribute('aria-busy');
  localForm.verify.disabled = false;
  if (reply.error) return localFormError(reply.error, reply.detail);
  const { server } = reply;
  localFound = { host, kind: server.kind };
  const shown = server.models.slice(0, 8);
  const list = node('ul', 'found');
  for (const model of shown) {
    const item = node('li');
    item.append(node('span', '', model.name), node('span', 'path', localDetail(model)));
    list.append(item);
  }
  localForm.res.replaceChildren(node('p', 'dot dot--ok', t('settings.local.found', { server: SERVER_NAMES[server.kind], addr: server.addr, models: localCount(server) })), list);
  localForm.add.disabled = false;
};
localForm.add.onclick = async () => {
  localForm.add.disabled = true;
  localForm.add.setAttribute('aria-busy', 'true');
  let reply;
  try {
    reply = await deck.localMachineAdd(localFound.host, localFound.kind);
  } catch (error) {
    reply = { error: 'failed', detail: String(error) };
  }
  localForm.add.removeAttribute('aria-busy');
  if (reply.error) {
    localForm.add.disabled = false;
    return localFormError(reply.error, reply.detail);
  }
  localState.machines.push(reply.server);
  localForm.addr.value = '';
  localForm.verify.disabled = true;
  localFormClose();
  drawLocal();
  refreshAiChoices();
};
document.addEventListener('click', (event) => {
  if (event.target.closest('[data-pv-rescan], #pv-rescan')) loadLocalModels();
});

// Download models: search Hugging Face for GGUF repositories and download one through Ollama on this PC (local_models.rs). Ollama
// pulls hf.co/<repo>:<quantization> itself; Deck writes no model files, so without Ollama running here the buttons stay off.
const hfBox = { query: $('pv-hfq'), go: $('pv-hfgo'), result: $('pv-hfres') };
const recState = { loaded: false, loading: false, error: '', hardware: null, items: [] };
// "repo:quant" -> { state: 'busy' | 'done' | 'error', percent, message }
const pulls = new Map();
const pullBoxes = new Set();
let hfRun = 0;
const ollamaOn = () => localState.pc.some((server) => server.kind === 'ollama' && server.running);
const sizeLabel = (bytes) => `${new Intl.NumberFormat(currentLanguage(), { maximumFractionDigits: 1 }).format(bytes / 1e9)} GB`;
const pullKey = (repo, quant) => `${repo}:${quant}`;

function hfError(reply) {
  if (reply.error === 'timeout') return t('settings.local.hf.err.timeout');
  if (reply.error === 'refused' || reply.error === 'dns') return t('settings.local.hf.err.offline');
  if (reply.error === 'invalid') return t('settings.local.hf.err.invalid');
  return reply.detail || t('settings.local.hf.err.failed');
}

function pullError(reply) {
  if (reply.error === 'refused' || reply.error === 'timeout') return t('settings.local.dl.err.ollama');
  if (reply.error === 'invalid') return t('settings.local.hf.err.invalid');
  return reply.detail || t('settings.local.dl.err.failed');
}

// The download control of one row: the button; then progress with Cancel; then "Downloaded". An error shows under the row (`note`)
// with the button as Retry. `source` gives the chosen quantization, and for a search result whether its file list failed (and how to
// load it again) and the select that goes before the button.
function pullBox(group, className, repo, source) {
  const el = node('span', className);
  const note = node('p', 'row__warn row__warn--bad');
  const mark = icon('warn');
  mark.classList.add('icon--sm');
  const message = node('span');
  note.append(mark, message);
  const box = {
    group, el, note,
    render() {
      const quant = source.quant();
      const pull = quant ? pulls.get(pullKey(repo, quant)) : null;
      const lead = source.lead ? [source.lead] : [];
      note.hidden = pull?.state !== 'error';
      message.textContent = pull?.message ?? '';
      if (pull?.state === 'busy') {
        const cancel = node('button', 'btn btn--xs btn--ghost', t('common.cancel'));
        cancel.type = 'button';
        cancel.onclick = () => {
          cancel.disabled = true;
          deck.localPullCancel(repo, quant);
        };
        const progress = pull.percent === null ? t('settings.local.dl.starting') : t('settings.local.dl.progress', { percent: pull.percent });
        return el.replaceChildren(...lead, node('span', 'status', progress), cancel);
      }
      if (pull?.state === 'done') return el.replaceChildren(...lead, node('span', 'dot dot--ok', t('settings.local.dl.done')));
      const failed = source.failed?.();
      const button = node('button', 'btn btn--xs', failed || pull?.state === 'error' ? t('common.retry') : t('settings.local.dl.go'));
      button.type = 'button';
      button.disabled = failed ? false : !quant || !ollamaOn();
      button.onclick = () => (failed ? source.retry() : startPull(repo, quant));
      el.replaceChildren(...lead, button);
    },
  };
  pullBoxes.add(box);
  box.render();
  return box;
}

function renderPulls() {
  for (const box of pullBoxes) box.render();
}

function dropPullBoxes(group) {
  for (const box of pullBoxes) if (box.group === group) pullBoxes.delete(box);
}

async function startPull(repo, quant) {
  const key = pullKey(repo, quant);
  if (pulls.get(key)?.state === 'busy') return;
  pulls.set(key, { state: 'busy', percent: null });
  renderPulls();
  let reply;
  try {
    reply = await deck.localPull(repo, quant);
  } catch (error) {
    reply = { error: 'failed', detail: String(error) };
  }
  if (reply.ok) {
    pulls.set(key, { state: 'done' });
    loadLocalModels();
  } else if (reply.error === 'stopped') {
    pulls.delete(key);
  } else {
    pulls.set(key, { state: 'error', message: pullError(reply) });
  }
  renderPulls();
}

// Ollama reports each layer on its own; the model file is the big one, so only layers of 10 MB or more count.
deck.onLocalPull((key, status, completed, total) => {
  const pull = pulls.get(key);
  if (pull?.state !== 'busy' || total < 1e7) return;
  pull.percent = Math.max(pull.percent ?? 0, Math.min(100, Math.floor((completed * 100) / total)));
  renderPulls();
});

function skeletonRows(widths) {
  return widths.map((width) => {
    const row = node('div', 'skrow');
    const bar = node('span', 'sk');
    bar.style.width = width;
    row.append(bar);
    return row;
  });
}

function quantOption(file) {
  const option = new Option('', file.quant);
  option.append(node('span', '', file.quant), node('span', 'opt__meta', sizeLabel(file.size)));
  return option;
}

// A result's quantization select, filled from the repository's file list; Q4_K_M is the default, the usual size and quality balance.
async function fillQuants(row, run) {
  const { select } = row;
  const shown = node('button');
  shown.type = 'button';
  shown.append(node('selectedcontent'));
  row.state = 'loading';
  select.disabled = true;
  select.replaceChildren(shown, new Option(t('settings.local.dl.files-loading'), ''));
  renderPulls();
  let reply;
  try {
    reply = await deck.localHfFiles(row.repo);
  } catch (error) {
    reply = { error: 'failed', detail: String(error) };
  }
  if (run !== hfRun) return;
  if (reply.error || !reply.files.length) {
    row.state = reply.error ? 'failed' : 'none';
    select.replaceChildren(shown, new Option(t(reply.error ? 'settings.local.dl.files-failed' : 'settings.local.dl.files-none'), ''));
    return renderPulls();
  }
  row.state = 'ready';
  select.replaceChildren(shown, ...reply.files.map(quantOption));
  select.value = ['Q4_K_M', 'Q4_K_S', 'Q4_K_XL', 'UD-Q4_K_XL'].find((quant) => reply.files.some((file) => file.quant === quant)) ?? reply.files[0].quant;
  select.disabled = false;
  renderPulls();
}

function hfRow(repo, run) {
  const item = node('li');
  const name = node('span', 'path', repo.id);
  const compact = new Intl.NumberFormat(currentLanguage(), { notation: 'compact' }).format(repo.downloads);
  name.dataset.tip = t('settings.local.hf.downloads', { count: compact });
  const row = { repo: repo.id, state: 'loading', select: node('select') };
  row.select.setAttribute('aria-label', t('settings.local.dl.quant', { repo: repo.id }));
  row.select.onchange = renderPulls;
  const box = pullBox('hf', 'found__end', repo.id, {
    lead: row.select,
    quant: () => (row.state === 'ready' ? row.select.value : ''),
    failed: () => row.state === 'failed',
    retry: () => fillQuants(row, hfRun),
  });
  item.append(name, box.el, box.note);
  row.start = () => fillQuants(row, run);
  return [item, row];
}

function clearHf() {
  hfRun++;
  dropPullBoxes('hf');
  hfBox.result.replaceChildren();
  hfBox.go.removeAttribute('aria-busy');
  hfBox.go.disabled = !hfBox.query.value.trim();
}

async function searchHf() {
  const query = hfBox.query.value.trim();
  if (!query) return;
  const run = ++hfRun;
  dropPullBoxes('hf');
  hfBox.go.disabled = true;
  hfBox.go.setAttribute('aria-busy', 'true');
  hfBox.result.replaceChildren(...skeletonRows(['14rem', '12rem']));
  let reply;
  try {
    reply = await deck.localHfSearch(query);
  } catch (error) {
    reply = { error: 'failed', detail: String(error) };
  }
  if (run !== hfRun) return;
  hfBox.go.removeAttribute('aria-busy');
  hfBox.go.disabled = !hfBox.query.value.trim();
  if (reply.error) {
    const retry = node('button', 'btn btn--xs', t('common.retry'));
    retry.type = 'button';
    retry.onclick = searchHf;
    return hfBox.result.replaceChildren(localWarn(t('settings.local.hf.error', { error: hfError(reply) }), true), retry);
  }
  if (!reply.repos.length) return hfBox.result.replaceChildren(localHint(t('settings.local.hf.empty', { query })));
  const rows = reply.repos.map((repo) => hfRow(repo, run));
  const list = node('ul', 'found found--hf');
  list.append(...rows.map(([item]) => item));
  hfBox.result.replaceChildren(list);
  // Three file lists at a time: one request per repository.
  const queue = rows.map(([, row]) => row);
  Promise.all([0, 1, 2].map(async () => {
    while (queue.length && run === hfRun) await queue.shift().start();
  }));
}
hfBox.query.oninput = () => {
  if (hfBox.query.value) hfBox.go.disabled = !hfBox.query.value.trim();
  else clearHf();
};
hfBox.query.onkeydown = (event) => {
  if (event.key === 'Enter' && !hfBox.go.disabled) hfBox.go.click();
};
hfBox.go.onclick = searchHf;
hfBox.query.parentElement.querySelector('.search__clear').onclick = () => {
  hfBox.query.value = '';
  clearHf();
  hfBox.query.focus();
};

// Recommended for this PC: the hardware Deck reads for the performance suggestion, and the short fixed list of small models that fit it.
function recRow(item) {
  const fit = node('span', `chip chip--${item.fit === 'gpu' ? 'ok' : 'warn'}`, t(`settings.local.rec.fit.${item.fit}`));
  const sub = [node('span', '', t(`settings.local.rec.for.${item.note}`)), node('span', 'path', `~${sizeLabel(item.size)} · ${item.quant}`)];
  const box = pullBox('rec', '', item.repo, { quant: () => item.quant });
  return localRow(item.name, [fit], sub, [box.el], box.note);
}

function drawSpec() {
  const spec = $('pv-spec');
  const hardware = recState.hardware;
  spec.hidden = !hardware;
  if (!hardware) return;
  const gibibytes = (bytes) => Math.round(bytes / 2 ** 30);
  const parts = [hardware.gpu ? hardware.gpu : t('settings.local.hw.no-gpu')];
  if (hardware.vram) parts.push(t('settings.local.hw.vram', { gb: gibibytes(hardware.vram) }));
  if (hardware.ram) parts.push(t('settings.local.hw.ram', { gb: gibibytes(hardware.ram) }));
  spec.replaceChildren(localDot('dot--ok', t('settings.local.hw.detected')), `  ${parts.join(' · ')}`);
}

function drawDownload() {
  const state = recState.error ? 'error' : !recState.loaded ? 'loading' : recState.items.length ? 'normal' : 'empty';
  dropPullBoxes('rec');
  $('pv-rec').replaceChildren(...recState.items.map(recRow));
  localSt(localGroup('pv-rec'), state);
  $('pv-rec-error').textContent = recState.error;
  drawSpec();
  $('pv-need-ollama').hidden = ollamaOn() || (localState.loading && !localState.loaded);
  renderPulls();
}

async function loadRecommended() {
  if (recState.loading) return;
  recState.loading = true;
  recState.error = '';
  drawDownload();
  let reply;
  try {
    reply = await deck.localRecommended();
  } catch (error) {
    reply = { error: 'failed', detail: String(error) };
  }
  recState.loading = false;
  if (reply.error) {
    if (reply.detail) deck.debugLog('ui', `recommended models failed: ${reply.detail}`);
    recState.error = t('settings.local.rec.error');
  } else {
    Object.assign(recState, { loaded: true, hardware: reply.hardware, items: reply.items });
  }
  drawDownload();
}
$('pv-rec-retry').onclick = loadRecommended;

// The Deck AI features' selects offer each model of the servers that are on, after the Claude ones. A stored choice that no scan
// has listed yet shows by its name until one does.
function drawAiLocal() {
  const offered = localServers().filter((server) => server.running && !server.off)
    .flatMap((server) => server.models.filter((model) => !model.off).map((model) => [server, model]));
  for (const feature of Object.keys(AI_CHOICES)) {
    const select = $(`settings-ai-${feature}`);
    for (const option of select.querySelectorAll('option[data-local]')) option.remove();
    const stored = aiChoices[feature];
    const options = offered.map(([server, model]) => aiLocalOption(model.ref, model.name, t('settings.ai.local-model.hint', { server: SERVER_NAMES[server.kind], host: localHost(server) })));
    if (stored.includes('@') && !offered.some(([, model]) => model.ref === stored)) {
      const name = stored.slice(stored.indexOf('/') + 1);
      options.push(aiLocalOption(stored, name, SERVER_NAMES[stored.slice(0, stored.indexOf('@'))] ?? ''));
    }
    select.append(...options);
    select.value = stored;
  }
}
function aiLocalOption(value, name, hint) {
  const option = new Option('', value);
  option.dataset.local = '';
  const label = node('span', 'opt', name);
  label.append(node('small', '', hint));
  option.append(label, node('span', 'opt__meta', t('settings.ai.meta.local')));
  return option;
}
// The backend drops a choice whose model a scan no longer lists, so the selects follow what it answers.
async function refreshAiChoices() {
  try {
    const before = aiChoices.summaries;
    Object.assign(aiChoices, (await deck.aiModels()).models);
    if ((before === 'local') !== (aiChoices.summaries === 'local')) {
      syncSummarySettings();
      summaries.reset();
    }
  } catch (error) {
    deck.debugLog('ui', `ai models not refreshed: ${error}`);
  }
  drawAiLocal();
}

// Summaries had their own AI switch: a person who turned it on keeps Haiku.
async function loadAiModels() {
  try {
    const stored = await deck.aiModels();
    Object.assign(aiChoices, stored.models);
    aiFallback = stored.fallback;
    const old = localStorage.getItem('summaries.ai');
    if (old !== null) {
      localStorage.removeItem('summaries.ai');
      if (old === 'true' && aiChoices.summaries === 'local') {
        await deck.aiModelSet('summaries', 'haiku');
        aiChoices.summaries = 'haiku';
      }
    }
  } catch (error) {
    deck.debugLog('ui', `ai models not loaded: ${error}`);
  }
  drawAiModels();
  syncSummarySettings();
  if (aiChoices.summaries !== 'local') {
    summaries.reset();
    prefetchSummaries();
  }
}
loadAiModels();
for (const [item] of SUMMARY_ITEMS) {
  for (const radio of document.getElementsByName(`summary-${item}`)) {
    radio.onchange = () => {
      localStorage.setItem(`summary.${item}`, radio.value);
      summaries.reset();
      prefetchSummaries();
    };
  }
}
syncSummarySettings();
const summaryPreview = document.querySelector('.sumx');
// Each sample text swaps between its summary (set by i18n) and the original it stands for.
function drawSummaryPreview() {
  for (const row of summaryPreview.querySelectorAll('.sumx__row')) {
    const original = summaryPreview.dataset.mode === 'orig' || row.classList.contains('is-orig');
    for (const text of row.querySelectorAll('[data-o]')) {
      text.dataset.s ??= text.textContent;
      text.textContent = original ? text.dataset.o : text.dataset.s;
    }
  }
}
summaryPreview.addEventListener('change', (event) => {
  summaryPreview.dataset.mode = event.target.value;
  drawSummaryPreview();
});
$('summary-example-original').onclick = (event) => {
  const open = summaryPreview.querySelector('.sumx__row--fail').classList.toggle('is-orig');
  event.target.setAttribute('aria-pressed', open);
  event.target.textContent = t(open ? 'summary.show-summary' : 'summary.show-original');
  event.target.dataset.tip = t(open ? 'summary.show-summary.tip' : 'summary.show-original.tip');
  drawSummaryPreview();
};

function cardBlock(label, text) {
  const block = node('div');
  block.append(node('div', 'card__label', label), node('pre', '', text));
  return block;
}

function copyFromCard(text) {
  return (button) => navigator.clipboard.writeText(text).then(
    () => {
      button.textContent = t('info.card.copied');
      button.disabled = true;
      delete button.parentElement.markup; // The next redraw brings the button back.
    },
    (error) => {
      deck.debugLog('ui', `copy failed: ${error}`);
      showUndo(t('earlier.copy-failed'), null, true);
    },
  );
}

function cardButton(act, label, run, tone) {
  const button = node('button', tone ? `btn btn--${tone}` : 'btn', label);
  button.type = 'button';
  button.dataset.act = act;
  button.onclick = () => run(button);
  return button;
}

// A refresh redraws the open card: unchanged parts stay as they are and every box keeps its scroll position.
function drawCard() {
  const data = cardRow.card();
  if (card.dataset.row !== cardRow.dataset.card) card.replaceChildren();
  card.dataset.row = cardRow.dataset.card;
  const top = card.scrollTop;
  const label = (box) => box.previousSibling.textContent;
  const scrolled = new Map([...card.querySelectorAll('pre')].map((box) => [label(box), box.scrollTop]));
  const head = node('div', 'card__head');
  const heading = node('strong', 'card__title', data.title);
  // A muted line on what the item is about, under its title; it fits one line like the title does, or as needed takes one or two.
  let about = null;
  if (data.item && data.about && summaries.enabled() && summaries.ai() && summaries.mode('descriptions') !== 'off') {
    about = node('span', 'card__about');
    summaryTitle(about, 'descriptions', data.about, 'about');
  }
  if (data.item) {
    // The row's slot: the heading shows the row's summary, from one request, so both say the same; a narrower box asks both for fewer.
    summaryTitle(heading, data.item, data.title);
    // The header is cut to one line; list rows get no tip, since this card is their full view.
    heading.dataset.tip = [data.title, about && !about.classList.contains('is-quiet') && about.textContent].filter(Boolean).join('\n');
  }
  head.append(statusMark(data.state, data.status), heading);
  if (cardPinned) {
    const close = node('button', 'card__close');
    close.type = 'button';
    close.dataset.act = 'close';
    close.setAttribute('aria-label', t('common.close'));
    const mark = icon('x');
    mark.classList.add('icon--sm');
    close.append(mark);
    close.onclick = () => closeCard(true);
    head.append(close);
  }
  if (about) head.append(about);
  const sub = node('span', 'card__sub');
  sub.append(typeChip(...data.type), node('span', data.bad ? 'is-bad' : '', data.sub));
  head.append(sub);
  const body = node('div', 'card__body');
  if (data.why) {
    const why = node('div', 'card__why');
    const text = node('span');
    text.append(data.why);
    fitTimer ||= setTimeout(fitTitles, 60);
    why.append(statusMark('failed', t('info.failed.label')), text);
    body.append(why);
  }
  if (data.cmd) body.append(cardBlock(t('task.command'), data.cmd));
  if (data.rows.length) {
    const list = node('dl');
    for (const [name, value] of data.rows) list.append(node('dt', '', name), node('dd', '', value));
    body.append(list);
  }
  if (data.out) body.append(data.outItem ? summaryBlock(data) : cardBlock(data.outLabel, data.out));
  const parts = [head];
  if (body.childElementCount) {
    const shown = card.querySelector(':scope > .card__body');
    if (shown) patchChildren(shown, [...body.childNodes]);
    parts.push(shown ?? body);
  }
  if (!cardPinned) {
    const foot = node('div', 'card__foot');
    const pin = icon('pin');
    pin.classList.add('icon--sm');
    foot.append(pin, data.hint ?? t('info.card.click'));
    parts.push(foot);
  } else if (data.actions.length) {
    const bar = node('div', 'card__acts');
    // A kept button runs the action of the row's current data.
    bar.append(...data.actions.map(([act, text, , tone]) => cardButton(act, text,
      (button) => cardRow.card().actions.find(([name]) => name === act)?.[2](button), tone)));
    parts.push(bar);
  }
  patchChildren(card, parts);
  for (const box of card.querySelectorAll('pre')) box.scrollTop = scrolled.get(label(box)) ?? 0;
  card.scrollTop = top;
}

// To the left of its row, or to the right when the window has no room there.
function placeCard() {
  const row = cardRow.getBoundingClientRect();
  const z = deckScale();
  const pad = parseFloat(token('--space-xs')) * z;
  const left = row.left - card.offsetWidth * z - pad;
  placePopup(card, { x: left >= pad ? left : row.right + pad, y: row.top - pad, pad });
}

function releaseRow() {
  if (!cardRow) return;
  cardRow.classList.remove('is-tip', 'is-pinned');
  rowControl(cardRow)?.setAttribute('aria-expanded', 'false');
}

function openCard(row, pinned) {
  clearTimeout(cardTimer);
  releaseRow();
  cardRow = row;
  cardPinned = pinned;
  drawCard();
  card.classList.toggle('is-pinned', pinned);
  card.setAttribute('role', pinned ? 'dialog' : 'tooltip');
  card.setAttribute('aria-label', card.querySelector('.card__title').textContent);
  // A row in a modal dialog keeps its card inside it: anything outside a modal is inert.
  const host = row.closest('dialog') ?? document.body;
  if (card.parentElement !== host) host.append(card);
  if (!card.matches(':popover-open')) card.showPopover();
  row.classList.add(pinned ? 'is-pinned' : 'is-tip');
  rowControl(row)?.setAttribute('aria-expanded', String(pinned));
  placeCard();
  card.classList.add('is-on');
}

function closeCard(refocus = false) {
  clearTimeout(cardTimer);
  const row = cardRow;
  releaseRow();
  cardRow = null;
  cardPinned = false;
  card.dataset.row = ''; // The next card starts from the top.
  card.classList.remove('is-on', 'is-pinned');
  if (card.matches(':popover-open')) card.hidePopover();
  if (refocus && row) rowControl(row)?.focus();
}

// Swaps in only the nodes that differ from what the parent shows, so the rest keep their scroll, focus and animations.
// markup is a node as it was built, before hover or focus marked it.
function patchChildren(parent, next) {
  const markup = (child) => (child.markup ??= child.outerHTML ?? `#${child.textContent}`);
  const cardRows = (child) => (child.matches?.('[data-card]') ? [child] : [...(child.querySelectorAll?.('[data-card]') ?? [])]);
  const old = [...parent.childNodes];
  const before = new Set(old);
  const kept = next.map((child) => {
    const built = markup(child); // Cached now, even when nothing shows yet.
    const at = old.findIndex((entry) => markup(entry) === built);
    if (at < 0) return child;
    const [entry] = old.splice(at, 1);
    // A kept row opens its card with the new data.
    const fresh = cardRows(child);
    cardRows(entry).forEach((row, index) => { row.card = fresh[index].card; });
    return entry;
  });
  // A row redrawn with new data keeps its place: only its changed text swaps, as deck.html does for a running delegate.
  const keyOf = (child) => cardRows(child)[0]?.dataset.card;
  const gone = new Map(old.map((child) => [keyOf(child), child]).filter(([key]) => key));
  for (const child of kept) {
    const was = !before.has(child) && gone.get(keyOf(child));
    if (!was) continue;
    child.classList.add('is-kept');
    for (const part of child.querySelectorAll('.act__out, .act__files')) {
      if (part.textContent !== was.querySelector(`.${part.classList[0]}`)?.textContent) part.classList.add('is-swap');
    }
  }
  for (const child of old) child.remove();
  kept.forEach((child, index) => {
    if (parent.childNodes[index] !== child) parent.insertBefore(child, parent.childNodes[index] ?? null);
  });
}

// The lists are refreshed every few seconds: focus and the open card follow their row.
function replaceRows(list, items) {
  const focused = list.contains(document.activeElement) ? document.activeElement.closest('[data-card]')?.dataset.card : null;
  const act = card.contains(document.activeElement) ? document.activeElement.dataset.act : null;
  patchChildren(list, items);
  const find = (root, key) => [...root.querySelectorAll('[data-card]')].find((row) => row.dataset.card === key);
  if (focused && !list.contains(document.activeElement)) {
    const row = find(list, focused);
    if (row) rowControl(row)?.focus();
  }
  if (!cardRow) return;
  if (cardRow.isConnected) {
    if (!list.contains(cardRow)) return;
    drawCard();
    placeCard();
    if (act && !card.contains(document.activeElement)) card.querySelector(`[data-act="${act}"]`)?.focus();
    return;
  }
  const row = find(document, cardRow.dataset.card);
  // A row may reappear in a list redrawn next, so only a row still gone after the whole redraw closes its card.
  if (!row) return queueMicrotask(() => cardRow && !cardRow.isConnected && closeCard());
  openCard(row, cardPinned);
  if (act) card.querySelector(`[data-act="${act}"]`)?.focus();
}

document.addEventListener('pointerover', (event) => {
  if (cardPinned || card.contains(event.target)) return;
  const row = event.target.closest('[data-card]');
  const end = event.target.closest('.end');
  if (row && row === cardRow && !end) return;
  closeCard();
  if (row && !end) cardTimer = setTimeout(() => row.isConnected && openCard(row, false), CARD_DELAY);
});
document.documentElement.addEventListener('pointerleave', () => cardPinned || closeCard());
document.addEventListener('focusin', (event) => {
  if (cardPinned || card.contains(event.target)) return;
  const row = event.target.closest('[data-card]');
  if (row && event.target.matches(':focus-visible:not(.end)')) openCard(row, false);
  else if (cardRow) closeCard();
});
document.addEventListener('click', (event) => {
  if (card.contains(event.target)) return;
  const row = event.target.closest('[data-card]');
  if (row && !event.target.closest('.end')) {
    if (cardPinned && cardRow === row) closeCard();
    else openCard(row, true);
  } else if (cardPinned) closeCard();
});
document.addEventListener('keydown', (event) => {
  if (event.key !== 'Escape' || !cardRow) return;
  if (document.querySelector('dialog:modal') && !cardRow.closest('dialog')) return;
  if (cardPinned) event.preventDefault();
  closeCard(cardPinned);
});
document.addEventListener('scroll', (event) => {
  if (!cardRow || !event.target.contains?.(cardRow)) return;
  if (cardPinned) placeCard();
  else closeCard();
}, true);

function taskCauseChip(cause) {
  return TASK_CAUSES.includes(cause) ? node('span', 'tag tag--cause', failureLabels.causes[cause]) : null;
}

// Every failed try, from frugal 0.28.6 on; a job with no end logged was marked failed after 35 minutes.
function whyFailed(task) {
  const tries = triesOf(task);
  const stopped = task.status === 'cancelled' || task.status === 'interrupted';
  if (!isFailed(task) && !tries.length && !(stopped && task.result)) return '';
  if (!tries.length && !task.result) return t('task.no-end');
  const details = node('span', '', stopped ? t('task.why-stopped') : !isFailed(task) ? t('task.why-retried') : checkFailed(task) ? t('task.why-check-failed') : t('task.why-failed'));
  const full = `why:${task.key}`;
  details.dataset.wrap = full;
  let summarized = false;
  const reasonText = (cause, text) => {
    const short = summaries.view(cause === 'account' ? 'errors' : 'failures', text, wrapped.has(full));
    summarized ||= short !== text;
    return shownInFull.has(full) ? text : short;
  };
  // A job can end with only its result logged, which is then the reason.
  if (!tries.length) details.append('\n', reasonText(task.cause, task.result));
  for (const f of tries) {
    details.append('\n- ');
    const cause = taskCauseChip(f.cause);
    if (cause) details.append(cause, ' ');
    const account = accountLabel(f.account);
    details.append(t('task.failure-detail', {
      account: f.model ? t('task.account-model', { account, model: f.model }) : account,
      duration: taskSpan(f.seconds), code: f.exit, reason: reasonText(f.cause, f.reason),
    }));
  }
  if (summarized) details.append('\n', originalLink(full));
  return details;
}

function infoTime(at) {
  return Number.isFinite(at) ? new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : '';
}

// An activity row: status mark, title, an optional meta line under it and an optional value at its end.
function actRow(key, state, status, title, { meta, end, bad } = {}) {
  const row = node('button', meta ? 'act' : 'act act--cmd');
  row.type = 'button';
  row.dataset.card = key;
  row.setAttribute('aria-expanded', 'false');
  const main = node('span', 'act__main');
  main.append(node('span', 'act__t', title));
  if (meta) {
    const line = node('span', 'act__m');
    line.append(...meta);
    main.append(line);
  }
  row.append(statusMark(state, status), main);
  if (end) row.append(node('span', bad ? 'act__end r' : 'act__end', end));
  return row;
}

function taskRow(task, twoLine = false) {
  const local = isLocal(task);
  const state = taskState(task);
  const status = stateLabel(state, task);
  const account = taskAccount(task);
  const title = activityTitle(task);
  const seconds = task.running && task.updatedAt ? Math.round((Date.now() - task.updatedAt) / 1000) : task.seconds;
  const cost = task.cost != null && t('common.cost-usd', { amount: task.cost.toFixed(2) });
  // A run job is a command frugal ran on this computer, with no model or account: its own chip, not Delegate plus Local.
  const type = /:agent-[^:]+\.jsonl$/.test(task.key) ? 'subagent' : task.kind === 'run' ? 'run' : 'delegate';
  const typeLabel = t(`info.task.type.${type}`);
  const delegate = type === 'delegate';
  const cut = task.cut === true;
  const old = cut && task.old === true;
  const count = delegate && Number.isFinite(task.changed) ? String(task.changed) : '';
  const files = count && t('info.tasks.changed', { count });
  const output = delegate && typeof task.lastOutput === 'string' ? task.lastOutput.trim() : '';
  const wrong = state === 'failed' || state === 'timeout' || state === 'changed';
  const time = taskSpan(seconds) || infoTime(task.updatedAt);
  const rest = [type !== 'run' && account, cost, time].filter(Boolean).join(' · ');
  const row = actRow(task.key, state, status, title, {
    end: !twoLine && [cut && status, local ? t('info.local.label') : account, taskSpan(seconds)].filter(Boolean).join(' · '),
  });
  if (cut) row.classList.add('act--cut');
  if (twoLine) {
    row.classList.add('act--2');
    const main = row.querySelector('.act__main');
    main.classList.add('act__body');
    const sub = node('span', 'act__sub');
    if (cut) sub.append(node('span', 'chip', status));
    if (old) sub.append(node('span', 'chip', t('info.tasks.old')));
    if (output) sub.append(node('span', 'act__out', output));
    else {
      if (!cut) sub.append(typeChip(type, typeLabel));
      sub.append(node('span', wrong ? 'act__m r' : 'act__m', [wrong && status, rest].filter(Boolean).join(' · ')));
    }
    main.append(sub);
  }
  if (files) {
    const changed = node('span', 'act__files');
    changed.setAttribute('aria-label', files);
    changed.dataset.tip = files;
    const mark = icon('file');
    mark.classList.add('icon--sm');
    changed.append(mark, count);
    row.append(changed);
  }
  const item = taskItem(task, type === 'delegate');
  row.summary = [item, title];
  summaryTitle(row.querySelector('.act__t'), item, title);
  row.card = () => {
    const tokens = task.tokens && tp('task.tokens', task.tokens, { count: compact.format(task.tokens) });
    const chat = task.chat && currentIndex?.sessions?.find((s) => s.id === task.chat)?.title;
    return {
      state, status, title, item, type: [type, typeLabel],
      outItem: task.cause === 'account' && isFailed(task) ? 'errors' : 'results',
      outKey: `out:${task.key}`,
      sub: [cut ? status : taskStatus(task), old && t('info.tasks.old'), taskSpan(seconds)].filter(Boolean).join(' · '),
      bad: !cut && isFailed(task),
      why: !cut && whyFailed(task),
      about: activityAbout(task),
      cmd: task.check,
      rows: [
        [t('info.task'), (task.kind !== 'run' || !task.check) && task.description !== title && task.description],
        [t('mcp.add.type.label'), task.kind],
        [t('task.level'), task.level],
        [t('clean.col.account'), task.kind === 'run' && !task.account ? t('task.ran-here') : account],
        [t('account.model.label'), task.model],
        [t('task.spend'), [tokens, cost].filter(Boolean).join(', ')],
        [t('task.chat'), chat],
        [t('info.tasks.changed-label'), count],
        [t('info.tasks.last-output'), output],
        [t('task.when'), task.updatedAt && new Date(task.updatedAt).toLocaleString()],
      ].filter(([, value]) => value),
      out: task.result,
      outLabel: t('info.card.result'),
      actions: [
        task.check && ['copy', t('info.card.copy-command'), copyFromCard(task.check)],
        task.result && ['copy-result', t('info.card.copy-result'), copyFromCard(task.result)],
      ].filter(Boolean),
    };
  };
  return row;
}

const ACTIVITY_SHOWN = 5;
let infoTasks = [];
let infoCommands = [];
let infoTasksExpanded = false;
let infoCommandsExpanded = false;
let infoMonitorsExpanded = false;
const isRunningCommand = (command) => command.status === 'running' || command.status === 'background';
const BACKGROUND_SHELLS = ['Bash', 'PowerShell', 'Agent', 'MCP'];
// An agent or MCP task may already have a subagent transcript or a delegate job.
const inTasks = (command) => command.taskId && (command.shell === 'Agent' || command.shell === 'MCP')
  && infoTasks.some((task) => task.key.endsWith(`:agent-${command.taskId}.jsonl`) || task.key.endsWith(`:${command.taskId}`));

function activityMore(id, remaining, expanded, label = 'sidebar.show-more') {
  const more = $(`${id}-more`);
  more.hidden = remaining <= 0;
  const mark = icon('chevron-down');
  mark.classList.add('icon--sm');
  if (!more.hidden) patchChildren(more, [document.createTextNode(expanded ? t('sidebar.show-less') : tp(label, remaining)), mark]);
  more.setAttribute('aria-expanded', String(expanded));
}
// A section's sum at the end of its title: what needs a look in bold, then the total.
function sectionSum(id, strong, rest) {
  patchChildren($(`${id}-sum`), [strong && node('b', '', strong), strong && rest && ' · ', rest].filter(Boolean)
    .map((part) => (typeof part === 'string' ? document.createTextNode(part) : part)));
}

function drawSubagents(tasks, commands) {
  infoTasks = tasks;
  const items = tasks.map((task) => ({
    task, running: TASK_RANK[taskState(task)] === 0, at: task.updatedAt ?? 0,
  }));
  for (const command of commands) {
    if (command.background !== true || !BACKGROUND_SHELLS.includes(command.shell) || inTasks(command)) continue;
    items.push({ command, running: isRunningCommand(command), at: Date.parse(command.at) || 0 });
  }
  items.sort((a, b) => b.running - a.running || b.at - a.at);
  drawActivitySection('info-tasks', items, infoTasksExpanded, ({ task, command }) => task ? taskRow(task, taskDisplay() === 'two') : commandRow(command, taskDisplay() === 'one'), 'info.tasks.more');
  const running = items.filter((item) => item.running).length;
  sectionSum('info-tasks', running && t('info.sum.running', { count: running }), String(items.length));
}
$('info-tasks-more').onclick = () => {
  infoTasksExpanded = !infoTasksExpanded;
  drawSubagents(infoTasks, infoCommands);
};

const CHIP_TYPE = { Bash: 'bash', PowerShell: 'ps', MCP: 'mcp', Agent: 'subagent' };
function commandRow(command, oneLine = false) {
  const state = ['running', 'failed', 'timeout', 'interrupted', 'background', 'stopped', 'killed'].includes(command.status) ? command.status : 'done';
  const status = state === 'failed' && command.exit != null ? t('info.status.exit', { code: command.exit }) : TASK_STATUS[state];
  const at = Date.parse(command.at);
  const time = infoTime(at);
  const title = activityTitle(command);
  const monitor = command.shell === 'Monitor';
  const type = monitor ? ['monitor', t('info.task.type.monitor')]
    : CHIP_TYPE[command.shell] ? [CHIP_TYPE[command.shell], t(`info.task.type.${command.shell.toLowerCase()}`)]
    : ['proc', command.shell];
  const mark = monitor && state === 'running' ? 'live' : state;
  const key = commandKey(command);
  const failed = state === 'failed' && command.exit != null;
  const row = monitor && !oneLine
    ? actRow(key, mark, status, title, { meta: [command.event || status], end: isRunningCommand(command) ? t('sidebar.age.now') : time })
    : command.background === true && !oneLine
      ? actRow(key, mark, status, title, { meta: [typeChip(...type), [state !== 'done' && status, time].filter(Boolean).join(' · ')] })
      : actRow(key, mark, status, title, { end: failed ? t('info.card.exit', { code: command.exit }) : time, bad: failed });
  const item = commandItem(command);
  summaryTitle(row.querySelector('.act__t'), item, title);
  row.card = () => ({
    state: mark, status, title, item, type,
    sub: [status, time].filter(Boolean).join(' · '),
    bad: state === 'failed' || state === 'timeout',
    about: activityAbout(command),
    cmd: command.command,
    rows: [
      [t('info.commands.event'), command.event],
      [t('info.commands.task-id'), command.taskId],
      [t('info.commands.output'), command.output],
      [t('task.when'), time && new Date(at).toLocaleString()],
    ].filter(([, value]) => value),
    out: command.detail,
    outLabel: t('info.card.output'),
    actions: [
      command.command && ['copy', t('info.card.copy-command'), copyFromCard(command.command)],
      command.output && ['open', t('info.card.open-output'), () => deck.openLink(command.output)],
    ].filter(Boolean),
  });
  return row;
}
function drawActivitySection(id, items, expanded, row, label) {
  const list = $(`${id}-list`);
  const section = list.closest('details');
  section.hidden = !items.length;
  if (section.open) replaceRows(list, items.slice(0, expanded ? items.length : ACTIVITY_SHOWN).flatMap((item) => {
    // One entry that cannot be drawn is left out, never the whole section.
    try {
      return [listItem(row(item))];
    } catch (error) {
      deck.debugLog('details', `${id}: could not draw a row: ${error}`);
      return [];
    }
  }));
  activityMore(id, items.length - ACTIVITY_SHOWN, expanded, label);
}

function drawCommands(commands) {
  infoCommands = commands;
  const newestFirst = [...commands].reverse();
  const monitors = newestFirst.filter((command) => command.shell === 'Monitor')
    .sort((a, b) => isRunningCommand(b) - isRunningCommand(a) || (Date.parse(b.at) || 0) - (Date.parse(a.at) || 0));
  const history = newestFirst.filter((command) => command.background !== true && command.shell !== 'Monitor')
    .sort((a, b) => isRunningCommand(b) - isRunningCommand(a));
  drawActivitySection('info-monitors', monitors, infoMonitorsExpanded, commandRow);
  drawActivitySection('info-commands', history, infoCommandsExpanded, commandRow, 'info.commands.more');
  const live = monitors.filter(isRunningCommand).length;
  sectionSum('info-monitors', live && t('info.sum.live', { count: live }), String(monitors.length));
  sectionSum('info-commands', '', String(history.length));
}
$('info-monitors-more').onclick = () => {
  infoMonitorsExpanded = !infoMonitorsExpanded;
  drawCommands(infoCommands);
};
$('info-commands-more').onclick = () => {
  infoCommandsExpanded = !infoCommandsExpanded;
  drawCommands(infoCommands);
};

// 0 idle to 3 heavy: the value's colour stands in for a bar.
const LOAD_STEPS = { cpu: [1, 10, 25], gpu: [1, 10, 25], ram: [100 * 1024 ** 2, 500 * 1024 ** 2, 1024 ** 3] };
const loadLevel = (kind, value) => LOAD_STEPS[kind].filter((step) => value >= step).length;

let procSort = 'cpu';
let procListOpen = true;
let procData = null;
const procValue = (proc, kind) => (kind === 'ram' ? proc.ram_bytes : kind === 'gpu' ? proc.gpu_pct ?? 0 : proc.cpu_pct);
const procText = (kind, value) => (kind === 'ram' ? sizeText(value, 1024) : t('common.percent', { percent: Math.round(value) }));
const procName = (kind) => t(`info.procs.${kind}.label`);
const procTitle = (entry) => entry.title ?? t(`info.procs.kind.${entry.kind}`);

// One line per name: `members` are the processes of one group, and only those with can_end are ever ended.
function procRow(chat, group, members) {
  const [first] = members;
  const many = members.length > 1;
  const name = procTitle(group);
  const title = many ? `${name} ×${members.length}` : name;
  const endable = members.filter((proc) => proc.can_end);
  const endLabel = t(endable.length > 1 ? 'info.procs.background.confirm' : 'info.procs.end.action');
  const end = () => (endable.length > 1 ? endGroup(chat, name, endable) : endProcess(chat, endable[0]));
  const row = node('li', group.background ? 'navrow is-left' : 'navrow');
  row.dataset.card = many ? `proc:${group.background}:${group.kind}:${group.title}` : `proc:${first.pid}:${first.started_ms}`;
  row.dataset.process = members.map((proc) => `${proc.pid}:${proc.started_ms}`).join(' ');
  const main = node('button', 'navrow__t', title);
  main.type = 'button';
  main.setAttribute('aria-expanded', 'false');
  row.append(icon(group.icon), main);
  if (endable.length) {
    const button = node('button', 'btn btn--ghost btn--xs btn--icon end');
    button.type = 'button';
    const mark = icon('x');
    mark.classList.add('icon--sm');
    button.append(mark);
    button.setAttribute('aria-label', `${endLabel}: ${endable.length > 1 ? `${name} ×${endable.length}` : endable[0].name}`);
    button.dataset.tip = endLabel;
    button.onclick = end;
    const acts = node('span', 'navrow__acts');
    acts.append(button);
    row.append(acts);
  }
  const value = procValue(group, procSort);
  row.append(node('span', `navrow__meta lv-${loadLevel(procSort, value)}`, procText(procSort, value)));
  const unique = (key) => [...new Set(members.map((proc) => proc[key]).filter(Boolean))];
  const starts = unique('started_ms');
  const cmd = unique('cmd').join('\n');
  row.card = () => ({
    state: 'live', status: t('chat.state.running'), title, type: ['proc', unique('name').join(', ')],
    sub: starts.length ? t('info.procs.since', { time: infoTime(Math.min(...starts)) }) : '',
    cmd,
    rows: [
      [t('info.procs.pid.label'), members.map((proc) => proc.pid).join(', ')],
      ...['cpu', 'ram', 'gpu'].filter((kind) => kind !== 'gpu' || group.gpu_pct != null).map((kind) => [procName(kind), procText(kind, procValue(group, kind))]),
    ],
    hint: t(endable.length > 1 ? 'info.procs.end.group.hint' : endable.length ? 'info.procs.end.hint' : 'info.procs.kept.hint'),
    actions: [
      cmd && ['copy', t('info.card.copy-command'), copyFromCard(cmd)],
      endable.length && ['end', endLabel, () => {
        closeCard();
        end();
      }, 'bad'],
    ].filter(Boolean),
  });
  return row;
}
function drawProcs(chat, data) {
  const { processes, totals, groups = [] } = data;
  procData = { chat, data };
  if (procSort === 'gpu' && totals.gpu_pct == null) procSort = 'cpu';
  const total = { cpu: totals.cpu_pct, ram: totals.ram_bytes, gpu: totals.gpu_pct };
  const res = $('info-procs-res');
  res.hidden = !processes.length;
  for (const button of res.children) {
    const kind = button.dataset.k;
    button.hidden = total[kind] == null;
    button.setAttribute('aria-expanded', String(procListOpen && kind === procSort));
    if (button.hidden) continue;
    const text = procText(kind, total[kind]);
    button.querySelector('span').textContent = text;
    button.setAttribute('aria-label', `${procName(kind)} ${text}`);
    button.dataset.tip = t('info.procs.sort.tip', { name: procName(kind), value: text });
  }
  // Emptied at once: fading out under the rows it stood for would add its height to theirs.
  $('info-procs-state').hidden = true;
  $('info-procs-state').replaceChildren();
  showProcs(chat);
  $('info-procs-plist').hidden = !procListOpen || !processes.length;
  const byPid = new Map(processes.map((proc) => [proc.pid, proc]));
  const sorted = [...groups].sort((a, b) => procValue(b, procSort) - procValue(a, procSort));
  const rows = (left) => sorted.filter((group) => group.background === left).map((group) => procRow(chat, group, group.pids.map((pid) => byPid.get(pid))));
  const here = processes.filter((proc) => !proc.background);
  const background = processes.filter((proc) => proc.background);
  replaceRows($('info-procs-list'), rows(false));
  $('info-procs-left').hidden = !background.length;
  replaceRows($('info-procs-background'), rows(true));
  const end = $('info-procs-end');
  end.textContent = t('info.procs.end-all', { count: background.length });
  end.disabled = end.getAttribute('aria-busy') === 'true';
  end.onclick = () => endBackground(chat, background);
  // What runs here first, then what wants a look.
  $('info-procs-sum').replaceChildren(t('info.sum.here', { count: here.length }), ...(background.length ? [' · ', node('b', '', t('info.sum.background', { count: background.length }))] : []));
}
function clearProcs() {
  procData = null;
  $('info-procs-res').hidden = true;
  $('info-procs-left').hidden = true;
  $('info-procs-plist').hidden = true;
  $('info-procs-state').hidden = true;
  $('info-procs-state').replaceChildren();
  $('info-procs-list').replaceChildren();
  $('info-procs-background').replaceChildren();
  $('info-procs-sum').replaceChildren();
}
for (const button of $('info-procs-res').children) {
  button.onclick = () => {
    procListOpen = button.dataset.k !== procSort || !procListOpen;
    procSort = button.dataset.k;
    if (procData) drawProcs(procData.chat, procData.data);
  };
}
function drawInfoLoadState(id, state, message, chat, retry) {
  const panel = $(id);
  if (state === 'loading') {
    // Loading shows the rows to come, as deck.html does, never a spinner and a word.
    const skels = node('div', 'skels');
    skels.setAttribute('aria-busy', 'true');
    skels.setAttribute('aria-label', message);
    skels.append(...['w2', 'w1', 'w3', 'w4'].map((width) => node('span', `skel skel--${width}`)));
    panel.replaceChildren(skels);
    panel.hidden = false;
    return;
  }
  const box = emptyState(message, retry, t('common.retry'));
  box.className = `state state--${state}`;
  if (retry) box.classList.add('state--bad');
  box.firstChild.classList.add('state__text');
  box.firstChild.setAttribute('role', 'status');
  const mark = node('span', state === 'loading' ? 'spinner' : 'state__icon');
  mark.setAttribute('aria-hidden', 'true');
  if (state !== 'loading') mark.append(icon(retry ? 'circle-alert' : id === 'info-procs-state' ? 'cpu' : 'tasks'));
  box.prepend(mark);
  panel.replaceChildren(box);
  panel.hidden = false;
}

let procsPolling;
let procsFailed = false;
const procsVisible = (generation) => !document.hidden && generation === infoGeneration && !$('info-panel').hidden && $('info-procs').open;
// A live chat always has its own process, so a closed section needs no read to know whether it shows.
const showProcs = (chat) => {
  $('info-procs').hidden = !['starting', 'running'].includes(chat?.state) || procData?.data.processes.length === 0;
};
async function refreshProcs(chat, generation, read = () => deck.processes(chat.id)) {
  if (generation === infoGeneration) showProcs(chat);
  if (!procsVisible(generation) || procsPolling === generation) return;
  if (chat.state === 'exited' || chat.state === 'error') {
    drawProcs(chat, { processes: [], totals: { cpu_pct: 0, ram_bytes: 0 } });
    return;
  }
  if (procsFailed) return;
  const state = $('info-procs-state');
  if (!procData && state.hidden) drawInfoLoadState('info-procs-state', 'loading', t('common.loading'), chat);
  if (chat.state === 'starting') return;
  procsPolling = generation;
  try {
    const data = await read();
    if (procsVisible(generation) && !$('confirm-dialog').open) drawProcs(chat, data);
  } catch (error) {
    if (!procsVisible(generation) || $('confirm-dialog').open) return;
    procsFailed = true;
    clearProcs();
    drawInfoLoadState('info-procs-state', 'error', t('info.procs.error', { error }), chat, () => {
      procsFailed = false;
      drawInfoLoadState('info-procs-state', 'loading', t('common.loading'), chat);
      refreshProcs(chat, generation);
    });
  } finally {
    if (procsPolling === generation) procsPolling = undefined;
  }
}
async function endProcess(chat, proc) {
  const text = t('info.procs.end.text', { name: proc.name, pid: proc.pid });
  if (await askConfirm(t('info.procs.end.title', { name: proc.name }), text, t('info.procs.end.action'), true)) endProcesses(chat, [proc]);
}
async function endGroup(chat, name, procs) {
  const title = t('info.procs.end.title', { name: `${name} ×${procs.length}` });
  const text = t('info.procs.end.group.text', { pids: procs.map((proc) => proc.pid).join(', ') });
  if (await askConfirm(title, text, t('info.procs.background.confirm'), true)) endProcesses(chat, procs);
}
async function endBackground(chat, procs) {
  const text = tp('info.procs.background.text', procs.length);
  if (!await askConfirm(t('info.procs.background.title'), text, t('info.procs.background.confirm'), true)) return;
  const end = $('info-procs-end');
  end.disabled = true;
  end.setAttribute('aria-busy', 'true');
  await endProcesses(chat, procs, true);
  end.removeAttribute('aria-busy');
  end.disabled = false;
}
// The kill refuses the chat's root and rechecks each pid and start time, so a reused pid is never ended.
async function endProcesses(chat, procs, report = false) {
  const generation = infoGeneration;
  let failure = '';
  let ended = 0;
  for (const proc of procs) {
    try {
      await deck.processKill(chat.id, proc.pid, proc.started_ms);
      ended++;
    } catch (error) {
      failure ||= t('info.procs.end.failed', { name: proc.name, error });
    }
  }
  if (infoChatId === chat.id && generation === infoGeneration) {
    showStatus('info-procs-status', failure || (report ? tp('info.procs.background.done', ended) : ''), Boolean(failure));
    refreshProcs(chat, generation);
  }
}
$('info-procs').ontoggle = () => {
  const chat = chats.get(infoChatId);
  if (chat) refreshProcs(chat, infoGeneration);
};
// The details sections the user left open or closed, kept across restarts.
const INFO_SECTIONS = ['info-chat', 'info-subagents', 'info-monitors', 'info-commands', 'info-procs'];
try {
  const saved = JSON.parse(localStorage.getItem('infoSections')) ?? {};
  for (const id of INFO_SECTIONS) if (typeof saved[id] === 'boolean') $(id).open = saved[id];
} catch { /* Storage blocked or the saved value is broken: keep the defaults. */ }
for (const id of INFO_SECTIONS) {
  $(id).addEventListener('toggle', () => {
    if (infoChatId && $(id).open && !document.hidden) {
      if (id === 'info-chat') drawInfo(chats.get(infoChatId));
      if (id === 'info-subagents') drawSubagents(infoTasks, infoCommands);
      if (id === 'info-monitors' || id === 'info-commands') drawCommands(infoCommands);
    }
    if (id === 'info-chat') startInfoElapsed();
    try {
      localStorage.setItem('infoSections', JSON.stringify(Object.fromEntries(INFO_SECTIONS.map((section) => [section, $(section).open]))));
    } catch { /* Storage blocked: the state lasts this run only. */ }
  });
}

function syncInfoPanel() {
  const chat = chats.get(activeId);
  const perPane = Boolean(split) && splitMode() === 'pane';
  const open = infoPanelOpen && Boolean(chat) && !perPane;
  $('info-panel').hidden = !open;
  $('info-resize').hidden = !open;
  const shown = perPane ? Boolean(paneDetails.get(activeId)?.open) : open;
  const label = shown ? t('info.hide') : t('info.show');
  $('info-toggle').dataset.tip = label;
  $('info-toggle').setAttribute('aria-label', label);
  $('info-toggle').setAttribute('aria-expanded', String(shown));
  const paneLine = $('info-pane');
  paneLine.hidden = !split || !chat;
  if (split && chat) {
    paneLine.firstElementChild.textContent = splitIds().indexOf(chat.id) + 1;
    paneLine.lastElementChild.textContent = chat.name;
  }
  if (open) drawInfo(chat);
  const id = open ? chat.id : null;
  if (infoChatId === id) return;
  infoChatId = id;
  const generation = ++infoGeneration;
  clearInterval(infoElapsedClock);
  clearInterval(infoAgentsClock);
  infoTasksExpanded = false;
  infoCommandsExpanded = false;
  infoMonitorsExpanded = false;
  closeCard();
  drawSubagents([], []);
  drawCommands([]);
  for (const section of ['tasks', 'monitors', 'commands']) sectionSum(`info-${section}`, '', '');
  const activity = $('info-activity-state');
  activity.hidden = true;
  activity.replaceChildren();
  procsFailed = false;
  clearProcs();
  showProcs(open ? chat : null);
  showStatus('info-procs-status', '');
  if (!open) {
    infoRefresh = undefined;
    const details = $('info-details');
    details.replaceChildren();
    details.owner = null;
    return;
  }
  let polling = false;
  let failed = false;
  let activitySig;
  infoRefresh = async (retry = false) => {
    if (document.hidden || generation !== infoGeneration) return;
    const readActivity = !polling && (!failed || retry);
    const requests = readActivity ? [{ id: chat.id, cwd: chat.cwd, sig: retry ? undefined : activitySig }] : [];
    const firstCommands = readActivity && activitySig === undefined;
    const read = (processId, onProcesses) => deck.chatActivity(requests, true, processId,
      firstCommands || onProcesses ? ({ commands, processes }) => {
        if (processes) onProcesses(processes);
        if (!commands || activitySig !== undefined || document.hidden || generation !== infoGeneration) return;
        activity.hidden = true;
        drawCommands(commands);
      } : undefined);
    let reading;
    refreshProcs(chat, generation, () => new Promise((resolve, reject) => {
      reading = read(chat.id, (result) => {
        if ('Err' in result) reject(result.Err);
        else resolve(result.Ok);
      });
      reading.catch(reject);
    }));
    if (!readActivity) return;
    polling = true;
    if (retry) drawInfoLoadState('info-activity-state', 'loading', t('common.loading'), chat);
    try {
      const [result] = await (reading ?? read());
      if (document.hidden || generation !== infoGeneration || !result.data) return;
      const { tasks, commands } = result.data;
      failed = false;
      activity.hidden = true;
      activitySig = result.sig;
      drawSubagents(tasks, commands);
      drawCommands(commands);
      noticeFailures(chat, tasks, commands);
    } catch (error) {
      if (!document.hidden && generation === infoGeneration) {
        failed = true;
        drawInfoLoadState('info-activity-state', 'error', t('info.activity.error', { error }), chat, () => infoRefresh(true));
      }
    } finally {
      polling = false;
    }
  };
  startInfoElapsed();
  startInfoClock();
}

$('info-toggle').onclick = () => {
  if (split && splitMode() === 'pane') return togglePaneDetails(activeId);
  infoPanelOpen = !infoPanelOpen;
  try {
    localStorage.setItem('infoPanel', infoPanelOpen ? 'open' : 'closed');
  } catch {}
  syncInfoPanel();
  paintPanes();
};
syncInfoPanel();

// The earlier sessions of a chat that took over its tab: a read-only panel above the terminal, the newest one first.
// Older ones load as the top of the panel comes into view. Text goes in as textContent, never as markup.
function showEarlier(chat, snapshot = '') {
  const panel = node('section', 'earlier');
  panel.setAttribute('aria-label', t('earlier.label'));
  const top = node('div', 'earlier__top');
  // The observer watches this, not the status row: a hidden element never intersects, so older sessions would stop loading.
  const sentinel = node('div', 'earlier__sentinel');
  // Older sessions go in after the status row, so this marker stays at the bottom, right above the terminal.
  const now = node('div', 'sdiv sdiv--now earlier__now');
  now.setAttribute('role', 'separator');
  const total = chat.chain.length + 1;
  now.append(icon('activity'), node('b', '', t('earlier.session', { n: total, total })), node('span', 'meta', `\u00b7 ${t('earlier.now')}`));
  panel.append(sentinel, top, now);
  chat.shell.prepend(panel);
  const earlier = { panel, top, sentinel, next: chat.chain.length - 1, loading: false };
  // Within a screen of the top, the next older session loads; observing again after each load asks again while it is still near.
  earlier.observer = new IntersectionObserver((entries) => {
    if (entries.some((entry) => entry.isIntersecting)) loadEarlier(chat);
  }, { root: chat.shell, rootMargin: '300px 0px 0px 0px' });
  chat.earlier = earlier;
  followTerminal(chat);
  wireCite(chat, panel);
  // The Current view shows the finished chat's own terminal in place of its saved transcript, so loading starts one session earlier.
  if (snapshot) {
    const finished = node('section', 'earlier__snap');
    finished.setAttribute('aria-label', t('handoff.snapshot.label'));
    finished.append(node('pre', '', snapshot));
    now.before(finished);
    earlier.next -= 1;
  }
  // Only the latest (Settings > Chats > Sidebar): the earlier sessions wait for a click. A handoff's history still loads.
  const count = earlier.next + 1;
  if (!snapshot && count > 0 && groupClickOpens() === 'latest') {
    earlierStatus(earlier, tp('earlier.not-loaded', count), () => loadEarlier(chat), tp('earlier.load', count));
  } else loadEarlier(chat);
}
const groupClickOpens = () => (localStorage.getItem('groupClickOpens') === 'latest' ? 'latest' : 'all');
// Chat details: Basic or Full, for every chat.
const detailsLevel = () => (localStorage.getItem('detailsLevel') === 'basic' ? 'basic' : 'full');

// The terminal's text as the chat left it, without the cursor: wrapped lines joined again, blank lines at the end dropped.
function terminalSnapshot(chat) {
  const buffer = chat.term.buffer.active;
  const lines = [];
  for (let row = 0; row < buffer.length; row++) {
    const line = buffer.getLine(row);
    if (!line) continue;
    const text = line.translateToString(!buffer.getLine(row + 1)?.isWrapped);
    if (line.isWrapped && lines.length) lines[lines.length - 1] += text;
    else lines.push(text);
  }
  while (lines.length && !lines.at(-1).trim()) lines.pop();
  return lines.join('\n');
}

// Settings > Chats > Terminal, experimental: with the Compact history view, the live terminal shows the same compact log over Claude Code's screen.
// The log is read from the session's transcript and a field of its own writes to the PTY. The terminal comes back while Claude Code waits for an answer in its own screen, on demand, and for good when the log fails.
const liveCompact = () => handoffHistory() === 'compact' && localStorage.getItem('liveCompact') === 'true';

function liveRow(name, content, time, kind = '') {
  const row = node('div', kind ? `lrow lrow--${kind}` : 'lrow');
  const gutter = node('span', 'lrow__g');
  gutter.append(icon(name));
  const body = node('span', 'lrow__x');
  body.append(content);
  row.append(node('span', 'lrow__t', clockOf(time)), gutter, body);
  return row;
}

// One row per message; a run of tool calls arrives as one 'tools' message with a count per tool, as the compact history shows it.
function liveRows(messages) {
  return messages.map((message) => {
    if (message.role === 'tools') {
      const counts = message.counts.map(([name, count]) => `${name} ${count}`).join(', ');
      return liveRow('tools', counts || tp('earlier.tools', message.total), message.time);
    }
    if (message.role === 'event') {
      const line = message.kind === 'bash' ? `$ ${message.title ?? ''}`.trimEnd() : message.title || message.text || '';
      return liveRow(EVENT_ICON[message.kind] ?? 'terminal', line, message.time, message.status === 'failed' ? 'bad' : '');
    }
    if (message.role === 'user') return liveRow('send', message.kind === 'command' ? node('code', '', message.text) : message.text, message.time, 'user');
    return liveRow('chat', renderMarkdown(message.text), message.time);
  });
}

function makeLive(chat) {
  const live = node('section', 'live reveal');
  live.setAttribute('aria-label', t('live.label'));
  const log = node('div', 'hlog');
  log.setAttribute('role', 'log');
  live.append(log);
  chat.el.append(live);
  const composer = node('div', 'composer');
  const area = node('textarea', 'textarea');
  area.rows = 1;
  area.placeholder = t('live.placeholder');
  area.setAttribute('aria-label', t('live.message'));
  area.addEventListener('keydown', (event) => {
    if (event.key !== 'Enter' || event.shiftKey || event.isComposing) return;
    event.preventDefault();
    sendLive(chat);
  });
  const toggle = node('button', 'btn btn--icon btn--ghost');
  toggle.type = 'button';
  toggle.append(icon('terminal'));
  toggle.dataset.tip = t('live.terminal');
  toggle.setAttribute('aria-label', t('live.terminal'));
  toggle.onclick = () => {
    chat.livePeek = !chat.livePeek;
    drawLive(chat);
    (chat.livePeek ? chat.term : area).focus();
  };
  composer.append(area, toggle);
  composer.hidden = chat.id !== activeId && !paneEls.has(chat.id);
  (paneFoot(chat.id) ?? $('editor-slot')).append(composer);
  Object.assign(chat, { live, liveLog: log, composer, liveArea: area, liveToggle: toggle, liveCursor: undefined, liveHint: null });
  // Keys meant for the chat land in the field while the log covers the terminal.
  if (!chat.liveFocus) {
    chat.liveFocus = true;
    chat.term.textarea?.addEventListener('focus', () => {
      if (chat.live && !chat.live.hidden) chat.liveArea.focus();
    });
  }
}

function dropLive(chat) {
  chat.live?.remove();
  chat.composer?.remove();
  chat.live = chat.composer = chat.liveArea = chat.liveLog = chat.liveHint = null;
}

async function drawLive(chat) {
  if (!liveCompact() || chat.liveFailed) {
    dropLive(chat);
    return;
  }
  if (!chat.live) makeLive(chat);
  chat.live.style.setProperty('--term-fs', `${chat.term.options.fontSize}px`);
  const peek = Boolean(chat.livePeek) || chat.status === 'waiting';
  chat.live.hidden = peek;
  chat.liveToggle.setAttribute('aria-pressed', String(peek));
  if (peek && document.activeElement === chat.liveArea) chat.term.focus();
  if (peek) return;
  const ask = (chat.liveAsk ?? 0) + 1;
  chat.liveAsk = ask;
  let update;
  try {
    update = await deck.sessionTranscriptDelta(chat.id, chat.liveCursor);
  } catch (error) {
    if (ask !== chat.liveAsk || !chat.live) return;
    // A chat with nothing sent yet is not indexed: its log waits for the first message.
    if (!chat.liveLoaded) {
      if (!chat.liveLog.firstChild) chat.liveLog.append(node('p', 'live__empty', t('live.empty')));
      return;
    }
    deck.debugLog('live', `${chat.id}: could not load: ${error}`);
    chat.liveFailed = true;
    dropLive(chat);
    if (chat.id === activeId) chat.term.focus();
    showUndo(t('live.failed'), null, true);
    return;
  }
  if (ask !== chat.liveAsk || !chat.live) return;
  chat.liveLoaded = true;
  const working = chat.status === 'working';
  // Records with nothing to show (a tool result, an attachment) only move the cursor.
  if (working === chat.liveWorking && !update?.reset && !update?.messages.length) {
    if (update) chat.liveCursor = update.cursor;
    return;
  }
  const box = chat.live;
  const log = chat.liveLog;
  const atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 48;
  chat.liveHint?.remove();
  if (update) {
    if (update.reset) log.replaceChildren();
    // The first row continues the run of tool calls that ended the log.
    else if (update.replace) log.lastElementChild.remove();
    for (const row of liveRows(update.messages)) log.append(row);
    chat.liveCursor = update.cursor;
  }
  chat.liveWorking = working;
  chat.liveHint = working ? liveRow('pulse', node('strong', '', t('live.working')), null, 'run')
    : log.firstChild ? null : node('p', 'live__empty', t('live.empty'));
  if (chat.liveHint) log.append(chat.liveHint);
  if (atEnd) box.scrollTop = box.scrollHeight;
}

// The field's text goes in as a paste, so a bracketed paste keeps its lines, then Enter sends it.
function sendLive(chat) {
  const text = chat.liveArea.value.trim();
  if (!text || holdForCap(chat, true)) return;
  chat.term.paste(text);
  deck.input(chat.id, '\r');
  chat.liveArea.value = '';
  setTimeout(() => drawLive(chat), 1000);
}

let liveTimer = 0;
function startLiveClock() {
  clearInterval(liveTimer);
  if (document.hidden) return;
  const tick = () => {
    if (document.hidden) return;
    for (const chat of chats.values()) if (chat.live && chat.status === 'working' && !chat.root.hidden) drawLive(chat);
  };
  tick();
  liveTimer = setInterval(tick, 2500);
}

// Same-tab handoff: a sweep crosses the finished chat as it moves to history.
async function convertToHistory(chat) {
  if (chat.handoff) chat.handoff.converting = true;
  drawHandoff();
  if (chat.root.hidden || !motionAllowed()) return;
  const key = `handoff:${chat.id}`;
  const sweep = node('div', 'hand-sweep');
  sweep.setAttribute('aria-hidden', 'true');
  $('term-area').append(sweep);
  notifications.show({ key, title: t('handoff.saving'), sticky: true });
  await pause((parseFloat(token('--dur-sweep')) || 0) * 1.25);
  if (notifications.has(key)) notifications.show({ key, title: t('handoff.saved'), tone: 'ok', icon: 'i-check' });
  await pause(parseFloat(token('--dur-once')) || 0);
  sweep.remove();
}

// A handoff that opens a new tab: the tab grows in beside the old one.
function enterTab(chat) {
  const tab = chat.tab;
  if (!tab || !motionAllowed()) return;
  const nudge = parseFloat(token('--nudge')) || 4;
  tab.scrollIntoView({ inline: 'nearest', block: 'nearest', behavior: 'smooth' });
  tab.animate([{ opacity: 0, scale: 0.85, translate: `${-3 * nudge}px 0` }, { opacity: 1, scale: 1, translate: '0 0' }], { duration: parseFloat(token('--dur-tree')) || 0, easing: token('--ease-out') });
}

function updateHistory(chat, chain) {
  if (chain.length === (chat.chain?.length ?? 0) && chain.every((id, i) => id === chat.chain[i])) return;
  chat.chain = chain;
  saveOpenChats();
  if (!chat.showHistory) return;
  if (!chat.shell) {
    const focused = chat.el.contains(document.activeElement);
    const shell = node('div', 'chat-scroll');
    shell.hidden = chat.el.hidden;
    chat.el.before(shell);
    shell.append(chat.el);
    chat.el.hidden = false;
    chat.root = chat.shell = shell;
    showEarlier(chat);
    if (focused) chat.term.focus();
    return;
  }
  const { earlier } = chat;
  earlier.observer.unobserve(earlier.sentinel);
  for (const section of earlier.panel.querySelectorAll(':scope > .earlier__session')) section.remove();
  earlier.panel.hidden = !chain.length;
  earlier.next = chain.length - 1;
  earlier.loading = false;
  if (chain.length) loadEarlier(chat);
  else {
    chat.fromBottom = 0;
    backToTerminal(chat);
  }
  syncTerminalButton();
}

// How far a history chat's shell is scrolled up from showing its terminal in full.
const fromEnd = (shell) => shell.scrollHeight - shell.scrollTop - shell.clientHeight;

function syncTerminalButton() {
  const chat = chats.get(activeId);
  $('to-terminal').hidden = !chat?.shell || fromEnd(chat.shell) < chat.el.offsetHeight;
}

function backToTerminal(chat) {
  if (!chat.shell) return;
  chat.shell.scrollTop = chat.shell.scrollHeight;
  chat.earlier.atEnd = true;
}

$('to-terminal').onclick = () => {
  const chat = chats.get(activeId);
  if (!chat) return;
  backToTerminal(chat);
  chat.term.focus();
};

// The wheel scrolls the terminal's own buffer first, then the shell, and the other way round on the way back; the terminal never changes size.
// This listens in the capture phase: xterm 6 scrolls its buffer before it asks attachCustomWheelEventHandler, so that handler cannot hold it back.
function followTerminal(chat) {
  const { el, shell, term, earlier } = chat;
  earlier.atEnd = true;
  // Only scrolling up leaves the end: a terminal or panel that grows in the same frame as a scroll moves the end, not the reader.
  let lastTop = shell.scrollTop;
  shell.addEventListener('scroll', () => {
    if (fromEnd(shell) < 1) earlier.atEnd = true;
    else if (shell.scrollTop < lastTop) earlier.atEnd = false;
    lastTop = shell.scrollTop;
    syncTerminalButton();
  });
  // A resize or reflow keeps a shell that was at the end there.
  earlier.resize = new ResizeObserver(() => {
    if (chat.root.hidden) return;
    if (earlier.atEnd) shell.scrollTop = shell.scrollHeight;
    syncTerminalButton();
  });
  earlier.resize.observe(el);
  earlier.resize.observe(earlier.panel);
  earlier.resize.observe(shell);
  // The alternate screen and mouse tracking leave the scrolling to Claude Code: the wheel goes to it until a wheel-up no longer changes the screen.
  const ownScroll = () => term.buffer.active.type === 'alternate' || term.modes.mouseTrackingMode !== 'none';
  // Only the top third: a wheel-up that scrolls moves every row, while the spinner, tool timers and prompt below change without scrolling.
  const screenOf = () => {
    const buf = term.buffer.active;
    const rows = [];
    for (let y = 0; y < Math.max(1, Math.floor(term.rows / 3)); y++) rows.push(buf.getLine(buf.viewportY + y)?.translateToString(true) ?? '');
    return rows.join('\n');
  };
  const probeTop = () => {
    if (earlier.probing) return;
    const before = screenOf();
    earlier.probing = setTimeout(() => {
      earlier.probing = null;
      if (screenOf() === before) {
        earlier.stuck = true;
        earlier.snap = before;
      }
    }, 200);
  };
  // Output that moves the transcript means it is not at its top any more.
  term.onWriteParsed(() => {
    if (earlier.stuck && screenOf() !== earlier.snap) earlier.stuck = false;
  });
  el.addEventListener('wheel', (event) => {
    if (!event.deltaY || event.ctrlKey || event.shiftKey || !term.element.contains(event.target)) return;
    if (event.deltaY > 0) earlier.stuck = false;
    if (fromEnd(shell) < 1) {
      if (event.deltaY > 0) return;
      // The normal buffer's viewportY is 0 at the top of its scrollback.
      if (!ownScroll() ? term.buffer.active.viewportY > 0 : !earlier.stuck) {
        if (ownScroll()) probeTop();
        return;
      }
    }
    event.preventDefault();
    event.stopPropagation();
    const unit = event.deltaMode === 1 ? el.clientHeight / term.rows : event.deltaMode === 2 ? shell.clientHeight : 1;
    shell.scrollTop += event.deltaY * unit;
  }, { capture: true, passive: false });
  term.onKey(() => backToTerminal(chat));
}

const QUOTE_MAX = 600;
// One line without control characters, so a quoted transcript cannot end the bracketed paste or send the prompt.
function quoteOf(text) {
  const chars = Array.from(text.replace(/[\s\x00-\x1f\x7f-\x9f]+/g, ' ').trim());
  return chars.length > QUOTE_MAX ? `${chars.slice(0, QUOTE_MAX).join('')}\u2026` : chars.join('');
}

function citeEarlier(chat, section, who, text) {
  if (chat.state !== 'running') return showUndo(t('error.chat-not-live'), null, true);
  chat.term.paste(`Earlier message (session from ${section.dataset.date || 'an unknown date'}, ${who}): "${quoteOf(text)}" Full transcript: "${section.dataset.path}" `);
  backToTerminal(chat);
  chat.term.focus();
}

function copyEarlier(text) {
  navigator.clipboard.writeText(text).then(
    () => showUndo(t('settings.debug.copied'), null, true),
    (error) => {
      deck.debugLog('history', `copy failed: ${error}`);
      showUndo(t('earlier.copy-failed'), null, true);
    },
  );
}

// Open the earlier session in its own tab.
async function openEarlier(id) {
  try {
    const session = currentIndex?.sessions.find((s) => s.id === id) ?? (await deck.getAllSessions([id]))[0];
    if (session) return resumeSession(session);
  } catch (error) {
    deck.debugLog('history', `${id}: could not open: ${error}`);
  }
  showUndo(t('error.transcript-missing'), null, true);
}

const earlierWho = (row) => (row?.classList.contains('earlier__msg--user') ? 'You' : row?.classList.contains('earlier__msg--event') ? 'System event' : 'Claude');

function earlierButton(className, name, label, run) {
  const button = node('button', `btn btn--icon btn--ghost ${className}`);
  button.type = 'button';
  button.setAttribute('aria-label', label);
  button.dataset.tip = label;
  button.append(icon(name));
  button.onclick = run;
  return button;
}

// A right-click, the menu key or Shift+F10 on a message or on selected text; the last two arrive as the same contextmenu event.
function wireCite(chat, panel) {
  panel.addEventListener('contextmenu', (event) => {
    event.preventDefault();
    const selection = getSelection();
    const range = !selection.isCollapsed && selection.rangeCount ? selection.getRangeAt(0) : null;
    const selected = range && panel.contains(range.commonAncestorContainer) && range.intersectsNode(event.target) ? selection.toString().trim() : '';
    const row = event.target.closest('[data-uuid]') ?? (selected ? [...panel.querySelectorAll('[data-uuid]')].find((each) => range.intersectsNode(each)) : null);
    // A selection outside every message, as in the handoff prompt, belongs to the session around it.
    const section = (row ?? event.target).closest('.earlier__session');
    if (!section || (!row && !selected)) return;
    const text = selected || (earlierRaw.get(row) ?? row.textContent);
    const who = earlierWho(row);
    openMenu(event.clientX, event.clientY, [
      { label: t('earlier.cite'), run: () => citeEarlier(chat, section, who, text) },
      { label: t('earlier.copy'), run: () => copyEarlier(text) },
      { label: t('earlier.open'), run: () => openEarlier(section.dataset.session) },
    ], row ?? undefined);
  });
  // The buttons that float over a message do what its menu does.
  panel.addEventListener('click', (event) => {
    const act = event.target.closest('[data-act]');
    if (!act) return;
    const row = act.closest('[data-uuid]');
    if (act.dataset.act === 'copy') copyEarlier(earlierRaw.get(row));
    else citeEarlier(chat, row.closest('.earlier__session'), earlierWho(row), earlierRaw.get(row));
  });
}

function earlierStatus(earlier, text, retry, label = t('common.retry')) {
  earlier.top.replaceChildren();
  earlier.top.hidden = !text;
  if (!text) return;
  const line = node('div', 'sdiv earlier__status');
  line.append(retry ? icon(label === t('common.retry') ? 'circle-alert' : 'topic') : node('span', 'spinner'), node('span', '', text));
  if (retry) {
    const button = node('button', 'link', label);
    button.type = 'button';
    button.onclick = retry;
    line.append(button);
  }
  earlier.top.append(line);
}

async function loadEarlier(chat) {
  const { earlier, shell, chain } = chat;
  if (earlier.loading || earlier.next < 0) return;
  earlier.loading = true;
  earlier.observer.unobserve(earlier.sentinel);
  const at = earlier.next;
  earlierStatus(earlier, t('common.loading'));
  try {
    const session = await deck.sessionTranscript(chain[at]);
    if (chain !== chat.chain || chats.get(chat.id) !== chat) return;
    const before = shell.scrollHeight;
    earlier.top.after(earlierSession(chain[at], session, at + 1, chain.length + 1));
    earlier.next = at - 1;
    // The first load shows the terminal in full; later ones add above what is on screen, which stays where it is.
    if (at === chain.length - 1 && !chat.root.hidden) shell.scrollTop = shell.scrollHeight;
    else if (!chat.root.hidden) shell.scrollTop += shell.scrollHeight - before;
    earlierStatus(earlier, '');
    if (earlier.next >= 0) earlier.observer.observe(earlier.sentinel);
  } catch (error) {
    if (chain !== chat.chain || chats.get(chat.id) !== chat) return;
    deck.debugLog('history', `${chain[at]}: could not load: ${error}`);
    earlierStatus(earlier, t('earlier.error'), () => loadEarlier(chat));
  } finally {
    if (chain === chat.chain) earlier.loading = false;
  }
}

// The markdown tree as DOM nodes. Text goes in as text nodes, never as markup, and a link shows its address instead of opening it.
function inlineNodes(items) {
  const out = [];
  for (const item of items) {
    if (item.type === 'text') out.push(document.createTextNode(item.text));
    else if (item.type === 'code') out.push(node('code', 'md__code', item.text));
    else if (item.type === 'link') {
      const link = node('span', 'md__link');
      link.append(...inlineNodes(item.children));
      out.push(link);
      if (link.textContent !== item.url) out.push(node('span', 'md__url', ` (${item.url})`));
    } else {
      const mark = node(item.type);
      mark.append(...inlineNodes(item.children));
      out.push(mark);
    }
  }
  return out;
}

function blockNodes(blocks) {
  return blocks.map((block) => {
    let element;
    if (block.type === 'p') {
      element = node('p', 'md__p');
      element.append(...inlineNodes(block.inline));
    } else if (block.type === 'h') {
      element = node('h4', `md__h md__h--${block.level}`);
      element.append(...inlineNodes(block.inline));
    } else if (block.type === 'code' || block.type === 'pre') {
      element = node('pre', 'md__pre');
      element.append(node('code', '', block.text));
    } else if (block.type === 'quote') {
      element = node('blockquote', 'md__quote');
      element.append(...blockNodes(block.blocks));
    } else {
      element = node(block.type, 'md__list');
      if (block.type === 'ol' && block.start > 1) element.start = block.start;
      for (const item of block.items) {
        const entry = node('li');
        entry.append(...inlineNodes(item.inline), ...blockNodes(item.blocks));
        element.append(entry);
      }
    }
    return element;
  });
}

function renderMarkdown(text) {
  const element = node('div', 'md');
  element.append(...blockNodes(parseMarkdown(text)));
  return element;
}

const messageClock = new Intl.DateTimeFormat('en-US', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
const clockOf = (time) => (time && !Number.isNaN(Date.parse(time)) ? messageClock.format(new Date(time)) : '');
// The raw markdown of each message row, which a cite or a copy quotes instead of the rendered text.
const earlierRaw = new WeakMap();
// A longer opening prompt, or one with several lines, folds.
const OPENING_FOLD = 160;
const TOOL_ICON = { Read: 'file', Write: 'file', Edit: 'pen', MultiEdit: 'pen', NotebookEdit: 'pen', Grep: 'search', Glob: 'search', Bash: 'terminal', PowerShell: 'terminal' };
// A tool line reads "Name file", "Name: argument" or just "Name"; any other shape is all argument.
const toolParts = (text) => {
  const [, name = '', arg = text] = /^([A-Za-z][\w.-]*)(?::?\s+|$)([\s\S]*)$/.exec(text) ?? [];
  return { name, arg };
};
// What the harness injected, not what anyone typed: its icon, and the label of a background task by its status.
const EVENT_ICON = { task: 'tasks', bash: 'terminal', 'command-output': 'terminal', interrupt: 'cancel' };
const TASK_LABEL = { completed: 'earlier.task-completed', failed: 'earlier.task-failed', stopped: 'earlier.task-stopped', killed: 'earlier.task-stopped' };

function eventRow(message) {
  const { kind, status, title = '', text = '' } = message;
  const row = node('div', `earlier__msg earlier__msg--event earlier__msg--${kind}`);
  if (status) row.dataset.status = status;
  row.append(node('span', 'earlier__mark', '\u23bf'));
  const head = node('div', 'earlier__event');
  head.append(icon(EVENT_ICON[kind] ?? 'terminal'));
  const label = kind === 'task' ? [t(TASK_LABEL[status] ?? 'earlier.task'), message.id].filter(Boolean).join(' \u00b7 ') : kind === 'command-output' ? t('earlier.command-output') : '';
  if (label) head.append(node('span', 'earlier__event-label', label));
  const line = kind === 'bash' ? `$ ${title}`.trimEnd() : title;
  if (line) {
    const span = node('span', 'earlier__event-title', line);
    span.dataset.tip = line;
    head.append(span);
  }
  row.append(head);
  if (text) {
    const details = node('details', 'earlier__event-body');
    const summary = node('summary', '', t('earlier.output'));
    summary.append(disclosure());
    details.append(summary, node('pre', '', text));
    row.append(details);
  }
  earlierRaw.set(row, [line, text].filter(Boolean).join('\n'));
  return row;
}

function earlierRow(message, opening = '') {
  const row = message.role === 'event' ? eventRow(message) : node('div', `earlier__msg earlier__msg--${message.role}`);
  row.dataset.uuid = message.uuid ?? '';
  row.tabIndex = 0;
  if (message.role === 'event') return row;
  earlierRaw.set(row, message.text);
  if (message.role === 'tool') {
    const { name, arg } = toolParts(message.text);
    row.dataset.tip = message.text;
    row.append(node('span', 'earlier__mark', '\u23bf'), node('span', 'earlier__tool-name', name), node('span', 'earlier__tool-arg', arg));
    return row;
  }
  // Claude Code's own marks: > before what you typed, a dot before Claude's answer.
  row.append(node('span', 'earlier__mark', message.role === 'user' ? '>' : '\u25cf'));
  if (opening) {
    const details = node('details', 'earlier__opening');
    const summary = node('summary', '', opening);
    summary.append(disclosure());
    details.append(summary, node('div', 'earlier__plain', message.text));
    row.append(details);
  } else if (message.kind === 'command') {
    row.classList.add('earlier__msg--command');
    row.append(node('code', 'earlier__command', message.text));
  } else if (message.role === 'user') row.append(node('div', 'earlier__plain', message.text));
  else row.append(renderMarkdown(message.text));
  const acts = node('div', 'earlier__acts');
  for (const [act, name, label] of [['cite', 'quote', t('earlier.cite')], ['copy', 'copy', t('earlier.copy')]]) {
    const button = earlierButton('earlier__act', name, label);
    button.dataset.act = act;
    acts.append(button);
  }
  row.append(acts);
  return row;
}

// What a run of tool calls did, in the words of Claude Code's own fold: files and patterns count once, other tools by their calls.
const TOOL_DID = { Read: 'read', Edit: 'edit', MultiEdit: 'edit', Write: 'edit', NotebookEdit: 'edit', Bash: 'shell', PowerShell: 'shell', Grep: 'search', Glob: 'search' };
function toolsDid(messages) {
  const did = { read: new Set(), search: new Set(), edit: new Set(), shell: [], other: [] };
  for (const { text } of messages) {
    const { name, arg } = toolParts(text);
    const kind = did[TOOL_DID[name] ?? 'other'];
    if (Array.isArray(kind)) kind.push(name);
    else kind.add(arg);
  }
  const line = Object.entries(did).map(([kind, items]) => [kind, items.size ?? items.length]).filter(([, count]) => count).map(([kind, count]) => tp(`earlier.did-${kind}`, count)).join(', ');
  return line.charAt(0).toLocaleUpperCase(currentLanguage()) + line.slice(1);
}

// A run of tool calls, folded into one muted line that opens into the list.
function earlierTools(messages) {
  const details = node('details', 'earlier__tools');
  const summary = node('summary', '', toolsDid(messages));
  summary.append(disclosure());
  const list = node('div', 'earlier__toollist');
  list.append(...messages.map((message) => earlierRow(message)));
  details.append(summary, list);
  return details;
}

// Messages in turns, as the terminal printed them: tool calls belong to Claude and fold together, and an event sits inside the turn around it.
function earlierTurn(who, messages, opening = '') {
  const turn = node('div', `earlier__turn earlier__turn--${who}`);
  for (let i = 0; i < messages.length;) {
    if (messages[i].role !== 'tool') {
      turn.append(earlierRow(messages[i], i ? '' : opening));
      i++;
      continue;
    }
    const from = i;
    while (i < messages.length && messages[i].role === 'tool') i++;
    turn.append(earlierTools(messages.slice(from, i)));
  }
  return turn;
}

// n of total: the session's place in its chat. The divider and the lines are deck.html's sdiv and sbody.
function earlierSession(id, { path, messages, model, tokens }, n, total) {
  const section = node('div', 'earlier__session');
  const times = messages.map((message) => Date.parse(message.time)).filter((time) => !Number.isNaN(time));
  const date = times.length ? resetExact.format(new Date(times[0])) : '';
  const minutes = times.length > 1 ? Math.round((times.at(-1) - times[0]) / 60000) : 0;
  const span = minutes > 60 && minutes < 1440 && minutes % 60 ? t('earlier.span', { hours: Math.floor(minutes / 60), minutes: minutes % 60 }) : times.length > 1 ? taskSpan(Math.round((times.at(-1) - times[0]) / 1000)) : '';
  Object.assign(section.dataset, { session: id, path, date });
  const head = node('h3', 'sdiv earlier__head');
  head.append(icon('handoff'), node('b', '', t('earlier.session', { n, total })));
  if (date) {
    const meta = node('span', 'meta', `\u00b7 ${[shortDate.format(new Date(times[0])), span].filter(Boolean).join(' \u00b7 ')}`);
    meta.dataset.tip = [date, model].filter(Boolean).join(' \u00b7 ');
    head.append(meta);
  }
  head.append(earlierButton('earlier__open', 'external', t('earlier.open'), () => openEarlier(id)));
  section.append(head);
  if (!messages.length) section.append(node('p', 'earlier__note', t('earlier.empty')));
  // The prompt a session opened with is often a handoff, pages long: it folds under the session's title.
  const [first] = messages;
  const opening = first?.role === 'user' && (first.text.includes('\n') || first.text.length > OPENING_FOLD)
    ? currentIndex?.sessions?.find((session) => session.id === id)?.title || (/^Goal: (.+)$/m.exec(first.text)?.[1] ?? first.text.split('\n')[0]).slice(0, OPENING_FOLD) : '';
  let who = null;
  let run = [];
  const endTurn = () => {
    if (run.length) section.append(earlierTurn(who, run, run[0] === first ? opening : ''));
    run = [];
  };
  for (const message of messages) {
    // An event never opens a turn, so it never gets a sender label of its own.
    if (message.role === 'event' && !run.length) {
      section.append(earlierRow(message));
      continue;
    }
    const sender = message.role === 'event' ? who : message.role === 'user' ? 'user' : 'assistant';
    if (sender !== who) endTurn();
    who = sender;
    run.push(message);
  }
  endTurn();
  const baked = [span && t('earlier.baked', { duration: span }), tokens && tp('task.tokens', tokens, { count: compact.format(tokens) })].filter(Boolean);
  if (baked.length) section.append(node('p', 'earlier__baked', `\u273b ${baked.join(' \u00b7 ')}`));
  return section;
}

const readout = $('readout');
const dockMore = $('dock-more');
let dockFrame = 0;
let dockSeen = '';

// The controls marked .dk collapse by the dock's width in CSS; More lists the ones that are collapsed right now.
const dockCollapsed = (item) => !item.hidden && !item.closest('[hidden]') && getComputedStyle(item).display === 'none';
const dockItems = () => [...readout.querySelectorAll('.dk:not(.status__sep)')].filter((item) => !item.hidden && !item.closest('[hidden]'));

function dockAnchor(button) {
  return dockCollapsed(button) ? dockMore : button;
}

function fitDock() {
  if (readout.hidden || !readout.clientWidth) {
    if (dockMore.ariaExpanded === 'true') menu.hidePopover();
    return;
  }
  const seen = dockItems().map((item) => (dockCollapsed(item) ? 1 : 0)).join('');
  if (dockMore.ariaExpanded === 'true') {
    if (seen !== dockSeen) menu.hidePopover();
    else popPosition(menu, dockMore, true);
  }
  dockSeen = seen;
  if (rulesIsOpen()) popPosition(rulesPop, dockAnchor(rulesTrigger), true);
}

function fitDockSoon() {
  dockFrame ||= requestAnimationFrame(() => {
    dockFrame = 0;
    fitDock();
  });
}

new ResizeObserver(fitDockSoon).observe(readout);
// A control leaves the bar when its display change finishes, a moment after the width crosses its step.
readout.addEventListener('transitionend', (event) => {
  if (event.propertyName === 'display') fitDockSoon();
});
new MutationObserver((records) => {
  if (records.some(({ target }) => target !== dockMore)) fitDockSoon();
}).observe(readout, { subtree: true, childList: true, attributes: true, attributeFilter: ['hidden', 'data-state'] });

dockMore.onclick = () => {
  if (dockMore.ariaExpanded === 'true') return menu.hidePopover();
  const items = [];
  let step = '';
  for (const item of dockItems().filter(dockCollapsed)) {
    const level = item.className.match(/dk--\d/)[0];
    if (items.length && level !== step) items.push({ separator: true });
    step = level;
    for (const button of item.matches('button') ? [item] : item.querySelectorAll('button')) {
      items.push({
        label: button.dataset.dockLabel || button.getAttribute('aria-label') || button.dataset.tip,
        tip: button.dataset.tip,
        icon: button === $('usage-open') ? 'context' : button.querySelector('use')?.getAttribute('href').slice(3),
        kbd: Object.hasOwn(SHORTCUTS, button.dataset.kbd) ? shortcutOf(button.dataset.kbd) : button.dataset.kbd,
        disabled: button.disabled,
        run: () => button.click(),
      });
    }
  }
  if (items.length) items.push({ separator: true });
  items.push({ label: $('info-toggle').getAttribute('aria-label'), icon: 'panel', run: () => $('info-toggle').click() });
  openAnchoredMenu(dockMore, items, true);
};

// Model and Effort: native selects over the real lists. A change is typed into the running chat as /model or /effort.
$('dock-model').onchange = (event) => switchDockPick('model', event.target.value);
$('dock-effort').onchange = (event) => switchDockPick('effort', event.target.value);

// A chat's controls at the end of the bottom bar: attach, dictate, the editor and send.
function makeDock(chat) {
  const mic = node('div', 'term-mic');
  const record = node('button', 'term-mic__record');
  record.type = 'button';
  const wave = node('canvas', 'term-mic__wave');
  wave.width = 128; // Twice the CSS size, so the bars stay sharp on scaled displays.
  wave.height = 40;
  record.append(icon('mic'), wave, node('span', 'term-mic__text'));
  record.onclick = () => (recording?.chat === chat ? stopDictation() : voiceMode() === 'off' ? micMenu(chat) : toggleDictation(chat));
  const more = node('button', 'term-mic__more');
  more.type = 'button';
  more.append(icon('chevron'));
  more.dataset.tip = t('voice.options');
  more.setAttribute('aria-label', t('voice.options'));
  more.onclick = () => micMenu(chat);
  mic.append(record, more);
  const dock = node('div', 'foot__slot');
  const dockButton = (name, tip, run, classes = 'btn btn--icon btn--ghost') => {
    const button = node('button', `${classes} dock__btn`);
    button.type = 'button';
    button.append(icon(name));
    button.dataset.tip = tip;
    button.setAttribute('aria-label', tip);
    button.onclick = () => {
      if (run() !== false) chat.term.focus();
    };
    return button;
  };
  const edit = dockButton('pen', t('prompt.edit.tip'), () => {
    // An editor already open keeps its text; the pen only returns to it.
    if (chat.editPanel) {
      chat.editPanel.querySelector('textarea').focus();
      return false;
    }
    holdOutput(chat);
    deck.input(chat.id, '\x07');
  });
  const send = dockButton('send', t('prompt.send.tip'), () => (chat.liveArea?.value.trim() ? sendLive(chat) : holdForCap(chat) || deck.input(chat.id, '\r')), 'btn btn--accent send');
  send.append(node('span', 'dk-lbl', t('prompt.send.label')));
  edit.dataset.kbd = 'Ctrl+G';
  send.dataset.kbd = 'Enter';
  const attachFiles = dockButton('attach', t('readout.attach.tip'), () => {
    deck.pickFiles().then((files) => attach(chat, files));
  });
  attachFiles.dataset.dockLabel = t('readout.attach.label');
  record.dataset.dockLabel = t('settings.voice.dictation');
  for (const item of [attachFiles, mic, edit]) item.classList.add('dk', 'dk--2');
  dock.append(node('span', 'status__sep dk dk--2'), attachFiles, mic, edit);
  const sendSlot = node('div', 'foot__slot');
  sendSlot.append(send);
  chat.mic = mic;
  chat.dock = dock;
  chat.dockSend = sendSlot;
  chat.pen = edit;
  $('dock-slot').append(dock);
  $('dock-send').append(sendSlot);
  drawChat(chat);
}

async function toggleBypass(chat) {
  if (!chat.bypassOn && !await askBypass()) return;
  if (!chat.bypassOn && chat.adminOn && !await acceptBoth()) return;
  const previous = chat.bypassOn;
  chat.bypassOn = !previous;
  drawChat(chat);
  const result = await switchChatProcess(chat, { id: chat.id, accountId: chat.account, cols: chat.cols, rows: chat.rows, bypass: chat.bypassOn, admin: chat.adminOn });
  if (result.error) {
    chat.bypassOn = previous;
    chat.error = result.error;
    render();
    if (result.stopped) return;
    setTimeout(() => {
      if (chat.error !== result.error) return;
      chat.error = null;
      render();
    }, 5000);
  }
}

async function toggleAdmin(chat) {
  if (!await askAdmin() || (chat.bypassOn && !await acceptBoth())) return;
  chat.adminOn = true;
  drawChat(chat);
  const result = await switchChatProcess(chat, { id: chat.id, accountId: chat.account, cols: chat.cols, rows: chat.rows, bypass: chat.bypassOn, admin: true });
  if (result.error) {
    chat.adminOn = false;
    chat.error = result.error;
    render();
    if (result.stopped) return;
    setTimeout(() => {
      if (chat.error !== result.error) return;
      chat.error = null;
      render();
    }, 5000);
  }
}

function drawChat(chat) {
  drawInfo(chat);
  if (chat.mic) drawMic(chat, chat.state === 'running' || chat.state === 'starting');
}

const VOICE_MODES = [['off', t('voice.off')], ['local', t('settings.voice.input.local')], ['anthropic', t('voice.anthropic')]];

async function setVoiceMode(choice) {
  if (VOICE_NOTICES[choice] && !await askConfirm(...VOICE_NOTICES[choice])) return false;
  localStorage.setItem('voiceMode', choice);
  showVoiceOptions();
  checkVoice();
  return true;
}

// Opens above the voice control: the voice mode, and for local dictation the microphone to record from.
async function micMenu(chat) {
  const mode = voiceMode();
  const items = [];
  for (const [value, label] of VOICE_MODES) items.push({ label, checked: mode === value, run: () => value !== mode && setVoiceMode(value) });
  if (mode === 'local') {
    const inputs = (await navigator.mediaDevices.enumerateDevices()).filter((device) => device.kind === 'audioinput' && device.deviceId !== 'default' && device.deviceId !== 'communications');
    items.push({ label: t('voice.default-microphone'), checked: !voiceDevice(), run: () => localStorage.removeItem('voiceDevice') });
    inputs.forEach((device, index) => items.push({ label: device.label || t('voice.microphone', { number: index + 1 }), checked: voiceDevice() === device.deviceId, run: () => localStorage.setItem('voiceDevice', device.deviceId) }));
  }
  items.push({ label: t('voice.settings'), run: () => openSettings('voice') });
  const source = chat.mic.querySelector('.term-mic__more');
  openAnchoredMenu(dockAnchor(chat.mic) === dockMore ? dockMore : source, items, true);
}

function drawMic(chat, running) {
  const mode = voiceMode();
  const busy = mode === 'off' ? null : chat.voice;
  const state = mode === 'off' ? 'off' : busy === 'listening' ? 'listening' : busy ? 'busy' : mode === 'local' && voiceReady === false ? 'missing' : 'ready';
  const tip = {
    off: t('voice.off-tip'),
    missing: t('voice.missing-tip', { model: voiceModel() }),
    listening: t('voice.recording-tip'),
    busy: busy === 'transcribing' ? t('voice.transcribing')
      : chat.voicePercent == null ? t('voice.downloading') : t('voice.download-progress', { percent: chat.voicePercent }),
    ready: mode === 'local' ? t('voice.record-local-tip')
      : chat.voiceOn ? t('voice.record-anthropic-tip')
      : t('voice.restart-tip'),
  }[state];
  chat.mic.dataset.state = state;
  chat.mic.hidden = !chat.account;
  chat.dock.hidden = !chat.account || chat.id !== activeId;
  chat.dockSend.hidden = chat.dock.hidden;
  chat.pen.setAttribute('aria-pressed', String(Boolean(chat.editPanel)));
  for (const button of [...chat.dock.querySelectorAll('.dock__btn'), ...chat.dockSend.querySelectorAll('.dock__btn')]) button.disabled = !running;
  chat.mic.toggleAttribute('data-idle', state !== 'listening' && !running);
  const record = chat.mic.querySelector('.term-mic__record');
  record.disabled = state === 'busy' || (state !== 'off' && state !== 'listening' && !running);
  record.querySelector('use').setAttribute('href', state === 'off' ? '#i-mic-off' : '#i-mic');
  record.querySelector('.term-mic__text').textContent = state === 'busy' ? tip : '';
  record.dataset.tip = tip;
  record.setAttribute('aria-label', tip);
}

// Output is held while the prompt editor is open, so the terminal keeps its last screen under the panel.
// A Ctrl+G that opens no editor releases it after a moment.
function holdOutput(chat, timeout = 1500) {
  flushLow(chat);
  chat.held ??= [];
  clearTimeout(chat.holdTimer);
  chat.holdTimer = timeout ? setTimeout(() => releaseOutput(chat), timeout) : null;
}

function releaseOutput(chat) {
  clearTimeout(chat.holdTimer);
  const held = chat.held;
  chat.held = null;
  if (held?.length) chat.term.write(held.join(''), () => answerTrustPrompt(chat));
}

// One attached file as a chip, shared by the prompt editor and the handoff box.
function attachItem(file, thumbs, onRemove) {
  const item = node('li', 'attach');
  item.dataset.tip = file;
  // A file with no thumbnail keeps the paper clip.
  const clip = icon('attach');
  clip.classList.add('icon--sm');
  if (!thumbs.has(file)) thumbs.set(file, deck.thumbnail(file));
  thumbs.get(file).then((url) => {
    if (url) clip.replaceWith(Object.assign(node('img', 'attach__thumb'), { alt: '', src: url }));
  });
  const name = folderName(file);
  const remove = node('button', 'btn btn--icon btn--ghost attach__remove');
  remove.type = 'button';
  const cross = icon('x');
  cross.classList.add('icon--sm');
  remove.append(cross);
  remove.setAttribute('aria-label', t('prompt.remove-file', { name }));
  remove.onclick = onRemove;
  item.append(clip, node('span', 'attach__name', name), remove);
  return item;
}

// The paths of the files in a paste, or null for a paste of text.
function pastedPaths(event) {
  const list = [...event.clipboardData.files];
  if (!list.length || event.clipboardData.getData('text/plain')) return null;
  event.preventDefault();
  // A screenshot has no path, so the Deck saves it to a file Claude Code can read.
  return Promise.all(list.map(async (file) => deck.pathForFile(file) || deck.savePasted(new Uint8Array(await file.arrayBuffer()), file.type)))
    .then((paths) => paths.filter(Boolean));
}

// A box inside the stage takes its own drops: the stage's drop would paste the files into the terminal.
function acceptDrop(box, add, accepts = () => true) {
  box.addEventListener('dragover', (event) => {
    if (!accepts() || !event.dataTransfer.types.includes('Files')) return;
    event.preventDefault();
    event.stopPropagation();
    event.dataTransfer.dropEffect = 'copy';
    box.classList.add('is-drop');
  });
  box.addEventListener('dragleave', (event) => {
    if (!box.contains(event.relatedTarget)) box.classList.remove('is-drop');
  });
  box.addEventListener('drop', (event) => {
    box.classList.remove('is-drop');
    if (!accepts() || !event.dataTransfer.files.length) return;
    event.preventDefault();
    event.stopPropagation();
    add([...event.dataTransfer.files].map((file) => deck.pathForFile(file)).filter(Boolean));
  });
}

// Claude Code opens $VISUAL on a Ctrl+G prompt file; the Deck shows it here instead of an OS editor.
// The response stays open until Save ends it, so the panel replaces itself when Claude opens again.
function promptPanel(chat, text) {
  chat.editPanel?.remove();
  chat.editPanel = null;
  const form = node('form', 'editor');
  form.setAttribute('aria-label', t('prompt.edit.label'));
  const area = node('textarea');
  area.setAttribute('aria-label', t('prompt.edit.label'));
  area.spellcheck = false;
  area.value = text;
  const files = node('ul', 'editor__files');
  files.setAttribute('aria-label', t('prompt.attachments'));
  const thumbs = new Map();
  const fileItem = (file) => attachItem(file, thumbs, () => {
    const mention = mentionOf(file);
    const start = area.value.indexOf(mention);
    if (start < 0) return;
    area.focus();
    area.setSelectionRange(start, start + mention.length + (area.value[start + mention.length] === ' ' ? 1 : 0));
    document.execCommand('delete');
  });
  const drawFiles = () => {
    const paths = [...new Set([...area.value.matchAll(MENTION)].map((match) => match[1]))];
    files.hidden = !paths.length;
    files.replaceChildren(...paths.map(fileItem));
  };
  const insertFiles = (paths) => {
    if (!paths.length) return;
    area.focus();
    insertText(area, `${paths.map(mentionOf).join(' ')} `);
  };
  area.addEventListener('input', drawFiles);
  area.addEventListener('paste', async (event) => {
    const paths = pastedPaths(event);
    if (paths) insertFiles(await paths);
  });
  acceptDrop(form, insertFiles);
  const actions = node('div', 'editor__foot');
  const mic = node('button', 'btn btn--icon btn--ghost editor__mic');
  mic.type = 'button';
  mic.append(icon('mic'));
  mic.setAttribute('aria-pressed', 'false');
  const micTip = voiceMode() === 'anthropic' ? t('prompt.dictate-anthropic-tip') : t('prompt.dictate-tip');
  mic.dataset.tip = micTip;
  mic.setAttribute('aria-label', micTip);
  // Anthropic voice needs a chat launched with it, and that restart would drop this edit.
  mic.hidden = voiceMode() === 'off' || (voiceMode() === 'anthropic' && !chat.voiceOn);
  mic.onclick = () => toggleDictation(chat, area);
  const tools = node('div', 'editor__end');
  tools.append(mic);
  actions.append(files, node('span', '', t('prompt.save-hint', { keys: shortcutOf('send') })), tools);
  const cancel = node('button', 'btn btn--ghost', t('common.cancel'));
  cancel.type = 'button';
  cancel.dataset.tip = t('prompt.discard-tip');
  cancel.dataset.kbd = 'Esc';
  const save = node('button', 'btn btn--accent', t('common.save'));
  save.type = 'submit';
  save.dataset.tip = t('prompt.save-tip');
  save.dataset.kbd = 'send';
  tools.append(cancel, save);
  const done = (text) => {
    deck.saveEdit(chat.id, text);
    if (chat.editPanel === form) chat.editPanel = null;
    form.remove();
    drawChat(chat);
    releaseOutput(chat);
    if (chat.id === activeId) chat.term.focus();
  };
  cancel.onclick = () => done(null);
  form.onsubmit = (event) => {
    event.preventDefault();
    if (isFrugalSettingsCommand(area.value)) {
      done(null);
      openSettings('frugal');
      return;
    }
    done(area.value);
  };
  form.addEventListener('keydown', (event) => {
    if (matchesShortcut(event, 'send')) {
      event.preventDefault();
      form.onsubmit(event);
    } else if (event.key === 'Escape') {
      event.preventDefault();
      cancel.click();
    }
  });
  form.append(area, actions);
  drawFiles();
  chat.editPanel = form;
  form.hidden = chat.id !== activeId && !paneEls.has(chat.id);
  (paneFoot(chat.id) ?? $('editor-slot')).append(form);
  drawChat(chat);
  area.focus();
}

// Files go into the prompt file as @"path": the [Image #n] swap happens only on a paste into the TUI (test 2).
const MENTION = /@"([^"]+)"/g;
const mentionOf = (file) => `@"${file}"`;

// execCommand keeps the insert on the textarea's own undo stack, so Ctrl+Z takes it back.
function insertText(area, text) {
  if (document.execCommand('insertText', false, text)) return;
  area.setRangeText(text, area.selectionStart, area.selectionEnd, 'end');
  area.dispatchEvent(new Event('input'));
}

deck.onEdit((id, text) => {
  // A chat the renderer does not hold can never be saved or cancelled by the user.
  const chat = chats.get(id);
  if (!chat) return deck.saveEdit(id, null);
  if (chat.draftAsk) {
    chat.draftAsk(text);
    return deck.saveEdit(id, null);
  }
  holdOutput(chat, 0);
  promptPanel(chat, text);
});

deck.onOpen((_id, target) => {
  if (target === 'settings:frugal') openSettings('frugal');
});

// A workspace is saved on the chat's session once the index lists it (renderSessions).
function startChat(cwd, group, space, name = t('bar.new.label'), id = crypto.randomUUID(), tab) {
  if (cwd) return openChat({ id, cwd, name, resume: false, group, space, tab });
}

const sessionsById = (sessions) => new Map(sessions?.map((session) => [session.id, session]));

function resumeSession(session, saved = []) {
  const { id, cwd, title } = session;
  if (chats.has(id)) return activate(id);
  const sessions = sessionsById(currentIndex?.sessions);
  if (!sessions.has(id)) sessions.set(id, session);
  const history = indexedHistory(sessions, id);
  const chain = [...new Set(saved.filter((earlier) => earlier !== id))];
  openChat({ id, cwd, name: title, resume: true, chain: history?.length >= chain.length ? history : chain });
  if (history) return;

  const chat = chats.get(id);
  if (!currentIndex) {
    chat.awaitingHistory = true;
    return;
  }
  const savedChain = chat.chain;
  deck.getAllSessions().then((all) => {
    if (chats.get(id) !== chat || chat.chain !== savedChain) return;
    const chain = indexedHistory(sessionsById(all), id);
    if (chain?.length > (savedChain?.length ?? 0)) updateHistory(chat, chain);
  }).catch((error) => deck.debugLog('history', `${id}: could not read chain: ${error}`));
}

function reconcileHistory(chat, sessions) {
  const session = sessions.get(chat.id);
  if (session && chat.detach) {
    rulesRoots.add(chat.id);
    deck.chainRulesRoot(chat.id).then(loadExtChains);
    delete chat.detach;
  }
  if (chat.linkFrom && session && !chat.linking && (sessions.has(chat.linkFrom) || session.parentId === chat.linkFrom)) {
    chat.linking = true;
    Promise.resolve(deck.link(chat.id, chat.linkFrom)).catch((error) => {
      delete chat.linking;
      deck.debugLog('chat', `Could not link ${chat.id} to ${chat.linkFrom}: ${error}`);
    });
  }
  if (chat.linking && session?.parentId === chat.linkFrom) {
    delete chat.linkFrom;
    delete chat.linking;
  }
  const parent = chat.linkFrom;
  const chain = indexedHistory(sessions, parent ?? chat.id);
  if (!chain) return false;
  if (parent) chain.push(parent);
  if (!parent || chain.length >= (chat.chain?.length ?? 0)) updateHistory(chat, chain.filter((id) => id !== chat.id));
  delete chat.awaitingHistory;
  return true;
}

function refreshHistories(index, open = [...chats.values()]) {
  if (!index) return;
  const sessions = sessionsById(index.sessions);
  const missing = open.filter((chat) => (chat.awaitingHistory || chat.linkFrom || sessions.has(chat.id)) && !reconcileHistory(chat, sessions));
  if (!missing.length) return;
  deck.getAllSessions().then((all) => {
    if (currentIndex !== index) return;
    const sessions = sessionsById(all);
    for (const chat of missing) {
      if (chats.get(chat.id) === chat && !reconcileHistory(chat, sessions) && !index.indexing) delete chat.awaitingHistory;
    }
  }).catch((error) => deck.debugLog('history', `Could not refresh chats: ${error}`));
}

const accountDialog = $('account-dialog');
const accountForm = $('account-form');
const accountSteps = $('account-timeline');
const accountDetails = $('account-details');
const accountPrimary = $('account-primary');
const accountTimeout = 10 * 60 * 1000;
let accountAdd = null;
let accountOpener = null;
const accountPicker = modelPicker($('account-models-field'));

const accountActive = (run) => accountDialog.open && accountAdd === run && run.busy;
const accountBody = (index) => accountSteps.children[index].querySelector('.stp__body');

function accountStep(index, state, meta) {
  const set = (step, value) => {
    step.dataset.state = value;
    step.setAttribute('aria-label', t('common.label-value', {
      label: step.querySelector('.stp__t').textContent, value: t(`account.steps.state.${value}`),
    }));
  };
  const step = accountSteps.children[index];
  set(step, state);
  if (meta !== undefined) step.querySelector('.stp__m').textContent = meta;
  for (const other of [...accountSteps.children].slice(0, index)) {
    if (['running', 'waiting'].includes(other.dataset.state)) set(other, 'done');
  }
  if (index === 3 && state === 'done') {
    for (const other of accountSteps.children) other.querySelector('.stp__body').replaceChildren();
  }
}

function accountTimeline(kind) {
  const third = { claude: 'paste-code', codex: 'authorize', grok: 'enter-code',
    antigravity: 'authorize-google', opencode: 'paste-key' };
  const labels = ['account.steps.install', kind === 'opencode' ? 'account.sgn.choose-provider' : 'account.sgn.browser',
    `account.sgn.${third[kind] ?? 'authorize'}`, 'account.sgn.verify'];
  accountSteps.replaceChildren(...labels.map((label) => {
    const step = node('li', 'stp');
    step.innerHTML = `<span class="stp__dot"><svg class="icon i-ok" aria-hidden="true"><use href="#i-check"/></svg><svg class="icon i-bad" aria-hidden="true"><use href="#i-x"/></svg><svg class="icon i-skip" aria-hidden="true"><use href="#i-minus"/></svg></span><div><div class="stp__row"><span class="stp__t"></span><span class="stp__m"></span></div><div class="stp__body"></div></div>`;
    step.querySelector('.stp__t').textContent = t(label);
    return step;
  }));
  labels.forEach((_, i) => accountStep(i, 'pending'));
  if (kind === 'claude') accountStep(2, 'pending', t('account.sgn.code-optional'));
}

// OpenRouter signs in through the browser and Deck gets its key from there; every other API key is typed in, whichever provider it is for.
const accountOAuth = () => $('account-kind').value === 'openrouter';

function accountFields() {
  if (accountDialog.dataset.view !== 'form') return;
  const choice = $('account-kind').value;
  const oauth = accountOAuth();
  const kind = oauth ? 'api' : choice;
  const locked = Boolean(accountAdd?.busy || accountAdd?.registered);
  const api = kind === 'api';
  if (oauth) $('account-provider').value = 'openrouter';
  const change = Boolean(keyChange);
  const provider = keyChange?.provider ?? $('account-provider').value;
  const higgs = api && !oauth && provider === HIGGSFIELD;
  // A fixed provider asks only for the key (and model): its name and no spend limit are filled in.
  const fixed = oauth || (api && Object.hasOwn(KEY_PAGES, provider)) || higgs;
  const keyed = api && !oauth;
  for (const input of $('account-detail').querySelectorAll('input, select')) input.disabled = locked;
  $('account-models-field').hidden = kind !== 'opencode';
  accountPicker.setDisabled(locked || kind !== 'opencode');
  if (kind === 'opencode') accountPicker.start();
  $('account-paid-field').hidden = kind !== 'antigravity';
  $('account-agy-hint').hidden = kind !== 'antigravity';
  $('account-paid').disabled = locked || kind !== 'antigravity';
  apiPaidField();
  $('account-key-field').hidden = !keyed;
  $('account-provider-field').hidden = !keyed || change;
  $('account-spend-field').hidden = !keyed || fixed || change;
  $('account-name').closest('label').hidden = fixed || change;
  $('account-name').required = !fixed && !change;
  $('account-key-where').hidden = !keyed || !fixed || higgs;
  $('account-higgs-hint').hidden = !higgs;
  if (keyed && fixed && !higgs) {
    const link = $('account-key-where').querySelector('a');
    link.href = link.textContent = KEY_PAGES[provider];
  }
  for (const id of ['account-key', 'account-provider', 'account-spend', 'account-period']) $(id).disabled = locked || !keyed || (change && id !== 'account-key');
  $('account-provider').required = keyed && !change;
  $('account-key').required = keyed && !accountAdd?.registered;
  if (!keyed) $('account-key').value = '';
  if (!api || change) $('account-providers-state').hidden = true;
  else if (accountProviders) providersStatus();
  else loadProviders();
  if (oauth) fillModels();
  const hasModels = $('account-api-model').options.length > 0;
  const providersReady = Boolean(accountProviders?.list || accountProviders?.error);
  const showModelSelect = api && hasModels && !higgs && !change;
  const showModelText = api && !hasModels && providersReady && !higgs && !change;
  $('account-api-model-field').hidden = !showModelSelect;
  $('account-api-model').disabled = locked || !showModelSelect;
  $('account-api-model').required = showModelSelect;
  $('account-api-model-text-field').hidden = !showModelText;
  $('account-api-model-text').disabled = locked || !showModelText;
  $('account-api-model-text').required = showModelText;
  $('account-back').hidden = accountDialog.dataset.view !== 'form' || locked || change || $('account-kind').value === 'api';
  $('account-submit').disabled = Boolean(accountAdd?.busy) || (api && !accountAdd?.registered && !showModelSelect && !showModelText && !higgs && !change);
}

// API providers load once per dialog open and stay in memory until it closes.
let accountProviders = null;

function providersStatus() {
  const { list, error } = accountProviders;
  const found = accountOAuth() ? list?.some((provider) => provider.id === 'openrouter') : list?.length;
  drawState($('account-providers-state'), error || (!list ? t('common.loading') : found ? '' : t('account.providers.empty')), Boolean(error));
}

async function loadProviders() {
  const state = accountProviders = { list: null, error: '' };
  providersStatus();
  try {
    const result = await deck.accountCli(['providers']);
    if (!Array.isArray(result?.providers)) throw new Error(t('account.error.update'));
    state.list = result.providers;
  } catch (error) {
    state.error = t('account.providers.error', { error: error?.message ?? String(error) });
  }
  if (accountProviders !== state) return;
  $('account-provider').replaceChildren(...(state.list ?? []).map((provider) => Object.assign(node('option', '', provider.name), { value: provider.id })),
    Object.assign(node('option', '', 'Higgsfield'), { value: HIGGSFIELD }));
  guessProvider();
  fillModels();
  accountFields();
}

$('account-providers-state').querySelector('button').onclick = loadProviders;

// A key's prefix picks its provider; the user can still change it.
const KEY_PREFIXES = [['sk-ant-', 'anthropic'], ['sk-or-', 'openrouter'], ['xai-', 'xai'], ['AIza', 'google'], ['gsk_', 'groq'], ['pplx-', 'perplexity'],
  ['hf_', 'huggingface'], ['csk-', 'cerebras'], ['fw_', 'fireworks-ai'], ['nvapi-', 'nvidia'], ['sk-', 'openai']];

function guessProvider() {
  if (accountOAuth() || keyChange || $('account-provider').value === HIGGSFIELD) return;
  const key = $('account-key').value.trim();
  const id = KEY_PREFIXES.find(([prefix]) => key.startsWith(prefix))?.[1];
  const select = $('account-provider');
  // DeepSeek keys also start with sk-, so that prefix never replaces a DeepSeek pick.
  if (!id || id === select.value || (id === 'openai' && select.value === 'deepseek') || ![...select.options].some((option) => option.value === id)) return;
  select.value = id;
  fillModels();
}

const modelLabel = (model) => (model.input == null || model.output == null ? model.name
  : t('account.model.price', { name: model.name, input: usd.format(model.input), output: usd.format(model.output) }));

function fillModels() {
  const provider = accountProviders?.list?.find((entry) => entry.id === $('account-provider').value);
  const models = provider?.models ?? [];
  const select = $('account-api-model');
  const fallback = (provider?.id === 'openrouter' ? models.find((model) => model.id.endsWith(':free')) : null) ?? models[0];
  // The user's pick survives a redraw of the same provider; otherwise the first model (or first :free for OpenRouter) is preselected.
  const keep = select.dataset.provider === provider?.id && models.some((model) => model.id === select.value) ? select.value : fallback?.id ?? '';
  select.replaceChildren(...models.map((model) => Object.assign(node('option', '', modelLabel(model)), { value: model.id })));
  select.value = keep;
  select.dataset.provider = provider?.id ?? '';
  apiPaidField();
}

// Google trains on free-tier API traffic, so its keys say whether billing is on.
function apiPaidField() {
  const google = $('account-kind').value === 'api' && $('account-provider').value === 'google';
  $('account-api-paid-field').hidden = !google;
  $('account-api-paid-hint').hidden = !google;
  $('account-api-paid').disabled = !google || Boolean(accountAdd?.busy || accountAdd?.registered);
}

$('account-key').oninput = () => {
  guessProvider();
  accountFields();
};
$('account-provider').addEventListener('change', () => {
  $('account-api-model-text').value = '';
  fillModels();
});
// Step one lists the account types; picking one shows its form in the same dialog, and Back returns to the list.
const accountTypes = $('account-types');
for (const [kind, name] of ACCOUNT_KINDS) {
  // Keys are added from Providers > API keys (Add key…), not from here.
  if (keyListed({ kind })) continue;
  const option = node('button', 'acct-type');
  option.type = 'button';
  option.dataset.kind = kind;
  const tile = node('span', `ent__tile k-${kind}`);
  tile.append(kindIcon(kind));
  const text = node('span', 'ent__text');
  text.append(node('span', 'ent__name', name), node('span', 'ent__sub', t(`account.type.${kind}`)));
  const more = icon('chevron');
  more.classList.add('icon--sm');
  option.append(tile, text, more);
  option.onclick = () => pickAccountKind(kind);
  accountTypes.append(option);
}

function accountView(view) {
  const form = view === 'form';
  accountDialog.dataset.view = view;
  accountTypes.hidden = view !== 'type';
  $('account-sign-in').hidden = accountPrimary.hidden = $('account-mark').hidden = view !== 'sign-in';
  $('account-title').textContent = t('account.title');
  $('account-detail').hidden = !form;
  $('account-submit').hidden = !form;
  // Add key… opens on its form: it has no list to go back to.
  $('account-back').hidden = !form || $('account-kind').value === 'api';
  $('account-sub').textContent = form ? kindName($('account-kind').value) : t('account.type.intro');
}

// A key or spend limit typed for one kind never goes to another, and the generic list starts from its own default.
function pickAccountKind(kind) {
  $('account-kind').value = kind;
  $('account-error').hidden = true;
  $('account-key').value = '';
  $('account-spend').value = '';
  $('account-api-model-text').value = '';
  $('account-provider').selectedIndex = 0;
  fillModels();
  accountView('form');
  accountFields();
  (kind === 'openrouter' ? $('account-back') : $('account-name')).focus();
}

$('account-back').onclick = () => {
  const kind = $('account-kind').value;
  $('account-error').hidden = true;
  accountView('type');
  accountTypes.querySelector(`[data-kind="${kind}"]`).focus();
};
$('account-key-where').querySelector('a').onclick = (event) => {
  event.preventDefault();
  openLink(event.currentTarget.href);
};

// Change key… opens the API key form for one account with its provider fixed and the key field empty; only the stored key is replaced.
let keyChange = null;
function changeKey(account, opener) {
  if (accountDialog.open) return;
  addAccount();
  accountOpener = opener;
  keyChange = { id: account.id, name: account.name, provider: account.kind === HIGGSFIELD ? HIGGSFIELD : account.provider ?? account.kind };
  pickAccountKind('api');
  $('account-title').textContent = t('account.key.change-title', { name: account.name });
  $('account-sub').textContent = kindName(account.kind === 'api' ? account.provider : account.kind);
  $('account-submit').textContent = t('account.key.save');
  $('account-key').focus();
}

async function saveKey() {
  const higgs = (keyChange?.provider ?? $('account-provider').value) === HIGGSFIELD;
  const key = $('account-key').value.trim();
  const problem = !key ? 'empty' : /\s/.test(key) ? 'spaces' : higgs && !/^[^:]+:.+$/.test(key) ? 'higgsfield' : '';
  const error = $('account-error');
  error.hidden = !problem;
  error.textContent = problem ? t(`account.key.error.${problem}`) : '';
  if (problem) return;
  const submit = $('account-submit');
  submit.disabled = true;
  submit.setAttribute('aria-busy', 'true');
  const name = keyChange?.name ?? 'Higgsfield';
  try {
    await (higgs ? deck.higgsfieldSetKey(key) : deck.accountSetKey(keyChange.id, key));
  } catch (failure) {
    error.textContent = t('account.key.error.save', { error: failure?.message ?? String(failure) });
    error.hidden = false;
    return;
  } finally {
    submit.disabled = false;
    submit.removeAttribute('aria-busy');
  }
  accountDialog.close();
  setAccounts(await deck.getAccounts());
  showUndo(t('account.key.saved', { name }), null, true);
}

function addAccount() {
  if (accountDialog.open) return;
  accountOpener = document.activeElement;
  accountProviders = null;
  accountForm.reset();
  accountPicker.reset();
  $('account-provider').replaceChildren();
  $('account-api-model').replaceChildren();
  $('account-error').hidden = true;
  $('account-error').textContent = '';
  $('account-cancel').hidden = false;
  accountView('type');
  accountDialog.showModal();
  accountTypes.firstElementChild.focus();
}

function accountResult(result, json = false) {
  if (result.code !== 0) throw new Error(result.last || t('account.error.command-exit', { code: result.code }));
  if (!json) return result;
  try { return JSON.parse(result.last); }
  catch { throw new Error(t('account.error.update')); }
}

function accountSignInStatus(key, tone = '') {
  $('account-status').dataset.tone = tone;
  $('account-status-text').textContent = t(`account.sgn.${key}`);
}

function showAccountSignInTime(elapsed) {
  const seconds = Math.min(Math.floor(elapsed / 1000), accountTimeout / 1000);
  const time = $('account-clock');
  time.dateTime = `PT${seconds}S`;
  time.textContent = t('account.sgn.clock', { elapsed: `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}` });
}

function startAccountClock(run) {
  const start = Date.now();
  run.timer = setInterval(() => {
    const elapsed = Date.now() - start;
    showAccountSignInTime(elapsed);
    if (elapsed >= accountTimeout) failAccount(run, t('account.sgn.timeout-hint'), true);
  }, 1000);
}

function accountTerminalText(term) {
  const buffer = term.buffer.active;
  let text = '';
  for (let i = 0; i < buffer.length; i++) {
    const line = buffer.getLine(i);
    if (!line.isWrapped && i) text += '\n';
    text += line.translateToString(!buffer.getLine(i + 1)?.isWrapped);
  }
  return text.trimEnd();
}

async function copyAccountText(button, text, label) {
  try { await navigator.clipboard.writeText(text); }
  catch { showUndo(t('earlier.copy-failed'), null, true); return; }
  const caption = button.querySelector('span');
  const glyph = button.querySelector('use');
  button.classList.add('is-copied');
  if (caption) caption.textContent = t('info.card.copied');
  glyph.setAttribute('href', '#i-check');
  clearTimeout(button.copyTimer);
  button.copyTimer = setTimeout(() => {
    button.classList.remove('is-copied');
    if (caption) caption.textContent = label;
    glyph.setAttribute('href', '#i-copy');
  }, 1500);
}

function accountButton(key, glyph, classes = 'btn') {
  const button = node('button', classes);
  button.type = 'button';
  if (glyph) {
    const mark = icon(glyph);
    mark.classList.add('icon--sm');
    button.append(mark);
  }
  button.append(node('span', '', t(`account.sgn.${key}`)));
  return button;
}

function accountLink(run, step, hint) {
  const card = node('div', 'pull');
  card.innerHTML = '<div class="pull__url"><svg class="icon icon--sm" aria-hidden="true"><use href="#i-link"/></svg><code></code></div><div class="pull__acts"></div>';
  run.link = card.querySelector('code');
  const open = accountButton('open-link', 'external', 'btn btn--accent');
  const copy = accountButton('copy-link', 'copy');
  open.onclick = () => linkHandler.activate(null, run.link.textContent);
  copy.onclick = () => copyAccountText(copy, run.link.textContent, t('account.sgn.copy-link'));
  card.querySelector('.pull__acts').append(open, copy);
  card.append(node('p', 'stp__hint', t(`account.sgn.${hint}`)));
  accountBody(step).prepend(card);
}

function accountPrompt(run, password) {
  const row = node('div', 'mdl__add');
  const input = node('input', 'input input--mono');
  input.type = password ? 'password' : 'text';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.placeholder = t(password ? 'account.key.label' : 'account.sgn.paste-placeholder');
  input.setAttribute('aria-label', t(password ? 'account.key.label' : 'account.sgn.page-code'));
  const send = accountButton('send');
  send.disabled = true;
  input.oninput = () => { send.disabled = !input.value.trim(); };
  send.onclick = () => {
    if (!accountActive(run) || !run.pty || run.pty.exitCode != null || !input.value.trim()) return;
    deck.input(run.pty.id, `${input.value}\r`);
    input.value = '';
    input.disabled = send.disabled = true;
    accountStep(2, 'running');
    accountSignInStatus('reading');
  };
  input.onkeydown = (event) => {
    if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
      send.click();
    }
  };
  row.append(input, send);
  const body = accountBody(2);
  (password && run.link ? run.link.closest('.pull') : body).append(row);
  if (!password) body.append(node('p', 'stp__hint', t('account.sgn.paste-hint')));
  run.prompt = row;
}

function readAccountPrompt(run) {
  const text = accountTerminalText(run.term);
  const { kind } = run;
  let urlText = text;
  if (kind === 'antigravity') {
    if (!run.loginMethodSent && run.pty && /Select login method/i.test(text) && /^\s*>\s*1\.\s*Continue with Google/m.test(text)) {
      run.loginMethodSent = true;
      deck.input(run.pty.id, '\r');
    }
    urlText = text.replace(/(https:\/\/\S+)((?:\n \S+)+)/g, (_, url, rest) => url + rest.replaceAll('\n ', ''));
  }
  const current = text.slice(Math.max(text.lastIndexOf('◆'), text.lastIndexOf('◇'), 0));
  const dropMethodHint = () => { run.methodHintEl?.remove(); run.methodHintEl = null; };
  if (kind === 'opencode' && !run.methodHint && /^│\s+[●○]\s/m.test(current)) {
    run.methodHint = true;
    accountStep(2, 'waiting');
    run.methodHintEl = node('p', 'stp__hint', t('account.sgn.method-hint'));
    accountBody(2).append(run.methodHintEl);
    accountDetails.open = true;
  }
  if (!run.urlComplete) {
    const links = urlText.matchAll(/https:\/\/[^\s"'<>]+/gi);
    for (const match of links) {
      const url = match[0].replace(/[),.;!?]+$/, '');
      const host = URL.parse(url)?.hostname.replace(/\.$/, '');
      if (!host || /(?:^|\.)localhost$|^127\.|^\[::1\]$/i.test(host)) continue;
      if (!run.link) {
        if (kind === 'opencode') {
          dropMethodHint();
          const key = /\bAPI key\b/i.test(current);
          if (!key) accountSteps.children[2].querySelector('.stp__t').textContent = t('account.sgn.authorize');
          accountLink(run, 2, key ? 'key-hint' : 'browser-hint');
        }
        else {
          accountLink(run, 1, 'browser-hint');
          if (run.step === 1) {
            accountStep(1, 'waiting');
            accountSignInStatus('browser-waiting');
            if (kind === 'codex' || kind === 'antigravity') {
              run.step = 2;
              accountStep(2, 'waiting');
              accountBody(2).append(node('p', 'stp__hint', t(kind === 'codex' ? 'account.sgn.authorize-hint' : 'account.sgn.google-hint')));
            }
          }
        }
      }
      run.link.textContent = url;
      run.urlComplete = match.index + match[0].length < urlText.length;
      if (kind === 'opencode' && run.prompt) run.link.closest('.pull').append(run.prompt);
      break;
    }
  }
  const device = (kind === 'grok' || kind === 'codex' || kind === 'opencode') && [...text.matchAll(/\b[A-Z0-9]{4}-[A-Z0-9]{4,5}\b/g)]
    .find((match) => /\bcode\b/i.test(text.slice(Math.max(0, match.index - 64), match.index + match[0].length + 16)));
  if (!run.deviceCode && device) {
    run.deviceCode = node('b');
    dropMethodHint();
    run.step = 2;
    accountStep(2, 'waiting');
    accountSignInStatus('browser-waiting');
    const chip = node('div', 'code');
    const copy = accountButton('copy-code', 'copy', 'btn btn--xs');
    copy.onclick = () => copyAccountText(copy, run.deviceCode.textContent, t('account.sgn.copy-code'));
    chip.append(run.deviceCode, copy);
    accountBody(2).append(chip);
  }
  if (device && device[0].startsWith(run.deviceCode.textContent)) run.deviceCode.textContent = device[0];
  if (kind === 'opencode' && run.step === 1 && /(?:select|choose) (?:a )?provider/i.test(text)) {
    showAccountProviderMenu(run);
  }
  if (!run.prompt && ((kind === 'claude' && /Paste code here/i.test(text)) ||
      (kind === 'antigravity' && /paste the authorization code/i.test(text)) ||
      (kind === 'opencode' && /\b(?:enter|paste|provide|type)(?: your| an?| the)? API key\b|\bAPI key\s*[:>?]/i.test(current.replace(/^│\s+[●○].*$/gm, ''))))) {
    run.step = 2;
    dropMethodHint();
    accountStep(2, 'waiting');
    accountPrompt(run, kind === 'opencode');
    if (kind === 'claude' || kind === 'antigravity') accountSignInStatus('browser-waiting');
  }
}

function fitAccountTerminal() {
  const run = accountAdd;
  if (!run || !accountDialog.open || !accountDetails.open) return;
  if (!run.term.element) run.term.open($('account-terminal'));
  run.fit.fit();
  if (run.pty?.term === run.term) deck.resize(run.pty.id, run.term.cols, run.term.rows);
}

function stopAccountPty(run) {
  const pty = run.pty;
  if (!pty) return;
  run.pty = null;
  pty.input.dispose();
  if (pty.exitCode == null) deck.kill(pty.id);
  pty.finish();
  if (pty.term !== run.term) pty.term.dispose();
  if (run.prompt) {
    const input = run.prompt.querySelector('input');
    input.value = '';
    input.disabled = run.prompt.querySelector('button').disabled = true;
  }
}

async function startAccountPty(run, command, term = run.term) {
  const id = crypto.randomUUID();
  const pty = { id, term, exitCode: null, input: term.onData((data) => deck.input(id, data)) };
  pty.exited = new Promise((resolve) => { pty.finish = resolve; });
  run.pty = pty;
  const result = await deck.login({ ...command, id, cols: term.cols, rows: term.rows, name: run.name,
    accountId: run.kind === 'claude' && run.registered ? run.id : undefined });
  if (!accountActive(run)) {
    if (!result.error) deck.kill(id);
    return null;
  }
  if (result.error) throw new Error(result.error);
  return pty;
}

function showAccountProviderMenu(run) {
  if (run.menuHint) return;
  run.menuHint = true;
  accountStep(1, 'waiting');
  accountBody(1).replaceChildren(node('p', 'stp__hint', t('account.sgn.provider-hint')));
  accountDetails.open = true;
}

async function openCodeProvider(run, command) {
  const models = run.models.filter((model) => !freeModel(model));
  const provider = models[0]?.match(/^([\w.-]+)\//)?.[1];
  if (!provider || !models.every((model) => model.startsWith(`${provider}/`)) ||
      command.argv.join(' ') !== 'opencode auth login') return null;
  // Older OpenCode versions may only offer the interactive menu.
  const term = new Terminal({ cols: 120, rows: 20 });
  const pty = await startAccountPty(run, { ...command, argv: [...command.argv, '--help'] }, term);
  if (!pty) return null;
  const code = await pty.exited;
  if (!accountActive(run)) return null;
  const supported = code === 0 && /(?:^|\s)--provider\s/.test(accountTerminalText(term));
  stopAccountPty(run);
  if (!supported) return null;
  const selected = node('p', 'auto');
  const mark = icon('check');
  mark.classList.add('icon--sm');
  const [before, after] = t('account.sgn.provider-selected').split('{provider}');
  const text = node('span');
  text.append(before, node('kbd', '', provider), after);
  selected.append(mark, text);
  accountBody(1).append(selected);
  return { ...command, argv: [...command.argv, '--provider', provider] };
}

function failAccount(run, error, timedOut = false) {
  if (!accountActive(run)) return;
  run.busy = false;
  clearInterval(run.timer);
  stopAccountPty(run);
  if (timedOut && run.oauth) deck.accountOpenrouterCancel();
  accountStep(run.step, 'failed');
  accountBody(run.step).append(node('p', 'stp__warn', error));
  accountSignInStatus(timedOut ? 'timed-out' : 'failed', 'bad');
  accountDetails.open = true;
  accountPrimary.textContent = t('common.retry');
  accountPrimary.disabled = false;
}

function clearAccountAdd() {
  const run = accountAdd;
  accountAdd = null;
  if (run) {
    clearInterval(run.timer);
    if (run.oauth && run.busy) deck.accountOpenrouterCancel();
    stopAccountPty(run);
    run.term.dispose();
  }
  $('account-key').value = '';
}

accountForm.onchange = accountFields;
accountDialog.oncancel = (event) => {
  event.preventDefault();
  clearAccountAdd();
  accountDialog.close();
};
accountDialog.onclose = () => {
  if (accountDialog.open) return;
  clearAccountAdd();
  accountProviders = null;
  keyChange = null;
  $('account-submit').textContent = t('common.add');
  if (accountOpener?.checkVisibility()) accountOpener.focus();
  else if (settingsDialog.open) $('account-add').focus();
  else if ($('usage-open').checkVisibility()) $('usage-open').focus();
  accountOpener = null;
};
$('account-cancel').onclick = () => accountDialog.dispatchEvent(new Event('cancel', { cancelable: true }));
$('account-add').onclick = addAccount;
// Add key… opens the same dialog on its API key form.
$('key-add').onclick = () => {
  addAccount();
  if (accountDialog.open) pickAccountKind('api');
};
accountDetails.ontoggle = fitAccountTerminal;
$('account-copy-output').onclick = (event) => {
  event.preventDefault();
  if (accountAdd) copyAccountText(event.currentTarget, accountTerminalText(accountAdd.term));
};
accountPrimary.onclick = () => {
  const run = accountAdd;
  if (!run || run.busy) return;
  if (run.done) {
    clearAccountAdd();
    accountDialog.close();
  } else if (run.kind === 'api' && !run.oauth && !run.registered) {
    clearAccountAdd();
    accountView('form');
    accountFields();
    $('account-key').focus();
  } else {
    stopAccountPty(run);
    run.term.dispose();
    const { kind, id, name, models, oauth, registered, modelsPending, args, model, displayKind } = run;
    runAccountAdd({ kind, id, name, models, oauth, registered, modelsPending, args, model, displayKind });
  }
};

deck.onAccountCliLine((line) => {
  if (accountAdd?.busy && accountAdd.registering) accountAdd.term.writeln(line);
});
deck.onAccountLoginFinished(({ id, error }) => {
  if (accountAdd?.pty?.id === id) accountAdd.loginError = error;
});
deck.onData((id, data) => {
  const run = accountAdd;
  const pty = run?.pty;
  if (pty?.id !== id || !accountActive(run)) return;
  pty.term.write(data, () => {
    if (run.pty === pty && pty.term === run.term && accountActive(run)) readAccountPrompt(run);
  });
});
deck.onExit((id, code) => {
  const pty = accountAdd?.pty;
  if (pty?.id !== id) return;
  pty.exitCode = code;
  // Drain xterm's write queue before reading the last prompt or the help output.
  pty.term.write('', () => pty.finish(code));
});

accountForm.onsubmit = (event) => {
  event.preventDefault();
  if (accountDialog.dataset.view !== 'form') return;
  if (keyChange || ($('account-kind').value === 'api' && $('account-provider').value === HIGGSFIELD)) return saveKey();
  const oauth = accountOAuth();
  const kind = oauth ? 'api' : $('account-kind').value;
  const provider = oauth ? 'openrouter' : $('account-provider').value;
  const fixed = oauth || (kind === 'api' && Object.hasOwn(KEY_PAGES, provider));
  const taken = (value) => [...accountState.accounts, ...accountState.others].some((a) => a.id === value);
  let name = $('account-name').value.trim();
  if (fixed) {
    name = provider;
    for (let n = 2; taken(name); n++) name = `${provider}-${n}`;
  }
  const id = name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 32);
  const models = accountPicker.selected();
  const error = !id ? t('account.error.name') : taken(id) ? t('account.error.exists', { id })
    : kind === 'opencode' && !models.length ? t('account.models.required') : '';
  $('account-error').textContent = error;
  $('account-error').hidden = !error;
  if (error) return;

  const args = ['add', kind, id];
  const model = ($('account-api-model-field').hidden ? $('account-api-model-text').value : $('account-api-model').value).trim();
  if (kind === 'opencode') args.push(models[0]);
  if (kind === 'antigravity' && $('account-paid').checked) args.push('--paid');
  if (kind === 'api') {
    const amount = $('account-spend').value.trim();
    args.push(provider, model, ...(amount ? ['--limit', amount, $('account-period').value] : []));
    if (provider === 'google' && $('account-api-paid').checked) args.push('--paid');
  }
  const key = $('account-key').value.trim();
  $('account-key').value = '';
  runAccountAdd({ kind, id, name, models, oauth, args, model, displayKind: fixed ? provider : kind }, key);
};

async function runAccountAdd(run, key) {
  const { kind, id, name, oauth } = run;
  accountAdd = run;
  run.busy = true;
  run.step = 0;
  const options = termOptions();
  options.theme.foreground = token('--color-ink-2');
  run.term = new Terminal({ ...options, cols: 120, rows: 20, fontFamily: token('--font-outlier'),
    fontSize: accountTermFontSize(), lineHeight: 1.6 });
  run.fit = new FitAddon();
  run.term.loadAddon(run.fit);
  run.term.attachCustomKeyEventHandler((event) => {
    if (event.key !== 'Escape') return true;
    if (event.type === 'keydown') {
      event.preventDefault();
      accountDialog.dispatchEvent(new Event('cancel', { cancelable: true }));
    }
    return false;
  });
  accountView('sign-in');
  $('account-title').textContent = t('account.sign-in.folder', { name: kindName(run.displayKind ?? kind) });
  $('account-sub').textContent = name;
  const mark = $('account-mark');
  mark.className = `sgn__mark k-${run.displayKind ?? kind}`;
  mark.replaceChildren(kindIcon(run.displayKind ?? kind));
  accountDetails.open = false;
  $('account-command').textContent = '';
  $('account-terminal').replaceChildren();
  $('account-cancel').hidden = false;
  accountPrimary.textContent = t('account.sgn.done');
  accountPrimary.disabled = true;
  accountTimeline(kind);
  accountSignInStatus('reading');
  showAccountSignInTime(0);
  accountDialog.querySelector('.mdl__close').focus();
  try {
    if (!run.registered) {
      run.registering = true;
      accountStep(0, oauth || kind === 'api' ? 'skipped' : 'running');
      if (oauth) {
        run.step = 2;
        accountStep(1, 'done');
        accountStep(2, 'waiting');
        accountBody(2).append(node('p', 'stp__hint', t('account.openrouter.waiting')));
        accountSignInStatus('browser-waiting');
        startAccountClock(run);
      }
      if (kind === 'claude') {
        const result = await deck.installCli(kind);
        if (!accountActive(run)) return;
        accountResult(result);
        accountStep(0, 'done');
      } else {
        let pending;
        try {
          pending = oauth ? deck.accountOpenrouterSignIn(id, run.model)
            : deck.accountCli(run.args, kind === 'api' ? `${key}\n` : null);
        } finally { key = undefined; }
        const result = await pending;
        if (!accountActive(run)) return;
        const added = accountResult(result, true);
        if (added.ok !== true || added.id !== id || added.kind !== kind || typeof added.loggedIn !== 'boolean') {
          throw new Error(t('account.error.add'));
        }
        run.registered = true;
        run.loggedIn = added.loggedIn;
        run.modelsPending = kind === 'opencode';
        if (!oauth && kind !== 'api') accountStep(0, 'done');
      }
    } else accountStep(0, kind === 'api' ? 'skipped' : 'done');
    run.registering = false;
    if (run.modelsPending) {
      await deck.setAccountModels(id, run.models);
      if (!accountActive(run)) return;
      run.modelsPending = false;
    }

    let status;
    run.step = 1;
    if (oauth) accountStep(1, 'done');
    else if (kind === 'api') {
      accountStep(1, 'skipped');
      accountStep(2, 'skipped');
    } else if (run.loggedIn) {
      accountStep(1, 'skipped');
      accountStep(2, 'skipped');
    } else {
      accountStep(1, 'running');
      startAccountClock(run);
      let command = null;
      if (kind !== 'claude') {
        const result = await deck.accountCli(['login-command', id]);
        if (!accountActive(run)) return;
        command = accountResult(result, true);
      }
      if (command?.argv === null) {
        accountStep(1, 'skipped');
        accountStep(2, 'skipped');
      } else {
        if (kind !== 'claude' && (!Array.isArray(command?.argv) || !command.argv.length ||
            !command.env || typeof command.env !== 'object')) throw new Error(t('account.error.update'));
        if (kind === 'opencode') {
          const withProvider = await openCodeProvider(run, command);
          if (!accountActive(run)) return;
          if (withProvider) command = withProvider;
          else showAccountProviderMenu(run);
        }
        $('account-command').textContent = command?.argv.join(' ') ?? 'claude auth login';
        const pty = await startAccountPty(run, command);
        if (!accountActive(run)) return;
        if (kind === 'claude') {
          const code = await pty.exited;
          if (!accountActive(run)) return;
          if (code !== 0 || run.loginError) throw new Error(run.loginError || t('account.error.sign-in'));
          run.registered = true;
        } else {
          while (accountActive(run)) {
            const result = await deck.accountCli(['status', id]);
            if (!accountActive(run)) return;
            status = accountResult(result, true);
            if (status.id !== id || status.kind !== kind || typeof status.installed !== 'boolean' || typeof status.loggedIn !== 'boolean') {
              throw new Error(t('account.error.update'));
            }
            if (status.loggedIn) break;
            if (pty.exitCode != null && pty.exitCode !== 0) throw new Error(t('account.error.sign-in'));
            await new Promise((resolve) => setTimeout(resolve, 2000));
          }
        }
        if (!accountActive(run)) return;
        stopAccountPty(run);
        accountStep(1, 'done');
        if (['claude', 'grok'].includes(kind) && accountSteps.children[2].dataset.state === 'pending') accountStep(2, 'skipped');
        else accountStep(2, 'done');
      }
    }
    run.step = 3;
    accountStep(3, 'running');
    accountSignInStatus('reading');
    const state = await deck.getAccounts();
    if (!accountActive(run)) return;
    const account = (kind === 'claude' ? state.accounts : state.others).find((other) => other.id === id);
    if (!account || (kind === 'claude' && !account.signedIn)) throw new Error(t('account.error.sign-in'));
    setAccounts(state);
    loadTraining();
    clearInterval(run.timer);
    run.busy = false;
    run.done = true;
    accountStep(3, 'done', [account.email || status?.email, account.plan || status?.plan].filter(Boolean).join(' · '));
    accountSignInStatus('signed-in', 'ok');
    $('account-cancel').hidden = true;
    accountPrimary.disabled = false;
  } catch (error) {
    failAccount(run, error.message || String(error));
  }
}

async function removeDelegate(account) {
  let result;
  try { result = await deck.accountCli(['remove', account.id]); } catch (error) { return { error: String(error) }; }
  if (result.code !== 0) return { error: result.last || t('account.error.command-exit', { code: result.code }) };
  setAccounts(await deck.getAccounts());
  loadOrder();
  loadTraining();
}

function signInAccount(account, opener) {
  if (accountDialog.open) return;
  accountOpener = opener;
  accountDialog.showModal();
  runAccountAdd({ kind: account.kind ?? 'claude', id: account.id, name: account.name,
    models: account.models?.length ? account.models : [account.model ?? ''], registered: true });
}

// xterm reports a selection only on mouseup, so output during a drag would see it as stale and clear it.
let mouseHeld = false;
addEventListener('mousedown', () => (mouseHeld = true), true);
addEventListener('mouseup', () => (mouseHeld = false), true);
// WebView2 shows the browser's own menu (Back, Refresh, Print) wherever the Deck has none; Electron showed nothing. Text fields keep it for cut, copy and paste.
addEventListener('contextmenu', (event) => event.target.closest('input, textarea:not(.xterm-helper-textarea), [contenteditable="true"]') || event.preventDefault());

const accountTermFontSize = () => parseFloat(getComputedStyle(document.documentElement).fontSize) * 0.6875 * terminalScale();

// A chat's look; the MCP sign-in window shares it.
const termOptions = () => ({
  linkHandler,
  fontFamily: token('--font-term'),
  fontSize: termFontSize(),
  theme: {
    background: token('--color-paper-3'),
    foreground: token('--color-ink'),
    cursor: token('--color-ink'),
    selectionBackground: token('--color-accent-soft'),
  },
});

// xterm draws every row again when a terminal scrolls, even a hidden one, and measures each letter of a hidden row anew because its width
// reads 0. That kept a core busy with each chat working in a background tab, so a hidden terminal waits until it shows.
function pauseHiddenDraws(term) {
  const { _renderService: render, _selectionService: selection } = term._core;
  const { handleSelectionChanged: draw, _handleIntersectionChange: seen } = render;
  let waiting = false;
  render.handleSelectionChanged = (...range) => {
    waiting = render._isPaused;
    if (!waiting) draw.apply(render, range);
  };
  render._handleIntersectionChange = (entry) => {
    seen.call(render, entry);
    if (waiting && !render._isPaused) selection.refresh();
  };
}

// The Deck's zoom is CSS zoom: pointer positions come in zoomed px, while xterm divides them by unzoomed cells and would pick another row.
function zoomMouse(term) {
  const { _mouseService: mouse, _selectionService: selection, screenElement } = term._core;
  const unzoom = ({ clientX, clientY }, element) => {
    const zoom = element.currentCSSZoom || 1;
    const { left, top } = element.getBoundingClientRect();
    return { clientX: left + (clientX - left) / zoom, clientY: top + (clientY - top) / zoom };
  };
  for (const name of ['getCoords', 'getMouseReportCoords']) {
    const read = mouse[name];
    mouse[name] = (event, element, ...rest) => read.call(mouse, unzoom(event, element), element, ...rest);
  }
  const scroll = selection._getMouseEventScrollAmount;
  selection._getMouseEventScrollAmount = (event) => scroll.call(selection, unzoom(event, screenElement));
}

// chain: the sessions this chat went through before, oldest first. It shows them above its terminal, in a scrolling shell the terminal keeps its full height in.
// linkFrom: a handoff's parent, saved once the new session is indexed.
// detach: a handoff that leaves the chain's own rules behind, recorded as a rules root once indexed so its rules chain starts fresh; its parent link stays.
// tab: the tab element a handoff reuses, so no second tab appears.
async function openChat({ id, cwd, name, resume, group, space, handoff, chain, linkFrom, detach, showHistory = true, tab }) {
  // A handoff in the same tab turns the finished chat into history first: a sweep and a notice, then the view chosen in Settings.
  const finished = handoff && showHistory && tab ? chats.get(handoff.from) : null;
  const snapshot = finished && handoffHistory() === 'current' ? terminalSnapshot(finished) : '';
  if (finished) await convertToHistory(finished);
  const el = document.createElement('div');
  el.className = 'term';
  const shell = showHistory && chain?.length ? node('div', 'chat-scroll') : null;
  shell?.append(el);
  $('term-area').append(shell ?? el);
  const options = termOptions();
  const term = new Terminal({ scrollback: 10000, ...options });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(el);
  pauseHiddenDraws(term);
  zoomMouse(term);

  const chat = { id, cwd, name, el, root: shell ?? el, shell, chain: chain?.length ? chain : null, linkFrom, detach, showHistory, term, fit, state: 'starting', trustUntil: null, status: null, busy: false, inputAt: 0, messaged: Boolean(resume || handoff), pendingSpace: space, group, tab, pinned: tab?.classList.contains('is-pinned') };
  chats.set(id, chat);
  pendingRestore?.pending.delete(id);
  if (tab) {
    tab.chat = chat;
    tab.querySelector('.tab__open').firstElementChild.replaceWith(tabStatusIcon(null));
  }
  if (shell) showEarlier(chat, snapshot);
  activate(id);
  // The new terminal opens below the history, sliding down into place.
  if (finished && motionAllowed()) {
    const nudge = parseFloat(token('--nudge')) || 4;
    el.animate([{ opacity: 0, translate: `0 ${-12 * nudge}px` }, { opacity: 1, translate: '0 0' }], { duration: parseFloat(token('--dur-tree')) || 0, easing: token('--ease-out') });
  }
  chat.cols = term.cols;
  chat.rows = term.rows;
  term.onData((data) => {
    chat.inputAt = Date.now();
    if (data === '\r' && holdForCap(chat)) return;
    if (data === '\x07') holdOutput(chat); // Ctrl+G: Claude Code clears the screen before it opens $VISUAL.
    deck.input(id, data);
  });
  // xterm keeps a selection over cells that Claude Code redraws; it goes once the text under it changes.
  term.onSelectionChange(() => (chat.selected = term.getSelection()));
  term.onWriteParsed(() => {
    if (!mouseHeld && term.hasSelection() && term.getSelection() !== chat.selected) term.clearSelection();
  });
  term.onTitleChange((title) => onTitle(chat, title));
  term.attachCustomKeyEventHandler((event) => handleTerminalKey(chat, event));
  term.registerLinkProvider(linkProvider(chat));
  makeDock(chat);
  drawLive(chat);

  const size = { id, cols: term.cols, rows: term.rows };
  chat.bypassOn = chatBypass(chat, handoff);
  chat.adminOn = await confirmAdmin(chat.bypassOn, chatAdmin(chat, handoff));
  if (chats.get(id) !== chat) return { error: t('error.chat-closed-before-start') };
  const result = await (handoff ? deck.continueIn({ ...size, ...handoff, bypass: chat.bypassOn, admin: chat.adminOn })
    : deck.start({ ...size, cwd, resume, group, space: chat.pendingSpace, bypass: chat.bypassOn, admin: chat.adminOn, frugal: !resume && startsWithFrugal(), model: defaultModel(), effort: defaultEffort() }));
  if (chats.get(id) !== chat) {
    if (result.ok && !chats.has(id)) deck.kill(id);
    return { error: t('error.chat-closed-before-start') };
  }
  if (result.error) {
    chat.state = 'error';
    chat.error = result.error;
  } else catchUpSize(chat, size);
  chat.account = result.account;
  checkCap(chat);
  chat.claudeVersion = result.claudeVersion;
  // A handoff block starts Frugale mode in the new chat.
  chat.frugal = Boolean(handoff) || result.frugal === true;
  render();
  if (handoff && !tab && !result.error) enterTab(chat);
  const pending = resume && !result.error && pendingHandoffs()[id];
  if (pending) {
    deck.debugLog('handoff', `${id}: pending handoff offered again`);
    offerHandoff(id, pending);
  }
  return result;
}

// From this context size on, every turn re-sends enough that a fresh session is worth starting unasked.
const HANDOFF_AUTO_TOKENS = 150000;
// The plugin's own threshold, or its default while the list is missing or not read yet.
const handoffTokens = () => frugalItem(frugalSettingsData, 'handoff.tokens', 'number')?.value ?? HANDOFF_AUTO_TOKENS;
const handoffAuto = () => localStorage.getItem('handoffAuto') !== 'false';
const handoffDelay = () => {
  const seconds = Number(localStorage.getItem('handoffDelay') ?? 10);
  return Number.isInteger(seconds) && seconds >= 0 && seconds <= 600 ? seconds : 10;
};
const handoffNotes = () => localStorage.getItem('handoffNote') !== 'false';
// Where a handoff's new chat goes: the old chat's tab with its earlier sessions above it, the old tab's place, or a tab of its own.
const HANDOFF_MODES = ['same', 'replace', 'new'];
const handoffMode = () => HANDOFF_MODES.find((mode) => mode === localStorage.getItem('handoffMode')) ?? 'same';
// What the finished chat shows above the new terminal in the same tab: its terminal as it was, or the saved transcript.
const HANDOFF_HISTORY = ['current', 'compact'];
const handoffHistory = () => HANDOFF_HISTORY.find((view) => view === localStorage.getItem('handoffHistory')) ?? 'current';
const motionAllowed = () => !matchMedia('(prefers-reduced-motion: reduce)').matches;
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
// A handoff not yet answered outlives a Deck restart: its chat offers it again when it resumes.
const pendingHandoffs = () => {
  try { return JSON.parse(localStorage.getItem('pendingHandoffs') || '{}'); } catch { return {}; }
};
function savePendingHandoff(id, handoff) {
  const all = pendingHandoffs();
  if (handoff) all[id] = handoff;
  else delete all[id];
  localStorage.setItem('pendingHandoffs', JSON.stringify(all)); // frugal: a chat closed for good keeps its entry; prune by age if the list grows
}

function stopCountdown(chat) {
  if (!chat.handoff?.timer) return;
  clearInterval(chat.handoff.timer);
  chat.handoff.timer = null;
}

// Counts down only while its chat is on screen, so it never opens a tab over another chat.
function startCountdown(chat) {
  chat.handoff.paused = false;
  chat.handoff.timer = setInterval(() => {
    if (activeId !== chat.id) {
      if (!chat.handoff.waiting) deck.debugLog('handoff', `${chat.id}: countdown waits, its chat is not on screen`);
      chat.handoff.waiting = true;
      return;
    }
    chat.handoff.waiting = false;
    chat.handoff.left -= 1;
    if (chat.handoff.left > 0) drawHandoff();
    else continueHandoff(chat);
  }, 1000);
}

// Typing in the handoff pauses its countdown; Save and wait resumes it.
function pauseCountdown() {
  const chat = chats.get(activeId);
  if (!chat?.handoff?.timer) return;
  stopCountdown(chat);
  chat.handoff.paused = true;
  drawHandoff();
}

function drawHandoff() {
  const chat = chats.get(activeId);
  const handoff = chat?.handoff?.converting ? null : chat?.handoff;
  // A due handoff whose chat still has running tasks: the plugin holds the notice, so only the wait shows.
  const wait = !chat?.handoff && chat?.handoffWait ? chat.handoffWait : null;
  $('handoff').hidden = !handoff && !wait;
  $('handoff').classList.toggle('is-waiting', Boolean(wait));
  drawHandoffWait(wait);
  if (!handoff) return;
  $('handoff-title').textContent = t('handoff.title');
  // The prompt is read only, as in deck.html; what to add goes in the note.
  const text = $('handoff-text');
  if (text.textContent !== handoff.prompt) text.textContent = handoff.prompt;
  $('handoff-continue').textContent = t(handoffMode() === 'new' ? 'handoff.continue.label' : 'handoff.continue.same');
  const note = $('handoff-note');
  note.parentElement.hidden = !handoffNotes();
  if (document.activeElement !== note) note.value = handoff.note;
  drawHandoffFiles(handoffNotes() ? handoff.files : []);
  const size = tp('handoff.context', handoff.tokens, { count: compact.format(handoff.tokens) });
  const counting = handoff.timer || handoff.paused;
  $('handoff-status').textContent = handoff.timer ? tp('handoff.countdown', Math.max(handoff.left, 0), { size }) : handoff.paused ? t('handoff.paused', { size }) : size;
  const stop = $('handoff-stop');
  stop.textContent = counting ? t('common.cancel') : t('undo.dismiss.label');
  stop.dataset.tip = counting ? t('handoff.stop.tip') : t('handoff.dismiss.tip');
  $('handoff-save').hidden = !handoff.paused;
  drawHandoffRules(handoff);
  $('handoff').classList.toggle('is-paused', Boolean(handoff.paused));
  const bar = $('handoff-bar');
  bar.hidden = !counting;
  // The bar runs one second ahead of the text, so it empties as the count ends; paused, it holds.
  if (counting) bar.style.setProperty('--handoff-left', Math.max(handoff.left - 1, 0) / (handoff.total || 1));
}

// The chat's own rules, when it has any, can go with the new chat or stay behind; the box asks, on by default.
function drawHandoffWait(wait) {
  $('handoff-wait').hidden = !wait;
  if (!wait) return;
  $('handoff-title').textContent = t('handoff.waiting.title');
  $('handoff-status').textContent = '';
  $('handoff-wait-text').textContent = tp('handoff.wait', wait.waiting);
  const ids = $('handoff-wait-tasks');
  ids.hidden = !wait.tasks.length;
  ids.replaceChildren(...wait.tasks.map((id) => {
    const link = node('button', 'chip', id);
    link.type = 'button';
    link.dataset.tip = t('handoff.task.tip', { id });
    link.onclick = () => showTask(activeId, id);
    const item = node('li');
    item.append(link);
    return item;
  }));
}

// The plugin writes ~/.frugale/plugin/handoff/<chat>.json while a handoff waits for running tasks, and deletes it when the notice goes out.
let handoffWaitSignature = '';
async function pollHandoffWaiting() {
  if (document.hidden || !chats.size || !deck.handoffWaiting) return;
  let waiting;
  try {
    waiting = await deck.handoffWaiting();
  } catch {
    return;
  }
  if (!Array.isArray(waiting)) return;
  const signature = JSON.stringify(waiting);
  if (signature === handoffWaitSignature) return;
  handoffWaitSignature = signature;
  const bySession = new Map(waiting.map((entry) => [entry.session, entry]));
  for (const chat of chats.values()) chat.handoffWait = bySession.get(chat.id) ?? null;
  drawHandoff();
}
setInterval(pollHandoffWaiting, 3000);

async function loadHandoffRules(chat, handoff) {
  try {
    const place = chatPlace(chat);
    const data = await deck.chatRules({ id: rulesSession(chat), folder: chat.cwd, group: place.group, space: place.space });
    if (chat.handoff !== handoff || !hasRules(data.diff)) return;
    handoff.rules = { carry: true, diff: data.diff, source: rulesSource(place) };
    drawHandoff();
  } catch (error) {
    deck.debugLog('handoff', `${chat.id}: rules not read: ${error}`);
  }
}

const ruleLabel = (id) => (id.includes('@') ? id.split('@')[0] : mcpLabel(id));
function drawHandoffRules({ rules }) {
  $('handoff-rules-row').hidden = !rules;
  if (!rules) return;
  const { diff, source, carry } = rules;
  const summary = [...diff.mcpOn, ...diff.pluginsOn].map((id) => t('rules.summary.added', { name: ruleLabel(id) }))
    .concat([...diff.mcpOff, ...diff.pluginsOff].map((id) => t('rules.summary.off', { name: ruleLabel(id) })));
  $('handoff-rules').checked = carry;
  $('handoff-rules-hint').textContent = carry ? summary.join(', ') : t(`handoff.rules.off.${source.type}`, { name: source.name });
}

function drawHandoffFiles(files) {
  const list = $('handoff-files');
  list.hidden = !files.length;
  const key = JSON.stringify(files);
  if (list.dataset.files === key) return; // The countdown redraws every second; the chips stay as they are.
  list.dataset.files = key;
  const thumbs = new Map();
  list.replaceChildren(...files.map((file) => attachItem(file, thumbs, () => {
    const handoff = chats.get(activeId)?.handoff;
    if (!handoff) return;
    pauseCountdown();
    handoff.files = handoff.files.filter((other) => other !== file);
    drawHandoff();
    $('handoff-note').focus();
  })));
}

// The handoff is the one the files were meant for: a file dialog or a paste can end after another replaced it.
function addHandoffFiles(handoff, paths) {
  if (!handoff || !paths.length) return;
  handoff.files = [...new Set([...handoff.files, ...paths])];
  drawHandoff();
}

async function continueHandoff(chat) {
  stopCountdown(chat);
  if (chat.handoff.starting) return;
  chat.handoff.starting = true;
  const { note, instant } = chat.handoff;
  // The new chat gets its prompt as an argument, not a paste, so files go as the prompt editor's @"path" mentions.
  const extra = [note.trim(), ...chat.handoff.files.map(mentionOf)].filter(Boolean).join(' ');
  const prompt = extra ? t('handoff.prompt-note', { prompt: chat.handoff.prompt.trimEnd(), note: extra }) : chat.handoff.prompt;
  const mode = handoffMode();
  const id = crypto.randomUUID();
  const leave = chat.handoff.rules?.carry === false;
  const chain = [...(chat.chain ?? []), chat.id];
  // Except in mode new, the new chat runs in this chat's tab element: no second tab is added.
  const tab = mode === 'new' ? undefined : chat.tab;
  const result = await openChat({ id, cwd: chat.cwd, name: t('bar.new.label'), handoff: { from: chat.id, accountId: chat.account, prompt, rules: !leave }, chain, linkFrom: chat.id, detach: leave, showHistory: mode === 'same', tab });
  deck.debugLog('handoff', `${chat.id}: new session ${result.error ? `failed: ${result.error}` : 'started'}, mode ${mode}`);
  // A failed start keeps the prompt, so nothing typed into it is lost.
  if (!result.error) {
    chat.handoff = null;
    savePendingHandoff(chat.id, null);
    if (tab) await closeChat(chat.id, true); // The handoff came from this chat: no close confirmation.
    const next = chats.get(id);
    if (next) refreshHistories(currentIndex, [next]);
  }
  else {
    if (chat.handoff) {
      chat.handoff.starting = false;
      chat.handoff.converting = false;
    }
    if (tab) {
      tab.chat = chat;
      tab.querySelector('.tab__open').firstElementChild.replaceWith(tabStatusIcon(chat.status));
      chat.error = result.error;
      setTimeout(() => {
        if (chat.error !== result.error) return;
        chat.error = null;
        render();
      }, 5000);
      await closeChat(id, true);
      activate(chat.id);
    }
  }
  render();
  if (!result.error && instant && localStorage.getItem('handoffInstantShown') !== 'true') {
    localStorage.setItem('handoffInstantShown', 'true');
    if (await askConfirm(t('handoff.instant.title'), t('handoff.instant.text'), t('handoff.instant.settings'))) openSettings('handoff');
  }
}

deck.onHandoff(offerHandoff);
async function offerHandoff(id, { prompt, tokens }) {
  const chat = chats.get(id);
  if (!chat) {
    deck.debugLog('handoff', `${id}: no tab for this chat, handoff dropped`);
    return;
  }
  savePendingHandoff(id, { prompt, tokens });
  chat.handoffWait = null; // The notice went out: nothing is held back any more.
  if (!frugalSettingsData && !frugalSettingsError) {
    await loadFrugalSettings();
    if (chats.get(id) !== chat) return;
  }
  if (chat.handoff) stopCountdown(chat);
  const delay = handoffDelay();
  const from = handoffTokens();
  const auto = handoffAuto() && tokens >= from;
  deck.debugLog('handoff', `${id}: ${tokens} tokens, auto ${auto} (setting ${handoffAuto()}, from ${from}), delay ${delay} s, on screen ${activeId === id}`);
  chat.handoff = { prompt, note: '', files: [], tokens, left: delay, total: delay, timer: null, paused: false, instant: auto && delay === 0, rules: null };
  loadHandoffRules(chat, chat.handoff);
  if (auto && delay === 0 && activeId === id) {
    continueHandoff(chat);
    return;
  }
  if (auto) startCountdown(chat);
  drawHandoff();
}

$('handoff-rules').addEventListener('focus', pauseCountdown);
$('handoff-rules').onchange = (event) => {
  const handoff = chats.get(activeId)?.handoff;
  if (!handoff?.rules) return;
  handoff.rules.carry = event.target.checked;
  drawHandoff();
};
$('handoff-note').addEventListener('focus', pauseCountdown);
$('handoff-note').addEventListener('input', (event) => {
  const chat = chats.get(activeId);
  if (chat?.handoff) chat.handoff.note = event.target.value;
});
$('handoff-attach').onclick = () => {
  const handoff = chats.get(activeId)?.handoff;
  if (!handoff) return;
  pauseCountdown(); // Before the file dialog, so the count cannot end behind it.
  deck.pickFiles().then((files) => addHandoffFiles(handoff, files));
};
$('handoff-note').addEventListener('paste', async (event) => {
  const handoff = chats.get(activeId)?.handoff;
  const paths = pastedPaths(event);
  if (!paths) return;
  pauseCountdown();
  addHandoffFiles(handoff, await paths);
});
acceptDrop($('handoff'), (paths) => {
  pauseCountdown();
  addHandoffFiles(chats.get(activeId)?.handoff, paths);
}, () => handoffNotes() && Boolean(chats.get(activeId)?.handoff));
$('handoff-stop').onclick = () => {
  const chat = chats.get(activeId);
  if (!chat?.handoff) return;
  if (chat.handoff.timer || chat.handoff.paused) {
    stopCountdown(chat);
    chat.handoff.paused = false;
  } else {
    chat.handoff = null;
    savePendingHandoff(chat.id, null);
  }
  drawHandoff();
};
$('handoff-save').onclick = () => {
  const chat = chats.get(activeId);
  if (!chat?.handoff?.paused) return;
  startCountdown(chat);
  drawHandoff();
};
$('handoff-continue').onclick = () => {
  const chat = chats.get(activeId);
  if (chat?.handoff?.prompt.trim()) continueHandoff(chat);
};

// The prompt comes before anything else, so a resumed transcript later on is never read as one.
const TRUST_PROMPT_MS = 15000;
const alwaysTrusts = () => localStorage.getItem('alwaysTrust') === 'true';

function answerTrustPrompt(chat, listening = false) {
  clearTimeout(chat.trustTimer);
  const now = performance.now();
  if (listening) {
    if (chat.dead || chat.stopping) return;
  } else {
    if (chats.get(chat.id) !== chat || chat.state === 'exited' || !alwaysTrusts()) return;
    // Counted from the first output, so a slow start (UAC, a busy machine) still gets its answer.
    chat.trustUntil ??= now + TRUST_PROMPT_MS;
    if (now > chat.trustUntil) return;
  }
  const key = terminalTrustPromptKey(chat.term);
  const { state, send } = nextTrustAnswer(chat.trustAnswer ?? {}, key, now);
  chat.trustAnswer = state;
  if (send) deck.input(chat.id, send);
  if (key) chat.trustTimer = setTimeout(() => answerTrustPrompt(chat, listening), 100);
}

// A shortcut is a combo like "Ctrl+Shift+K". The Settings > Shortcuts rows record it; the handlers below compare against it.
const ZOOM_SHORTCUTS = {
  'zoom-deck-in': 'Ctrl+Plus', 'zoom-deck-out': 'Ctrl+-', 'zoom-deck-reset': 'Ctrl+0',
  'zoom-terminal-in': 'Ctrl+Shift+Plus', 'zoom-terminal-out': 'Ctrl+Shift+-', 'zoom-terminal-reset': 'Ctrl+Shift+0',
};
const ZOOM_KEYS = { Equal: 'Plus', NumpadAdd: 'Plus', Minus: '-', NumpadSubtract: '-', Digit0: '0', Numpad0: '0' };
const SHORTCUTS = { palette: 'Ctrl+Shift+K', send: 'Ctrl+Enter', rec: 'Ctrl+Shift+R', snap: 'Alt+Shift+S', ...ZOOM_SHORTCUTS };
const SHORTCUT_TITLES = { rec: 'settings.recorder.title', snap: 'settings.snap.title' };
const shortcutName = (action) => t(SHORTCUT_TITLES[action] ?? `settings.shortcuts.${action}.label`);
function savedShortcuts() {
  try { return JSON.parse(localStorage.getItem('shortcuts')) ?? {}; } catch { return {}; }
}
const shortcutOf = (action, saved = savedShortcuts()) => (typeof saved[action] === 'string' ? saved[action] : SHORTCUTS[action]);
// null while only a modifier is down.
function comboOf(event) {
  if (['Control', 'Shift', 'Alt', 'Meta', 'AltGraph'].includes(event.key)) return null;
  const zoomKey = event.ctrlKey && !event.altKey && !event.metaKey && ZOOM_KEYS[event.code];
  const key = zoomKey || (event.key === ' ' ? 'Space' : event.key === '+' ? 'Plus' : event.key.length === 1 ? event.key.toUpperCase() : event.key);
  return [event.ctrlKey && 'Ctrl', event.metaKey && 'Meta', event.altKey && 'Alt', event.shiftKey && 'Shift', key].filter(Boolean).join('+');
}
const matchesShortcut = (event, action) => comboOf(event) === shortcutOf(action);

const settingsSearch = $('settings-search');
const searchedLoaded = new Set();
const shortcutRow = (action) => settingsDialog.querySelector(`[data-row="${action}"]`);
let recordingShortcut = null;
function showShortcut(action, combo = shortcutOf(action)) {
  const button = shortcutRow(action).querySelector('[data-edit]');
  for (const keys of settingsDialog.querySelectorAll(`kbd[data-sc="${action}"]`)) {
    keys.replaceChildren(...combo.split('+').map((part) => node('b', '', part === 'Plus' ? '+' : part)));
  }
  button.setAttribute('aria-label', t('settings.shortcuts.change', { name: shortcutName(action) }));
}
function drawShortcut(action) {
  showShortcut(action);
  const reset = shortcutRow(action).querySelector('[data-reset]');
  const label = t('settings.shortcuts.reset', { name: shortcutName(action) });
  reset.hidden = shortcutOf(action) === SHORTCUTS[action];
  reset.dataset.tip = label;
  reset.setAttribute('aria-label', label);
}
function shortcutWarning(action, text) {
  const warning = shortcutRow(action).querySelector('[data-warn]');
  warning.hidden = !text;
  warning.querySelector('span').textContent = text ?? '';
}
function stopRecording() {
  if (!recordingShortcut) return;
  const { action, button } = recordingShortcut;
  recordingShortcut = null;
  button.setAttribute('aria-pressed', 'false');
  shortcutWarning(action);
  showShortcut(action);
}
function setShortcut(action, combo) {
  const saved = savedShortcuts();
  if (combo === SHORTCUTS[action]) delete saved[action]; else saved[action] = combo;
  localStorage.setItem('shortcuts', JSON.stringify(saved));
  stopRecording();
  shortcutWarning(action);
  drawShortcut(action);
  if (action === 'snap') drawSnap();
}
// Deck Snap's is a global hotkey: Windows must take the keys before they are saved, else the old ones stay.
async function setSnapShortcut(combo) {
  const on = snapOn();
  const result = await callSnap('snap_hotkey', { on, combo });
  if (result.error) return shortcutWarning('snap', t('snap.hotkey.failed', { error: result.error }));
  if (result.failed.length) {
    const previous = shortcutOf('snap');
    await callSnap('snap_hotkey', { on, combo: previous });
    return shortcutWarning('snap', t('snap.hotkey.taken', { keys: result.failed.join(', ') }));
  }
  setShortcut('snap', combo);
}
for (const action of Object.keys(SHORTCUTS)) {
  const row = shortcutRow(action);
  const button = row.querySelector('[data-edit]');
  button.onclick = () => {
    const again = recordingShortcut?.button === button;
    stopRecording();
    if (again) return;
    recordingShortcut = { action, button };
    button.setAttribute('aria-pressed', 'true');
    button.querySelector('kbd').textContent = t('settings.shortcuts.press');
  };
  button.onblur = stopRecording;
  row.querySelector('[data-reset]').onclick = () => {
    setShortcut(action, SHORTCUTS[action]);
    button.focus();
  };
  drawShortcut(action);
}
for (const [action, id] of [['rec', 'settings-recorder-keys'], ['snap', 'settings-snap-keys']]) {
  $(id).setAttribute('aria-label', t('settings.shortcuts.change', { name: shortcutName(action) }));
  $(id).onclick = () => {
    clearSettingsSearch();
    showSettingsSection('shortcuts', 'tools');
    shortcutRow(action).querySelector('[data-edit]').focus();
  };
}
$('shortcuts-reset-all').onclick = () => {
  stopRecording();
  localStorage.removeItem('shortcuts');
  for (const action of Object.keys(SHORTCUTS)) { shortcutWarning(action); drawShortcut(action); }
  drawSnap();
};
// Before the palette's own capture listener, so a key pressed while recording is only recorded.
window.addEventListener('keydown', (event) => {
  if (!recordingShortcut) return;
  if (event.key === 'Tab') return stopRecording();
  event.preventDefault();
  event.stopImmediatePropagation();
  const { action } = recordingShortcut;
  if (event.key === 'Escape') return stopRecording();
  const combo = comboOf(event);
  if (!combo) return;
  if (!event.ctrlKey && !event.altKey) return shortcutWarning(action, t('settings.shortcuts.need-modifier'));
  const clash = Object.keys(SHORTCUTS).find((other) => other !== action && shortcutOf(other) === combo);
  if (clash) return shortcutWarning(action, t('settings.shortcuts.clash', { name: shortcutName(clash) }));
  if (action === 'snap') setSnapShortcut(combo);
  else setShortcut(action, combo);
}, true);

const zoomDeckField = $('zoom-deck');
const zoomTermField = $('zoom-terminal');
const zoomLinkField = $('zoom-link');

function showZoomNotice(key, value) {
  notifications.show({
    key: 'zoom',
    icon: 'i-zoom',
    title: t(key, { percent: value }),
    duration: parseFloat(token('--dur-loop')),
  });
}

function applyZoom() {
  if (terminalFollowsDeck) terminalZoom = deckZoom;
  const root = document.documentElement;
  root.style.setProperty('--ui-zoom', deckScale());
  root.style.setProperty('--term-zoom', terminalScale());
  zoomDeckField.value = deckZoom;
  zoomLinkField.checked = terminalFollowsDeck;
  zoomTermField.value = terminalZoom;
  zoomTermField.disabled = terminalFollowsDeck;

  const size = termFontSize();
  for (const chat of chats.values()) {
    if (chat.term.options.fontSize !== size) chat.term.options.fontSize = size;
    syncSize(chat);
  }
  if (accountAdd) {
    accountAdd.term.options.fontSize = accountTermFontSize();
    fitAccountTerminal();
  }
  if (mcpLogin?.id) {
    mcpLogin.term.options.fontSize = size;
    mcpLogin.fit.fit();
    deck.resize(mcpLogin.id, mcpLogin.term.cols, mcpLogin.term.rows);
  }
  fitTabsSoon();
  fitDockSoon();
  if (menu.matches(':popover-open')) menu.hidePopover();
  if (cardRow) placeCard();
  aimTooltip(null);
}

function saveZoom() {
  applyZoom();
  localStorage.setItem('deckZoom', deckZoom);
  localStorage.setItem('terminalZoom', terminalZoom);
  localStorage.setItem('terminalFollowsDeck', terminalFollowsDeck);
}

function setZoom(terminal, percent) {
  if (terminal && !terminalFollowsDeck) terminalZoom = percent;
  else deckZoom = percent;
  saveZoom();
  showZoomNotice(terminal ? (terminalFollowsDeck ? 'zoom.hud.both' : 'zoom.hud.terminal') : 'zoom.hud.deck', percent);
}

function stepZoom(terminal, direction) {
  const current = terminal && !terminalFollowsDeck ? terminalZoom : deckZoom;
  setZoom(terminal, direction ? Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, current + direction * ZOOM_STEP)) : ZOOM_DEFAULT);
}

zoomDeckField.onchange = () => setZoom(false, Number(zoomDeckField.value));
zoomTermField.onchange = () => setZoom(true, Number(zoomTermField.value));
zoomLinkField.onchange = () => {
  terminalFollowsDeck = zoomLinkField.checked;
  saveZoom();
  showZoomNotice(terminalFollowsDeck ? 'zoom.hud.follows' : 'zoom.hud.terminal', terminalFollowsDeck ? deckZoom : terminalZoom);
};
window.addEventListener('keydown', (event) => {
  if (!event.ctrlKey && !event.altKey) return;
  const combo = comboOf(event);
  const saved = savedShortcuts();
  const action = Object.keys(ZOOM_SHORTCUTS).find((key) => combo === shortcutOf(key, saved));
  if (!action) {
    if (Object.values(ZOOM_SHORTCUTS).includes(combo)) event.preventDefault();
    return;
  }
  event.preventDefault();
  event.stopImmediatePropagation();
  stepZoom(action.startsWith('zoom-terminal'), action.endsWith('-in') ? 1 : action.endsWith('-out') ? -1 : 0);
}, true);
let zoomWheelAt = -Infinity;
window.addEventListener('wheel', (event) => {
  if (!event.ctrlKey) return;
  event.preventDefault();
  if (!event.deltaY || !event.target.closest('.xterm, .term')) return;
  event.stopPropagation();
  if (event.timeStamp - zoomWheelAt < 120) return;
  zoomWheelAt = event.timeStamp;
  stepZoom(true, event.deltaY < 0 ? 1 : -1);
}, { capture: true, passive: false });

const confirmsClose = () => localStorage.getItem('confirmClose') !== 'false';
const setConfirmsClose = (on) => localStorage.setItem('confirmClose', on);

const bypassOn = () => localStorage.getItem('bypassPermissions') === 'true';
const startsWithFrugal = () => localStorage.getItem('startWithFrugal') === 'true';
const sendsExcerpts = () => localStorage.getItem('aiSearchExcerpts') === 'true';
const setBypass = (on) => localStorage.setItem('bypassPermissions', on);
const adminOn = () => localStorage.getItem('runAsAdmin') === 'true';
// The Deck's own confirm(): native dialogs never show in this window.
function askConfirm(title, message, ok, danger = false) {
  const dialog = $('confirm-dialog');
  $('confirm-title').textContent = title;
  $('confirm-message').textContent = message;
  $('confirm-ok').textContent = ok;
  $('confirm-ok').classList.toggle('btn--accent', !danger);
  $('confirm-ok').classList.toggle('btn--danger', danger);
  dialog.returnValue = ''; // Esc and the backdrop leave the last value in place.
  dialog.showModal();
  return new Promise((resolve) => {
    dialog.addEventListener('close', () => resolve(dialog.returnValue === 'ok'), { once: true });
  });
}

// The close button in a dialog's head acts as Escape: the dialog's own cancel handling runs, then it closes.
document.addEventListener('click', (event) => {
  const dialog = event.target.closest('.mdl__close')?.closest('dialog');
  if (dialog?.open && dialog.dispatchEvent(new Event('cancel', { cancelable: true }))) dialog.close();
});

const askBypass = () => askConfirm(t('dialog.bypass.title'), t('dialog.bypass.text'), t('badge.bypass.label'), true);
const askAdmin = () => askConfirm(t('dialog.admin.title'), t('dialog.admin.text'), t('dialog.admin.action'), true);
const askBoth = () => askConfirm(t('dialog.admin-bypass.title'), t('dialog.admin-bypass.text'), t('dialog.admin-bypass.action'), true);
// Bypass and administrator together are confirmed once, across restarts, until either setting is turned off.
// Declined, the chat starts without administrator rights.
const BOTH_ACCEPTED = 'adminBypassAccepted';
let bothPrompt = Promise.resolve();
function acceptBoth() {
  const next = bothPrompt.then(async () => {
    if (localStorage.getItem(BOTH_ACCEPTED) === 'true') return true;
    const accepted = await askBoth();
    if (accepted) localStorage.setItem(BOTH_ACCEPTED, 'true');
    return accepted;
  });
  bothPrompt = next.catch(() => {});
  return next;
}
const confirmAdmin = async (bypass, admin) => admin && (!bypass || await acceptBoth());

// Web links ask first; files open in their default app (main only opens ones that exist and do not run code).
async function openLink(uri, cwd) {
  if (/^https?:/i.test(uri) && !await askConfirm(t('dialog.link.title'), uri, t('dialog.link.action'))) return;
  deck.openLink(uri, cwd);
}
// Replaces xterm's confirm() for OSC 8 links, which Claude Code also writes for file:// paths.
const linkHandler = { allowNonHttpProtocols: true, activate: (_, uri) => openLink(uri) };
// Plain-text web links and file paths (absolute, or relative to the chat's folder, with an optional :line:col).
const LINK_PATTERN = /https?:\/\/[^\s"'<>()]*[^\s"'<>().,;:!?]|(?:[A-Za-z]:[\\/]|\.{0,2}[\\/]|[\w.-]+[\\/])[\w.\\/-]*\.\w+(?::\d+)*/g;
// frugal: columns follow string indices, so a line with wide characters before a link is off; links that wrap are not joined.
const linkProvider = (chat) => ({
  provideLinks(y, callback) {
    const line = chat.term.buffer.active.getLine(y - 1)?.translateToString(true) ?? '';
    const links = [...line.matchAll(LINK_PATTERN)].map((match) => ({
      text: match[0],
      range: { start: { x: match.index + 1, y }, end: { x: match.index + match[0].length, y } },
      activate: (_, text) => openLink(text, chat.cwd),
    }));
    callback(links.length ? links : undefined);
  },
});
// One flag per chat: what it was launched with, or what its details toggle asked for.
const chatBypass = (chat, handoff) => bypassOn() || (handoff ? Boolean(chats.get(handoff.from)?.bypassOn) : Boolean(chat?.bypassOn));
const chatAdmin = (chat, handoff) => adminOn() || (handoff ? Boolean(chats.get(handoff.from)?.adminOn) : Boolean(chat?.adminOn));

function askToClose(chat) {
  const dialog = $('close-dialog');
  $('close-message').textContent = t('dialog.close.message', { name: chat.name });
  $('close-skip').checked = false;
  dialog.returnValue = ''; // Esc and the backdrop leave the last value in place.
  dialog.showModal();
  return new Promise((resolve) => {
    dialog.addEventListener('close', () => {
      const confirmed = dialog.returnValue === 'close';
      // Only a confirmed close saves it: cancelling must not silence the next warning.
      if (confirmed && $('close-skip').checked) setConfirmsClose(false);
      resolve(confirmed);
    }, { once: true });
  });
}

async function closeChat(id, force = false) {
  const chat = chats.get(id);
  if (!chat) return;
  const live = chat.state === 'starting' || chat.state === 'running';
  if (live && !force && confirmsClose() && !await askToClose(chat)) return;
  if (live) deck.kill(id);
  stopCountdown(chat);
  clearTimeout(chat.settle);
  clearTimeout(chat.trustTimer);
  chat.earlier?.observer.disconnect();
  chat.earlier?.resize.disconnect();
  clearTimeout(chat.lowTimer);
  const heir = splitWithout(chat);
  if (pendingRestore) pendingRestore.layout = JSON.stringify(split);
  chat.term.dispose();
  chat.root.remove();
  chat.dock?.remove();
  chat.dockSend?.remove();
  chat.editPanel?.remove();
  chat.composer?.remove();
  if (![...chats.values()].some((other) => other !== chat && other.tab === chat.tab)) fadeOut(chat.tab); // A handoff in progress shares its tab.
  chats.delete(id);
  sendAttention();
  if (activeId === id) activate((chats.has(heir) ? heir : null) ?? [...chats.keys()].pop() ?? null);
  else render();
}

deck.onData((id, data) => {
  const chat = chats.get(id);
  if (!chat) return;
  writeOutput(chat, data);
  if (chat.state === 'starting') {
    chat.state = 'running';
    chat.startedAt ??= Date.now();
    chat.voiceOn = voiceMode() === 'anthropic';
    render();
  }
});

// Claude Code animates a mark at the head of the terminal title while a turn runs (\u25d0 \u25d1 in 2.1.287, braille in older builds). It rests on \u2733
// when the turn ends and while a permission or question dialog waits, so a stop without the turn's end_turn record means it asks us.
const isBusyTitle = (title) => {
  const mark = /^(\S) /.exec(title)?.[1];
  return Boolean(mark) && mark !== '\u2733' && !/[\p{L}\p{N}]/u.test(mark);
};
// The end_turn or compact_boundary record can reach the index after the spinner stops.
const SETTLE_MS = 1500;
// Esc ends a turn without end_turn; a stop this soon after a key is taken as that.
const INTERRUPT_MS = 1000;

const seen = (chat) => chat.id === activeId && document.hasFocus();

let audioContext;
const notifyVolume = () => Number(localStorage.getItem('notifyVolume') ?? 50);

function chime(volume = notifyVolume()) {
  if (!volume) return;
  // Squared so the slider sounds even; 0.8 leaves headroom where the two notes overlap.
  const peak = 0.8 * (volume / 100) ** 2;
  audioContext ??= new AudioContext();
  if (audioContext.state === 'suspended') audioContext.resume();
  const start = audioContext.currentTime;
  for (const [frequency, offset] of [[659.25, 0], [830.61, 0.12]]) {
    const gain = audioContext.createGain();
    gain.gain.setValueAtTime(0.0001, start + offset);
    gain.gain.exponentialRampToValueAtTime(peak, start + offset + 0.02);
    gain.gain.exponentialRampToValueAtTime(0.0001, start + offset + 0.22);
    const oscillator = audioContext.createOscillator();
    oscillator.type = 'sine';
    oscillator.frequency.value = frequency;
    oscillator.connect(gain).connect(audioContext.destination);
    oscillator.start(start + offset);
    oscillator.stop(start + offset + 0.24);
  }
}

function drawAttention(chat) {
  chat.tab?.classList.toggle('is-attention', Boolean(chat.attention));
  for (const row of $('groups').querySelectorAll(`[data-session="${chat.id}"]`)) row.classList.toggle('is-attention', Boolean(chat.attention));
}

function setAttention(chat, on) {
  if (chat.attention === on) return;
  chat.attention = on;
  drawAttention(chat);
  sendAttention();
}

const sendAttention = () => deck.setAttention([...chats.values()].filter((chat) => chat.attention).length);

function setStatus(chat, status) {
  if (chat.status === status) return;
  const wasWorking = chat.status === 'working';
  chat.status = status;
  if (status === 'working') chat.messaged = true;
  if ((status === 'waiting' || status === 'replied') && wasWorking && !seen(chat)) {
    setAttention(chat, true);
    chime();
    noticeChat(chat, status);
  }
  drawStatus(chat);
  if (chat.live) drawLive(chat);
  checkCap(chat);
}

function infoTitleTip(chat) {
  return [chat.name, chat.title !== chat.name && chat.title].filter(Boolean).join('\n');
}

function onTitle(chat, title) {
  const text = title.replace(/^[^\p{L}\p{N}\s] /u, '');
  if (chat.title !== text) {
    chat.title = text;
    if (infoChatId === chat.id && !document.hidden && $('info-chat').open) {
      const detail = $('info-title');
      if (detail) detail.dataset.tip = infoTitleTip(chat);
    }
  }
  const busy = isBusyTitle(title);
  if (busy === chat.busy) return;
  chat.busy = busy;
  clearTimeout(chat.settle);
  if (busy) {
    chat.turnEnded = false;
    chat.compacted = false;
    setStatus(chat, 'working');
    return;
  }
  const interrupted = Date.now() - chat.inputAt < INTERRUPT_MS;
  chat.settle = setTimeout(() => {
    if (chat.compacted) setStatus(chat, seen(chat) ? null : 'compacted');
    else if (chat.turnEnded) setStatus(chat, seen(chat) ? null : 'replied');
    else setStatus(chat, interrupted ? null : 'waiting');
  }, SETTLE_MS);
}

// Before the spinner stops, the stop's timer reads the flag; after it, this replaces the waiting guess.
deck.onTurnEnd((id) => {
  const chat = chats.get(id);
  if (!chat) return;
  // Every turn end comes before its own handoff block, so a turn after the block clears it and the block itself sets it again.
  savePendingHandoff(id, null);
  chat.turnEnded = true;
  chat.compacted = false;
  if (!chat.busy && chat.status === 'waiting') setStatus(chat, seen(chat) ? null : 'replied');
  if (chat.live) drawLive(chat);
});

deck.onCompacted((id) => {
  const chat = chats.get(id);
  if (!chat) return;
  chat.compacted = true;
  setAttention(chat, false);
  if (!chat.busy && chat.status === 'waiting') {
    closeChatNotices(id);
    setStatus(chat, seen(chat) ? null : 'compacted');
  }
});

window.addEventListener('focus', () => {
  const chat = chats.get(activeId);
  if (chat) setAttention(chat, false);
  if (chat) closeChatNotices(chat.id);
  if (chat?.status === 'replied' || chat?.status === 'compacted') setStatus(chat, null);
});

function resetStatus(chat) {
  clearTimeout(chat.settle);
  clearTimeout(chat.trustTimer);
  chat.busy = false;
  chat.compacted = false;
  chat.editPanel?.remove();
  chat.editPanel = null;
  releaseOutput(chat);
  setStatus(chat, null);
}

const IMAGE_FILE = /\.(png|jpe?g|gif|webp)$/i;
// A pasted image path turns into [Image #n] in place; other files and folders attach only as @"path", quoted for spaces (test 2).
const attachment = (file) => (IMAGE_FILE.test(file) ? `"${file}"` : `@"${file}"`);

function attach(chat, files) {
  if (!files.length || chat.state !== 'running') return;
  chat.term.paste(`${files.map(attachment).join(' ')} `);
  backToTerminal(chat);
  chat.term.focus();
}

stage.addEventListener('dragover', (event) => {
  if (chats.get(activeId)?.state !== 'running' || !event.dataTransfer.types.includes('Files')) return;
  event.preventDefault();
  event.dataTransfer.dropEffect = 'copy';
});

stage.addEventListener('drop', (event) => {
  const chat = chats.get(activeId);
  if (!chat || !event.dataTransfer.files.length) return;
  event.preventDefault();
  attach(chat, [...event.dataTransfer.files].map((file) => deck.pathForFile(file)).filter(Boolean));
});

// A side column's drag handle; side is 1 for a column on the left, -1 on the right. The terminal refits through the stage's ResizeObserver.
function columnResizer(resizer, panel, { min, max, base, variable, key, side }) {
  resizer.setAttribute('aria-valuemin', min);
  resizer.setAttribute('aria-valuemax', max);
  const setWidth = (width, save = true) => {
    const clamped = Math.round(Math.min(max, Math.max(min, width)));
    if (resizer.getAttribute('aria-valuenow') !== String(clamped)) {
      document.documentElement.style.setProperty(variable, `${clamped}px`);
      resizer.setAttribute('aria-valuenow', clamped);
    }
    if (save && localStorage.getItem(key) !== String(clamped)) localStorage.setItem(key, clamped);
  };
  const width = () => panel.getBoundingClientRect().width / deckScale();
  resizer.onpointerdown = (event) => {
    if (event.button !== 0) return;
    resizer.setPointerCapture(event.pointerId);
    let next = width();
    const offset = event.clientX / deckScale() - side * next;
    let frame = 0;
    resizer.onpointermove = (move) => {
      next = side * (move.clientX / deckScale() - offset);
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        setWidth(next, false);
      });
    };
    resizer.onlostpointercapture = () => {
      cancelAnimationFrame(frame);
      resizer.onpointermove = null;
      setWidth(next);
    };
  };
  resizer.ondblclick = () => setWidth(base);
  resizer.onkeydown = (event) => {
    const next = { ArrowLeft: width() - 16 * side, ArrowRight: width() + 16 * side, Home: min, End: max }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    setWidth(next);
  };
  setWidth(Number(localStorage.getItem(key)) || base);
}
columnResizer($('sidebar-resize'), document.querySelector('.side'), { min: 220, max: 520, base: 280, variable: '--sidebar-width', key: 'sidebarWidth', side: 1 });
columnResizer($('info-resize'), $('info-panel'), { min: 220, max: 560, base: 280, variable: '--info-width', key: 'infoWidth', side: -1 });

deck.onExit((id, code) => {
  const chat = chats.get(id);
  if (!chat) return;
  resetStatus(chat);
  chat.state = 'exited';
  chat.exitCode = code;
  for (const row of $('groups').querySelectorAll(`[data-session="${CSS.escape(id)}"]`)) setRowStatus(row);
  drawProjectStatus(chat.id);
  render();
});

deck.onMeters((id, meters) => {
  const chat = chats.get(id);
  if (chat) {
    if (meters.context != null) chat.context = meters.context;
    for (const key of ['contextTokens', 'contextSize', 'inputTokens', 'outputTokens', 'model', 'effort', 'cost']) {
      if (meters[key] != null) chat[key] = meters[key];
    }
    drawChat(chat);
  }
  if (chats.has(activeId)) drawMeters();
});

deck.onRestarting((id) => {
  const chat = chats.get(id);
  if (!chat) return;
  clearTimeout(chat.lowTimer);
  chat.low = null;
  chat.lowTimer = 0;
  chat.term.reset();
  resetStatus(chat);
  chat.state = 'starting';
  chat.trustUntil = null;
  chat.trustAnswer = null;
  render();
});

function setAccounts(state) {
  noticeAccounts(accountState, state);
  accountState = state;
  drawMeters();
  drawInfo(chats.get(activeId));
  for (const chat of chats.values()) checkCap(chat);
}

// A cap set for an account also holds its chats, never in the middle of a reply. The plugin's setting says how: ask, switch or off.
const CAP_ACTION = 'account_cap_action';
const CAP_RETRY_MS = 5000;

// null while the settings are being read; a plugin without the setting asks.
function capAction() {
  if (!frugalSettingsData && !frugalSettingsError) {
    if (!frugalSettingsLoading) loadFrugalSettings();
    return null;
  }
  return frugalItem(frugalSettingsData, CAP_ACTION, 'choice')?.value ?? 'ask';
}

const capIdle = (chat) => chat.state === 'running' && !chat.busy && !isWorking(chat);

function checkCap(chat) {
  const account = accountState.accounts.find((entry) => entry.id === chat.account);
  const windows = capReached(account);
  const action = windows && !capPassed(chat.capPassed, account.id, windows) ? capAction() : null;
  if (!action || action === 'off') chat.cap = null;
  else {
    if (chat.cap?.account.id !== account.id) chat.cap = null;
    chat.cap = Object.assign(chat.cap ?? {}, { windows, account });
    if (action === 'switch' || chat.cap.move) moveForCap(chat);
  }
  drawCap();
}

// The Enter that would send a message to an account at its cap. Commands, line breaks and answers to Claude's questions pass.
function holdForCap(chat, live = false) {
  checkCap(chat);
  if (!chat.cap || !capIdle(chat)) return false;
  if (!live) {
    const text = dictatedText(screenRows(chat.term));
    if (!text || text.startsWith('/') || text.endsWith('\\')) return false;
  }
  chat.cap.held = live ? 'live' : 'prompt';
  drawCap();
  return true;
}

function drawCap() {
  const chat = chats.get(activeId);
  const cap = chat?.cap;
  const box = $('cap-hold');
  box.hidden = !cap || !capIdle(chat);
  if (box.hidden) return;
  const { field, pct, cap: limit } = cap.windows.at(-1);
  const target = switchTarget(accountState.accounts, chat.account);
  const percent = (value) => t('common.percent', { percent: Math.round(value) });
  const lines = [t(field === 'sevenDay' ? 'cap.weekly' : 'cap.five-hour', { name: cap.account.name, used: percent(pct), cap: percent(limit) })];
  if (!target) lines.push(t('cap.no-target'));
  else if (cap.waiting) lines.push(t('cap.waiting', { name: target.name }));
  else if (cap.lossy) lines.push(t('cap.draft'));
  if (cap.failed) lines.push(cap.failed);
  const text = lines.join(' ');
  if ($('cap-text').textContent !== text) $('cap-text').textContent = text;
  box.classList.toggle('is-held', Boolean(cap.held));
  $('cap-switch').hidden = !target;
  $('cap-switch').disabled = Boolean(cap.moving || cap.waiting);
  if (target) $('cap-switch').textContent = t('cap.switch', { name: target.name });
}

$('cap-continue').onclick = () => {
  const chat = chats.get(activeId);
  if (!chat?.cap) return;
  const { held, account, windows } = chat.cap;
  chat.capPassed = passCap(account.id, windows);
  checkCap(chat);
  if (held === 'live') sendLive(chat);
  else if (held) deck.input(chat.id, '\r');
  chat.term.focus();
};

$('cap-switch').onclick = () => {
  const chat = chats.get(activeId);
  if (!chat?.cap) return;
  // A second click after the warning gives up the text that cannot be carried over.
  Object.assign(chat.cap, { move: true, drop: chat.cap.lossy, failed: null });
  moveForCap(chat);
  chat.term.focus();
};

// The unsent prompt, read through Claude Code's own editor because the screen wraps it.
// null: it cannot be carried over (an open editor, an image or a folded paste, or a screen with no prompt).
async function readDraft(chat) {
  chat.term.scrollToBottom();
  const rows = screenRows(chat.term);
  if (chat.editPanel || !promptReady(rows)) return null;
  if (!dictatedText(rows)) return '';
  const text = await new Promise((resolve) => {
    chat.draftAsk = resolve;
    setTimeout(() => resolve(null), 3000);
    holdOutput(chat);
    deck.input(chat.id, '\x07');
  });
  chat.draftAsk = null;
  return text === null || /\[(?:Image|Pasted text) #\d/.test(text) ? null : text;
}

async function restoreDraft(chat, text, held) {
  if (!text && held !== 'live') return;
  for (let tries = 0; tries < 40; tries++) {
    await listenWait(750);
    if (chats.get(chat.id) !== chat) return;
    if (chat.state !== 'running' || !promptReady(screenRows(chat.term))) continue;
    if (text) {
      // Keys sent before Claude Code reads its input are lost, so the paste counts only once it shows.
      chat.term.paste(text);
      await listenWait(750);
      if (!dictatedText(screenRows(chat.term))) continue;
    }
    if (held === 'live') sendLive(chat);
    else if (held) deck.input(chat.id, '\r');
    return;
  }
  if (!text) return;
  await navigator.clipboard.writeText(text);
  showUndo(t('cap.copied'), null, true);
}

async function moveForCap(chat) {
  const { cap } = chat;
  const target = switchTarget(accountState.accounts, chat.account);
  // Without the user's click it neither drops text nor repeats a switch that failed.
  if (cap.moving || !target || !capIdle(chat) || (!cap.move && (cap.lossy || cap.failed))) return;
  const retry = () => {
    clearTimeout(chat.capTimer);
    chat.capTimer = setTimeout(() => { if (chats.get(chat.id) === chat) checkCap(chat); }, CAP_RETRY_MS);
  };
  const still = () => chats.get(chat.id) === chat && chat.cap === cap && capIdle(chat);
  cap.moving = true;
  try {
    if (!cap.move && !cap.held && Date.now() - chat.inputAt < CAP_RETRY_MS) return retry();
    cap.waiting = (await busyChats([chat])).length > 0;
    if (cap.waiting) return retry();
    if (!still()) return;
    const draft = cap.drop ? '' : await readDraft(chat);
    if (draft === null) return void Object.assign(cap, { lossy: true, move: false });
    if (!still()) return;
    const { held } = cap;
    const result = await switchChat(chat, target, true, false, true, !chat.messaged);
    if (!result || result.error) return void Object.assign(cap, { failed: result?.error ?? t('cap.failed'), move: false });
    checkCap(chat);
    showUndo(t('cap.moved', { chat: chat.name, name: target.name }), null, true);
    await restoreDraft(chat, draft, cap.drop && held !== 'live' ? null : held);
  } catch (error) {
    deck.debugLog('chat', `Could not move ${chat.id} off its capped account: ${error}`);
    Object.assign(cap, { failed: String(error), move: false });
  } finally {
    cap.moving = false;
    drawCap();
  }
}

async function loadAccounts(refresh = false) {
  if (accountsLoading) {
    drawAccounts();
    await accountsLoading;
    if (accountsLoading) return;
  }
  accountsError = '';
  const request = async () => {
    if (refresh) await deck.refreshAccounts();
    return deck.getAccounts();
  };
  accountsLoading = request().catch(() => null);
  drawAccounts();
  const state = await accountsLoading;
  accountsLoading = null;
  if (state) setAccounts(state);
  else {
    accountsError = refresh
      ? t('account.error.refresh')
      : t('account.error.load');
    drawAccounts();
  }
}

// Frugale's sign-in notices: a badge beside New chat and a panel with each signed-out account. Cheap: one local python call, no model.
let notices = [];
let noticesKey = '';
let noticesSeq = 0;

async function loadNotices() {
  const seq = ++noticesSeq;
  let rows = [];
  try { rows = await deck.accountNotices('list', null, activeId); } catch { /* No python or no plugin: nothing to show. */ }
  if (seq === noticesSeq) drawNotices(loginNotices(rows));
}

function drawNotices(list) {
  const key = JSON.stringify([list, activeId]);
  if (key === noticesKey) return;
  noticesKey = key;
  notices = list;
  $('notices-open').hidden = !topBarOn('notices') || !list.length;
  $('notices-count').textContent = list.length ? tp('notices.count', list.length) : '';
  $('notices-status').hidden = true;
  $('notices-list').replaceChildren(...list.map(noticeRow));
  $('notices').hidden = !list.length;
}

function noticeRow(entry) {
  // A Settings row (v3): the account and its kind on the left, the actions on the right.
  const row = node('div', 'row');
  const text = node('div', 'row__text');
  text.append(node('span', 'row__label', entry.name), node('p', 'row__hint', `${ACCOUNT_KINDS.get(entry.kind) ?? entry.kind} · ${t('account.signed-out')}`));
  const action = (label, tip, run, className = 'btn btn--ghost') => {
    const button = node('button', className, label);
    button.type = 'button';
    if (tip) button.dataset.tip = tip;
    button.onclick = () => run(button);
    return button;
  };
  const chat = chats.get(activeId);
  const hideChat = action(t('notices.hide-chat.label'), t('notices.hide-chat.tip'), (button) => hideNotice(entry, button, false));
  hideChat.disabled = !chat;
  row.append(text, node('div', 'row__ctl'));
  row.lastChild.append(
    ...(!keyKind(entry.kind) ? [action(t('account.steps.sign-in'), '', () => signInNotice(entry), 'btn btn--accent')] : []),
    hideChat,
    action(t('notices.hide-all.label'), t('notices.hide-all.tip'), (button) => hideNotice(entry, button, true)),
  );
  return row;
}

async function hideNotice(entry, button, everywhere) {
  const buttons = $('notices-list').querySelectorAll('button');
  for (const other of buttons) other.disabled = true;
  button.setAttribute('aria-busy', 'true');
  let failed = false;
  try { await deck.accountNotices('dismiss', entry.id, everywhere ? null : activeId); } catch { failed = true; }
  noticesKey = '';
  await loadNotices();
  if (failed) {
    $('notices-status').textContent = t('notices.error');
    $('notices-status').hidden = false;
  }
  for (const other of buttons) if (other.isConnected) { other.disabled = false; other.removeAttribute('aria-busy'); }
}

function signInNotice(entry) {
  const account = [...accountState.accounts, ...accountState.others].find((other) => other.id === entry.id);
  signInAccount(account ?? (entry.kind === 'claude' ? { ...entry, kind: undefined } : entry), document.activeElement);
}

// The title bar count opens the signed-out accounts where they live: Settings > Providers.
$('notices-open').onclick = () => {
  settingsSubs.accounts = 'accounts';
  openSettings('accounts');
};
accountDialog.addEventListener('close', loadNotices);
window.addEventListener('focus', () => { if (!document.hidden) loadNotices(); });
loadNotices();

for (const id of ['settings-accounts-state', 'settings-keys-state', 'settings-use-state']) $(id).querySelector('button').onclick = () => loadAccounts(true);
deck.onAccounts(setAccounts);
loadAccounts();

let accountClock;
function updateAccountClocks() {
  const resets = document.querySelectorAll('#settings-dialog[open] section[data-section="accounts"]:not([hidden]) [data-reset]');
  for (const element of resets) {
    const text = resetLabel(Number(element.dataset.reset));
    if (element.textContent !== text) element.textContent = text;
  }
}
function syncAccountClock() {
  clearInterval(accountClock);
  if (document.hidden || !document.querySelector('#settings-dialog[open] section[data-section="accounts"]:not([hidden])')) return;
  updateAccountClocks();
  accountClock = setInterval(updateAccountClocks, 30000);
}
settingsDialog.addEventListener('toggle', syncAccountClock);

let frame = 0;
new ResizeObserver(() => {
  if (frame) return;
  frame = requestAnimationFrame(() => {
    frame = 0;
    const chat = chats.get(activeId);
    if (chat) syncSize(chat);
  });
}).observe(stage);
// The prompt editor and the live field sit above the dock: the terminal gives up their height instead of sliding under the stage title.
new ResizeObserver(() => {
  stage.style.setProperty('--slot-h', `${$('editor-slot').offsetHeight}px`);
  const chat = chats.get(activeId);
  if (chat) syncSize(chat);
}).observe($('editor-slot'));

const shortDate = new Intl.DateTimeFormat('en-US', { day: 'numeric', month: 'short' });
const openGroups = new Set();
try {
  const saved = JSON.parse(localStorage.getItem('openGroups'));
  if (Array.isArray(saved)) for (const key of saved) if (typeof key === 'string') openGroups.add(key);
} catch {}

function saveOpenGroups() {
  try {
    localStorage.setItem('openGroups', JSON.stringify([...openGroups]));
  } catch {}
}
let chatsById = new Map();
let restored = false;
let restoring = false;
let pendingRestore;

function restoreTabPosition(id, saved, open) {
  const next = saved.slice(saved.indexOf(id) + 1).find((later) => open.includes(later));
  return next === undefined ? open.findLastIndex((openId) => saved.includes(openId)) + 1 : open.indexOf(next);
}

// Tabs that come back on the next start: sessions only, since a sign-in or a chat with no message yet has nothing to resume.
function saveOpenChats() {
  if ((!restored && !pendingRestore) || pendingRestore?.applying) return;
  try {
    // Tab order, so a handoff that took a tab's place comes back in it; chains keep the history of the chats that have one.
    const tabs = [...$('tabs').querySelectorAll('.tab')];
    const rank = (chat) => (tabs.includes(chat.tab) ? tabs.indexOf(chat.tab) : tabs.length);
    const open = [...chats.values()].sort((a, b) => rank(a) - rank(b));
    const ids = open.map((chat) => chat.id);
    const chains = Object.fromEntries(open.filter((chat) => chat.chain).map((chat) => [chat.id, chat.chain]));
    let active = activeId;
    let layout = split ? { tree: split, focus: activeId } : undefined;
    if (pendingRestore) {
      const restore = pendingRestore;
      if (restore.active !== activeId) {
        restore.saved.active = activeId;
        if (restore.saved.split && !Split.paneIds(restore.saved.split.tree).includes(activeId)) restore.saved.split = layout;
      }
      if (restore.layout !== JSON.stringify(split)) restore.saved.split = layout;
      restore.active = activeId;
      restore.layout = JSON.stringify(split);
      for (const id of restore.pending) {
        ids.splice(restoreTabPosition(id, restore.ids, ids), 0, id);
        const chain = restore.saved.chains?.[id];
        if (Array.isArray(chain)) chains[id] = chain;
      }
      active = ids.includes(restore.saved.active) ? restore.saved.active : activeId;
      restore.saved.split = Split.restoreLayout(restore.saved.split, (id) => ids.includes(id));
      layout = restore.saved.split ?? layout;
    }
    const saved = JSON.stringify({ ids, chains, active, split: layout });
    if (localStorage.getItem('openChats') !== saved) localStorage.setItem('openChats', saved);
  } catch {}
}

const reopensChats = () => localStorage.getItem('reopenChats') !== 'false';

function applyRestoredSessions(sessions, complete) {
  const restore = pendingRestore;
  const previous = activeId;
  let opened = false;
  restore.applying = true;
  try {
    for (const id of restore.pending) {
      const session = sessions.get(id);
      if (!session) continue;
      restore.pending.delete(id);
      if (chats.has(id)) continue;
      const chain = restore.saved.chains?.[id];
      resumeSession(session, Array.isArray(chain) ? chain.filter((earlier) => typeof earlier === 'string') : undefined);
      opened = true;
      const open = tabOrder().filter((openId) => openId !== id);
      const next = open[restoreTabPosition(id, restore.ids, open)];
      if (next !== undefined) chats.get(next).tab.before(chats.get(id).tab);
    }
    if (complete) restore.pending.clear();
    if (opened) {
      const active = chats.has(restore.saved.active) ? restore.saved.active : previous;
      const layout = Split.restoreLayout(restore.saved.split, (id) => chats.has(id));
      split = layout?.tree ?? null;
      const focus = layout && !splitIds().includes(active) ? layout.focus : active;
      if (chats.has(focus)) activate(focus);
      else render();
    }
    restore.active = activeId;
    restore.layout = JSON.stringify(split);
    if (!restore.pending.size) {
      restored = true;
      pendingRestore = undefined;
    }
  } finally {
    restore.applying = false;
    saveOpenChats();
  }
}

function prepareRestore() {
  let saved = {};
  try {
    if (reopensChats()) saved = JSON.parse(localStorage.getItem('openChats')) ?? {};
  } catch {}
  const ids = Array.isArray(saved.ids) ? saved.ids.filter((id) => typeof id === 'string') : [];
  if (activeId != null) {
    saved.active = activeId;
    if (split) saved.split = { tree: split, focus: activeId };
  }
  return { saved, ids, pending: new Set(ids.filter((id) => !chats.has(id))), active: activeId, layout: JSON.stringify(split) };
}

async function restoreChats(index) {
  if (restored || restoring) return;
  restoring = true;
  try {
    pendingRestore ??= prepareRestore();
    if (!index) {
      if (!pendingRestore.pending.size) return;
      let saved = [];
      try {
        saved = await deck.getSavedSessions([...pendingRestore.pending]);
      } catch (error) {
        deck.debugLog('history', `Could not read saved chats: ${error}`);
      }
      applyRestoredSessions(sessionsById(saved), false);
      index = currentIndex;
      if (restored || !index) return;
    }
    for (;;) {
      const sessions = sessionsById(index.sessions);
      applyRestoredSessions(sessions, false);
      if (restored) return;
      try {
        for (const session of await deck.getAllSessions([...pendingRestore.pending])) sessions.set(session.id, session);
      } catch (error) {
        deck.debugLog('history', `Could not restore chats: ${error}`);
      }
      applyRestoredSessions(sessions, !index.indexing && currentIndex === index);
      if (restored || !currentIndex || currentIndex === index) return;
      index = currentIndex;
    }
  } finally {
    restoring = false;
  }
}
let drawnSignature = '';
let currentIndex;
// v3 colour and icon dialog: a tint from the tokens (ink is none) and one line icon. Older tints, emoji and images still show.
const sidebarTints = ['ink', 'accent', 'cool', 'ok', 'warn', 'pen-red', 'pen-amber', 'pen-green', 'pen-blue'];
const oldTints = { amber: 'pen-amber', rose: 'pen-red', violet: 'pen-blue', blue: 'cool', teal: 'ok', green: 'pen-green', sky: 'cool' };
const sidebarTint = (color) => oldTints[color] ?? (sidebarTints.includes(color) ? color : 'ink');
const sidebarIconNames = [
  'folder', 'workspace', 'topic', 'terminal', 'file', 'chat', 'tasks', 'tools', 'palette',
  'sparkle', 'activity', 'bug', 'plug', 'puzzle', 'shield', 'lock', 'pin', 'bell', 'edit',
  'clock', 'cpu', 'link', 'attach', 'inbox', 'briefcase', 'rocket', 'book', 'mail', 'code', 'gamepad', 'zap', 'brain',
];
const sidebarImages = new Map();
const iconPicker = $('sidebar-icon-picker');
let iconTarget;

function sidebarIcon(target) {
  const icons = currentIndex?.sidebarIcons?.[target.kind] ?? {};
  return Object.entries(icons).find(([name]) => name.toLowerCase() === target.name.toLowerCase())?.[1];
}

function sidebarMark(target, custom, imageUrl) {
  const mark = node('span', 'sidebar-mark');
  mark.setAttribute('aria-hidden', 'true');
  if (custom?.color) mark.style.setProperty('--glyph', `var(--color-${sidebarTint(custom.color)})`);
  const fallback = custom?.type === 'icon' && sidebarIconNames.includes(custom.value) ? custom.value : target.fallback;
  mark.append(custom?.type === 'emoji' ? node('span', 'sidebar-mark__emoji', custom.value) : icon(fallback));
  if (custom?.type === 'image') {
    if (imageUrl) {
      const img = Object.assign(node('img'), { src: imageUrl, alt: '' });
      mark.replaceChildren(img);
    } else {
      if (!sidebarImages.has(custom.value)) {
        const request = window.__TAURI__.core.invoke('sidebar_icon_image', { file: custom.value }).catch((error) => {
          sidebarImages.delete(custom.value);
          deck.debugLog('ui', `sidebar icon image failed: ${error}`);
        });
        sidebarImages.set(custom.value, request);
      }
      sidebarImages.get(custom.value).then(async (url) => {
        if (!url) return;
        const img = Object.assign(node('img'), { src: url, alt: '' });
        if (await img.decode().then(() => true, () => false)) mark.replaceChildren(img);
      });
    }
  }
  return mark;
}

const sidebarRow = (key) => $('groups').querySelector(`details.tree[data-tree-key="${CSS.escape(key)}"] > summary`);
// A button in a row's actions cannot take focus while they are hidden, so the row itself gets it then.
function focusSidebarButton(row, which) {
  if (!row) return;
  const buttons = row.querySelectorAll('button');
  const button = which === 'last' ? buttons[buttons.length - 1] : buttons[which];
  button?.focus({ preventScroll: true });
  if (!button || document.activeElement !== button) row.focus({ preventScroll: true });
}
const iconRowKey = (target) => target.kind === 'workspace' ? spaceKey(target.name) : target.name;

function sidebarIconMenu(target, summary) {
  return [{ label: t('sidebar.icon.change'), icon: 'palette', run: () => openIconPicker(target, summary) }];
}

// The swatches and the icon grid are built on first open, once the strings are loaded.
function drawIconOptions() {
  $('sidebar-icon-swatches').replaceChildren(...sidebarTints.map((tint) => {
    const swatch = Object.assign(node('input', 'swatch'), { type: 'radio', name: 'sidebar-tint', value: tint });
    swatch.style.setProperty('--sw', `var(--color-${tint})`);
    swatch.setAttribute('aria-label', t(`sidebar.icon.tint.${tint}`));
    swatch.dataset.tip = t(tint === 'ink' ? 'sidebar.icon.tint.ink-tip' : `sidebar.icon.tint.${tint}`);
    return swatch;
  }));
  $('sidebar-line-choices').replaceChildren(...sidebarIconNames.map((value) => {
    const button = Object.assign(node('button', 'btn btn--ghost btn--icon'), { type: 'button' });
    button.dataset.icon = value;
    button.setAttribute('aria-label', t(`sidebar.icon.label.${value}`));
    button.dataset.tip = button.getAttribute('aria-label');
    button.append(icon(value));
    return button;
  }));
}

function drawIconChoices(target) {
  const { pick } = target;
  $('sidebar-icon-current').replaceChildren(sidebarMark(target, pick));
  $('sidebar-line-choices').style.setProperty('--glyph', `var(--color-${pick.color})`);
  for (const button of $('sidebar-line-choices').children) button.setAttribute('aria-pressed', String(button.dataset.icon === pick.value));
  for (const swatch of $('sidebar-icon-swatches').children) swatch.checked = swatch.value === pick.color;
}

function iconStatus(key, values, error = false) {
  const status = $('sidebar-icon-status');
  status.textContent = key ? t(key, values) : '';
  status.classList.toggle('sidebar-icon-error', error);
}

// The default line icon with no tint is no custom icon at all.
async function savePickedIcon(target) {
  if (iconTarget !== target || target.saving) return;
  const { pick } = target;
  const chosen = pick.value === target.fallback && pick.color === 'ink' ? null : pick;
  const apply = $('sidebar-icon-apply');
  target.saving = true;
  apply.disabled = true;
  apply.setAttribute('aria-busy', 'true');
  iconStatus();
  try {
    if (target.apply) await target.apply(chosen, null);
    else await window.__TAURI__.core.invoke('sidebar_icon_set', { kind: target.kind, name: target.name, icon: chosen, upload: null });
    if (iconTarget === target) closeIconPicker(target);
  } catch (error) {
    if (iconTarget === target) iconStatus('sidebar.icon.error.save', { error }, true);
  } finally {
    target.saving = false;
    apply.disabled = false;
    apply.removeAttribute('aria-busy');
  }
}

function openIconPicker(target, summary, { anchor } = {}) {
  if (iconPicker.open) iconPicker.close();
  const source = anchor ?? summary?.querySelector('button:last-child');
  const parent = source?.closest('dialog') ?? document.body;
  if (iconPicker.parentElement !== parent) parent.append(iconPicker);
  if (!$('sidebar-line-choices').childElementCount) drawIconOptions();
  const custom = Object.hasOwn(target, 'custom') ? target.custom : sidebarIcon(target);
  const value = custom?.type === 'icon' && sidebarIconNames.includes(custom.value) ? custom.value : target.fallback;
  iconTarget = { ...target, anchor, custom, pick: { type: 'icon', value, color: sidebarTint(custom?.color) } };
  $('sidebar-icon-target').textContent = target.label;
  iconStatus();
  drawIconChoices(iconTarget);
  iconPicker.showModal();
  $('sidebar-line-choices').querySelector('[aria-pressed="true"]')?.focus({ preventScroll: true });
}

iconPicker.addEventListener('close', () => { iconTarget = undefined; });
function closeIconPicker(target) {
  if (!target) return;
  iconPicker.close();
  if (target.anchor) {
    if (target.anchor.isConnected) target.anchor.focus({ preventScroll: true });
    else focusProject(target.anchor.dataset.project, target.anchor.dataset.part);
  } else focusSidebarButton(sidebarRow(iconRowKey(target)), 'last');
}
iconPicker.onkeydown = (event) => {
  if (event.key !== 'Escape' || !iconTarget) return;
  event.preventDefault();
  event.stopPropagation();
  closeIconPicker(iconTarget);
};
$('sidebar-line-choices').onclick = (event) => {
  const button = event.target.closest('[data-icon]');
  if (!button || !iconTarget) return;
  iconTarget.pick.value = button.dataset.icon;
  drawIconChoices(iconTarget);
};
$('sidebar-icon-swatches').onchange = (event) => {
  if (!iconTarget) return;
  iconTarget.pick.color = event.target.value;
  drawIconChoices(iconTarget);
};
$('sidebar-icon-close').onclick = () => closeIconPicker(iconTarget);
$('sidebar-icon-cancel').onclick = () => closeIconPicker(iconTarget);
$('sidebar-icon-apply').onclick = () => savePickedIcon(iconTarget);

const sidebarDays = () => ['7', '30', '90', '0'].find((days) => days === localStorage.getItem('sidebarDays')) ?? '0';
const NO_TOPIC = 'No topic';
let sessionView = localStorage.getItem('sessionView') === 'topics' ? 'topics' : 'folders';

function readGroupOrder() {
  try {
    const order = JSON.parse(localStorage.getItem('groupOrder'));
    return Array.isArray(order) ? order : [];
  } catch {
    return [];
  }
}

function saveGroupOrder(order) {
  try {
    localStorage.setItem('groupOrder', JSON.stringify(order));
  } catch {
    // Ordering stays for this session only.
  }
}

const spaceKey = (name) => 'workspace:' + name;

function placeGroup(key, workspace) {
  if (key.startsWith('workspace:')) deck.setWorkspaceParent(key.slice('workspace:'.length), workspace);
  else deck.setWorkspace(key, workspace);
}

function placeChat(chat, { workspace, group }) {
  for (const s of currentIndex.sessions) {
    if (s.chatId !== chat.chatId) continue;
    if (group !== undefined) deck.setGroup(s.id, group);
    deck.organize(s.id, { pinned: chat.pinned, space: workspace ?? '', tags: chat.tags });
  }
}

// ---- Drag and drop in the sidebar tree (tree-drag.mjs). A drop makes the same changes as the menus and always shows the undo bar.
// Folders view: a group is a folder, so a group or workspace can change workspace and position, a chat can join a workspace, and chats have no order.
// Topics view: the tree is the Projects tree, so every move is a Projects move (nest, reorder, loose chats) and Projects owns its undo.

const sideOwnerId = (key) => key.startsWith('workspace:') ? ownerKey('workspace', key.slice('workspace:'.length)) : ownerKey('group', key);
const sideItemId = (kind, id) => kind === 'chat' ? `chat:${id}` : sideOwnerId(id);
const sideSpace = (key) => key.slice('workspace:'.length);

// Multi-selection of chats: Ctrl or Shift click (aria-selected on the row); dragging one selected chat drags them all.
const sideSel = new Set();
let sideAnchor = null;
const sideChatItems = () => [...$('groups').querySelectorAll('[data-kind="chat"][data-id]')].filter((item) => !item.closest('.pinned, details:not([open])'));
const sideChatRow = (item) => item.matches('.chat-chain') ? item.firstElementChild : item;

function paintSideSel() {
  for (const item of $('groups').querySelectorAll('[data-kind="chat"][data-id]')) {
    sideChatRow(item).toggleAttribute('aria-selected', false);
    if (sideSel.has(item.dataset.id) && !item.closest('.pinned')) sideChatRow(item).setAttribute('aria-selected', 'true');
  }
}

function clearSideSel() {
  sideSel.clear();
  sideAnchor = null;
  paintSideSel();
}

function pickSideChat(id, range) {
  const ids = sideChatItems().map((item) => item.dataset.id);
  const active = currentIndex?.sessions.find((s) => s.id === activeId)?.chatId;
  const anchor = sideAnchor ?? (ids.includes(active) ? active : null);
  if (range && ids.includes(anchor)) {
    const [from, to] = [ids.indexOf(anchor), ids.indexOf(id)].sort((a, b) => a - b);
    sideSel.clear();
    for (const picked of ids.slice(from, to + 1)) sideSel.add(picked);
    sideAnchor = anchor;
  } else {
    if (!sideSel.size && ids.includes(active) && active !== id) sideSel.add(active);
    if (!sideSel.delete(id)) sideSel.add(id);
    sideAnchor = id;
  }
  paintSideSel();
}

$('groups').addEventListener('click', (event) => {
  const row = event.target.closest('.navrow');
  const item = row?.matches('[data-kind="chat"]') ? row : row?.matches('.chat-chain > .navrow:first-child') ? row.parentElement : null;
  if (!item || item.closest('.pinned')) return;
  if (event.ctrlKey || event.metaKey || event.shiftKey) {
    event.preventDefault();
    event.stopPropagation();
    pickSideChat(item.dataset.id, event.shiftKey && !event.ctrlKey && !event.metaKey);
  } else if (sideSel.size) clearSideSel();
}, true);
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && sideSel.size && !document.querySelector('dialog[open]')) clearSideSel();
});

function sideTitle(kind, id) {
  if (kind === 'chat') return chatsById.get(id)?.title ?? id;
  if (kind === 'ws') return sideSpace(id);
  return sessionView === 'topics' ? groupLabel(id) : folderName(id);
}

// The same words as a Projects move.
function sideMoveText(m) {
  const subject = m.ids.length > 1 ? t('projects.total', { count: m.ids.length.toLocaleString() }) : `“${sideTitle(m.kind, m.ids[0])}”`;
  if (m.beforeId && !m.into) return t('projects.moved-before', { subject, anchor: sideTitle(m.kind, m.beforeId) });
  const target = m.parentKind ? sideTitle(m.parentKind, m.parentId)
    : t(m.kind === 'chat' ? 'projects.loose-chats' : m.kind === 'ws' ? 'sidebar.workspaces' : 'sidebar.groups');
  return t('projects.moved-to', { subject, target });
}

// The workspace a group or workspace sits in now.
const sideParent = (key) => (key.startsWith('workspace:') ? currentIndex.workspaceParents?.[sideSpace(key)] : currentIndex.workspaces?.[key]) ?? '';

// The index answers a moment after the backend call; until then the local copy moves too, so the drop glides to its place.
function setSideParent(key, workspace, edits) {
  placeGroup(key, workspace);
  const space = key.startsWith('workspace:');
  const map = space ? (currentIndex.workspaceParents ??= {}) : (currentIndex.workspaces ??= {});
  const name = space ? sideSpace(key) : key;
  if (workspace) map[name] = workspace;
  else delete map[name];
  edits.push([space ? 'workspaceParents' : 'workspaces', name, workspace]);
}

function setSideChatSpace(chat, space, edits) {
  placeChat(chat, { workspace: space });
  for (const s of currentIndex.sessions) if (s.chatId === chat.chatId) s.space = space || undefined;
  delete currentIndex.rev; // This copy no longer matches the list the backend sent.
  edits.push(['sessions', chat.chatId, space]);
}

function redrawSide(edits) {
  const drawing = readSidebar(true, edits).catch((error) => drawIndexStatus({ error: String(error) }));
  if (edits) {
    sidebarMove = drawing;
    drawing.finally(() => { if (sidebarMove === drawing) sidebarMove = null; });
  }
  return drawing;
}

// Groups and workspaces already listed where a move lands, in order, without the ones being moved.
function sideKids(m) {
  const list = $('groups');
  const host = m.parentKind
    ? [...list.querySelectorAll(`details.tree[data-kind="${m.parentKind}"]`)].find((item) => item.dataset.id === m.parentId)?.querySelector(':scope > .tree__kids')
    : list.querySelector(`[data-zone="${m.kind === 'ws' ? 'ws' : 'grp'}"]`);
  return host ? [...host.querySelectorAll(':scope > details.tree')].map((item) => item.dataset.id).filter((id) => !m.ids.includes(id)) : [];
}

// Applies a move and returns what undoes it.
function moveInFolders(m, edits) {
  const workspace = m.parentKind === 'ws' ? sideSpace(m.parentId) : '';
  if (m.kind === 'chat') {
    const moved = m.ids.map((id) => chatsById.get(id)).filter(Boolean);
    const before = moved.map((chat) => [chat, chat.space ?? '']);
    for (const chat of moved) setSideChatSpace(chat, workspace, edits);
    return (edits) => { for (const [chat, space] of before) setSideChatSpace(chat, space, edits); };
  }
  const before = m.ids.map((key) => [key, sideParent(key)]);
  const order = readGroupOrder();
  const kids = sideKids(m);
  for (const key of m.ids) if (sideParent(key).toLowerCase() !== workspace.toLowerCase()) setSideParent(key, workspace, edits);
  const rest = order.filter((key) => !m.ids.includes(key));
  const at = m.beforeId ? rest.indexOf(m.beforeId) : rest.indexOf(kids.at(-1)) + 1 || -1;
  rest.splice(at < 0 ? rest.length : at, 0, ...m.ids);
  saveGroupOrder(rest);
  return (edits) => {
    for (const [key, parent] of before) if (sideParent(key) !== parent) setSideParent(key, parent, edits);
    saveGroupOrder(order);
  };
}

function moveInTopics(m) {
  return withSideModel((items) => {
    const sources = m.ids.map((id) => items.get(sideItemId(m.kind, id))).filter(Boolean);
    const parent = m.parentKind ? items.get(sideOwnerId(m.parentId)) : null;
    const anchor = m.beforeId ? items.get(sideItemId(m.kind, m.beforeId)) : null;
    if (sources.length !== m.ids.length || (m.parentKind && !parent) || (m.beforeId && !anchor)) return;
    return runProjectAction(() => relocateProjects(sources, parent, anchor, 'before'));
  });
}

function onSideMove(m) {
  // A workspace nests with the workspace call in both views; Projects keeps workspaces at the top.
  if (sessionView === 'topics' && !(m.kind === 'ws' && m.into)) {
    moveInTopics(m);
    return;
  }
  const edits = [];
  const undo = moveInFolders(m, edits);
  const draw = redrawSide(edits);
  showUndo(sideMoveText(m), () => {
    sideDrag.flip(() => {
      const edits = [];
      undo(edits);
      return redrawSide(edits);
    });
    showUndo(t('projects.undone'), null, true);
  });
  return draw;
}

// Which drops make sense: false shows "not allowed" there.
function acceptSideMove(m, T) {
  if (T.host.closest('.pinned')) return false;
  if (m.kind === 'ws') return true;
  if (sessionView === 'topics') {
    const items = projectModel.items;
    const sources = m.ids.map((id) => items.get(sideItemId(m.kind, id)));
    const parent = m.parentKind ? items.get(sideOwnerId(m.parentId)) : null;
    return sources.every(Boolean) && (!m.parentKind || parent) ? canPlace(sources, parent, items) : true;
  }
  if (m.kind === 'grp') return m.parentKind !== 'grp';
  // Chats have no order in the folders view: only joining another workspace is a move.
  if (m.parentKind !== 'ws') return false;
  const space = sideSpace(m.parentId).toLowerCase();
  return m.ids.some((id) => (chatsById.get(id)?.space ?? '').toLowerCase() !== space);
}

// A chat dragged out of the list onto the stage splits the pane under the pointer, or opens in it.
let paneAt = null;
function sideDragOutside(d) {
  const chat = d?.kind === 'chat' && d.ids.length === 1 ? chatsById.get(d.ids[0]) : null;
  if (!chat || !chats.has(activeId) || !$('term-area').contains(d.el)) {
    endPaneDrop();
    return false;
  }
  paneAt = showPaneDrop(d.x, d.y, chat.id, chat);
  return Boolean(paneAt) && !Split.refusal(splitBase(), chat.id, paneAt.target, paneAt.zone);
}

const sideDrag = treeDrag($('groups'), {
  canDrag: (kind, id, item) => !item.closest('.pinned') && !projectBusy && !(kind === 'ws' && spaceFilter),
  onStart: ({ ids }) => {
    if (!ids.some((id) => sideSel.has(id))) clearSideSel();
  },
  onMove: onSideMove,
  accept: acceptSideMove,
  onOutside: sideDragOutside,
  onDropOutside: () => {
    const at = dropAt;
    paneAt = null;
    endPaneDrop();
    dropOnPanes(at);
  },
  onEnd: () => {
    refusedPaneDrop(paneAt);
    paneAt = null;
  },
});


// sessions: how many a chat holds, shown only past one.
function sessionTip(session, sessions) {
  const rows = [
    [t('session.folder'), session.missing ? t('session.folder-removed', { folder: session.cwd }) : session.cwd],
    [t('session.last-active'), resetExact.format(new Date(session.lastAt))],
    session.startedAt && session.startedAt !== session.lastAt && [t('session.started'), resetExact.format(new Date(session.startedAt))],
    session.turns && [tp('session.prompts', session.turns), String(session.turns)],
  ].filter(Boolean);
  const status = projectChatStatus({ session }).getAttribute('aria-label');
  return [session.title, status, sessions > 1 && tp('chat.history.label', sessions),
    ...rows.map(([label, value]) => t('common.label-value', { label, value })), t('session.organize.tip')].filter(Boolean).join('\n');
}

function ageText(at) {
  const ms = Date.now() - at;
  if (ms < 60000) return t('sidebar.age.now');
  if (ms < 3600000) return t('sidebar.age.minutes', { count: Math.floor(ms / 60000) });
  if (ms < DAY_MS) return t('sidebar.age.hours', { count: Math.floor(ms / 3600000) });
  if (ms < 7 * DAY_MS) return t('sidebar.age.days', { count: Math.floor(ms / DAY_MS) });
  return t('sidebar.age.weeks', { count: Math.floor(ms / (7 * DAY_MS)) });
}
let sidebarClock;
function updateSidebarAges(root = $('groups')) {
  for (const age of root.querySelectorAll('[data-at]')) {
    if (age.closest('details:not([open])')) continue;
    const text = ageText(Number(age.dataset.at));
    if (age.textContent !== text) age.textContent = text;
  }
}
function startSidebarClock() {
  clearInterval(sidebarClock);
  if (document.hidden) return;
  updateSidebarAges();
  sidebarClock = setInterval(updateSidebarAges, 60000);
}
$('groups').addEventListener('toggle', (event) => {
  if (event.target.open && !document.hidden) updateSidebarAges(event.target);
}, true);

// side: a sidebar row, with a leading status icon and the chat's age at the end.
function sessionButton(session, side = false) {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = side ? 'navrow session' : 'session';
  button.dataset.session = session.id;
  if (side) {
    button.dataset.kind = 'chat';
    button.dataset.id = session.chatId ?? session.id;
  }
  // The list redraws once a day per session, so the tip is read again from the index on each hover.
  const sessions = session.earlier ? session.earlier.length + 1 : 0;
  const refreshTip = () => {
    const latest = currentIndex?.sessions?.find((s) => s.id === session.id) ?? session;
    button.dataset.tip = sessionTip(latest, sessions);
  };
  button.dataset.tip = session.title;
  button.addEventListener('pointerover', refreshTip);
  button.addEventListener('focusin', refreshTip);
  const title = document.createElement('span');
  title.className = side ? 'session__title navrow__t' : 'session__title';
  title.textContent = session.title;
  if (side) button.append(sideChatStatus(session));
  button.append(title);
  if (side) {
    if ((chatsById.get(session.chatId) ?? session).pinned) {
      const pin = icon('pin');
      pin.classList.add('icon--sm', 'icon--pin');
      button.append(pin);
    }
    const acts = node('span', 'navrow__acts');
    acts.append(sideButton('archive', t('sidebar.archive-chat'), () => archiveChat(session.chatId ?? session.id)));
    button.append(acts);
    const at = Date.parse(session.lastAt) || Number(session.lastAt);
    const age = node('span', 'navrow__meta', ageText(at));
    age.dataset.at = at;
    button.append(age);
  }
  setRowStatus(button, chats.get(session.id)?.status);
  button.oncontextmenu = (event) => sideChatMenu(session, button, event);
  button.onclick = () => resumeSession(session);
  return button;
}

function addFolderLabel(row, session) {
  const folder = document.createElement('span');
  folder.className = 'session__folder';
  folder.textContent = folderName(session.cwd);
  folder.dataset.tip = session.cwd;
  row.append(folder);
  return row;
}

// v3: a chat is one row; its earlier sessions load in the terminal above the latest one.
function chatElement(chat) {
  return sessionButton(chat, true);
}

// The strip over the guide line beside the children folds a branch (a group, a workspace or a chat's earlier sessions);
// the summary does the same from the keyboard. Pointing at the strip lights the line (.is-guide-hot).
const guideHit = (event) => {
  const kids = event.target instanceof Element && event.target.classList.contains('tree__kids') ? event.target : null;
  return kids && event.offsetX <= (parseFloat(getComputedStyle(kids).paddingInlineStart) || 0) ? kids : null;
};
let guideOn = null;
document.addEventListener('pointermove', (event) => {
  const kids = guideHit(event);
  if (kids === guideOn) return;
  guideOn?.classList.remove('is-guide-hot');
  guideOn = kids;
  kids?.classList.add('is-guide-hot');
}, { passive: true });
document.addEventListener('click', (event) => {
  const kids = guideHit(event);
  const owner = kids?.parentElement;
  if (!owner) return;
  if (owner.matches('details.tree')) owner.open = false;
  else return;
  guideOn = null;
  kids.classList.remove('is-guide-hot');
});

const groupLimit = () => Math.max(1, Number(localStorage.getItem('groupLimit')) || 10);

// A group longer than the limit shows its first chats and a row that shows the rest.
// Chats in a group or workspace: newest first, or by title when Organize says Name.
let sideSort = localStorage.getItem('sideSort') === 'name' ? 'name' : 'recent';
function setSideSort(order) {
  sideSort = order;
  localStorage.setItem('sideSort', order);
  drawnSignature = '';
  renderSessions(currentIndex);
}

function limitedChats(key, chats) {
  if (sideSort === 'name') chats = [...chats].sort((a, b) => (a.title ?? '').localeCompare(b.title ?? '', currentLanguage(), { numeric: true, sensitivity: 'base' }));
  const limit = groupLimit();
  if (chats.length <= limit) return chats.map((chat) => chatElement(chat));
  const all = openGroups.has(`more:${key}`);
  const more = node('button', 'navrow more', all ? t('sidebar.show-less') : tp('sidebar.show-more', chats.length - limit));
  more.type = 'button';
  more.onclick = () => {
    if (all) openGroups.delete(`more:${key}`);
    else openGroups.add(`more:${key}`);
    drawnSignature = '';
    renderSessions(currentIndex);
  };
  return [...(all ? chats : chats.slice(0, limit)).map((chat) => chatElement(chat)), more];
}

function moreButton(label, items, className = 'btn btn--icon group__new') {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = className;
  button.append(icon('more'));
  const text = t('sidebar.options', { label });
  button.dataset.tip = text;
  button.setAttribute('aria-label', text);
  button.onclick = (event) => {
    event.preventDefault();
    const { left, bottom } = button.getBoundingClientRect();
    openMenu(left, bottom + 4, items(), button);
  };
  return button;
}

function addMenu(summary, label, items) {
  summary.oncontextmenu = (event) => {
    event.preventDefault();
    openMenu(event.clientX, event.clientY, items());
  };
}

// The folder of a workspace's most recent chat, nested workspaces included.
const spaceFolder = (name) => currentIndex?.sessions.filter((s) => withinSpace(s.space ?? currentIndex.workspaces?.[chatsById.get(s.chatId)?.topic] ?? currentIndex.workspaces?.[s.cwd], name, currentIndex))
  .sort((a, b) => new Date(b.lastAt) - new Date(a.lastAt))[0]?.cwd;

// A folder group is not a Projects item: it can join a workspace, start a chat in its folder, change its look and list its servers.
// v3 order: Move to workspace, then New chat and the look, then MCP servers.
function folderGroupMenu(key, label, look) {
  fetchMcp({ folder: key }, 30_000);
  return [
    { label: t('menu.move-workspace'), icon: 'arrow-right', disabled: !spaceNames.length, sub: () => {
      const current = currentIndex?.workspaces?.[key];
      return [...spaceNames.map((name) => ({ label: name, icon: 'workspace', checked: name === current, run: () => placeGroup(key, name) })),
        ...(current ? [{ separator: true }, { label: t('organize.workspace.placeholder'), icon: 'x', run: () => placeGroup(key, '') }] : [])];
    } },
    { separator: true },
    { label: t('bar.new.label'), icon: 'chat', run: () => startChat(key) },
    ...look,
    { separator: true },
    { label: t('mcp.title'), icon: 'plug', run: () => openMcpDialog({ folder: key }) },
  ];
}

// The Projects menus and dialogs work on the full index, so it is read before they open.
async function withSideModel(run) {
  if (projectBusy) return;
  if (!frugalSettingsData && !frugalSettingsLoading) await loadFrugalSettings();
  await refreshProjectSessions();
  if (projectSessionsError) return projectUndo(t('sidebar.index.error', { error: projectSessionsError }), null, 4500);
  return run(projectModel.items);
}

function withSideProject(kind, name, anchor, run) {
  return withSideModel((items) => {
    const item = items.get(ownerKey(kind, name));
    if (item && anchor.isConnected) return run(item);
  });
}

function openSideMcp(item) {
  const folder = (item.kind === 'workspace' ? spaceFolder(item.name)
    : currentIndex.sessions.find((s) => chatsById.get(s.chatId)?.topic === item.name)?.cwd) ?? item.path;
  openExtensions('mcp', { type: item.kind, name: item.name, folder });
}

function sideButton(glyph, label, run, className = 'btn btn--ghost btn--xs btn--icon') {
  return projectIconButton(glyph, label, (event) => {
    event.preventDefault();
    event.stopPropagation();
    run(event.currentTarget);
  }, className);
}

// The v3 large-group note: a neutral "Large" chip beside the name opens the convert dialog.
function largeChip(count, go) {
  const chip = node('button', 'chip chip--accent lgnote__go', t('projects.large-chip'));
  chip.type = 'button';
  chip.prepend(icon('layers'));
  chip.dataset.tip = t('projects.large-tip', { count });
  chip.onclick = (event) => {
    event.preventDefault();
    event.stopPropagation();
    go(chip);
  };
  const note = node('span', 'lgnote');
  note.append(chip);
  return note;
}

function addNodeActions(summary, kind, name, count) {
  const acts = actsOf(summary);
  if (kind === 'group' && projectLargeNote(ownerKey(kind, name), count)) {
    summary.classList.add('has-lg');
    acts.before(largeChip(count, (button) => withSideProject(kind, name, button, (item) => convertProjectDialog(item, button))));
    acts.append(sideButton('eye-off', t('projects.large-skip'), (button) => withSideProject(kind, name, button, (item) => setProjectNoSuggest([item], true))));
  }
  // v3: group and workspace rows have no buttons; everything is on the right-click menu (or the menu key).
  summary.oncontextmenu = (event) => {
    event.preventDefault();
    const { clientX, clientY } = event;
    withSideProject(kind, name, summary, (item) => (clientX || clientY ? nodeMenu(item, summary, clientX, clientY) : nodeMenu(item, summary)));
  };
}

const groupLabel = (key) => key === NO_TOPIC ? t('sidebar.no-topic') : key;

// A group's or workspace's children, listed inside it beside its guide line; empty shows the hint.
function chatList(elements, className = 'tree__kids', empty = '') {
  const list = node('div', className);
  if (elements.length || !empty) list.append(...elements);
  else list.append(node('p', 'tree__empty', empty));
  return list;
}

// The row's actions sit in .navrow__acts before the count: hovering or focusing the row swaps the count for them.
function treeSummary(mark, label, count) {
  const summary = node('summary', 'navrow');
  const chevron = icon('chevron');
  chevron.classList.add('icon--sm', 'tree__chev');
  mark.classList.add('tree__glyph');
  summary.append(chevron, mark, node('span', 'navrow__t', label), node('span', 'navrow__acts'), node('span', 'navrow__meta', count));
  return summary;
}
const actsOf = (summary) => summary.querySelector(':scope > .navrow__acts');

// kind: 'ws' (workspace) or 'grp' (group); data-kind and data-id are what the drag step reads.
function treeElement(key, kind) {
  const element = node('details', kind === 'ws' ? 'tree tree--ws' : 'tree tree--grp');
  element.open = openGroups.has(key);
  element.dataset.kind = kind;
  element.dataset.id = key;
  element.dataset.treeKey = key;
  element.ontoggle = () => {
    if (!element.isConnected || element.open === openGroups.has(key)) return;
    if (element.open) openGroups.add(key);
    else openGroups.delete(key);
    saveOpenGroups();
  };
  return element;
}

const sideChats = (ids) => ids.map((id) => chatsById.get(id));

function groupElement({ name: key, chats: ids }) {
  const chats = sideChats(ids);
  const group = treeElement(key, 'grp');
  const label = folderName(key);
  const target = { kind: 'group', name: key, label, fallback: 'folder', chats: () => chats };
  const summary = treeSummary(sidebarMark(target, sidebarIcon(target)), label, chats.length);
  summary.dataset.tip = key;
  addMenu(summary, label, () => folderGroupMenu(key, label, sidebarIconMenu(target, summary)));
  group.append(summary, chatList(limitedChats(key, chats), 'tree__kids', t('sidebar.empty.group')));
  return group;
}

function folderBranchElement(branch) {
  return branch.kind === 'workspace' ? workspaceElement(branch) : groupElement(branch);
}

function workspaceElement(workspace) {
  const key = spaceKey(workspace.name);
  const group = treeElement(key, 'ws');
  group.dataset.workspace = workspace.name;
  const { name } = workspace;
  const target = {
    kind: 'workspace', name, label: name, fallback: 'workspace',
    chats: () => [...chatsById.values()].filter((chat) => withinSpace(
      chat.space ?? currentIndex.workspaces?.[chat.cwd], name, currentIndex,
    )),
  };
  const { count } = workspace;
  const summary = treeSummary(sidebarMark(target, sidebarIcon(target)), name, count);
  summary.dataset.tip = name;
  addNodeActions(summary, 'workspace', name, count);
  group.append(
    summary,
    chatList([...workspace.branches.map(folderBranchElement), ...limitedChats(key, sideChats(workspace.chats))], 'tree__kids', t('sidebar.empty.workspace')),
  );
  return group;
}

const sideSubtreeChats = (item) => [...sideChats(item.chats), ...item.branches.flatMap(sideSubtreeChats)];

// A workspace or group of the topic view, from the same tree as Settings > Projects.
function projectElement(item) {
  const { kind, name } = item;
  const workspace = kind === 'workspace';
  const key = workspace ? spaceKey(name) : name;
  const group = treeElement(key, workspace ? 'ws' : 'grp');
  if (workspace) group.dataset.workspace = name;
  const target = { kind, name, label: name, fallback: workspace ? 'workspace' : 'topic', chats: () => sideSubtreeChats(item) };
  const summary = treeSummary(sidebarMark(target, sidebarIcon(target)), name, item.count);
  summary.dataset.tip = name;
  addNodeActions(summary, kind, name, item.count);
  group.append(
    summary,
    chatList([...item.branches.map(projectElement), ...limitedChats(key, sideChats(item.chats))], 'tree__kids', t(workspace ? 'sidebar.empty.workspace' : 'sidebar.empty.group')),
  );
  return group;
}

// Sections that have rows, each under its label and apart from the next by a separator.
function sideZones(zones, lead = false) {
  const out = [];
  for (const [zone, label, elements] of zones) {
    if (!elements.length) continue;
    if (lead || out.length) out.push(node('div', 'nav__sep'));
    const section = node('div', 'nav');
    section.dataset.zone = zone;
    section.append(node('div', 'nav__label', label), ...elements);
    out.push(section);
  }
  return out;
}

function indexStatus({ indexing, sessions, error, progress }) {
  if (error) return t('sidebar.index.error', { error });
  if (indexing && progress?.total) return tp('sidebar.index.progress', progress.total, { done: progress.done.toLocaleString(), count: progress.total.toLocaleString(), percent: Math.floor(100 * progress.done / progress.total) });
  if (sessions.length) return '';
  return indexing ? t('sidebar.index.loading') : t('sidebar.index.empty');
}

function pinnedElement(sessions) {
  const section = document.createElement('section');
  section.className = 'pinned';
  section.append(node('div', 'nav__label', t('sidebar.pinned')), chatList(sessions.map((chat) => chatElement(chat)), 'nav'));
  return section;
}

// True when workspace name is space or sits inside it, at any depth.
function withinSpace(name, space, index) {
  const parents = new Map(Object.entries(index.workspaceParents ?? {}).map(([child, parent]) => [child.toLowerCase(), parent]));
  for (let at = name, depth = 0; at && depth < 50; at = parents.get(at.toLowerCase()), depth++) {
    if (at.toLowerCase() === space.toLowerCase()) return true;
  }
  return false;
}

function* workspaceEntries(spaces, depth = 0) {
  for (const workspace of spaces.toSorted((a, b) => a.name.localeCompare(b.name, 'en-US'))) {
    yield { workspace, depth };
    yield* workspaceEntries(workspace.spaces, depth + 1);
  }
}

function drawSpaces(side) {
  const label = t('sidebar.all-workspaces');
  const source = side.pickerSignature + label;
  if (source !== spacePickerSource) {
    spacePickerSource = source;
    spaceOptions = [
      { value: '', label, icon: 'workspace', count: side.chats.length, depth: 0 },
      ...Array.from(workspaceEntries(side.picker), ({ workspace, depth }) => ({
        value: workspace.name.toLowerCase(), label: workspace.name, icon: workspace.spaces.length ? 'workspace' : 'topic',
        count: workspace.count, depth,
      })),
    ];
    // Replacing the options closes an open picker.
    const view = JSON.stringify(spaceOptions);
    if (view !== drawnSpaces) {
      drawnSpaces = view;
      for (const option of spaceSelect.querySelectorAll('option')) option.remove();
      spaceSelect.append(...spaceOptions.map(({ label, icon: name, count, depth }, index) => {
        const option = node('option');
        option.value = String(index);
        option.style.setProperty('--depth', depth);
        option.append(icon(name), label, ' ', node('span', 'meta', count));
        return option;
      }));
    }
  }
  spaceSelect.value = String(spaceOptions.findIndex((option) => option.value === spaceFilter));
}

let drawnView;
let sideSeen = null;
const spaceSelect = $('space-filter');
let drawnSpaces = '';
let spacePickerSource = '';
let spaceFilter = '';
let spaceNames = [];
let spaceOptions = [];
let groupNames = [];

function drawIndexStatus(index) {
  const status = indexStatus(index);
  $('index-status').hidden = !status;
  $('index-status').textContent = status;
  const progress = $('index-progress');
  progress.hidden = !(index.indexing && index.progress?.total);
  if (!progress.hidden) {
    progress.max = index.progress.total;
    progress.value = index.progress.done;
  }
}

function renderSessions(index) {
  if (!index) return;
  const first = index.cached && !currentIndex?.cached;
  const started = first ? performance.now() : null;
  const side = index.sidebar ?? currentIndex?.sidebar;
  index.sidebar = side;
  currentIndex = index;
  if (sidebarImages.size) {
    const files = new Set(Object.values(index.sidebarIcons ?? {}).flatMap((icons) =>
      Object.values(icons).filter((icon) => icon.type === 'image').map((icon) => icon.value)));
    for (const file of sidebarImages.keys()) if (!files.has(file)) sidebarImages.delete(file);
  }
  refreshHistories(index);
  for (const chat of chats.values()) {
    const session = chat.pendingSpace && index.sessions.find((s) => s.id === chat.id);
    if (!session) continue;
    deck.organize(session.id, { pinned: Boolean(session.pinned), space: chat.pendingSpace, tags: session.tags ?? [] });
    delete chat.pendingSpace;
  }
  dropIndexedStarts(index.sessions);
  if (!index.indexing && !index.error && localStorage.getItem('externalImported') === null) {
    localStorage.setItem('externalImported', 'true');
    if (localStorage.getItem('showExternal') !== 'false' && index.externalCount) {
      deck.getAllSessions().then((sessions) => deck.importSessions(sessions.filter((s) => !s.deck).map((s) => s.id)))
        .catch((error) => deck.debugLog('index', `Could not import external sessions: ${error}`));
    }
  }
  if ((index.cached || !index.indexing) && !restored && !restoring) restoreChats(index);
  drawIndexStatus(index);
  if (projectsVisible() && !projectBusy) paintProjectIndex();
  queueProjectRefresh();

  if (!side) return;

  const signature = JSON.stringify([side.signature, projectThreshold(localStorage.getItem('projectsLargeGroup')),
    projectSuggest(), localStorage.getItem('projectsNoSuggest')]);
  if (signature === drawnSignature) {
    updateExternalCount();
    return;
  }
  drawnSignature = signature;

  chatsById.clear();
  for (const chat of side.chats) chatsById.set(chat.chatId, chat);
  spaceFilter = side.filter;
  drawSpaces(side);
  const byName = (a, b) => a.localeCompare(b, 'en-US');
  spaceNames = side.spaceNames.toSorted(byName);
  groupNames = side.groupNames.toSorted(byName);
  if (side.order.length !== readGroupOrder().length) saveGroupOrder(side.order);
  const pinned = sideChats(side.pinned);
  const branch = side.topics ? projectElement : folderBranchElement;
  const focused = document.activeElement?.dataset?.session;
  const focusedRow = document.activeElement?.closest('.tree > summary');
  const focusedButton = focusedRow && [...focusedRow.querySelectorAll('button')].indexOf(document.activeElement);
  const list = $('groups');
  list.replaceChildren(
    ...(pinned.length ? [pinnedElement(pinned)] : []),
    ...sideZones([
      ['ws', t('sidebar.workspaces'), [...side.workspaces.map(branch), ...side.emptyWorkspaces.map(projectElement)]],
      ['grp', t('sidebar.groups'), [...side.groups.map(branch), ...side.emptyGroups.map(projectElement)]],
      ['none', t('sidebar.no-topic'), limitedChats(NO_TOPIC, sideChats(side.loose))],
    ], pinned.length > 0),
  );
  // Only a change of view fades: the list also rebuilds while transcripts update.
  const view = JSON.stringify([side.topics, spaceFilter]);
  // Rows that were not there on the last draw of this view slide in, as deck.html does.
  const keyed = [...list.querySelectorAll('[data-session], details.tree > summary')];
  const rowKey = (row) => row.dataset.session ?? row.parentElement.dataset.treeKey;
  if (view === drawnView && sideSeen) for (const row of keyed) if (!sideSeen.has(rowKey(row))) row.classList.add('is-row-new');
  sideSeen = new Set(keyed.map(rowKey));
  if (view !== drawnView) {
    drawnView = view;
    list.classList.remove('fade-in');
    void list.offsetWidth;
    list.classList.add('fade-in');
  }
  paintSideSel();
  markActiveSession();
  if (focused) list.querySelector(`[data-session="${focused}"]`)?.focus();
  if (focusedRow) {
    focusSidebarButton(sidebarRow(focusedRow.parentElement.dataset.treeKey), focusedButton);
  }
  render();
  updateExternalCount();
  if (first) deck.debugLog('index', `Cached sidebar rendered ${index.sessions.length} sessions in ${Math.round(performance.now() - started)} ms`);
}

const palette = $('palette');
const paletteQuery = $('palette-query');
const paletteList = $('palette-list');
let paletteSessions = [];
let paletteRow = 0;
let paletteChoose = null;
// Message matches arrive after the title matches; an AI answer replaces both until the query changes.
let paletteFound = null;
let paletteAi = null;
let paletteError = '';
let paletteLoading = '';
let paletteSearch = 0;
let paletteTimer = 0;

const paletteOptions = () => [...paletteList.querySelectorAll('[role="option"]')];
function selectPaletteRow(index) {
  paletteRow = index;
  const options = paletteOptions();
  options.forEach((row, i) => row.setAttribute('aria-selected', String(i === index)));
  const row = options[index];
  if (row) {
    paletteQuery.setAttribute('aria-activedescendant', row.id);
    row.scrollIntoView({ block: 'nearest' });
  } else {
    paletteQuery.removeAttribute('aria-activedescendant');
  }
}

function chooseFromPalette(session) {
  palette.close();
  paletteChoose(session);
}

// v3 palette row: glyph, title, then folder and age; a matching message shows in its tooltip.
function paletteRowOf(glyph, label, meta, run) {
  const row = Object.assign(node('button', 'navrow'), { type: 'button', role: 'option', tabIndex: -1 });
  row.append(icon(glyph), node('span', 'navrow__t', label), meta);
  row.onclick = run;
  return row;
}

function paletteOption(session) {
  const meta = node('span', 'navrow__meta', [folderName(session.cwd), ageText(Date.parse(session.lastAt))].filter(Boolean).join(' · '));
  const row = paletteRowOf('terminal', session.title, meta, () => chooseFromPalette(session));
  row.dataset.tip = paletteFound?.get(session.id) ?? session.cwd;
  return row;
}

// Commands show in the main palette only, matched by name; a shortcut shows when it has one.
function paletteCommands() {
  if ($('palette-ai').hidden) return [];
  const query = paletteQuery.value.trim().toLocaleLowerCase();
  const kbd = (keys) => {
    const element = node('kbd');
    element.textContent = keys ? keys.replaceAll('+', ' ') : '';
    element.hidden = !keys;
    return element;
  };
  return [
    ['palette.cmd.new', 'plus', '', () => $('new').click(), $('new').disabled],
    ['split.button.label', 'layout-cols', 'Ctrl+\\', () => $('split-view').click(), $('split-view').disabled],
    ['palette.cmd.settings', 'sliders', '', () => openSettings(), false],
    ['palette.cmd.rec', 'rec', shortcutOf('rec'), () => toggleRecorder(), false],
  ].filter(([key, , , , off]) => !off && t(key).toLocaleLowerCase().includes(query))
    .map(([key, glyph, keys, run]) => paletteRowOf(glyph, t(key), kbd(keys), () => { palette.close(); run(); }));
}

function paletteGroup(label, rows) {
  const group = node('div', 'nav');
  group.setAttribute('role', 'group');
  group.setAttribute('aria-label', label);
  group.append(node('div', 'nav__label', label), ...rows);
  return group;
}

// Until the search answers, titles are matched here; a filter such as folder: only means something to the search.
const PALETTE_FILTER = /\b(?:folder|account|file|tool|before|after):/i;
function drawPalette() {
  const byId = new Map(paletteSessions.map((session) => [session.id, session]));
  const titled = PALETTE_FILTER.test(paletteQuery.value) ? [] : matchSessions(paletteSessions, paletteQuery.value);
  const matches = paletteAi ?? (paletteFound ? [...paletteFound.keys()].map((id) => byId.get(id)).filter(Boolean) : titled);
  const commands = paletteLoading || paletteError ? [] : paletteCommands();
  paletteList.replaceChildren(...[
    matches.length && paletteGroup(t('palette.list.label'), matches.map(paletteOption)),
    commands.length && paletteGroup(t('info.commands.label'), commands),
  ].filter(Boolean));
  paletteOptions().forEach((row, i) => { row.id = `palette-option-${i}`; });
  const empty = !matches.length && !commands.length;
  $('palette-empty').textContent = paletteLoading || paletteError || t('palette.empty');
  const query = $('palette-query').value.trim();
  $('palette-empty-text').textContent = empty && !paletteLoading && !paletteError ? (query ? t('palette.empty-query', { query }) : t('palette.empty-text')) : '';
  $('palette-state').hidden = !empty && !paletteLoading && !paletteError;
  $('palette-retry').hidden = !paletteError;
  selectPaletteRow(empty ? -1 : 0);
}

function resetPaletteSearch() {
  paletteSearch += 1;
  clearTimeout(paletteTimer);
  paletteFound = null;
  paletteAi = null;
  paletteError = '';
  paletteLoading = '';
}

function searchMessages() {
  resetPaletteSearch();
  const query = paletteQuery.value.trim();
  const search = paletteSearch;
  paletteLoading = query.length >= 2 ? t('palette.searching-messages') : '';
  drawPalette();
  if (!paletteLoading) return;
  paletteTimer = setTimeout(async () => {
    if (!palette.open) return;
    const found = await deck.findMessages(query).catch((error) => (console.warn('Message search failed', error), null));
    if (search !== paletteSearch || !palette.open) return;
    paletteLoading = '';
    if (found) paletteFound = new Map(found.map(({ id, snippet }) => [id, snippet]));
    else {
      paletteError = t('palette.error.messages');
      $('palette-retry').onclick = searchMessages;
    }
    drawPalette();
  }, 200);
}

async function askAi() {
  const query = paletteQuery.value.trim();
  const button = $('palette-ask');
  if (!query || button.disabled || paletteQuery.readOnly) return;
  resetPaletteSearch();
  const search = paletteSearch;
  button.disabled = true;
  button.setAttribute('aria-busy', 'true');
  button.querySelector('span').textContent = t('palette.ask.pending');
  paletteLoading = t('palette.searching-ai');
  drawPalette();
  const reply = await deck.searchAi({ effort: $('palette-effort').value, rename: false, excerpts: sendsExcerpts() }, query)
    .catch((error) => ({ error: String(error) }));
  button.disabled = false;
  button.removeAttribute('aria-busy');
  button.querySelector('span').textContent = t('palette.ask.label');
  if (search !== paletteSearch || !palette.open) return;
  paletteLoading = '';
  if (reply.error) {
    console.warn('AI search failed', reply.error);
    paletteError = t('palette.error.ai');
    $('palette-retry').onclick = askAi;
  } else if (!reply.stopped) {
    const byId = new Map(paletteSessions.map((session) => [session.id, session]));
    paletteAi = (reply.ids ?? []).map((id) => byId.get(id)).filter(Boolean);
  }
  drawPalette();
}

$('palette-ask').onclick = askAi;

async function loadPalette(load) {
  resetPaletteSearch();
  const search = paletteSearch;
  paletteSessions = [];
  paletteQuery.readOnly = true;
  $('palette-ai').hidden = true;
  paletteLoading = t('palette.loading');
  drawPalette();
  let sessions;
  try {
    sessions = await load();
  } catch {
    sessions = null;
  }
  if (search !== paletteSearch || !palette.open) return;
  paletteLoading = '';
  if (!sessions) {
    paletteError = t('palette.error.load');
    $('palette-retry').onclick = () => loadPalette(load);
  } else {
    paletteSessions = sessions;
    paletteQuery.readOnly = false;
    $('palette-ai').hidden = load !== deck.getAllSessions;
  }
  drawPalette();
}

async function showPalette(load, choose, placeholder = t('palette.query.placeholder')) {
  if (palette.open) {
    palette.close();
    return;
  }
  paletteChoose = choose;
  paletteQuery.placeholder = placeholder;
  paletteQuery.value = '';
  $('palette-ask').dataset.tip = `${t('palette.ask.tip')}. ${t(sendsExcerpts() ? 'palette.privacy.excerpts' : 'palette.privacy.standard')}`;
  palette.showModal();
  await loadPalette(load);
}

async function togglePalette() {
  await showPalette(deck.getAllSessions, resumeSession, t('palette.query.commands'));
}

paletteQuery.oninput = searchMessages;

paletteQuery.onkeydown = (event) => {
  const count = paletteOptions().length;
  if (event.key === 'Enter' && event.ctrlKey && !$('palette-ai').hidden) {
    event.preventDefault();
    askAi();
  } else if (event.key === 'Enter') {
    event.preventDefault();
    paletteOptions()[paletteRow]?.click();
  } else if (count && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
    event.preventDefault();
    selectPaletteRow((paletteRow + (event.key === 'ArrowDown' ? 1 : count - 1)) % count);
  }
};

// Capture phase: xterm must never see this key, and Ctrl+K stays with the TUI (delete to end of line).
window.addEventListener('keydown', (event) => {
  const palette = matchesShortcut(event, 'palette');
  const record = !document.querySelector('dialog:modal') && matchesShortcut(event, 'rec') && (recorderOn() || recorder.recording) && !$('record').disabled;
  if (!palette && !record) return;
  event.preventDefault();
  event.stopPropagation();
  if (event.repeat) return;
  if (palette) togglePalette();
  else toggleRecorder();
}, true);

function showUndo(text, undo = null, status = false, duration) {
  const action = undo && !status ? { label: t('common.undo'), tip: t('undo.run.tip'), run: () => undo() } : null;
  const short = summaries.view('notifications', text);
  const displayed = short === text ? text : `${short} ${t('summary.show-original')}`;
  notifications.show({
    key: 'undo',
    title: text,
    actions: action ? [action] : [],
    duration: duration ?? noticeDuration(displayed, Boolean(action)),
  });
}

// Newest first. A session that is not the first of its chat names that chat; opening one brings its chat back.
// v3: the Archived button turns the sidebar list into the archived chats, newest first; a row opens its chat, its action unarchives it.
async function drawArchived() {
  const all = await deck.getAllSessions();
  const byId = new Map(all.map((s) => [s.id, s]));
  const archived = all.filter((s) => s.archived).sort((a, b) => b.archivedAt.localeCompare(a.archivedAt));
  const list = $('archived-list');
  const syncEmpty = () => { $('archived-empty').hidden = list.childElementCount > 0; };
  list.replaceChildren(...archived.map((session) => {
    const row = node('div', 'navrow');
    row.role = 'button';
    row.tabIndex = 0;
    const chat = byId.get(session.chatId);
    row.dataset.tip = session.chatId !== session.id && chat ? t('organize.archived-from', { title: chat.title }) : session.cwd;
    const mark = icon('archive');
    mark.classList.add('icon--sm');
    const acts = node('span', 'navrow__acts');
    acts.append(sideButton('undo', t('organize.unarchive'), () => {
      deck.setArchived([session.id], false);
      row.remove();
      syncEmpty();
      showUndo(t('organize.unarchive-tip'), () => deck.setArchived([session.id], true).then(drawArchived));
    }));
    row.append(mark, node('span', 'navrow__t', session.title), acts, node('span', 'navrow__meta', ageText(Date.parse(session.archivedAt))));
    row.onclick = () => resumeSession(session);
    row.onkeydown = (event) => {
      if (event.target === row && (event.key === 'Enter' || event.key === ' ')) {
        event.preventDefault();
        resumeSession(session);
      }
    };
    return row;
  }));
  syncEmpty();
}
$('archived').onclick = async () => {
  const on = $('archived').ariaPressed !== 'true';
  $('archived').ariaPressed = String(on);
  if (on) await drawArchived();
  $('groups').hidden = $('space-filter').hidden = on;
  $('archived-view').hidden = !on;
};

const menu = $('menu');
let menuSource;
menu.addEventListener('beforetoggle', (event) => {
  if (event.newState === 'closed' && menuSource?.hasAttribute('aria-expanded')) menuSource.ariaExpanded = 'false';
});
settingsDialog.addEventListener('close', () => {
  if (settingsDialog.contains(menu)) menu.hidePopover();
});

// A source inside another popover nests the menu in it, so opening the menu leaves that popover open.
// One menu row. sub: () => entries opens the v3 submenu beside it; checkbox: a menuitemcheckbox.
function menuEntry({ label, run, danger, checked, checkbox, icon: glyph, separator, depth, tip, head, off, kbd, disabled, sub }) {
  if (separator) return Object.assign(node('div', 'menu__separator'), { role: 'separator' });
  if (head) return node('p', 'menu__head', head);
  const item = document.createElement('button');
  item.type = 'button';
  item.className = 'menu__item';
  item.role = checkbox !== undefined ? 'menuitemcheckbox' : checked === undefined ? 'menuitem' : 'menuitemradio';
  if (checked !== undefined || checkbox !== undefined) item.ariaChecked = String(Boolean(checked ?? checkbox));
  item.toggleAttribute('data-danger', Boolean(danger));
  item.textContent = label;
  if (tip) item.dataset.tip = tip;
  if (glyph) item.prepend(icon(glyph));
  if (kbd) item.append(node('kbd', 'menu__kbd', kbd));
  if (disabled) item.disabled = true;
  if (off || disabled) item.setAttribute('aria-disabled', 'true');
  if (off) item.dataset.tip = off;
  if (depth) item.style.setProperty('--menu-depth', depth);
  if (sub) {
    const chevron = icon('chevron');
    chevron.classList.add('icon--sm', 'menu__sub');
    item.append(chevron);
    item.setAttribute('aria-haspopup', 'menu');
    item.ariaExpanded = 'false';
    item.onclick = item.onpointerenter = () => !disabled && openMenuSub(item, sub());
    return item;
  }
  item.onclick = () => {
    if (off || disabled) return;
    closeMenuSub();
    menu.hidePopover();
    run();
  };
  return item;
}

const menuSub = $('menu-sub');
let menuSubFor = null;
function closeMenuSub() {
  if (menuSub.matches(':popover-open')) menuSub.hidePopover();
}
// Opens beside its row, on the left when the right has no room, as the v3 cm-sub.
function openMenuSub(parent, items) {
  if (menuSubFor === parent && menuSub.matches(':popover-open')) return;
  closeMenuSub();
  if (menuSub.parentElement !== menu.parentElement) menu.parentElement.append(menuSub);
  menuSub.replaceChildren(...items.map(menuEntry));
  menuSubFor = parent;
  parent.ariaExpanded = 'true';
  menuSub.showPopover({ source: parent });
  const z = deckScale();
  const rect = parent.getBoundingClientRect();
  const width = menuSub.offsetWidth * z;
  const fits = rect.right + width <= innerWidth - parseFloat(token('--space-xs')) * z;
  menuSub.toggleAttribute('data-flip', !fits);
  placePopup(menuSub, { x: fits ? rect.right : rect.left - width, y: rect.top - parseFloat(token('--space-2xs')) * z, pad: parseFloat(token('--space-xs')) * z });
}
menuSub.addEventListener('toggle', (event) => {
  if (event.newState !== 'closed' || !menuSubFor) return;
  menuSubFor.ariaExpanded = 'false';
  menuSubFor = null;
});
menu.addEventListener('pointerover', (event) => {
  const item = event.target.closest('.menu__item');
  if (item && !item.hasAttribute('aria-haspopup')) closeMenuSub();
});

function openMenu(x, y, items, source, position = { x, y }) {
  if (menu.matches(':popover-open')) menu.hidePopover();
  menu.toggleAttribute('data-dock', source === dockMore);
  // A menu inside a modal must be its descendant to receive focus and clicks.
  const parent = source?.closest('dialog') ?? document.body;
  if (menu.parentElement !== parent) parent.append(menu);
  closeMenuSub();
  menu.replaceChildren(...items.map(menuEntry));
  menu.showPopover({ source });
  menuSource = source;
  if (source?.hasAttribute('aria-expanded')) source.ariaExpanded = 'true';
  placePopup(menu, position);
  menu.querySelector('button:not(:disabled)')?.focus();
}

function openAnchoredMenu(anchor, items, above = false) {
  openMenu(undefined, undefined, items, anchor, { anchor: anchor.getBoundingClientRect(), above });
}

menu.onkeydown = tabsMoreMenu.onkeydown = menuSub.onkeydown = (event) => {
  const focused = document.activeElement;
  if (event.key === 'ArrowRight' && focused?.getAttribute('aria-haspopup') === 'menu' && event.currentTarget === menu) {
    event.preventDefault();
    focused.click();
    menuSub.querySelector('.menu__item:not(:disabled)')?.focus();
    return;
  }
  if ((event.key === 'ArrowLeft' || event.key === 'Escape') && event.currentTarget === menuSub) {
    event.preventDefault();
    event.stopPropagation();
    const parent = menuSubFor;
    closeMenuSub();
    parent?.focus();
    return;
  }
  if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
  const items = [...event.currentTarget.querySelectorAll('.menu__item:not(:disabled)')];
  if (!items.length) return;
  event.preventDefault();
  items[(items.indexOf(document.activeElement) + (event.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length].focus();
};

const askDialog = $('ask-dialog');
let askRun = null;
let askNames = [];

function ask({ title, text, value = null, names = [], action, danger = false, run }) {
  const input = $('ask-value');
  $('ask-title').textContent = title;
  $('ask-text').textContent = text;
  $('ask-field').hidden = value === null;
  input.disabled = value === null;
  setComboValue(input, value ?? '');
  askNames = names;
  askRun = run;
  $('ask-submit').textContent = action;
  $('ask-submit').classList.toggle('btn--accent', !danger);
  $('ask-submit').classList.toggle('btn--danger', danger);
  askDialog.showModal();
  if (value !== null) input.select();
}

$('ask-form').onsubmit = () => {
  const input = $('ask-value');
  askRun((input.dataset.selectedValue ?? input.value).trim());
};
$('ask-cancel').onclick = () => askDialog.close();
// The v3 context button has no popover: limits and accounts live in Settings > Accounts.
$('usage-open').onclick = () => {
  settingsSubs.accounts = 'accounts';
  openSettings('accounts');
};

// A translated group label can share its spelling with a user-defined group.
function setComboValue(input, value, label = value) {
  input.value = label;
  if (label === value) delete input.dataset.selectedValue;
  else input.dataset.selectedValue = value;
}

// The native datalist popup cannot be styled, so these fields share the app's list.
function attachCombo(input, names) {
  const list = document.createElement('div');
  list.id = `${input.id}-list`;
  list.className = 'menu combo';
  list.popover = 'manual';
  list.role = 'listbox';
  input.closest('label').after(list);
  input.style.anchorName = `--${list.id}`;
  list.style.positionAnchor = `--${list.id}`;
  input.role = 'combobox';
  input.setAttribute('aria-controls', list.id);
  input.setAttribute('aria-autocomplete', 'list');
  input.setAttribute('aria-expanded', 'false');
  let row = -1;
  const isOpen = () => list.matches(':popover-open');
  const close = () => {
    if (isOpen()) list.hidePopover();
    input.setAttribute('aria-expanded', 'false');
    input.removeAttribute('aria-activedescendant');
    row = -1;
  };
  const mark = (index) => {
    row = index;
    [...list.children].forEach((item, i) => item.setAttribute('aria-selected', String(i === index)));
    if (index < 0) return input.removeAttribute('aria-activedescendant');
    list.children[index].scrollIntoView({ block: 'nearest' });
    input.setAttribute('aria-activedescendant', list.children[index].id);
  };
  const open = (query) => {
    // An entry is a name, or { name, branch: 'mid' | 'last', pick } for a row of a tree; a search shows the rows flat.
    const matches = names().map((entry) => (typeof entry === 'string' ? { name: entry } : entry)).filter(({ name }) => name.toLowerCase().includes(query));
    list.replaceChildren(...matches.map(({ name, value = name, branch, pick }, i) => {
      const item = document.createElement('button');
      item.type = 'button';
      item.id = `${list.id}-${i}`;
      item.className = 'menu__item';
      if (branch && !query) item.classList.add('branch', ...(branch === 'last' ? ['branch--last'] : []));
      item.role = 'option';
      item.tabIndex = -1;
      item.textContent = name;
      item.onmousedown = (event) => event.preventDefault();
      item.onclick = () => {
        if (pick) pick();
        else setComboValue(input, value, name);
        close();
      };
      return item;
    }));
    if (!matches.length) return close();
    if (!isOpen()) list.showPopover();
    input.setAttribute('aria-expanded', 'true');
    mark(-1);
  };
  input.addEventListener('click', () => (isOpen() ? close() : open('')));
  input.addEventListener('input', () => {
    delete input.dataset.selectedValue;
    open(input.value.trim().toLowerCase());
  });
  input.addEventListener('blur', close);
  input.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowDown' && !isOpen()) {
      event.preventDefault();
      open('');
    } else if (!isOpen()) {
      return;
    } else if (event.key === 'Escape') {
      event.preventDefault();
      close();
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const count = list.children.length;
      mark(event.key === 'ArrowDown' ? (row + 1) % count : (row <= 0 ? count : row) - 1);
    } else if (event.key === 'Enter' && row >= 0) {
      event.preventDefault();
      list.children[row].click();
    }
  });
}

spaceSelect.onchange = () => {
  spaceFilter = spaceOptions[Number(spaceSelect.value)].value;
  redrawSide();
};

const viewRadios = document.querySelectorAll('input[name="session-view"]');

function setSessionView(view) {
  sessionView = view;
  localStorage.setItem('sessionView', view);
  for (const radio of viewRadios) radio.checked = radio.value === view;
  redrawSide();
}

// An error stays. Success clears after a few seconds, unless a later status replaced it.
const STATUS_MS = 4000;
const statusTimers = new Map();
function showStatus(id, text, failed = false) {
  const status = $(id);
  clearTimeout(statusTimers.get(id));
  status.textContent = text;
  status.hidden = !text;
  status.dataset.failed = failed;
  if (!text || failed) {
    statusTimers.delete(id);
    return;
  }
  statusTimers.set(id, setTimeout(() => {
    if (status.textContent !== text) return;
    showStatus(id, '');
  }, STATUS_MS));
}

for (const radio of viewRadios) {
  radio.checked = radio.value === sessionView;
  radio.onchange = () => setSessionView(radio.value);
}
const debugConsole = $('debug-console');
const DEBUG_KEEP = 2000;
const settingsBody = settingsDialog.querySelector('.body');
const settingsTabs = [...settingsDialog.querySelectorAll('.nav .navrow')];
const settingsSubs = {};
let settingsSection = 'general';
let settingsAtSection = true; // the section itself is chosen, not one of its subsections
let settingsSpyHold = 0;
let settingsUserScroll = false;
const settingsPaged = (name) => name === 'accounts' || name === 'extensions';
// Providers and Projects show one subsection at a time.
const settingsOnePanel = (name) => name === 'accounts' || name === 'projects';
const settingsTab = (name, sub) => settingsTabs.find((tab) => tab.dataset.section === name && tab.dataset.sub === sub);
const settingsLabel = (tab) => t((tab.querySelector('.navrow__t') ?? tab).dataset.i18n);

// One filled row at a time: the section row when the section itself is chosen (or collapsed), else the chosen subsection.
// The section of a chosen subsection is only on the path (brighter, no fill) and the guide line lights down to the selection (--lit).
function markSettingsNav() {
  for (const details of settingsDialog.querySelectorAll('.nav details.tree')) {
    const summary = details.firstElementChild;
    const kids = details.querySelector('.tree__kids');
    const here = details.dataset.sec === settingsSection;
    for (const row of kids.children) {
      if (here && !settingsAtSection && row.dataset.sub === settingsSubs[settingsSection]) row.setAttribute('aria-current', 'true');
      else row.removeAttribute('aria-current');
    }
    if (here && (settingsAtSection || !details.open)) summary.setAttribute('aria-current', 'page');
    else summary.removeAttribute('aria-current');
    if (here && !settingsAtSection) summary.setAttribute('data-path', '');
    else summary.removeAttribute('data-path');
    // The lit part of the guide line runs from the top of the line to the bottom edge of the selected row's highlight; the last row lights it all.
    const rows = [...kids.children].filter((row) => !row.hidden);
    const index = rows.findIndex((row) => row.hasAttribute('aria-current'));
    const inset = parseFloat(getComputedStyle(kids, '::before').insetBlockStart) || 0;
    const length = kids.offsetHeight - 2 * inset;
    if (index < 0) kids.style.setProperty('--lit', 0);
    else if (index === rows.length - 1) kids.style.setProperty('--lit', 1);
    else if (length > 0) kids.style.setProperty('--lit', Math.min(1, Math.max(0, (rows[index].offsetTop + rows[index].offsetHeight - 2 * inset) / length)));
  }
}
for (const details of settingsDialog.querySelectorAll('.nav details.tree')) details.addEventListener('toggle', markSettingsNav);

// Replays the entrance of a view that is already shown.
function replayView(element) {
  if (!element) return;
  element.classList.remove('is-view-in');
  void element.offsetWidth;
  element.classList.add('is-view-in');
}
function showSettingsNav(name, sub) {
  const top = settingsTab(name);
  // One section open at a time: choosing one closes the others.
  for (const details of settingsDialog.querySelectorAll('.nav details.tree')) details.open = details === top.parentElement;
  markSettingsNav();
  if (settingsOnePanel(name)) for (const panel of settingsBody.querySelectorAll(`section[data-section="${name}"] [data-subp]`)) {
    const was = panel.hidden;
    panel.hidden = panel.dataset.subp !== sub;
    if (!panel.hidden && was) replayView(panel);
  }
  $('settings-head-icon').setAttribute('href', top.querySelector('use').getAttribute('href'));
  $('settings-head-title').textContent = settingsLabel(top);
  $('settings-info').dataset.tip = t(`settings.about.${name}`);
  $('settings-info').setAttribute('aria-label', t('settings.info.label', { section: settingsLabel(top) }));
  // Every Providers subsection is Frugale's: one tag by the title, not one per row.
  $('settings-head-tag').hidden = name !== 'accounts';
}

settingsDialog.querySelector('.nav').onclick = (event) => {
  const tab = event.target.closest('.navrow');
  if (!tab || tab.disabled) return;
  const { section, sub } = tab.dataset;
  const details = tab.closest('details');
  if (!sub) {
    event.preventDefault();
    // An open, chosen section collapses on a second click; otherwise the click chooses the section and opens it.
    if (details.open && settingsSection === section && settingsAtSection && !settingsSearch.value.trim()) {
      details.open = false;
      return;
    }
  }
  settingsSearch.value = '';
  searchedLoaded.clear();
  clearSettingsFilter();
  showSettingsSection(section, sub, !sub);
};
$('mcp-dialog').querySelector('.settings__nav').onclick = (event) => {
  const tab = event.target.closest('.settings__tab');
  if (tab) showMcpSection(tab.dataset.section);
};

const SETTINGS_MOVED = {
  notifications: ['chats', 'notifications'], appearance: ['general', 'appearance'], permissions: ['general', 'permissions'],
  handoff: ['chats', 'handoff'], recorder: ['tools', 'rec'], voice: ['tools', 'dictation'], keys: ['shortcuts'],
  providers: ['accounts'], plugins: ['extensions', 'plugins'], mcp: ['extensions', 'mcp'],
  privacy: ['system', 'privacy'], performance: ['system', 'performance'], updates: ['system', 'updates'], activity: ['debug', 'activity'],
  frugal: ['chats', 'frugal'],
};

function jumpToSettingsSub(name, sub) {
  const panel = settingsBody.querySelector(`section[data-section="${name}"] [data-subp="${sub}"]`);
  if (!panel) return;
  settingsSpyHold = Date.now();
  settingsUserScroll = false;
  panel.scrollIntoView({ block: 'start' });
  for (const flash of settingsBody.querySelectorAll('.is-flash')) flash.classList.remove('is-flash');
  // Only a small section among others lights up; one that is the page, or fills most of it, needs no pointer.
  if (settingsPaged(name) || settingsOnePanel(name) || panel.offsetHeight > settingsBody.clientHeight * 0.75) return;
  void panel.offsetWidth;
  panel.classList.add('is-flash');
}

settingsBody.addEventListener('animationend', ({ target, animationName }) => {
  if (animationName === 'pv-flash') target.classList.remove('is-flash');
});
// The spy follows only scrolling the user does (wheel, touch, keys, scrollbar); a jump or a click on a nav row never moves the filled row.
for (const kind of ['wheel', 'touchmove', 'keydown', 'pointerdown']) settingsBody.addEventListener(kind, () => { settingsUserScroll = true; }, { passive: true });
settingsBody.addEventListener('scroll', () => {
  const name = settingsSection;
  if (!settingsUserScroll || settingsPaged(name) || settingsOnePanel(name) || settingsSearch.value.trim() || Date.now() - settingsSpyHold < 200) return;
  const panels = [...settingsBody.querySelectorAll(`section[data-section="${name}"] [data-subp]`)];
  const top = settingsBody.getBoundingClientRect().top + 32;
  let panel = panels[0];
  for (const candidate of panels) if (candidate.getBoundingClientRect().top <= top) panel = candidate;
  if (settingsBody.scrollTop > 0 && settingsBody.scrollTop + settingsBody.clientHeight >= settingsBody.scrollHeight - 2) panel = panels.at(-1);
  if (!panel) return;
  settingsSubs[name] = panel.dataset.subp;
  settingsAtSection = panel === panels[0] && (settingsAtSection || settingsBody.scrollTop === 0); // the top of the page is the section itself, not its first subsection
  markSettingsNav();
});

function loadSection(name) {
  if (name === 'accounts' && settingsDialog.open) {
    loadLocalModels();
    loadAccounts(true);
    loadOrder();
    loadTraining();
  }
  if (settingsDialog.open) loadSettingsPanel(name);
  if (name === 'debug') debugConsole.scrollTop = debugConsole.scrollHeight;
  if (name === 'system' && !updatesBusy) {
    loadUpdates();
    pollClaudeVersion();
  }
  if (name === 'system' && !perfTimer && !perfWrite) loadPerf();
}
function showSettingsSection(name, sub, atSection = false) {
  stopRecording();
  if (Object.hasOwn(SETTINGS_MOVED, name)) [name, sub] = SETTINGS_MOVED[name];
  if (!settingsTab(name)) name = 'general';
  const jump = sub;
  sub ??= settingsSubs[name] ?? settingsTabs.find((tab) => tab.dataset.section === name && tab.dataset.sub)?.dataset.sub;
  if (name !== settingsSection) {
    replayView(settingsBody.querySelector(`:scope > section[data-section="${name}"]`));
    replayView($('settings-head-title').closest('.main__id'));
  }
  settingsSection = name;
  settingsAtSection = atSection || !jump && !settingsPaged(name) && !settingsSubs[name];
  settingsSubs[name] = sub;
  showSettingsNav(name, sub);
  for (const section of settingsBody.querySelectorAll(':scope > section[data-section]')) section.hidden = section.dataset.section !== name;
  settingsSpyHold = Date.now();
  settingsUserScroll = false;
  settingsBody.scrollTop = 0;
  syncAccountClock();
  loadSection(name);
  if (jump && settingsDialog.open) jumpToSettingsSub(name, sub);
  localStorage.setItem('settingsSection', name);
  return name;
}

const SETTINGS_ITEMS = '.row, #project-tree .navrow, .settings__row, .acct, .ent, .form-area, .perf, .area, .feed';
// The search box keeps the rows, cards and groups that match, and the sections that hold any. A section whose tab matches stays whole.
function clearSettingsFilter() {
  for (const element of settingsDialog.querySelectorAll('.is-filtered')) element.classList.remove('is-filtered');
  $('settings-nomatch').hidden = true;
}
function applySettingsFilter() {
  const query = settingsSearch.value.trim().toLowerCase();
  if (!query) return;
  $('settings-head-tag').hidden = true;
  clearSettingsFilter();
  const matches = (element) => element.textContent.toLowerCase().includes(query);
  let any = false;
  for (const section of settingsDialog.querySelectorAll('.body > section[data-section]')) {
    const name = section.dataset.section;
    if (settingsOnePanel(name)) for (const panel of section.querySelectorAll('[data-subp]')) panel.hidden = false;
    const whole = settingsTabs.some((tab) => tab.dataset.section === name && !tab.disabled && settingsLabel(tab).toLowerCase().includes(query));
    let shown = whole;
    for (const item of section.querySelectorAll(SETTINGS_ITEMS)) {
      const hit = whole || matches(item);
      item.classList.toggle('is-filtered', !hit);
      shown ||= hit;
    }
    for (const group of section.querySelectorAll('.group, .settings__group, .account-kind')) {
      const items = [...group.querySelectorAll(SETTINGS_ITEMS)];
      const hit = whole || (items.length ? items.some((item) => !item.classList.contains('is-filtered')) : matches(group));
      group.classList.toggle('is-filtered', !hit);
      shown ||= hit;
    }
    section.hidden = !shown;
    any ||= shown;
    if (shown && !searchedLoaded.has(name)) {
      searchedLoaded.add(name);
      loadSection(name);
    }
  }
  $('settings-nomatch').hidden = any;
}
function searchSettings() {
  stopRecording();
  if (settingsSearch.value.trim()) return applySettingsFilter();
  searchedLoaded.clear();
  clearSettingsFilter();
  showSettingsSection(localStorage.getItem('settingsSection'));
}
function clearSettingsSearch() {
  if (!settingsSearch.value) return;
  settingsSearch.value = '';
  searchSettings();
}
settingsSearch.oninput = searchSettings;
settingsSearch.onkeydown = (event) => {
  if (event.key === 'Enter') event.preventDefault();
  if (event.key === 'Escape' && settingsSearch.value) {
    event.preventDefault();
    clearSettingsSearch();
  }
};
$('settings-search-clear').onclick = () => {
  clearSettingsSearch();
  settingsSearch.focus();
};
function loadSettingsPanel(name) {
  if (name === 'projects') {
    renderProjectSettings();
    paintProjectIndex();
    if (currentIndex && !currentIndex.error) {
      renderProjectTree();
      renderProjectDetails();
      refreshProjectSessions();
    } else refreshProjects().catch(showProjectIndexError);
  }
  const frugal = ['chats', 'projects', 'tools', 'system'].includes(name) || (name === 'accounts' && !$('settings-api-keys-backup').closest('[data-subp]').hidden);
  if (frugal && !frugalSettingsLoading) loadFrugalSettings();
  if (name === 'extensions') loadExtensions(settingsSubs.extensions);
  if (name === 'debug') openTasks();
}

const projectsTree = $('project-tree');
const projectsSection = projectsTree.closest('section[data-section]');
const projectsDetails = $('project-details');
const projectsFormDialog = $('project-dialog');
const projectsSearch = $('project-search');
const projectsFoldAll = settingsDialog.querySelector('[data-act="fold-all"]');
const projectNewGroup = settingsDialog.querySelector('[data-act="new-group"]');
const projectNewWorkspace = settingsDialog.querySelector('[data-act="new-ws"]');
const projectAiIcons = settingsDialog.querySelector('[data-act="ai-icons"]');
const projectOpen = new Set();
const projectSearchOpen = new Set();
const projectSeen = new Set();
const projectShowAll = new Set();
const projectMarked = new Set();
const projectStarts = new Map();
const projectLooseModes = ['root', 'nogroup', 'folder'];
let projectLoose = localStorage.getItem('projectsLooseItems');
if (!projectLooseModes.includes(projectLoose)) projectLoose = 'root';
const projectThreshold = (value) => Math.min(500, Math.max(2, Math.round(Number(value)) || 25));
// The large group note: on unless turned off in Settings, never for the groups listed there (ids from ownerKey).
const projectSuggest = () => localStorage.getItem('projectsSuggest') !== 'off';
function projectNoSuggest() {
  try {
    const saved = JSON.parse(localStorage.getItem('projectsNoSuggest'));
    return new Set(Array.isArray(saved) ? saved.filter((id) => typeof id === 'string') : []);
  } catch {
    return new Set();
  }
}
const projectOverLimit = (id, count) => count >= projectThreshold(localStorage.getItem('projectsLargeGroup')) && !projectNoSuggest().has(id);
const projectLargeNote = (id, count) => projectSuggest() && projectOverLimit(id, count);
const projectGroups = () => [...(projectModel?.items.values() ?? [])].filter((item) => item.kind === 'group')
  .sort((a, b) => a.name.localeCompare(b.name, currentLanguage()));
// Older builds stored loose and split; split grouped by topic, which is what the AI layout proposes now.
const projectConvertMode = () => ({ pick: 'pick', ai: 'ai', split: 'ai' })[localStorage.getItem('projectsConvertMode')] ?? 'together';
const projectConvertAuto = () => localStorage.getItem('projectsConvertAuto') === 'on';
let projectQuery = '';
let projectSelected = null;
let projectAnchor = null;
let projectModel = { items: new Map(), roots: [], count: 0 };
let projectSessions = null;
let projectSessionsError = '';
let projectRefresh = 0;
let projectBusy = false;
let projectSignature = '';
let projectFolder;
let projectDetailSignature = '';

const projectsVisible = () => settingsDialog.open && !projectsSection.hidden;
const projectMainFolder = () => cleanPath(frugalItem(frugalSettingsData, 'projects.root', 'path')?.value || PROJECT_ROOT);
const projectFolds = () => projectQuery ? projectSearchOpen : projectOpen;
const projectIsOwner = (item) => item.kind === 'workspace' || Boolean(item.folder);
const projectOwnsFolder = (item) => ownsFolder(item, projectMainFolder());
const projectParentPath = (item) => item.parent?.path ?? projectMainFolder();
const projectSiblings = (kind, parent) => (parent?.children ?? projectModel.roots).filter((item) => item.kind === kind);

function projectWorkspace(item) {
  for (let at = item; at; at = at.parent) if (at.kind === 'workspace') return at;
  return null;
}

function markedProjectChats() {
  const marked = [];
  function visit(items) {
    for (const kind of ['workspace', 'group', 'chat']) {
      for (const item of items) {
        if (item.kind !== kind) continue;
        if (kind !== 'chat') visit(item.children);
        else if (projectMarked.has(item.id)) marked.push(item);
      }
    }
  }
  visit(projectModel.roots);
  return marked;
}
const projectFoldLabel = (label, open) => t(open ? 'projects.collapse' : 'projects.expand', { label });

function projectButton(label, handler, className = 'btn', glyph) {
  const button = node('button', className, label);
  button.type = 'button';
  if (glyph) button.prepend(icon(glyph));
  button.onclick = handler;
  return button;
}

function projectIconButton(glyph, label, handler, className = 'btn btn--icon group__new', tip = label) {
  const button = projectButton('', handler, className, glyph);
  button.setAttribute('aria-label', label);
  button.dataset.tip = tip;
  return button;
}

function projectRow(id, part = 'main') {
  return projectsTree.querySelector(`[data-project="${CSS.escape(id ?? '')}"][data-part="${part}"]`);
}

function focusProject(id, part) {
  const row = [projectRow(id, part), projectRow(id)].find((button) => button && !button.closest('[hidden]'));
  (row ?? projectsSearch).focus({ preventScroll: true });
}

function paintProjectSelection() {
  for (const row of projectsTree.querySelectorAll('[data-part="main"]')) {
    if (row.dataset.project === projectSelected) row.setAttribute('aria-current', 'true');
    else row.removeAttribute('aria-current');
    row.classList.toggle('is-marked', projectMarked.has(row.dataset.project));
  }
  $('selection-bar').hidden = !projectMarked.size;
  $('selection-total').textContent = t('projects.selected', { count: projectMarked.size.toLocaleString() });
  $('selection-move').disabled = !projectMarked.size;
}

function clearProjectSelection() {
  const focused = $('selection-clear') === document.activeElement;
  projectMarked.clear();
  paintProjectSelection();
  if (focused) focusProject(projectSelected);
}

function selectProject(item, event) {
  if (item.kind === 'chat' && !item.session.projectPending && event.shiftKey) {
    const visible = [...projectsTree.querySelectorAll('.session[draggable="true"]')].filter((row) => !row.closest('[hidden]'));
    const first = visible.findIndex((row) => row.dataset.project === projectAnchor);
    const last = visible.findIndex((row) => row.dataset.project === item.id);
    if (first >= 0 && last >= 0) {
      for (const row of visible.slice(Math.min(first, last), Math.max(first, last) + 1)) projectMarked.add(row.dataset.project);
    } else projectMarked.add(item.id);
  } else if (item.kind === 'chat' && !item.session.projectPending && (event.ctrlKey || event.metaKey)) {
    if (!projectMarked.delete(item.id)) projectMarked.add(item.id);
  } else {
    projectMarked.clear();
    projectAnchor = item.kind === 'chat' ? item.id : null;
  }
  projectSelected = item.id;
  paintProjectSelection();
  renderProjectDetails();
}

function projectNodeButton(button, item, part) {
  button.dataset.project = item.id;
  button.dataset.part = part;
  return button;
}

projectsTree.addEventListener('keydown', (event) => {
  if (event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10')) return;
  const item = projectModel.items.get(event.target.closest('[data-drop-node]')?.dataset.dropNode);
  if (!item) return;
  event.preventDefault();
  nodeMenu(item, projectRow(item.id, 'more'));
});

projectsTree.addEventListener('contextmenu', (event) => {
  const row = event.target.closest('[data-drop-node]');
  if (!row) return;
  const item = projectModel.items.get(row.dataset.dropNode);
  if (!item) return;
  event.preventDefault();
  const anchor = event.target.closest('[data-part]') ?? projectRow(item.id, 'more');
  if (event.clientX || event.clientY) nodeMenu(item, anchor, event.clientX, event.clientY);
  else nodeMenu(item, anchor);
});

function openProjectMenu(anchor, items, x, y) {
  if (projectBusy) return;
  aimTooltip(null);
  const rect = anchor.getBoundingClientRect();
  if (menu.matches(':popover-open')) menu.hidePopover();
  menu.classList.add('menu--projects');
  anchor.focus({ preventScroll: true });
  openMenu(x ?? rect.left, y ?? (rect.bottom + 4), items, anchor);
  menu.querySelector('button:not([aria-disabled="true"])')?.focus({ preventScroll: true });
  for (const entry of menu.querySelectorAll('button')) entry.tabIndex = -1;
  menu.addEventListener('keydown', projectMenuKeys, true);
  menu.addEventListener('beforetoggle', function restoreFocus(event) {
    if (event.newState !== 'closed') return;
    menu.classList.remove('menu--projects');
    menu.removeEventListener('keydown', projectMenuKeys, true);
    menu.removeEventListener('beforetoggle', restoreFocus);
    if (anchor.isConnected) anchor.focus({ preventScroll: true });
    else focusProject(anchor.dataset.project, anchor.dataset.part);
  });
}

function projectMenuKeys(event) {
  if (!['Tab', 'Escape', 'Home', 'End', 'ArrowDown', 'ArrowUp'].includes(event.key)) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  if (event.key === 'Tab' || event.key === 'Escape') {
    menu.hidePopover();
    return;
  }
  const enabled = [...menu.querySelectorAll('button:not([aria-disabled="true"])')];
  const index = enabled.indexOf(document.activeElement);
  const next = { Home: 0, End: enabled.length - 1, ArrowDown: (index + 1) % enabled.length,
    ArrowUp: (index + enabled.length - 1) % enabled.length }[event.key];
  enabled[next]?.focus({ preventScroll: true });
}

function batchProjectActions(items, anchor) {
  const single = items.length === 1;
  return [
    { label: t('projects.move-menu'), icon: 'folder', run: () => moveProjectDialog(items, anchor) },
    { label: t(single ? 'projects.make-group' : 'projects.make-groups'), icon: 'topic',
      run: () => newProjectDialog('group', projectWorkspace(items[0]), anchor, items) },
    { label: t(single ? 'projects.make-workspace' : 'projects.make-workspaces'), icon: 'workspace',
      run: () => newProjectDialog('workspace', null, anchor, items) },
    ...(items.some((item) => item.parent?.kind === 'group') ? [{
      label: t('projects.remove-from-group'), icon: 'x', run: () => runProjectAction(() => removeProjectChats(items)),
    }] : []),
  ];
}

function nodeMenu(item, anchor, x, y, session) {
  if (item.kind === 'chat' && projectMarked.has(item.id) && projectMarked.size > 1) {
    const items = markedProjectChats();
    openProjectMenu(anchor, [{ head: t('projects.selected', { count: items.length.toLocaleString() }) },
      ...batchProjectActions(items, anchor)], x, y);
    return;
  }
  const workspace = item.kind === 'workspace';
  const pending = item.session?.projectPending;
  const action = (key, icon, run, disabled = false) => ({ label: t(key), icon, run, disabled });
  const separator = { separator: true };
  // The sidebar's menus add Open in Projects; inside Projects it is already open.
  const inProjects = settingsDialog.open ? [] : [action('menu.open-projects', 'projects', () => openInProjects(item))];
  const rename = action('common.rename', 'edit', () => requestAnimationFrame(() => renameInline(item, anchor)), pending);
  const look = action('sidebar.icon.change', 'palette', () => openProjectIconPicker(item, anchor));
  const groupsInside = (at) => [at.id, ...at.children.filter((child) => child.kind === 'group').flatMap(groupsInside)];
  const aiLook = action('projects.icon-ai-menu', 'sparkles', () => iconsWithAiDialog(groupsInside(item), anchor));
  const mcp = action('mcp.title', 'plug', () => {
    if (!settingsDialog.open) return openSideMcp(item);
    showSettingsSection('extensions', 'mcp');
    projectUndo(t('projects.mcp-open', { name: item.name }), null, 4500);
  });
  const folder = [
    action('projects.change-folder-menu', 'folder', () => projectFolderDialog(item, anchor)),
    action('projects.rename-folder-menu', 'edit', () => renameProjectFolderDialog(item, anchor), !projectIsOwner(item)),
  ];
  let items;
  if (item.kind === 'chat') {
    const chat = chatsById.get(item.session.chatId) ?? item.session;
    items = [
      rename,
      action(chat.pinned ? 'menu.unpin' : 'menu.pin', 'pin', () => pinChat(item.session.chatId, !chat.pinned)),
      separator,
      { ...moveMenu('menu.move-group', 'folder-input', () => moveGroupEntries([item])), disabled: pending || !moveGroupEntries([item]).length },
      { ...moveMenu('menu.move-workspace', 'arrow-right', () => moveWorkspaceEntries([item])), disabled: pending || !moveWorkspaceEntries([item]).length },
      action('projects.sessions', 'clock', () => openInProjects(item, true)),
      separator,
      action('projects.convert-group-menu', 'folder-plus', () => newProjectDialog('group', projectWorkspace(item), anchor, [item]), pending),
      action('projects.convert-workspace-menu', 'layers', () => newProjectDialog('workspace', null, anchor, [item]), pending),
      ...(item.parent?.kind === 'group' ? [action('projects.remove-from-group', 'x', () => runProjectAction(() => removeProjectChats([item])), pending)] : []),
      separator, ...inProjects,
      action('organize.archive.label', 'archive', () => archiveChat(item.session.chatId)),
    ];
  } else if (workspace) {
    items = [
      rename, separator,
      action('bar.new.label', 'chat', () => runProjectAction(() => newProjectChat(item))),
      action('projects.new-group-inside', 'folder-plus', () => newProjectDialog('group', item, anchor)),
      look, aiLook, ...folder,
      action('projects.convert-group-menu', 'topic', () => convertProjectDialog(item, anchor)),
      separator, mcp, separator, ...inProjects,
      { ...action('projects.remove-workspace-menu', 'trash', () => removeProjectDialog(item, anchor)), danger: true },
    ];
  } else {
    const off = projectNoSuggest().has(item.id);
    items = [
      rename,
      { ...moveMenu('menu.move-workspace', 'arrow-right', () => moveWorkspaceEntries([item])), disabled: !moveWorkspaceEntries([item]).length },
      separator,
      action('bar.new.label', 'chat', () => runProjectAction(() => newProjectChat(item))),
      look, aiLook, ...folder,
      action('projects.convert-workspace-menu', 'layers', () => convertProjectDialog(item, anchor)),
      action('projects.merge-menu', 'merge', () => removeProjectDialog(item, anchor, true),
        !projectDestinations([item]).some(([target]) => target.kind === 'group')),
      separator, mcp,
      { ...action('projects.nosuggest-menu-off', 'eye-off', () => setProjectNoSuggest([item], !off)), checkbox: off },
      separator, ...inProjects,
      { ...action('projects.remove-group-menu', 'trash', () => removeProjectDialog(item, anchor)), danger: true },
    ];
  }
  openProjectMenu(anchor, items, x, y);
}

const moveMenu = (key, glyph, sub) => ({ label: t(key), icon: glyph, sub });
const projectSpaceOf = (item) => {
  for (let up = item.parent; up; up = up.parent) if (up.kind === 'workspace') return up;
  return null;
};
// v3 Move to group: groups under their workspace's name, the ones in no workspace last; a radio marks the current one.
function moveGroupEntries(items) {
  const current = items[0].parent?.id;
  const groups = projectDestinations(items).map(([target]) => target)
    .filter((target) => target.kind === 'group' && canPlace(items, target, projectModel.items));
  const spaces = [...new Set(groups.map(projectSpaceOf))].sort((a, b) => (a === null) - (b === null));
  return spaces.flatMap((space, i) => [
    ...(i ? [{ separator: true }] : []),
    { head: space?.name ?? t('organize.workspace.placeholder') },
    ...groups.filter((group) => projectSpaceOf(group) === space).map((group) => ({
      label: group.name, icon: 'topic', checked: group.id === current, run: () => runProjectAction(() => relocateProjects(items, group)),
    })),
  ]);
}
// v3 Move to workspace: every workspace, then No workspace when it sits in one.
function moveWorkspaceEntries(items) {
  const current = projectSpaceOf(items[0])?.id ?? null;
  const entries = projectDestinations(items).map(([target]) => target)
    .filter((target) => target.kind === 'workspace' && canPlace(items, target, projectModel.items))
    .map((space) => ({ label: space.name, icon: 'workspace', checked: space.id === current, run: () => runProjectAction(() => relocateProjects(items, space)) }));
  if (current) entries.push({ separator: true }, { label: t('organize.workspace.placeholder'), icon: 'x', run: () => runProjectAction(() => relocateProjects(items, null)) });
  return entries;
}

function openInProjects(item, sessions = false) {
  Promise.resolve(settingsDialog.open || openSettings('projects')).then(() => {
    selectProject(item, {});
    focusProject(item.id, 'main');
    if (!sessions) return;
    const list = $('detail-sessions');
    list.focus({ preventScroll: true });
    list.scrollIntoView({ block: 'nearest' });
  });
}

function pinChat(chatId, pinned) {
  for (const s of currentIndex.sessions) {
    if (s.chatId !== chatId) continue;
    const chat = chatsById.get(chatId) ?? s;
    deck.organize(s.id, { pinned, space: chat.space ?? '', tags: chat.tags ?? [] });
  }
}

async function archiveChat(chatId) {
  const ids = currentIndex.sessions.filter((s) => s.chatId === chatId).map((s) => s.id);
  await leaveRows([...$('groups').querySelectorAll('[data-session]')].filter((row) => ids.includes(row.dataset.session)));
  deck.setArchived(ids, true);
  showUndo(t('organize.archived'), () => deck.setArchived(ids, false));
}

// Right-click on a sidebar chat or one of its earlier sessions: the v3 chat menu.
function sideChatMenu(session, anchor, event) {
  event.preventDefault();
  const { clientX, clientY } = event;
  withSideModel((items) => {
    const item = items.get('chat:' + (session.chatId ?? session.id));
    if (item && anchor.isConnected) nodeMenu(item, anchor, clientX || undefined, clientY || undefined, session);
  });
}

function projectMore(item, className) {
  const button = projectIconButton('more', t('projects.options', { name: item.name }), (event) => nodeMenu(item, event.currentTarget), className, t('projects.more-actions'));
  button.setAttribute('aria-haspopup', 'menu');
  button.setAttribute('aria-expanded', 'false');
  return projectNodeButton(button, item, 'more');
}

function openProjectIconPicker(item, anchor) {
  openIconPicker({
    kind: item.kind, name: item.name, label: item.name,
    fallback: item.kind === 'workspace' ? 'workspace' : 'topic',
    async apply(icon, upload) {
      if (projectBusy) throw t('projects.error.destination');
      projectBusy = true;
      try {
        await changeProject(t('projects.icon-updated'), [{
          write: 'sidebar_icon_set', kind: item.kind, name: item.name, icon, upload,
        }]);
      } finally {
        projectBusy = false;
      }
    },
  }, anchor, { anchor });
}

function projectMark(item) {
  return sidebarMark({ kind: item.kind, name: item.name, fallback: item.kind === 'workspace' ? 'workspace' : 'topic' }, sidebarIcon(item));
}

function projectStatus(session) {
  const chat = chats.get(session.id);
  if (chat?.state === 'exited' && chat.exitCode) return 'failed';
  return chat?.status ?? session.status ?? 'replied';
}

function projectChatStatus(item) {
  const status = projectStatus(item.session);
  if (status === 'failed') {
    const mark = icon('x');
    mark.classList.add('status', 'status--failed');
    mark.removeAttribute('aria-hidden');
    mark.setAttribute('role', 'img');
    mark.setAttribute('aria-label', t('projects.command-failed'));
    return mark;
  }
  return statusIcon(Object.hasOwn(STATUS_LABEL, status) ? status : 'replied');
}

function setProjectChatTip(button, item) {
  const count = item.session.earlier.length + 1;
  button.dataset.tip = [item.name, button.firstElementChild.getAttribute('aria-label'), count > 1 && tp('chat.history.label', count)].filter(Boolean).join('\n');
}

function drawProjectStatus(id) {
  if (!projectsVisible() || projectBusy) return;
  const button = projectsTree.querySelector('[data-project-session="' + CSS.escape(id) + '"]');
  const item = projectModel.items.get(button?.dataset.project);
  if (item) {
    button.firstElementChild.replaceWith(projectChatStatus(item));
    setProjectChatTip(button, item);
  }
  if (projectModel.items.get(projectSelected)?.session?.id === id) renderProjectDetails();
}

function projectDate(session, className) {
  const date = new Date(session.lastAt ?? NaN);
  const time = node('time', className);
  if (Number.isFinite(date.getTime())) {
    time.dateTime = date.toISOString();
    time.textContent = shortDate.format(date);
  }
  return time;
}

function projectChatRows(list, key, loose = false) {
  const all = projectShowAll.has(key);
  const rows = (all ? list : list.slice(0, 6)).map((item) => {
    const row = node('li', loose ? 'chatline is-loose' : 'chatline');
    row.dataset.dropNode = item.id;
    const button = projectNodeButton(projectButton('', (event) => selectProject(item, event), 'navrow session'), item, 'main');
    button.draggable = !item.session.projectPending;
    button.dataset.projectSession = item.session.id;
    button.append(projectChatStatus(item), node('span', 'session__title navrow__t', item.name), projectDate(item.session, 'navrow__meta'));
    setProjectChatTip(button, item);
    row.append(button, projectMore(item, 'btn btn--icon chatline__more'));
    return row;
  });
  if (list.length > 6) {
    const row = node('li');
    const button = projectButton(t(all ? 'sidebar.show-less' : 'projects.show-more'), () => {
      if (all) projectShowAll.delete(key);
      else projectShowAll.add(key);
      renderProjectTree();
    }, 'navrow more');
    button.dataset.limit = key;
    row.append(button);
    rows.push(row);
  }
  return rows;
}

function projectBranch(key, label, mark, body, item) {
  const branch = node('div', 'ws ' + (item?.kind === 'workspace' ? 'ws--workspace' : 'ws--group'));
  const row = node('div', 'navrow project-branch');
  const acts = node('span', 'navrow__acts');
  const act = 'btn btn--ghost btn--xs btn--icon';
  const list = node('ul', 'chats');
  list.id = 'project-branch-' + encodeURIComponent(key);
  list.append(...body);
  if (!body.length) list.append(node('li', 'empty-line', t('projects.empty-branch')));
  const fold = projectIconButton('chevron', label, () => {
    const set = projectFolds();
    if (!set.delete(key)) set.add(key);
    paint();
    syncProjectFoldAll();
  }, 'project-fold');
  fold.firstElementChild.classList.add('icon--sm', 'tree__chev');
  mark.classList.add('tree__glyph');
  fold.dataset.fold = key;
  fold.setAttribute('aria-controls', list.id);
  const rail = projectIconButton('chevron', projectFoldLabel(label, true), () => {
    fold.click();
    fold.focus({ preventScroll: true });
  }, 'tree-rail project-rail');
  rail.tabIndex = -1;
  function paint() {
    const open = projectFolds().has(key);
    list.hidden = rail.hidden = !open;
    fold.setAttribute('aria-expanded', String(open));
    fold.dataset.tip = projectFoldLabel(label, open);
    fold.setAttribute('aria-label', fold.dataset.tip);
  }
  row.append(item ? projectNodeButton(fold, item, 'fold') : fold);
  if (item) {
    row.dataset.dropNode = item.id;
    // A click on a group or workspace row also opens or closes it, as in the sidebar (feedback point 123).
    const title = projectNodeButton(projectButton('', (event) => {
      selectProject(item, event);
      if (!event.shiftKey && !event.ctrlKey && !event.metaKey) fold.click();
    }, 'project-name'), item, 'main');
    title.draggable = true;
    title.append(mark, node('span', 'navrow__t', label));
    row.append(title);
    if (item.kind === 'group' && projectLargeNote(item.id, item.count)) {
      row.classList.add('has-lg');
      row.append(largeChip(item.count, (button) => convertProjectDialog(item, button)));
      acts.append(projectIconButton('eye-off', t('projects.large-skip'), () => setProjectNoSuggest([item], true), act));
    }
    acts.append(projectIconButton('plus', t('projects.new-group-in', { label }), (event) => newProjectDialog('group', item, event.currentTarget), act), projectMore(item, act));
  } else {
    row.dataset.dropLoose = key.slice(('loose:' + projectLoose + ':').length);
    row.append(mark, node('span', 'navrow__t', label));
    if (projectLoose === 'folder') {
      const edit = projectIconButton('edit', t('projects.change-folder-for-menu', { name: label }), (event) => {
        if (key === 'loose:folder:root') mainProjectFolderDialog(event.currentTarget);
        else projectFolderDialog(projectModel.items.get(key.slice('loose:folder:'.length)), event.currentTarget);
      }, act);
      if (key === 'loose:folder:root') {
        edit.dataset.mainFolder = '';
        edit.disabled = projectMainFolderState().disabled;
      }
      acts.append(edit);
    }
  }
  row.append(acts);
  branch.append(row, rail, list);
  paint();
  const entry = node('li');
  entry.append(branch);
  return entry;
}

function syncProjectFoldAll() {
  const folds = projectsTree.querySelectorAll('.project-fold');
  projectsFoldAll.disabled = !folds.length;
  projectsFoldAll.textContent = t([...folds].some((fold) => fold.getAttribute('aria-expanded') === 'true') ? 'projects.collapse-all' : 'projects.expand-all');
}

function renderProjectTree(resetScroll = false) {
  const active = document.activeElement;
  const offset = resetScroll ? 0 : projectsTree.scrollTop;
  const visible = new Set();
  if (projectQuery) {
    for (const item of projectModel.items.values()) {
      if (![item.name, item.description, item.path].some((text) => text?.toLowerCase().includes(projectQuery))) continue;
      for (let at = item; at && !visible.has(at.id); at = at.parent) visible.add(at.id);
    }
  }
  const matches = (item) => !projectQuery || visible.has(item.id);
  function looseRows(items, workspace) {
    const id = workspace?.id ?? 'root';
    const rows = projectChatRows(items, id, true);
    if (!rows.length || projectLoose === 'root') return rows;
    const key = `loose:${projectLoose}:${id}`;
    if (!projectSeen.has(key) && !projectQuery) {
      projectSeen.add(key);
      projectOpen.add(key);
    }
    const label = t(projectLoose === 'nogroup' ? 'organize.group.placeholder' : workspace ? 'projects.workspace-folder' : 'projects.main-folder', { name: workspace?.name });
    const mark = node('span', 'sidebar-mark');
    mark.append(icon(projectLoose === 'nogroup' ? 'inbox' : 'folder'));
    return [projectBranch(key, label, mark, rows)];
  }
  function branch(item) {
    const children = item.children.filter(matches);
    const nested = children.filter((child) => child.kind !== 'chat').map(branch);
    const chats = children.filter((child) => child.kind === 'chat');
    const rows = item.kind === 'workspace' ? looseRows(chats, item) : projectChatRows(chats, item.id);
    return projectBranch(item.id, item.name, projectMark(item), [...nested, ...rows], item);
  }
  const roots = projectModel.roots.filter(matches);
  const workspaces = node('ul', 'tree-roots');
  const groups = node('ul', 'tree-roots tree-groups');
  const looseRoot = node('ul', 'chats chats--flat');
  workspaces.append(...roots.filter((item) => item.kind === 'workspace').map(branch));
  groups.append(...roots.filter((item) => item.kind === 'group').map(branch));
  looseRoot.append(...looseRows(roots.filter((item) => item.kind === 'chat')));
  if (!workspaces.children.length) workspaces.append(node('li', 'empty-line', t(projectQuery ? 'projects.no-workspaces' : 'projects.empty-workspaces')));
  if (!groups.children.length && !looseRoot.children.length) groups.append(node('li', 'empty-line', t(projectQuery ? 'projects.no-groups' : 'projects.empty-groups')));
  const workspaceHeading = node('h2', 'sidebar-section-title', t('sidebar.workspaces'));
  const groupHeading = node('h2', 'sidebar-section-title', t('sidebar.groups'));
  workspaceHeading.dataset.dropSection = 'workspace';
  groupHeading.dataset.dropSection = 'group';
  projectsTree.replaceChildren(workspaceHeading, workspaces, groupHeading, groups, looseRoot);
  $('project-total').textContent = t('projects.total', { count: projectModel.count.toLocaleString() });
  syncProjectFoldAll();
  paintProjectSelection();
  projectsTree.scrollTop = offset;
  if (!active?.isConnected && !projectsFormDialog.open) {
    if (active?.dataset.project) focusProject(active.dataset.project, active.dataset.part);
    else for (const attr of ['fold', 'limit']) {
      if (active?.dataset[attr]) projectsTree.querySelector(`[data-${attr}="${CSS.escape(active.dataset[attr])}"]`)?.focus({ preventScroll: true });
    }
  }
}

function paintProjectIndexState() {
  const index = currentIndex ?? {};
  const error = projectSessionsError || index.error;
  const status = error ? t('sidebar.index.error', { error })
    : !currentIndex ? t('sidebar.index.loading') : index.indexing ? indexStatus(index) : '';
  const state = $('project-index-state');
  state.hidden = !status;
  state.firstElementChild.textContent = status;
  $('project-index-retry').hidden = !error;
}

function paintProjectIndex(result) {
  paintProjectIndexState();
  projectNewGroup.disabled = projectNewWorkspace.disabled = !currentIndex || Boolean(currentIndex.error);
  projectAiIcons.disabled = projectNewGroup.disabled || !projectModel.roots.some((item) => item.kind !== 'chat');
  if (!result?.model) return;
  projectSignature = result.signature;
  const { items, roots, count } = result.model;
  const previous = projectModel;
  for (const item of items) {
    item.parent = items[item.parent] ?? null;
    item.children = item.children.map((at) => items[at]);
  }
  projectModel = { items: new Map(items.map((item) => [item.id, item])), roots: roots.map((at) => items[at]), count };
  projectAiIcons.disabled = projectNewGroup.disabled || !projectModel.roots.some((item) => item.kind !== 'chat');
  if (projectQuery) {
    for (const item of projectModel.items.values()) {
      if (item.kind === 'chat' || previous.items.has(item.id)) continue;
      projectSearchOpen.add(item.id);
      if (item.kind === 'workspace') projectSearchOpen.add('loose:' + projectLoose + ':' + item.id);
    }
  }
  for (const id of projectMarked) if (!projectModel.items.has(id)) projectMarked.delete(id);
  if (!projectModel.items.has(projectSelected)) projectSelected = null;
  renderProjectTree();
  renderProjectDetails();
}

// Index events arrive faster than a full read finishes, so a newer request must not cancel the running one.
const refreshProjectSessions = coalesce(async () => {
  try {
    const mainFolder = projectMainFolder();
    const result = await deck.getProjects({
      mainFolder, signature: projectSignature, openIds: [...chats.keys()], starts: [...projectStarts.values()],
    });
    projectFolder = mainFolder;
    projectSessions = result.sessions;
    projectSessionsError = '';
    dropIndexedStarts(projectSessions);
    paintProjectIndex(result);
  } catch (error) {
    projectSessionsError = String(error);
    if (projectsVisible()) paintProjectIndex();
  }
});

function queueProjectRefresh() {
  if (projectRefresh || !projectsVisible() || projectBusy) return;
  projectRefresh = setTimeout(() => {
    projectRefresh = 0;
    refreshProjectSessions();
  }, 150);
}

async function refreshProjects() {
  clearTimeout(projectRefresh);
  projectRefresh = 0;
  try {
    await readSidebar(true);
  } finally {
    clearTimeout(projectRefresh);
    projectRefresh = 0;
    await refreshProjectSessions();
  }
}

let draggedProjects = [];
let projectDrop = null;

function setProjectDrop(row, mode, parent, anchor) {
  const classes = { before: 'is-drop-before', after: 'is-drop-after', into: 'is-drop-into' };
  if (projectDrop) projectDrop.row.classList.remove(classes[projectDrop.mode]);
  projectDrop = row ? { row, mode, parent, anchor } : null;
  if (projectDrop) row.classList.add(classes[mode]);
}

function clearProjectDrag() {
  setProjectDrop(null);
  draggedProjects = [];
  for (const row of projectsTree.querySelectorAll('.is-dragging')) row.classList.remove('is-dragging');
}

projectsTree.addEventListener('dragstart', (event) => {
  const source = event.target.closest('[data-part="main"][draggable="true"]');
  const item = projectModel.items.get(source?.dataset.project);
  if (!item || projectBusy) {
    event.preventDefault();
    return;
  }
  aimTooltip(null);
  draggedProjects = item.kind === 'chat' && projectMarked.has(item.id) ? markedProjectChats() : [item];
  event.dataTransfer.effectAllowed = 'move';
  event.dataTransfer.setData('text/plain', draggedProjects.map((item) => item.name).join('\n'));
  for (const dragged of draggedProjects) projectRow(dragged.id)?.closest('[data-drop-node]')?.classList.add('is-dragging');
});

function projectDropAt(event) {
  const row = event.target.closest('[data-drop-node], [data-drop-section], [data-drop-loose]');
  if (!row || !draggedProjects.length || projectBusy) return null;
  const kind = draggedProjects[0].kind;
  const target = projectModel.items.get(row.dataset.dropNode);
  let parent = null;
  let anchor = null;
  let mode = 'into';
  if (target) {
    if (draggedProjects.some((item) => item.id === target.id)) return null;
    const bounds = row.getBoundingClientRect();
    const y = (event.clientY - bounds.top) / bounds.height;
    if (target.kind === kind && (kind !== 'group' || y < 0.28 || y > 0.72)) {
      mode = y < 0.5 ? 'before' : 'after';
      parent = target.parent;
      anchor = target;
    } else if (target.kind !== 'chat' && kind !== 'workspace') {
      parent = target;
    } else return null;
  } else if (row.dataset.dropSection) {
    if ((row.dataset.dropSection === 'workspace') !== (kind === 'workspace')) return null;
  } else {
    if (kind !== 'chat') return null;
    parent = projectModel.items.get(row.dataset.dropLoose) ?? null;
  }
  const items = draggedProjects.map((item) => projectModel.items.get(item.id)).filter(Boolean);
  if (items.length !== draggedProjects.length || !canPlace(items, parent, projectModel.items)) return null;
  return { row, mode, parent, anchor, items };
}

projectsTree.addEventListener('dragover', (event) => {
  const drop = projectDropAt(event);
  if (!drop) return setProjectDrop(null);
  event.preventDefault();
  event.dataTransfer.dropEffect = 'move';
  setProjectDrop(drop.row, drop.mode, drop.parent, drop.anchor);
});
projectsTree.addEventListener('dragleave', (event) => {
  if (!projectDrop?.row.contains(event.relatedTarget)) setProjectDrop(null);
});
projectsTree.addEventListener('drop', (event) => {
  const drop = projectDropAt(event);
  clearProjectDrag();
  if (!drop) return;
  event.preventDefault();
  runProjectAction(async () => {
    if (await relocateProjects(drop.items, drop.parent, drop.anchor, drop.mode)) focusProject(drop.items[0].id);
  });
});
document.addEventListener('dragend', clearProjectDrag);

const projectMainFolderState = () => frugalState('projects.root', frugalItem(frugalSettingsData, 'projects.root', 'path'));

function renderProjectSettings() {
  if (!projectsVisible()) return;
  const path = $('project-main-folder-path');
  path.textContent = projectMainFolder();
  $('project-loose').value = projectLoose;
  $('project-loose-hint').textContent = t(`projects.loose-hint.${projectLoose}`);
  $('project-threshold').value = projectThreshold(localStorage.getItem('projectsLargeGroup'));
  $('project-suggest').checked = projectSuggest();
  for (const element of document.querySelectorAll('#p-more [data-dim="suggest"]')) {
    element.classList.toggle('is-off', !projectSuggest());
    element.inert = !projectSuggest();
  }
  const mode = projectConvertMode();
  for (const input of document.querySelectorAll('input[name="project-convert"]')) input.checked = input.value === mode;
  $('project-convert-auto').checked = projectConvertAuto();
  renderProjectLarge();
  const state = projectMainFolderState();
  for (const edit of projectsTree.querySelectorAll('[data-main-folder]')) edit.disabled = state.disabled;
  const button = $('project-main-folder-edit');
  button.disabled = state.disabled;
  const row = path.closest('.row');
  let warn = row.querySelector(':scope > .row__warn');
  if (state.message) {
    button.dataset.tip = state.message;
    if (!warn) row.append(warn = node('p'));
    warn.className = state.bad ? 'row__warn row__warn--bad' : 'row__warn';
    warn.textContent = state.message;
  } else {
    delete button.dataset.tip;
    warn?.remove();
  }
}

function showProjectIndexError(error) {
  projectSessionsError = String(error);
  if (projectsVisible()) paintProjectIndex();
}

$('project-index-retry').onclick = () => {
  if (frugalSettingsError && !frugalSettingsLoading) loadFrugalSettings();
  refreshProjects().catch(showProjectIndexError);
};
$('project-loose').onchange = (event) => {
  projectLoose = event.target.value;
  localStorage.setItem('projectsLooseItems', projectLoose);
  if (projectQuery) setProjectSearchFolds();
  renderProjectSettings();
  renderProjectTree();
};
$('project-threshold').addEventListener('change', () => setTimeout(() => currentIndex && renderSessions(currentIndex)));
$('project-threshold').onchange = (event) => {
  const value = projectThreshold(event.target.value);
  event.target.value = value;
  localStorage.setItem('projectsLargeGroup', String(value));
  renderProjectSettings();
  renderProjectTree();
};

// Large groups in Settings: the groups over the limit, with Convert, and the groups that never get the note.

function renderProjectLarge() {
  const groups = projectGroups();
  const large = groups.filter((group) => projectOverLimit(group.id, group.count));
  $('project-large-list').replaceChildren(...large.map((group) => {
    const row = node('div', 'row');
    const text = node('div', 'row__text');
    text.append(node('span', 'row__label', group.name), node('p', 'row__hint', tp('projects.chat-count', group.count)));
    const convert = node('button', 'btn btn--xs', t('projects.convert-workspace-menu'));
    convert.type = 'button';
    convert.onclick = () => convertProjectDialog(group, convert);
    const ctl = node('div', 'row__ctl');
    ctl.append(convert);
    row.append(text, ctl);
    return row;
  }));
  $('project-large-group').hidden = !large.length;
  const excluded = projectNoSuggest();
  const listed = groups.filter((group) => excluded.has(group.id));
  $('project-nosuggest-list').replaceChildren(...listed.map((group) => {
    const row = node('div', 'row');
    const text = node('div', 'row__text');
    text.append(node('span', 'row__label', group.name));
    const remove = node('button', 'btn btn--ghost btn--xs', t('common.remove'));
    remove.type = 'button';
    remove.setAttribute('aria-label', t('projects.nosuggest-remove', { name: group.name }));
    remove.onclick = () => {
      const done = () => setProjectNoSuggest([group], false);
      if (!motionAllowed()) return done();
      row.classList.add('is-leaving');
      row.addEventListener('transitionend', done, { once: true });
    };
    const ctl = node('div', 'row__ctl');
    ctl.append(node('span', 'meta', tp('projects.chat-count', group.count)), remove);
    row.append(text, ctl);
    return row;
  }));
  $('project-nosuggest-empty').hidden = listed.length > 0;
}

// Turns the note off (exclude) or back on for these groups, with an undo.
function setProjectNoSuggest(groups, exclude, undoable = true) {
  if (!groups.length) return;
  const before = localStorage.getItem('projectsNoSuggest');
  const ids = projectNoSuggest();
  for (const group of groups) {
    if (exclude) ids.add(group.id);
    else ids.delete(group.id);
  }
  localStorage.setItem('projectsNoSuggest', JSON.stringify([...ids]));
  renderProjectSettings();
  renderProjectTree();
  if (currentIndex) renderSessions(currentIndex);
  if (!undoable) return;
  const name = groups.length > 1 ? tp('projects.group-count', groups.length) : groups[0].name;
  showUndo(t(exclude ? 'projects.nosuggest-off' : 'projects.nosuggest-on', { name }), () => {
    if (before == null) localStorage.removeItem('projectsNoSuggest');
    else localStorage.setItem('projectsNoSuggest', before);
    renderProjectSettings();
    renderProjectTree();
    if (currentIndex) renderSessions(currentIndex);
  });
}

$('project-suggest').onchange = (event) => {
  localStorage.setItem('projectsSuggest', event.target.checked ? 'on' : 'off');
  renderProjectSettings();
  renderProjectTree();
  if (currentIndex) renderSessions(currentIndex);
};
for (const input of document.querySelectorAll('input[name="project-convert"]')) {
  input.onchange = () => localStorage.setItem('projectsConvertMode', input.value);
}
$('project-convert-auto').onchange = (event) => localStorage.setItem('projectsConvertAuto', event.target.checked ? 'on' : 'off');

// The dialog that adds groups to the never-suggest list.
const noSuggestDialog = $('nosuggest-dialog');
let noSuggestOpener = null;
function noSuggestPicked() {
  return [...$('nosuggest-opts').querySelectorAll('input:checked')].map((input) => projectModel.items.get(input.value)).filter(Boolean);
}
function syncNoSuggest() {
  const count = noSuggestPicked().length;
  $('nosuggest-aside').textContent = tp('projects.nosuggest-selected', count);
  $('nosuggest-go').disabled = !count;
  $('nosuggest-go').textContent = tp('projects.nosuggest-go', Math.max(count, 1));
  const query = $('nosuggest-q').value.trim().toLowerCase();
  let shown = 0;
  for (const row of $('nosuggest-opts').children) {
    row.hidden = Boolean(query) && !row.dataset.name.toLowerCase().includes(query);
    if (!row.hidden) shown += 1;
  }
  $('nosuggest-nomatch').hidden = !$('nosuggest-opts').children.length || shown > 0;
}
document.addEventListener('click', (event) => {
  const opener = event.target.closest('[data-nosuggest-add]');
  if (!opener) return;
  noSuggestOpener = opener;
  const excluded = projectNoSuggest();
  const groups = projectGroups().filter((group) => !excluded.has(group.id));
  $('nosuggest-opts').replaceChildren(...groups.map((group) => {
    const row = node('label', 'row');
    row.dataset.name = group.name;
    const check = node('input', 'check');
    check.type = 'checkbox';
    check.value = group.id;
    const ctl = node('span', 'row__ctl');
    ctl.append(node('span', 'meta', tp('projects.chat-count', group.count)), check);
    row.append(node('span', 'row__text', group.name), ctl);
    return row;
  }));
  $('nosuggest-q').value = '';
  $('nosuggest-none').hidden = groups.length > 0;
  $('nosuggest-none').textContent = t(excluded.size ? 'projects.nosuggest-none' : 'projects.nosuggest-nogroups');
  syncNoSuggest();
  noSuggestDialog.showModal();
  $('nosuggest-q').focus();
});
$('nosuggest-opts').onchange = syncNoSuggest;
$('nosuggest-q').oninput = syncNoSuggest;
$('nosuggest-form').onsubmit = (event) => event.preventDefault();
$('nosuggest-cancel').onclick = () => noSuggestDialog.close();
$('nosuggest-go').onclick = () => {
  const groups = noSuggestPicked();
  noSuggestDialog.close();
  setProjectNoSuggest(groups, true);
};
noSuggestDialog.addEventListener('close', () => {
  if (noSuggestOpener?.isConnected) noSuggestOpener.focus();
  noSuggestOpener = null;
});
function setProjectSearchFolds() {
  projectSearchOpen.clear();
  if (!projectQuery) return;
  for (const item of projectModel.items.values()) {
    if (item.kind === 'chat') continue;
    projectSearchOpen.add(item.id);
    if (item.kind === 'workspace') projectSearchOpen.add(`loose:${projectLoose}:${item.id}`);
  }
  projectSearchOpen.add(`loose:${projectLoose}:root`);
}
projectsSearch.oninput = () => {
  projectQuery = projectsSearch.value.trim().toLowerCase();
  setProjectSearchFolds();
  renderProjectTree(true);
};
projectsFoldAll.onclick = () => {
  const folds = [...projectsTree.querySelectorAll('.project-fold')];
  const set = projectFolds();
  const collapse = folds.some((fold) => fold.getAttribute('aria-expanded') === 'true');
  for (const fold of folds) {
    if (collapse) set.delete(fold.dataset.fold);
    else set.add(fold.dataset.fold);
  }
  renderProjectTree();
};
$('selection-clear').onclick = clearProjectSelection;
$('selection-move').onclick = (event) => {
  const anchor = event.currentTarget;
  const items = markedProjectChats();
  if (items.length) openProjectMenu(anchor, batchProjectActions(items, anchor));
};
settingsDialog.addEventListener('keydown', (event) => {
  if (event.key !== 'Escape' || settingsSection !== 'projects' || !projectsVisible() || !projectMarked.size || menu.matches(':popover-open') || iconPicker.open || projectsFormDialog.open) return;
  event.preventDefault();
  event.stopPropagation();
  clearProjectSelection();
}, true);

projectAiIcons.onclick = (event) => iconsWithAiDialog(projectDestinations().map(([item]) => item.id), event.currentTarget);
projectNewGroup.onclick = (event) => newProjectDialog('group', null, event.currentTarget);
projectNewWorkspace.onclick = (event) => newProjectDialog('workspace', null, event.currentTarget);
$('project-main-folder-edit').onclick = (event) => mainProjectFolderDialog(event.currentTarget);

function projectField(name, label, id, max, className, value = '') {
  const wrapper = node('label', className, label);
  const input = node('input');
  Object.assign(input, { type: 'text', name, id, maxLength: max, value, autocomplete: 'off', spellcheck: false });
  wrapper.append(input);
  return { wrapper, input };
}

function projectFormError(form, message, input) {
  const errors = form.querySelectorAll('.dlg__err');
  for (const error of errors) error.textContent = '';
  for (const field of form.querySelectorAll('[aria-invalid]')) field.removeAttribute('aria-invalid');
  if (!message) return;
  const error = document.getElementById(input?.getAttribute('aria-describedby')) ?? errors[errors.length - 1];
  error.textContent = message;
  if (input) {
    input.setAttribute('aria-invalid', 'true');
    input.focus();
  }
}

function projectInvalid(form, key, input) {
  projectFormError(form, t(key), input);
}

async function submitProjectForm(form, save) {
  if (projectBusy) return false;
  projectBusy = true;
  const controls = [...form.querySelectorAll('input, textarea, select, button')].filter((input) => !input.disabled);
  const submit = form.querySelector('[type="submit"]');
  submit.setAttribute('aria-busy', 'true');
  for (const control of controls) control.disabled = true;
  try {
    await save();
    return true;
  } catch (error) {
    projectFormError(form, t('projects.error.save', { error: String(error) }));
    return false;
  } finally {
    for (const control of controls) control.disabled = false;
    submit.removeAttribute('aria-busy');
    projectBusy = false;
  }
}

function renderProjectDetails(force = false) {
  const item = projectModel.items.get(projectSelected);
  const signature = JSON.stringify(item && [item.id, item.name, item.description, item.path, item.folder, item.parent?.name,
    item.parent?.path, item.session?.projectPending, item.session && projectStatus(item.session), item.session?.earlier.map((session) => [session.id, session.title, session.lastAt]), sidebarIcon(item)]);
  if (!force && signature === projectDetailSignature) return;
  projectDetailSignature = signature;
  const draft = projectsDetails.querySelector('form');
  const preserve = !force && draft && item && draft.dataset.project === item.id && draft.elements.title && !draft.querySelector('[type="submit"]').disabled;
  const activeName = preserve && draft.contains(document.activeElement) && document.activeElement.name;
  const details = node('h3', '', t('projects.details'));
  projectsDetails.replaceChildren(details);
  if (!item) {
    projectsDetails.append(node('p', 'project-hint', t('projects.pick-item')));
    return;
  }

  const head = node('div', 'project-details__head');
  const kind = { workspace: 'organize.workspace.label', group: 'organize.group.label', chat: 'projects.chat' };
  head.append(item.kind === 'chat' ? projectChatStatus(item) : projectMark(item), details,
    node('span', 'project-details__kind', t(kind[item.kind])));
  const form = node('form');
  form.dataset.project = item.id;
  form.noValidate = true;
  const fields = node('div', 'project-fields');
  const { wrapper, input: title } = projectField('title', t('projects.field-title'), 'detail-title', item.kind === 'workspace' ? 40 : 120, 'project-field',
    preserve ? draft.elements.title.value : item.name);
  const inputSurface = node('span', 'field');
  inputSurface.append(title);
  wrapper.append(inputSurface);
  title.setAttribute('aria-describedby', 'detail-error');
  const descriptionLabel = node('label', 'project-field', t('projects.description'));
  const description = node('textarea');
  Object.assign(description, { id: 'detail-description', name: 'description', rows: 2, maxLength: 280,
    placeholder: t('projects.description-placeholder'), value: preserve ? draft.elements.description.value : item.description });
  descriptionLabel.append(description);
  const error = node('p', 'dlg__err');
  error.id = 'detail-error';
  error.role = 'alert';
  fields.append(wrapper, descriptionLabel, error);
  const actions = node('div', 'dlg__acts');
  const save = node('button', 'btn btn--accent', t('projects.save'));
  save.type = 'submit';
  actions.append(save);
  function fitDescription() {
    if (CSS.supports('field-sizing', 'content')) return;
    description.style.height = 'auto';
    description.style.height = `${description.scrollHeight + description.offsetHeight - description.clientHeight}px`;
  }
  const sync = () => {
    save.disabled = Boolean(item.session?.projectPending) ||
      (title.value.trim() === item.name.trim() && description.value.trim() === item.description.trim());
    fitDescription();
  };
  form.oninput = () => { projectFormError(form, ''); sync(); };
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (save.disabled) return;
    const name = title.value.trim();
    const problem = nameError(name, item.kind, projectModel.items, item.id);
    if (problem) return projectInvalid(form, problem, title);
    if (await submitProjectForm(form, () => saveProjectDetails(item, name, description.value.trim()))) {
      renderProjectDetails(true);
      $('detail-title')?.focus({ preventScroll: true });
    }
  };
  form.append(fields, actions);
  projectsDetails.replaceChildren(head, form, item.kind === 'chat' ? projectSessionsList(item) : projectFolderDetails(item));
  sync();
  if (activeName) form.elements[activeName]?.focus({ preventScroll: true });
}

function projectSessionsList(item) {
  const section = node('section', 'project-sessions');
  const heading = node('h4', '', t('projects.sessions'));
  heading.id = 'detail-sessions';
  heading.tabIndex = -1;
  section.append(heading);
  if (!item.session.earlier.length) {
    section.append(node('p', 'project-hint', t('projects.no-sessions')));
    return section;
  }
  const list = node('ol');
  for (const session of item.session.earlier) {
    const row = node('li', 'project-session');
    row.dataset.tip = `${session.title}\n${session.id}`;
    row.append(node('span', 'project-session__t', session.title), projectDate(session, 'project-session__meta'));
    list.append(row);
  }
  section.append(list);
  return section;
}

function projectFolderDetails(item) {
  const section = node('section', 'project-folder');
  const parent = item.parent?.name ?? t('projects.the-main-folder');
  const inherited = !projectIsOwner(item);
  const base = joinFolder(projectParentPath(item), '').toLowerCase();
  const subfolder = item.kind === 'group' && item.folder && item.path.length > base.length && item.path.toLowerCase().startsWith(base);
  const relation = inherited ? t('projects.inherited', { parent })
    : subfolder ? t('projects.subfolder', { parent }) : t(projectOwnsFolder(item) ? 'projects.own-folder' : 'projects.default-workspace-folder');
  const actions = node('div', 'project-folder__acts');
  const change = projectButton(t('projects.change-folder-menu'), (event) => projectFolderDialog(item, event.currentTarget), 'btn', 'folder');
  change.id = 'detail-folder';
  const rename = projectButton(t('projects.rename-folder-menu'), (event) => renameProjectFolderDialog(item, event.currentTarget), 'btn', 'edit');
  rename.id = 'detail-folder-rename';
  rename.disabled = inherited;
  actions.append(change, rename);
  section.append(node('h4', '', t('projects.folder')), node('span', 'project-path', item.path), node('p', 'project-hint', relation), actions);
  return section;
}

function projectUndo(message, undo, duration = 8000) {
  showUndo(message, undo, !undo, duration);
}

async function refreshAfterProjectChange(settings = false) {
  try {
    if (settings) await loadFrugalSettings();
    await refreshProjects();
  } catch (error) {
    showProjectIndexError(error);
  }
}

async function changeProject(message, writes, { select = projectSelected, clearSelection = false, afterWrite } = {}) {
  const selected = projectSelected;
  const snapshotId = await deck.changeProjects(typeof writes === 'function' ? writes() : writes);
  afterWrite?.();
  projectSelected = select;
  if (clearSelection) projectMarked.clear();
  const undo = async () => {
    if (projectBusy) {
      projectUndo(message, undo);
      return;
    }
    projectBusy = true;
    try {
      await deck.restoreProjects(snapshotId);
      projectSelected = selected;
      projectMarked.clear();
      await refreshAfterProjectChange();
      if (projectsVisible()) focusProject(projectSelected);
      projectUndo(t('projects.undone'), null, 4500);
    } catch (error) {
      projectUndo(t('projects.error.save', { error: String(error) }), undo);
    } finally {
      projectBusy = false;
    }
  };
  await refreshAfterProjectChange();
  projectUndo(message, undo);
}

function projectMetaWrite(item, name, description = item.description, folder = item.folder) {
  return { write: 'projects_meta_set', kind: item.kind, name, description, folder, position: item.position ?? null };
}

async function saveProjectDetails(item, name, description) {
  const renamed = name !== item.name.trim();
  const chat = item.kind === 'chat';
  const folder = renamed && item.kind === 'workspace' && !item.folder &&
    item.path !== effectiveFolder(item, projectParentPath(item), projectMainFolder(), name) ? item.path : item.folder;
  const key = chat ? item.session.id : name;
  await changeProject(renamed ? t('projects.renamed', { name }) : t('projects.description-saved'), () => {
    const writes = [];
    if (renamed) {
      if (chat) {
        writes.push({ write: 'sessions_set_title', id: key, title: name });
      } else {
        const write = item.kind === 'workspace' ? 'workspaces_rename' : 'groups_rename';
        const rename = { write, from: item.name, to: name };
        if (item.kind === 'group') {
          rename.ids = (projectSessions ?? currentIndex?.sessions ?? []).filter((session) =>
            (session.userGroup ?? (!session.space && !session.noGroup ? session.topic : null))?.toLowerCase() === item.name.toLowerCase()).map((session) => session.id);
        }
        writes.push(rename);
      }
    }
    if (!renamed || folder !== item.folder || description !== item.description) {
      writes.push(projectMetaWrite(item, key, description, folder));
    }
    return writes;
  }, {
    select: chat ? item.id : ownerKey(item.kind, name),
    afterWrite() {
      if (!renamed || chat) return;
      const next = ownerKey(item.kind, name);
      if (next === item.id) return;
      for (const set of [projectOpen, projectSearchOpen, projectShowAll]) {
        if (set.delete(item.id)) set.add(next);
      }
      for (const mode of projectLooseModes) {
        const old = 'loose:' + mode + ':' + item.id;
        for (const set of [projectOpen, projectSearchOpen, projectSeen]) {
          if (set.delete(old)) set.add('loose:' + mode + ':' + next);
        }
      }
    },
  });
}

function openProjectDialog({ title, note, verb, opener, body, submit, danger = false, afterClose }) {
  if (projectsFormDialog.open || projectBusy) return;
  const form = node('form');
  form.noValidate = true;
  const header = node('div', 'dlg__head');
  const heading = node('h2', 'dialog__title', title);
  heading.id = 'project-dialog-title';
  const close = () => projectsFormDialog.close();
  header.append(heading, projectIconButton('x', t('common.close'), close, 'btn btn--icon btn--ghost'));
  const fields = node('div', 'dlg__body');
  const error = node('p', 'dlg__err');
  error.role = 'alert';
  fields.append(...body, error);
  const actions = node('div', 'dlg__acts');
  const save = node('button', danger ? 'btn btn--danger' : 'btn btn--accent', verb);
  save.type = 'submit';
  actions.append(projectButton(t('common.cancel'), close, 'btn btn--ghost'), save);
  form.append(header);
  if (note) form.append(node('p', 'dlg__note', note));
  form.append(fields, actions);
  form.oninput = () => projectFormError(form, '');
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (projectBusy) return;
    projectFormError(form, '');
    const apply = submit(form);
    if (apply && await submitProjectForm(form, apply)) close();
  };
  projectsFormDialog.oncancel = (event) => { if (projectBusy) event.preventDefault(); };
  projectsFormDialog.onclose = () => {
    const restored = opener?.isConnected ? opener : opener?.id ? $(opener.id) : null;
    const current = opener?.dataset.project && projectRow(opener.dataset.project, opener.dataset.part);
    if (restored && !restored.closest('[hidden]')) restored.focus({ preventScroll: true });
    else if (current && !current.closest('[hidden]')) current.focus({ preventScroll: true });
    else focusProject(projectSelected, opener?.dataset.part);
    afterClose?.();
  };
  projectsFormDialog.replaceChildren(form);
  projectsFormDialog.showModal();
  form.querySelector('input[type="text"], select')?.focus();
  return form;
}

function projectDialogField(name, label, value = '', max = 120) {
  const { wrapper, input } = projectField(name, label, `project-form-${name}`, max, 'dlg__f', value);
  const error = node('p', 'dlg__err');
  error.id = `${input.id}-error`;
  error.role = 'alert';
  input.setAttribute('aria-describedby', error.id);
  return { input, body: [wrapper, error] };
}

function projectPathField(value) {
  const { input, body } = projectDialogField('folder', t('projects.folder-path'), value, 500);
  const line = node('div', 'dlg-folder-line');
  const browse = projectButton(t('projects.browse'), async () => {
    try {
      const picked = await deck.pickFolder();
      if (!picked || !projectsFormDialog.open || !input.isConnected) return;
      input.value = cleanPath(picked);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    } catch (error) {
      if (projectsFormDialog.open && input.isConnected) projectFormError(input.form, t('projects.error.save', { error: String(error) }), input);
    }
  }, 'btn', 'folder');
  line.append(...body, browse);
  return { input, line };
}

function projectFolderOptions(kind, mode, path, getDefault) {
  const modes = node('fieldset');
  modes.append(node('legend', '', t('projects.folder')));
  const defaultHint = node('small');
  for (const [value, title, hint] of [
    ['default', t(kind === 'workspace' ? 'projects.default-workspace-folder' : 'projects.inherit-folder'), defaultHint],
    ['custom', t('projects.own-folder'), node('small', '', t('projects.own-folder-hint'))],
  ]) {
    const label = node('label', 'dlg-option');
    const input = node('input');
    Object.assign(input, { type: 'radio', name: 'folder-mode', value, checked: value === mode });
    const text = node('span', '', title);
    text.append(hint);
    label.append(input, text);
    modes.append(label);
  }
  const field = projectPathField(path);
  const preview = node('div');
  const mapping = node('pre', 'dlg-preview project-path');
  preview.append(node('p', 'project-hint', t('projects.mapping')), mapping);
  const own = () => modes.querySelector(':checked')?.value === 'custom';
  const draw = () => {
    const fallback = getDefault();
    defaultHint.textContent = kind === 'workspace' ? t('projects.under-main') : fallback;
    field.line.hidden = !own();
    mapping.textContent = own() ? cleanPath(field.input.value) : fallback;
  };
  return {
    ...field, own, body: [modes, field.line, preview],
    wire(form) {
      if (!form) return;
      form.addEventListener('input', draw);
      form.addEventListener('change', draw);
      draw();
    },
  };
}

function projectDestinations(excluded = []) {
  const destinations = [];
  function visit(item, depth) {
    if (item.kind === 'chat' || excluded.some((branch) => branch.id === item.id)) return;
    destinations.push([item, depth]);
    for (const child of item.children) visit(child, depth + 1);
  }
  for (const kind of ['workspace', 'group']) {
    for (const root of projectSiblings(kind, null)) visit(root, 0);
  }
  return destinations;
}

function projectSelect(name, label, options, selected = '') {
  const wrapper = node('label', 'dlg__f', label);
  const input = Object.assign(node('select'), { name });
  const preview = node('button');
  preview.type = 'button';
  preview.append(node('selectedcontent'));
  input.append(preview);
  for (const [id, text, depth = 0] of options) input.add(new Option('\u00a0\u00a0'.repeat(depth) + text, id));
  if (options.some(([id]) => id === selected)) input.value = selected;
  wrapper.append(input);
  return { input, wrapper };
}

function projectRadio(name, value, title, { checked = false, disabled = false, hint } = {}) {
  const label = node('label', 'dlg-option');
  const input = Object.assign(node('input'), { type: 'radio', name, value, checked, disabled });
  const text = node('span', '', title);
  if (hint) text.append(node('small', '', hint));
  label.append(input, text);
  return label;
}

function revealProject(item, parent = item?.parent) {
  for (const folds of [projectOpen, projectFolds()]) {
    for (let at = parent; at; at = at.parent) folds.add(at.id);
    if (item?.kind === 'chat') {
      const key = parent?.id ?? 'root';
      if (parent?.kind !== 'group' && projectLoose !== 'root') folds.add('loose:' + projectLoose + ':' + key);
    } else if (item) folds.add(item.id);
  }
}

const projectPathKey = (path) => cleanPath(path).replace(/\/$/, '').toLowerCase();
const projectSubject = (items) => items.length === 1 ? '“' + items[0].name + '”'
  : t('projects.total', { count: items.length.toLocaleString() });

function projectSessionsFor(item) {
  const sessions = projectSessions ?? currentIndex?.sessions ?? [];
  const members = sessions.filter((session) => (session.chatId ?? session.id) === item.session.chatId);
  return members.length ? members : [item.session];
}

function collectProjectPlacements(placements, sessions, parent, force = false) {
  const group = parent?.kind === 'group' ? parent.name : null;
  const space = parent?.kind === 'workspace' ? parent.name : '';
  for (const session of sessions) {
    const placement = { id: session.id };
    if (force || (session.space ?? '') !== space) placement.space = space;
    if (force || (group ? session.userGroup !== group : !session.noGroup)) placement.group = group;
    if (placement.space !== undefined || placement.group !== undefined) placements.push(placement);
  }
}

function addProjectPlacements(writes, placements, positions = []) {
  if (placements.length || positions.length) {
    writes.push({ write: 'sessions_place', placements, positions });
  }
}

function placeProjectGroup(item, parent, writes) {
  writes.push({ write: 'groups_set_parent', name: item.name, parent: parent?.kind === 'group' ? parent.name : null });
  if (parent?.kind !== 'group') {
    writes.push({ write: 'sessions_set_workspace', group: item.name, workspace: parent?.name ?? '' });
  }
}

function preservedProjectFolder(item, parent) {
  return item.folder ?? (projectPathKey(item.path) === projectPathKey(parent?.path ?? projectMainFolder()) ? null : item.path);
}

function projectPosition(item, folder, position) {
  if (item.position === position && (item.folder ?? null) === folder) return;
  const name = item.kind === 'chat' ? item.session.id : item.name;
  return { name, description: item.description, folder, position };
}

function revealProjectList(item, parent, position) {
  revealProject(item, parent);
  if (item.kind === 'chat' && !parent && sessionView === 'topics' && !openGroups.has(NO_TOPIC)) {
    openGroups.add(NO_TOPIC);
    saveOpenGroups();
  }
  if (item.kind === 'chat' && position >= 6) projectShowAll.add(parent?.id ?? 'root');
}

async function runProjectAction(action) {
  if (projectBusy) return;
  projectBusy = true;
  try {
    await action();
  } catch (error) {
    projectUndo(t('projects.error.save', { error: String(error) }), null, 4500);
  } finally {
    projectBusy = false;
  }
}

async function relocateProjects(items, parent, anchor = null, direction = 'after') {
  items = items.map((item) => projectModel.items.get(item.id)).filter(Boolean);
  const first = items[0];
  if (!first) return false;
  if (parent) {
    parent = projectModel.items.get(parent.id);
    if (!parent) return false;
  }
  if (anchor) {
    anchor = projectModel.items.get(anchor.id);
    if (!anchor || anchor.parent !== (parent ?? null) || anchor.kind !== first.kind) return false;
  }
  const legacyOrder = first.kind === 'workspace' && anchor && first.parent === parent && anchor.parent === parent;
  if ((!legacyOrder && !canPlace(items, parent, projectModel.items)) || items.includes(anchor)) return false;
  const siblings = projectSiblings(first.kind, parent);
  const order = siblings.filter((item) => !items.includes(item));
  const index = anchor ? order.indexOf(anchor) + (direction === 'after' ? 1 : 0) : order.length;
  order.splice(index, 0, ...items);
  if (order.length === siblings.length && order.every((item, i) => item === siblings[i])) return false;
  const values = { subject: projectSubject(items), anchor: anchor?.name,
    target: parent?.name ?? t(first.kind === 'chat' ? 'projects.loose-chats' : first.kind === 'workspace' ? 'sidebar.workspaces' : 'sidebar.groups') };
  const message = t(anchor ? (direction === 'before' ? 'projects.moved-before' : 'projects.moved-after') : 'projects.moved-to', values);
  revealProjectList(first, parent, index);
  if (first.kind === 'chat' && index + items.length > 6) projectShowAll.add(parent?.id ?? 'root');
  await changeProject(message, () => {
    const writes = [];
    const placements = [];
    const positions = [];
    for (const item of items) {
      if (item.parent === parent) continue;
      if (item.kind === 'chat') {
        collectProjectPlacements(placements, projectSessionsFor(item), parent);
      } else if (item.kind === 'group') {
        placeProjectGroup(item, parent, writes);
      } else {
        writes.push({ write: 'workspaces_set_parent', name: item.name, parent: '' });
      }
    }
    for (const [position, item] of order.entries()) {
      const folder = item.kind === 'group' && item.parent !== parent ? preservedProjectFolder(item, parent) : item.folder ?? null;
      const update = projectPosition(item, folder, position + 1);
      if (!update) continue;
      if (item.kind === 'chat') positions.push(update);
      else writes.push({ write: 'projects_meta_set', kind: item.kind, ...update });
    }
    addProjectPlacements(writes, placements, positions);
    return writes;
  }, { select: first.id });
  return true;
}

function moveProjectDialog(items, opener) {
  const first = items[0];
  const workspace = first.kind === 'workspace';
  const group = first.kind === 'group';
  const options = workspace
    ? [['', t('projects.end-workspaces')], ...projectSiblings('workspace', null).filter((item) => item !== first)
      .map((item) => [item.id, t('projects.before-workspace', { name: item.name })])]
    : [['', t(group ? 'projects.groups-root' : 'projects.loose-root')], ...projectDestinations(items)
      .filter(([target]) => canPlace(items, target, projectModel.items))
      .map(([target, depth]) => [target.id, !group && target.kind === 'workspace'
        ? t('projects.workspace-loose', { name: target.name }) : target.name, depth])];
  const destination = projectSelect('destination', t('projects.move-to'), options, workspace ? '' : first.parent?.id);
  const body = [destination.wrapper];
  const parent = () => projectModel.items.get(destination.input.value) ?? null;
  const path = group ? projectPathField(first.path) : null;
  const mode = () => form.elements['move-folder'].value;
  const targetFolder = () => {
    const base = parent()?.path ?? projectMainFolder();
    return { keep: first.path, inherit: base, subfolder: joinFolder(base, first.name), custom: cleanPath(path.input.value) }[mode()];
  };
  const mapping = node('pre', 'dlg-preview project-path');
  if (group) {
    const choices = node('fieldset');
    choices.append(node('legend', '', t('projects.folder')));
    for (const value of ['keep', 'inherit', 'subfolder', 'custom']) {
      choices.append(projectRadio('move-folder', value, t('projects.move-folder.' + value), {
        checked: value === 'keep', hint: value === 'keep' ? first.path : '',
      }));
    }
    const preview = node('div');
    preview.append(node('p', 'project-hint', t('projects.mapping')), mapping);
    body.push(choices, path.line, preview);
  }
  let review;
  const form = openProjectDialog({
    title: t('projects.move-title', { subject: projectSubject(items) }),
    note: t(workspace ? 'projects.move-workspace-note' : 'projects.move-note'), verb: t('projects.move'), opener, body,
    submit(form) {
      const target = parent();
      if (workspace) return () => relocateProjects(items, null, target, 'before');
      if (!canPlace(items, target, projectModel.items)) {
        return projectInvalid(form, 'projects.error.destination', destination.input);
      }
      if (group && mode() === 'custom' && pathError(path.input.value)) return projectInvalid(form, 'projects.error.path', path.input);
      const to = group ? targetFolder() : null;
      if (group && folderChange(first, first.path, to, to) === 'projects.error.inside') {
        return projectInvalid(form, 'projects.error.inside', mode() === 'custom' ? path.input : null);
      }
      return async () => {
        await relocateProjects(items, target);
        if (group && projectPathKey(first.path) !== projectPathKey(to)) review = to;
      };
    },
    afterClose() {
      if (review) openFolderMove(first, first.path, review, { rename: false });
    },
  });
  if (group && form) {
    const draw = () => {
      path.line.hidden = mode() !== 'custom';
      mapping.textContent = targetFolder();
    };
    form.addEventListener('input', draw);
    form.addEventListener('change', draw);
    draw();
  }
}

async function removeProjectChats(items) {
  const grouped = items.map((item) => projectModel.items.get(item.id)).filter((item) => item?.parent?.kind === 'group');
  if (!grouped.length) return;
  for (const item of grouped) {
    const parent = projectWorkspace(item.parent);
    revealProjectList(item, parent, projectSiblings('chat', parent).length + grouped.length - 1);
  }
  await changeProject(t('projects.moved-out'), () => {
    const writes = [];
    const nextPositions = new Map();
    const placements = [];
    const positions = [];
    for (const item of grouped) {
      const parent = projectWorkspace(item.parent);
      const next = nextPositions.get(parent) ?? projectSiblings('chat', parent).reduce((max, chat) => Math.max(max, chat.position ?? 0), 0) + 1;
      collectProjectPlacements(placements, projectSessionsFor(item), parent);
      const update = projectPosition(item, null, next);
      if (update) positions.push(update);
      nextPositions.set(parent, next + 1);
    }
    addProjectPlacements(writes, placements, positions);
    return writes;
  }, { select: items[0].id });
  focusProject(items[0].id);
}

// v3: Rename turns the row's title into a field. Enter or leaving it saves, Escape cancels; a row without a title opens the dialog.
function renameInline(item, anchor) {
  const row = anchor?.closest?.('.navrow');
  const title = row?.querySelector(':scope > .navrow__t');
  if (!title) return renameProjectDialog(item, anchor);
  const input = node('input', 'input rename');
  input.value = item.name;
  input.maxLength = item.kind === 'workspace' ? 40 : 120;
  input.spellcheck = false;
  input.setAttribute('aria-label', t('projects.field-title'));
  const draggable = row.draggable;
  row.draggable = false;
  title.replaceWith(input);
  input.focus();
  input.select();
  let done = false;
  const finish = (save) => {
    if (done) return;
    const name = input.value.trim();
    const changed = save && name !== item.name.trim();
    const error = changed && nameError(name, item.kind, projectModel.items, item.id);
    if (error && save !== 'blur') {
      input.setAttribute('aria-invalid', 'true');
      showUndo(error, null, true);
      return;
    }
    done = true;
    row.draggable = draggable;
    input.replaceWith(title);
    if (changed && !error) runProjectAction(() => saveProjectDetails(item, name, item.description));
  };
  input.addEventListener('keydown', (event) => {
    event.stopPropagation();
    if (event.key === 'Enter') { event.preventDefault(); finish(true); }
    if (event.key === 'Escape') { event.preventDefault(); finish(false); }
  });
  input.addEventListener('input', () => input.removeAttribute('aria-invalid'));
  input.addEventListener('click', (event) => { event.stopPropagation(); event.preventDefault(); });
  input.addEventListener('blur', () => finish('blur'));
}

function renameProjectDialog(item, opener) {
  const { input, body } = projectDialogField('title', t('projects.field-title'), item.name, item.kind === 'workspace' ? 40 : 120);
  openProjectDialog({
    title: t('projects.rename-title', { name: item.name }), note: t('projects.rename-hint'),
    verb: t('common.rename'), opener, body,
    submit(form) {
      const name = input.value.trim();
      const error = nameError(name, item.kind, projectModel.items, item.id);
      if (error) return projectInvalid(form, error, input);
      return () => name !== item.name.trim() ? saveProjectDetails(item, name, item.description) : undefined;
    },
  });
}

function newProjectDialog(kind, parent, opener, items = []) {
  const workspace = kind === 'workspace';
  const { input, body } = projectDialogField('title', t('projects.field-title'), items.length === 1 ? items[0].name : '', workspace ? 40 : 120);
  const parentField = workspace ? null : projectSelect('parent', t('projects.inside'), [
    ['', t('projects.groups-root')], ...projectDestinations().map(([item, depth]) => [item.id, item.name, depth]),
  ], parent?.id);
  if (parentField) body.push(parentField.wrapper);
  let pickedIcon;
  const glyph = workspace ? 'workspace' : 'topic';
  const iconButton = projectButton(t('sidebar.icon.change'), (event) => openIconPicker({
    kind, name: input.value.trim(), label: input.value.trim(), fallback: glyph,
    custom: pickedIcon,
    apply(icon) {
      pickedIcon = icon;
      iconButton.replaceChildren(sidebarMark({ kind, name: input.value.trim(), fallback: glyph }, icon),
        document.createTextNode(t('sidebar.icon.change')));
    },
  }, event.currentTarget, { anchor: event.currentTarget }), 'btn', glyph);
  const iconField = node('div');
  iconField.append(iconButton);
  body.push(iconField);
  const destination = () => projectModel.items.get(parentField?.input.value) ?? null;
  const folder = projectFolderOptions(kind, 'default', '', () => workspace
    ? joinFolder(projectMainFolder(), input.value.trim() || t('projects.title-path'))
    : destination()?.path ?? projectMainFolder());
  folder.wire(openProjectDialog({
    title: t(workspace ? 'projects.new-workspace' : 'projects.new-group'), verb: t(workspace ? 'projects.create-workspace' : 'projects.create-group'),
    opener, body: [...body, ...folder.body],
    submit(form) {
      const name = input.value.trim();
      const error = nameError(name, kind, projectModel.items);
      if (error) return projectInvalid(form, error, input);
      if (folder.own() && pathError(folder.input.value)) return projectInvalid(form, 'projects.error.path', folder.input);
      const stored = folder.own() ? cleanPath(folder.input.value) : null;
      const parent = destination();
      const id = ownerKey(kind, name);
      return async () => {
        const owner = { id, kind, name };
        revealProject(owner, parent);
        if (items.length) revealProjectList(items[0], owner, items.length - 1);
        const position = projectSiblings(kind, parent).reduce((max, item) => Math.max(max, item.position ?? 0), 0) + 1;
        await changeProject(t(workspace ? 'projects.created-workspace' : 'projects.created-group', { name }), () => {
          const writes = [{ write: 'projects_meta_set', kind, name, description: '', folder: stored, position }];
          if (parent) placeProjectGroup(owner, parent, writes);
          if (pickedIcon) writes.push({ write: 'sidebar_icon_set', kind, name, icon: pickedIcon, upload: null });
          const placements = [];
          for (const item of items) collectProjectPlacements(placements, projectSessionsFor(item), owner);
          const positions = items.map((item, index) => projectPosition(item, null, index + 1)).filter(Boolean);
          addProjectPlacements(writes, placements, positions);
          return writes;
        }, { select: id, clearSelection: true });
      };
    },
  }));
}

function convertProjectDialog(item, opener) {
  if (item.kind !== 'workspace') return convertWorkspaceDialog(item, opener);
  const parent = projectSelect('parent', t('projects.inside'), [
    ['', t('projects.groups-root')], ...projectDestinations([item]).map(([target, depth]) => [target.id, target.name, depth]),
  ]);
  const children = item.children.filter((child) => child.kind === 'group');
  const preview = node('pre', 'dlg-preview project-path');
  const form = openProjectDialog({
    title: t('projects.convert-group-title', { name: item.name }),
    note: t('projects.convert-note'), verb: t('projects.convert-group'),
    opener, body: [parent.wrapper, preview],
    submit(form) {
      const target = projectModel.items.get(parent.input.value) ?? null;
      const id = ownerKey('group', item.name);
      if (projectModel.items.has(id)) return projectInvalid(form, 'projects.error.convert-group', parent.input);
      return async () => {
        const converted = { id, kind: 'group', name: item.name };
        const position = projectSiblings('group', target).reduce((max, child) => Math.max(max, child.position ?? 0), 0) + 1;
        revealProject(converted, target);
        await changeProject(t('projects.converted-group', { name: item.name }), [{ write: 'projects_convert_layout', conversion: {
          kind: item.kind, name: item.name, description: item.description, folder: item.path, position,
          parent: target?.kind === 'group' ? target.name : null,
          workspace: target?.kind === 'workspace' ? target.name : null,
        } }], { select: id });
      };
    },
  });
  if (form) preview.textContent = [item.path, ...children.map((child) => '├─ ' + child.name), '└─ ' + t('projects.chats-in-group')].join('\n');
}

// Group to workspace (deck.html preview, #d-cws): keep the chats together, pick the groups, or review groups made from
// the topics the AI organizer already gave each session. Sort into groups automatically skips the first step.
function convertWorkspaceDialog(item, opener) {
  if (projectsFormDialog.open || projectBusy) return;
  const dialog = projectsFormDialog;
  const esc = (text) => String(text).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const svg = (name, extra = '') => `<svg class="icon${extra}" aria-hidden="true"><use href="#i-${name}"/></svg>`;
  const subgroups = item.children.filter((child) => child.kind === 'group');
  const chats = item.children.filter((child) => child.kind === 'chat');
  const S = { step: 'choose', name: item.name, mode: chats.length ? projectConvertMode() : 'together', made: [], assign: new Map(), review: null, token: 0, instructions: '', count: '' };
  const form = node('form');
  form.noValidate = true;
  const title = node('h2', 'dialog__title dlg__title');
  title.id = 'project-dialog-title';
  const head = node('div', 'dlg__head');
  head.append(title, projectIconButton('x', t('common.close'), () => dialog.close(), 'btn btn--icon btn--ghost'));
  const body = node('div', 'dlg__body');
  const foot = node('div', 'dlg__foot');
  form.append(head, body, foot);

  const button = (cls, act, label, glyph, submit = false) =>
    `<button class="btn ${cls}" type="${submit ? 'submit' : 'button'}"${act ? ` data-cw="${act}"` : ''}>${glyph ? svg(glyph) : ''}${esc(label)}</button>`;
  const primary = () => ({
    together: button('btn--accent', '', t('projects.convert-workspace'), '', true),
    pick: button('btn--accent', 'to-pick', t('projects.convert-choose'), 'arrow-right'),
    ai: button('btn--accent', 'to-ai', t('projects.convert-sort-ai'), 'sparkles'),
  }[S.mode]);
  const modeRow = (value, glyph, key, hint) => `<label class="row pickrow" data-tip="${esc(t(`projects.convert-${key}-tip`))}"><div class="row__text"><span class="row__label mlabel">${svg(glyph)}${esc(t(`projects.convert-${key}`))}</span><p class="row__hint">${esc(t(hint))}</p></div><div class="row__ctl"><input class="radio" type="radio" name="convert-mode" value="${value}"${S.mode === value ? ' checked' : ''}${value !== 'together' && !chats.length ? ' disabled' : ''}></div></label>`;
  const aiRows = () => {
    const hidden = S.mode === 'ai' ? '' : ' hidden';
    const sizes = Array.from({ length: Math.max(0, Math.min(20, chats.length) - 1) }, (_, i) => String(i + 2));
    const option = (value, label) => `<option value="${value}"${S.count === value ? ' selected' : ''}>${esc(label)}</option>`;
    return `<div class="row cvai reveal"${hidden}><div class="row__text"><label class="row__label" for="cw-instr">${esc(t('projects.convert-instructions'))}</label><textarea class="textarea" id="cw-instr" rows="3" maxlength="500" aria-describedby="cw-instr-hint" placeholder="${esc(t('projects.convert-instructions-placeholder'))}">${esc(S.instructions)}</textarea><p class="row__hint" id="cw-instr-hint">${esc(t('projects.convert-instructions-hint'))}</p></div></div>
        <div class="row cvai reveal"${hidden}><div class="row__text"><label class="row__label" for="cw-count">${esc(t('projects.convert-count'))}</label><p class="row__hint" id="cw-count-hint">${esc(t('projects.convert-count-hint'))}</p></div><div class="row__ctl"><select class="select" id="cw-count" aria-describedby="cw-count-hint"><button><selectedcontent></selectedcontent></button>${option('', t('projects.convert-count-auto'))}${sizes.map((size) => option(size, size)).join('')}</select></div></div>`;
  };
  const groupsFor = () => S.step === 'review' ? S.review.groups.map((group) => [group.id, group.name])
    : [...subgroups.map((group) => ['g:' + group.id, group.name]), ...S.made.map((group) => [group.id, group.name])];
  const select = (attr, index, selected, label) => `<select class="select" ${attr}="${index}" aria-label="${esc(label)}"><button><selectedcontent></selectedcontent></button><option value=""${selected ? '' : ' selected'}>${svg('inbox')}${esc(t('organize.group.placeholder'))}</option>${groupsFor().map(([id, name]) => `<option value="${esc(id)}"${selected === id ? ' selected' : ''}>${svg('folder')}${esc(name)}</option>`).join('')}</select>`;
  const chatRow = (attr, index, selected, label) => `<div class="row cvitem">${svg('terminal')}<span class="cvitem__t">${esc(chats[index].name)}</span>${select(attr, index, selected, label)}</div>`;
  const pickRows = () => chats.map((chat, index) => chatRow('data-pick', index, S.assign.get(index) ?? '', t('projects.convert-group-for', { name: chat.name }))).join('');
  const pickMeta = () => {
    const count = subgroups.length + S.made.length;
    form.querySelector('#cw-pmeta').textContent = tp('projects.convert-chats', chats.length) + ' · ' + (count ? tp('projects.convert-groups', count) : t('projects.convert-no-groups'));
  };
  const reviewRows = () => {
    const R = S.review;
    const row = (index, id) => chatRow('data-move', index, id, t('projects.convert-move', { name: chats[index].name }));
    const chip = (count) => `<span class="chip">${esc(tp('projects.convert-chats', count))}</span>`;
    return R.groups.map((group) => `<details class="cvgrp box" data-g="${group.id}"${group.open ? ' open' : ''}><summary class="navrow">${svg('folder')}<input class="input cvgrp__name" value="${esc(group.name)}" data-gname="${group.id}" aria-label="${esc(t('projects.convert-group-name'))}">${chip(group.idx.length)}${svg('chev', ' icon--sm chev')}</summary><div class="cvgrp__rows">${group.idx.map((index) => row(index, group.id)).join('')}</div></details>`).join('')
      + (R.rest.length ? `<details class="cvgrp box" data-g=""${R.restOpen ? ' open' : ''}><summary class="navrow">${svg('inbox')}<span class="navrow__t">${esc(t('organize.group.placeholder'))}</span>${chip(R.rest.length)}${svg('chev', ' icon--sm chev')}</summary><div class="cvgrp__rows">${R.rest.map((index) => row(index, '')).join('')}</div></details>` : '');
  };
  // items: { id, topic } per chat's session from topics_propose. A chat with no topic, or the group's own name, stays in No group.
  const propose = (items) => {
    const byId = new Map(items.map((row) => [row.id, String(row.topic ?? '').trim()]));
    const topics = new Map();
    chats.forEach((chat, index) => {
      const found = byId.get(chat.session.id) ?? '';
      const topic = found.toLowerCase() === item.name.trim().toLowerCase() ? '' : found;
      if (!topics.has(topic.toLowerCase())) topics.set(topic.toLowerCase(), { name: topic, idx: [] });
      topics.get(topic.toLowerCase()).idx.push(index);
    });
    const rest = topics.get('')?.idx ?? [];
    topics.delete('');
    const groups = [...topics.values()].sort((a, b) => a.name.localeCompare(b.name, currentLanguage()))
      .map((group, index) => ({ id: 'a' + index, name: group.name, idx: group.idx, open: index === 0 }));
    S.review = { groups, rest, restOpen: !groups.length };
  };

  // Leaving the AI step stops its run, so Cancel or Back frees the model at once.
  const stopPropose = () => {
    if (!S.proposing) return;
    S.proposing = 0;
    window.__TAURI__.core.invoke('organizer_stop').catch(() => {});
  };

  function go(step) {
    S.step = step;
    stopPropose();
    const token = ++S.token;
    const source = `<p class="cvsrc">${svg('info', ' icon--sm')}${esc(t('projects.convert-from', { name: item.name }))} · ${esc(tp('projects.convert-chats', chats.length))}</p>`;
    let html = '';
    let actions = '';
    let heading = t('projects.convert-workspace');
    if (step === 'choose') {
      html = `<div class="cvstep">${source}<div><label class="label" for="cw-name">${esc(t('projects.convert-name'))}</label><input class="input" id="cw-name" autocomplete="off" maxlength="40" aria-describedby="cw-name-error" value="${esc(S.name)}"><p class="dlg__err" id="cw-name-error" role="alert"></p></div>
        <div><span class="label">${esc(t('projects.convert-how'))}</span><div class="group__rows" role="radiogroup" aria-label="${esc(t('projects.convert-how'))}">
        ${modeRow('together', 'layers', 'together', 'projects.convert-default.loose')}${modeRow('pick', 'list-checks', 'pick', 'projects.convert-pick-hint')}${modeRow('ai', 'sparkles', 'ai', 'projects.convert-ai-hint')}
        ${aiRows()}
        <div class="row cvextra"${projectConvertAuto() ? ' hidden' : ''}><p class="row__hint">${svg('info', ' icon--sm')}<span>${esc(t('projects.convert-auto-off'))} <button class="link" type="button" data-cw="settings">${esc(t('projects.convert-open-settings'))}</button></span></p></div>
        </div><p class="hint">${esc(t('projects.convert-default-note'))}</p></div></div>`;
      actions = button('btn--ghost', 'cancel', t('common.cancel')) + `<span class="cvfoot" id="cw-prim">${primary()}</span>`;
    } else if (step === 'pick') {
      heading = t('projects.convert-pick-title');
      html = `<div class="cvstep">${source}<div class="cvtools"><span class="meta" id="cw-pmeta"></span><span class="cvtools__fill"></span><button class="btn btn--xs" type="button" data-cw="newg">${svg('plus', ' icon--sm')}${esc(t('projects.new-group'))}</button></div>
        <div class="cvnew reveal" id="cw-newrow" hidden><input class="input" id="cw-gname" autocomplete="off" maxlength="120" placeholder="${esc(t('projects.convert-group-name'))}" aria-label="${esc(t('projects.convert-group-name'))}" aria-describedby="cw-gname-error"><button class="btn btn--accent btn--xs" type="button" data-cw="addg">${esc(t('common.add'))}</button><button class="btn btn--ghost btn--xs" type="button" data-cw="cancelg">${esc(t('common.cancel'))}</button></div>
        <p class="dlg__err" id="cw-gname-error" role="alert"></p>
        <div class="group__rows cvlist" id="cw-list" role="group" aria-label="${esc(t('projects.convert-list'))}">${pickRows()}</div></div>`;
      actions = button('btn--ghost', 'back', t('common.back')) + button('btn--accent', '', t('projects.convert-workspace'), '', true);
    } else if (step === 'loading') {
      heading = t('projects.convert-sorting');
      html = `<div class="cvstep" aria-busy="true"><div class="state cvstate"><span class="state__icon"><span class="spinner"></span></span><p class="state__title">${esc(tp('projects.convert-reading', chats.length))}</p><p class="state__text">${esc(t('projects.convert-reading-text'))}</p></div>
        <div class="box cvskel" aria-hidden="true">${'<span class="skel"></span>'.repeat(6)}</div></div>`;
      actions = button('btn--ghost', 'cancel', t('common.cancel'));
      // One session per chat goes to the model, titles only. Cancel stops the run.
      const fail = (error) => {
        body.querySelector('.cvstep').outerHTML = `<div class="cvstep"><div class="state state--bad cvstate" role="alert"><span class="state__icon">${svg('alert')}</span><p class="state__title">${esc(t('projects.convert-ai-failed'))}</p><p class="state__text">${esc(error)}</p><button class="btn" type="button" data-cw="to-ai">${esc(t('common.retry'))}</button></div></div>`;
        foot.innerHTML = button('btn--ghost', 'back-ai', t('common.back'));
      };
      S.proposing = token;
      const settled = () => { if (S.proposing === token) S.proposing = 0; };
      const sort = async () => {
        const ids = chats.map((chat) => chat.session.id);
        const items = [];
        const batchSize = 300; // organizer.rs BATCH: topics_propose rejects more ids per call.
        // Topics of earlier batches, so the group count holds for the whole run. organizer.rs rejects more than 300.
        const known = () => {
          const names = new Map([[item.name.trim().toLowerCase(), '']]);
          for (const row of items) {
            const topic = String(row.topic ?? '').trim();
            if (!names.has(topic.toLowerCase())) names.set(topic.toLowerCase(), topic);
          }
          return [...names.values()].filter(Boolean).slice(0, 300);
        };
        for (let at = 0; at < ids.length; at += batchSize) {
          const reply = await window.__TAURI__.core.invoke('topics_propose', { name: item.name, ids: ids.slice(at, at + batchSize), instructions: S.instructions.trim(), count: Number(S.count) || null, known: known() });
          if (!dialog.open || S.token !== token) return settled();
          if (reply?.error || !Array.isArray(reply?.items)) throw reply?.error ?? t('error.invalid-request');
          items.push(...reply.items);
        }
        settled();
        propose(items);
        go('review');
      };
      sort().catch((error) => {
        settled();
        if (!dialog.open || S.token !== token) return;
        fail(String(error));
      });
    } else {
      heading = t('projects.convert-review-title');
      const note = S.review.groups.length ? t('projects.convert-review', {
        groups: tp('projects.convert-groups', S.review.groups.length), chats: tp('projects.convert-chats', chats.length),
      }) : t('projects.convert-review-none');
      html = `<div class="cvstep"><p class="cvsrc">${svg('sparkles', ' icon--sm')}${esc(note)}</p><div class="cvgroups" id="cw-rev">${reviewRows()}</div></div>`;
      actions = button('btn--ghost', 'back-ai', t('common.back')) + button('btn--accent', '', t('common.accept'), 'check', true);
    }
    title.textContent = heading;
    body.innerHTML = html + '<p class="dlg__err" role="alert"></p>';
    foot.innerHTML = actions;
    foot.classList.remove('cvfoot');
    void foot.offsetWidth;
    foot.classList.add('cvfoot');
    if (step === 'pick') pickMeta();
    requestAnimationFrame(() => {
      if (step === 'choose') form.querySelector('#cw-name')?.focus();
      else (body.querySelector('select, .cvgrp__name, summary') ?? foot.querySelector('button'))?.focus();
    });
  }

  // Each target group with its chats; a name that matches a group already in this one reuses it.
  function plan(entries) {
    const groups = new Map();
    for (const { name, idx, input } of entries) {
      if (!idx.length) continue;
      const trimmed = name.trim();
      const id = ownerKey('group', trimmed);
      const existing = subgroups.find((group) => group.id === id);
      const problem = !existing && nameError(trimmed, 'group', projectModel.items, item.id);
      if (problem) return projectInvalid(form, problem, input);
      const entry = groups.get(id) ?? { group: existing ?? { kind: 'group', id, name: trimmed }, created: !existing, chats: [] };
      entry.chats.push(...idx.map((index) => chats[index]));
      groups.set(id, entry);
    }
    return [...groups.values()];
  }
  function nameProblem() {
    const name = S.name.trim();
    const problem = nameError(name, 'workspace', projectModel.items);
    return problem || (projectModel.items.has(ownerKey('workspace', name)) ? 'projects.error.convert-workspace' : '');
  }
  function named() {
    const problem = nameProblem();
    if (problem) projectInvalid(form, problem, form.querySelector('#cw-name'));
    return !problem;
  }
  const run = (layout) => async () => {
    const name = S.name.trim();
    const id = ownerKey('workspace', name);
    const converted = { id, kind: 'workspace', name };
    const position = projectSiblings('workspace', null).reduce((max, child) => Math.max(max, child.position ?? 0), 0) + 1;
    revealProject(converted, null);
    await changeProject(t('projects.converted-workspace', { name }), () => {
      let groupPosition = subgroups.reduce((max, child) => Math.max(max, child.position ?? 0), 0);
      const groups = [];
      const placements = [];
      for (const { group, created, chats: members } of layout) {
        if (created) groups.push({ name: group.name, position: ++groupPosition });
        for (const chat of members) collectProjectPlacements(placements, projectSessionsFor(chat), group, true);
      }
      return [{ write: 'projects_convert_layout', conversion: {
        kind: item.kind, name: item.name, rename: name !== item.name ? name : null,
        description: item.description, folder: item.path, position, groups, placements,
      } }];
    }, { select: id });
  };
  function addGroup() {
    const input = form.querySelector('#cw-gname');
    const name = input.value.trim();
    const id = 'n:' + ownerKey('group', name);
    const taken = S.made.some((group) => group.id === id) || subgroups.some((group) => group.id === ownerKey('group', name));
    const problem = taken ? 'projects.error.duplicate' : nameError(name, 'group', projectModel.items, item.id);
    if (problem) return projectInvalid(form, problem, input);
    projectFormError(form, '');
    S.made.push({ id, name });
    form.querySelector('#cw-newrow').hidden = true;
    const list = form.querySelector('#cw-list');
    const top = list.scrollTop;
    list.innerHTML = pickRows();
    list.scrollTop = top;
    pickMeta();
  }

  form.onchange = (event) => {
    const target = event.target;
    if (target.name === 'convert-mode') {
      S.mode = target.value;
      for (const row of form.querySelectorAll('.cvai')) row.hidden = S.mode !== 'ai';
      const slot = form.querySelector('#cw-prim');
      slot.innerHTML = primary();
      slot.classList.remove('cvfoot');
      void slot.offsetWidth;
      slot.classList.add('cvfoot');
    }
    if (target.id === 'cw-count') S.count = target.value;
    if (target.matches('[data-pick]')) S.assign.set(Number(target.dataset.pick), target.value);
    if (target.matches('[data-move]')) {
      const index = Number(target.dataset.move);
      const R = S.review;
      for (const group of R.groups) {
        group.idx = group.idx.filter((other) => other !== index);
        group.open = Boolean(form.querySelector(`[data-g="${group.id}"]`)?.open) || group.id === target.value;
      }
      R.rest = R.rest.filter((other) => other !== index);
      if (target.value) R.groups.find((group) => group.id === target.value).idx.push(index);
      else R.rest.push(index);
      R.restOpen = Boolean(form.querySelector('[data-g=""]')?.open) || !target.value;
      const list = form.querySelector('#cw-rev');
      const top = list.scrollTop;
      list.innerHTML = reviewRows();
      list.scrollTop = top;
    }
  };
  form.oninput = (event) => {
    if (event.target.id === 'cw-name') S.name = event.target.value;
    if (event.target.id === 'cw-instr') S.instructions = event.target.value;
    if (event.target.matches('[data-gname]')) S.review.groups.find((group) => group.id === event.target.dataset.gname).name = event.target.value;
    projectFormError(form, '');
  };
  form.onkeydown = (event) => {
    if (event.key === 'Enter' && event.target.id === 'cw-gname') {
      event.preventDefault();
      addGroup();
    }
    // Space and Enter in a group name edit the name; they must not fold the group.
    if (event.target.matches('.cvgrp__name') && (event.key === ' ' || event.key === 'Enter')) event.stopPropagation();
  };
  form.onclick = (event) => {
    if (event.target.matches('summary .cvgrp__name')) {
      event.preventDefault();
      return;
    }
    const action = event.target.closest('[data-cw]')?.dataset.cw;
    if (!action || projectBusy) return;
    if (action === 'cancel') dialog.close();
    if (action === 'settings') {
      dialog.close();
      Promise.resolve(openSettings('projects')).then(() => document.querySelector('#settings-dialog .navrow[data-section="projects"][data-sub="more"]')?.click());
    }
    if (action === 'to-pick' && named()) go('pick');
    if (action === 'to-ai' && named()) go('loading');
    if (action === 'back') go('choose');
    if (action === 'back-ai') {
      S.mode = 'ai';
      go('choose');
    }
    if (action === 'newg') {
      form.querySelector('#cw-newrow').hidden = false;
      const input = form.querySelector('#cw-gname');
      input.value = '';
      input.focus();
    }
    if (action === 'cancelg') {
      form.querySelector('#cw-newrow').hidden = true;
      projectFormError(form, '');
    }
    if (action === 'addg') addGroup();
  };
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (projectBusy) return;
    projectFormError(form, '');
    if (nameProblem()) {
      if (S.step !== 'choose') go('choose');
      named();
      return;
    }
    let layout = [];
    if (S.step === 'pick') {
      const picked = [...subgroups.map((group) => ({ id: 'g:' + group.id, name: group.name })), ...S.made];
      layout = plan(picked.map((group) => ({ name: group.name, idx: chats.map((_, index) => index).filter((index) => S.assign.get(index) === group.id) })));
    } else if (S.step === 'review') {
      layout = plan(S.review.groups.map((group) => ({ name: group.name, idx: group.idx, input: form.querySelector(`[data-gname="${group.id}"]`) })));
    }
    if (!layout) return;
    if (await submitProjectForm(form, run(layout))) dialog.close();
  };

  dialog.oncancel = (event) => { if (projectBusy) event.preventDefault(); };
  dialog.onclose = () => {
    stopPropose();
    S.token++;
    dialog.classList.remove('dlg--md');
    if (opener?.isConnected && !opener.closest('[hidden]')) opener.focus({ preventScroll: true });
    else focusProject(projectSelected, opener?.dataset.part);
  };
  const auto = projectConvertAuto() && !nameProblem();
  if (auto && S.mode === 'together') {
    projectBusy = true;
    run([])().catch((error) => showUndo(t('projects.error.save', { error: String(error) }), null, true)).finally(() => { projectBusy = false; });
    return;
  }
  dialog.replaceChildren(form);
  dialog.classList.add('dlg--md');
  go(auto ? (S.mode === 'ai' ? 'loading' : 'pick') : 'choose');
  dialog.showModal();
  if (projectConvertAuto() && !auto) named();
}

// Choose icons with AI: pick workspaces and groups, one model request, then review before and after. One Undo restores all.
async function applyAiIcons(rows) {
  await changeProject(t('projects.icons-updated'), rows.map(({ kind, name, icon, color }) => {
    // The same rule as savePickedIcon: the default icon with no tint is no custom icon.
    const none = icon === (kind === 'workspace' ? 'workspace' : 'topic') && color === 'ink';
    return { write: 'sidebar_icon_set', kind, name, icon: none ? null : { type: 'icon', value: icon, color }, upload: null };
  }));
}

function iconsWithAiDialog(selectedIds, opener) {
  if (projectsFormDialog.open || projectBusy) return;
  const dialog = projectsFormDialog;
  const entries = projectDestinations();
  const S = { step: 'choose', picked: new Set(selectedIds), instructions: '', model: 'haiku', rows: [], missing: [], token: 0 };
  const form = node('form');
  form.noValidate = true;
  const title = node('h2', 'dialog__title dlg__title');
  title.id = 'project-dialog-title';
  const head = node('div', 'dlg__head');
  head.append(title, projectIconButton('x', t('common.close'), () => dialog.close(), 'btn btn--icon btn--ghost'));
  const body = node('div', 'dlg__body');
  const foot = node('div', 'dlg__foot');
  form.append(head, body, foot);

  const box = (tag, className, ...children) => {
    const element = node(tag, className);
    element.append(...children);
    return element;
  };
  const checkbox = (checked, change) => Object.assign(node('input', 'check'), { type: 'checkbox', checked, onchange: change });
  const cancel = () => projectButton(t('common.cancel'), () => dialog.close(), 'btn btn--ghost');
  const back = () => projectButton(t('common.back'), () => go('choose'), 'btn btn--ghost');
  const state = (className, mark, heading, text, ...more) => box('div', `state ${className}`,
    box('span', 'state__icon', mark), node('p', 'state__title', heading), node('p', 'state__text', text), ...more);
  const list = (label, rows) => {
    const element = box('div', 'group__rows cvlist', ...rows);
    element.setAttribute('role', 'group');
    element.setAttribute('aria-label', label);
    return element;
  };
  // Sidebar marks are decorative; in this dialog they are the content, so they get a name.
  const named = (mark, value, color) => {
    const label = value && [t(`sidebar.icon.label.${value}`), ...(color === 'ink' ? [] : [t(`sidebar.icon.tint.${color}`)])].join(', ');
    mark.removeAttribute('aria-hidden');
    mark.setAttribute('role', 'img');
    mark.setAttribute('aria-label', label || t('projects.icons-custom'));
    mark.dataset.tip = label || t('projects.icons-custom');
    return mark;
  };
  // The icon and tint an item shows now; no value for an emoji or an image.
  const shown = (item) => {
    const custom = sidebarIcon(item);
    if (custom && custom.type !== 'icon') return {};
    const fallback = item.kind === 'workspace' ? 'workspace' : 'topic';
    return { value: sidebarIconNames.includes(custom?.value) ? custom.value : fallback, color: sidebarTint(custom?.color) };
  };

  function chooseStep() {
    const next = projectButton(t('projects.icons-choose'), () => go('loading'), 'btn btn--accent', 'sparkles');
    const count = node('span');
    const warn = node('span', 'row__warn');
    let boxes;
    const update = () => {
      const picked = entries.map(([item]) => item).filter((item) => S.picked.has(item.id));
      all.checked = picked.length === entries.length;
      all.indeterminate = picked.length > 0 && !all.checked;
      const replaced = replacedCount(picked, sidebarIcon);
      count.textContent = tp('projects.icons-selected', picked.length);
      warn.textContent = replaced ? tp('projects.icons-replaced', replaced) : '';
      warn.hidden = !replaced;
      next.disabled = !picked.length;
    };
    const toggle = (item, checked) => checked ? S.picked.add(item.id) : S.picked.delete(item.id);
    const all = checkbox(false, () => {
      entries.forEach(([item], index) => {
        boxes[index].checked = all.checked;
        toggle(item, all.checked);
      });
      update();
    });
    boxes = entries.map(([item]) => checkbox(S.picked.has(item.id), (event) => {
      toggle(item, event.target.checked);
      update();
    }));
    const rows = entries.map(([item, depth], index) => {
      const row = box('label', 'row cvitem cvpick', boxes[index], projectMark(item), node('span', 'cvitem__t', item.name));
      row.style.setProperty('--depth', depth);
      return row;
    });

    const instructions = Object.assign(node('textarea', 'textarea'), {
      id: 'cw-icon-instr', rows: 3, maxLength: 500, value: S.instructions,
      placeholder: t('projects.icons-instructions-placeholder'), oninput: () => { S.instructions = instructions.value; },
    });
    instructions.setAttribute('aria-describedby', 'cw-icon-instr-hint');
    const instructionsLabel = node('label', 'row__label', t('projects.convert-instructions'));
    instructionsLabel.htmlFor = instructions.id;
    const instructionsHint = node('p', 'row__hint', t('projects.icons-instructions-hint'));
    instructionsHint.id = 'cw-icon-instr-hint';

    const models = box('div', 'seg', ...[['haiku', 'Haiku'], ['sonnet', 'Sonnet']].map(([value, name]) => box('label', '',
      Object.assign(node('input'), { type: 'radio', name: 'icons-model', value, checked: S.model === value, onchange: () => { S.model = value; } }),
      node('span', '', name))));
    models.setAttribute('role', 'radiogroup');
    models.setAttribute('aria-labelledby', 'cw-icon-model');
    models.setAttribute('aria-describedby', 'cw-icon-model-hint');
    const modelLabel = node('span', 'row__label', t('projects.icons-model'));
    modelLabel.id = 'cw-icon-model';
    const modelHint = node('p', 'row__hint', t('projects.icons-model-hint'));
    modelHint.id = 'cw-icon-model-hint';

    const summary = box('p', 'hint', count, warn);
    summary.setAttribute('role', 'status');
    update();
    return {
      content: box('div', 'cvstep cvicons',
        box('label', 'cvtools cvall', all, node('span', '', t('projects.icons-all'))),
        list(t('projects.tree'), rows), summary,
        box('div', 'group__rows',
          box('div', 'row', box('div', 'row__text', instructionsLabel, instructions, instructionsHint)),
          box('div', 'row', box('div', 'row__text', modelLabel, modelHint), box('div', 'row__ctl', models)))),
      actions: [cancel(), next],
    };
  }

  function loadingStep(token) {
    const picked = entries.map(([item]) => item).filter((item) => S.picked.has(item.id));
    const skeleton = box('div', 'box cvskel', ...Array.from({ length: 6 }, () => node('span', 'skel')));
    skeleton.setAttribute('aria-hidden', 'true');
    const content = box('div', 'cvstep', state('cvstate', node('span', 'spinner'),
      tp('projects.icons-reading', picked.length), t('projects.icons-reading-text')), skeleton);
    content.setAttribute('aria-busy', 'true');
    S.proposing = token;
    const settled = () => { if (S.proposing === token) S.proposing = 0; };
    const choose = async () => {
      const answered = new Map();
      const batchSize = 100; // organizer.rs ICON_ITEMS: icons_propose rejects more per call.
      for (let at = 0; at < picked.length; at += batchSize) {
        const reply = await window.__TAURI__.core.invoke('icons_propose', {
          items: picked.slice(at, at + batchSize).map((item) => ({ kind: item.kind, name: item.name, about: iconAbout(item) })),
          model: S.model, instructions: S.instructions.trim(),
        });
        if (!dialog.open || S.token !== token) return settled();
        if (reply?.error || !Array.isArray(reply?.items)) throw reply?.error ?? t('error.invalid-request');
        for (const row of reply.items) answered.set(ownerKey(row.kind, row.name), row);
      }
      settled();
      S.missing = picked.filter((item) => !answered.has(ownerKey(item.kind, item.name)));
      S.rows = picked.flatMap((item) => {
        const row = answered.get(ownerKey(item.kind, item.name));
        const now = shown(item);
        return !row || (now.value === row.icon && now.color === row.color) ? [] : [{ item, icon: row.icon, color: row.color, checked: true }];
      });
      go('review');
    };
    choose().catch((error) => {
      settled();
      if (!dialog.open || S.token !== token) return;
      const failed = state('state--bad cvstate', icon('alert'), t('projects.icons-failed'), String(error),
        projectButton(t('common.retry'), () => go('loading')));
      failed.setAttribute('role', 'alert');
      body.firstElementChild.replaceWith(box('div', 'cvstep', failed));
      foot.replaceChildren(back());
    });
    return { content, actions: [cancel()] };
  }

  function reviewStep() {
    const apply = projectButton(t('projects.icons-apply'), null, 'btn btn--accent', 'check');
    apply.type = 'submit';
    const update = () => { apply.disabled = !S.rows.some((row) => row.checked); };
    const rows = S.rows.map((row) => {
      const before = shown(row.item);
      const arrow = icon('arrow-right');
      arrow.classList.add('icon--sm');
      const check = checkbox(row.checked, () => {
        row.checked = check.checked;
        update();
      });
      return box('label', 'row cvitem cvpick', check, node('span', 'cvitem__t', row.item.name),
        named(projectMark(row.item), before.value, before.color), arrow,
        named(sidebarMark({ kind: row.item.kind, name: row.item.name, fallback: row.icon },
          { type: 'icon', value: row.icon, color: row.color }), row.icon, row.color));
    });
    update();
    const content = box('div', 'cvstep', rows.length ? list(t('projects.icons-review-title'), rows) : node('p', 'hint', t('projects.icons-same')));
    if (S.missing.length) content.append(node('p', 'hint', t('projects.icons-missing', { names: S.missing.map((item) => item.name).join(', ') })));
    return { content, actions: [back(), apply] };
  }

  // Leaving the AI step stops its run, so Cancel frees the model at once.
  const stopPropose = () => {
    if (!S.proposing) return;
    S.proposing = 0;
    window.__TAURI__.core.invoke('organizer_stop').catch(() => {});
  };

  function go(step) {
    S.step = step;
    stopPropose();
    const token = ++S.token;
    const { content, actions } = step === 'choose' ? chooseStep() : step === 'loading' ? loadingStep(token) : reviewStep();
    title.textContent = t(step === 'review' ? 'projects.icons-review-title' : 'projects.icons-title');
    const error = node('p', 'dlg__err');
    error.setAttribute('role', 'alert');
    body.replaceChildren(content, error);
    foot.replaceChildren(...actions);
    foot.classList.remove('cvfoot');
    void foot.offsetWidth;
    foot.classList.add('cvfoot');
    requestAnimationFrame(() => (body.querySelector('input') ?? foot.querySelector('button'))?.focus());
  }

  form.onsubmit = async (event) => {
    event.preventDefault();
    const chosen = S.rows.filter((row) => row.checked)
      .map((row) => ({ kind: row.item.kind, name: row.item.name, icon: row.icon, color: row.color }));
    if (S.step !== 'review' || !chosen.length || projectBusy) return;
    projectFormError(form, '');
    if (await submitProjectForm(form, () => applyAiIcons(chosen))) dialog.close();
  };
  dialog.oncancel = (event) => { if (projectBusy) event.preventDefault(); };
  dialog.onclose = () => {
    stopPropose();
    S.token++;
    dialog.classList.remove('dlg--md');
    if (opener?.isConnected && !opener.closest('[hidden]')) opener.focus({ preventScroll: true });
    else focusProject(projectSelected, opener?.dataset.part);
  };
  dialog.replaceChildren(form);
  dialog.classList.add('dlg--md');
  go('choose');
  dialog.showModal();
}

function removeProjectDialog(item, opener, merge = false) {
  const workspace = item.kind === 'workspace';
  const targetField = merge ? projectSelect('destination', t('projects.target-group'), projectDestinations([item])
    .filter(([target]) => target.kind === 'group').map(([target, depth]) => [target.id, target.name, depth])) : null;
  openProjectDialog({
    title: t(merge ? 'projects.merge-title' : 'projects.remove-title', { name: item.name }),
    note: t('projects.kept-content'), verb: t(merge ? 'projects.merge' : workspace ? 'projects.remove-workspace' : 'projects.remove-group'),
    opener, danger: !merge, body: [targetField?.wrapper ?? node('p', 'project-hint', t('projects.remove-note'))],
    submit(form) {
      const target = merge ? projectModel.items.get(targetField.input.value) : item.parent;
      const children = item.children.filter((child) => child.kind !== 'workspace');
      const sessions = projectSessions ?? currentIndex?.sessions ?? [];
      const direct = workspace
        ? sessions.filter((session) => session.space?.toLowerCase() === item.name.toLowerCase() && !session.userGroup)
        : sessions.filter((session) => (session.userGroup ?? (!session.space && !session.noGroup ? session.topic : null))
          ?.toLowerCase() === item.name.toLowerCase());
      if ((merge && !target) || !canPlace(children, target, projectModel.items)) {
        return projectInvalid(form, 'projects.error.move-children', targetField?.input);
      }
      if (workspace && item.name.length > 40) {
        return projectInvalid(form, 'error.invalid-request', targetField?.input);
      }
      return async () => {
        revealProject(target);
        const select = projectSelected === item.id ? target?.id ?? null : projectSelected;
        await changeProject(t(merge ? 'projects.merged' : 'projects.removed', { name: item.name, target: target?.name }), () => {
          const writes = [];
          for (const child of children) {
            if (child.kind !== 'group') continue;
            placeProjectGroup(child, target, writes);
            const folder = preservedProjectFolder(child, target);
            if (folder !== child.folder) writes.push(projectMetaWrite(child, child.name, child.description, folder));
          }
          if (workspace) writes.push({ write: 'workspaces_delete', name: item.name });
          else writes.push({ write: 'groups_delete', group: item.name, ids: direct.map((session) => session.id), merge_target: merge ? target.name : null });
          const placements = [];
          collectProjectPlacements(placements, direct, target, true);
          addProjectPlacements(writes, placements);
          return writes;
        }, { select });
      };
    },
  });
}

// A new chat's stand-in row goes once the index lists the chat in its workspace.
function dropIndexedStarts(sessions) {
  for (const session of sessions ?? []) {
    const start = projectStarts.get(session.id);
    if (start && (!start.space || session.space === start.space)) projectStarts.delete(session.id);
  }
}

// Opens a tab at once: Claude names the chat.
async function newProjectChat(item) {
  const defaultFolder = await deck.defaultFolder();
  const home = sessionsHome(defaultFolder);
  const expected = item.path.replace(/^~(?=\/|$)/, home);
  const key = projectPathKey(expected);
  let cwd = (currentIndex?.sessions ?? []).find((session) => session.cwd && projectPathKey(session.cwd) === key)?.cwd;
  if (!cwd) {
    let owner = item;
    while (owner && !owner.folder) owner = owner.parent;
    // The backend only opens folders it knows: a chosen folder without chats is confirmed once.
    cwd = owner && projectPathKey(defaultFolder) !== key ? await deck.pickFolder() : defaultFolder;
    if (!cwd) return;
    if (owner && projectPathKey(cwd) !== key) throw t('projects.error.chat-folder', { path: expected });
  }
  const id = crypto.randomUUID();
  const group = item.kind === 'group' ? item.name : null;
  const space = item.kind === 'workspace' ? item.name : null;
  const siblings = projectSiblings('chat', item);
  const position = siblings.reduce((max, chat) => Math.max(max, chat.position ?? 0), 0) + 1;
  revealProjectList({ id: 'chat:' + id, kind: 'chat' }, item, siblings.length);
  projectStarts.set(id, { id, chatId: id, deck: true, projectPending: true, title: t('bar.new.label'), userGroup: group, space,
    cwd, lastAt: new Date().toISOString() });
  try {
    const result = await startChat(cwd, group, space, undefined, id);
    if (!result?.ok) throw result?.error || t('projects.error.chat-start');
    if (settingsDialog.open) settingsDialog.close();
    await deck.setProjectMeta('chat', id, '', null, position);
  } catch (error) {
    projectStarts.delete(id);
    throw error;
  } finally {
    await refreshAfterProjectChange();
  }
}

// Folder moves: choose a destination, plan group folders, then review the move.
const moveDialog = $('folder-move');
let move = null;

window.__TAURI__.event.listen('projects:move-progress', ({ payload: [progress] }) => {
  const key = 'folder-move-progress';
  if (!progress) return notifications.closeKey(key);
  notifications.show({ key, kind: 'progress', title: t('notify.projects.move'), body: moveFilesText(progress), progress });
  if (move?.phase !== 'progress') return;
  move.moving = progress;
  paintMoving();
});

window.__TAURI__.event.listen('projects:move-step', ({ payload: [step] }) => {
  if (move?.phase !== 'progress' || move.steps.indexOf(step) <= move.at) return;
  if (step === 'run' && move.steps.includes('apps')) moveStep('apps');
  moveStep(step);
});

function moveChats(from = move.from) {
  return [...chats.values()].filter((chat) => (chat.state === 'starting' || chat.state === 'running')
    && chat.cwd && under(cleanPath(chat.cwd), expandHome(from, move.home)));
}

function moveInputError() {
  if (pathError(move.to) || move.to.replace(/^[a-z]:/i, '').includes(':')) return t('projects.error.path');
  const from = expandHome(move.from, move.home);
  const to = expandHome(move.to, move.home);
  // Nothing moves out of a protected folder, so a folder inside it is only refused for what it is.
  if (under(to, from) && (!move.protected || under(from, to))) return t(under(from, to) ? 'projects.error.same-folder' : 'projects.error.inside');
  return '';
}

// "Change folder" opens on the current folder: its same-folder error waits until the destination is edited.
function moveShownError() {
  return !move.edited && move.to === move.from && move.error === moveInputError() ? '' : move.error;
}

const moveConflictModes = ['merge', 'replace', 'separate'];
// Check numbers keep increasing across dialogs: the backend and the progress events tell checks apart by them.
let moveChecks = 0;

function moveOptions(state) {
  return {
    conflict: state.conflict ?? null,
    groupFolders: state.item ? moveGroupOptions(state.item, state.groups, state.moveGroupFiles) : null,
  };
}

// What a review depends on: while it holds, steps 3 to 5 keep their answer.
function moveReviewKey(state) {
  return JSON.stringify([state.to, state.conflict, moveOptions(state).groupFolders]);
}

// Forgets the review and whatever check is on its way: it no longer matches the choices.
function dropMoveReview(state) {
  clearTimeout(state.barTimer);
  Object.assign(state, { check: ++moveChecks, checking: false, model: null, reviewKey: null, reviewError: '' });
}

async function checkFolderMove({ fresh = false } = {}) {
  const state = move;
  const error = moveInputError();
  if (fresh) Object.assign(state, { fresh: true, warmed: null });
  if (error) {
    state.request++;
    dropMoveReview(state);
    Object.assign(state, { error, valid: false, loading: false });
    return paintMoveCheck();
  }
  return state.step >= 3 ? reviewFolderMove(state) : checkMoveDestination(state);
}

// Step 1 only looks at the destination; the slow scan starts behind it.
async function checkMoveDestination(state) {
  const request = ++state.request;
  Object.assign(state, { error: '', loading: true });
  paintMoveCheck();
  const current = () => move === state && state.request === request;
  try {
    const { destination, conflict, error, protected: kept = null } = await deck.checkMoveDestination(state.from, state.to, state.conflict);
    if (!current()) return;
    Object.assign(state, { destination, conflict, error: error ?? '', valid: !error && !kept, loading: false, protected: kept });
    if (state.valid) warmFolderMove(state);
  } catch (failure) {
    if (!current()) return;
    Object.assign(state, { valid: false, loading: false, error: t('move.error.check', { error: String(failure) }) });
  }
  paintMoveCheck();
}

// Only fills the backend's cache, so its answer and its errors are dropped. It would cancel a running review.
function warmFolderMove(state) {
  if (state.checking || state.warmed === state.to) return;
  state.warmed = state.to;
  deck.checkFolderMove(state.from, state.to,
    { conflict: state.conflict, groupFolders: null, reviewing: false, check: ++moveChecks, fresh: state.fresh }).catch(() => {});
}

async function reviewFolderMove(state) {
  dropMoveReview(state);
  const { check, fresh } = state;
  const options = moveOptions(state);
  Object.assign(state, { checking: true, slow: false, reviewKey: moveReviewKey(state), progress: { percent: 0, stage: 'files', counts: {} } });
  const current = () => move === state && state.check === check;
  // A quick check never flashes a bar.
  state.barTimer = setTimeout(() => {
    if (!current() || !state.checking) return;
    state.slow = true;
    if (state.step >= 3) drawMove();
  }, 300);
  paintMoveCheck();
  try {
    const result = await deck.checkFolderMove(state.from, state.to, { ...options, reviewing: true, check, fresh });
    if (!current() || result.cancelled) return;
    clearTimeout(state.barTimer);
    const { destination, conflict, model } = result;
    const message = result.destinationChanged ? t('move.destination.changed')
      : result.checkError !== null ? t('move.error.check', { error: result.checkError }) : result.error ?? '';
    Object.assign(state, { destination, conflict, model, checking: false, fresh: false, reviewError: message });
    if (model) Object.assign(state, { approved: new Set(result.approved), reviewKey: moveReviewKey(state) });
    if (result.backToDestination) {
      dropMoveReview(state);
      Object.assign(state, { step: 1, seen: 1, valid: false, error: message });
      return drawMove(true);
    }
  } catch (failure) {
    if (!current()) return;
    clearTimeout(state.barTimer);
    Object.assign(state, { checking: false, reviewError: t('move.error.check', { error: String(failure) }) });
  }
  paintMoveCheck();
}

window.__TAURI__.event.listen('projects:check-progress', ({ payload: [progress] }) => {
  if (!move?.checking || progress.check !== move.check) return;
  const { stage, done, total } = progress;
  move.progress = { percent: Math.max(move.progress.percent, Math.round(progress.percent)), stage,
    counts: { ...move.progress.counts, [stage]: { done, total } } };
  paintMoveProgress();
});

function moveTarget() {
  return cleanPath(move.model?.to || move.destination?.[move.conflict]?.to || move.to);
}

function moveHasBackup() {
  return Boolean(move.destination?.[move.conflict]?.backup);
}

// What keeps the folder busy. The Deck closes its own chats before it moves, so their lock is only a note.
function moveFolderUse() {
  const blockers = move.model?.blockers ?? [];
  const apps = [...new Set(blockers.filter((blocker) => blocker.pid).map((blocker) => blocker.app))];
  const manual = blockers.filter((blocker) => !blocker.pid);
  const chats = moveChats().length;
  const locked = manual.some((blocker) => blocker.lock);
  const problems = manual.filter((blocker) => !blocker.lock);
  const unapproved = apps.filter((app) => !move.approved.has(app));
  return { apps, unapproved, problems, lockNote: locked && chats > 0, lockError: locked && !chats,
    blocked: unapproved.length > 0 || (!chats && manual.length > 0) };
}

// Why Move is off, for the footer of the last step.
function moveBlockedText() {
  if (move.checking) return move.slow ? t('move.checking.percent', { percent: move.progress.percent }) : '';
  if (!move.model) return '';
  const use = moveFolderUse();
  if (!use.blocked) return '';
  if (use.lockError) return t('move.blocked.lock');
  if (use.unapproved.length) return t('move.blocked.apps', { apps: use.unapproved.join(', ') });
  return t('move.blocked.unknown');
}

function paintMoveCheck() {
  if (move.phase !== 'review') return;
  const input = moveDialog.querySelector('#folder-move-to');
  if (!input || move.step !== 1) return drawMove();
  const focused = moveDialog.querySelector('.conflicts')?.contains(document.activeElement) && document.activeElement.value;
  input.setAttribute('aria-invalid', String(Boolean(moveShownError())));
  const status = moveDialog.querySelector('.valid');
  status.dataset.state = moveShownError() ? 'invalid' : move.destination || move.protected ? 'files' : 'empty';
  status.replaceChildren(...moveValidity());
  moveDialog.querySelector('.conflicts').replaceWith(moveConflicts());
  moveDialog.querySelector('.stepind').replaceWith(moveStepper());
  moveDialog.querySelector('[data-act="next"]').replaceWith(moveAdvance());
  if (focused && move.destination) moveDialog.querySelector('[value="' + focused + '"]')?.focus({ preventScroll: true });
}

// Step 1's main action. A protected folder is not moved: only the saved folder changes.
function moveAdvance() {
  if (move.step === 1 && move.protected) {
    return moveButton('next', t('move.protected.use'), useMoveFolder, 'btn btn--accent', move.loading || Boolean(move.error || moveInputError()));
  }
  return moveButton('next', t('move.next'), () => goMoveStep(move.step + 1), 'btn btn--accent', !move.valid);
}

function useMoveFolder() {
  if (projectBusy) return;
  const { id, item: opened, name, to, main } = move;
  moveDialog.close();
  if (main) return runProjectAction(() => saveMainFolder(to));
  return runProjectAction(() => changeProject(t('projects.folder-updated', { name }), () => {
    const item = projectModel.items.get(id) ?? opened;
    return [projectMetaWrite(item, item.name, item.description, to)];
  }));
}

function moveValidity() {
  if (move.protected && !moveShownError()) {
    const out = [icon('info'), node('span', '', t(move.main ? 'move.protected.main' : 'move.protected.' + move.protected, { name: move.name }))];
    if (move.loading) out.push(node('span', 'spin'), node('span', '', t('move.checking')));
    return out;
  }
  if (move.error) {
    if (!moveShownError()) return [];
    const out = [icon('alert'), node('span', '', move.error)];
    if (!moveInputError() && !move.protected) out.push(projectButton(t('common.retry'), () => checkFolderMove({ fresh: true }), 'btn btn--xs'));
    return out;
  }
  const checking = move.loading ? [node('span', 'spin'), node('span', '', t('move.checking'))] : [];
  if (move.loading && !move.destination) return checking;
  if (move.destination) {
    const { files, folders } = move.destination;
    // A folder with files is checked again for the chosen mode; Next waits for it.
    if (files || folders) return [icon('info'), node('span', '', t('move.destination.exists', { files, folders })), ...checking];
  }
  return [icon('check'), node('span', '', t('move.free'))];
}

function moveEntity() {
  const entity = node('div', 'entity');
  const mark = node('span', 'entity__icon');
  mark.append(icon(move.item.kind === 'workspace' ? 'terminal' : 'folder'));
  const info = node('div', 'entity__info');
  const name = node('p');
  name.append(node('b', '', move.name));
  if (!move.main) name.append(' ', node('span', 'meta', t('organize.' + move.item.kind + '.label')));
  info.append(name, node('code', 'meta', move.from));
  entity.append(mark, info);
  return entity;
}

function moveSection(title, ...content) {
  const section = node('section', 'sec');
  section.append(node('h2', 'label', title), ...content);
  return section;
}

function moveCheckbox(key, checked, label, change, disabled = false) {
  const wrapper = node('label', 'option');
  const input = Object.assign(node('input'), { type: 'checkbox', checked, disabled });
  input.dataset.k = key;
  input.onchange = () => {
    change(input.checked);
    drawMove();
  };
  wrapper.append(input, label);
  return wrapper;
}

// A segmented control: options are [value, text].
function moveSegment(name, label, options, value, change, className = 'seg') {
  const segment = node('div', className);
  segment.setAttribute('role', 'radiogroup');
  segment.setAttribute('aria-label', label);
  for (const [key, text] of options) {
    const option = node('label');
    const radio = Object.assign(node('input'), { type: 'radio', name, value: key, checked: key === value });
    radio.onchange = () => change(key);
    option.append(radio, text);
    segment.append(option);
  }
  return segment;
}

function moveRows(className, rows) {
  const list = node('ul', className);
  list.append(...rows);
  return list;
}

// One line of a list: an icon, a name with a detail under it, and whatever ends the row.
function moveRow(glyph, name, detail, end, tone) {
  const row = node('li');
  if (glyph) {
    const mark = icon(glyph);
    if (tone) mark.dataset.tone = tone;
    row.append(mark);
  }
  const text = node('span', 'rows__text');
  text.append(node('b', '', name));
  if (detail) text.append(detail);
  row.append(text);
  if (end) row.append(typeof end === 'string' ? node('span', 'rows__end', end) : end);
  return row;
}

function moveMessage(tone, glyph, content, ...actions) {
  const message = node('div', 'msg');
  message.dataset.tone = tone;
  if (tone === 'bad') message.role = 'alert';
  const text = node('span');
  text.append(...[content].flat());
  message.append(icon(glyph), text, ...actions);
  return message;
}

function moveAgain() {
  return moveButton('again', t('move.check-again'), () => checkFolderMove({ fresh: true }), 'btn btn--xs');
}

// The folder is busy and no Deck chat explains it: errors with a way to look again.
function moveUseErrors(use) {
  const errors = use.lockError ? [moveMessage('bad', 'alert', t('move.locked'), moveAgain())] : [];
  for (const blocker of use.problems) errors.push(moveMessage('bad', 'alert', blocker.app, moveAgain()));
  return errors;
}

function goMoveStep(step) {
  const before = move.step;
  if (step === before) return;
  Object.assign(move, { step, seen: Math.max(move.seen, step), notice: '' });
  // Steps 3 to 5 share one check: it runs again only for other options, or to retry from an earlier step.
  const stale = step >= 3 && (move.reviewKey !== moveReviewKey(move) || (before < 3 && !move.model && !move.checking));
  if (stale) checkFolderMove();
  drawMove(true);
  if (step === 1) checkFolderMove();
}

function moveStepper() {
  const steps = node('ol', 'stepind');
  steps.setAttribute('aria-label', t('move.steps'));
  const warned = move.seen >= 3 && !move.checking && Boolean(move.model) && moveFolderUse().blocked;
  const keys = ['move.destination', 'move.groups', 'move.tab.chats', 'move.tab.changes', 'move.step.review'];
  for (const [index, key] of keys.entries()) {
    const at = index + 1;
    const done = at !== move.step && at <= Math.max(move.seen, move.step - 1);
    const warn = at === 3 && warned;
    const button = moveButton('step-' + at, '', () => goMoveStep(at), '',
      at > move.seen || (at > 1 && !move.valid) || Boolean(move.filing));
    // Narrow cards hide the text of the other steps.
    button.setAttribute('aria-label', t(key));
    if (at === move.step) button.setAttribute('aria-current', 'step');
    button.toggleAttribute('data-done', done);
    button.toggleAttribute('data-warn', warn);
    const number = node('i', '', warn || done ? undefined : String(at));
    number.setAttribute('aria-hidden', 'true');
    if (warn || done) number.append(icon(warn ? 'alert' : 'check'));
    button.append(number, node('span', '', t(key)));
    const item = node('li');
    item.append(button);
    steps.append(item);
  }
  return steps;
}

function moveTree(tree) {
  const panel = node('div', 'tree-panel');
  const list = node('ul', 'tree');
  function add(list, group) {
    const item = node('li');
    const line = node('div', 'tree__row');
    const folder = node('code', 'meta', group.path);
    folder.toggleAttribute('data-new', group.own);
    line.append(icon('folder'), node('b', '', group.name), folder);
    if (group.folder && cleanPath(group.original) === cleanPath(group.path)) {
      line.append(node('span', 'meta', t('move.groups.keeps')));
    } else if (group.canPick) {
      const control = moveCheckbox('group:' + group.name, group.own, '', (on) => {
        if (on) move.groups.add(group.name);
        else move.groups.delete(group.name);
      });
      control.firstChild.setAttribute('aria-label', t('move.groups.own-label', { name: group.name }));
      line.append(control);
    }
    item.append(line);
    if (group.groups.length) {
      const children = node('ul');
      for (const child of group.groups) add(children, child);
      item.append(children);
    }
    list.append(item);
  }
  for (const group of tree.groups) add(list, group);
  if (list.children.length) panel.append(list);
  else panel.append(node('p', 'hint', t('move.groups.none')));
  return panel;
}

function moveGroups() {
  if (move.main) return [moveMessage('info', 'info', t('move.groups.main'))];
  const { root, eligible } = moveGroupTree(move.item, expandHome(move.from, move.home), moveTarget(), move.home, move.groups);
  const head = node('div', 'sec__head');
  head.append(node('h2', 'label', t('move.groups.question')));
  if (eligible.length) {
    const all = moveCheckbox('all-groups', move.groups.size === eligible.length, t('move.groups.all'), (on) => {
      move.groups = new Set(on ? eligible : []);
    });
    all.firstChild.indeterminate = move.groups.size > 0 && move.groups.size < eligible.length;
    head.append(all);
  }
  const section = node('section', 'groups sec');
  section.append(head, moveTree(root), node('p', 'lead', t('move.groups.lead', { name: move.name })));
  if (!move.groups.size) return [section];
  const files = node('div', 'files');
  const label = t('move.groups.files-title');
  files.append(node('span', '', label), moveSegment('folder-move-group-files', label,
    [['stay', t('move.groups.start-empty')], ['move', t('move.groups.move-files')]], move.moveGroupFiles ? 'move' : 'stay',
    (value) => (move.moveGroupFiles = value === 'move')));
  return [section, files];
}

// The chats that use the folder: the Deck's own (open) and the ones running elsewhere (outside).
function moveChatList() {
  const open = moveChats();
  const moving = new Set(open.map((chat) => chat.id));
  const workspace = projectWorkspace(move.item) ?? move.item;
  for (const chat of chats.values()) {
    const item = projectModel.items.get(chat.id);
    if (!moving.has(chat.id) && item && projectWorkspace(item) === workspace
      && (chat.state === 'starting' || chat.state === 'running')) open.push(chat);
  }
  const known = new Set(open.map((chat) => chat.id));
  const sessions = projectSessions ?? currentIndex?.sessions ?? [];
  const outside = move.model.chats.filter((chat) => !known.has(chat.session) && !move.own.has(chat.session)).map((chat) => ({
    id: chat.session,
    name: sessions.find((session) => session.id === chat.session)?.title || chat.session,
    account: chat.account && deckAccount(accountState.accounts, chat.account),
  }));
  return { open, moving, outside };
}

function moveChatRows({ open, moving, outside }) {
  const groupNames = (id) => {
    const names = [];
    for (let owner = projectModel.items.get(id)?.parent; owner?.kind === 'group'; owner = owner.parent) names.unshift(owner.name);
    return names.join(' / ') || t('move.groups.loose-chat');
  };
  const rows = open.map((chat) => {
    const stays = !moving.has(chat.id);
    const busy = chat.busy && !stays;
    const detail = node('span', 'meta', stays
      ? `${groupNames(chat.id)} · ${t('move.groups.stays', { path: chat.cwd })}` : groupNames(chat.id));
    const end = busy ? moveSegment('folder-move-wait-' + chat.id, t('move.chat.while', { name: chat.name }),
      [['no', t('move.chat.stop')], ['yes', t('move.chat.wait')]], move.wait.has(chat.id) ? 'yes' : 'no', (value) => {
        if (value === 'yes') move.wait.add(chat.id);
        else move.wait.delete(chat.id);
        drawMove();
      }) : stays ? null : t('move.chat.reopens');
    return moveRow(busy ? 'working' : 'replied', chat.name, detail, end, busy ? '' : 'ok');
  });
  for (const chat of outside) {
    const where = chat.account ? t('move.chat.outside-account', { account: chat.account.name }) : t('move.chat.outside');
    rows.push(moveRow('waiting', chat.name, node('span', 'meta', where), t('move.chat.close-yourself'), 'warn'));
  }
  return moveRows('rows', rows);
}

// Step 3: what has to be closed.
function moveChatStep() {
  const use = moveFolderUse();
  const list = moveChatList();
  const out = moveUseErrors(use);
  if (list.open.length || list.outside.length) {
    out.push(moveSection(t('move.chats.title'), node('p', 'lead', t('move.chats.lead')), moveChatRows(list)));
  }
  if (use.apps.length) {
    const blockers = move.model.blockers;
    const rows = use.apps.map((name) => {
      const restartable = blockers.every((blocker) => blocker.app !== name || blocker.restartable);
      const hint = !restartable ? 'move.apps.no-reopen' : move.reopen ? 'move.apps.hint' : 'move.apps.save';
      return moveRow('terminal', name, node('span', 'meta', t(hint)), moveCheckbox('app:' + name, move.approved.has(name),
        t('move.apps.close'), (on) => (on ? move.approved.add(name) : move.approved.delete(name))));
    });
    out.push(moveSection(t('move.apps.title'), moveRows('rows', rows),
      moveCheckbox('reopen', move.reopen, t('move.apps.reopen'), (on) => (move.reopen = on), !move.approved.size)));
  }
  if (!out.length) out.push(moveMessage('ok', 'check', t('move.chats.unused')));
  return out;
}

// Files in the folder that moves; empty when the engine did not count them.
const moveFileCount = (key) => Number.isInteger(move.model.sourceFiles)
  ? tp(key, move.model.sourceFiles, { count: move.model.sourceFiles.toLocaleString(currentLanguage()) }) : '';

// Step 4: the folders that move and the apps that get updated.
function moveChanges() {
  const { root } = moveGroupTree(move.item, expandHome(move.from, move.home), moveTarget(), move.home, move.groups, move.model.groupFolders);
  const folders = [moveRow('folder', t(move.main ? 'move.changes.files-main' : 'move.changes.files', { name: move.name }), node('code', 'meta', moveTarget()), moveFileCount('move.files'))];
  const add = (group) => {
    if (group.own) {
      folders.push(moveRow('folder', group.name, node('code', 'meta', group.path),
        t(move.moveGroupFiles ? 'move.changes.with-files' : 'move.changes.new-folder')));
    }
    group.groups.forEach(add);
  };
  root.groups.forEach(add);
  const updates = move.model.rewrites.map((rewrite) => {
    const count = rewrite.needsClick ? t('move.readded')
      : rewrite.transcripts != null ? tp('move.transcripts', rewrite.transcripts, { count: rewrite.transcripts })
      : tp('move.files', rewrite.files.length, { count: rewrite.files.length });
    const end = node('span', 'rows__end', count);
    end.toggleAttribute('data-warn', Boolean(rewrite.needsClick));
    const row = moveRow('', rewrite.app, null, end);
    const tip = [rewrite.note, ...rewrite.files].filter(Boolean).join('\n');
    if (tip) row.dataset.tip = tip;
    return row;
  });
  return [
    moveSection(t('move.review.moves'), moveRows('rows', folders)),
    moveSection(t('move.rewritten'), updates.length ? moveRows('rows rows--two', updates) : node('p', 'lead', t('move.rewritten.none'))),
  ];
}

// Export first and Import chats…, with the status line that says how it went.
function moveFileButton(act, label, handler, className) {
  const button = moveButton(act, label, handler, className, move.filing);
  if (move.filing === act) button.setAttribute('aria-busy', 'true');
  return button;
}

function moveStatus(className) {
  const line = node('p', className, move.status.text);
  line.role = 'status';
  line.toggleAttribute('data-bad', move.status.bad);
  return line;
}

async function moveFileAction(act, work) {
  if (move.filing) return;
  const state = move;
  Object.assign(state, { filing: act, status: { text: '', bad: false } });
  drawMove();
  let status;
  try {
    status = { text: await work(state), bad: false };
  } catch (error) {
    status = { text: t(`move.${act}.error`, { error: String(error) }), bad: true };
  }
  if (move !== state) return;
  Object.assign(state, { filing: null, status });
  drawMove();
  moveDialog.querySelector(`[data-act="${act}"]:not(:disabled)`)?.focus({ preventScroll: true });
}

function exportMoveChats() {
  return moveFileAction('export', async (state) => {
    const now = new Date();
    const date = [now.getFullYear(), now.getMonth() + 1, now.getDate()].map((part) => String(part).padStart(2, '0')).join('-');
    const { path, chats: count } = await deck.exportChats(state.from, date);
    return count ? tp('move.export.done', count, { count, path }) : t('move.export.none');
  });
}

function importMoveChats() {
  return moveFileAction('import', async () => {
    const result = await deck.importChats();
    if (!result) return '';
    const done = t('move.import.done', { filename: result.file });
    return result.skipped ? `${done} ${tp('move.import.skipped', result.skipped, { count: result.skipped })}` : done;
  });
}

// The "Chats and apps" line of the summary.
function moveChatSummary(use) {
  if (use.lockError) return t('move.review.in-use');
  const open = moveChats();
  const waits = open.filter((chat) => chat.busy && move.wait.has(chat.id)).length;
  const parts = [];
  if (waits) {
    const reopens = open.length - waits;
    parts.push([reopens ? tp('move.review.reopening', reopens, { count: reopens }) : '',
      tp('move.review.waiting', waits, { count: waits })].filter(Boolean).join(', '));
  } else if (open.length) parts.push(tp('move.review.reopens', open.length, { count: open.length }));
  const closing = use.apps.filter((app) => move.approved.has(app));
  if (closing.length) parts.push(t('move.review.closes', { apps: closing.join(', ') }));
  if (use.unapproved.length) parts.push(t('move.review.still-open', { apps: use.unapproved.join(', ') }));
  const text = parts.join('; ');
  return text ? text[0].toLocaleUpperCase() + text.slice(1) : t('move.review.nothing');
}

// Step 5: the summary, what to know and the backup.
function moveReview() {
  const { model } = move;
  const use = moveFolderUse();
  const updates = model.rewrites.length;
  const rows = [
    [t('move.destination'), move.destination?.[move.conflict] ? t('move.review.' + move.conflict, { path: moveTarget() }) : moveTarget(), 1],
    [t('move.groups'), move.main ? t('move.groups.main') : move.groups.size ? tp('move.groups.selected', move.groups.size, { count: move.groups.size })
      : t('move.review.all-groups', { name: move.name }), 2],
    [t('move.review.chats'), moveChatSummary(use), 3, use.blocked],
    [t('move.tab.changes'), [moveFileCount('move.review.files'), updates ? tp('move.review.updates', updates, { count: updates })
      : t('move.rewritten.none')].filter(Boolean).join(updates ? ', ' : '. '), 4],
  ].map(([key, text, step, bad]) => {
    const row = node('li');
    const value = node('span', 'rows__text', text);
    value.toggleAttribute('data-bad', Boolean(bad));
    const action = step === 4 ? 'view' : 'change';
    const button = moveButton('edit-' + step, t('move.review.' + action), () => goMoveStep(step), 'btn btn--xs btn--ghost', Boolean(move.filing));
    button.setAttribute('aria-label', t('move.review.' + action + '-label', { name: key }));
    row.append(node('span', 'rows__key', key), value, button);
    return row;
  });

  const messages = node('div', 'msgs');
  messages.append(...moveUseErrors(use));
  if (move.notice) messages.append(moveMessage('bad', 'alert', move.notice));
  if (use.lockNote) messages.append(moveMessage('info', 'info', t('move.lock-note')));
  for (const chat of moveChatList().outside) {
    messages.append(moveMessage('warn', 'alert', chat.account
      ? t('move.review.outside-account', { name: chat.name, account: chat.account.name })
      : t('move.review.outside', { name: chat.name })));
  }
  for (const rewrite of model.rewrites.filter((row) => row.needsClick)) {
    messages.append(moveMessage('warn', 'alert', [t('move.needs-click', { app: rewrite.app }), rewrite.note].filter(Boolean).join(' ')));
  }
  for (const note of model.notes) {
    messages.append(moveMessage('warn', 'alert', `${note.app}: ${[note.why, note.steps].filter(Boolean).join(' ')}`));
  }
  const backup = moveHasBackup();
  const safety = [t(backup ? 'move.review.backup' : 'move.review.backup-chats')];
  if (backup && model.backup) safety.push(node('code', '', joinFolder(cleanPath(model.backup), 'destination')));
  const exportButton = moveFileButton('export', t('move.export'), exportMoveChats, 'btn btn--xs');
  exportButton.dataset.tip = t('move.export.tip');
  messages.append(moveMessage('ok', 'check', safety, exportButton,
    moveFileButton('import', t('move.import.button'), importMoveChats, 'btn btn--xs btn--ghost')), moveStatus('status-line'));
  return [moveSection(t('move.review.summary'), moveRows('rows rows--sum', rows)), messages];
}

const moveStages = ['files', 'chats', 'apps', 'changes'];

// The check in progress. It is painted in place, so the spinners never restart.
function moveChecking() {
  const section = node('section', 'sec');
  section.dataset.progress = '';
  const head = node('div', 'sec__head');
  head.append(node('h2', 'label', t('move.checking.title')), node('span', 'meta num'));
  const meter = node('div', 'meter');
  meter.role = 'progressbar';
  meter.setAttribute('aria-label', t('move.checking.title'));
  meter.setAttribute('aria-valuemin', '0');
  meter.setAttribute('aria-valuemax', '100');
  meter.append(node('i'));
  const list = node('ul', 'steps');
  for (const stage of moveStages) {
    const item = node('li');
    item.append(node('i'), node('span', '', t('move.stage.' + stage)), node('span', 'rows__end num'));
    list.append(item);
  }
  section.append(head, meter, list);
  fillMoveProgress(section);
  return section;
}

function fillMoveProgress(section) {
  const { percent, stage, counts } = move.progress;
  const [head, meter, list] = section.children;
  head.lastChild.textContent = t('move.checking.value', { percent });
  meter.setAttribute('aria-valuenow', String(percent));
  meter.firstChild.style.transform = `scaleX(${percent / 100})`;
  const at = moveStages.indexOf(stage);
  for (const [index, key] of moveStages.entries()) {
    const item = list.children[index];
    item.dataset.s = index < at ? 'done' : index === at ? 'active' : '';
    const count = index <= at ? counts[key] : null;
    item.lastChild.textContent = count ? t('move.stage.count', { done: index < at ? count.total : count.done, total: count.total }) : '';
  }
}

function paintMoveProgress() {
  const section = moveDialog.querySelector('[data-progress]');
  if (!section) return;
  fillMoveProgress(section);
  if (move.step === 5) moveDialog.querySelector('.dlg__aside').textContent = moveBlockedText();
}

// Steps 3 to 5 show the check until it answers.
function moveChecked() {
  if (move.checking) return move.slow ? [moveChecking()] : [];
  if (!move.model) return move.reviewError ? [moveMessage('bad', 'alert', move.reviewError, moveAgain())] : [];
  return move.step === 3 ? moveChatStep() : move.step === 4 ? moveChanges() : moveReview();
}

function moveConflicts() {
  const section = node('section', 'sec conflicts');
  section.hidden = !move.destination;
  if (!move.destination) return section;
  const title = node('h2', 'label', t('move.conflict.title'));
  const choices = moveSegment('folder-move-conflict', t('move.conflict.title'),
    moveConflictModes.map((mode) => [mode, t('move.conflict.' + mode)]), move.conflict, (mode) => {
      dropMoveReview(move);
      Object.assign(move, { conflict: mode, valid: false });
      checkFolderMove();
    }, 'choices seg');
  const detail = node('p', 'choice-detail', t('move.conflict.' + move.conflict + '-hint', { path: moveTarget() }));
  detail.id = 'folder-move-choice-detail';
  for (const radio of choices.querySelectorAll('input')) radio.setAttribute('aria-describedby', detail.id);
  section.append(title, choices, detail);
  return section;
}

function moveWhere() {
  const section = node('section', 'sec');
  const label = node('label', '', t('move.destination.new'));
  label.htmlFor = 'folder-move-to';
  const heading = node('h2', 'label');
  heading.append(label);
  const input = Object.assign(node('input', 'mono'), { id: label.htmlFor, type: 'text', value: move.to, spellcheck: false, autocomplete: 'off' });
  input.setAttribute('aria-describedby', 'folder-move-valid');
  input.setAttribute('aria-invalid', String(Boolean(moveShownError())));
  const update = () => {
    const state = move;
    clearTimeout(state.timer);
    state.request++;
    dropMoveReview(state);
    state.to = cleanPath(input.value); // moveInputError reads it
    Object.assign(state, { edited: true, valid: false, destination: null, conflict: null, error: moveInputError() });
    state.loading = !state.error;
    paintMoveCheck();
    if (!state.error) state.timer = setTimeout(() => move === state && checkFolderMove(), 500);
  };
  input.oninput = update;
  const browse = projectButton(t('projects.browse'), async () => {
    const state = move;
    const { request } = state;
    try {
      const picked = await deck.pickFolder();
      if (!picked || move !== state || state.step !== 1 || !input.isConnected) return;
      input.value = cleanPath(picked);
      update();
      input.focus({ preventScroll: true });
    } catch (error) {
      if (move !== state || state.request !== request || !input.isConnected) return;
      Object.assign(state, { valid: false, error: t('move.error.check', { error: String(error) }) });
      paintMoveCheck();
    }
  }, 'btn btn--ghost');
  const field = node('div', 'field field--lg to');
  field.append(icon('folder'), input, browse);
  if (move.defaultTo) {
    field.append(projectButton(t('move.default-folder'), () => {
      input.value = move.defaultTo;
      update();
      input.focus({ preventScroll: true });
    }, 'btn btn--ghost'));
  }
  const status = node('p', 'valid');
  status.id = 'folder-move-valid';
  status.role = 'status';
  status.dataset.state = moveShownError() ? 'invalid' : move.destination || move.protected ? 'files' : 'empty';
  status.append(...moveValidity());
  section.append(heading, field, status);
  return [moveEntity(), section, moveConflicts()];
}

function moveFilesText({ files }) {
  if (!files) return '';
  const [done, total] = [files.done, files.total].map((count) => count.toLocaleString(currentLanguage()));
  return t('move.stage-files.' + files.stage, { done, total });
}

// Moving the folder takes nearly all the time, so its step fills the bar from 5 to 95 percent.
function movePercent() {
  const run = move.steps.indexOf(move.undo ? 'undo-move' : 'run');
  if (move.at < run) return 5 * move.at / run;
  if (move.at === run) return 5 + 0.9 * (move.moving?.percent ?? 0);
  return 95 + 5 * (move.at - run) / (move.steps.length - run);
}

// Updates the bar and the file count in place, so the step's spinner keeps turning.
function paintMoving(view = moveDialog) {
  const meter = view.querySelector('[data-moving]');
  if (!meter) return;
  const percent = movePercent();
  meter.setAttribute('aria-valuenow', String(Math.round(percent)));
  meter.firstChild.style.transform = `scaleX(${percent / 100})`;
  const count = view.querySelector('.steps li[data-s="active"] .rows__end');
  if (count) count.textContent = move.moving ? moveFilesText(move.moving) : '';
}

function moveProgress() {
  const list = node('ol', 'steps');
  for (const [index, key] of move.steps.entries()) {
    const item = node('li');
    item.dataset.s = index < move.at ? 'done' : index === move.at ? 'active' : 'pending';
    item.append(node('i'), t('move.step.' + key), node('span', 'rows__end measured'));
    list.append(item);
  }
  const meter = node('div', 'meter');
  meter.role = 'progressbar';
  meter.setAttribute('aria-label', t('move.progress'));
  meter.setAttribute('aria-valuemin', '0');
  meter.setAttribute('aria-valuemax', '100');
  meter.dataset.moving = '';
  meter.append(node('i'));
  const view = node('div');
  view.append(list, meter);
  paintMoving(view);
  return [list, meter];
}

function moveFact(term, value) {
  const row = node('div');
  row.append(node('dt', '', term), node('dd', '', value));
  return row;
}

// The first three rows, and the rest behind a closed "Show all".
function moveCapped(rows, wrap) {
  if (rows.length <= 3) return [wrap(rows)];
  const details = node('details', 'disc');
  const summary = node('summary', '', t('move.show-all', { count: rows.length }));
  summary.prepend(icon('chev'));
  details.append(summary, wrap(rows.slice(3)));
  return [wrap(rows.slice(0, 3)), details];
}

function moveMessages(texts, row) {
  return moveCapped(groupMessages(texts).map(({ text, count }) => row(count > 1 ? `${text} (×${count})` : text)), (rows) => {
    const list = node('div', 'messages');
    list.append(...rows);
    return list;
  });
}

function moveList(title, rows) {
  return moveSection(title, ...moveCapped(rows, (part) => {
    const list = node('ul', 'restored');
    for (const [name, value, tip] of part) {
      const item = node('li');
      const text = node('span', '', name);
      if (tip) text.dataset.tip = tip;
      item.append(icon('check'), text, node('span', 'v', value));
      list.append(item);
    }
    return list;
  }));
}

function moveResult() {
  const failed = move.phase === 'failed';
  const result = node('div', 'result');
  const mark = node('span', 'result__mark');
  if (failed) mark.dataset.tone = 'bad';
  mark.append(icon(failed ? 'alert' : 'check'));
  result.append(mark);
  const body = [result];
  const facts = node('dl', 'facts');
  if (failed) {
    const { outcome } = move;
    result.append(node('h3', '', outcome.app ? t('move.failed.at', { app: outcome.app }) : t('move.failed.start')));
    if (outcome.error) result.append(node('p', '', outcome.error));
    const after = outcome.rolledBack ? 'restored' : 'nothing';
    result.append(node('p', '', t(outcome.unknown ? 'move.failed.unknown' : move.undo ? `move.failed.undo-${after}` : `move.failed.${after}`)));
    const acts = node('div', 'warnbox__acts');
    acts.append(moveFileButton('import', t('move.import'), importMoveChats, 'btn'));
    body.push(acts, moveStatus('flow__status'));
    if (outcome.restored.length) {
      body.push(moveList(t('move.restored.title'), outcome.restored.map((item) => [item.app, t('move.restored'), item.item])));
    }
    if (outcome.skipped?.length) body.push(moveSection(t('move.notes'), ...moveMessages(outcome.skipped, (text) => node('p', 'err', text))));
  } else if (move.phase === 'undone') {
    result.append(node('h3', '', t('move.undone.title')), node('p', '', t('move.undone.text')));
    facts.append(moveFact(t('move.now-at'), move.to));
    body.push(facts);
  } else {
    result.append(node('h3', '', t(move.main ? 'move.result.title-main' : 'move.result.title', { name: move.name })));
    const transcripts = move.model.rewrites.find((row) => row.transcripts)?.transcripts ?? 0;
    const updated = move.model.rewrites.filter((row) => !row.needsClick).length;
    const summary = [['move.result.transcripts', transcripts], ['move.result.apps', updated], ['move.result.reopened', move.reopened]]
      .filter(([, count]) => count).map(([key, count]) => tp(key, count, { count }));
    if (summary.length) result.append(node('p', '', summary.join(' ')));
    facts.append(moveFact(t('move.now-at'), move.to));
    if (move.outcome.backup) facts.append(moveFact(t('move.backups'), move.outcome.backup));
    body.push(facts);
    if (move.model.rewrites.length) {
      body.push(moveList(t('move.apps-list'), move.model.rewrites.map((row) => [row.app, t(row.needsClick ? 'move.readded' : 'move.updated'), row.note])));
    }
    const texts = [
      ...move.model.rewrites.filter((row) => row.needsClick).map((row) => t('move.needs-click', { app: row.app })),
      ...move.outcome.notes.map((row) => `${row.app}: ${[row.why, row.steps].filter(Boolean).join(' ')}`),
      ...move.outcome.skipped,
    ];
    if (texts.length) body.push(...moveMessages(texts, (text) => {
      const note = node('p', 'note-inline');
      note.append(icon('info'), node('span', '', text));
      return note;
    }));
  }
  if (move.warning) {
    const warning = node('p', 'err', move.warning);
    warning.role = 'alert';
    body.push(warning);
  }
  return body;
}

function moveButton(act, label, handler, className = 'btn btn--ghost', disabled = false) {
  const button = projectButton(label, handler, className);
  button.dataset.act = act;
  button.disabled = disabled;
  return button;
}

function moveFooter() {
  const close = () => moveDialog.close();
  if (move.phase === 'progress') {
    const working = node('button', 'btn btn--accent', t('move.working'));
    working.type = 'button';
    working.disabled = true;
    working.setAttribute('aria-busy', 'true');
    return move.waiting ? [moveButton('stop', t('common.cancel'), () => (move.cancelled = true)), working] : [working];
  }
  if (move.phase === 'result') return [moveButton('undo', t('common.undo'), () => startFolderUndo(move.undoable), 'btn'), moveButton('done', t('config.done'), close, 'btn btn--accent')];
  if (move.phase === 'undone') return [moveButton('done', t('config.done'), close, 'btn btn--accent')];
  if (move.phase === 'failed') return [moveButton('close', t('common.close'), close), moveButton('retry', t('common.retry'), move.undo ? () => startFolderUndo(move.undo.of) : retryFolderMove, 'btn btn--accent', Boolean(move.filing))];
  const actions = [];
  if (move.step > 1) actions.push(moveButton('back', t('account.back'), () => goMoveStep(move.step - 1), 'btn btn--ghost', Boolean(move.filing)));
  actions.push(moveButton('cancel', t('common.cancel'), close));
  if (move.step < 5) {
    actions.push(moveAdvance());
  } else {
    const use = moveFolderUse();
    const blocked = !move.model || move.filing || use.blocked;
    const waits = moveChats().some((chat) => chat.busy && move.wait.has(chat.id));
    const verb = move.rename ? 'rename' : 'move';
    const label = t(waits ? 'move.' + verb + '-wait' : use.apps.length
      ? 'move.' + verb + '-close' : move.rename ? 'common.rename' : 'projects.move');
    actions.push(moveButton('go', label, runFolderMove, 'btn btn--accent', Boolean(blocked)));
  }
  return actions;
}

function moveTitle() {
  if (move.phase === 'review' && move.main) return t('projects.change-main-folder');
  if (move.phase === 'review') return t(move.rename ? 'move.title.rename' : 'move.title.change', { name: move.name });
  if (move.phase === 'progress') return t(move.undo ? (move.rename ? 'move.title.undoing-rename' : 'move.title.undoing') : move.rename ? 'move.title.renaming' : 'move.title.moving');
  if (move.phase === 'failed') return t(move.rename ? 'move.title.rename-failed' : 'move.title.failed');
  if (move.phase === 'undone') return t(move.rename ? 'move.title.rename-undone' : 'move.title.undone');
  return t(move.rename ? 'move.title.renamed' : 'move.title.moved');
}

// The selector that finds the same control again after a redraw.
function moveFocusKey(element) {
  if (element.id) return '#' + CSS.escape(element.id);
  if (element.dataset.k) return `[data-k="${CSS.escape(element.dataset.k)}"]`;
  if (element.dataset.act) return `[data-act="${element.dataset.act}"]`;
  return element.name ? `[name="${CSS.escape(element.name)}"][value="${CSS.escape(element.value)}"]` : '';
}

function drawMove(enter = false) {
  if (!move) return;
  const active = document.activeElement;
  const focused = moveDialog.contains(active) ? moveFocusKey(active) : '';
  const setup = move.phase === 'review';
  const card = node('section', 'card');
  const head = node('header', 'head dlg__head');
  const title = node('h2', 'dlg__title', moveTitle());
  title.id = 'folder-move-title';
  title.tabIndex = -1;
  const x = projectIconButton('x', t('common.close'), () => moveDialog.close(), 'btn btn--icon btn--ghost');
  x.disabled = move.phase === 'progress';
  head.append(title, x);
  card.append(head);
  if (setup) card.append(moveStepper());

  const body = node('div', 'body dlg__body');
  const view = node('div', enter ? 'view enter' : 'view');
  if (setup) {
    view.append(...(move.step === 1 ? moveWhere() : move.step === 2 ? moveGroups() : moveChecked()));
  } else {
    view.append(...(move.phase === 'progress' ? moveProgress() : moveResult()));
  }
  body.append(view);
  const foot = node('footer', 'foot dlg__foot');
  if (setup) {
    const aside = node('span', 'dlg__aside meta', move.step === 5 ? moveBlockedText() : '');
    aside.role = 'status';
    foot.append(aside);
  }
  const actions = node('div', 'foot__actions');
  actions.append(...moveFooter());
  foot.append(actions);
  card.append(body, foot);
  const scroll = enter ? 0 : moveDialog.querySelector('.body')?.scrollTop ?? 0;
  // The notice stack stays mounted when a modal redraws.
  moveDialog.querySelector(':scope > .card')?.remove();
  moveDialog.prepend(card);
  body.scrollTop = scroll;
  if (enter) {
    const target = !setup ? foot.querySelector('.btn--accent:not(:disabled)')
      : move.step === 1 ? card.querySelector('#folder-move-to')
      : (move.step === 5 && foot.querySelector('[data-act="go"]:not(:disabled)')) || card.querySelector('.stepind [aria-current]');
    (target ?? title).focus({ preventScroll: true });
  } else if (focused) {
    card.querySelector(focused + ':not(:disabled)')?.focus({ preventScroll: true });
  }
}

const movePause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function moveStep(key) {
  move.at = move.steps.indexOf(key);
  drawMove();
}

// Stops every Deck chat running in the folder and remembers it, so it can reopen on either side of the move.
async function stopMoveChats(stopped) {
  for (const chat of moveChats()) {
    deck.kill(chat.id);
    for (let tries = 0; chats.get(chat.id) === chat && (chat.state === 'starting' || chat.state === 'running'); tries++) {
      if (tries >= 40) throw t('move.error.chat-close', { name: chat.name });
      await movePause(200);
    }
    const { id, chain, cwd, name, messaged, pinned } = chat;
    stopped.push({ id, chain: chain ?? [], cwd, name, messaged, pinned, ...chatPlace(chat) });
    // Its session can still be listed as busy by the plugin for a while; it is not a chat outside Deck.
    move.own.add(chat.id);
    await closeChat(chat.id, true);
  }
}

async function reopenMoveChats(stopped, tabs, destination) {
  let reopened = 0;
  for (const chat of stopped.splice(0)) {
    const { id, chain, group, space, name } = chat;
    try {
      const [session] = await deck.getAllSessions([id]);
      if (session) {
        resumeSession(session, chain);
      } else if (chat.messaged) {
        deck.debugLog('move', `${id}: no session to reopen`);
        move.warning ||= t('move.error.reopen');
        continue;
      } else {
        const cwd = destination ? rebase(chat.cwd, expandHome(move.from, move.home), destination) : chat.cwd;
        const tab = tabElement(chat);
        tab.classList.toggle('is-pinned', Boolean(chat.pinned));
        const open = tabOrder();
        const next = open[restoreTabPosition(id, tabs, open)];
        if (next === undefined) $('tabs').append(tab);
        else chats.get(next).tab.before(tab);
        const result = await startChat(cwd, group, space, name, id, tab);
        if (!result?.ok) throw result?.error || t('projects.error.chat-start');
        const start = projectStarts.get(id);
        if (start) start.cwd = cwd;
      }
      reopened++;
    } catch (error) {
      deck.debugLog('move', `${id}: could not reopen: ${error}`);
      move.warning ||= t('move.error.reopen');
    }
  }
  return reopened;
}

// An undo is the same run in the other direction, with no review and its own four steps.
async function runFolderMove() {
  const undoing = Boolean(move.undo);
  if (projectBusy || (!undoing && !move.model)) return;
  projectBusy = true;
  const stopped = [];
  let tabs;
  const options = moveOptions(move);
  const reviewed = move.model;
  const closing = !undoing && reviewed.blockers.some((blocker) => blocker.pid);
  const waits = () => moveChats().some((chat) => chat.busy && move.wait.has(chat.id));
  Object.assign(move, {
    phase: 'progress', at: 0, moving: null, notice: '', warning: '', cancelled: false, reopened: 0, waiting: waits(),
    status: { text: '', bad: false },
    steps: undoing ? ['undo-chats', 'undo-restore', 'undo-move', 'undo-reopen']
      : [waits() && 'wait', 'chats', closing && 'apps', 'run', 'save', 'reopen'].filter(Boolean),
  });
  drawMove(true);
  let unknown = false;
  try {
    while (waits() && !move.cancelled) await movePause(1000);
    move.waiting = false;
    if (move.cancelled) {
      move.phase = 'review';
      return;
    }
    // Read before anything moves: afterwards a workspace's default folder follows its chats.
    // Under a moved main folder, default folders follow it: only folders of their own are rewritten.
    const owners = undoing ? [] : [...projectModel.items.values()]
      .filter((item) => item.kind !== 'chat' && (!move.main || item.folder))
      .map((item) => {
        const { id, kind, name, path, folder } = item;
        return { id, kind, name, path, folder, fromChats: !folder && projectOwnsFolder(item) };
      });
    moveStep(undoing ? 'undo-chats' : 'chats');
    tabs = tabOrder();
    await stopMoveChats(stopped);
    if (undoing) moveStep('undo-restore');
    const result = await deck.runFolderMove({
      from: move.from, to: move.to, ...options, owners, reopen: move.reopen, approved: [...move.approved],
      reviewed: undoing ? null : { destination: reviewed.destination, to: reviewed.to, groupFolders: reviewed.groupFolders },
      undo: move.undo?.owners ?? null, chatFolders: stopped.filter((chat) => !chat.messaged).map((chat) => chat.cwd),
    });
    if (result.status === 'destinationChanged') {
      await reopenMoveChats(stopped, tabs);
      dropMoveReview(move);
      Object.assign(move, { phase: 'review', step: 1, seen: 1, valid: false, destination: result.destination,
        conflict: result.destination ? options.conflict ?? 'merge' : null, error: t('move.destination.changed') });
      return;
    }
    if (result.status === 'unapproved') {
      // An undo only closes the apps the user already let the move close.
      if (undoing) throw t('move.error.undo-apps', { apps: result.apps.join(', ') });
      await reopenMoveChats(stopped, tabs);
      // The chats are open again, so a lock would read as theirs: say the move found it without them.
      const locked = result.review.blockers.some((blocker) => !blocker.pid && blocker.lock) && moveChats().length;
      const notice = result.allHavePids ? t('move.apps.new') : locked ? t('move.locked') : '';
      Object.assign(move, { phase: 'review', step: 5, seen: 5, model: result.review, notice });
      return;
    }
    if (result.status === 'error') {
      unknown = result.unknown;
      throw result.error;
    }
    move.model = result.review;
    move.outcome = result.outcome;
    if (!move.outcome.ok) {
      await reopenMoveChats(stopped, tabs);
      move.phase = 'failed';
      return;
    }
    const { from, to } = result;
    if (!undoing) move.undoable = {
      id: move.id, name: move.name, main: move.main, rename: move.rename, home: move.home, from, to,
      owners: result.owners, approved: [...move.approved],
    };
    move.to = to;
    if (result.saveError !== null) move.warning = t('move.error.deck', { error: result.saveError });
    if (!undoing) moveStep('reopen');
    move.reopened = await reopenMoveChats(stopped, tabs, to);
    move.phase = move.undo ? 'undone' : 'result';
  } catch (error) {
    move.outcome = { ok: false, rolledBack: false, app: '', error: String(error), restored: [], skipped: [], notes: [], backup: '', unknown };
    await reopenMoveChats(stopped, tabs);
    move.phase = 'failed';
  } finally {
    projectBusy = false;
    projectSignature = '';
    drawMove(true);
    // A moved folder can take the main folder with it.
    await refreshAfterProjectChange(true);
  }
}

// Undo starts at once, from the success view or from the undo bar: no review and no second click.
function startFolderUndo(done) {
  if (projectBusy || (move && !['result', 'failed'].includes(move.phase))) return offerFolderUndo(done);
  move = {
    id: done.id, name: done.name, main: done.main, rename: done.rename, home: done.home, from: done.to, to: done.from,
    undo: { owners: done.owners, of: done }, phase: 'progress', step: 5, seen: 5, check: 0, request: 0, loading: false, error: '', model: null,
    approved: new Set(done.approved), wait: new Set(), own: new Set(), reopen: true,
    notice: '', warning: '', filing: null, status: { text: '', bad: false },
  };
  if (!moveDialog.open) moveDialog.showModal();
  runFolderMove();
}

function offerFolderUndo(done) {
  const key = done.main ? 'move.bar.moved-main' : done.rename ? 'move.bar.renamed' : 'move.bar.moved';
  projectUndo(t(key, { name: done.name }), () => startFolderUndo(done));
}

function retryFolderMove() {
  dropMoveReview(move);
  Object.assign(move, { phase: 'review', step: 1, seen: 1, valid: false, warning: '' });
  drawMove(true);
  return checkFolderMove({ fresh: true });
}

moveDialog.addEventListener('cancel', (event) => {
  if (move?.phase === 'progress') event.preventDefault();
});
moveDialog.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && move?.phase === 'progress') event.preventDefault();
});
moveDialog.addEventListener('close', () => {
  if (move?.phase === 'progress') return moveDialog.showModal();
  clearTimeout(move?.timer);
  clearTimeout(move?.barTimer);
  // Closed without moving: a check still running has nobody to answer.
  if (move?.phase === 'review') deck.cancelFolderMove().catch(() => {});
  if (move?.phase === 'result' && move.undoable) offerFolderUndo(move.undoable);
  move = null;
  moveDialog.replaceChildren();
  if (projectsVisible()) focusProject(projectSelected);
});

// A group without a folder of its own works in its parent's: moving that folder would move the parent's work.
function inheritedFolderDialog(item, from, to) {
  const facts = node('pre', 'dlg-preview project-path', `${t('move.from')}: ${from}\n${t('move.to')}: ${to}`);
  openProjectDialog({
    title: t('move.title.move', { name: item.name }), note: t('move.inherits', { name: item.name }),
    verb: t('projects.save-folder'), body: [facts],
    submit: () => () => changeProject(t('projects.folder-updated', { name: item.name }), () => {
      const current = projectModel.items.get(item.id) ?? item;
      return [projectMetaWrite(current, current.name, current.description, to)];
    }),
  });
}

function openFolderMove(node, from, to, { rename, defaultTo = '' }) {
  const item = node;
  // The caller may still hold the project form open; this dialog opens once that one has closed.
  setTimeout(async () => {
    if (move || moveDialog.open) return;
    if (item.kind === 'group' && !item.folder) return inheritedFolderDialog(item, from, to);
    move = {
      item, id: item.id, name: item.name, main: item.kind === 'main', from, to, rename, defaultTo, home: '', phase: 'review', step: 1, seen: 1,
      check: 0, request: 0, valid: false, destination: null, conflict: null, groups: new Set(), moveGroupFiles: false,
      checking: false, slow: false, fresh: false, warmed: null, reviewKey: null, reviewError: '', progress: null,
      loading: true, error: '', model: null, approved: new Set(), wait: new Set(), own: new Set(), reopen: true,
      notice: '', warning: '', undo: null, filing: null, status: { text: '', bad: false }, protected: null,
    };
    const state = move;
    drawMove();
    moveDialog.showModal();
    moveDialog.querySelector('#folder-move-to')?.focus();
    try {
      state.home = sessionsHome(await deck.defaultFolder());
      // Asked before a destination is typed: a protected folder changes what this step offers.
      state.protected = (await deck.checkMoveDestination(from, from, null)).protected ?? null;
    } catch (error) {
      if (move !== state) return;
      Object.assign(state, { loading: false, error: t('move.error.check', { error: String(error) }) });
      return paintMoveCheck();
    }
    if (move !== state) return;
    clearTimeout(state.timer);
    checkFolderMove();
  });
}

// A workspace that only shows the shared chats folder: a folder of its own and moving everyone's chats are different things.
function sharedFolderDialog(item, opener) {
  const modes = node('fieldset');
  modes.append(node('legend', '', t('projects.folder')));
  for (const [value, title, hint] of [
    ['own', t('projects.own-folder'), t('projects.shared-own-hint')],
    ['move', t('projects.shared-move'), t('projects.shared-move-hint', { path: item.path, name: item.name })],
  ]) {
    const label = node('label', 'dlg-option');
    const input = node('input');
    Object.assign(input, { type: 'radio', name: 'folder-mode', value, checked: value === 'own' });
    const text = node('span', '', title);
    text.append(node('small', '', hint));
    label.append(input, text);
    modes.append(label);
  }
  const field = projectPathField('');
  const own = () => modes.querySelector(':checked').value === 'own';
  const form = openProjectDialog({
    title: t('projects.change-folder-for', { name: item.name }), note: t('projects.shared-note', { name: item.name }),
    verb: t('projects.save-folder'), opener, body: [modes, field.line],
    submit(form) {
      if (!own()) return async () => {
        const home = cleanPath(await deck.defaultFolder());
        openFolderMove(item, item.path, item.path, { rename: false, defaultTo: projectPathKey(home) === projectPathKey(item.path) ? '' : home });
      };
      if (pathError(field.input.value)) return projectInvalid(form, 'projects.error.path', field.input);
      const folder = cleanPath(field.input.value);
      if (projectPathKey(folder) === projectPathKey(item.path)) return projectInvalid(form, 'projects.error.same-folder', field.input);
      return () => changeProject(t('projects.folder-updated', { name: item.name }), [projectMetaWrite(item, item.name, item.description, folder)]);
    },
  });
  form?.addEventListener('change', () => {
    field.line.hidden = !own();
    form.querySelector('[type="submit"]').textContent = t(own() ? 'projects.save-folder' : 'projects.review-move');
  });
}

function projectFolderDialog(item, opener) {
  if (item.kind === 'workspace' && !item.folder && sessionsHome(item.path) !== cleanPath(item.path)) return sharedFolderDialog(item, opener);
  // A group on an inherited folder only picks its own folder; everything else goes straight to the move steps.
  if (item.kind !== 'group' || item.folder) {
    const defaultTo = effectiveFolder({ ...item, folder: null, chatFolder: null }, projectParentPath(item), projectMainFolder());
    return openFolderMove(item, item.path, item.path, { rename: false, defaultTo: folderChange(item, item.path, defaultTo, null) === 'move' ? defaultTo : '' });
  }
  const folder = projectFolderOptions(item.kind, projectOwnsFolder(item) ? 'custom' : 'default', item.path,
    () => effectiveFolder({ ...item, folder: null, chatFolder: null }, projectParentPath(item), projectMainFolder()));
  folder.wire(openProjectDialog({
    title: t('projects.change-folder-for', { name: item.name }), note: t('projects.change-folder-hint'),
    verb: t('projects.review-move'), opener, body: folder.body,
    submit(form) {
      if (folder.own() && pathError(folder.input.value)) return projectInvalid(form, 'projects.error.path', folder.input);
      const stored = folder.own() ? cleanPath(folder.input.value) : null;
      const to = effectiveFolder({ ...item, folder: stored, chatFolder: null }, projectParentPath(item), projectMainFolder());
      const result = folderChange(item, item.path, to, stored);
      if (result === 'move') return () => openFolderMove(item, item.path, to, { rename: false });
      if (result) return projectInvalid(form, result, folder.own() ? folder.input : null);
      return () => changeProject(t('projects.folder-updated', { name: item.name }), [projectMetaWrite(item, item.name, item.description, stored)]);
    },
  }));
}

function renameProjectFolderDialog(item, opener) {
  const from = item.path.replace(/\/$/, '');
  const cut = from.lastIndexOf('/');
  const oldName = from.slice(cut + 1);
  const root = /^(?:[A-Za-z]:|~)?$|^\/\/[^/]+\/[^/]+$/.test(from);
  const { input, body } = projectDialogField('name', t('projects.folder-name'), oldName);
  openProjectDialog({
    title: t('projects.rename-folder'), note: item.path, verb: t('projects.review-rename'), opener, body,
    submit(form) {
      const name = input.value.trim();
      if (folderNameError(name)) return projectInvalid(form, 'projects.error.folder-name', input);
      if (name === oldName) return projectInvalid(form, 'projects.error.same-name', input);
      const to = from.slice(0, cut + 1) + name;
      if (root || pathError(to)) return projectInvalid(form, 'projects.error.path', input);
      return () => openFolderMove(item, item.path, to, { rename: true });
    },
  });
}

// Saves only the setting: for a main folder with no files to move, or one whose files must stay.
async function saveMainFolder(value) {
  const key = 'projects.root';
  const before = frugalItem(frugalSettingsData, key, 'path')?.value ?? '';
  if (!await saveFrugalSetting(key, value)) throw frugalState(key, frugalItem(frugalSettingsData, key, 'path')).message;
  await refreshAfterProjectChange();
  const undo = async () => {
    if (!await saveFrugalSetting(key, before)) {
      projectUndo(t('projects.error.save', { error: frugalState(key, frugalItem(frugalSettingsData, key, 'path')).message }), undo);
      return;
    }
    clearProjectSelection();
    await refreshAfterProjectChange();
    projectUndo(t('projects.undone'), null, 4500);
  };
  projectUndo(t('projects.main-folder-updated'), undo);
}

// Everything in the main folder moves to the new one, through the same steps as any folder.
async function changeMainFolder(value) {
  const from = projectMainFolder();
  const { error } = await deck.checkMoveDestination(from, from, null);
  if (error?.startsWith('source is missing')) return saveMainFolder(value);
  // Opened from Settings, the Projects list whose folders move may not be loaded yet.
  await refreshAfterProjectChange();
  openFolderMove({ id: 'main', kind: 'main', name: t('projects.main-folder'), path: from }, from, value, { rename: false });
}

function mainProjectFolderDialog(opener) {
  if (projectMainFolderState().disabled) return;
  const field = projectPathField(projectMainFolder());
  openProjectDialog({
    title: t('projects.change-main-folder'), note: t('projects.main-folder-hint'),
    verb: t('projects.review-move'), opener, body: [field.line],
    submit(form) {
      if (pathError(field.input.value)) return projectInvalid(form, 'projects.error.path', field.input);
      const value = cleanPath(field.input.value);
      if (value === projectMainFolder()) return projectInvalid(form, 'projects.error.same-folder', field.input);
      return () => changeMainFolder(value);
    },
  });
}

const PERF_SAVE_MS = 400;
const PERF_FIELDS = [
  { field: 'cpu', min: 5, max: 100 },
  { field: 'ram', min: 5, max: 100 },
  { field: 'gpu', min: 0, max: 100, gpu: true },
  { field: 'parallel', min: 0, max: 16 },
];
let perf;
let perfMachine;
let perfCustom;
let perfLoading = false;
let perfTimer;
let perfWrite;
let perfRevision = 0;
const perfRadios = [...settingsDialog.querySelectorAll('[name="perf-mode"]')];
const perfInputs = [...settingsDialog.querySelectorAll('.read input')];
const perfScopes = [...settingsDialog.querySelectorAll('[name="perf-scope"]')];
const showPerfScope = () => {
  for (const radio of perfScopes) radio.checked = radio.value === perf.scope;
};
let perfEditing = false;
// The dial holds the presets; with none picked, the limits are the user's own.
const perfMode = () => perfRadios.find((radio) => radio.checked)?.value ?? 'custom';
const perfFields = () => PERF_FIELDS.filter((item) => !item.gpu || perfMachine.gpus.length);
const perfValue = (field, value) => (field !== 'parallel' ? t('common.percent', { percent: value }) : value ? String(value) : t('settings.performance.no-limit'));
const budgetText = (budget) => perfFields().map(({ field }) => `${t(`settings.performance.${field}`)} ${perfValue(field, budget[field])}`).join(' · ');
function machineText(machine) {
  const gpus = machine.gpus.map((gpu) => t('settings.performance.gpu-name', { name: gpu.name, vram: sizeText(gpu.vram_bytes, 1024) })).join(', ');
  const ram = machine.ram_bytes ? sizeText(machine.ram_bytes, 1024) : null;
  return [
    machine.cpu,
    machine.physical_cores
      ? t('settings.performance.cores-threads', { cores: tp('settings.performance.cores', machine.physical_cores), threads: tp('settings.performance.threads', machine.cores) })
      : tp('settings.performance.threads', machine.cores),
    ram && (machine.ram_kind ? `${ram} ${machine.ram_kind}` : t('settings.performance.ram-size', { ram })),
    gpus || t('settings.performance.no-gpu'),
  ].filter(Boolean).join(' · ');
}
function drawPerf() {
  const mode = perfMode();
  const custom = mode === 'custom';
  const budget = custom ? perfCustom : perf.presets[mode];
  $('perf-about').textContent = t(perfEditing ? 'settings.performance.custom.edit' : custom ? 'settings.performance.custom' : `settings.performance.${mode}.about`);
  $('perf-dial').classList.toggle('is-off', custom);
  $('perf-dial').style.setProperty('--p', Math.max(0, perfRadios.findIndex((radio) => radio.checked)) / (perfRadios.length - 1));
  const shown = perfFields().map(({ field }) => field);
  for (const input of perfInputs) {
    const { field } = input.dataset;
    input.closest('label').hidden = !shown.includes(field);
    input.readOnly = !perfEditing;
    // No limit reads as the ∞ placeholder; while editing it is the 0 that sets it.
    input.value = field === 'parallel' && !budget[field] && !perfEditing ? '' : Math.round(budget[field]);
  }
  $('perf-adjust').setAttribute('aria-pressed', perfEditing);
  $('perf-adjust').querySelector('span').textContent = t(perfEditing ? 'settings.performance.done' : 'settings.performance.adjust');
}
function showPerf() {
  perfCustom = perf.custom && { ...perf.custom };
  perfEditing = false;
  for (const radio of perfRadios) radio.checked = radio.value === perf.mode;
  const spec = machineText(perfMachine).split(' · ');
  $('perf-machine').replaceChildren(...spec.flatMap((part, index) => index ? [node('i'), part] : [part]));
  checkSeg($('perf-idle'), perf.idle_minutes);
  showPerfScope();
  drawPerf();
}
async function loadPerf() {
  if (perfLoading) return;
  perfLoading = true;
  const parts = ['perf-body', 'perf-machine', 'perf-suggest', 'perf-scope', 'perf-idle-row'].map($);
  // Coming back to the section refreshes the readings in place: only the first read hides the controls behind the loading state.
  const first = !perf || !perfMachine;
  if (first) {
    for (const part of parts) part.hidden = true;
    $('perf-state').replaceChildren(loadingState());
  }
  try {
    [perf, perfMachine] = await Promise.all([deck.perfGet(), deck.perfMachine()]);
    showPerf();
    if (first) {
      $('perf-state').replaceChildren();
      for (const part of parts) {
        part.hidden = false;
        part.classList.add('fade-in');
      }
    }
  } catch (error) {
    if (first) $('perf-state').replaceChildren(emptyState(t('settings.performance.error', { error }), loadPerf));
  } finally {
    perfLoading = false;
  }
}
async function writePerf(mode, custom) {
  const write = (perfWrite?.catch(() => {}) ?? Promise.resolve()).then(() => deck.perfSet(mode, custom));
  perfWrite = write;
  try {
    perf = await write;
  } finally {
    if (perfWrite === write) perfWrite = undefined;
  }
}
function savePerf() {
  clearTimeout(perfTimer);
  const revision = ++perfRevision;
  const mode = perfMode();
  const custom = perfCustom && { ...perfCustom };
  showStatus('perf-status', '');
  perfTimer = setTimeout(async () => {
    perfTimer = undefined;
    try {
      await writePerf(mode, custom);
      if (revision === perfRevision) showStatus('perf-status', t('common.saved'));
    } catch (error) {
      if (revision !== perfRevision) return;
      showStatus('perf-status', String(error), true);
      showPerf();
    }
  }, PERF_SAVE_MS);
}
for (const radio of perfRadios) {
  radio.onchange = () => {
    perfEditing = false;
    drawPerf();
    savePerf();
  };
}
$('perf-adjust').onclick = () => {
  const mode = perfMode();
  perfEditing = !perfEditing;
  if (!perfEditing) return drawPerf();
  if (mode !== 'custom') {
    if (!perfCustom) {
      const { cpu, ram, gpu, parallel } = perf.presets[mode];
      perfCustom = { cpu, ram, gpu, parallel };
    }
    for (const radio of perfRadios) radio.checked = false;
    savePerf();
  }
  drawPerf();
  perfInputs[0].select();
};
for (const input of perfInputs) {
  const { field } = input.dataset;
  const [min, max] = [Number(input.min), Number(input.max)];
  input.oninput = () => {
    const value = input.valueAsNumber;
    if (!perfEditing || !Number.isInteger(value) || value < min || value > max) return;
    perfCustom[field] = value;
    savePerf();
  };
  // Leaving the field brings an empty or out-of-range value back into range.
  input.onchange = () => {
    if (!perfEditing) return;
    const value = input.valueAsNumber;
    if (!Number.isNaN(value)) {
      perfCustom[field] = Math.min(max, Math.max(min, Math.round(value)));
      savePerf();
    }
    drawPerf();
  };
}
$('perf-scope').onchange = async ({ target }) => {
  showStatus('perf-status', '');
  try {
    perf = await deck.perfSetScope(target.value);
    showStatus('perf-status', t('common.saved'));
  } catch (error) {
    showStatus('perf-status', String(error), true);
    showPerfScope();
  }
};
$('perf-idle').onchange = async ({ target }) => {
  showStatus('perf-idle-status', '');
  try {
    perf = await deck.perfSetIdle(Number(target.value));
    showStatus('perf-idle-status', t('common.saved'));
  } catch (error) {
    showStatus('perf-idle-status', String(error), true);
    checkSeg($('perf-idle'), perf.idle_minutes);
  }
};
function busyPerf(button, busy) {
  button.disabled = busy;
  button.setAttribute('aria-busy', busy);
}
const perfSuggestButton = $('perf-suggest');
const perfSuggestion = $('perf-suggestion');
async function askPerf(profile) {
  perfSuggestion.replaceChildren(loadingState());
  perfSuggestion.hidden = false;
  busyPerf(perfSuggestButton, true);
  const reply = await deck.perfSuggest(profile).catch((error) => ({ error: String(error) }));
  busyPerf(perfSuggestButton, false);
  const restoreFocus = !settingsDialog.contains(document.activeElement);
  if (!reply.ok) {
    perfSuggestion.replaceChildren(emptyState(t('settings.performance.suggest.failed', { error: reply.error ?? '' }), () => askPerf(profile)));
    if (restoreFocus) perfSuggestion.querySelector('button').focus();
    return;
  }
  const { mode, custom, reason } = reply.suggestion;
  const budget = mode === 'custom' ? custom : perf.presets[mode];
  const cancel = node('button', 'btn', t('common.cancel'));
  const apply = node('button', 'btn btn--accent', t('common.apply'));
  cancel.type = apply.type = 'button';
  cancel.onclick = () => {
    perfSuggestion.hidden = true;
    perfSuggestion.replaceChildren();
    showStatus('perf-suggest-status', '');
    perfSuggestButton.focus();
  };
  apply.onclick = async () => {
    clearTimeout(perfTimer);
    perfTimer = undefined;
    ++perfRevision;
    busyPerf(apply, true);
    busyPerf(perfSuggestButton, true);
    cancel.disabled = true;
    $('perf-body').inert = true;
    showStatus('perf-suggest-status', '');
    try {
      await writePerf(mode, mode === 'custom' ? budget : perfCustom);
      showPerf();
      showStatus('perf-status', t('common.saved'));
      cancel.onclick();
    } catch (error) {
      apply.textContent = t('common.retry');
      showStatus('perf-suggest-status', t('settings.performance.apply-failed', { error }), true);
    } finally {
      $('perf-body').inert = false;
      cancel.disabled = false;
      busyPerf(apply, false);
      busyPerf(perfSuggestButton, false);
      if (!settingsDialog.contains(document.activeElement)) (perfSuggestion.hidden ? perfSuggestButton : apply).focus();
    }
  };
  const actions = node('div', 'organize__actions');
  actions.append(cancel, apply);
  const text = t('settings.performance.suggestion', { mode: t(`settings.performance.${mode}`), budgets: budgetText(budget) });
  perfSuggestion.replaceChildren(node('p', 'sort__warning', text), node('p', 'settings__hint', reason), actions);
  if (restoreFocus) apply.focus();
}
async function suggestPerf() {
  busyPerf(perfSuggestButton, true);
  perfSuggestion.hidden = false;
  perfSuggestion.replaceChildren(loadingState());
  showStatus('perf-suggest-status', '');
  let profile;
  try {
    profile = await deck.perfProfile();
  } catch (error) {
    perfSuggestion.replaceChildren(emptyState(t('settings.performance.suggest.failed', { error }), suggestPerf));
    return;
  } finally {
    busyPerf(perfSuggestButton, false);
  }
  perfSuggestion.hidden = true;
  perfSuggestion.replaceChildren();
  if (!settingsDialog.open || !perfSuggestButton.getClientRects().length) return;
  perfSuggestButton.focus();
  askPerf(profile);
}
perfSuggestButton.onclick = suggestPerf;

function updateExternalCount() {
  const n = currentIndex?.externalCount ?? 0;
  $('settings-external-count').textContent = n ? tp('settings.general.external.remaining', n) : t('settings.general.external.all');
  $('settings-import-external').disabled = n === 0;
}

async function openSettings(section = localStorage.getItem('settingsSection')) {
  const sub = Object.hasOwn(SETTINGS_MOVED, section) ? SETTINGS_MOVED[section][1] : undefined;
  settingsSearch.value = '';
  searchedLoaded.clear();
  clearSettingsFilter();
  section = showSettingsSection(section);
  $('settings-confirm-close').checked = confirmsClose();
  syncNotifySettings();
  $('settings-always-trust').checked = alwaysTrusts();
  $('settings-bypass').checked = bypassOn();
  $('settings-admin').checked = adminOn();
  $('settings-voice').value = voiceMode();
  $('settings-voice-model').value = voiceModel();
  $('settings-voice-language').value = voiceLanguage();
  showVoiceOptions();
  $('settings-roles').checked = await deck.getRoles();
  $('settings-mouse').checked = await deck.getMouse();
  $('settings-artifacts').checked = await deck.getArtifacts();
  $('settings-workflows').checked = await deck.getWorkflows();
  loadRetention();
  $('settings-frugal').checked = startsWithFrugal();
  updateExternalCount();
  $('settings-ai-excerpts').checked = sendsExcerpts();
  $('settings-mic').checked = allowsMic();
  $('settings-clipboard').checked = allowsClipboard();
  $('settings-details-refresh').value = detailsRefresh();
  checkSeg($('settings-handoff-mode'), handoffMode());
  syncHandoffModeHint();
  checkSeg($('settings-handoff-history'), handoffHistory());
  $('settings-live-row').hidden = handoffHistory() !== 'compact';
  $('settings-live').checked = localStorage.getItem('liveCompact') === 'true';
  checkSeg($('settings-group-click'), groupClickOpens());
  checkSeg($('settings-details-level'), detailsLevel());
  $('settings-default-model').value = defaultModel();
  checkSeg($('settings-default-effort'), defaultEffort());
  checkSeg($('settings-task-display'), taskDisplay());
  drawTaskSamples();
  $('settings-handoff-auto').checked = handoffAuto();
  $('settings-handoff-delay').value = handoffDelay();
  syncHandoffDelay();
  $('settings-handoff-note').checked = handoffNotes();
  syncAccentRow();
  checkSeg($('settings-tooltips'), tooltipPlacement());
  $('settings-reopen').checked = reopensChats();
  $('settings-recorder').checked = recorderOn();
  $('settings-snap').checked = snapOn();
  $('settings-recorder-bar').checked = toolBarOn('recorder');
  $('settings-snap-bar').checked = toolBarOn('snap');
  drawTopBarSettings();
  showSnapFolder();
  $('settings-volume').value = notifyVolume();
  drawSettingsVolume($('settings-volume'));
  $('settings-group-limit').value = groupLimit();
  $('settings-sidebar-days').value = sidebarDays();
  $('settings-debug').checked = localStorage.getItem('debugLog') === 'true';
  debugConsole.replaceChildren();
  debugConsole.dataset.empty = t('settings.debug.empty');
  showDebugLines(await deck.debugLines());
  if (!settingsDialog.open) {
    settingsDialog.showModal();
    if (section === 'accounts') {
      loadAccounts(true);
      loadOrder();
      loadTraining();
    }
    loadSettingsPanel(section);
    if (sub) jumpToSettingsSub(section, sub);
  }
  debugConsole.scrollTop = debugConsole.scrollHeight;
  loadActivity();
}

// Settings > Debug: the console shows debug.rs's last lines and follows new ones while the dialog is open.
function showDebugLines(lines) {
  const atEnd = debugConsole.scrollHeight - debugConsole.scrollTop - debugConsole.clientHeight < 24;
  for (const line of lines) {
    const entry = node('span');
    const [time, body] = /^(\S+)(\s.*)$/.exec(line)?.slice(1) ?? ['', line];
    if (time) entry.append(node('span', 't', time));
    entry.append(body, '\n');
    debugConsole.append(entry);
  }
  while (debugConsole.childNodes.length > DEBUG_KEEP) debugConsole.firstChild.remove();
  const count = debugConsole.childNodes.length;
  $('debug-count').textContent = t('settings.debug.lines', { count: count.toLocaleString(currentLanguage()) });
  if (atEnd) debugConsole.scrollTop = debugConsole.scrollHeight;
}
let pendingActivity = null;

async function loadActivity() {
  const live = [];
  pendingActivity = live;
  $('activity-log').replaceChildren();
  $('activity-log').hidden = true;
  $('activity-state').hidden = false;
  $('activity-status').textContent = t('settings.activity.loading');
  $('activity-status').dataset.failed = false;
  $('activity-retry').hidden = true;
  $('activity-text').hidden = true;
  const entries = await deck.activityList().catch(() => null);
  if (pendingActivity !== live) return;
  pendingActivity = null;
  if (!entries) {
    showStatus('activity-status', t('settings.activity.error'), true);
    $('activity-retry').hidden = false;
    showActivity(live);
    return;
  }
  // The saved history can already include live entries delivered during the read.
  const key = ({ at, kind, text }) => JSON.stringify([at, kind, text]);
  const seen = new Set(entries.map(key));
  $('activity-status').textContent = t('settings.activity.empty');
  $('activity-text').hidden = false;
  showActivity([...entries, ...live.filter((entry) => !seen.has(key(entry)))]);
}

$('activity-retry').onclick = loadActivity;

function showActivity(entries) {
  const activityLog = $('activity-log');
  for (const { at, kind, text } of entries) {
    const date = new Date(at);
    const time = node('time', '', date.toLocaleTimeString(currentLanguage(), { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }));
    time.dataset.tip = date.toLocaleString(currentLanguage());
    const symbol = { account: 'user', plugin: 'puzzle', mcp: 'plug', clean: 'check', states: 'alert' }[kind] ?? 'activity';
    const row = node('li');
    const marker = icon(symbol);
    if (kind === 'plugin' || kind === 'clean') marker.classList.add('ok');
    if (kind === 'mcp' || kind === 'states') marker.classList.add('warn');
    row.append(time, marker, node('span', '', text));
    activityLog.prepend(row);
  }
  activityLog.hidden = !activityLog.hasChildNodes();
  $('activity-state').hidden = !activityLog.hidden && $('activity-retry').hidden;
}
deck.onDebugLine((line) => {
  if ($('settings-dialog').open) showDebugLines([line]);
});
deck.onActivity((entry) => {
  if (!$('settings-dialog').open) return;
  if (pendingActivity) pendingActivity.push(entry);
  else showActivity([entry]);
});
$('settings-debug').onchange = (event) => {
  localStorage.setItem('debugLog', event.target.checked);
  deck.setDebug(event.target.checked);
};
$('debug-copy').onclick = async () => {
  try {
    await navigator.clipboard.writeText(debugConsole.textContent);
    showStatus('debug-status', t('settings.debug.copied'));
  } catch {
    showStatus('debug-status', t('settings.debug.copy-error'), true);
  }
};
$('debug-reveal').onclick = () => deck.debugReveal();

const configCall = (command, args) => window.__TAURI__.core.invoke(`config_${command}`, args);
const configExport = $('config-export');
const configConfirm = $('config-confirm');
const configUnlock = $('config-unlock');
const configImport = $('config-import');
const configResult = $('config-result');
const configPassword = $('config-export-password');
const configConfirmPassword = $('config-confirm-password');
const configSensitive = $('config-sensitive');
const configSubmitExport = $('config-submit-export');
let configSource = null;
let configPlugins = [];
let configReload = false;

function configError(id, error = '') {
  const element = $(`config-${id}-error`);
  element.textContent = error;
  element.hidden = !error;
}

function configBusy(dialog, busy) {
  dialog.setAttribute('aria-busy', String(busy));
  for (const button of dialog.querySelectorAll('button')) button.disabled = busy;
}

function closeConfig(dialog) {
  if (dialog.getAttribute('aria-busy') === 'true') return;
  dialog.close();
  if (dialog === configConfirm) configSubmitExport.focus();
  if (dialog === configExport) configPassword.value = configConfirmPassword.value = '';
  if (dialog === configUnlock) $('config-import-password').value = '';
  if (dialog === configUnlock || dialog === configImport || dialog === configResult) configSource = null;
  if (dialog === configResult && configReload) location.reload();
}

for (const dialog of [configExport, configConfirm, configUnlock, configImport, configResult]) {
  dialog.oncancel = (event) => { event.preventDefault(); closeConfig(dialog); };
  for (const button of dialog.querySelectorAll('[data-config-close]')) {
    button.onclick = () => closeConfig(dialog);
  }
}

function syncConfigExport() {
  const sensitive = configSensitive.checked;
  for (const item of configExport.querySelectorAll('[data-config-sensitive]')) item.hidden = !sensitive;
  $('config-no-keys').hidden = $('config-stripped').hidden = sensitive;
  const mismatch = sensitive && configConfirmPassword.value !== '' && configPassword.value !== configConfirmPassword.value;
  const busy = configExport.getAttribute('aria-busy') === 'true';
  for (const field of [configPassword, configConfirmPassword]) field.disabled = busy || !sensitive;
  $('config-offline').disabled = configSensitive.disabled = busy;
  $('config-password-mismatch').hidden = !mismatch;
  configConfirmPassword.setAttribute('aria-invalid', String(mismatch));
  configSubmitExport.disabled = busy || (sensitive && (!configPassword.value || configPassword.value !== configConfirmPassword.value));
}

$('config-open-export').onclick = () => {
  $('config-offline').checked = configSensitive.checked = false;
  notifications.closeKey('config-export');
  configSubmitExport.textContent = t('config.export.action');
  configError('export');
  syncConfigExport();
  configExport.showModal();
};
configSensitive.onchange = () => {
  if (!configSensitive.checked) configPassword.value = configConfirmPassword.value = '';
  syncConfigExport();
};
configPassword.oninput = configConfirmPassword.oninput = syncConfigExport;
configSubmitExport.onclick = () => {
  if (!configSensitive.checked) { saveConfig(); return; }
  $('config-acknowledge').checked = false;
  $('config-export-everything').disabled = true;
  configConfirm.showModal();
};
$('config-acknowledge').onchange = () => {
  $('config-export-everything').disabled = !$('config-acknowledge').checked;
};
$('config-export-everything').onclick = () => {
  if (!$('config-acknowledge').checked) return;
  closeConfig(configConfirm);
  saveConfig();
};

async function saveConfig() {
  const sensitive = configSensitive.checked;
  configError('export');
  configBusy(configExport, true);
  syncConfigExport();
  try {
    const path = await configCall('pick', { save: true, encrypted: sensitive });
    if (!path) return;
    await configCall('export', { path, offline: $('config-offline').checked, sensitive, password: configPassword.value });
    configBusy(configExport, false);
    closeConfig(configExport);
    showConfigExport(path, sensitive);
  } catch (error) {
    configError('export', `${t('config.export.failed')} ${error}`);
    configSubmitExport.textContent = t('common.retry');
  } finally {
    configBusy(configExport, false);
    syncConfigExport();
  }
}
function showConfigExport(path, encrypted) {
  let dismissed = false;
  let revealing = false;
  const notice = {
    key: 'config-export',
    tone: 'ok',
    title: t('config.export.done'),
    meta: encrypted ? t('config.encrypted') : '',
    body: path,
    onClose: () => { dismissed = true; },
    actions: [{
      label: t('config.show-folder'),
      tip: t('config.show-folder.tip'),
      keep: true,
      async run(button) {
        if (revealing) return;
        revealing = true;
        button.disabled = true;
        notifications.show({ ...notice, sticky: true });
        try {
          await configCall('reveal', { path });
          if (!dismissed) notifications.closeKey(notice.key);
        } catch (error) {
          if (!dismissed) notifications.show({ ...notice, sticky: true, error: String(error) });
        } finally {
          revealing = false;
          button.disabled = false;
        }
      },
    }],
  };
  notifications.show(notice);
}

function reviewConfig() {
  const { summary, encrypted, filename } = configSource;
  $('config-import-name').textContent = filename;
  const counts = {
    servers: summary.servers, plugins: summary.plugins, accounts: summary.accounts,
    'sign-in': summary.needsSignIn.length, sessions: summary.sessions,
    restored: summary.restoredAccounts,
  };
  for (const [key, count] of Object.entries(counts)) {
    $(`config-count-${key}`).textContent = count.toLocaleString(currentLanguage());
  }
  $('config-count-sign-in').parentElement.hidden = encrypted && !counts['sign-in'];
  $('config-count-sessions').parentElement.hidden = $('config-count-restored').parentElement.hidden = !encrypted;
  configError('import');
  $('config-submit-import').textContent = t('config.import.action');
  configImport.showModal();
}

async function chooseConfig() {
  const opener = $('config-open-import');
  const state = $('config-picker-error');
  const message = $('config-picker-message');
  const retry = $('config-pick-retry');
  opener.disabled = true;
  state.hidden = true;
  try {
    const path = await configCall('pick', { save: false, encrypted: false });
    if (!path) return;
    if (!settingsDialog.open) return;
    state.hidden = false;
    message.textContent = t('config.import.loading');
    retry.hidden = true;
    const inspection = await configCall('inspect', { path, password: null });
    state.hidden = true;
    if (!settingsDialog.open) return;
    configSource = { ...inspection, path, filename: path.split(/[\\/]/).at(-1), password: null };
    opener.disabled = false;
    opener.focus();
    if (inspection.summary) { reviewConfig(); return; }
    $('config-unlock-name').textContent = configSource.filename;
    $('config-import-password').value = '';
    $('config-import-password').setAttribute('aria-invalid', 'false');
    $('config-unlock-button').textContent = t('config.unlock');
    configError('unlock');
    configUnlock.showModal();
  } catch (error) {
    message.textContent = String(error);
    state.hidden = retry.hidden = false;
    retry.focus();
  } finally { opener.disabled = false; }
}
$('config-open-import').onclick = $('config-pick-retry').onclick = chooseConfig;

$('config-unlock-form').onsubmit = async (event) => {
  event.preventDefault();
  const input = $('config-import-password');
  const password = input.value;
  configBusy(configUnlock, true);
  input.disabled = true;
  configError('unlock');
  try {
    const inspection = await configCall('inspect', { path: configSource.path, password });
    if (!inspection.encrypted || inspection.fingerprint !== configSource.fingerprint) throw new Error(t('config.changed'));
    Object.assign(configSource, inspection, { password });
    configUnlock.close();
    reviewConfig();
  } catch (error) {
    configError('unlock', error.message ?? String(error));
    input.setAttribute('aria-invalid', 'true');
    $('config-unlock-button').textContent = t('common.retry');
    input.disabled = false;
    input.focus();
    input.select();
  } finally {
    configBusy(configUnlock, false);
    input.disabled = false;
    if (!configUnlock.open) input.value = '';
  }
};

function configSignIns(summary) {
  const accounts = $('config-sign-ins');
  accounts.hidden = !summary.needsSignIn.length;
  accounts.replaceChildren(...summary.needsSignIn.map((entry) => {
    const row = node('li');
    const name = node('span', '', entry.name);
    const button = node('button', 'btn btn--xs', t('account.steps.sign-in'));
    button.type = 'button';
    button.setAttribute('aria-label', `${button.textContent}: ${entry.name}`);
    button.onclick = async () => {
      const account = [...accountState.accounts, ...accountState.others].find((account) => account.id === entry.id) ?? entry;
      if (keyKind(account.kind)) {
        addAccount();
        pickAccountKind('api');
        $('account-name').value = account.id;
        await loadProviders();
        if (accountDialog.open && account.provider) {
          $('account-provider').value = account.provider;
          fillModels();
          $('account-api-model').value = account.model?.replace(`${account.provider}/`, '') ?? '';
        }
        return;
      }
      signInAccount(account, button);
    };
    row.append(icon('user'), name, button);
    return row;
  }));
}

async function reinstallConfigPlugins() {
  if (!configPlugins.length) return;
  $('config-plugin-retry').hidden = true;
  $('config-progress').hidden = false;
  $('config-plugin-progress').removeAttribute('value');
  $('config-plugin-count').textContent = '';
  configError('result');
  configBusy(configResult, true);
  try {
    const failures = await configCall('reinstall', { names: configPlugins });
    if (failures.length) throw new Error(failures.join('\n'));
  } catch (error) {
    configError('result', `${t('config.reinstall.failed')}\n${error.message ?? error}`);
    $('config-plugin-retry').hidden = false;
  } finally {
    $('config-progress').hidden = true;
    configBusy(configResult, false);
  }
}
$('config-plugin-retry').onclick = reinstallConfigPlugins;
window.__TAURI__.event.listen('config:plugin-progress', ({ payload: [{ done, total }] }) => {
  $('config-plugin-progress').max = total;
  $('config-plugin-progress').value = done;
  $('config-plugin-count').textContent = t('config.plugin-count', { done, total });
});

$('config-submit-import').onclick = async () => {
  const { path, password, fingerprint, encrypted } = configSource;
  configBusy(configImport, true);
  configError('import');
  const resumeUi = deck.pauseUiSave();
  let imported;
  try {
    imported = await configCall('import', { path, password, fingerprint });
  } catch (error) {
    configError('import', `${t('config.import.failed')} ${error}`);
    $('config-submit-import').textContent = t('common.retry');
  } finally {
    resumeUi(imported?.ui);
    configBusy(configImport, false);
  }
  if (!imported) return;
  configSource = null;
  configImport.close();
  configReload = Boolean(imported.ui);
  const { summary } = imported;
  $('config-result-note').textContent = summary.needsSignIn.length ? t('config.import.sign-in')
    : encrypted && summary.sessions ? t('config.import.restored') : '';
  configSignIns(summary);
  configPlugins = imported.plugins;
  configError('result');
  $('config-plugin-retry').hidden = true;
  configResult.showModal();
  loadAccounts();
  await reinstallConfigPlugins();
};
$('debug-clear').onclick = () => {
  deck.debugClear();
  debugConsole.replaceChildren();
  showDebugLines([]);
};
const describe = (node) => (node instanceof Element ? `${node.localName}${node.id ? `#${node.id}` : ''}${[...node.classList].map((name) => `.${name}`).join('')}` : '');
// A click names the element that got it and its parents, so a control that ignores clicks shows what covers it.
document.addEventListener('pointerdown', (event) => {
  deck.debugLog('ui', `pointerdown ${event.composedPath().slice(0, 4).map(describe).filter(Boolean).join(' < ')}`);
}, true);
window.addEventListener('error', (event) => deck.debugLog('error', `${event.message} at ${event.filename}:${event.lineno}:${event.colno}`));
window.addEventListener('unhandledrejection', (event) => deck.debugLog('error', `unhandled rejection: ${event.reason?.stack ?? event.reason}`));
for (const button of settingsDialog.querySelectorAll('.step [data-step]')) {
  button.onclick = () => {
    const input = button.closest('.field').querySelector('input');
    if (input.disabled) return;
    if (button.dataset.step === '1') input.stepUp();
    else input.stepDown();
    input.dispatchEvent(new Event('change', { bubbles: true }));
  };
}
$('settings-group-limit').onchange = (event) => {
  const value = Number(event.target.value);
  if (!Number.isInteger(value) || value < 1 || value > 500) {
    event.target.value = groupLimit();
    return;
  }
  localStorage.setItem('groupLimit', value);
  drawnSignature = '';
  if (currentIndex) renderSessions(currentIndex);
};
$('settings-sidebar-days').onchange = (event) => {
  localStorage.setItem('sidebarDays', event.target.value);
  loadSidebar();
};
const syncHandoffModeHint = () => { $('settings-handoff-mode-hint').textContent = t(`settings.handoff.mode.${handoffMode()}.hint`); };
$('settings-handoff-mode').onchange = (event) => {
  localStorage.setItem('handoffMode', event.target.value);
  syncHandoffModeHint();
};
$('settings-default-model').onchange = (event) => localStorage.setItem('defaultModel', event.target.value);
$('settings-default-effort').onchange = (event) => localStorage.setItem('defaultEffort', event.target.value);
// Sample rows drawn by the real task row, so the preview matches Chat details.
function drawTaskSamples() {
  const now = Date.now();
  const samples = [
    { key: 'sample:review', kind: 'delegate', description: t('settings.tasks.sample.review'), running: true, updatedAt: now - 72000 },
    { key: 'sample:agent-routes.jsonl', description: t('settings.tasks.sample.routes'), seconds: 34 },
    { key: 'sample:build', kind: 'run', check: 'npm run build', running: true, updatedAt: now - 18000 },
  ];
  $('settings-task-samples').replaceChildren(...samples.map((task) => taskRow(task, taskDisplay() === 'two')));
}
$('settings-task-samples').inert = true;
$('settings-task-display').onchange = (event) => {
  localStorage.setItem('taskDisplay', event.target.value);
  drawTaskSamples();
  drawSubagents(infoTasks, infoCommands);
};
$('settings-handoff-history').onchange = (event) => {
  localStorage.setItem('handoffHistory', event.target.value);
  $('settings-live-row').hidden = event.target.value !== 'compact';
  redrawLive();
};
$('settings-live').onchange = (event) => {
  localStorage.setItem('liveCompact', String(event.target.checked));
  redrawLive();
};
// A change in Settings gives every chat a fresh try, also one whose log failed before.
function redrawLive() {
  for (const chat of chats.values()) {
    chat.liveFailed = false;
    chat.liveCursor = undefined;
    drawLive(chat);
  }
}
$('settings-group-click').onchange = (event) => localStorage.setItem('groupClickOpens', event.target.value);
$('info-panel').dataset.detail = detailsLevel();
$('settings-details-level').onchange = (event) => {
  localStorage.setItem('detailsLevel', event.target.value);
  $('info-panel').dataset.detail = detailsLevel();
};

// Frugale plugin settings. Each one sits in its own Settings section with a Frugale tag, and one cached list feeds every row.
const API_KEYS_BACKUP = 'api_keys_backup';
const NOTICES_GLOBAL = 'notices.global';
const PROTECT_TESTS = 'protect_tests';
const FRUGAL_STYLES = ['ask', 'always', 'never'];
// The rows the Deck draws itself, with what each expects. Without a list (plugin missing or too old) they stay, disabled, with a hint.
const FRUGAL_ROWS = [
  { key: 'projects.root', type: 'path', panel: 'new' },
  { key: 'handoff.tokens', type: 'number', panel: 'handoff', min: 50000, step: 50000 },
  { key: 'handoff_wait_tasks', type: 'bool', panel: 'handoff' },
  { key: 'commits.style', type: 'choice', panel: 'frugal', options: FRUGAL_STYLES },
  { key: 'humanizer', type: 'choice', panel: 'frugal', options: FRUGAL_STYLES },
  { key: 'ui.engine', type: 'choice', panel: 'frugal', options: ['frugale', 'taste', 'both'] },
  { key: 'ui.variants', type: 'number', panel: 'frugal', min: 1, max: 4, step: 1 },
  { key: 'heads_up', type: 'bool', panel: 'frugal' },
];
// Plugin keys the Deck already draws somewhere else. Any other Deck-visible key gets a generic row at the end of the Frugale panel.
const FRUGAL_HANDLED = [...FRUGAL_ROWS.map((spec) => spec.key), API_KEYS_BACKUP, NOTICES_GLOBAL, PROTECT_TESTS, 'performance.mode', 'delegation.order_mode', 'delegation.training'];
const frugalFallbackRows = new Map();
let frugalSettingsData = null;
let frugalSettingsLoading = false;
let frugalSettingsRevision = 0;
let frugalSettingsError = '';
// protect_tests is per project: its value is read in the selected project's folder.
let frugalProject = '';
let frugalProtect = { folder: '', value: undefined };
let frugalProtectRevision = 0;
const frugalSaving = new Set();
const frugalRowErrors = new Map();
const frugalViews = new Map();

function fillSelect(select, options) {
  const button = node('button');
  button.type = 'button';
  button.append(node('selectedcontent'));
  select.replaceChildren(button, ...options.map((opt) => {
    const option = new Option('', opt.value);
    if (opt.hint) {
      const label = node('span', 'opt', opt.label);
      label.append(node('small', '', opt.hint));
      option.append(label);
    } else option.textContent = opt.label;
    return option;
  }));
}

// A Deck locale key, or '' when the Deck has none, so the plugin's own text can take over.
const frugalKnown = (key) => {
  const text = t(key);
  return text === key ? '' : text;
};

function frugalTag(tip) {
  const tag = node('span', 'ftag');
  tag.tabIndex = 0;
  tag.setAttribute('role', 'note');
  tag.setAttribute('aria-label', t(tip));
  tag.dataset.tip = t(tip);
  const mark = icon('logo');
  mark.classList.add('icon--sm');
  tag.append(mark);
  return tag;
}

function frugalState(key, item) {
  const error = frugalRowErrors.get(key) || frugalSettingsError;
  let message = error;
  // Reading the list adds no line: the rows keep their size and show as busy, so nothing moves when the values arrive.
  const loading = !message && !item && frugalSettingsLoading;
  if (!message && !item && !loading) {
    message = t(frugalSettingsData?.reason === 'not-installed'
      ? 'settings.frugal.not-installed'
      : 'settings.frugal.update-required');
  }
  return { message, loading, bad: Boolean(error), retry: Boolean(frugalSettingsError), disabled: !item || frugalSaving.has(key) || Boolean(frugalSettingsError) };
}

function paintFrugalState(panel, state) {
  panel.classList.toggle('row__warn--bad', state.bad);
  panel.querySelector('[role="status"]').classList.toggle('row__hint', !state.bad);
  drawState(panel, state.message, state.retry);
  const row = panel.closest('.row');
  if (!row) return;
  // A row with a tip of its own keeps it.
  if (state.loading) {
    row.setAttribute('aria-busy', 'true');
    if (!row.dataset.tip) {
      row.dataset.tip = t('settings.frugal.loading');
      row.dataset.loadingTip = '';
    }
  } else if (row.hasAttribute('aria-busy')) {
    row.removeAttribute('aria-busy');
    if ('loadingTip' in row.dataset) delete row.dataset.tip;
    delete row.dataset.loadingTip;
  }
}

function retryFrugalSettings() {
  frugalRowErrors.clear();
  loadFrugalSettings();
}

// The line under a row where a failure, loading or a missing plugin shows, as under the API keys row.
function frugalStateLine() {
  const state = node('div', 'row__warn');
  const message = node('span');
  message.setAttribute('role', 'status');
  const retry = node('button', 'btn', t('common.retry'));
  retry.type = 'button';
  retry.hidden = true;
  retry.onclick = retryFrugalSettings;
  state.append(message, retry);
  state.hidden = true;
  return state;
}

function frugalView(key, type, state, draw) {
  frugalViews.set(key, {
    type,
    draw(item) {
      const current = frugalState(key, item);
      draw(item, current);
      paintFrugalState(state, current);
    },
  });
}

function drawFrugalRows() {
  for (const [key, { type, draw }] of frugalViews) draw(frugalItem(frugalSettingsData, key, type));
  drawHandoffAutoHint();
  for (const chat of chats.values()) checkCap(chat);
  if (projectsVisible()) {
    renderProjectSettings();
    if (projectMainFolder() !== projectFolder) refreshProjectSessions();
  }
}

function drawHandoffAutoHint() {
  const tokens = handoffTokens();
  const hint = $('settings-handoff-auto-hint');
  const text = t('settings.handoff.auto.hint', { tokens: compact.format(tokens) });
  if (hint.textContent !== text) hint.textContent = text;
}

function frugalSwitch(id, hintId) {
  const input = node('input', 'switch');
  input.id = id;
  input.type = 'checkbox';
  input.role = 'switch';
  input.disabled = true;
  if (hintId) input.setAttribute('aria-describedby', hintId);
  return input;
}

// The label with its Frugale tag, the hint, the control area and the state line.
function frugalRowShell(key, id, labelled, item = { key }) {
  const { label, help } = itemText(item, currentLanguage(), frugalKnown);
  const row = node('div', 'row');
  row.dataset.frugal = key;
  const text = node('div', 'row__text');
  const title = node(labelled ? 'label' : 'span', 'row__label', label);
  if (labelled) title.htmlFor = id;
  title.append(frugalTag('settings.frugal.tip.item'));
  const hint = node('p', 'row__hint', help);
  hint.id = `${id}-hint`;
  text.append(title, hint);
  const ctl = node('div', 'row__ctl');
  const state = frugalStateLine();
  row.append(text, ctl, state);
  return { row, ctl, state, hintId: hint.id };
}

const frugalPanelRows = (panel) => settingsBody.querySelector(`[data-subp="${panel}"] .group__rows`);

function buildFrugalRow(spec) {
  const { key, type } = spec;
  const id = `frugal-setting-${key.replace(/[^a-zA-Z0-9_-]/g, '_')}`;
  const { row, ctl, state, hintId } = frugalRowShell(key, id, type !== 'path', spec.item);
  const lang = currentLanguage();
  const busy = () => frugalSaving.has(key);
  let draw;
  if (type === 'bool') {
    const input = frugalSwitch(id, hintId);
    input.onchange = () => saveFrugalSetting(key, serializeFrugalValue('bool', input.checked));
    ctl.append(input);
    draw = (item, current) => {
      if (!busy()) input.checked = Boolean(item?.value);
      input.disabled = current.disabled;
    };
  } else if (type === 'choice') {
    const select = node('select');
    select.id = id;
    select.setAttribute('aria-describedby', hintId);
    select.disabled = true;
    select.onchange = () => saveFrugalSetting(key, select.value);
    ctl.append(select);
    let signature;
    draw = (item, current) => {
      const options = (item?.options ?? spec.options).map((option) => optionEntry(option, lang, frugalKnown, key));
      const next = JSON.stringify(options);
      if (next !== signature) {
        signature = next;
        fillSelect(select, options);
      }
      if (!busy()) select.value = String(item?.value ?? options[0]?.value ?? '');
      select.disabled = current.disabled;
    };
  } else if (type === 'number') {
    const field = node('label', 'field field--wide');
    const input = node('input');
    input.id = id;
    input.type = 'number';
    const bounds = (item) => {
      input.min = String(item?.min ?? spec.min ?? '');
      input.max = String(item?.max ?? spec.max ?? '');
      input.step = String(item?.step ?? spec.step ?? 1);
    };
    bounds();
    // A value outside a bounded range stays in the field, marked, with the range under the row.
    let invalid = false;
    input.disabled = true;
    input.setAttribute('aria-describedby', hintId);
    input.onchange = () => {
      const value = Number(input.value);
      const refused = !input.value || !Number.isInteger(value) || (input.min !== '' && value < Number(input.min)) || (input.max !== '' && value > Number(input.max));
      invalid = refused && input.min !== '' && input.max !== '';
      input.setAttribute('aria-invalid', String(invalid));
      frugalRowErrors.delete(key);
      if (invalid) frugalRowErrors.set(key, t('settings.frugal.range', { min: input.min, max: input.max }));
      // Without a range to explain, anything the plugin would refuse just goes back to the saved value.
      if (refused) drawFrugalRows();
      else saveFrugalSetting(key, serializeFrugalValue('number', value));
    };
    const step = node('span', 'step');
    const buttons = [['-1', 'minus', 'settings.field.decrease'], ['1', 'plus', 'settings.field.increase']].map(([delta, iconName, i18nKey]) => {
      const btn = node('button');
      btn.type = 'button';
      btn.tabIndex = -1;
      btn.dataset.step = delta;
      btn.disabled = true;
      btn.setAttribute('aria-label', t(i18nKey));
      btn.append(icon(iconName));
      btn.firstChild.classList.add('icon--sm');
      btn.onclick = () => {
        if (input.disabled) return;
        if (delta === '1') input.stepUp();
        else input.stepDown();
        input.dispatchEvent(new Event('change', { bubbles: true }));
      };
      return btn;
    });
    step.append(...buttons);
    field.append(input, step);
    ctl.append(field);
    draw = (item, current) => {
      bounds(item);
      if (invalid && !frugalRowErrors.has(key)) {
        invalid = false;
        input.setAttribute('aria-invalid', 'false');
      }
      if (!busy() && !invalid) input.value = item?.value ?? spec.min ?? '';
      input.disabled = current.disabled;
      for (const btn of buttons) btn.disabled = current.disabled;
    };
  } else {
    const status = node('span', 'status');
    status.setAttribute('aria-live', 'polite');
    const path = node('span', 'path');
    const change = node('button', 'btn', t('settings.frugal.change'));
    change.type = 'button';
    change.disabled = true;
    change.onclick = async () => {
      const picked = await deck.pickFolder();
      if (picked && key === 'projects.root') {
        const value = cleanPath(picked);
        if (value !== projectMainFolder()) await runProjectAction(() => changeMainFolder(value));
        return;
      }
      if (!picked || !await saveFrugalSetting(key, picked)) return;
      status.textContent = t('common.saved');
      setTimeout(() => { status.textContent = ''; }, 2000);
    };
    ctl.append(status, path, change);
    draw = (item, current) => {
      path.textContent = item?.value ?? '';
      if (item?.value) path.dataset.tip = item.value;
      else delete path.dataset.tip;
      change.disabled = current.disabled;
    };
  }
  frugalView(key, type, state, draw);
  frugalPanelRows(spec.panel).append(row);
  return row;
}

// Rows for plugin settings this Deck does not know, rebuilt only when the plugin's description of one changes.
function syncFrugalFallbackRows() {
  const specs = fallbackFrugalRows(frugalSettingsData, FRUGAL_HANDLED);
  const signature = ({ value, ...described }) => JSON.stringify(described);
  for (const [key, { row, described }] of frugalFallbackRows) {
    if (specs.some((spec) => spec.key === key && signature(spec.item) === described)) continue;
    row.remove();
    frugalViews.delete(key);
    frugalFallbackRows.delete(key);
  }
  for (const spec of specs) {
    const row = frugalFallbackRows.get(spec.key)?.row ?? buildFrugalRow(spec);
    frugalFallbackRows.set(spec.key, { row, described: signature(spec.item) });
  }
}

// Project folders the Deck knows: the chats open now (the active one first), then the chats it has indexed.
function frugalFolders() {
  const open = [...chats.values()].sort((a, b) => (b.id === activeId) - (a.id === activeId)).map((chat) => chat.cwd);
  return projectFolders([...open, ...(currentIndex?.sessions ?? []).map((session) => session.cwd)]);
}

function ensureFrugalProject(folders) {
  if (!folders.includes(frugalProject)) frugalProject = folders[0] ?? '';
}

async function loadFrugalProtect() {
  const folder = frugalProject;
  const revision = ++frugalProtectRevision;
  if (frugalProtect.folder !== folder) frugalProtect = { folder, value: undefined };
  if (!folder || frugalSettingsData?.supported === false) return drawFrugalRows();
  try {
    const item = frugalItem(await deck.frugalSettingsList(folder), PROTECT_TESTS, 'bool');
    if (revision !== frugalProtectRevision) return;
    frugalProtect.value = item?.value;
    frugalRowErrors.delete(PROTECT_TESTS);
  } catch (error) {
    if (revision !== frugalProtectRevision) return;
    frugalProtect.value = undefined;
    frugalRowErrors.set(PROTECT_TESTS, String(error));
  }
  drawFrugalRows();
}

function buildProtectRow() {
  const id = `frugal-setting-${PROTECT_TESTS}`;
  const { row, ctl, state, hintId } = frugalRowShell(PROTECT_TESTS, id, true);
  const select = node('select', 'sel-proj');
  select.setAttribute('aria-label', t('settings.frugal.project'));
  select.disabled = true;
  select.onchange = () => {
    frugalProject = select.value;
    loadFrugalProtect();
  };
  const input = frugalSwitch(id, hintId);
  input.onchange = () => saveFrugalSetting(PROTECT_TESTS, serializeFrugalValue('bool', input.checked), frugalProject);
  ctl.append(select, input);
  let signature;
  frugalView(PROTECT_TESTS, 'bool', state, (item, current) => {
    const folders = frugalFolders();
    ensureFrugalProject(folders);
    const next = folders.join('\n');
    if (next !== signature) {
      signature = next;
      fillSelect(select, folders.map((folder) => ({ value: folder, label: projectName(folder), hint: folder })));
    }
    select.value = frugalProject;
    const known = frugalProtect.folder === frugalProject && typeof frugalProtect.value === 'boolean';
    if (item && frugalProject && !frugalRowErrors.has(PROTECT_TESTS) && frugalProtect.folder !== frugalProject) queueMicrotask(loadFrugalProtect);
    if (!frugalSaving.has(PROTECT_TESTS)) input.checked = known && frugalProtect.value;
    if (item && !current.message) {
      if (!folders.length) current.message = t('settings.frugal.project.none');
      else if (!known) current.loading = true;
    }
    select.disabled = !item || Boolean(frugalSettingsError) || !folders.length;
    input.disabled = current.disabled || !folders.length || !known;
  });
  frugalPanelRows('frugal').append(row);
}

// Providers > Usage already has the API keys row; the Deck's own Sign-in notices row reads and writes notices.global.
function adoptApiKeysBackup() {
  const input = $('settings-api-keys-backup');
  const state = $('settings-api-keys-backup-state');
  input.onchange = () => saveFrugalSetting(API_KEYS_BACKUP, serializeFrugalValue('bool', input.checked));
  state.querySelector('button').onclick = retryFrugalSettings;
  frugalView(API_KEYS_BACKUP, 'bool', state, (item, current) => {
    if (!frugalSaving.has(API_KEYS_BACKUP)) input.checked = item?.value ?? false;
    input.disabled = current.disabled;
  });
}

function adoptSignInNotices() {
  const input = $('settings-topbar-notices');
  const state = frugalStateLine();
  input.labels[0].append(frugalTag('settings.frugal.tip.item'));
  input.closest('.row').append(state);
  input.onchange = () => saveFrugalSetting(NOTICES_GLOBAL, serializeFrugalValue('bool', input.checked));
  frugalView(NOTICES_GLOBAL, 'bool', state, (item, current) => {
    if (!frugalSaving.has(NOTICES_GLOBAL)) input.checked = item ? item.value : topBarOn('notices');
    input.disabled = current.disabled;
  });
}

// The top bar's sign-in button follows the plugin's value, kept where the Deck reads it before the list loads.
function syncNoticesMirror() {
  const item = frugalItem(frugalSettingsData, NOTICES_GLOBAL, 'bool');
  if (!item || localStorage.getItem('topBar.notices') === String(item.value)) return;
  localStorage.setItem('topBar.notices', item.value);
  drawTopBar();
}

async function loadFrugalSettings() {
  const revision = ++frugalSettingsRevision;
  frugalSettingsLoading = true;
  frugalSettingsError = '';
  drawFrugalRows();
  try {
    const data = await deck.frugalSettingsList();
    if (revision !== frugalSettingsRevision) return;
    frugalSettingsData = data;
    syncFrugalFallbackRows();
    syncNoticesMirror();
  } catch (error) {
    if (revision !== frugalSettingsRevision) return;
    frugalSettingsError = String(error);
  }
  frugalSettingsLoading = false;
  drawFrugalRows();
  if (!frugalSettingsError) loadFrugalProtect();
}

// Saves one setting (protect_tests in its project's folder). A failure leaves the cached value, so the control goes back, and shows under the row.
async function saveFrugalSetting(key, value, folder = null) {
  if (frugalSaving.has(key)) return false;
  frugalRowErrors.delete(key);
  frugalSaving.add(key);
  drawFrugalRows();
  let saved = false;
  try {
    await deck.frugalSettingsSet(key, value, folder);
    saved = true;
    if (key === PROTECT_TESTS) {
      if (folder === frugalProtect.folder) frugalProtect.value = value === 'true';
    } else {
      const item = deckFrugalItems(frugalSettingsData).find((each) => each.key === key);
      if (item) item.value = parseFrugalValue(item.type, value);
    }
  } catch (error) {
    frugalRowErrors.set(key, String(error));
  }
  frugalSaving.delete(key);
  syncNoticesMirror();
  await loadFrugalSettings();
  return saved;
}

for (const spec of FRUGAL_ROWS) buildFrugalRow(spec);
drawHandoffAutoHint();
buildProtectRow();
adoptApiKeysBackup();
adoptSignInNotices();
$('perf-mode-label').append(t('settings.frugal.item.performance.mode.label'), frugalTag('settings.frugal.tip.item'));
$('settings-head-tag').append(frugalTag('settings.frugal.tip.group'));

function syncHandoffDelay() {
  for (const control of $('settings-handoff-delay').closest('.field').querySelectorAll('input, button')) {
    control.disabled = !handoffAuto();
  }
}
$('settings-handoff-auto').onchange = (event) => {
  localStorage.setItem('handoffAuto', event.target.checked);
  syncHandoffDelay();
};
$('settings-handoff-delay').onchange = (event) => {
  const value = Number(event.target.value);
  if (event.target.value === '' || !Number.isInteger(value) || value < 0 || value > 600) {
    event.target.value = handoffDelay();
    return;
  }
  localStorage.setItem('handoffDelay', value);
};
$('settings-handoff-note').onchange = (event) => {
  localStorage.setItem('handoffNote', event.target.checked);
  drawHandoff();
};
$('settings-confirm-close').onchange = (event) => setConfirmsClose(event.target.checked);
$('settings-bypass').onchange = async (event) => {
  if (event.target.checked) {
    event.target.checked = false; // Stays off until the warning is accepted.
    if (!await askBypass()) return;
    event.target.checked = true;
  }
  setBypass(event.target.checked);
  if (!event.target.checked) localStorage.removeItem(BOTH_ACCEPTED);
  for (const chat of chats.values()) drawChat(chat);
};
// A folder ({ folder }), or a sidebar group or workspace ({ group | workspace, folder }) whose servers go off on top of each chat's folder.
// Only connected servers and the ones turned off are listed; the rest wait in the Add menu.
let mcpScope = null;
let mcpShown = null;
// Saves queue on one promise, so quick toggles land in order.
let mcpSaving = Promise.resolve();
// `claude mcp list` health-checks every server, so a list stays cached and shows at once; a fresh one replaces it while untouched.
const mcpCache = new Map();
const mcpKey = (scope) => JSON.stringify([scope.global, scope.folder, scope.group, scope.workspace]);
// From Claude Code's MCP docs and `claude mcp add --help` (2026-11-15). A server whose name already appears is left out.
const MCP_RECOMMENDED = [
  { name: 'notion', transport: 'http', target: 'https://mcp.notion.com/mcp' },
  { name: 'linear', transport: 'http', target: 'https://mcp.linear.app/mcp' },
  { name: 'sentry', transport: 'http', target: 'https://mcp.sentry.dev/mcp' },
  { name: 'asana', transport: 'sse', target: 'https://mcp.asana.com/sse' },
];

// The last good listing of each scope stays after the 30 s cache lapses or a change clears it: it shows at once and a fresh one replaces it.
// The global one also survives a restart.
const mcpLast = new Map();
const MCP_STORED = 'mcpGlobalList';

function fetchMcp(scope, maxAge) {
  const key = mcpKey(scope);
  const known = mcpCache.get(key);
  if (known && Date.now() - known.at < maxAge) return known.pending;
  const pending = deck.mcpList(scope).catch((error) => ({ error: String(error) }));
  mcpCache.set(key, { pending, at: Date.now() });
  pending.then((result) => {
    if (result?.error) {
      if (mcpCache.get(key)?.pending === pending) mcpCache.delete(key);
      return;
    }
    mcpRemember(scope, result);
  });
  return pending;
}

function mcpRemember(scope, result) {
  mcpLast.set(mcpKey(scope), result);
  if (!scope.global) return;
  try { localStorage.setItem(MCP_STORED, JSON.stringify(result)); } catch { /* the stored copy is only a head start */ }
}

function mcpKnown(scope) {
  const last = mcpLast.get(mcpKey(scope));
  if (last || !scope.global) return last ?? null;
  try {
    const stored = JSON.parse(localStorage.getItem(MCP_STORED));
    return Array.isArray(stored?.items) ? stored : null;
  } catch { return null; }
}

// Checked means on in the chats this dialog applies to.
// A server's name as rows show it: without the plugin: or claude.ai prefix, which the row names as its source.
const mcpLabel = (name) => name.replace(/^plugin:[^:]+:/, '').replace(/^claude\.ai /, '');
const mcpSource = (name) => name.match(/^plugin:([^:]+):/)?.[1] ?? (/^claude\.ai /.test(name) ? 'claude.ai' : '');

function mcpEntry(name, badge, full = name) {
  const item = node('div', 'ent ent--plain');
  const text = node('div', 'ent__text');
  const title = node('span', 'ent__name');
  const label = node('span', '', name);
  if (full !== name) label.dataset.tip = full;
  title.append(label);
  if (badge) title.append(node('span', 'badge badge--muted', badge));
  const sub = node('span', 'ent__sub');
  const controls = node('div', 'ent__ctl');
  text.append(title, sub);
  item.append(text, controls);
  return { item, sub, controls };
}

function mcpRow(row) {
  const name = mcpLabel(row.name);
  const { item, sub, controls } = mcpEntry(name, row.badge, row.name);
  const input = node('input', 'switch');
  input.type = 'checkbox';
  input.setAttribute('role', 'switch');
  input.setAttribute('aria-label', name);
  input.checked = row.checked;
  input.dataset.name = row.name;
  if (row.deck) input.dataset.deck = '1';
  const frugal = isFrugalServer(row.name);
  const status = row.status ? node('span', '', row.status) : null;
  if (status) {
    status.dataset.tip = row.title ?? row.status;
    sub.append(status);
  }
  if (frugal) sub.append(`· ${t('mcp.frugal.about')}`);
  else if (row.note) sub.append(`· ${row.note}`);
  if (row.path) {
    const path = node('span', 'path', row.path);
    path.dataset.tip = row.path;
    sub.append('·', path);
  }
  let signIn = null;
  if (row.signIn) {
    signIn = node('button', row.signInAccent ? 'btn btn--accent' : 'btn', row.signIn);
    signIn.type = 'button';
    signIn.dataset.tip = row.signInOn.length ? t('mcp.sign-in.accounts-tip', { accounts: row.signInOn.join(', ') }) : t('mcp.sign-in.shared-tip');
    signIn.onclick = () => openMcpLogin(row);
    controls.append(signIn);
  }
  let access = null;
  if (row.access) {
    const state = access = accessState(row);
    mcpAccess.set(row.name, state);
    const label = t('mcp.access.title', { name });
    state.select = mcpScope.global ? mcpSegment(state, input, label) : accessSelect(state, label);
    state.button = state.select;
    controls.append(state.select);
    // The delegate kinds and the move to the Deck have no room in the row; this opens them.
    if (mcpScope.global || state.kinds || row.import || row.everywhere) {
      const more = node('button', 'btn btn--icon btn--ghost');
      more.type = 'button';
      more.setAttribute('aria-haspopup', 'dialog');
      more.setAttribute('aria-label', t('mcp.access.kinds-tip'));
      more.dataset.tip = row.delegable ? t('mcp.access.kinds-tip') : t('mcp.access.chat-tip');
      more.append(icon('settings'));
      more.onclick = () => openAccess(state);
      state.button = more;
      controls.append(more);
    }
  }
  // Frugale's own servers are always on: the Deck delegates through them.
  if (frugal) {
    input.checked = input.disabled = input.hidden = true;
    item.dataset.tip = t('mcp.frugal.always-tip');
    const locked = node('span', 'status lockd');
    locked.innerHTML = '<svg class="icon icon--sm" aria-hidden="true"><use href="#i-lock"/></svg>';
    locked.append(t('mcp.frugal.always'));
    controls.append(locked);
  }
  controls.append(input);
  if (mcpScope.global && !frugal && row.name.startsWith('plugin:')) {
    const button = node('button', 'btn btn--ghost', t('mcp.plugin.view'));
    button.type = 'button';
    button.onclick = () => {
      pluginJump = row.source;
      openExtensions('plugins');
    };
    controls.append(button);
  }
  if (row.removable) {
    const button = node('button', 'btn btn--icon btn--ghost');
    button.type = 'button';
    button.append(icon('trash'));
    button.setAttribute('aria-label', t('prompt.remove-file', { name }));
    button.dataset.tip = row.deck
      ? t('mcp.remove.deck-tip')
      : t('mcp.remove.accounts-tip', { accounts: row.accounts.join(', ') });
    button.onclick = () => removeMcp(row, button);
    controls.append(button);
  }
  // An off server waits: its access is disabled, and a Deck server says Off and hides Sign in. A toggle or a reverted save ('input') syncs it.
  const sync = () => {
    if (access) {
      if (mcpScope.global) drawAccessButton(access);
      else access.select.disabled = !input.checked;
    }
    if (!row.deck) return;
    if (signIn) signIn.hidden = !input.checked;
    if (!status) return;
    const tone = input.checked ? row.tone : 'off';
    status.className = tone ? `dot dot--${tone}` : 'dot';
    status.textContent = input.checked ? row.status : t('mcp.status.off');
  };
  if (status) status.className = row.tone ? `dot dot--${row.tone}` : 'dot';
  input.addEventListener('input', sync);
  sync();
  return item;
}

const MCP_KINDS = { claude: 'Claude', codex: 'Codex', grok: 'Grok', opencode: 'OpenCode' };
const MCP_MODES = { checked: t('mcp.access.label'), auto: t('mcp.access.auto.label'), delegates: t('mcp.access.delegates.label') };
// Per server: the accounts whose chats load it, its chat mode and the delegate kinds that may use it. The Access dialog edits and saves it.
const mcpAccess = new Map();

function accessState(row) {
  const ids = row.deck ? accountState.accounts.map((account) => account.id) : row.accountIds ?? [];
  const mode = (mcpShown.delegateOnly ?? []).includes(row.name) ? 'delegates' : (mcpShown.auto ?? []).includes(row.name) ? 'auto' : 'checked';
  const kinds = row.delegable ? ((mcpShown.noDelegate ?? []).includes(row.name) ? [] : mcpShown.kinds?.[row.name] ?? Object.keys(MCP_KINDS)) : null;
  return { row, ids, off: new Set((mcpShown.accountsOff?.[row.name] ?? []).filter((id) => ids.includes(id))), mode, kinds, button: null };
}

// The select shows the mode; changing it saves at once, and a failed save puts the previous choice back.
function accessSelect(state, label) {
  const select = document.createElement('select');
  select.setAttribute('aria-label', label);
  const shown = document.createElement('button');
  shown.append(document.createElement('selectedcontent'));
  select.append(shown);
  for (const mode of ['checked', 'auto', 'delegates']) {
    const option = new Option('', mode);
    const body = node('span', 'opt', t(`mcp.access.${mode}.label`));
    body.append(node('small', '', t(`mcp.access.${mode}.hint`)));
    option.append(body);
    select.append(option);
  }
  select.value = state.mode;
  select.onchange = () => {
    const previous = state.mode;
    const next = select.value;
    state.mode = next;
    saveMcp('mcp-error', () => {
      if (state.mode !== next) return;
      state.mode = select.value = previous;
    });
  };
  return select;
}

function extensionSegment(name, label, choices, selected) {
  const group = node('div', 'seg seg--on');
  group.setAttribute('role', 'radiogroup');
  group.setAttribute('aria-label', label);
  for (const [value, key] of choices) {
    const choice = node('label');
    choice.dataset.s = value === 'checked' ? 'on' : value;
    const radio = node('input');
    radio.type = 'radio';
    radio.name = name;
    radio.value = value;
    radio.checked = value === selected;
    choice.append(radio, t(key));
    group.append(choice);
  }
  return group;
}

const EXT_ACTIVE = ['on', 'plugins.state.on'];
const EXT_OFF = ['off', 'settings.voice.input.off'];

function mcpSegment(state, enabled, label) {
  const group = extensionSegment(`mcp-mode-${state.row.name}`, label,
    [['checked', EXT_ACTIVE[1]], ['delegates', 'mcp.access.delegates.label'], EXT_OFF]);
  enabled.hidden = true;
  group.onchange = ({ target }) => {
    const previous = { mode: state.mode, checked: enabled.checked };
    const next = { mode: target.value === 'off' ? state.mode : target.value, checked: target.value !== 'off' };
    state.mode = next.mode;
    enabled.checked = next.checked;
    enabled.dispatchEvent(new Event('input'));
    saveMcp('mcp-error', () => {
      if (state.mode !== next.mode || enabled.checked !== next.checked) return;
      state.mode = previous.mode;
      enabled.checked = previous.checked;
      enabled.dispatchEvent(new Event('input'));
    });
  };
  state.enabled = enabled;
  return group;
}

function drawAccessButton(state) {
  if (!state.enabled) {
    state.select.value = state.mode;
    return;
  }
  const mode = state.mode === 'delegates' ? 'delegates' : 'checked';
  const value = state.enabled.checked ? mode : 'off';
  state.select.querySelector(`[value="${value}"]`).checked = true;
  // Auto remains editable from the access dialog and is shown on the selected option.
  state.select.querySelector('[value="checked"]').parentElement.lastChild.textContent = t(state.mode === 'auto' ? 'mcp.access.auto.label' : 'plugins.state.on');
}

function openAccess(state) {
  const { row } = state;
  const dialog = $('mcp-access-dialog');
  $('mcp-access-title').textContent = t('mcp.access.title', { name: row.name });
  const box = (text, checked, value) => {
    const label = node('label', 'organize__check');
    const input = document.createElement('input');
    input.type = 'checkbox';
    input.checked = checked;
    input.value = value;
    label.append(input, text);
    return label;
  };
  const kinds = $('mcp-access-kinds');
  kinds.hidden = !state.kinds;
  kinds.querySelector('.access__list').replaceChildren(...Object.entries(MCP_KINDS).map(([kind, label]) => box(label, Boolean(state.kinds?.includes(kind)), kind)));
  const sync = () => {
    for (const radio of dialog.querySelectorAll('[name="mcp-access-mode"]')) radio.checked = radio.value === state.mode;
    for (const input of kinds.querySelectorAll('input')) input.checked = Boolean(state.kinds?.includes(input.value));
  };
  sync();
  // Moving a server to the Deck lets every account and delegate run it.
  const move = $('mcp-access-move');
  move.replaceChildren();
  if (row.import || row.everywhere) {
    const button = node('button', 'btn', row.import ? t('mcp.add.submit.label') : t('mcp.access.use-everywhere'));
    button.type = 'button';
    button.onclick = () => {
      dialog.close();
      if (row.import) showMcpForm(row.import);
      else useEverywhere(row, state.button);
    };
    move.append(node('span', 'access__legend', t('mcp.access.every-account')), node('p', 'settings__hint', row.import
      ? t('mcp.access.import-hint', { accounts: row.accounts.join(', ') })
      : t('mcp.access.move-hint', { target: row.everywhere.target })), button);
  }
  showStatus('mcp-access-status', '');
  // Each change saves at once; a failed save puts the previous choice back.
  const onchange = dialog.onchange = () => {
    const previous = { mode: state.mode, kinds: state.kinds };
    state.mode = dialog.querySelector('[name="mcp-access-mode"]:checked')?.value ?? 'checked';
    if (state.kinds) state.kinds = [...kinds.querySelectorAll('input:checked')].map((input) => input.value);
    const next = { mode: state.mode, kinds: state.kinds };
    drawAccessButton(state);
    saveMcp('mcp-access-status', () => {
      if (state.mode !== next.mode || state.kinds !== next.kinds) return;
      Object.assign(state, previous);
      drawAccessButton(state);
      if (dialog.open && dialog.onchange === onchange) sync();
    });
  };
  dialog.showModal();
}

// A claude.ai connector lives in one Claude account; its URL as a Deck server reaches every account and delegate, and replaces the connector in chats.
async function useEverywhere(row, button) {
  button.disabled = true;
  const { name, transport, target } = row.everywhere;
  const message = $('mcp-error');
  message.hidden = false;
  const added = await deck.mcpAdd({ name, transport, target }).catch((error) => ({ error: String(error) }));
  // On everywhere the connector was on; chats deny the connector by name while its copy loads.
  const global = mcpShown.global ?? [];
  const result = added?.error || !global.includes(row.name) ? added : await deck.mcpSet({ global: true }, [], [...global, name]).catch((error) => ({ error: String(error) }));
  if (result?.error) {
    message.textContent = result.error;
    button.disabled = false;
    return;
  }
  message.textContent = t('mcp.access.moved', { previous: row.name, name });
  refreshMcp();
}

// Unlike its checkbox, which applies to this folder, group or workspace, removing reaches every folder and delegated work.
async function removeMcp(row, button) {
  const text = row.deck ? t('mcp.remove.deck-text') : t('mcp.remove.account-text', { accounts: row.accounts.join(', ') });
  if (!await askConfirm(t('organize.remove.title', { name: row.name }), text, t('common.remove'), true)) return;
  button.disabled = true;
  const result = await deck.mcpRemove(row.name, Boolean(row.deck), mcpScope).catch((error) => ({ error: String(error) }));
  const message = $('mcp-error');
  message.hidden = false;
  if (result?.error) {
    message.textContent = result.error;
    button.disabled = false;
    return;
  }
  message.textContent = t('mcp.remove.done', { name: row.name });
  button.closest('.ent').remove();
  mcpAccess.delete(row.name);
  refreshMcp();
}

// After a change outside the checkboxes: a fresh list once queued saves land, drawn unless another save started meanwhile.
function refreshMcp() {
  mcpCache.clear();
  const scope = mcpScope;
  const saving = mcpSaving;
  if (scope && mcpOpen()) saving.then(() => fetchMcp(scope, 0)).then((result) => { if (mcpScope === scope && mcpSaving === saving && mcpOpen()) drawMcp(result); });
}

// A Deck server signs in through the store by default. Account servers use the account that provides them.
let mcpLogin = null;

function openMcpLogin(row, folder = null, done = null) {
  const accounts = accountState.accounts.filter((account) => account.signedIn);
  const fallback = accounts.find((account) => account.id === chats.get(activeId)?.account) ?? accounts[0];
  const select = $('mcp-login-account');
  select.replaceChildren(...accounts.map((account) => new Option(account.name, account.id)));
  if (row.deck) select.prepend(new Option(t('mcp-login.all-accounts'), ':store'));
  select.value = row.deck ? ':store' : (accounts.find((account) => row.signInOn.includes(account.name)) ?? fallback)?.id ?? '';
  $('mcp-login-title').textContent = t('account.sign-in.folder', { name: row.name });
  $('mcp-login').showModal();
  mcpLogin = { row, folder, done };
  startMcpLogin();
}

async function startMcpLogin() {
  const { row, folder: chatFolder, done } = mcpLogin;
  stopMcpLogin();
  const term = new Terminal(termOptions());
  const fit = new FitAddon();
  term.loadAddon(fit);
  $('mcp-login-term').replaceChildren();
  term.open($('mcp-login-term'));
  zoomMouse(term);
  fit.fit();
  const id = crypto.randomUUID();
  mcpLogin = { id, row, term, fit, folder: chatFolder, done };
  term.onData((data) => deck.input(id, data));
  term.focus();
  const account = $('mcp-login-account').value;
  if (!account) return term.write(t('mcp-login.no-account'));
  // The home folder asks for trust on every run, so a global sign-in runs in the default chat folder.
  const folder = chatFolder ?? (mcpScope?.global ? await deck.defaultFolder().catch(() => null) : mcpScope?.folder ?? null);
  if (mcpLogin?.id !== id) return;
  const result = await deck.mcpLogin({ id, cols: term.cols, rows: term.rows, accountId: account === ':store' ? 'store' : account, useAccount: account === 'store', folder, deckServer: row.deck ? row.name : null })
    .catch((error) => ({ error: String(error) }));
  if (result?.error && mcpLogin?.id === id) term.write(result.error);
}

function stopMcpLogin() {
  if (!mcpLogin?.id) return;
  deck.kill(mcpLogin.id);
  mcpLogin.term.dispose();
  mcpLogin.id = null;
}

function closeMcpLogin() {
  stopMcpLogin();
  const done = mcpLogin?.done;
  mcpLogin = null;
  $('mcp-login').close();
  refreshMcp();
  done?.();
}

deck.onData((id, data) => { if (mcpLogin?.id === id) mcpLogin.term.write(data); });
// Leaving Claude Code closes the window; a failed start stays open to show why.
deck.onExit((id, code) => { if (mcpLogin?.id === id && code === 0) closeMcpLogin(); });
$('mcp-login-account').onchange = startMcpLogin;
$('mcp-login-close').onclick = closeMcpLogin;

// A server the backup holds that is gone from its account, folder or the Deck. Restore puts its saved config back; Delete erases it for good.
function removedRow(entry) {
  const { item: row, sub, controls } = mcpEntry(mcpLabel(entry.name), undefined, entry.name);
  const where = entry.folder ? t('mcp.removed.location', { account: entry.account, folder: entry.folder }) : entry.account;
  const status = node('span', '', where);
  status.dataset.tip = t('mcp.removed.location-tip', { target: entry.target, where });
  sub.append(status);
  const message = (text, failed = false) => {
    $('mcp-error').hidden = false;
    showStatus('mcp-error', text, failed);
  };
  const restore = node('button', 'btn', t('common.restore'));
  restore.type = 'button';
  restore.dataset.tip = t('mcp.removed.hint');
  const forget = node('button', 'btn btn--icon btn--ghost');
  forget.type = 'button';
  forget.append(icon('trash'));
  forget.dataset.i18nTip = 'mcp.delete.permanent';
  forget.dataset.tip = t(forget.dataset.i18nTip);
  forget.setAttribute('aria-label', t('extensions.action', { action: forget.dataset.tip, name: entry.name }));
  // The listing kept for the next visit drops the entry too.
  const gone = (restored) => {
    mcpCache.clear();
    if (mcpShown?.removed) mcpShown.removed = mcpShown.removed.filter(({ owner, place, name }) => owner !== entry.owner || place !== entry.place || name !== entry.name);
    if (mcpShown && !restored) mcpRemember(mcpScope, mcpShown);
    row.remove();
    const count = $('mcp-removed').children.length;
    mcpEmpty.removed = !count;
    $('mcp-tab-removed').hidden = !count;
    $('mcp-tab-removed').querySelector('.settings__count').textContent = count;
    showMcpSection(mcpPanel);
  };
  restore.onclick = async () => {
    restore.disabled = forget.disabled = true;
    const result = await deck.mcpRestore(entry.owner, entry.place, entry.name).catch((error) => ({ error: String(error) }));
    if (result?.error) {
      message(result.error, true);
      restore.disabled = forget.disabled = false;
      return;
    }
    message(t('mcp.removed.restored', { name: entry.name, where }));
    gone(true);
    refreshMcp();
  };
  forget.onclick = async () => {
    if (!await askConfirm(t('mcp.delete.title', { name: entry.name }), t('mcp.delete.text'), t('mcp.delete.permanent'), true)) return;
    restore.disabled = forget.disabled = true;
    const result = await deck.mcpDelete(entry.owner, entry.place, entry.name).catch((error) => ({ error: String(error) }));
    if (result?.error) {
      message(result.error, true);
      restore.disabled = forget.disabled = false;
      return;
    }
    message(t('mcp.delete.done', { name: entry.name }));
    gone();
  };
  controls.append(restore, forget);
  return row;
}

function mcpEmptyState() {
  const box = node('div', 'state');
  box.id = 'mcp-empty';
  const mark = node('span', 'state__icon');
  mark.append(icon('plug'));
  const add = node('button', 'btn btn--accent');
  add.type = 'button';
  add.append(icon('plus'), node('span', '', t('mcp.add.title')));
  add.onclick = () => showMcpForm({ name: '', transport: 'http', target: '' });
  box.append(mark, node('p', 'state__title', t('mcp.empty.title')), node('p', 'state__text', t('mcp.empty.text')), add);
  return box;
}

function mcpGroup(title, rows, empty = '', glyph = 'server') {
  const group = node('div', 'group');
  const list = node('div', 'group__rows');
  list.append(...(rows.length || !empty ? rows.map(mcpRow) : [node('p', 'mcp__empty', empty)]));
  const head = node('h3', 'group__title group__title--sec');
  head.append(icon(glyph), node('span', '', title));
  group.append(head, list);
  return group;
}

// `claude mcp list` never sees Deck servers: they reach chats through --mcp-config, so only /mcp checks or signs them in.
// Signed in: the store or an account holds a live token. Needs sign-in: /mcp or a chat was asked to sign in and no token came since.
function deckRow(name, config, checked, signedIn, needsAuth) {
  const remote = config.type !== 'stdio';
  const badge = { stdio: 'stdio', sse: 'SSE' }[config.type] ?? 'HTTP';
  const path = config.url ?? [config.command, ...(config.args ?? [])].filter(Boolean).join(' ');
  const tone = remote && needsAuth ? 'warn' : remote && signedIn ? 'ok' : null;
  return { name, deck: true, checked, badge, path, tone, status: remote ? (needsAuth ? t('mcp.status.needs-sign-in') : signedIn ? t('mcp.status.signed-in') : t('mcp.status.checked')) : t('mcp.status.local'), title: remote ? config.url : undefined,
    signIn: remote && !signedIn ? t('mcp.sign-in.once') : null, signInAccent: true, signInOn: [], removable: true, access: !isFrugalServer(name), delegable: true };
}

function drawMcp(result) {
  const list = $('mcp-list');
  if (result?.error) {
    list.replaceChildren(emptyState(result.error, () => {
      list.replaceChildren(loadingState());
      refreshMcp();
    }));
    return;
  }
  mcpShown = result;
  mcpAccess.clear();
  const global = new Set(result.global ?? []);
  const off = new Set(result.off ?? []);
  const on = new Set(result.on ?? []);
  const checked = (name) => (mcpScope?.global ? global.has(name) : (global.has(name) || on.has(name)) && !off.has(name));
  const deckServers = Object.entries(result.deck ?? {});
  // A server imported into the Deck shows once, as the Deck's: same name, same on and off, and it runs on any account.
  // A claude.ai connector moved to the Deck shows only as its Deck copy, and comes back when that copy is removed.
  const deckUrls = new Set(deckServers.map(([, config]) => config.url).filter(Boolean));
  const moved = (result.servers ?? []).filter(({ name, target }) => /^claude\.ai /.test(name) && deckUrls.has(target)).map(({ name }) => name);
  const rows = (result.servers ?? []).filter(({ name }) => !result.deck?.[name] && !moved.includes(name)).map(({ name, target, transport, accounts, accountIds, health }) => {
    const { full, short, failingAccounts, connected, auth, tone } = health;
    const withAccounts = (status) => failingAccounts.length && failingAccounts.length < accounts.length
      ? t('mcp.status.in-accounts', { status, accounts: failingAccounts.join(', ') }) : status;
    // A plain account server missing from some account can become a Deck server; claude.ai connectors and plugin servers cannot.
    const own = !/^(claude\.ai |plugin:)/.test(name) && /^[A-Za-z0-9][\w-]{0,63}$/.test(name);
    const portable = own && accounts.length < result.accounts;
    const copy = name.replace(/^claude\.ai /, '').toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^[-_]+|-+$/g, '').slice(0, 64);
    const everywhere = /^claude\.ai /.test(name) && /^https?:\/\/\S+$/.test(target) && copy && !result.deck?.[copy] && accounts.length < result.accounts
      ? { name: copy, transport, target } : null;
    return { name, accounts, tone, status: withAccounts(short), title: t('mcp.status.details', { status: withAccounts(full), target, accounts: accounts.join(', ') }), checked: checked(name),
      connected, auth, source: mcpSource(name), removable: own, access: !isFrugalServer(name), delegable: own, accountIds, everywhere, import: portable ? { name, transport, target } : null, signIn: connected ? null : auth ? t('account.steps.sign-in') : t('mcp.reconnect'), signInAccent: auth,
      signInOn: failingAccounts.length ? failingAccounts : accounts };
  });
  const listed = new Set([...rows.map((row) => row.name), ...deckServers.map(([name]) => name), ...moved]);
  const gone = new Set((result.removed ?? []).map((entry) => entry.name));
  for (const name of new Set([...global, ...on, ...off])) if (!listed.has(name) && !gone.has(name)) rows.push({ name, status: t('mcp.status.not-listed'), checked: checked(name), connected: true, access: !isFrugalServer(name) });
  const fromPlugin = (row) => row.name.startsWith('plugin:');
  if (mcpScope.global) {
    const count = settingsTab('extensions', 'mcp').querySelector('.n');
    count.textContent = rows.length + deckServers.length;
    count.hidden = false;
  }
  // Plugin servers, account servers, then Deck servers available to every account.
  // One waiting for a sign-in stays in its account's group with its Sign in button; only failures go to Not connected.
  const owners = new Map();
  for (const row of rows.filter((each) => (each.connected || each.auth) && !fromPlugin(each))) {
    const owner = row.accounts?.[0] ?? '';
    row.note = [row.source, row.accounts?.length > 1 ? t('mcp.also-in', { accounts: row.accounts.slice(1).join(', ') }) : ''].filter(Boolean).join(' · ');
    owners.set(owner, [...(owners.get(owner) ?? []), row]);
  }
  // v3: one Your servers list, each row saying where it comes from; none at all shows the empty state.
  const yours = [
    ...rows.filter(fromPlugin),
    ...[...owners].flatMap(([owner, group]) => group.map((row) => ({ ...row, note: [owner && t('mcp.group.account', { name: owner }), row.note].filter(Boolean).join(' · ') }))),
    ...deckServers.map(([name, config]) => deckRow(name, config, checked(name), (result.signedIn ?? []).includes(name), (result.needsAuth ?? []).includes(name))),
  ];
  const deckGroup = mcpGroup(t('mcp.group.yours'), yours);
  deckGroup.id = 'mcp-deck';
  // Empty: the Your servers title stays, the state takes the rows' place.
  deckGroup.querySelector('.group__rows').hidden = !yours.length;
  if (!yours.length) deckGroup.append(mcpEmptyState());
  list.replaceChildren(deckGroup);
  // Not connected and Removed are their own tabs; the folder dialog shows its tab only when it holds something.
  const failing = rows.filter((row) => !row.connected && !row.auth && !fromPlugin(row));
  const removed = result.removed ?? [];
  const fill = (id, entries, empty) => $(id).replaceChildren(...(entries.length ? entries : [node('p', 'mcp__empty', empty)]));
  fill('mcp-failing', failing.map(mcpRow), t('mcp.failing.empty'));
  fill('mcp-removed', removed.map(removedRow), t('mcp.removed.empty'));
  mcpEmpty.failing = !failing.length;
  mcpEmpty.removed = !removed.length;
  for (const [tab, count] of [['mcp-tab-failing', failing.length], ['mcp-tab-removed', removed.length]]) {
    $(tab).hidden = !count;
    $(tab).querySelector('.settings__count').textContent = count;
  }
  $('mcp-new-add').disabled = false;
  showMcpSection(mcpPanel);
  const names = [...rows.map((row) => row.name), ...deckServers.map(([name]) => name)].map((name) => name.toLowerCase());
  drawMcpSuggestions(MCP_RECOMMENDED.filter((server) => !names.some((name) => name.includes(server.name))));
}

function drawMcpSuggestions(servers) {
  const chip = (label, onclick) => {
    const button = node('button', 'btn btn--xs', label);
    button.type = 'button';
    button.onclick = onclick;
    return button;
  };
  $('mcp-suggest').replaceChildren(...servers.map((server) => {
    const button = chip(server.name, () => showMcpForm(server));
    button.dataset.tip = server.target;
    button.dataset.name = server.name;
    return button;
  }));
  $('mcp-add-section').hidden = !servers.length;
}

// Global servers show in Settings > Extensions, the panels stacked as groups; a folder borrows the same panels in its own dialog, one at a time.
const mcpBody = $('mcp-body');
const mcpFooter = $('mcp-dialog').querySelector('.settings__footer');
const mcpOpen = () => (mcpScope?.global ? settingsDialog : $('mcp-dialog')).open;
let mcpPanel = 'servers';
const mcpEmpty = { failing: true, removed: true };
// Settings shows the server groups and add form together.
function showMcpSection(name) {
  const global = Boolean(mcpScope?.global);
  mcpPanel = global || mcpEmpty[name] ? 'servers' : name;
  for (const panel of mcpBody.children) panel.hidden = global ? Boolean(mcpEmpty[panel.dataset.panel]) : panel.dataset.panel !== mcpPanel;
  for (const tab of $('mcp-dialog').querySelectorAll('.settings__tab')) {
    if (tab.dataset.section === mcpPanel) tab.setAttribute('aria-current', 'page');
    else tab.removeAttribute('aria-current');
  }
}
async function openMcpDialog(scope) {
  await mcpSaving; // Queued saves read the rows shown now.
  mcpScope = scope;
  mcpShown = null;

  $('mcp-folder').textContent = $('mcp-folder').dataset.tip = scope.global ? t('mcp.scope.all') : scope.workspace ?? groupLabel(scope.group) ?? scope.folder;
  (scope.global ? $('settings-mcp') : $('mcp-dialog').querySelector('.settings__pane')).append(mcpBody, mcpFooter);
  mcpAccess.clear();
  showMcpSection('servers');
  const signIn = t('mcp.scope.sign-in');
  $('mcp-note').textContent = scope.global
    ? t('mcp.scope.global-note', { signIn })
    : scope.workspace ? t('mcp.scope.workspace-note', { signIn })
    : scope.group ? t('mcp.scope.group-note', { signIn })
    : t('mcp.scope.folder-note', { signIn });
  $('mcp-note').hidden = Boolean(scope.global);
  $('mcp-add-section').hidden = true;
  $('mcp-new-add').disabled = true;
  showMcpForm({ name: '', transport: 'http', target: '' }, false);
  $('mcp-error').hidden = true;
  // The last listing shows at once and a fresh one replaces it when it arrives; only a first visit shows the loading state.
  const cached = mcpKnown(scope);
  if (cached) drawMcp(cached);
  else {
    for (const id of ['mcp-failing', 'mcp-removed']) $(id).replaceChildren();
    $('mcp-tab-failing').hidden = $('mcp-tab-removed').hidden = true;
    mcpEmpty.failing = mcpEmpty.removed = true;
    $('mcp-list').replaceChildren(loadingState());
  }
  if (!scope.global) $('mcp-dialog').showModal();
  const saving = mcpSaving;
  const result = await fetchMcp(scope, 30_000);
  if (mcpScope !== scope || mcpSaving !== saving) return;
  if (!cached || !result?.error) {
    if (!cached || JSON.stringify(result) !== JSON.stringify(cached)) drawMcp(result);
  } else showStatus('mcp-error', result.error, true);
}

// v3 Type: HTTP, SSE or Local, as a segmented control.
const mcpTransport = () => $('mcp-new-transport').querySelector('input:checked')?.value ?? 'http';
function syncMcpTarget() {
  const stdio = mcpTransport() === 'stdio';
  $('mcp-new-target').setAttribute('aria-label', stdio ? t('task.command') : t('mcp.add.url'));
  $('mcp-new-target').placeholder = stdio ? t('mcp.add.command-placeholder') : t('mcp.add.url-placeholder');
}

function showMcpForm(server, open = true) {
  $('mcp-new-name').value = server.name;
  for (const radio of $('mcp-new-transport').querySelectorAll('input')) radio.checked = radio.value === server.transport;
  $('mcp-new-target').value = server.target;
  syncMcpTarget();
  showStatus('mcp-add-status', '');
  if (!open) return;
  showMcpSection('add');
  (server.name ? $('mcp-new-add') : $('mcp-new-name')).focus();
}

mcpBody.onchange = ({ target }) => {
  if (!target.matches('input[data-name]')) return;
  const checked = target.checked;
  saveMcp('mcp-error', () => {
    if (target.checked !== checked) return;
    target.checked = !checked;
    target.dispatchEvent(new Event('input'));
  });
};
$('mcp-new-transport').onchange = syncMcpTarget;
$('mcp-new-clear').onclick = () => showMcpForm({ name: '', transport: 'http', target: '' }, false);
$('mcp-new-add').onclick = async () => {
  const scope = mcpScope;
  if (!scope) return;
  const server = { name: $('mcp-new-name').value.trim(), transport: mcpTransport(), target: $('mcp-new-target').value.trim() };
  const result = await deck.mcpAdd(server).catch((error) => ({ error: String(error) }));
  if (mcpScope !== scope) return;
  if (result?.error) return showStatus(scope.global ? 'mcp-add-status' : 'mcp-error', result.error, true);
  $('mcp-error').hidden = false;
  mcpCache.clear();
  showMcpForm({ name: '', transport: 'http', target: '' }, false);
  const section = $('mcp-deck')?.querySelector('.group__rows');
  section?.querySelector('.mcp__empty')?.remove();
  $('mcp-empty')?.remove();
  if (section) section.hidden = false;
  for (const input of mcpBody.querySelectorAll(`input[data-name="${CSS.escape(server.name)}"]`)) input.closest('.ent').remove();
  const row = mcpRow(deckRow(server.name, server.transport === 'stdio' ? { type: 'stdio', command: server.target } : { type: server.transport, url: server.target }, true));
  section?.append(row);
  showMcpSection('servers');
  $('mcp-suggest').querySelector(`[data-name="${CSS.escape(server.name)}"]`)?.remove();
  // On here at once; a failed save leaves it in the Deck, unchecked.
  saveMcp('mcp-error', () => {
    const input = row.querySelector('input');
    input.checked = false;
    input.dispatchEvent(new Event('input'));
  }, t('mcp.add.added', { name: server.name }));
};
function saveMcp(status, revert, text = t('common.saved')) {
  mcpSaving = mcpSaving.then(() => writeMcp().catch(String)).then((error) => {
    if (error) revert();
    showStatus(status, error || text, Boolean(error));
  });
}
// Writes what the rows show when its turn in the queue comes; returns an error message or null.
async function writeMcp() {
  if (!mcpScope || !mcpShown) return null;
  // Only the difference from the global list is kept, and names this list did not show stay as they were.
  const inputs = [...mcpBody.querySelectorAll('.ent input[data-name]')];
  const shown = new Set(inputs.map((input) => input.dataset.name));
  const kept = (names) => new Set((names ?? []).filter((name) => !shown.has(name)));
  const global = new Set(mcpShown.global ?? []);
  const on = kept(mcpScope.global ? mcpShown.global : mcpShown.on);
  const off = kept(mcpShown.off);
  for (const { checked, dataset: { name } } of inputs) {
    if (mcpScope.global) { if (checked) on.add(name); }
    else if (checked && !global.has(name)) on.add(name);
    else if (!checked && global.has(name)) off.add(name);
  }
  const scope = mcpScope.global ? { global: true } : { folder: mcpScope.folder, group: mcpScope.group, workspace: mcpScope.workspace };
  const saved = await deck.mcpSet(scope, [...off], [...on]).catch((error) => ({ error: String(error) }));
  if (saved?.error) return saved.error;
  // An account the list did not show keeps its setting.
  const access = {};
  for (const [name, state] of mcpAccess) {
    const accountsOff = (mcpShown.accountsOff?.[name] ?? []).filter((id) => !state.ids.includes(id));
    accountsOff.push(...state.off);
    access[name] = { accountsOff, delegateOnly: state.mode === 'delegates', auto: state.mode === 'auto' };
    if (state.kinds) access[name].kinds = state.kinds;
  }
  const applied = Object.keys(access).length ? await deck.mcpAccessSet(access).catch((error) => ({ error: String(error) })) : null;
  if (applied?.error) return applied.error;
  // What the next visit shows first: the saved lists and each access choice.
  if (mcpShown) {
    if (mcpScope.global) mcpShown.global = [...on];
    else Object.assign(mcpShown, { on: [...on], off: [...off] });
    for (const [name, change] of Object.entries(access)) {
      const listed = (field, yes) => { mcpShown[field] = [...(mcpShown[field] ?? []).filter((each) => each !== name), ...(yes ? [name] : [])]; };
      mcpShown.accountsOff = { ...mcpShown.accountsOff, [name]: change.accountsOff };
      listed('delegateOnly', change.delegateOnly);
      listed('auto', change.auto);
      if (change.kinds) {
        mcpShown.kinds = { ...mcpShown.kinds, [name]: change.kinds };
        listed('noDelegate', !change.kinds.length);
      }
    }
    mcpRemember(mcpScope, mcpShown);
  }
  mcpCache.clear();
  return null;
}
let pluginsShown = null;
let pluginSuggestion = null;
let pluginJump = null;
let pluginsVisit = 0;

function drawPlugins(result, states = result.states) {
  pluginsShown = result;
  // Frugale comes first and cannot be turned off; the rest take Active, Auto or Off.
  const shown = [...(result.frugal ? [{ ...result.frugal, locked: true }] : []), ...result.plugins];
  settingsTab('extensions', 'plugins').querySelector('.n').textContent = shown.length;
  settingsTab('extensions', 'plugins').querySelector('.n').hidden = false;
  $('plugins-list').replaceChildren(...shown.map((plugin, index) => {
    const row = node('div', 'ent ent--plain');
    const info = node('div', 'ent__text');
    const controls = node('div', 'ent__ctl');
    const name = node('span', 'ent__name');
    const label = node('span', '', plugin.id.split('@')[0]);
    label.dataset.tip = plugin.id;
    name.append(label);
    if (plugin.version) name.append(node('span', 'badge badge--muted', plugin.version));
    info.append(name);
    const description = node('span', 'ent__sub', plugin.description);
    description.dataset.tip = plugin.description;
    info.append(description);
    row.append(info, controls);
    if (plugin.locked) {
      const locked = node('span', 'status lockd');
      locked.innerHTML = '<svg class="icon icon--sm" aria-hidden="true"><use href="#i-lock"/></svg>';
      locked.append(t('mcp.frugal.always'));
      controls.append(locked);
      return row;
    }
    row.dataset.plugin = plugin.id;
    const state = states?.[plugin.id] ?? 'on';
    const group = extensionSegment(`plugin-${index}`, plugin.id, [EXT_ACTIVE, ['auto', 'mcp.access.auto.label'], EXT_OFF], state);
    if (plugin.id.split('@')[0] === pluginJump) {
      requestAnimationFrame(() => {
        if (!row.getClientRects().length) return;
        row.scrollIntoView({ block: 'nearest' });
        group.querySelector('input:checked')?.focus({ preventScroll: true });
      });
    }
    row.dataset.state = state;
    controls.append(group);
    return row;
  }));
  pluginJump = null;
  if (!shown.length) {
    // v3 empty state: its button goes to Install.
    const box = node('div', 'state');
    const mark = node('span', 'state__icon');
    mark.append(icon('package'));
    const find = node('button', 'btn btn--accent');
    find.type = 'button';
    find.append(icon('search'), node('span', '', t('plugins.empty.find')));
    find.onclick = () => { $('plugins-request').scrollIntoView({ block: 'center' }); $('plugins-request').focus(); };
    box.append(mark, node('p', 'state__title', t('plugins.empty.title')), node('p', 'state__text', t('plugins.empty.text')), find);
    $('plugins-list').append(box);
  }
}

// The row's radio and data-state hold the state the latest change asked for.
function setPluginState(row, state) {
  row.querySelector(`input[value="${state}"]`).checked = true;
  row.dataset.state = state;
}

// Saves queue on one promise, so quick changes land in order; each writes what the rows show when its turn comes.
let pluginsSaving = Promise.resolve();
function savePlugins(revert, text = t('common.saved')) {
  pluginsSaving = pluginsSaving.then(async () => {
    if (!pluginsShown) return;
    try {
      await deck.pluginsSet(pluginStates());
      showStatus('plugins-error', text);
    } catch (error) {
      revert();
      showStatus('plugins-error', String(error), true);
    }
  });
}

$('plugins-list').onchange = ({ target }) => {
  const row = target.closest('[data-plugin]');
  if (!row) return;
  const previous = row.dataset.state;
  row.dataset.state = target.value;
  savePlugins(() => { if (row.dataset.state === target.value) setPluginState(row, previous); });
};

function pluginStates() {
  const states = { ...pluginsShown.states };
  for (const row of $('plugins-list').querySelectorAll('[data-plugin]')) {
    const state = row.querySelector('input:checked')?.value ?? 'on';
    if (state === 'on') delete states[row.dataset.plugin];
    else states[row.dataset.plugin] = state;
  }
  return states;
}

async function openPlugins() {
  await pluginsSaving; // Queued saves read the rows shown now.
  const visit = ++pluginsVisit;
  pluginsShown = null;
  pluginSuggestion = null;
  $('plugins-confirm').hidden = true;
  $('plugins-error').hidden = true;
  $('plugins-request').value = '';
  $('plugins-task').value = '';
  await loadPlugins(visit);
}

async function loadPlugins(visit = ++pluginsVisit) {
  $('plugins-list').replaceChildren(loadingState());
  try {
    const result = await deck.pluginsList();
    if (visit === pluginsVisit) drawPlugins(result);
  } catch (error) {
    if (visit === pluginsVisit) $('plugins-list').replaceChildren(emptyState(String(error), () => loadPlugins()));
  }
}

let cleanChoices = [];
let cleanVisit = 0;

function cleanActions(item) {
  if (item.kind === 'copy') return ['remove', 'keep'];
  if (item.kind === 'account') return ['import', 'keep'];
  if (item.status === "can't import") return ['keep', 'remove'];
  const places = item.places;
  const desktop = item.kind === 'mcp' && places.some((place) => place.scope === 'desktop')
    && places.every((place) => place.scope === 'desktop' || place.account === 'Deck store');
  return desktop ? ['keep', 'import'] : ['import', 'keep', 'remove'];
}

const CLEAN_ACTION_LABELS = { import: t('settings.general.external.import'), keep: t('clean.action.keep'), remove: t('common.remove') };

function fillClean(id, items, cells) {
  const table = $(id);
  const body = table.tBodies[0];
  table.hidden = !items.length;
  $(`${id}-count`).textContent = tp('clean.item-count', items.length);
  body.replaceChildren();
  for (const item of items) {
    const row = body.insertRow();
    for (const value of cells(item)) row.insertCell().textContent = value;
    const select = node('select', 'settings__select');
    select.setAttribute('aria-label', t(`clean.action-for.${item.kind}`, { name: item.name }));
    // For a plugin the store already has, remove drops only the accounts' copies: the store's stays the one in use.
    for (const action of cleanActions(item)) {
      const label = action === 'remove' && item.status === 'in store' ? t('clean.action.use-store') : CLEAN_ACTION_LABELS[action];
      select.add(new Option(label, action));
    }
    select.value = item.action;
    row.insertCell().append(select);
    cleanChoices.push({ item, select });
  }
}

// Indeterminate while scanning; Apply fills it from the backend's consolidate:progress steps.
function cleanBusy(step, done, total) {
  $('clean-busy').hidden = step == null;
  $('clean-choices').disabled = step != null;
  $('clean-step').textContent = step ?? '';
  const bar = $('clean-progress');
  if (total) { bar.max = total; bar.value = done; } else bar.removeAttribute('value');
}

const placeText = (place) => [place.account, place.scope, place.version ?? place.projectPath].filter(Boolean).join(' / ');

function cleanStatus(text) {
  const status = $('clean-status');
  status.textContent = text;
  status.hidden = !text;
}

// Sessions stay out: removing transcripts while chats run is unsafe, and that stays in the uninstaller.
async function openCleanDialog() {
  const visit = ++cleanVisit;
  cleanChoices = [];
  cleanStatus('');
  $('clean-empty').hidden = true;
  cleanBusy(t('clean.scanning'));
  $('clean-apply').disabled = true;
  for (const id of ['clean-plugins', 'clean-mcp', 'clean-accounts', 'clean-copies-more']) $(id).hidden = true;
  if (!$('clean-dialog').open) $('clean-dialog').showModal();
  try {
    const inventory = await deck.cleanInventory();
    if (visit !== cleanVisit || !$('clean-dialog').open) return;
    fillClean('clean-plugins', inventory.plugins, (item) => [item.name, item.places.map(placeText).join('\n'), item.store_version ?? '—', item.status]);
    fillClean('clean-mcp', inventory.mcp, (item) => [item.name, item.places.map(placeText).join('\n'), item.status]);
    fillClean('clean-accounts', inventory.accounts, (item) => [item.account]);
    // A copy is <account>/plugins/cache/<market>/<plugin>/<version>.
    fillClean('clean-copies', inventory.copies, (item) => {
      const [market, plugin, version] = item.name.split(/[\\/]/).slice(-3);
      return [item.account, `${plugin}@${market}`, version];
    });
    $('clean-copies-more').hidden = !inventory.copies.length;
    $('clean-empty').hidden = Boolean(inventory.plugins.length || inventory.mcp.length || inventory.accounts.length || inventory.copies.length);
  } catch (error) {
    if (visit === cleanVisit && $('clean-dialog').open) cleanStatus(String(error));
  } finally {
    if (visit === cleanVisit) {
      cleanBusy();
      $('clean-apply').disabled = false;
    }
  }
}

for (const button of ['plugins-clean', 'mcp-clean']) {
  $(button).onclick = () => { $('mcp-dialog').close(); settingsDialog.close(); openCleanDialog(); };
}
$('clean-cancel').onclick = () => $('clean-dialog').close();
for (const id of ['mcp', 'settings', 'clean']) $(id + '-close').onclick = () => $(id + '-dialog').close();
$('clean-recommended').onclick = () => { for (const { item, select } of cleanChoices) select.value = item.action; };
$('clean-keep').onclick = () => { for (const { select } of cleanChoices) select.value = 'keep'; };
$('clean-apply').onclick = async () => {
  const picked = cleanChoices
    .filter(({ select }) => select.value !== 'keep')
    .map(({ item, select }) => ({ kind: item.kind, name: item.name, action: select.value }));
  if (!picked.length) { $('clean-dialog').close(); return; }
  const removing = picked.filter((item) => item.action === 'remove').length;
  if (removing && !await askConfirm(tp('clean.remove.title', removing), t('clean.remove.text'), t('common.remove'), true)) return;
  const visit = cleanVisit;
  $('clean-apply').disabled = true;
  cleanStatus('');
  cleanBusy(t('clean.backing-up'), 0, picked.length + 1);
  try {
    const { zip, errors } = await deck.cleanApply(picked);
    const imported = picked.filter((item) => item.kind === 'plugin' && item.action === 'import').map((item) => item.name);
    if (imported.length) errors.push(...await deck.cleanUpdate(imported));
    deck.activityAdd('clean', `Import and clean: ${picked.map((item) => `${item.action} ${item.kind} ${item.name}`).join(', ')}${errors.length ? `. Failed: ${errors.join('; ')}` : ''}${zip ? `. Backup: ${zip}` : ''}`.slice(0, 4000));
    if (visit !== cleanVisit || !$('clean-dialog').open) return;
    if (!errors.length) {
      const count = picked.length;
      const text = tp('clean.applied', count);
      await openCleanDialog();
      if ($('clean-dialog').open && $('clean-status').hidden) showStatus('clean-status', text);
      return;
    }
    cleanStatus([zip ? t('clean.backup', { zip }) : '', ...errors].filter(Boolean).join('\n'));
  } catch (error) {
    deck.activityAdd('clean', `Import and clean failed: ${error}`.slice(0, 4000));
    if (visit === cleanVisit && $('clean-dialog').open) cleanStatus(String(error));
  } finally {
    if (visit === cleanVisit && $('clean-dialog').open) {
      cleanBusy();
      $('clean-apply').disabled = false;
    }
  }
};
deck.onCleanProgress(({ done, total, step }) => {
  if (!$('clean-busy').hidden) cleanBusy(tp('clean.progress', total, { step, done }), done, total);
});
// The best match to install, the other matches as chips to switch to.
function drawPluginSuggestion(results, index = 0) {
  const { id, why } = results[index];
  pluginSuggestion = id;
  $('plugins-suggestion').textContent = t('plugins.install.suggestion', { id, why });
  const others = results.flatMap((result, at) => {
    if (at === index) return [];
    const button = node('button', '', result.id);
    button.type = 'button';
    button.dataset.tip = result.why;
    button.onclick = () => {
      drawPluginSuggestion(results, at);
      $('plugins-install').focus();
    };
    return [button];
  });
  $('plugins-others').replaceChildren(...others);
  $('plugins-others').hidden = !others.length;
}
$('plugins-find').onclick = async () => {
  const request = $('plugins-request').value.trim();
  if (!request) return;
  const visit = pluginsVisit;
  $('plugins-find').disabled = true;
  $('plugins-confirm').hidden = true;
  pluginSuggestion = null;
  try {
    const result = await deck.pluginFind(request);
    if (visit !== pluginsVisit || !settingsDialog.open) return;
    if (result.none) { $('plugins-error').textContent = result.none; $('plugins-error').hidden = false; return; }
    drawPluginSuggestion(result.results);
    $('plugins-confirm').hidden = false;
  } catch (error) {
    if (visit === pluginsVisit) { $('plugins-error').textContent = String(error); $('plugins-error').hidden = false; }
  } finally { $('plugins-find').disabled = false; }
};
$('plugins-install-cancel').onclick = () => { pluginSuggestion = null; $('plugins-confirm').hidden = true; };
$('plugins-install').onclick = async () => {
  if (!pluginSuggestion || !pluginsShown) return;
  const visit = pluginsVisit;
  $('plugins-install').disabled = true;
  try {
    const output = await deck.pluginInstall(pluginSuggestion);
    const result = await deck.pluginsList();
    if (visit !== pluginsVisit || !settingsDialog.open) return;
    drawPlugins(result, pluginStates());
    pluginSuggestion = null;
    $('plugins-confirm').hidden = true;
    $('plugins-error').textContent = output;
    $('plugins-error').hidden = false;
  } catch (error) {
    if (visit === pluginsVisit) { $('plugins-error').textContent = String(error); $('plugins-error').hidden = false; }
  } finally { $('plugins-install').disabled = false; }
};

// v3: only Plugins has Recommend and Forget picks.
$('plugins-forget-picks').onclick = async () => {
  const button = $('plugins-forget-picks');
  button.disabled = true;
  try {
    await deck.autoPicksClear();
    showStatus('plugins-error', t('common.forgot-picks'));
  } catch (error) {
    showStatus('plugins-error', String(error), true);
  } finally { button.disabled = false; }
};
$('plugins-recommend').onclick = async () => {
  const task = $('plugins-task').value.trim();
  if (!task || !pluginsShown) return;
  const visit = pluginsVisit;
  const button = $('plugins-recommend');
  const message = $('plugins-error');
  button.disabled = true;
  try {
    const reply = await deck.recommend(task);
    if (!settingsDialog.open || visit !== pluginsVisit) return;
    if (!Object.keys(reply.plugins).length) return showStatus('plugins-error', t('common.recommend.none'));
    // Applied and saved at once; a failed save puts back each choice nobody changed since.
    const undo = [];
    for (const row of $('plugins-list').querySelectorAll('[data-plugin]')) {
      const suggestion = reply.plugins[row.dataset.plugin];
      if (!suggestion) continue;
      if (row.querySelector(`input[value="${CSS.escape(suggestion.state)}"]`)) {
        const previous = row.dataset.state;
        setPluginState(row, suggestion.state);
        undo.push(() => { if (row.dataset.state === suggestion.state) setPluginState(row, previous); });
      }
      row.dataset.tip = suggestion.why;
    }
    savePlugins(() => { for (const step of undo) step(); }, t('common.suggestions-applied'));
  } catch (error) {
    message.textContent = String(error);
    message.hidden = false;
  } finally { button.disabled = false; }
};

// The chat popover: the MCP servers or plugins on in the open chat. Its switches write the chat's own rules, a diff on top of the rules it inherits
// that every session of its handoff chain launches with.
const rulesPop = $('chat-pop');
const rulesIsOpen = () => rulesPop.matches(':popover-open');
// The v3 Tools popover: the active chat's MCP servers and plugins. One chain diff covers both kinds:
// { chat, root, diff, saveError, mcp: { status, items, inherited, error }, plugins: { ... } }.
let rules = null;
let rulesTrigger = null;
let rulesVisit = 0;
// Saves queue on one promise, so quick changes land in order.
let rulesSaving = Promise.resolve();

// The anchor and viewport are in visual pixels; the floating surface's style and layout use Deck pixels.
function placePopup(pop, { x, y, anchor, above = false, pad = parseFloat(token('--space-md')) * deckScale() }) {
  const z = deckScale();
  const width = pop.offsetWidth * z;
  const height = pop.offsetHeight * z;
  if (anchor) {
    const gap = parseFloat(token('--space-2xs')) * z;
    const top = anchor.top - gap - height;
    const bottom = anchor.bottom + gap;
    const fitsAbove = top >= pad;
    const fitsBelow = bottom + height <= innerHeight - pad;
    const putAbove = above ? fitsAbove || !fitsBelow : !fitsBelow && fitsAbove;
    pop.dataset.side = putAbove ? 'top' : 'bottom';
    x = anchor.right - width;
    y = putAbove ? top : bottom;
  } else {
    delete pop.dataset.side;
  }
  pop.style.left = `${Math.max(pad, Math.min(x, innerWidth - width - pad)) / z}px`;
  pop.style.top = `${Math.max(pad, Math.min(y, innerHeight - height - pad)) / z}px`;
}

function popPosition(pop, trigger, above = false) {
  if (trigger && pop.matches(':popover-open')) placePopup(pop, { anchor: trigger.getBoundingClientRect(), above });
}
addEventListener('resize', () => popPosition(rulesPop, rulesTrigger && dockAnchor(rulesTrigger), true));

// A chat's group and workspace: the index's once it is listed, else the ones it started with. A handoff not listed yet is placed by the session it came from.
function chatPlace(chat) {
  const placed = chatsById.get(currentIndex?.sessions.find((s) => s.id === (chat.linkFrom ?? chat.id))?.chatId);
  return { group: chat.group || placed?.topic || null, space: placed?.space ?? chat.pendingSpace ?? null };
}
// Where the rules a chat inherits come from: its group, else its workspace, else All chats.
const rulesSource = ({ group, space }) => (group ? { type: 'group', name: groupLabel(group) } : space ? { type: 'workspace', name: space } : { type: 'all', name: '' });
// The scope MCP listings run in: the same one the chat's launch reads, the most specific.
const chatMcpScope = (chat, { group, space }) => (group ? { group, folder: chat.cwd } : space ? { workspace: space, folder: chat.cwd } : { folder: chat.cwd });
// Sessions that start a fresh rules chain though they stay linked to their parent.
const rulesRoots = new Set();
deck.chainRulesRoots().then((ids) => ids.forEach((id) => rulesRoots.add(id)), () => {});
const rulesSession = (chat) => chat.detach || rulesRoots.has(chat.id) ? chat.id : chat.linkFrom ?? chat.id;
const chainRoot = (chat) => rulesRoot((id) => currentIndex?.sessions.find((s) => s.id === id)?.parentId, rulesRoots, rulesSession(chat));
const chatsOfChain = (root) => [...chats.values()].filter((chat) => chainRoot(chat) === root);

// fresh: a listing newer than the last 30 seconds, after a sign-in.
async function loadRules(fresh = false) {
  const visit = ++rulesVisit;
  const chat = chats.get(activeId);
  const state = rules = chat ? { chat, diff: null, saveError: '', mcp: { status: 'loading' }, plugins: { status: 'loading' } } : null;
  drawRules();
  if (!state) return;
  const ready = (kind, fields) => {
    if (visit !== rulesVisit) return;
    Object.assign(state[kind], { status: 'ready', ...fields });
    drawRules();
  };
  const fail = (kind, error) => {
    if (visit !== rulesVisit || state[kind].status === 'ready') return;
    Object.assign(state[kind], { status: 'error', error: String(error?.message ?? error) });
    drawRules();
  };
  const place = chatPlace(chat);
  let data;
  try {
    await rulesSaving; // A listing reads the rules saved so far.
    data = await deck.chatRules({ id: rulesSession(chat), folder: chat.cwd, group: place.group, space: place.space });
  } catch (error) {
    fail('mcp', error);
    fail('plugins', error);
    return;
  }
  state.root = data.root;
  state.diff = data.diff;
  ready('plugins', { items: data.plugins.items.map((item) => ({ ...item, full: item.id })), inherited: new Set(data.plugins.inherited) });
  try {
    const param = chatMcpScope(chat, place);
    const inherited = new Set(data.mcp.inherited);
    const show = (result) => ready('mcp', { items: extMcpData({ type: 'folder', name: chat.cwd, folder: chat.cwd }, result).items, inherited });
    // The last listing shows at once and a fresh one replaces it when it arrives.
    const cached = fresh ? null : mcpKnown(param);
    if (cached) show(cached);
    const result = await fetchMcp(param, fresh ? 0 : 30_000);
    if (result?.error) throw new Error(result.error);
    if (!cached || JSON.stringify(result) !== JSON.stringify(cached)) show(result);
  } catch (error) {
    fail('mcp', error);
  }
}

// A v3 tools row: mark, name, its state as meta, a sign-in when the server asks for one, and the switch.
function rulesRow(kind, item, active) {
  const state = item.state ?? { key: 'rules.status.loaded' }; // Plugins have no state of their own.
  const row = node('div', 'navrow');
  const name = node('span', 'navrow__t', item.name);
  if (item.full !== item.name) name.dataset.tip = item.full;
  const meta = node('span', 'navrow__meta', active ? (state.key ? t(state.key) : state.text) : t('mcp.status.off'));
  row.append(icon(kind === 'mcp' ? 'plug' : 'puzzle'), name, meta);
  if (active && state.signIn) {
    const { deck: inDeck, on } = state.signIn;
    row.append(extAction('sign-in', inDeck ? 'mcp.sign-in.once' : 'account.steps.sign-in', item,
      () => openMcpLogin({ name: item.id, deck: inDeck, signInOn: on }, rules.chat.cwd, () => { if (rulesIsOpen()) loadRules(true); })));
  }
  const toggle = node('input', 'switch');
  toggle.type = 'checkbox';
  toggle.setAttribute('role', 'switch');
  toggle.checked = active;
  toggle.dataset.id = item.id;
  toggle.setAttribute('aria-label', t('rules.switch', { name: item.name }));
  toggle.onchange = () => setRule(kind, item.id, toggle.checked);
  row.append(toggle);
  return row;
}

// The servers or plugins that are off, folded so the popover stays short.
function rulesRest(kind, view, items, active) {
  const details = node('details', 'tools__rest');
  const summary = node('summary', 'navrow');
  summary.append(icon('chevron'), node('span', 'navrow__t', t('tools.rest', { count: items.length })));
  const rows = node('div', 'tools__rows');
  rows.append(...items.map((item) => rulesRow(kind, item, active.has(item.id))));
  rows.onscroll = () => { view.scroll = rows.scrollTop; };
  details.open = Boolean(view.open);
  details.ontoggle = () => {
    if (!details.isConnected) return;
    view.open = details.open;
    popPosition(rulesPop, rulesTrigger && dockAnchor(rulesTrigger), true);
  };
  details.append(summary, rows);
  return details;
}

function drawRules() {
  for (const section of rulesPop.querySelectorAll('.tools__sec')) {
    const { kind } = section.dataset;
    const view = rules?.[kind];
    section.hidden = !view;
    if (!view) continue;
    const title = t(kind === 'mcp' ? 'mcp.title' : 'plugins.title');
    const label = section.querySelector('.nav__label');
    const list = section.querySelector('.nav');
    list.setAttribute('aria-busy', String(view.status === 'loading'));
    if (view.status === 'loading') {
      label.textContent = title;
      list.replaceChildren(Object.assign(node('p', 'pop-state is-loading', t('rules.loading')), { role: 'status' }));
    } else if (view.status === 'error') {
      label.textContent = title;
      const box = node('div', 'pop-state');
      const message = node('span', 'dot dot--bad');
      message.dataset.tip = view.error;
      message.append(node('span', '', t('rules.error')));
      const retry = node('button', 'btn btn--ghost btn--xs', t('common.retry'));
      retry.type = 'button';
      retry.onclick = () => loadRules();
      box.append(message, retry);
      list.replaceChildren(box);
    } else {
      const active = withChain(view.inherited, chainOf(rules.diff, kind));
      label.textContent = t('tools.section', { name: title, count: view.items.filter((item) => active.has(item.id)).length });
      // What is on when the popover opens stays listed, so a row never jumps under the pointer.
      view.shown ??= active;
      const main = view.items.filter((item) => view.shown.has(item.id));
      const rest = view.items.filter((item) => !view.shown.has(item.id));
      list.replaceChildren(...(main.length ? main.map((item) => rulesRow(kind, item, active.has(item.id)))
        : [node('p', 'pop-state', t(`rules.empty.${kind}`))]), ...(rest.length ? [rulesRest(kind, view, rest, active)] : []));
      if (view.open) list.lastChild.lastChild.scrollTop = view.scroll;
    }
  }
  const failed = $('rules-error');
  failed.hidden = !rules?.saveError;
  failed.textContent = rules?.saveError ?? '';
  for (const line of rulesPop.querySelectorAll('.tools__sep')) line.hidden = !rules;
  popPosition(rulesPop, rulesTrigger && dockAnchor(rulesTrigger), true);
}

// A change shows at once and saves in turn; the chat's chain restarts its open chats once idle, as after a plugin change.
function commitRules(diff) {
  const state = rules;
  state.diff = diff;
  state.saveError = '';
  drawRules();
  rulesSaving = rulesSaving.then(() => deck.chainRulesSet(state.root, diff)).catch((error) => {
    state.saveError = String(error?.message ?? error);
    if (state === rules) drawRules();
  });
  queueChatRefresh(chatsOfChain(state.root), 'rules');
}

function setRule(kind, id, active) {
  commitRules(setActive(rules.diff, kind, id, active, rules[kind].inherited));
  rulesPop.querySelector(`.tools__sec[data-kind="${kind}"] input[data-id="${CSS.escape(id)}"]`)?.focus();
}

function showRules(button) {
  rulesTrigger?.setAttribute('aria-expanded', 'false');
  rulesTrigger = button;
  if (!rulesIsOpen()) rulesPop.showPopover({ source: dockAnchor(button) });
  button.setAttribute('aria-expanded', 'true');
  loadRules();
  rulesPop.querySelector('.menu__item')?.focus();
}

for (const button of document.querySelectorAll('[data-chat]')) {
  button.onclick = (event) => {
    event.preventDefault();
    if (rulesTrigger === button && rulesIsOpen()) rulesPop.hidePopover();
    else showRules(button);
  };
}
$('mcp-servers').onpointerenter = () => {
  const chat = chats.get(activeId);
  if (chat) fetchMcp(chatMcpScope(chat, chatPlace(chat)), 30_000);
};
rulesPop.addEventListener('beforetoggle', (event) => {
  if (event.newState !== 'open') return;
  for (const tool of ['rec', 'snap']) {
    // A tool that is off stays in the popover and opens its settings page, where it is turned on.
    rulesPop.querySelector(`[data-tool="${tool}"]`).dataset.off = String(!(tool === 'rec' ? recorderOn() || recorder.recording : snapOn()));
    rulesPop.querySelector(`[data-tool-keys="${tool}"]`).textContent = shortcutOf(tool).replaceAll('Plus', '+');
  }
});
rulesPop.addEventListener('toggle', (event) => {
  if (event.newState !== 'closed') return;
  rulesTrigger?.setAttribute('aria-expanded', 'false');
  rulesVisit++;
  if (document.activeElement === document.body && rulesTrigger) dockAnchor(rulesTrigger).focus();
});
rulesPop.addEventListener('click', (event) => {
  const item = event.target.closest('[data-tool]');
  if (!item) return;
  rulesPop.hidePopover();
  if (item.dataset.off === 'true') {
    openSettings('tools').then(() => document.querySelector(`#settings-dialog .navrow[data-section="tools"][data-sub="${item.dataset.tool}"]`).click());
    return;
  }
  ({ rec: toggleRecorder, snap: openSnap })[item.dataset.tool]();
});
// Settings > Extensions: MCP servers or plugins for All chats, or what one workspace or group changes on top of them.
let extKind = 'mcp';
// { type: 'all' }, or { type: 'workspace' | 'group', name, folder }: MCP lists run in the folder of one of its chats.
let extScope = { type: 'all' };
let extData = null;
let extVisit = 0;
// Saves queue on one promise, so quick changes land in order.
let extSaving = Promise.resolve();
const extSelect = $('ext-scope');
const extPicker = $('ext-picker');
const extAdd = $('ext-add');
const extSearch = extPicker.querySelector('input');
const extKey = (scope) => (scope.type === 'all' ? 'all' : `${scope.type}:${scope.name}`);
const extGroups = ['ext-inheritance', 'ext-changes', 'ext-chains'];
const groupFolder = (key) => currentIndex?.sessions.find((s) => chatsById.get(s.chatId)?.topic === key)?.cwd;
// Only a workspace or group with a chat folder can list its servers.
const extScopes = () => [
  { type: 'all' },
  ...spaceNames.map((name) => ({ type: 'workspace', name, folder: spaceFolder(name) })),
  ...groupNames.map((name) => ({ type: 'group', name, folder: groupFolder(name) })),
].filter((scope) => scope.type === 'all' || scope.folder);

function drawExtScopes() {
  const scopes = extScopes();
  extScope = scopes.find((scope) => extKey(scope) === extKey(extScope)) ?? scopes[0];
  for (const option of extSelect.querySelectorAll('option')) option.remove();
  extSelect.append(...scopes.map((scope) => {
    const name = scope.type === 'group' ? groupLabel(scope.name) : scope.name;
    const option = new Option('', extKey(scope));
    const body = node('span', 'opt', t(`extensions.scope.${scope.type}`, { name }));
    body.append(node('small', '', t(`extensions.scope.${scope.type}.hint`, { name })));
    option.append(body);
    return option;
  }));
  extSelect.value = extKey(extScope);
}

function loadExtensions(kind) {
  extKind = kind ?? extKind;
  drawExtScopes();
  drawExtensions();
}

// The sidebar menus open a workspace or group here; the toolbar opens its segment.
async function openExtensions(kind = extKind, scope = { type: 'all' }) {
  settingsSubs.extensions = kind;
  extScope = scope;
  await openSettings('extensions');
}

function drawExtensions() {
  const global = extScope.type === 'all';
  $('ext-scope').closest('section').dataset.scope = extScope.type;
  $('ext-mcp').hidden = extKind !== 'mcp';
  $('ext-plugins').hidden = extKind !== 'plugins';
  const scoped = $('ext-scoped');
  scoped.dataset.kind = extKind;
  $(`ext-${extKind}`).append(scoped);
  $('ext-inherited').open = $('ext-chains-details').open = false;
  closeExtPicker();
  extVisit++;
  extData = null;
  if (!global) {
    loadExtChains();
    return loadScoped();
  }
  if (extKind === 'mcp') openMcpDialog({ global: true });
  else openPlugins();
}

extSelect.onchange = () => {
  extScope = extScopes().find((scope) => extKey(scope) === extSelect.value) ?? { type: 'all' };
  drawExtensions();
};

const extMcpScope = ({ type, name, folder }) => ({ [type]: name, folder });

// The listing's items are the servers a scope can show.
function extMcpData(scope, result) {
  const param = extMcpScope(scope);
  return {
    scope, kind: 'mcp',
    items: result.items.map((item) => ({ ...item, full: item.id, hint: item.hint ?? t('mcp.status.not-listed') })),
    on: new Set(result.on ?? []),
    off: new Set(result.off ?? []),
    async save(on, off) {
      const saved = await deck.mcpSet(param, [...off], [...on]);
      if (saved?.error) throw new Error(saved.error);
      mcpCache.clear();
      mcpRemember(param, { ...result, on: [...on], off: [...off] });
    },
  };
}

async function extPluginData(scope) {
  const param = { [scope.type]: scope.name };
  const [result, scoped] = await Promise.all([deck.pluginsList(), deck.pluginsScopeList(param)]);
  return {
    scope, kind: 'plugins',
    items: result.plugins.map((plugin) => ({ id: plugin.id, name: plugin.id.split('@')[0], full: plugin.id, hint: plugin.description, parentOn: result.states?.[plugin.id] !== 'off' })),
    on: new Set(scoped.on),
    off: new Set(scoped.off),
    save: (on, off) => deck.pluginsScopeSet(param, [...off], [...on]),
  };
}

function extState(content) {
  $('ext-state').replaceChildren(content);
  $('ext-state').hidden = false;
  for (const id of extGroups) $(id).hidden = true;
}

async function loadScoped() {
  const visit = extVisit;
  const scope = extScope;
  await extSaving;
  if (visit !== extVisit) return;
  const show = (data) => {
    if (visit !== extVisit) return;
    extData = data;
    drawScoped();
  };
  if (extKind === 'plugins' || !mcpKnown(extMcpScope(scope))) extState(loadingState());
  try {
    if (extKind === 'plugins') return show(await extPluginData(scope));
    const param = extMcpScope(scope);
    // The last listing shows at once and a fresh one replaces it when it arrives.
    const cached = mcpKnown(param);
    if (cached) show(extMcpData(scope, cached));
    const result = await fetchMcp(param, 30_000);
    if (result?.error) throw new Error(result.error);
    if (!extData?.pending && (!cached || JSON.stringify(result) !== JSON.stringify(cached))) show(extMcpData(scope, result));
  } catch (error) {
    if (visit === extVisit && !extData) extState(emptyState(String(error?.message ?? error), () => { extState(loadingState()); loadScoped(); }));
    else if (visit === extVisit) showStatus('ext-status', String(error?.message ?? error), true);
  }
}

function extEntity(item, sub, ...controls) {
  const row = node('div', 'ent ent--plain');
  const text = node('div', 'ent__text');
  const title = node('span', 'ent__name');
  const label = node('span', '', item.name);
  if (item.full !== item.name) label.dataset.tip = item.full;
  title.append(label);
  text.append(title);
  if (sub) text.append(node('span', 'ent__sub', sub));
  const ctl = node('div', 'ent__ctl');
  ctl.append(...controls);
  row.append(text, ctl);
  return row;
}

function extAction(act, key, item, run) {
  const button = node('button', 'btn btn--ghost btn--xs', t(key));
  button.type = 'button';
  button.setAttribute('aria-label', t('extensions.action', { action: t(key), name: item.name }));
  button.dataset.act = act;
  button.dataset.id = item.id;
  button.onclick = run;
  return button;
}

const extButton = (act, id) => $('ext-scoped').querySelector(`[data-act="${act}"][data-id="${CSS.escape(id)}"]`);
const extMode = (id) => extButton('mode', id)?.querySelector('input:checked');

function setExtRule({ on, off }, id, value) {
  on.delete(id);
  off.delete(id);
  if (value === 'on') on.add(id);
  if (value === 'off') off.add(id);
}

// Apply changes immediately and serialize writes for both scoped catalogs.
function extChange(mutate, focus) {
  const data = extData;
  data.saved ??= [new Set(data.on), new Set(data.off)];
  mutate(data);
  const next = [new Set(data.on), new Set(data.off)];
  data.pending = next;
  drawScoped();
  focus?.()?.focus();
  extSaving = extSaving.then(() => data.save(...next)).then(() => {
    data.saved = next;
    showStatus('ext-status', t('common.saved'));
  }, (error) => {
    if (extData === data && data.pending === next) {
      [data.on, data.off] = data.saved.map((values) => new Set(values));
      drawScoped();
    }
    showStatus('ext-status', String(error?.message ?? error), true);
  });
}

function drawScoped() {
  const { items, on, off, scope } = extData;
  const level = scope.type;
  const changed = (id) => on.has(id) || off.has(id);
  $('ext-state').hidden = true;
  for (const id of extGroups) $(id).hidden = false;
  const inherited = items.filter((item) => item.parentOn && !changed(item.id));
  $('ext-inherit-summary').textContent = t('extensions.inherits', { count: inherited.length });
  $('ext-inherited-list').replaceChildren(...(inherited.length
    ? inherited.map((item) => extEntity(item, item.hint, extAction('change', 'extensions.change', item,
      () => extChange((data) => setExtRule(data, item.id, 'on'), () => extMode(item.id)))))
    : [node('p', 'pop-state', t('extensions.inherited.empty'))]));
  const changes = items.filter((item) => changed(item.id));
  $('ext-changes-title').textContent = t(`extensions.changes.${level}`);
  $('ext-overrides').hidden = !changes.length;
  $('ext-overrides-empty').hidden = changes.length > 0;
  $('ext-overrides-empty').querySelector('strong').textContent = t(`extensions.empty.${level}`);
  $('ext-overrides').replaceChildren(...changes.map((item) => {
    const group = extensionSegment(`ext-mode-${item.id}`, item.name, [EXT_ACTIVE, EXT_OFF], off.has(item.id) ? 'off' : 'on');
    group.dataset.act = 'mode';
    group.dataset.id = item.id;
    group.onchange = ({ target }) => extChange((data) => setExtRule(data, item.id, target.value), () => extMode(item.id));
    const reset = extAction('reset', 'extensions.reset', item, () => extChange(
      (data) => setExtRule(data, item.id),
      () => ($('ext-inherited').open ? extButton('change', item.id) : null) ?? extAdd));
    reset.className = 'btn btn--icon btn--ghost';
    reset.dataset.i18nTip = 'extensions.reset';
    reset.dataset.tip = t(reset.dataset.i18nTip);
    reset.replaceChildren(icon('undo'));
    return extEntity(item, item.hint, group, reset);
  }));
  drawExtChains(extChatRules());
  if (extPicker.matches(':popover-open')) drawExtPicker();
}

// Chats with rules of their own on top of this scope's: one row per handoff chain, named by its latest chat.
let extChains = [];
function loadExtChains() {
  return Promise.all([deck.chainRulesList(), deck.chainRulesRoots()]).then(([list, roots]) => {
    extChains = list;
    for (const id of roots) rulesRoots.add(id);
    if (extData) drawExtChains(extChatRules());
  }, (error) => deck.debugLog('extensions', `Could not list chats with their own rules: ${error}`));
}

function extChatRules() {
  return extChains.flatMap(({ root, diff }) => {
    const chat = chatsById.get(currentIndex.sessions.find((s) => s.id === root)?.chatId ?? root);
    if (!chat || !hasRules(diff, extKind)) return [];
    const place = chat.space ?? currentIndex.workspaces?.[chat.topic] ?? currentIndex.workspaces?.[chat.cwd];
    const inScope = extScope.type === 'group' ? chat.topic === extScope.name : Boolean(place) && withinSpace(place, extScope.name, currentIndex);
    return inScope ? [{ root, diff, name: chat.title, sessions: 1 + chat.earlier.length, ...chainOf(diff, extKind) }] : [];
  });
}

const setChainRules = (root, diff) => deck.chainRulesSet(root, diff).then(loadExtChains).then(() => queueChatRefresh(chatsOfChain(root), 'rules'));

// Back to the rules the chat inherits: act now, then Undo.
async function extChainReset(chain) {
  const cleared = { ...chain.diff, ...Object.fromEntries(RULE_KEYS[extKind].map((key) => [key, []])) };
  try {
    await setChainRules(chain.root, cleared);
  } catch (error) {
    return showStatus('ext-status', String(error?.message ?? error), true);
  }
  showUndo(t('extensions.chain-reset.done', { name: chain.name }), () => setChainRules(chain.root, chain.diff).catch((error) => showStatus('ext-status', String(error?.message ?? error), true)));
  (document.querySelector('#ext-chains-list [data-act="chain-reset"]') ?? $('ext-chains-summary').closest('summary')).focus();
}

function drawExtChains(chains) {
  $('ext-chains-summary').textContent = chains.length ? tp('extensions.chats', chains.length) : t('extensions.chats-none');
  const label = (id) => (extKind === 'plugins' ? id.split('@')[0] : mcpLabel(id));
  $('ext-chains-list').replaceChildren(...(chains.length
    ? chains.map((chain) => extEntity({ id: chain.root, name: chain.name, full: chain.name },
      tp('extensions.chain.meta', chain.sessions, { rules: [...chain.on.map((id) => `+${label(id)}`), ...chain.off.map((id) => `\u2212${label(id)}`)].join(', ') }),
      extAction('chain-reset', 'extensions.reset', { id: chain.root, name: chain.name }, () => extChainReset(chain))))
    : (() => {
      const box = node('div', 'empty');
      box.append(node('strong', '', t('extensions.chats-empty')), node('p', 'row__hint', t(`extensions.chats-hint.${extScope.type}`)));
      return [box];
    })()));
}

const extPosition = () => popPosition(extPicker, extAdd);

// The catalog is every extension of All chats; this scope's picker lists the ones not on here.
function drawExtPicker() {
  const { items, on, off } = extData;
  const query = extSearch.value.trim().toLowerCase();
  const list = items.filter((item) => !on.has(item.id) && !off.has(item.id) && item.name.toLowerCase().includes(query));
  extPicker.querySelector('.catalog-list').replaceChildren(...(list.length ? list.map((item) => {
    const row = node('div', 'pop-row');
    const add = extAction('pick', 'common.add', item, () => {
      extPicker.hidePopover();
      extChange((data) => setExtRule(data, item.id, 'on'), () => extMode(item.id) ?? extAdd);
    });
    row.append(node('span', 'pop-row__text', item.name), add);
    return row;
  }) : [node('p', 'pop-state', t(query ? 'extensions.picker.no-match' : 'extensions.picker.none'))]));
  extPosition();
}

function closeExtPicker() {
  if (extPicker.matches(':popover-open')) extPicker.hidePopover();
}

extAdd.onclick = (event) => {
  event.preventDefault();
  if (extPicker.matches(':popover-open')) return closeExtPicker();
  if (!extData) return;
  extSearch.value = '';
  extPicker.showPopover({ source: extAdd });
  extAdd.setAttribute('aria-expanded', 'true');
  drawExtPicker();
  extSearch.focus();
};
extPicker.addEventListener('toggle', () => {
  if (!extPicker.matches(':popover-open')) extAdd.setAttribute('aria-expanded', 'false');
});
extSearch.oninput = drawExtPicker;
addEventListener('resize', extPosition);

$('settings-admin').onchange = async (event) => {
  if (event.target.checked) {
    event.target.checked = false; // Stays off until the warning is accepted.
    if (!await askAdmin()) return;
    event.target.checked = true;
  }
  localStorage.setItem('runAsAdmin', event.target.checked);
  if (!event.target.checked) localStorage.removeItem(BOTH_ACCEPTED);
  for (const chat of chats.values()) drawChat(chat);
};
$('settings-details-refresh').onchange = (event) => {
  localStorage.setItem('detailsRefresh', event.target.value);
  startInfoClock();
};
$('settings-roles').onchange = (event) => deck.setRoles(event.target.checked);
for (const [id, key] of [['settings-mic', 'allowMic'], ['settings-clipboard', 'allowClipboard']]) {
  $(id).onchange = (event) => {
    localStorage.setItem(key, event.target.checked);
    applyPermissions();
  };
}
// The preview offers six presets; each is one of the saved accents. The range picks any other hue (saved as its number).
const ACCENT_PRESETS = [80, 147.5, 192.5, 260, 305, 350];
for (const [name, hue, lightness = '82%', chroma = 0.15] of ACCENTS.filter(([, hue]) => ACCENT_PRESETS.includes(hue))) {
  const swatch = Object.assign(document.createElement('input'), { type: 'radio', name: 'accent', value: hue });
  swatch.className = 'swatch';
  swatch.setAttribute('aria-label', name);
  swatch.dataset.tip = name;
  swatch.style.setProperty('--sw', `oklch(${lightness} ${chroma} ${hue})`);
  $('settings-accent').append(swatch);
}
function syncAccentRow() {
  const hue = accentHue();
  for (const swatch of $('settings-accent').children) swatch.checked = Number(swatch.value) === hue;
  $('settings-hue').value = hue;
  $('settings-hue').style.setProperty('--fill', `${hue / 3.6}%`);
}
$('settings-accent').onchange = (event) => {
  localStorage.setItem('accentHue', event.target.value);
  applyAccent();
  syncAccentRow();
};
$('settings-hue').oninput = (event) => {
  localStorage.setItem('accentHue', event.target.value);
  applyAccent();
  syncAccentRow();
};
// Settings > System > Stored sessions: how long the Deck keeps its own copy of each session (archive.rs prunes), and what the copies weigh.
const RETENTION_PRESETS = ['30', '90', '365'];
let retention = 'forever';
let retentionCustom = false;
let archiveSizeRun = 0;
function drawRetention() {
  const select = $('settings-retention');
  const preset = retention === 'forever' || RETENTION_PRESETS.includes(String(retention));
  select.value = retentionCustom || !preset ? 'custom' : String(retention);
  $('settings-retention-days-field').hidden = select.value !== 'custom';
  if (select.value === 'custom') $('settings-retention-days').value = typeof retention === 'number' ? retention : $('settings-retention-days').value || 180;
  const note = $('settings-retention-note');
  note.querySelector('span').textContent = t(select.value === 'forever' ? 'settings.storage.retention.forever-note' : 'settings.storage.retention.warn');
  note.hidden = false;
}
async function drawArchiveSize() {
  const run = ++archiveSizeRun;
  const size = $('settings-archive-size');
  $('settings-archive-size-retry').hidden = true;
  size.textContent = t('settings.storage.size.loading');
  try {
    const bytes = await deck.archiveSize();
    if (run === archiveSizeRun) size.textContent = t('settings.storage.size.value', { size: sizeText(bytes) });
  } catch {
    if (run !== archiveSizeRun) return;
    size.textContent = t('settings.storage.size.error');
    $('settings-archive-size-retry').hidden = false;
  }
}
async function loadRetention() {
  const select = $('settings-retention');
  select.disabled = true;
  drawArchiveSize();
  try {
    retention = await deck.getSessionRetention();
  } catch (error) {
    showStatus('retention-status', t('settings.storage.retention.error', { error }), true);
  }
  retentionCustom = false;
  drawRetention();
  select.disabled = false;
}
async function saveRetention(value) {
  try {
    await deck.setSessionRetention(value);
    retention = value;
    showStatus('retention-status', '');
  } catch (error) {
    showStatus('retention-status', t('settings.storage.retention.error', { error }), true);
  }
  drawRetention();
}
$('settings-retention').onchange = (event) => {
  const value = event.target.value;
  retentionCustom = value === 'custom';
  // Custom waits for a number: nothing is saved, and so nothing is deleted, until then.
  if (retentionCustom) {
    drawRetention();
    $('settings-retention-days').focus();
    return;
  }
  saveRetention(value === 'forever' ? value : Number(value));
};
$('settings-retention-days').onchange = (event) => {
  const days = Number(event.target.value);
  if (!Number.isInteger(days) || days < 1 || days > 36500) return drawRetention();
  saveRetention(days);
};
$('settings-archive-size-retry').onclick = drawArchiveSize;
$('settings-mouse').onchange = async (event) => {
  if (event.target.checked) {
    event.target.checked = false; // Stays off until the warning is accepted.
    if (!await askConfirm(t('settings.chats.mouse.confirm.title'), t('settings.chats.mouse.confirm.text'), t('settings.chats.mouse.confirm.action'))) return;
    event.target.checked = true;
  }
  deck.setMouse(event.target.checked);
};
$('settings-artifacts').onchange = (event) => deck.setArtifacts(event.target.checked);
$('settings-workflows').onchange = (event) => deck.setWorkflows(event.target.checked);
const VOICE_NOTICES = {
  local: [t('voice.confirm.local.title'), t('voice.confirm.local.text'), t('voice.confirm.local.action')],
  anthropic: [t('voice.confirm.anthropic.title'), t('voice.confirm.anthropic.text'), t('voice.confirm.anthropic.action')],
};
$('settings-voice').onchange = async (event) => {
  const choice = event.target.value;
  event.target.value = voiceMode(); // Stays as it was until the notice is accepted.
  if (await setVoiceMode(choice)) event.target.value = choice;
};
$('settings-voice-model').onchange = (event) => {
  localStorage.setItem('voiceModel', event.target.value);
  checkVoice();
};
function drawSettingsVolume(input) {
  input.style.setProperty('--fill', `${input.value}%`);
  $('settings-volume-value').value = t('common.percent', { percent: input.value });
}
$('settings-volume').oninput = (event) => drawSettingsVolume(event.target);
$('settings-volume').onchange = (event) => {
  localStorage.setItem('notifyVolume', event.target.value);
  chime(Number(event.target.value));
};
checkVoice();
$('settings-voice-language').onchange = (event) => localStorage.setItem('voiceLanguage', event.target.value);
$('settings-frugal').onchange = (event) => localStorage.setItem('startWithFrugal', event.target.checked);
$('settings-import-external').onclick = async () => {
  $('settings-import-external').disabled = true;
  try {
    const ids = (await deck.getAllSessions()).filter((s) => !s.deck).map((s) => s.id);
    await deck.importSessions(ids);
    const count = ids.length;
    showStatus('import-status', tp('settings.general.external.imported', count));
  } catch (error) {
    showStatus('import-status', t('settings.general.external.error', { error }), true);
  } finally { updateExternalCount(); }
};
$('settings-ai-excerpts').onchange = (event) => localStorage.setItem('aiSearchExcerpts', event.target.checked);
$('settings-reopen').onchange = (event) => localStorage.setItem('reopenChats', event.target.checked);
const localeName = (tag) => {
  const name = new Intl.DisplayNames([tag], { type: 'language' }).of(tag);
  return name[0].toLocaleUpperCase(tag) + name.slice(1);
};
const systemLanguage = new Option('', '');
systemLanguage.append(icon('monitor'), t('settings.general.language.auto'), node('small', '', t('settings.general.language.current', { language: localeName(pickLanguage(null)) })));
$('settings-language').append(systemLanguage, node('hr'), ...languages.map((tag) => {
  const option = new Option('', tag);
  option.append(icon('languages'), localeName(tag), node('small', '', tag));
  return option;
}));
$('settings-language').value = languages.includes(localStorage.getItem('language')) ? localStorage.getItem('language') : '';
$('settings-language').onchange = (event) => {
  if (event.target.value) localStorage.setItem('language', event.target.value);
  else localStorage.removeItem('language');
  location.reload();
};
$('settings-tooltips').onchange = (event) => {
  localStorage.setItem('tooltipPlacement', event.target.value);
  aimTooltip(null);
};
$('settings-always-trust').onchange = (event) => {
  if (!event.target.checked) {
    localStorage.setItem('alwaysTrust', false);
    return;
  }
  event.target.checked = false; // Stays off until the warning is accepted.
  $('trust-dialog').returnValue = '';
  $('trust-dialog').showModal();
};
$('trust-dialog').onclose = () => {
  if ($('trust-dialog').returnValue !== 'trust') return;
  localStorage.setItem('alwaysTrust', true);
  $('settings-always-trust').checked = true;
};
const searchField = $('search');
async function openSearch(text = '') {
  searchField.value = '';
  const opening = togglePalette();
  paletteQuery.value = text;
  await opening;
  if (text && palette.open) searchMessages();
}
searchField.onclick = () => openSearch();
searchField.oninput = () => openSearch(searchField.value);
searchField.onkeydown = (event) => {
  if (event.key !== 'Enter' && event.key !== 'ArrowDown') return;
  event.preventDefault();
  openSearch();
};
$('path').onclick = () => {
  const chat = chats.get(activeId);
  if (chat) deck.openLink(chat.cwd);
};
function showChatHistory() {
  const session = currentIndex?.sessions?.find((s) => s.id === activeId);
  if (!session) return;
  showPalette(async () => currentIndex.sessions.filter((s) => s.chatId === session.chatId), resumeSession, t('palette.history-prompt'));
}
function linkChat(anchor) {
  const activeSession = currentIndex?.sessions?.find((s) => s.id === activeId);
  if (!activeSession) return;
  const otherChats = async () => groupChats(await deck.getAllSessions()).filter((c) => c.chatId !== activeSession.chatId);
  if (!activeSession.parentId) {
    showPalette(otherChats, linkTo, t('palette.link-prompt'));
    return;
  }
  const { left, bottom } = anchor.getBoundingClientRect();
  openMenu(left, bottom + 4, [
    { label: t('organize.move-chat'), run: () => showPalette(otherChats, (target) => {
      deck.link(activeSession.id, target.id);
      showUndo(t('organize.moved', { title: target.title }));
    }, t('palette.move-prompt')) },
    { label: t('organize.unlink.label'), run: () => {
      deck.link(activeSession.id, null);
      showUndo(t('organize.unlinked'));
    } },
  ]);
}
async function linkTo(target) {
  const activeSession = currentIndex?.sessions?.find((s) => s.id === activeId);
  deck.link(activeSession.chatId, target.id);
  showUndo(t('organize.linked', { title: target.title }));
}
// v3 Organize: Sort by (Recent, Name), then Group by (Workspace: the Projects tree; Folder: one group per folder).
$('sort').onclick = () => openAnchoredMenu($('sort'), [
  { head: t('sort.by.label') },
  ...['recent', 'name'].map((order) => ({ label: t(`sort.by.${order}`), checked: sideSort === order, run: () => setSideSort(order) })),
  { separator: true },
  { head: t('sort.view.label') },
  ...['topics', 'folders'].map((view) => ({ label: t(`sort.view.${view}.label`), tip: t(`sort.view.${view}.tip`), checked: sessionView === view, run: () => setSessionView(view) })),
]);
// Deck Rec (Settings > Tools, off by default): the toolbar button and the shortcut open its window (rec.html). While it
// records, the button shows the time and still opens it, and the shortcut stops the recording.
const recorderOn = () => localStorage.getItem('recorder') === 'true';
// Whether a tool's button sits next to the chat. On unless turned off, so a tool switched on before this setting keeps its button.
const toolBarOn = (tool) => localStorage.getItem(`${tool}Bar`) !== 'false';
const settle = (call) => call.catch((error) => ({ error: String(error) }));
// Set while a recording is being prepared for a chat: shows the transcription progress.
let onTranscribe = null;
const clock = (ms) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}`;
// The recorded time (pauses left out) as of the last 'recorder-state', and when that came.
let recorder = { recording: false, paused: false, ms: 0, at: 0 };
let recorderTimer = null;
// Deck Rec's options, which rec.mjs keeps in localStorage.
// Deck Rec's speech engine: its own choice, else the one picked for dictation.
const recEngine = () => deckRec().engine ?? (voiceMode() === 'anthropic' ? 'anthropic' : 'local');

function deckRec() {
  try {
    return JSON.parse(localStorage.getItem('deckRec')) ?? {};
  } catch {
    return {};
  }
}

function drawRecorder() {
  const button = $('record');
  const on = recorder.recording;
  // Turned off mid-recording, the button stays until the recording stops.
  button.hidden = !(recorderOn() && toolBarOn('recorder')) && !on;
  button.classList.toggle('btn--icon', !on);
  if (on) button.setAttribute('aria-pressed', 'true');
  else button.removeAttribute('aria-pressed');
  button.setAttribute('aria-label', t(on ? 'recorder.open.label' : 'recorder.button.label'));
  button.dataset.tip = t(on ? 'recorder.open.tip' : 'recorder.button.tip');
  $('settings-recordings').disabled = !recorderOn();
  $('settings-recorder-keys').disabled = !recorderOn();
  $('settings-recorder-bar').disabled = !recorderOn();
  // A recording can outlive every chat, so its button keeps the readout open.
  $('readout').hidden = !chats.get(activeId) && !on;
  $('record-time').hidden = !on;
  syncRecorderClock();
}

function syncRecorderClock() {
  clearInterval(recorderTimer);
  if (document.hidden || !recorder.recording) return;
  const tick = () => { $('record-time').textContent = clock(recorder.ms + (recorder.paused ? 0 : Date.now() - recorder.at)).padStart(5, '0'); };
  tick();
  if (!recorder.paused) recorderTimer = setInterval(tick, 1000);
}

function openRec(tab) {
  settle(window.__TAURI__.core.invoke('rec_open', tab ? { tab } : {})).then((result) => {
    if (result?.error) showUndo(t('recorder.open-failed', { error: result.error }), null, true);
  });
}

const toggleRecorder = () => (recorder.recording ? stopRecorder() : openRec());

async function stopRecorder() {
  const result = await settle(deck.recorderStop());
  if (result.error) showUndo(t('recorder.stop-failed', { error: result.error }), null, true);
}

settle(deck.recorderState()).then((state) => {
  if (!state.error) recorder = { recording: state.recording, paused: state.paused === true, ms: state.ms ?? 0, at: Date.now() };
  drawRecorder();
});
deck.onRecorderTranscribe((done, total) => onTranscribe?.(done, total));
window.__TAURI__.event.listen('recorder-state', ({ payload: { state, ms, id } }) => {
  const started = state === 'recording' && !recorder.recording;
  recorder = { recording: state !== 'stopped', paused: state === 'paused', ms: ms ?? 0, at: Date.now() };
  drawRecorder();
  if (state === 'stopped') stopListener(id ?? null);
  if (!started) return;
  // Anthropic voice hears the microphone only when Deck Rec records it and transcribes.
  // frugal: the listener starts with the recording, so Claude Code's own start-up seconds go untranscribed.
  const options = deckRec();
  startListener();
  if (listener) {
    listener.mic = options.mic === true && options.transcribe !== false;
    listener.gain = options.micGain || 1;
    if (!listener.mic) stopListener(null);
  }
});
// The older event still says when the window being recorded closed.
deck.onRecorderState((state) => {
  if (!state.closed) return;
  showUndo(t('recorder.source-closed'), null, true);
  openRec('lib');
});
window.__TAURI__.event.listen('rec-send', ({ payload }) => sendRecording(payload?.id));

$('record').onclick = () => openRec();
$('settings-recorder').onchange = (event) => {
  localStorage.setItem('recorder', event.target.checked);
  drawRecorder();
};
$('settings-recorder-bar').onchange = (event) => {
  localStorage.setItem('recorderBar', event.target.checked);
  drawRecorder();
};
$('settings-recordings').onclick = () => openRec('lib');

// Deck Snap (Settings > Tools, off by default): the toolbar button opens its window (snap.html), and while it is on,
// Alt+Shift+S captures from any app (snap.rs holds that global hotkey).
function snapOn() { return localStorage.getItem('snap') === 'true'; }
function callSnap(command, args) { return settle(window.__TAURI__.core.invoke(command, args)); }
function snapWarning(id, text) {
  const warning = $(id);
  warning.hidden = !text;
  warning.querySelector('span').textContent = text ?? '';
}

function drawSnap() {
  const on = snapOn();
  $('screenshot').hidden = !(on && toolBarOn('snap'));
  $('settings-screenshots').disabled = !on;
  $('settings-snap-keys').disabled = !on;
  $('settings-snap-bar').disabled = !on;
  const combo = shortcutOf('snap');
  callSnap('snap_hotkey', { on, combo }).then((result) => {
    if (result.error) return snapWarning('settings-snap-warn', t('snap.hotkey.failed', { error: result.error }));
    snapWarning('settings-snap-warn', result.failed.length ? t('snap.hotkey.taken', { keys: result.failed.join(', ') }) : null);
  });
}

async function showSnapFolder() {
  const result = await callSnap('snap_folder');
  if (!result.error) $('settings-snap-folder').textContent = result.folder.split(/[\\/]/).filter(Boolean).slice(-2).join('\\');
}

// Deck Snap's Send to chat: the saved image, or the text it read, goes into the open chat's prompt, unsent.
// Deck Snap's Send to: the chat it names when that chat is still running, else the active one.
function sendSnap({ path, text, chat: target } = {}) {
  const chosen = chats.get(target);
  const chat = chosen?.state === 'running' ? chosen : chats.get(activeId);
  if (chat?.state !== 'running') return { error: t('snap.no-chat') };
  if (chat === chosen && target !== activeId) activate(target);
  if (path) attach(chat, [path]);
  else if (text) {
    chat.term.paste(text);
    backToTerminal(chat);
    chat.term.focus();
  } else return { error: t('snap.send.failed') };
  if (settingsDialog.open) settingsDialog.close();
  return { folder: folderName(chat.cwd) };
}
window.__TAURI__.event.listen('snap-send', ({ payload }) => window.__TAURI__.event.emitTo('snap', 'snap-sent', sendSnap(payload)));
// The running chats for Deck Snap's Send to, the active one first.
window.__TAURI__.event.listen('snap-chats', () => window.__TAURI__.event.emitTo('snap', 'snap-chats', [...chats.values()]
  .filter((chat) => chat.state === 'running')
  .sort((a, b) => (b.id === activeId) - (a.id === activeId))
  .map((chat) => ({ id: chat.id, title: chat.name || chat.title, folder: folderName(chat.cwd), active: chat.id === activeId }))));

const openSnap = async () => {
  const result = await callSnap('snap_open');
  if (result.error) showUndo(t('snap.open-failed', { error: result.error }), null, true);
};
$('screenshot').onclick = openSnap;
$('settings-snap').onchange = (event) => {
  localStorage.setItem('snap', event.target.checked);
  drawSnap();
};
$('settings-snap-bar').onchange = (event) => {
  localStorage.setItem('snapBar', event.target.checked);
  drawSnap();
};
$('settings-screenshots').onclick = async () => {
  const result = await callSnap('snap_reveal');
  snapWarning('settings-snap-folder-warn', result.error ? t('rec.reveal.failed', { error: result.error }) : null);
};
drawSnap();

// Anthropic voice for the recorder's mic: a hidden Claude Code holds Space while recording and its prompt is read after each phrase.
// frugal: Claude Code records the Windows default mic, so a different recorder mic is not what it hears.
let listener = null;
let voiceSaving = null;
const listenWait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const promptReady = (rows) => promptRow(rows) !== -1;

// Viewport rows from cells; dim cells (the prompt's placeholder) are left out unless asked for.
function screenRows(term, dim = false) {
  const buffer = term.buffer.active;
  const cell = buffer.getNullCell();
  return Array.from({ length: term.rows }, (_, row) => {
    const line = buffer.getLine(buffer.viewportY + row);
    let text = '';
    for (let x = 0; line && x < line.length; x++) {
      if (line.getCell(x, cell) && (dim || !cell.isDim())) text += cell.getChars() || (cell.getWidth() ? ' ' : '');
    }
    return text.trimEnd();
  });
}

deck.onData((id, data) => {
  const l = listener;
  if (l?.id !== id) return;
  l.term.write(data, () => answerTrustPrompt(l, true));
});
deck.onExit((id) => {
  if (listener?.id !== id) return;
  if (!listener.stopping) deck.debugLog('voice', `listener exited: ${screenRows(listener.term, true).filter(Boolean).slice(-6).join(' | ')}`, true);
  listener.dead = true;
  clearTimeout(listener.trustTimer);
  clearInterval(listener.hold);
});

function startListener() {
  if (listener || recEngine() !== 'anthropic') return;
  const l = (listener = { id: crypto.randomUUID(), term: new Terminal({ cols: 120, rows: 30 }), segments: [], mic: false });
  // Claude Code waits for the terminal's replies (the cursor position query) before it draws.
  l.term.onData((data) => deck.input(l.id, data));
  l.starting = (async () => {
    const result = await settle(deck.listen(l.id));
    // Without a listener the Rust side falls back to whisper.
    if (result?.error) {
      deck.debugLog('voice', `listener failed: ${result.error}`, true);
      l.dead = true;
      return;
    }
    try {
      l.stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: true } });
    } catch (error) {
      deck.debugLog('voice', `listener mic failed: ${error}`, true);
      l.dead = true;
      return;
    }
    l.context = new AudioContext();
    l.analyser = l.context.createAnalyser();
    l.analyser.fftSize = 1024;
    l.context.createMediaStreamSource(l.stream).connect(l.analyser);
    l.samples = new Float32Array(l.analyser.fftSize);
    l.tick = setInterval(() => listenTick(l), 50);
    deck.debugLog('voice', 'listener ready');
  })();
}

function listenTick(l) {
  if (l.dead || l.collecting || !l.mic || !recorder.recording) return;
  const now = Date.now();
  if (!l.hold) {
    if (!promptReady(screenRows(l.term))) {
      if (now - (l.screenLogged ?? 0) > 10000) {
        l.screenLogged = now;
        deck.debugLog('voice', `waiting for the prompt: ${screenRows(l.term, true).filter(Boolean).join(' | ')}`);
      }
      return;
    }
    l.hold = setInterval(() => deck.input(l.id, ' '), HOLD_MS);
    l.holdStart = now;
    deck.debugLog('voice', 'hold');
    l.speechStart = null;
    return;
  }
  // The boost the user picked says the mic is quiet, so it lowers the gate too.
  // frugal: a fixed RMS gate; an adaptive noise floor is the upgrade.
  l.analyser.getFloatTimeDomainData(l.samples);
  if (Math.sqrt(l.samples.reduce((sum, sample) => sum + sample * sample, 0) / l.samples.length) > 0.01 / (l.gain || 1)) {
    l.speechStart ??= now;
    l.lastSpeech = now;
  }
  if ((l.speechStart && now - l.lastSpeech > 800) || now - l.holdStart > 25000) releaseHold(l);
}

function releaseHold(l) {
  clearInterval(l.hold);
  l.hold = null;
  // The gate can miss a quiet voice that /voice still heard, so every hold is read.
  l.collecting = collectPhrase(l, l.speechStart ?? l.holdStart, l.speechStart ? l.lastSpeech : Date.now()).finally(() => { l.collecting = null; });
}

// The transcript is typed into the prompt: it is read once it stops changing, then cleared for the next phrase.
async function collectPhrase(l, start, end) {
  const begin = Date.now();
  let text = '';
  let since = begin;
  while (Date.now() - begin < 10000) {
    await listenWait(200);
    // The listening meter (a block character) is not text.
    const now = dictatedText(screenRows(l.term)).replace(/[\u2581-\u2588]/g, '').trim();
    if (now !== text) {
      text = now;
      since = Date.now();
    } else if (text ? Date.now() - since >= 1000 : Date.now() - begin >= 4000) break;
  }
  deck.debugLog('voice', `phrase ${text ? text.length : 'empty'}, ${l.speechStart ? 'speech' : 'no speech'} heard`);
  // An empty phrase after speech is usually a /voice message (an error or a limit) on the screen.
  if (!text && l.speechStart) deck.debugLog('voice', `screen: ${screenRows(l.term, true).filter(Boolean).slice(-6).join(' | ')}`);
  text = afterLeftover(text, l.leftover);
  if (text) l.segments.push({ start, end, text });
  // Ctrl+U clears one row of a wrapped prompt, so it repeats until the box is empty; what stays is cut from the next phrase.
  for (let tries = 0; tries < 12; tries++) {
    deck.input(l.id, '\x15');
    await listenWait(300);
    l.leftover = dictatedText(screenRows(l.term)).replace(/[\u2581-\u2588]/g, '').trim();
    if (!l.leftover) break;
  }
}

function stopListener(recordingId) {
  const l = listener;
  if (!l || l.stopping) return voiceSaving;
  l.stopping = true;
  clearTimeout(l.trustTimer);
  voiceSaving = (async () => {
    await l.starting;
    clearInterval(l.tick);
    if (l.hold && !l.dead) releaseHold(l);
    else clearInterval(l.hold);
    await l.collecting;
    deck.debugLog('voice', `listener stopped: ${l.segments.length} phrases, recording ${recordingId ?? 'none'}${l.dead ? ', dead' : ''}`, l.dead || !l.segments.length);
    if (recordingId && l.segments.length) {
      const result = await settle(deck.recorderVoice(recordingId, l.segments));
      if (result?.error) deck.debugLog('voice', `segments failed: ${result.error}`, true);
    }
    deck.kill(l.id);
    l.stream?.getTracks().forEach((track) => track.stop());
    l.context?.close();
    l.term.dispose();
    if (listener === l) listener = null;
  })();
  return voiceSaving;
}

// Deck Rec's "To chat": the timeline, the audio tracks and the key frames go into the open chat's prompt, unsent.
async function sendRecording(id) {
  const chat = chats.get(activeId);
  if (!id || chat?.state !== 'running') return showUndo(t('recordings.no-chat'), null, true);
  showUndo(t('recordings.sending'), null, true);
  await voiceSaving;
  const status = voiceMode() !== 'off' || recEngine() === 'local' ? await settle(deck.voiceStatus(voiceModel())) : null;
  const local = Boolean(status && !status.error && status.needs === 0);
  onTranscribe = (done, total) => showUndo(t('recordings.transcribing', { done: clock(Math.min(done, total)), total: clock(total) }), null, true);
  const result = await settle(deck.recorderForChat(id, local ? voiceModel() : null, local ? deckRec().language ?? 'auto' : null));
  onTranscribe = null;
  if (result.error) return showUndo(t('recordings.send-failed', { error: result.error }), null, true);
  notifications.closeKey('undo');
  if (settingsDialog.open) settingsDialog.close();
  // One readable line: what it is, then the timeline and the key frames it lists.
  const [timeline, ...frames] = result.files;
  const said = result.transcript ? 'Timeline and what was said' : 'Timeline (no speech transcript)';
  if (chat.state === 'running') {
    chat.term.paste(`Screen recording from ${result.recorded} (${result.length}). ${said}: ${attachment(timeline)} ${(result.audio || []).map((file) => `Audio track (WAV): "${file}" `).join('')}Key frames, in order: ${frames.map(attachment).join(' ')} `);
    chat.term.focus();
  }
  if (!result.transcript) showUndo(t('recordings.no-transcript'), null, true);
}
const startInSessions = async () => startChat(await deck.defaultFolder());
const startInPicked = async () => startChat(await deck.pickFolder());
$('new').onclick = startInSessions;
$('update-badge').onclick = () => openSettings('updates');
$('start').onclick = startInSessions;
$('pick').onclick = startInPicked;
$('settings-open').onclick = () => openSettings();
const newMore = $('new-more');
newMore.onclick = () => {
  if (newMore.ariaExpanded === 'true') return menu.hidePopover();
  const spaces = spaceNames.map((name) => ({
    label: t('sidebar.new-chat', { label: name }),
    icon: 'workspace',
    run: async () => startChat(spaceFolder(name) ?? await deck.defaultFolder(), undefined, name),
  }));
  openAnchoredMenu(newMore, [
    { label: t('bar.new.label'), run: startInSessions, icon: 'plus' },
    { label: t('menu.new-in-folder'), run: startInPicked, icon: 'folder' },
    ...(spaces.length ? [{ separator: true }, ...spaces] : []),
  ]);
};

let tasksLoad = 0;
// Every delegate job, from any chat: how many each account took today and in all, newest first.
async function openTasks() {
  const load = ++tasksLoad;
  const summary = $('tasks-summary');
  $('tasks-list').replaceChildren();
  $('tasks-retry').hidden = true;
  summary.classList.remove('empty');
  summary.classList.add('is-loading');
  summary.textContent = t('tasks.loading');
  // v3: no delegate tasks group until there is a task or an error; Activity's empty state covers it.
  const group = $('tasks-list').closest('.group');
  group.hidden = true;
  const tasks = await deck.allTasks().catch(() => null);
  if (load !== tasksLoad || !settingsDialog.open) return;
  summary.classList.remove('is-loading');
  group.hidden = Boolean(tasks && !tasks.length);
  if (!tasks) {
    summary.classList.add('empty');
    summary.textContent = t('tasks.error');
    $('tasks-retry').hidden = false;
    return;
  }
  const delegated = tasks.filter((task) => !isLocal(task));
  const local = tasks.filter((task) => isLocal(task));
  const today = new Date().toDateString();
  const counts = new Map();
  for (const task of delegated) {
    const name = taskAccount(task) || t('tasks.unknown');
    const count = counts.get(name) ?? { all: 0, today: 0 };
    count.all += 1;
    if (task.updatedAt && new Date(task.updatedAt).toDateString() === today) count.today += 1;
    counts.set(name, count);
  }
  const todayTotal = [...counts.values()].reduce((sum, count) => sum + count.today, 0);
  const byAccount = [...counts].sort((a, b) => b[1].all - a[1].all).map(([name, count]) => {
    const account = tp('tasks.account-count', count.all, { name });
    return count.today ? tp('tasks.account-today', count.today, { account }) : account;
  });
  summary.classList.toggle('empty', !delegated.length);
  if (delegated.length) {
    const today = tp('tasks.today', todayTotal);
    const total = tp('tasks.summary', delegated.length, { today, accounts: byAccount.join(' · ') });
    summary.textContent = local.length ? tp('tasks.summary-local', local.length, { total }) : total;
  } else {
    summary.textContent = t('tasks.empty');
  }
  const rows = delegated.map((task) => taskRow(task));
  if (local.length) {
    const fold = node('details', 'sec tasks__local');
    const summary = document.createElement('summary');
    summary.append(tp('tasks.local-heading', local.length), ' ', node('span', 'sec__sum', String(local.length)), disclosure());
    fold.append(summary, ...local.map((task) => taskRow(task)));
    rows.push(fold);
  }
  $('tasks-list').replaceChildren(...rows);
}
$('tasks-retry').onclick = openTasks;
let updateCheck;
let updatesBusy = false;
// Force skips the 10 minutes the backend reuses GitHub's answers for.
function checkUpdates(force = false) {
  return updateCheck ??= deck.checkUpdates(force).then((found) => {
    deckUpdateAvailable = Boolean(found?.local || found?.remote || found?.frugalLatest?.newer);
    drawUpdateBadge();
    noticeUpdate(found);
    return found;
  }, (error) => {
    deckUpdateAvailable = false;
    drawUpdateBadge();
    throw error;
  }).finally(() => { updateCheck = null; });
}
function pollUpdates() {
  checkUpdates().catch(() => {});
}

function lockUpdates(button, locked) {
  updatesBusy = locked;
  for (const control of document.querySelectorAll('#settings-updates button, #settings-claude-code button')) control.disabled = locked;
  button.disabled = locked;
  if (locked) button.setAttribute('aria-busy', 'true');
  else button.removeAttribute('aria-busy');
}

function drawUpdateBadge() {
  $('update-badge').hidden = !topBarOn('update') || !(deckUpdateAvailable || notifications.has(CLAUDE_UPDATE_NOTICE) || claudeUpdateWithoutNotice);
}

// Settings > Tools > Top bar: which of the top bar's buttons may show. Settings is always there; the notices and update
// buttons also wait until there is something to show.
const topBarOn = (name) => localStorage.getItem(`topBar.${name}`) !== 'false';
function drawTopBar() {
  $('new').closest('.newgrp').hidden = !topBarOn('new');
  $('notices-open').hidden = !topBarOn('notices') || !notices.length;
  drawUpdateBadge();
}
function drawTopBarSettings() {
  for (const name of ['new', 'notices', 'update']) $(`settings-topbar-${name}`).checked = topBarOn(name);
}
// Sign-in notices is the plugin's notices.global setting, saved with the other Frugale rows.
for (const name of ['new', 'update']) {
  $(`settings-topbar-${name}`).onchange = (event) => {
    localStorage.setItem(`topBar.${name}`, event.target.checked);
    drawTopBar();
  };
}
$('new').closest('.newgrp').hidden = !topBarOn('new');

function newerClaude(version, previous) {
  if (!version || !previous || version === previous) return false;
  const parts = (text) => text.split('+', 1)[0].split(/-(.*)/, 2);
  const [release, prerelease] = parts(version);
  const [oldRelease, oldPrerelease] = parts(previous);
  const compare = (left, right) => {
    const a = left.split('.');
    const b = right.split('.');
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      if (a[i] === b[i]) continue;
      const an = /^[0-9]+$/.test(a[i]);
      const bn = /^[0-9]+$/.test(b[i]);
      if (an && bn) return BigInt(a[i]) > BigInt(b[i]);
      if (an !== bn) return bn;
      return a[i] > b[i];
    }
    return a.length > b.length;
  };
  if (release !== oldRelease) return compare(release, oldRelease);
  if (!prerelease || !oldPrerelease) return !prerelease && Boolean(oldPrerelease);
  return compare(prerelease, oldPrerelease);
}

function olderClaudeChats() {
  return [...chats.values()].filter((chat) => ['starting', 'running'].includes(chat.state) && newerClaude(claudeVersion, chat.claudeVersion));
}

function drawClaudeRestarts() {
  const open = olderClaudeChats();
  const counts = new Map();
  for (const chat of open) counts.set(chat.claudeVersion, (counts.get(chat.claudeVersion) ?? 0) + 1);
  const lines = [...counts].map(([old, count]) => tp('update.claude.warning', count, { version: claudeVersion, old }));
  const warning = $('update-claude-warnings');
  if (warning.textContent !== lines.join('')) warning.replaceChildren(...lines.map((line) => node('p', 'row__warn', line)));
  warning.hidden = !open.length;
  $('update-claude-restart').hidden = !open.length;
  if (open.length) claudeHadOldChats = true;
  else if (claudeHadOldChats) {
    claudeHadOldChats = false;
    claudeUpdateWithoutNotice = false;
    notifications.closeKey(CLAUDE_UPDATE_NOTICE);
    drawUpdateBadge();
  }
}

function recordClaudeVersion(version, beforeUpdate) {
  claudeVersion = version;
  const hint = $('update-claude-hint');
  delete hint.dataset.i18n;
  hint.classList.remove('is-loading');
  hint.textContent = t('update.claude.hint', { version });
  $('update-claude-retry').hidden = true;
  drawClaudeRestarts();
  const seen = localStorage.getItem(CLAUDE_LAST_SEEN);
  const previous = seen ?? beforeUpdate;
  const updated = newerClaude(version, previous);
  if (!seen || updated) {
    localStorage.setItem(CLAUDE_LAST_SEEN, version);
    if (updated) {
      const shown = notify({
        key: CLAUDE_UPDATE_NOTICE,
        kind: 'update',
        tone: 'ok',
        sticky: true,
        title: t('update.claude.updated-title', { version }),
        actions: [{ label: t('update.restart.action'), keep: true, run: (button) => restartChats(button, true) }],
      });
      claudeUpdateWithoutNotice = shown === null && olderClaudeChats().length > 0;
      drawUpdateBadge();
    }
  }
}

let claudeCheck, claudeCheckedAt;
let claudeUpdating = false;
function checkClaudeVersion() {
  if (claudeUpdating || claudeCheck) return claudeCheck;
  claudeCheckedAt = Date.now();
  return claudeCheck = deck.claudeVersion().then(recordClaudeVersion, (error) => {
    const hint = $('update-claude-hint');
    delete hint.dataset.i18n;
    hint.classList.remove('is-loading');
    hint.textContent = t('update.claude.check-error', { error: error || t('notify.failed.no-reason') });
    $('update-claude-retry').hidden = false;
  }).finally(() => { claudeCheck = null; });
}
function pollClaudeVersion() {
  if (!claudeCheckedAt || Date.now() - claudeCheckedAt >= 60_000) checkClaudeVersion();
}

function claudeUpdateStatus(message) {
  const status = $('update-claude-status');
  status.textContent = message;
  status.hidden = !message;
}

$('update-claude-retry').onclick = checkClaudeVersion;
$('update-claude-restart').onclick = (event) => restartChats(event.currentTarget, true);
$('update-claude-now').onclick = async (event) => {
  const button = event.currentTarget;
  claudeUpdating = true;
  lockUpdates(button, true);
  claudeUpdateStatus(t('update.claude.updating'));
  try {
    await claudeCheck;
    const { previous, version } = await deck.updateClaude();
    const changed = version !== (previous ?? claudeVersion) && Boolean(previous ?? claudeVersion);
    recordClaudeVersion(version, previous);
    claudeUpdateStatus(changed ? t('update.claude.updated', { version }) : t('update.current'));
  } catch (error) {
    claudeUpdateStatus(t('update.claude.error', { error: error || t('notify.failed.no-reason') }));
  } finally {
    claudeUpdating = false;
    lockUpdates(button, false);
  }
};

// Installing closes the Deck, its chats with it, and the installer opens it again.
async function installUpdate(source, button) {
  lockUpdates(button, true);
  const status = $('update-status');
  status.textContent = '';
  try {
    const file = source ?? await deck.pickInstaller();
    if (!file) return;
    status.textContent = t('update.installing');
    await deck.installUpdate(file);
  } catch (error) {
    status.textContent = t('update.install-error', { error });
  } finally {
    lockUpdates(button, false);
  }
}

function updateButton(label, run, { tip, style } = {}) {
  const button = node('button', style ? `btn ${style}` : 'btn', label);
  button.type = 'button';
  button.disabled = updatesBusy;
  if (tip) button.dataset.tip = tip;
  button.onclick = () => run(button);
  return button;
}

// A version, or a notice, as one Settings row: text left, controls right.
function updateRow(label, number, hint, { tone, detail } = {}) {
  const row = node('div', 'row');
  const text = node('div', 'row__text');
  const title = node('span', 'row__label', label);
  if (number) title.append(' ', node('span', 'ver', number));
  text.append(title);
  if (hint) {
    const line = node('p', 'row__hint');
    line.append(tone ? node('span', `dot dot--${tone}`, hint) : hint);
    text.append(line);
  }
  if (detail) text.append(node('p', 'row__hint row__meta', String(detail)));
  const controls = node('div', 'row__ctl');
  row.append(text, controls);
  return { row, controls };
}

function updateRetry(text, error) {
  const state = node('div', 'empty');
  const message = node('p', 'settings__hint row__meta', text);
  message.setAttribute('role', 'status');
  state.append(message);
  if (error) state.append(node('p', 'settings__hint row__meta', error));
  state.append(updateButton(t('common.retry'), (button) => loadUpdates(true, button)));
  return state;
}

// The menu ends at its button's right edge, and opens above it when it would leave the window.
function updateMenu(label, items) {
  const button = updateButton('', () => {
    openAnchoredMenu(button, items(button));
  }, { tip: t('settings.updates.menu.tip'), style: 'btn--icon btn--ghost' });
  button.append(icon('more'));
  button.setAttribute('aria-label', t('settings.updates.menu.label', { label }));
  button.setAttribute('aria-haspopup', 'menu');
  button.ariaExpanded = 'false';
  return button;
}

// A row with the shape of the loaded one, so the card keeps its size while the check runs.
function updateLoading(label) {
  const { row } = updateRow(label, null, t('update.checking'));
  row.classList.add('row--loading');
  row.querySelector('.row__hint').classList.add('is-loading');
  row.querySelector('.row__text').setAttribute('role', 'status');
  return row;
}

// Rows from an earlier check stay while the next one runs; a loading or error state is replaced with a fade.
function showUpdateRow(list, row) {
  const settling = Boolean(list.querySelector('.row--loading, .empty'));
  list.replaceChildren(row);
  if (settling) row.classList.add('fade-in');
}

// The "Powered by InkaNode" seal comes in a light and a dark file. The Deck is dark; a light colour scheme would take the light one.
if (getComputedStyle(document.documentElement).colorScheme === 'light') $('seal-img').src = 'brand/powered-by-light.svg';
$('seal').onclick = () => deck.openLink('https://inkanode.com');

// The Deck checks GitHub releases and this exe's build folder. Frugale checks the source Claude Code records.
let updatesRevision = 0;
async function loadUpdates(force = false, button = null) {
  const deckList = $('update-deck-list');
  const pluginList = $('update-plugin-list');
  const revision = ++updatesRevision;
  if (button) {
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
  }
  if (!deckList.querySelector('.row')) deckList.replaceChildren(updateLoading(t('update.deck.label')));
  if (!pluginList.querySelector('.row')) pluginList.replaceChildren(updateLoading(t('update.plugin.label')));
  let found, failure;
  try {
    // An update can finish while a background check still holds the previous version.
    if (updatesBusy) await updateCheck?.catch(() => {});
    found = await checkUpdates(force);
  } catch (error) {
    failure = error?.message ?? error;
  }
  if (revision !== updatesRevision) return;
  if (!found?.version) {
    deckList.replaceChildren(updateRetry(t('update.check-error'), failure));
    pluginList.replaceChildren();
    return;
  }
  const { version, local, remote, error, buildFolder, frugal, frugalSource, frugalLatest, folder, frugalFolder, checkedAge } = found;
  const releases = 'https://github.com/Frugale/deck/releases';
  // A local build always shows, as it is the newest thing on a computer that builds the Deck; everyone else has no build folder and gets GitHub releases.
  const sourceToInstall = local?.path ?? remote?.url;
  const failed = !local && error != null && !remote;
  const deckHint = local ? t('update.local.build', { date: new Date(local.built).toLocaleString() })
    : remote ? t(remote.url ? 'update.ready' : 'update.github.no-installer', { version: remote.version })
      : failed ? t('update.github.check-error') : t('update.current');
  const deckRow = updateRow(t('update.deck.label'), version, deckHint, { tone: sourceToInstall ? 'ok' : failed ? 'bad' : null, detail: failed ? error : null });
  if (sourceToInstall || remote?.page) deckRow.controls.append(updateButton(t('settings.updates.whats-new'), () => deck.openLink(remote?.page ?? releases), { style: 'btn--ghost' }));
  if (sourceToInstall) {
    deckRow.controls.append(updateButton(t('update.restart-and-update'), (button) => installUpdate(sourceToInstall, button), { tip: t('update.install-tip'), style: 'btn--accent' }));
  } else {
    deckRow.controls.append(updateButton(failed ? t('common.retry') : t('update.check-now'), (button) => loadUpdates(true, button)));
  }
  deckRow.controls.append(updateMenu(t('update.deck.label'), (button) => [
    ...(buildFolder ? [{ label: t('recordings.reveal'), tip: buildFolder, run: () => deck.openLink(buildFolder) }] : folder ? [{ label: t('recordings.reveal'), run: () => deck.openLink(folder) }] : []),
    { label: t('settings.updates.menu.github'), run: () => deck.openLink('https://github.com/Frugale/deck') },
    { label: t('settings.updates.menu.history'), run: () => deck.openLink(releases) },
    { label: t('settings.updates.menu.copy-version'), run: () => navigator.clipboard.writeText(version).then(
      () => { $('update-status').textContent = t('settings.debug.copied'); },
      (reason) => { $('update-status').textContent = String(reason); },
    ) },
    { separator: true },
    { label: t('update.file.label'), tip: t('update.file.tip'), run: () => installUpdate(null, button) },
  ]));
  showUpdateRow(deckList, deckRow.row);

  const { version: latest, newer, dirty } = frugalLatest ?? {};
  const pluginHint = !frugal ? t('update.plugin.not-installed')
    : dirty ? t('update.plugin.dirty')
      : newer ? t('update.ready', { version: latest })
        : latest ? t('update.checked', { when: ago(checkedAge ?? 0, currentLanguage()) })
          : t('update.plugin.unknown-version');
  const plugin = updateRow(t('update.plugin.label'), frugal, pluginHint, { tone: frugal && newer && !dirty ? 'ok' : null, detail: frugal && dirty ? t('update.plugin.dirty-tip') : null });
  // The Deck gets the primary action when both have an update to install.
  if (!frugal) plugin.controls.append(updateButton(t('common.install'), (button) => setFrugalSource(true, button), { tip: t('update.plugin.install-tip') }));
  else if (newer && !dirty) plugin.controls.append(updateButton(t('update.plugin.update'), updateFrugal, { tip: t('update.plugin.update-tip'), style: sourceToInstall ? '' : 'btn--accent' }));
  const fromFolder = frugalSource?.source === 'directory';
  const source = fromFolder ? frugalSource.path : frugalSource?.repo ?? frugalSource?.url;
  const kind = fromFolder ? t('update.source.folder') : frugalSource?.repo ? 'GitHub' : source ? t('update.source.other-kind') : t('update.source.unknown');
  const sourceTip = [fromFolder ? t('update.source.plugin-github-tip') : t('update.source.folder-tip'), t('update.source.label', { kind }), source].filter(Boolean).join('\n');
  plugin.controls.append(updateButton(t('update.check-now'), (button) => loadUpdates(true, button)), updateMenu(t('update.plugin.label'), (button) => [
    ...(frugalFolder ? [{ label: t('recordings.reveal'), run: () => deck.openLink(frugalFolder) }] : []),
    { label: t('settings.updates.menu.github'), run: () => deck.openLink(`https://github.com/${frugalSource?.repo ?? 'Frugale/frugale'}`) },
    ...(frugal ? [{ label: t('setup.reinstall.action'), run: () => reinstallFrugal(button) }] : []),
    { separator: true },
    { label: fromFolder ? t('update.source.use-github') : t('update.source.use-folder'), tip: sourceTip, run: () => setFrugalSource(fromFolder, button) },
  ]));
  showUpdateRow(pluginList, plugin.row);
}

async function setFrugalSource(github, button) {
  lockUpdates(button, true);
  const status = $('update-plugin-status');
  status.textContent = t('update.source.changing');
  try {
    const source = await deck.setFrugalSource(github);
    if (source) await frugalChanged(t('update.source.changed', { source }));
    else status.textContent = '';
  } catch (error) {
    status.textContent = t('update.source.error', { error });
  } finally {
    lockUpdates(button, false);
  }
}

// New chats load the new frugal; open ones keep the copy they started with until they restart.
async function frugalChanged(text) {
  await loadUpdates();
  const open = restartable();
  $('update-plugin-status').textContent = open.length ? t('update.plugin.load-on-restart', { text }) : t('update.plugin.load-on-start', { text });
  const restart = $('update-plugin-restart');
  restart.replaceChildren();
  if (!open.length) return;
  const notice = updateRow(tp('update.restart.previous', open.length));
  notice.controls.append(updateButton(t('update.restart.action'), restartChats, { tip: t('update.restart.tip') }));
  restart.append(notice.row);
}
async function restartChats(button, claude = false) {
  if (updatesBusy) return;
  const open = restartable();
  if (claude) {
    const older = olderClaudeChats();
    if (!older.length) notifications.closeKey(CLAUDE_UPDATE_NOTICE);
    if (!open.some((chat) => older.includes(chat))) return;
  }
  lockUpdates(button, true);
  try {
    const busy = await busyChats(open);
    let restarting = open;
    if (busy.length) {
      const choice = await askBusy(busy, busy.length < open.length, {
        title: t('update.restart.title'),
        message: t('update.restart.message'),
        cancel: t('update.restart.cancel-tip'),
        idle: [t('update.restart.idle'), t(claude ? 'update.claude.idle-tip' : 'update.restart.idle-tip')],
        all: [t('update.restart.all'), t('update.restart.all-tip')],
      });
      if (choice !== 'all' && choice !== 'idle') return;
      if (choice === 'idle') {
        restarting = open.filter((chat) => !busy.includes(chat));
        if (!claude) {
          const labels = busy.map((chat) => chat.name).join(', ');
          deck.activityAdd('states', `Busy chats kept the previous frugal: ${labels}`);
        }
      }
    }
    let restarted = 0;
    let failure;
    const progress = chatsProgress(restarting.length, t('notify.chats.restart'));
    try {
      for (const chat of restarting) {
        if (claude && (chats.get(chat.id) !== chat || chat.state !== 'running')) { progress.step(); continue; }
        const result = await switchChat(chat, { id: chat.account }, true).finally(progress.step);
        if (!claude) continue;
        if (result.error) failure ??= result.error;
        else if (Object.hasOwn(result, 'claudeVersion')) restarted += 1;
        else if (newerClaude(claudeVersion, chat.claudeVersion)) failure ??= t('update.claude.restart-unready');
      }
    } finally {
      progress.end();
    }
    if (claude) {
      claudeUpdateStatus(failure || tp('update.restart.done', restarted));
      return;
    }
    $('update-plugin-status').textContent = restarting.length < open.length
      ? tp('update.restart.done-idle', restarting.length)
      : tp('update.restart.done', restarting.length);
    $('update-plugin-restart').replaceChildren();
  } catch (error) {
    if (!claude) throw error;
    claudeUpdateStatus(String(error));
  } finally {
    lockUpdates(button, false);
  }
}
async function reinstallFrugal(button) {
  lockUpdates(button, true);
  const status = $('update-plugin-status');
  status.textContent = t('settings.updates.reinstalling');
  try {
    await deck.reinstallFrugal();
    await frugalChanged(t('settings.updates.reinstalled'));
  } catch (error) {
    status.textContent = t('settings.updates.reinstall-error', { error });
  } finally {
    lockUpdates(button, false);
  }
}
async function updateFrugal(button) {
  lockUpdates(button, true);
  const status = $('update-plugin-status');
  status.textContent = t('update.plugin.updating');
  try {
    const result = await deck.updateFrugal();
    await loadUpdates();
    status.textContent = t('update.plugin.result', { result });
    $('update-plugin-restart').replaceChildren();
  } catch (error) {
    status.textContent = t('update.plugin.error', { error });
  } finally {
    lockUpdates(button, false);
  }
}
// Builds and plugin releases land while the Deck stays open: check each minute and on focus; the backend caches GitHub's answers.
let updatesClock;
function startUpdatesClock() {
  clearInterval(updatesClock);
  if (document.hidden) return;
  pollUpdates();
  updatesClock = setInterval(pollUpdates, 60 * 1000);
}
window.addEventListener('focus', () => {
  if (document.hidden) return;
  pollUpdates();
  pollClaudeVersion();
});
pollClaudeVersion();
setInterval(checkClaudeVersion, 30 * 60_000);
function syncVisibility() {
  document.documentElement.classList.toggle('is-hidden', document.hidden);
  startSidebarClock();
  syncAccountClock();
  drawInfo(chats.get(activeId));
  startInfoElapsed();
  startInfoClock();
  syncRecorderClock();
  startLiveClock();
  startUpdatesClock();
  if (!document.hidden) pollClaudeVersion();
  const chat = chats.get(activeId);
  if (chat && !document.hidden) syncSize(chat);
}
document.addEventListener('visibilitychange', syncVisibility);
syncVisibility();
render();
for (const button of document.querySelectorAll('[data-window-action]')) {
  button.onclick = () => deck.windowAction(button.dataset.windowAction);
}
const maximizeButton = document.getElementById('window-maximize');
function drawMaximizeButton(maximized) {
  maximizeButton.setAttribute('aria-label', maximized ? t('common.restore') : t('bar.maximize.label'));
  maximizeButton.dataset.tip = maximized ? t('bar.restore.tip') : t('bar.maximize.tip');
  maximizeButton.querySelector('use').setAttribute('href', maximized ? '#i-window-restore' : '#i-window-maximize');
}
drawMaximizeButton(false);
deck.onMaximized(drawMaximizeButton);
let sidebarUpdates = 0;
let sidebarFrame = 0;
let sidebarMove;
let pendingSidebar;
function queueSidebar(index) {
  if (!index.cached) return drawIndexStatus(index);
  if (!currentIndex) return renderSessions(index);
  pendingSidebar = { index, update: sidebarUpdates };
  if (sidebarFrame) return;
  sidebarFrame = requestAnimationFrame(() => {
    sidebarFrame = 0;
    const next = pendingSidebar;
    pendingSidebar = undefined;
    if (next.update === sidebarUpdates && next.index.days === Number(sidebarDays())) renderSessions(next.index);
  });
}
async function readSidebar(immediate, edits) {
  const update = ++sidebarUpdates;
  const held = currentIndex;
  try {
    const index = await deck.getSessions(Number(sidebarDays()), {
      topics: sessionView === 'topics', spaceFilter, groupOrder: readGroupOrder(), edits,
      signature: currentIndex?.sidebar?.signature, base: held?.rev,
    });
    if (update !== sidebarUpdates) return;
    if (index.delta) {
      index.sessions = applySessions(held.sessions, index.delta);
      delete index.delta;
    }
    if (immediate) renderSessions(index);
    else queueSidebar(index);
  } catch (error) {
    if (immediate) throw error;
    if (update === sidebarUpdates) drawIndexStatus({ error: String(error) });
  }
}
const loadSidebar = coalesce(async () => {
  if (sidebarMove) await sidebarMove;
  await readSidebar();
});
deck.onSessionProgress((progress) => {
  if (pendingSidebar?.index.indexing) pendingSidebar.index.progress = progress;
  if (!currentIndex?.indexing) return;
  currentIndex.progress = progress;
  drawIndexStatus(currentIndex);
  if (projectsVisible()) paintProjectIndexState();
});
if (reopensChats()) restoreChats();
deck.onSessions(loadSidebar).then(loadSidebar, loadSidebar);

// One shared popover for every tip; a shortcut's action name shows the combo set in Settings.
const aimTooltip = initTooltips($('tooltip'), (kbd) => (Object.hasOwn(SHORTCUTS, kbd) ? shortcutOf(kbd) : kbd));
applyZoom();
