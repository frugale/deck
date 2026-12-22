// A chat's own rules: the MCP servers and plugins it adds or turns off for its handoff chain, kept as a diff on top of the rules it inherits.
export const RULE_KEYS = { mcp: ['mcpOn', 'mcpOff'], plugins: ['pluginsOn', 'pluginsOff'] };

export const emptyDiff = () => ({ mcpOn: [], mcpOff: [], pluginsOn: [], pluginsOff: [] });
export const hasRules = (diff, kind) => (kind ? RULE_KEYS[kind] : Object.values(RULE_KEYS).flat()).some((key) => diff[key]?.length);

// The chat's own diff over what it inherits: an added item loads even where a scope turned it off, a turned-off one does not.
export function withChain(inherited, { on, off }) {
  const active = new Set([...inherited, ...on]);
  for (const id of off) active.delete(id);
  return active;
}

// The session a rules chain starts at: walk parents up to the first rules root or the first session of the chat.
export function rulesRoot(parentOf, roots, id) {
  for (const seen = new Set([id]); !roots.has(id);) {
    const parent = parentOf(id);
    if (!parent || !seen.add(parent)) break;
    id = parent;
  }
  return id;
}
export const chainOf = (diff, kind) => ({ on: diff[RULE_KEYS[kind][0]] ?? [], off: diff[RULE_KEYS[kind][1]] ?? [] });

// The diff after one item is turned on or off: it keeps only what differs from what the chat inherits, so switching back drops the entry.
export function setActive(diff, kind, id, active, inherited) {
  const [onKey, offKey] = RULE_KEYS[kind];
  const on = diff[onKey].filter((each) => each !== id);
  const off = diff[offKey].filter((each) => each !== id);
  if (active && !inherited.has(id)) on.push(id);
  if (!active && inherited.has(id)) off.push(id);
  return { ...diff, [onKey]: on, [offKey]: off };
}
