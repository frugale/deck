// The pure part of the folder move dialog: paths, and the plugin's JSON mapped to what the dialog shows.
import { cleanPath, joinFolder } from './projects.mjs';

const key = (path) => cleanPath(path ?? '').replace(/\/$/, '').toLowerCase();

export const expandHome = (path, home) => cleanPath(path).replace(/^~(?=\/|$)/, home.replace(/\/$/, ''));

export function under(path, base) {
  const inner = key(path);
  const outer = key(base);
  return Boolean(inner && outer) && (inner === outer || inner.startsWith(outer + '/'));
}

export function rebase(path, from, to) {
  if (!under(path, from)) return path;
  const rest = cleanPath(path).replace(/\/$/, '').slice(cleanPath(from).replace(/\/$/, '').length);
  return cleanPath(to).replace(/\/$/, '') + rest;
}

// Every workspace and group whose folder is the moved one or inside it. Groups without a folder of their own
// follow their parent; owners with a stored folder, and workspaces on their default one, get the new path saved.
export function ownerMoves(items, from, to, home) {
  const moves = [];
  for (const item of items) {
    if (item.kind === 'chat' || !item.path) continue;
    const path = expandHome(item.path, home);
    if (!under(path, expandHome(from, home))) continue;
    const next = rebase(path, expandHome(from, home), expandHome(to, home));
    const same = key(path) === key(expandHome(from, home));
    moves.push({
      id: item.id, kind: item.kind, name: item.name, previous: item.folder ?? null,
      folder: item.folder || item.kind === 'workspace' ? next : null, path: next,
      how: item.folder ? (same ? 'same' : 'subfolder') : item.kind === 'workspace' ? 'default' : 'inherited',
    });
  }
  return moves;
}

// Only groups inheriting the moved workspace folder can be assigned a new folder by the backend.
export function moveGroupTree(item, from, target, home, selected, planned = {}) {
  const eligible = [];
  function branch(owner, parentTarget, inherits) {
    const folder = owner === item ? null : owner.folder;
    const canPick = owner !== item && inherits && !folder;
    if (canPick) eligible.push(owner.name);
    const candidate = joinFolder(parentTarget, owner.name);
    const own = canPick && selected.has(owner.name);
    const original = expandHome(owner.path || from, home);
    const path = folder ? rebase(original, from, target)
      : own ? cleanPath(Object.hasOwn(planned, owner.name) ? planned[owner.name] : candidate) : parentTarget;
    const children = owner.children ?? [];
    const groups = children.filter((child) => child.kind === 'group')
      .map((child) => branch(child, path, inherits && !folder));
    const loose = children.length - groups.length;
    return { name: owner.name, folder, original, path, candidate, canPick, own, groups, loose,
      count: loose + groups.reduce((count, group) => count + group.count, 0) };
  }
  return { root: branch(item, target, item.kind === 'workspace'), eligible };
}

export function moveGroupOptions(item, selected, moveFiles) {
  if (!selected.size) return null;
  const { eligible } = moveGroupTree(item, '', '', '', selected);
  const groups = eligible.filter((name) => selected.has(name));
  return groups.length ? { workspace: item.name, groups, moveFiles } : null;
}

const basename = (path) => cleanPath(path ?? '').split('/').filter(Boolean).pop()?.toLowerCase() ?? '';

// busy_chats[].account is a frugal account id, or the name of a Claude config folder like .claude-claude-5x.
// Frugale's "main" is the account whose config folder is ~/.claude, whatever Deck calls it.
export function deckAccount(accounts, value) {
  const list = accounts ?? [];
  const wanted = String(value ?? '').toLowerCase();
  if (!wanted) return null;
  if (wanted === 'main') {
    return list.find((account) => basename(account.configDir) === '.claude')
      ?? list.find((account) => account.id === 'main' && !account.configDir) ?? null;
  }
  return list.find((account) => String(account.id ?? '').toLowerCase() === wanted)
    ?? list.find((account) => basename(account.configDir) === wanted) ?? null;
}

export function reviewModel(dry) {
  const rewrites = new Map();
  for (const update of dry.updates ?? []) {
    const entry = rewrites.get(update.app)
      ?? { app: update.app, how: update.how, files: [], needsClick: false, note: '', transcripts: null };
    entry.files.push(...update.files ?? []);
    entry.needsClick ||= Boolean(update.needs_click);
    entry.note ||= update.note ?? '';
    if (update.app === 'Claude transcripts') entry.transcripts = dry.transcripts ?? null;
    rewrites.set(update.app, entry);
  }
  const chats = new Map((dry.open_chats ?? []).map((session) => [session, { session, busy: false, account: null }]));
  for (const chat of dry.busy_chats ?? []) {
    chats.set(chat.session, { session: chat.session, busy: true, account: chat.account ?? null });
  }
  return {
    from: dry.from ?? '', to: dry.to ?? '', backup: dry.backup ?? '',
    destination: dry.destination ?? null, groupFolders: dry.group_folders ?? {},
    rewrites: [...rewrites.values()],
    chats: [...chats.values()],
    blockers: (dry.blockers ?? []).map((blocker) => ({
      app: blocker.app, pid: blocker.pid, exe: blocker.exe ?? '', restartable: blocker.restartable !== false,
    })),
    // An app whose update needs a click (GitHub Desktop) is shown once, from there. Other manual items stay,
    // even for an app with updates: a database it still holds open is skipped and listed here.
    notes: (dry.manual ?? []).filter((note) => !rewrites.get(note.app)?.needsClick)
      .map((note) => ({ app: note.app, why: note.why ?? '', steps: note.steps ?? '' })),
  };
}

// The pids to close now, from a fresh dry run; `unapproved` are apps the user has not agreed to close.
export function closePlan(blockers, approved) {
  const pids = [];
  const unapproved = [];
  for (const blocker of blockers) {
    if (Number.isInteger(blocker.pid) && blocker.pid > 0 && approved.has(blocker.app)) pids.push(blocker.pid);
    else unapproved.push(blocker.app);
  }
  return { pids, unapproved: [...new Set(unapproved)] };
}

// Messages that differ only by the file path they name share a row: quoted paths, "<path>: " and a path at the end are ignored.
export function groupMessages(texts) {
  const groups = new Map();
  for (const text of texts) {
    const id = text.replace(/(['"])(?:(?!\1).)*[\\/](?:(?!\1).)*\1/g, '*').replace(/(^|: )(?:[a-z]:[\\/]|[\\/~])[^:\n]*(?=: |$)/gi, '$1*');
    const group = groups.get(id);
    if (group) group.count++;
    else groups.set(id, { text, count: 1 });
  }
  return [...groups.values()];
}

export function runOutcome(result) {
  const items = result?.items ?? [];
  const failed = items.find((item) => item.status === 'failed') ?? null;
  return {
    ok: result?.ok === true,
    rolledBack: result?.rolled_back === true,
    app: failed?.app ?? '',
    error: failed?.error ?? result?.error ?? '',
    restored: items.filter((item) => item.status === 'restored'),
    skipped: (result?.skipped ?? []).map((entry) => (typeof entry === 'string' ? entry : JSON.stringify(entry))),
  };
}
