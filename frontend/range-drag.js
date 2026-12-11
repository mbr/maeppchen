export function sameHunkSide(left, right) {
  return left.path === right.path && left.hunk === right.hunk && left.side === right.side;
}

export function rangeAnchor(first, last) {
  if (!sameHunkSide(first, last)) return null;
  const anchor = { path: first.path, side: first.side, line: Math.max(first.line, last.line) };
  if (first.line !== last.line) anchor.start_line = Math.min(first.line, last.line);
  return anchor;
}

export function installRangeDrag(scroll, pointFor, onClick, onRange, canComment) {
  let drag = null;
  const previewClasses = ['drag-selected', 'drag-start', 'drag-end'];

  function finish() {
    const selection = drag;
    if (!selection) return null;
    drag = null;
    if (selection.frame !== null) cancelAnimationFrame(selection.frame);
    document.removeEventListener('keydown', cancelFromKeyboard, true);
    window.removeEventListener('blur', finish);
    for (const cell of selection.highlighted) cell.classList.remove(...previewClasses);
    scroll.classList.remove('selecting-range');
    if (selection.gutter.hasPointerCapture(selection.pointer)) {
      selection.gutter.releasePointerCapture(selection.pointer);
    }
    if (selection.group) {
      delete selection.group.dataset.dragOrigin;
      scroll.diffWindow?.release(selection.group);
    }
    return selection;
  }

  function cancelFromKeyboard(event) {
    if (event.key !== 'Escape') return;
    finish();
    event.preventDefault();
  }

  function update() {
    if (!drag) return;
    if (!scroll.isConnected || !drag.gutter.isConnected || !canComment()) {
      finish();
      return;
    }
    const rect = scroll.getBoundingClientRect();
    const top = rect.top + 36;
    const bottom = rect.bottom - 3;
    const distance = drag.y < top + 18 ? drag.y - (top + 18)
      : drag.y > bottom - 18 ? drag.y - (bottom - 18) : 0;
    scroll.scrollTop += Math.sign(distance) * Math.min(18, Math.abs(distance) / 3);
    const y = Math.max(top, Math.min(bottom, drag.y));
    const hit = document.elementFromPoint(drag.x, y)?.closest('.diff-cell');
    const point = pointFor(hit?.querySelector('.gutter'));
    if (!point || !sameHunkSide(drag.start, point) || drag.end?.line === point.line) return;

    drag.end = point;
    drawRange();
  }

  function drawRange() {
    const from = Math.min(drag.start.line, drag.end.line);
    const to = Math.max(drag.start.line, drag.end.line);
    const selected = [];
    for (const element of drag.gutter.closest('.hunk').querySelectorAll('[data-diff-line]')) {
      const [, side, line] = JSON.parse(element.dataset.diffLine);
      if (side === drag.start.side && line >= from && line <= to) {
        selected.push({ element, row: Number(element.parentElement.dataset.diffRow) });
      }
    }
    const next = new Set(selected.map(cell => cell.element));
    for (const element of drag.highlighted) {
      if (!next.has(element)) element.classList.remove(...previewClasses);
    }
    for (const [index, { element, row }] of selected.entries()) {
      element.classList.add('drag-selected');
      element.classList.toggle('drag-start', selected[index - 1]?.row !== row - 1);
      element.classList.toggle('drag-end', selected[index + 1]?.row !== row + 1);
    }
    drag.highlighted = next;
  }

  function tick() {
    update();
    if (drag) drag.frame = requestAnimationFrame(tick);
  }

  scroll.addEventListener('pointerdown', event => {
    const gutter = event.target.closest?.('button.gutter');
    const start = pointFor(gutter);
    if (drag || !start || !event.isPrimary || event.button !== 0 || gutter.disabled || !canComment()) return;
    if (event.pointerType === 'mouse' && event.ctrlKey) return;
    event.preventDefault();
    const x = gutter.getBoundingClientRect().left + gutter.offsetWidth / 2;
    const group = gutter.closest('.diff-row-group');
    if (group) group.dataset.dragOrigin = 'true';
    drag = {
      start, gutter, group, x, y: event.clientY, origin: event.clientY, pointer: event.pointerId,
      highlighted: new Set(), moving: false, end: start, frame: null,
    };
    gutter.setPointerCapture(event.pointerId);
    document.addEventListener('keydown', cancelFromKeyboard, true);
    window.addEventListener('blur', finish);
  });

  scroll.addEventListener('pointermove', event => {
    if (!drag || drag.pointer !== event.pointerId) return;
    drag.y = event.clientY;
    if (drag.moving || Math.abs(drag.y - drag.origin) < 4) return;
    drag.moving = true;
    scroll.classList.add('selecting-range');
    drawRange();
    tick();
  });

  scroll.addEventListener('pointerup', event => {
    if (!drag || drag.pointer !== event.pointerId) return;
    drag.y = event.clientY;
    if (drag.moving) update();
    const selection = finish();
    if (!selection || !canComment()) return;
    if (selection.moving && selection.end.line !== selection.start.line) {
      onRange(selection.start, selection.end);
    } else if (!selection.moving) {
      onClick(selection.start, event.shiftKey);
    }
  });

  for (const type of ['pointercancel', 'lostpointercapture']) {
    scroll.addEventListener(type, event => {
      if (event.pointerId === drag?.pointer) finish();
    });
  }
}
