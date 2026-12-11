export function alignedRows(lines, split) {
  if (!split) return lines.map(line => [line]);
  const rows = [];
  for (let cursor = 0; cursor < lines.length;) {
    const line = lines[cursor];
    if (line.old !== null && line.new !== null) {
      rows.push([line, line]);
      cursor++;
      continue;
    }
    const removed = [];
    const added = [];
    while (cursor < lines.length && (lines[cursor].old === null || lines[cursor].new === null)) {
      const changed = lines[cursor++];
      (changed.new === null ? removed : added).push(changed);
    }
    for (let index = 0; index < Math.max(removed.length, added.length); index++) {
      rows.push([removed[index] ?? null, added[index] ?? null]);
    }
  }
  return rows;
}

// Match words, whitespace, and punctuation independently so changes inside a line stand out.
export function wordChanges(before, after) {
  const tokens = text => text.match(/[\p{L}\p{N}_]+|\s+|[^\p{L}\p{N}_\s]/gu) ?? [];
  return sequenceChanges(tokens(before), tokens(after), 24_000)
    ?? [before, after].map(text => [{ text, changed: true }]);
}

function sequenceChanges(left, right, limit) {
  if (!left.length || !right.length || left.length * right.length > limit) return null;

  const width = right.length + 1;
  const lengths = new Uint16Array((left.length + 1) * width);
  for (let i = left.length - 1; i >= 0; i--) {
    for (let j = right.length - 1; j >= 0; j--) {
      const cell = i * width + j;
      lengths[cell] = left[i] === right[j] ? 1 + lengths[cell + width + 1]
        : Math.max(lengths[cell + 1], lengths[cell + width]);
    }
  }

  const oldPieces = [];
  const newPieces = [];
  let i = 0;
  let j = 0;
  while (i < left.length || j < right.length) {
    if (i < left.length && j < right.length && left[i] === right[j]) {
      oldPieces.push({ text: left[i++], changed: false });
      newPieces.push({ text: right[j++], changed: false });
    } else if (i < left.length && (j === right.length || lengths[(i + 1) * width + j] >= lengths[i * width + j + 1])) {
      oldPieces.push({ text: left[i++], changed: true });
    } else {
      newPieces.push({ text: right[j++], changed: true });
    }
  }
  return [oldPieces, newPieces];
}

export function suggestionDiff(original, replacement) {
  const before = original.split('\n');
  const after = replacement === '' ? [] : replacement.replace(/\n$/, '').split('\n');
  let start = 0;
  let end = 0;
  while (start < before.length && start < after.length && before[start] === after[start]) start++;
  while (end < before.length - start && end < after.length - start
      && before[before.length - 1 - end] === after[after.length - 1 - end]) end++;

  const context = text => ({ kind: 'context', text });
  const rows = before.slice(0, start).map(context);
  const changed = [before.slice(start, before.length - end), after.slice(start, after.length - end)];
  const [old, next] = sequenceChanges(...changed, 100_000)
    ?? changed.map(lines => lines.map(text => ({ text, changed: true })));
  let i = 0;
  let j = 0;
  while (i < old.length || j < next.length) {
    while (old[i]?.changed) rows.push({ kind: 'removed', text: old[i++].text });
    while (next[j]?.changed) rows.push({ kind: 'added', text: next[j++].text });
    if (i < old.length && j < next.length) {
      rows.push(context(old[i++].text));
      j++;
    }
  }
  return end ? rows.concat(before.slice(-end).map(context)) : rows;
}

function rowKind(line) {
  if (!line) return 'spacer';
  if (line.new === null) return 'removed';
  if (line.old === null) return 'added';
  return 'context';
}

// Blocks follow the actual visual rows on each side, including any alignment gaps.
export function diffBlocks(lines, split) {
  const rows = alignedRows(lines, split);
  return rows.map((row, index) => row.map((line, column) => {
    const kind = rowKind(line);
    return {
      line,
      kind,
      first: index === 0 || rowKind(rows[index - 1][column]) !== kind,
      last: index === rows.length - 1 || rowKind(rows[index + 1][column]) !== kind,
    };
  }));
}

export function changedWords(splitBlocks) {
  const changes = new Map();
  let before = [];
  let after = [];
  const highlight = (old, next) => {
    const parts = wordChanges(old.text, next.text);
    const fragments = parts.flat();
    if (!fragments.some(part => part.changed) || !fragments.some(part => !part.changed && part.text.trim())) return;
    changes.set(old, parts[0]);
    changes.set(next, parts[1]);
  };
  for (const [index, [old, next]] of splitBlocks.entries()) {
    if (old.kind === 'removed') before.push(old.line);
    if (next.kind === 'added') after.push(next.line);
    if ((before.length || after.length) && (old.kind === 'context' || index === splitBlocks.length - 1)) {
      matchEditedLines(before, after, highlight);
      before = [];
      after = [];
    }
  }
  return changes;
}

function matchEditedLines(before, after, highlight) {
  if (!before.length || !after.length) return;
  const words = ({ text }) => {
    const tokens = text.match(/[\p{L}\p{N}_]+/gu) ?? [];
    const counts = new Map();
    for (const word of tokens) counts.set(word, (counts.get(word) || 0) + 1);
    return { length: tokens.length, counts };
  };
  const left = before.map(words);
  const right = after.map(words);
  const score = (i, j) => {
    const total = Math.max(left[i].length, right[j].length);
    if (!total || Math.min(left[i].length, right[j].length) * 2 < total) return 0;
    let shared = 0;
    for (const [word, count] of left[i].counts) {
      shared += Math.min(count, right[j].counts.get(word) || 0);
    }
    return shared * 2 >= total ? Math.round(100 * shared / total) : 0;
  };

  // Bound alignment work on large rewrites. Equal-sized rows still get inline
  // highlights if they are similar enough.
  if (before.length * after.length > 1024) {
    for (let i = 0; i < Math.min(before.length, after.length); i++) {
      if (score(i, i)) highlight(before[i], after[i]);
    }
    return;
  }
  const width = after.length + 1;
  const best = new Uint32Array((before.length + 1) * width);
  const scores = new Uint8Array(best.length);
  for (let i = before.length - 1; i >= 0; i--) {
    for (let j = after.length - 1; j >= 0; j--) {
      const index = i * width + j;
      scores[index] = score(i, j);
      best[index] = Math.max(best[index + width], best[index + 1], scores[index] + best[index + width + 1]);
    }
  }
  let i = 0;
  let j = 0;
  while (i < before.length && j < after.length) {
    const index = i * width + j;
    if (scores[index] && best[index] === scores[index] + best[index + width + 1]) {
      highlight(before[i++], after[j++]);
    } else if (best[index + width] >= best[index + 1]) i++;
    else j++;
  }
}

export function indentationGuides(rows, tabSize = 4) {
  const widths = rows.map(row => row.map(({ line }) => {
    if (line?.text.trim()) {
      let width = 0;
      for (const char of line.text) {
        if (char === ' ') width++;
        else if (char === '\t') width += tabSize - (width % tabSize);
        else break;
      }
      return width;
    }
    return null;
  }));
  for (let column = 0; column < (rows[0]?.length || 0); column++) {
    let previous = 0;
    for (let row = 0; row < rows.length; row++) {
      if (widths[row][column] !== null) {
        previous = widths[row][column];
        continue;
      }
      const start = row;
      while (row + 1 < rows.length && widths[row + 1][column] === null) row++;
      const width = Math.min(previous, widths[row + 1]?.[column] ?? 0);
      for (let gap = start; gap <= row; gap++) widths[gap][column] = width;
    }
  }
  return widths;
}
