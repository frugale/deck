import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';

// The "Powered by InkaNode" seal: official files, once, at the bottom of the Updates panel (where the version is), never in the accent.
const renderer = new URL('../src/renderer/', import.meta.url);
const read = (file) => readFileSync(new URL(file, renderer), 'utf8');
const html = read('index.html');
const css = read('app.css');
const app = read('app.js');

for (const scheme of ['light', 'dark']) {
  const file = `brand/powered-by-${scheme}.svg`;
  assert.ok(existsSync(new URL(file, renderer)), `${file} is missing`);
  const svg = read(file);
  assert.match(svg, /width="184" height="40"/, `${file} is not the official 184 x 40 seal`);
  assert.match(svg, /aria-label="Powered by InkaNode"/, `${file} is not the official seal`);
}

assert.equal(html.match(/brand\/powered-by-/g)?.length, 1, 'the seal is in the markup once');
assert.equal(app.match(/brand\/powered-by-light\.svg/g)?.length, 1, 'the light file is chosen in one place');
const panel = html.slice(html.indexOf('data-subp="updates"'), html.indexOf('<section class="section" data-section="debug"'));
assert.match(panel, /id="seal-img"/, 'the seal sits in the Updates panel, under the version');
assert.ok(panel.indexOf('id="seal"') > panel.indexOf('id="update-claude-now"'), 'the seal is the last thing in the panel');
assert.match(panel, /<button id="seal"[^>]*aria-label="Powered by InkaNode"[^>]*data-i18n-aria-label="settings\.updates\.seal"/, 'the seal has its translated label');
for (const place of ['class="titlebar', 'class="nav"', 'id="splash"']) {
  const start = html.indexOf(place);
  if (start !== -1) assert.ok(!html.slice(start, start + 4000).includes('brand/powered-by-'), `no seal in ${place}`);
}

assert.ok(css.includes('.seal__img { display: block; width: 184px; height: 40px; }'), 'default size 184 x 40');
assert.ok(css.includes('.seal { display: flex; justify-content: center; padding: 20px; }'), 'clear space of half the height');
const rules = css.split('\n').filter((line) => /^\.seal/.test(line)).join('\n');
assert.ok(!/accent/.test(rules), 'the seal never takes the accent');

for (const file of readdirSync(new URL('locales/', renderer))) {
  assert.equal(JSON.parse(read(`locales/${file}`))['settings.updates.seal'], 'Powered by InkaNode', `${file}: the brand name is not translated`);
}
console.log('seal check ok');
