export const PROJECT_ROOT = '~/.frugale/deck/Projects';
// The user's home, from the Deck sessions folder: <home>/.frugale/deck/Sessions, or an older <home>/Frugale Deck/Sessions.
export const sessionsHome = (folder) => cleanPath(folder).replace(/\/(\.frugale\/deck|\.frugale?-deck|Frugale? Deck)\/Sessions$/i, '');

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

// What Choose icons with AI tells the model about a workspace or group: description, group names and up to 8 chat titles.
export function iconAbout(item) {
  const groups = [];
  const chats = [];
  function visit(at) {
    for (const child of at.children) {
      if (child.kind === 'chat') chats.push(child.name);
      else {
        if (item.kind === 'workspace') groups.push(child.name);
        visit(child);
      }
    }
  }
  visit(item);
  // The cut must not split a surrogate pair: the command would reject the text.
  return [item.description, ...groups, ...chats.slice(0, 8)].filter(Boolean).join('; ').slice(0, 1000).replace(/[\uD800-\uDBFF]$/, '');
}

// How many of the chosen items already have a custom icon or color.
export const replacedCount = (items, iconOf) => items.filter((item) => iconOf(item)).length;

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
