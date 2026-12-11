export function diffLineKey(path, side, line) {
  return JSON.stringify([path, side, line]);
}

export function findDiffMatches(files, query) {
  if (!query) return [];
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'giu');
  const matches = [];
  for (const [index, file] of files.entries()) {
    for (const hunk of file.hunks) {
      for (const line of hunk.lines) {
        const side = line.new === null ? 'LEFT' : 'RIGHT';
        const number = line.new ?? line.old;
        if (number == null) continue;
        let key;
        for (const match of line.text.matchAll(pattern)) {
          key ??= diffLineKey(file.path, side, number);
          matches.push({ index, side, number, key, start: match.index, end: match.index + match[0].length });
        }
      }
    }
  }
  return matches;
}

function textRanges(code, matches) {
  const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  let node = walker.nextNode();
  let offset = 0;
  function advanceTo(column) {
    while (node && offset + node.length < column) {
      offset += node.length;
      node = walker.nextNode();
    }
  }
  return matches.map(match => {
    const range = new Range();
    advanceTo(match.start);
    range.setStart(node, match.start - offset);
    advanceTo(match.end);
    range.setEnd(node, match.end - offset);
    return range;
  });
}

export function createDiffSearch({ files, reveal }) {
  const bar = document.createElement('form');
  bar.id = 'diff-find';
  bar.className = 'diff-find';
  bar.setAttribute('role', 'search');
  bar.setAttribute('aria-label', 'Find in diff');
  bar.hidden = true;

  const input = document.createElement('input');
  input.type = 'search';
  input.placeholder = 'Find in diff';
  input.setAttribute('aria-label', 'Find in diff');
  input.spellcheck = false;
  const count = document.createElement('output');
  count.className = 'diff-find-count';
  count.setAttribute('role', 'status');

  let scroll;
  let toggle;
  let previousFocus;
  let matches = [];
  let active = 0;
  let searched;
  let byLine = new Map();
  let timer;
  let frame;
  let currentLine;

  function control(label, symbol, action) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'small-button';
    button.textContent = symbol;
    button.setAttribute('aria-label', label);
    button.title = label;
    button.addEventListener('click', action);
    return button;
  }

  const previous = control('Previous match', '↑', () => step(-1));
  const next = control('Next match', '↓', () => step(1));
  bar.append(input, count, previous, next, control('Close search', '×', () => close()));
  const observer = new MutationObserver(() => {
    if (bar.hidden || !matches.length || frame != null) return;
    frame = requestAnimationFrame(() => {
      frame = null;
      paint();
    });
  });

  function paint() {
    currentLine?.classList.remove('diff-find-current-line');
    currentLine = null;
    const registry = typeof Highlight === 'function' ? CSS.highlights : null;
    if (bar.hidden || !scroll?.isConnected || !matches.length) {
      registry?.delete('diff-find-match');
      registry?.delete('diff-find-current');
      return;
    }
    const current = matches[active];
    const all = registry && new Highlight();
    const selected = registry && new Highlight();
    for (const cell of scroll.querySelectorAll('[data-diff-line]')) {
      const rowMatches = byLine.get(cell.dataset.diffLine);
      if (!rowMatches) continue;
      if (current.key === cell.dataset.diffLine) {
        cell.classList.add('diff-find-current-line');
        currentLine = cell;
      }
      if (all) textRanges(cell.querySelector('.code-text'), rowMatches).forEach((range, index) => {
        (rowMatches[index] === current ? selected : all).add(range);
      });
    }
    registry?.set('diff-find-match', all);
    registry?.set('diff-find-current', selected);
  }

  function showMatch() {
    previous.disabled = next.disabled = matches.length < 2;
    count.textContent = matches.length ? `${active + 1} of ${matches.length}`
      : input.value ? 'No matches' : '';
    const match = matches[active];
    if (match) {
      const code = reveal(match);
      if (code) scroll.revealHorizontal?.(code, textRanges(code, [match])[0]);
    }
    paint();
  }

  function search() {
    clearTimeout(timer);
    timer = undefined;
    searched = input.value;
    matches = findDiffMatches(files(), searched);
    active = 0;
    byLine = new Map();
    for (const match of matches) {
      if (!byLine.has(match.key)) byLine.set(match.key, []);
      byLine.get(match.key).push(match);
    }
    showMatch();
  }

  function step(direction) {
    if (timer != null) {
      search();
      if (direction > 0) return;
    }
    if (!matches.length) return;
    active = (active + direction + matches.length) % matches.length;
    showMatch();
  }

  function close(restoreFocus = true) {
    clearTimeout(timer);
    timer = undefined;
    bar.hidden = true;
    toggle?.setAttribute('aria-expanded', 'false');
    paint();
    if (restoreFocus) {
      const target = previousFocus?.isConnected && previousFocus !== document.body ? previousFocus : toggle;
      target?.focus({ preventScroll: true });
    }
    previousFocus = null;
  }

  function open() {
    if (bar.hidden) {
      previousFocus = document.activeElement;
      bar.hidden = false;
      toggle?.setAttribute('aria-expanded', 'true');
      if (searched === input.value) paint();
      else search();
    }
    input.focus({ preventScroll: true });
    input.select();
  }

  bar.addEventListener('submit', event => event.preventDefault());
  input.addEventListener('input', event => {
    if (event.isComposing) return;
    clearTimeout(timer);
    timer = setTimeout(search, 75);
  });
  input.addEventListener('keydown', event => {
    if (event.key !== 'Enter' || event.isComposing) return;
    event.preventDefault();
    step(event.shiftKey ? -1 : 1);
  });

  return {
    open,
    step,
    get isOpen() { return !bar.hidden; },
    close,
    attach(toolbar, container, button) {
      observer.disconnect();
      scroll = container;
      toggle = button;
      toggle.setAttribute('aria-expanded', String(!bar.hidden));
      toggle.setAttribute('aria-controls', bar.id);
      toolbar.after(bar);
      observer.observe(scroll, { childList: true, subtree: true });
      requestAnimationFrame(paint);
    },
    reset() {
      close(false);
      observer.disconnect();
      scroll = toggle = null;
      input.value = '';
      searched = undefined;
      matches = [];
      byLine.clear();
    },
  };
}
