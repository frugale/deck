import assert from 'node:assert/strict';
import { withChain, setActive, emptyDiff, hasRules, chainOf, rulesRoot } from '../src/renderer/rules.mjs';

const sorted = (set) => [...set].sort();

// The chat's diff goes over the inherited set: it adds what a scope turned off and turns off what a scope added.
const inherited = new Set(['figma', 'github', 'linear']);
assert.deepEqual(sorted(withChain(inherited, { on: ['postgres'], off: ['github', 'linear'] })), ['figma', 'postgres']);
assert.deepEqual(sorted(inherited), ['figma', 'github', 'linear']);

// setActive keeps only what differs from the inherited set.
let diff = emptyDiff();
assert.equal(hasRules(diff), false);
diff = setActive(diff, 'mcp', 'github', false, inherited);
diff = setActive(diff, 'mcp', 'postgres', true, inherited);
diff = setActive(diff, 'plugins', 'hallmark@m', true, new Set());
assert.deepEqual(diff, { mcpOn: ['postgres'], mcpOff: ['github'], pluginsOn: ['hallmark@m'], pluginsOff: [] });
assert.deepEqual(chainOf(diff, 'mcp'), { on: ['postgres'], off: ['github'] });
assert.equal(hasRules(diff, 'plugins'), true);
assert.deepEqual(sorted(withChain(inherited, chainOf(diff, 'mcp'))), ['figma', 'linear', 'postgres']);
// Switching back drops the entry; setting what is inherited again adds none.
diff = setActive(diff, 'mcp', 'github', true, inherited);
diff = setActive(diff, 'mcp', 'postgres', false, inherited);
diff = setActive(diff, 'plugins', 'hallmark@m', false, new Set());
assert.deepEqual(diff, emptyDiff());
assert.deepEqual(setActive(emptyDiff(), 'mcp', 'github', true, inherited), emptyDiff());

// A rules root stops the walk up the parents; a normal handoff inherits the chain's root.
const parentOf = (id) => ({ c: 'b', b: 'a' })[id];
assert.equal(rulesRoot(parentOf, new Set(), 'c'), 'a');
assert.equal(rulesRoot(parentOf, new Set(['b']), 'c'), 'b');
assert.equal(rulesRoot(parentOf, new Set(['b']), 'a'), 'a');
assert.equal(rulesRoot(parentOf, new Set(), 'new'), 'new');

console.log('rules check ok');
