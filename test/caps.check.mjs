import assert from 'node:assert/strict';
import { capPassed, capReached, passCap, switchTarget } from '../src/renderer/caps.mjs';

const now = 1_800_000_000_000;
const later = now / 1000 + 600;
const account = (id, five, week, caps = {}, more = {}) => ({ id, signedIn: true, email: `${id}@x`, caps: { fiveHour: 100, sevenDay: 100, ...caps },
  limits: { fiveHour: { pct: five, resetsAt: later }, sevenDay: { pct: week, resetsAt: later } }, ...more });

assert.equal(capReached(undefined, now), null);
assert.equal(capReached(account('a', 100, 100), now), null, 'a cap of 100 is no cap');
assert.equal(capReached(account('a', 94, 10, { fiveHour: 95 }), now), null);
assert.deepEqual(capReached(account('a', 95, 10, { fiveHour: 95 }), now), [{ field: 'fiveHour', pct: 95, cap: 95, resetsAt: later }]);
assert.deepEqual(capReached(account('a', 95, 60, { fiveHour: 95, sevenDay: 50 }), now).map((window) => window.field), ['fiveHour', 'sevenDay']);
assert.equal(capReached(account('a', 95, 10, { fiveHour: 95 }), (later + 1) * 1000), null, 'the window has reset');

const five = capReached(account('a', 95, 10, { fiveHour: 95 }), now);
const passed = passCap('a', five, now);
assert.ok(capPassed(passed, 'a', five, now));
assert.ok(!capPassed(null, 'a', five, now));
assert.ok(!capPassed(passed, 'b', five, now), 'another account asks again');
assert.ok(!capPassed(passed, 'a', [{ ...five[0], cap: 90 }], now), 'a changed cap asks again');
assert.ok(!capPassed(passed, 'a', [...five, { field: 'sevenDay', cap: 50 }], now), 'a second window asks again');
assert.ok(!capPassed(passed, 'a', five, (later + 1) * 1000), 'the next window asks again');

const current = account('a', 95, 10, { fiveHour: 95 });
const pick = (...others) => switchTarget([current, ...others], 'a', now)?.id ?? null;
assert.equal(pick(), null);
assert.equal(pick(account('b', 40, 70), account('c', 60, 10)), 'c', 'the fullest window counts');
assert.equal(pick(account('b', 50, 10, { fiveHour: 50 })), null, 'at its own cap');
assert.equal(pick(account('b', 100, 10)), null);
assert.equal(pick(account('b', 1, 1, {}, { signedIn: false })), null);
assert.equal(pick(account('b', 1, 1, {}, { email: 'A@x' })), null, 'the same login shares its limits');
assert.equal(pick(account('b', 1, 1, {}, { exhaustedUntil: later })), null);
assert.equal(pick(account('b', 1, 1, {}, { limits: null }), account('c', 90, 1)), 'c', 'no reading comes last');
console.log('caps check ok');
