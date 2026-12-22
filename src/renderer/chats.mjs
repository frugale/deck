export function groupChats(sessions) {
  const grouped = Map.groupBy(sessions, (session) => session.chatId);
  return [...grouped.values()].map((list) => {
    const head = list[0];
    const spaces = list.map((session) => session.space).filter((space) => space != null);
    const topics = list.map((session) => session.topic).filter((topic) => topic != null);
    const userGroup = list.find((session) => session.userGroup != null)?.userGroup ?? null;
    const tags = [];
    for (const session of list) {
      for (const tag of session.tags ?? []) {
        if (!tags.includes(tag)) tags.push(tag);
      }
    }
    return {
      ...head,
      pinned: list.some((session) => session.pinned),
      space: head.space ?? (spaces.length ? spaces[0] : null),
      tags,
      topic: userGroup ?? head.topic ?? (topics.length ? topics[0] : null),
      userGroup,
      earlier: list.slice(1),
    };
  });
}

// The next session list from the one the page holds and what changed in it; `changed` is [position, session], ascending.
export function applySessions(old, { removed, changed }) {
  const out = new Set(removed);
  for (const [, session] of changed) out.add(session.id);
  const sessions = old.filter((session) => !out.has(session.id));
  for (const [at, session] of changed) sessions.splice(at, 0, session);
  return sessions;
}

// Sidebar snapshots can omit archived sessions. An incomplete path needs the full index.
export function indexedHistory(sessions, id) {
  const seen = new Set([id]);
  const chain = [];
  for (let at = id; ;) {
    const session = sessions.get(at);
    if (!session || session.parentId === undefined) return;
    const parent = session.parentId;
    if (!parent || seen.has(parent)) return chain.reverse();
    chain.push(parent);
    seen.add(parent);
    at = parent;
  }
}
