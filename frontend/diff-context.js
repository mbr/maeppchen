const CONTEXT_STEP = 20;

export function hunkRange(header) {
  const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(header);
  if (!match) return null;
  const side = (start, count = '1') => {
    const first = Number(start) + (Number(count) === 0 ? 1 : 0);
    return [first, first + Number(count)];
  };
  return { old: side(match[1], match[2]), next: side(match[3], match[4]) };
}

export function contextGap(hunks, index, lineCount) {
  const previous = index ? hunkRange(hunks[index - 1].header) : null;
  const next = index < hunks.length ? hunkRange(hunks[index].header) : null;
  if (index && !previous || index < hunks.length && !next) return null;
  const old = previous?.old[1] ?? 1;
  const start = previous?.next[1] ?? 1;
  const end = next?.next[0] ?? (lineCount == null ? null : lineCount + 1);
  if (next && next.old[0] - old !== end - start || end != null && end <= start) return null;
  return { old, start, end };
}

export function contextRows(gap, source, revealed = {}) {
  if (!source || gap.end == null) return { above: [], below: [], remaining: null };
  const end = Math.min(gap.end, source.length + 1);
  const frontEnd = Math.min(end, gap.start + (revealed.below || 0));
  const backStart = Math.max(frontEnd, end - (revealed.above || 0));
  const rows = (start, stop) => source.slice(start - 1, stop - 1).map((text, index) => ({
    text, old: gap.old + start - gap.start + index, new: start + index,
  }));
  return { below: rows(gap.start, frontEnd), above: rows(backStart, end), remaining: Math.max(0, backStart - frontEnd) };
}

export function revealContext(revealed, direction) {
  return { ...revealed, [direction]: (revealed?.[direction] || 0) + CONTEXT_STEP };
}
