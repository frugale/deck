import { groupChats } from './chats.mjs';

export const PROJECT_ROOT = '~/Frugale Deck/Projects';

export const ownerKey = (kind, name) => kind + ':' + name.trim().toLowerCase();
const invalidName = /[/\\:*?"<>|\x00-\x1f]|^\.\.?$/;

export function duplicate(name, kind, items, except) {
  const key = ownerKey(kind, name);
  // The index uses one namespace per kind, including groups in different workspaces.
  return kind !== 'chat' && key !== except && items.has(key);
}

export function canPlace(items, parent, owners) {
  if (parent && (parent.kind === 'chat' || !owners.has(parent.id))) return false;
  return items.every((item) => {
    if (item.kind === 'workspace') return !parent;
    for (let at = parent; at; at = at.parent) {
      if (at.id === item.id) return false;
    }
    return !duplicate(item.name, item.kind, owners, item.id);
  });
}

export function nameError(name, kind, items, except) {
  name = name.trim();
  if (!name) return 'projects.error.title';
  if (kind === 'chat') return '';
  if ((kind === 'workspace' && name.length > 40) || invalidName.test(name)) return 'projects.error.name';
  if (kind === 'group' && name.toLowerCase() === 'no group') return 'projects.error.no-group';
  return duplicate(name, kind, items, except) ? 'projects.error.duplicate' : '';
}

export function folderNameError(name) {
  name = name.trim();
  return !name || invalidName.test(name) || name.endsWith('.');
}

export function cleanPath(path) {
  const value = path.trim().replaceAll('\\', '/');
  const root = /^(?:[A-Za-z]:|~|\/{2}[^/]+\/[^/]+)?\/+$/.test(value);
  return value.replace(/\/+$/, root ? '/' : '');
}

export function pathError(path) {
  const cleaned = cleanPath(path);
  const absolute = /^(?:[A-Za-z]:\/|\/\/[^/]+\/[^/]+|~(?:\/|$)|\/(?!\/))/.test(cleaned) && !/^[/\\]{2,}$/.test(path.trim());
  return !absolute || /[<>"|?*\x00-\x1f]/.test(path) || /(?:^|\/)\.\.?(?:\/|$)/.test(cleaned) ? 'projects.error.path' : '';
}

export function joinFolder(base, name) {
  return base.replace(/\/$/, '') + '/' + name;
}

export function effectiveFolder(item, parentPath, mainFolder, name = item.name) {
  if (item.folder) return cleanPath(item.folder);
  if (item.kind === 'workspace') {
    return item.chatFolder ? cleanPath(item.chatFolder) : joinFolder(mainFolder, name);
  }
  return parentPath || mainFolder;
}

// A workspace's folder taken from its chats is its own, unless it is the default one.
export function ownsFolder(item, mainFolder) {
  if (item.folder) return true;
  if (item.kind !== 'workspace' || !item.chatFolder) return false;
  return cleanPath(item.chatFolder).toLowerCase() !== cleanPath(joinFolder(mainFolder, item.name)).toLowerCase();
}

export function folderChange(item, from, to, stored) {
  const pathKey = (path) => cleanPath(path).replace(/\/$/, '').toLowerCase();
  const source = pathKey(from);
  const target = pathKey(to);
  if (source === target) {
    return stored === (item.folder ?? null) || (stored && !item.folder) ? 'projects.error.same-folder' : '';
  }
  if ((item.kind === 'workspace' || item.folder) && target.startsWith(source + '/')) return 'projects.error.inside';
  return 'move';
}

export function buildProjects(index, mainFolder = PROJECT_ROOT) {
  const items = new Map();
  const roots = [];
  const parents = new Map();
  const places = new Map();

  function owner(kind, name, meta) {
    if (!name?.trim()) return null;
    const id = ownerKey(kind, name);
    if (!items.has(id)) {
      items.set(id, {
        id, kind, name, description: meta?.description ?? '', folder: meta?.folder ?? null,
        position: meta?.position ?? null, parent: null, children: [], count: 0,
      });
    }
    return items.get(id);
  }

  for (const kind of ['workspace', 'group']) {
    for (const [name, meta] of Object.entries(index.projectMeta?.[kind] ?? {})) owner(kind, name, meta);
    const nested = kind === 'workspace' ? index.workspaceParents : index.groupParents;
    for (const [name, parent] of Object.entries(nested ?? {})) {
      const child = owner(kind, name);
      if (child) parents.set(child.id, owner(kind, parent));
    }
  }
  for (const [name, workspace] of Object.entries(index.workspaces ?? {})) {
    const group = owner('group', name);
    if (group) places.set(group.id, owner('workspace', workspace));
  }

  function attach(item, parent) {
    item.parent = parent;
    (parent?.children ?? roots).push(item);
  }

  // Legacy hierarchy data can contain a cycle. Keep those owners reachable.
  function nestedParent(item) {
    const seen = new Set([item.id]);
    for (let at = parents.get(item.id); at; at = parents.get(at.id)) {
      if (seen.has(at.id)) return null;
      seen.add(at.id);
    }
    return parents.get(item.id);
  }

  const sessions = [...(index.sessions ?? [])].sort((a, b) => (b.lastAt ?? '').localeCompare(a.lastAt ?? ''));
  const chats = groupChats(sessions.map((session) => session.chatId ? session : { ...session, chatId: session.id }));
  const placements = chats.map((session) => {
    const workspace = owner('workspace', session.space);
    const groupName = session.noGroup ? null : session.userGroup ?? (workspace ? null : session.topic);
    return owner('group', groupName) ?? workspace;
  });
  for (const item of items.values()) attach(item, nestedParent(item) ?? places.get(item.id) ?? null);

  for (const [i, session] of chats.entries()) {
    const id = 'chat:' + session.chatId;
    const item = {
      id, kind: 'chat', name: session.title ?? '', description: index.projectMeta?.chat?.[session.id]?.description ?? '',
      folder: null, session, children: [], count: 1,
      position: [session, ...session.earlier].map((part) => index.projectMeta?.chat?.[part.id]?.position).find((position) => position != null) ?? null,
    };
    items.set(id, item);
    attach(item, placements[i]);
    for (let at = item.parent; at; at = at.parent) {
      at.count++;
      if (at.kind === 'workspace' && !at.chatFolder && session.cwd) at.chatFolder = session.cwd;
    }
  }

  function setPaths(children, parentPath) {
    children.sort((a, b) => (a.position ?? 0) - (b.position ?? 0));
    for (const item of children) {
      if (item.kind === 'chat') continue;
      item.path = effectiveFolder(item, parentPath, mainFolder);
      setPaths(item.children, item.path);
    }
  }

  setPaths(roots, mainFolder);
  return { items, roots, count: chats.length };
}

// Root workspaces and groups with no chats anywhere inside.
export function emptyOwners(model) {
  return model.roots.filter((item) => item.kind !== 'chat' && !item.count);
}

// Runs `task` one at a time; calls made during a run share one follow-up run, so no result is discarded.
export function coalesce(task) {
  let running = null;
  let next = null;
  const run = () => {
    running = Promise.resolve().then(task).finally(() => { running = null; });
    return running;
  };
  return () => {
    if (!running) return run();
    next ??= running.catch(() => {}).then(() => {
      next = null;
      return run();
    });
    return next;
  };
}
