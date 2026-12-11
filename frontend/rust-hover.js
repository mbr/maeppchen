function tokenAt(code, x, y) {
  const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  let offset = 0;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    range.selectNodeContents(node);
    const rect = range.getBoundingClientRect();
    if (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom) {
      for (const match of code.textContent.matchAll(/(?:r#)?[\p{XID_Start}_]\p{XID_Continue}*/gu)) {
        const from = Math.max(0, match.index - offset);
        const to = Math.min(node.length, match.index + match[0].length - offset);
        if (from >= to) continue;
        range.setStart(node, from);
        range.setEnd(node, to);
        const token = range.getBoundingClientRect();
        if (x >= token.left && x < token.right) return match.index;
      }
      return null;
    }
    offset += node.length;
  }
  return null;
}

function highlightedText(container, value, highlight) {
  let offset = 0;
  for (const token of highlight(value)) {
    const span = document.createElement('span');
    span.className = token.kind;
    span.textContent = value.slice(token.start, token.end);
    container.append(value.slice(offset, token.start), span);
    offset = token.end;
  }
  container.append(value.slice(offset));
}

function formatHover(tooltip, text, highlight) {
  tooltip.replaceChildren();
  for (const block of text.trim().split(/(```[^\n]*\n[\s\S]*?\n```)/g)) {
    if (!block.trim()) continue;
    if (block.startsWith('```')) {
      const code = document.createElement('pre');
      const value = block.slice(block.indexOf('\n') + 1, -4);
      highlightedText(code, value, highlight);
      tooltip.append(code);
      continue;
    }
    for (const paragraph of block.trim().split(/\n\s*\n|\n?(?:^|\n)---+\s*/g)) {
      if (!paragraph.trim() || /^---+$/.test(paragraph.trim())) continue;
      const body = document.createElement('p');
      for (const [index, part] of paragraph.replace(/^#{1,6} /gm, '').split('`').entries()) {
        if (index % 2) {
          const inline = document.createElement('code');
          inline.textContent = part;
          body.append(inline);
        } else body.append(part);
      }
      tooltip.append(body);
    }
  }
}

const definitionDialog = document.getElementById('rust-definition');
window.addEventListener('keydown', event => {
  if (event.key !== 'Escape' || !definitionDialog.open) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  definitionDialog.close();
}, { capture: true });
definitionDialog.addEventListener('cancel', event => {
  event.preventDefault();
  definitionDialog.close();
});

function showSource(source, text, line, highlight) {
  const lines = text.split(/\r?\n/);
  if (lines.at(-1) === '') lines.pop();
  const pageSize = 60;
  const selection = line - 1;
  let start = Math.max(0, selection - 24);
  let end = Math.min(lines.length, start + pageSize);
  const rows = (from, to) => lines.slice(from, to).map((text, offset) => {
    const number = from + offset + 1;
    const row = document.createElement('span');
    row.className = 'definition-line';
    row.dataset.line = number;
    row.classList.toggle('definition-hit', number === line);
    const gutter = document.createElement('span');
    gutter.className = 'definition-number';
    gutter.textContent = number;
    gutter.setAttribute('aria-hidden', 'true');
    const code = document.createElement('code');
    highlightedText(code, text, highlight);
    row.append(gutter, code);
    return row;
  });
  source.replaceChildren(...rows(start, end));
  source.hidden = false;
  source.scrollLeft = 0;
  const current = source.children[selection - start];
  source.scrollTop = current ? current.offsetTop - source.clientHeight / 3 : 0;
  source.onscroll = () => {
    if (start && source.scrollTop <= 64) {
      const height = source.scrollHeight;
      const top = source.scrollTop;
      const earlier = Math.max(0, start - pageSize);
      source.prepend(...rows(earlier, start));
      start = earlier;
      source.scrollTop = top + source.scrollHeight - height;
    }
    if (end < lines.length && source.scrollHeight - source.clientHeight - source.scrollTop <= 64) {
      const later = Math.min(lines.length, end + pageSize);
      source.append(...rows(end, later));
      end = later;
    }
  };
}

function peekDefinition(options, point) {
  const { lookup, definition, definitionSource, highlight } = options;
  const dialog = definitionDialog;
  const status = document.getElementById('rust-definition-status');
  const path = document.getElementById('rust-definition-path');
  const select = document.getElementById('rust-definition-target');
  const source = document.getElementById('rust-definition-source');
  const tooltip = document.getElementById('rust-definition-tooltip');
  const back = document.getElementById('rust-definition-back');
  const session = new AbortController();
  const history = [];
  let activePath;
  let request;
  dialog.addEventListener('close', () => {
    session.abort();
    if (!dialog.open) {
      source.onscroll = null;
      select.onchange = null;
    }
  }, { once: true });
  select.hidden = source.hidden = true;
  select.replaceChildren();
  source.replaceChildren();
  path.textContent = '';
  tooltip.hidden = true;
  back.disabled = true;
  back.addEventListener('click', () => {
    const previous = history.pop();
    if (!previous) return;
    request = null;
    activePath = previous.path;
    path.textContent = previous.label;
    status.textContent = '';
    tooltip.hidden = true;
    select.replaceChildren(...previous.options);
    select.hidden = previous.hidden;
    select.selectedIndex = previous.selected;
    select.onchange = previous.onchange;
    source.onscroll = null;
    source.replaceChildren(...previous.rows);
    source.scrollTop = previous.top;
    source.scrollLeft = previous.left;
    source.onscroll = previous.onscroll;
    back.disabled = !history.length;
  }, { signal: session.signal });
  dialog.showModal();
  const active = pending => dialog.open && !session.signal.aborted && request === pending;

  async function show(target, pending) {
    const label = `${target.path}:${target.line}`;
    if (activePath && path.textContent === label) {
      status.textContent = '';
      return;
    }
    const text = await definitionSource(target.path);
    if (!active(pending)) return;
    if (activePath) {
      history.push({
        path: activePath, label: path.textContent, rows: [...source.children], options: [...select.options],
        onchange: select.onchange, hidden: select.hidden, selected: [...select.options].findIndex(option => option.text === path.textContent),
        onscroll: source.onscroll, top: source.scrollTop, left: source.scrollLeft,
      });
      back.disabled = false;
    }
    activePath = target.path;
    path.textContent = label;
    status.textContent = '';
    tooltip.hidden = true;
    showSource(source, text, target.line, highlight);
  }

  function showError(error, pending) {
    if (active(pending)) status.textContent = typeof error === 'string' ? error : error.message;
  }

  async function jump({ path, line, column, code }) {
    const pending = {};
    request = pending;
    status.textContent = 'Looking up definition…';
    const text = code.textContent;
    try {
      let definitions = await definition(path, line, column, text);
      if (!definitions.length && active(pending)) {
        await new Promise(resolve => setTimeout(resolve, 450));
        if (active(pending)) definitions = await definition(path, line, column, text);
      }
      if (!active(pending)) return;
      if (!definitions.length) {
        status.textContent = 'No definition found in the saved Rust sources.';
        return;
      }
      await show(definitions[0], pending);
      if (!active(pending)) return;
      select.hidden = definitions.length < 2;
      select.replaceChildren();
      if (select.hidden) {
        select.onchange = null;
        return;
      }
      for (const [index, target] of definitions.entries()) {
        select.add(new Option(`${target.path}:${target.line}`, index));
      }
      select.onchange = async () => {
        const selection = {};
        request = selection;
        status.textContent = 'Loading saved source…';
        try {
          await show(definitions[select.selectedIndex], selection);
        } catch (error) {
          showError(error, selection);
        }
      };
    } catch (error) {
      showError(error, pending);
    }
  }

  installSymbolNavigation(source, {
    tooltip, lookup, highlight, jump, signal: session.signal,
    resolve: event => {
      const code = event.target.closest?.('.definition-line code');
      const line = Number(code?.parentElement.dataset.line);
      return code && activePath && line ? { code, path: activePath, line } : null;
    },
  });
  void jump(point);
}

export function installRustHover(scroll, options) {
  installSymbolNavigation(scroll, {
    tooltip: document.getElementById('rust-tooltip'),
    lookup: options.lookup,
    highlight: options.highlight,
    jump: point => peekDefinition(options, point),
    resolve: event => {
      const code = event.target.closest?.('.diff-cell code');
      const key = code?.closest('[data-diff-line]')?.dataset.diffLine;
      if (!key) return null;
      const [path, side, line] = JSON.parse(key);
      return path.endsWith('.rs') && options.isEnabled(side) ? { code, path, line } : null;
    },
  });
}

function installSymbolNavigation(container, { tooltip, lookup, highlight, jump, resolve, signal }) {
  let request = null;
  let timer = null;
  let lastPoint;

  function hide() {
    clearTimeout(timer);
    request = null;
    tooltip.hidden = true;
  }

  function position(event) {
    const point = event.pointerType === 'touch' ? null : resolve(event);
    if (!point) return null;
    const column = tokenAt(point.code, event.clientX, event.clientY);
    return column === null ? null : { ...point, column };
  }

  container.addEventListener('click', event => {
    if (!event.metaKey || event.button !== 0) return;
    const point = position(event);
    if (!point) return;
    event.preventDefault();
    hide();
    jump(point);
  }, { signal });

  container.addEventListener('pointermove', event => {
    const point = event.buttons ? null : position(event);
    if (!point) {
      hide();
      return;
    }
    const { code, path, line, column } = point;
    lastPoint = { x: event.clientX, y: event.clientY };
    const key = JSON.stringify([path, line, column]);
    if (request?.key === key) return;
    hide();
    const active = { key };
    request = active;
    timer = setTimeout(async () => {
      let text;
      try {
        text = await lookup(path, line, column, code.textContent);
        if (!text && request === active) {
          await new Promise(resolve => setTimeout(resolve, 450));
          if (request === active) text = await lookup(path, line, column, code.textContent);
        }
      } catch (error) {
        text = typeof error === 'string' ? error : error?.message;
      }
      if (request !== active || !container.isConnected || !code.isConnected || !text) return;
      formatHover(tooltip, text, highlight);
      const hint = document.createElement('div');
      hint.className = 'rust-definition-hint';
      hint.textContent = '⌘-click to peek at the definition';
      tooltip.append(hint);
      tooltip.hidden = false;
      const { width, height } = tooltip.getBoundingClientRect();
      tooltip.style.left = `${Math.max(8, Math.min(lastPoint.x + 14, window.innerWidth - width - 8))}px`;
      const below = lastPoint.y + 18;
      const top = below + height < window.innerHeight ? below : lastPoint.y - height - 10;
      tooltip.style.top = `${Math.max(8, top)}px`;
    }, 450);
  }, { signal });
  container.addEventListener('pointerleave', hide, { signal });
  container.addEventListener('pointerdown', hide, { signal });
  container.addEventListener('wheel', hide, { passive: true, signal });
  container.addEventListener('scroll', hide, { passive: true, signal });
  signal?.addEventListener('abort', hide, { once: true });
}
