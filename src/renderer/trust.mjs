// Reads the folder trust prompt. Reworded choices and other screens are left to the user.
const UP = '\x1b[A';
const DOWN = '\x1b[B';
const ENTER = '\r';
const HEADING = /^(?:Accessing workspace:|Trust this (folder|repository)\?)$/;

export function trustPromptKey(lines, firstVisible = 0) {
  const heading = lines.findLastIndex((line) => HEADING.test(line));
  const visible = lines.slice(Math.max(heading + 1, firstVisible)).filter(Boolean);
  const [footer, second, first, guide] = visible.slice(-4).reverse();
  if (heading < 0 || !/^enter to confirm · esc to cancel$/i.test(footer ?? '')) return null;
  // Claude Code 2.1.353 asks "Trust this folder?", or "repository" from a subfolder of one, in a few lines.
  const subject = HEADING.exec(lines[heading])[1];
  if (subject) {
    if (!lines.slice(heading + 1, heading + 12).some((line) => line.startsWith('Files here can run code'))) return null;
  // A short terminal scrolls the older heading away. Require the rest of the original prompt.
  } else if (heading < firstVisible && (!/(^|\s)Security guide(?:: \S+)?$/.test(guide ?? '')
    || !lines.slice(heading + 1).some((line) => line.startsWith('Quick safety check:')))) return null;
  // The options come in either order and the cursor starts on either one.
  const accept = `Yes, I trust this ${subject ?? 'folder'}`;
  const rows = [first ?? '', second ?? ''];
  const options = rows.map((line) => line.replace(/^[❯›>] /, ''));
  const yes = options.indexOf(accept);
  if (yes < 0 || options[1 - yes] !== 'No, exit') return null;
  const cursor = rows.findIndex((line) => /^[❯›>] /.test(line));
  if (cursor < 0 || rows.filter((line) => /^[❯›>] /.test(line)).length !== 1) return null;
  if (cursor === yes) return ENTER;
  return yes < cursor ? UP : DOWN;
}

export function nextTrustAnswer(state, key, now) {
  const changedAt = key === state.key ? state.changedAt : now;
  let { arrowAt, enterAt } = state;
  let send = null;
  if (key !== state.key) enterAt = undefined;
  if (key === ENTER && now - changedAt >= 500 && now - (enterAt ?? -Infinity) >= 1000) {
    enterAt = now;
    send = key;
  } else if ((key === UP || key === DOWN) && now - (arrowAt ?? -Infinity) >= 1000) {
    arrowAt = now;
    send = key;
  }
  return { state: { key, changedAt, arrowAt, enterAt }, send };
}

export function terminalTrustPromptKey(term) {
  const buffer = term.buffer.active;
  const start = Math.max(0, buffer.baseY - term.rows * 4);
  const firstVisible = buffer.baseY - start;
  const lines = Array.from({ length: firstVisible + term.rows }, (_, row) =>
    buffer.getLine(start + row)?.translateToString(true).trim() ?? '');
  return trustPromptKey(lines, firstVisible);
}
