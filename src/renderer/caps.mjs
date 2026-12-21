// An account's usage caps applied to its own chats. A window is { field, pct, cap, resetsAt } with resetsAt in seconds.
const FIELDS = ['fiveHour', 'sevenDay'];
const live = (limit, now) => (limit && (!limit.resetsAt || limit.resetsAt * 1000 > now) ? limit : null);

/** The usage windows that reached the account's cap, or null. A cap of 100 is no cap. */
export function capReached(account, now = Date.now()) {
  const windows = FIELDS.flatMap((field) => {
    const limit = live(account?.limits?.[field], now);
    const cap = account?.caps?.[field] ?? 100;
    return cap < 100 && limit?.pct >= cap ? [{ field, pct: limit.pct, cap, resetsAt: limit.resetsAt }] : [];
  });
  return windows.length ? windows : null;
}

/** What "Continue anyway" remembers: these windows of this account, until each resets. */
export const passCap = (id, windows, now = Date.now()) => ({
  id, windows: Object.fromEntries(windows.map(({ field, cap, resetsAt }) => [field, { cap, until: resetsAt ? resetsAt * 1000 : now + 3600000 }])),
});

export const capPassed = (passed, id, windows, now = Date.now()) => passed?.id === id
  && windows.every(({ field, cap }) => passed.windows[field]?.cap === cap && passed.windows[field].until > now);

/** The signed-in Claude account with the most room, or null. Accounts with no reading come last; the same login shares its limits. */
export function switchTarget(accounts, currentId, now = Date.now()) {
  const email = accounts.find((account) => account.id === currentId)?.email?.toLowerCase();
  const used = (account) => {
    const known = FIELDS.map((field) => live(account.limits?.[field], now)?.pct).filter(Number.isFinite);
    return known.length ? Math.max(...known) : account.limits ? 0 : 99.9;
  };
  const free = accounts.filter((account) => account.id !== currentId && account.signedIn && !(email && account.email?.toLowerCase() === email)
    && !(account.exhaustedUntil * 1000 > now) && !capReached(account, now) && used(account) < 100);
  return free.sort((a, b) => used(a) - used(b))[0] ?? null;
}
