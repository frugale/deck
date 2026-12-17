// Reads the folder trust prompt. Reworded choices and other screens are left to the user.
const UP = '\x1b[A';
const DOWN = '\x1b[B';
const ENTER = '\r';

export function trustPromptKey(lines, firstVisible = 0) {
  const heading = lines.lastIndexOf('Accessing workspace:');
  const visible = lines.slice(Math.max(heading + 1, firstVisible)).filter(Boolean);
  const [footer, second, first, guide] = visible.slice(-4).reverse();
  if (heading < 0 || !/^enter to confirm · esc to cancel$/i.test(footer ?? '')) return null;
  // A short terminal scrolls the heading away. Require the rest of the original prompt.
  if (heading < firstVisible && (!/(^|\s)Security guide(?:: \S+)?$/.test(guide ?? '')
    || !lines.slice(heading + 1).some((line) => line.startsWith('Quick safety check:')))) return null;
  // The options come in either order and the cursor starts on either one.
  const option = (line) => /^(?:[❯›>] )?(No, exit|Yes, I trust this folder)$/.exec(line ?? '');
  const [a, b] = [option(first), option(second)];
  if (!a || !b || a[1] === b[1]) return null;
  const rows = [first, second];
  const cursor = rows.findIndex((line) => /^[❯›>] /.test(line));
  if (cursor < 0 || rows.filter((line) => /^[❯›>] /.test(line)).length !== 1) return null;
  const yes = rows.findIndex((line) => line.endsWith('Yes, I trust this folder'));
  if (cursor === yes) return ENTER;
  return yes < cursor ? UP : DOWN;
}

export function terminalTrustPromptKey(term) {
  const buffer = term.buffer.active;
  const start = Math.max(0, buffer.baseY - term.rows * 4);
  const firstVisible = buffer.baseY - start;
  const lines = Array.from({ length: firstVisible + term.rows }, (_, row) =>
    buffer.getLine(start + row)?.translateToString(true).trim() ?? '');
  return trustPromptKey(lines, firstVisible);
}
