import { hunkRange } from './diff-context.js';

export const anchorKey = (side, line) => `${side}:${line}`;

function deletedGroups(file) {
  const groups = new Map();
  file.hunks.forEach((hunk, index) => {
    let cursor = hunkRange(hunk.header)?.next[0];
    if (cursor == null) return;
    let group = null;
    for (const line of hunk.lines) {
      if (line.new != null) {
        cursor = line.new + 1;
        group = null;
      } else {
        if (!group) {
          group = { hunk: index, lines: [] };
          groups.set(cursor, groups.has(cursor) ? null : group);
        }
        group.lines.push(line);
      }
    }
  });
  return groups;
}

function uniqueLineOffset(haystack, needle) {
  // Surround the text with newlines so a match must begin and end on line boundaries.
  const text = lines => `\n${lines.map(line => line.text).join('\n')}\n`;
  const full = text(haystack);
  const part = text(needle);
  const first = full.indexOf(part);
  if (first < 0 || full.indexOf(part, first + 1) >= 0) return -1;
  return full.slice(0, first).split('\n').length - 1;
}

export function comparisonAnchors(comparison, full) {
  const toFull = new Map();
  const toComparison = new Map();
  if (!full || comparison.path !== full.path) return { toFull, toComparison };

  function pair(side, displayedLine, displayedHunk, fullLine, fullHunk) {
    toFull.set(anchorKey(side, displayedLine), { line: fullLine, hunk: fullHunk });
    toComparison.set(anchorKey(side, fullLine), { line: displayedLine, hunk: displayedHunk });
  }

  // Both diffs end at the same commit, so after-side file coordinates are shared.
  const after = new Map();
  full.hunks.forEach((hunk, index) => {
    for (const line of hunk.lines) if (line.new != null) after.set(line.new, { text: line.text, hunk: index });
  });
  comparison.hunks.forEach((hunk, index) => {
    for (const line of hunk.lines) {
      if (line.new == null) continue;
      const target = after.get(line.new);
      if (target?.text === line.text) pair('RIGHT', line.new, index, line.new, target.hunk);
    }
  });

  // Before-side numbers come from different commits. Match an unambiguous
  // deletion span at the same boundary in the shared head.
  const fullDeletions = deletedGroups(full);
  for (const [boundary, displayed] of deletedGroups(comparison)) {
    const canonical = fullDeletions.get(boundary);
    if (!displayed || !canonical) continue;
    const d = displayed.lines;
    const c = canonical.lines;
    const displayOffset = d.length > c.length ? uniqueLineOffset(d, c) : 0;
    const fullOffset = d.length <= c.length ? uniqueLineOffset(c, d) : 0;
    if (displayOffset < 0 || fullOffset < 0) continue;
    for (let i = 0; i < Math.min(d.length, c.length); i++) {
      pair('LEFT', d[displayOffset + i].old, displayed.hunk, c[fullOffset + i].old, canonical.hunk);
    }
  }
  return { toFull, toComparison };
}

export function translateAnchor(points, anchor) {
  const start = anchor.start_line ?? anchor.line;
  const first = points.get(anchorKey(anchor.side, start));
  if (!first) return null;
  for (let number = start + 1; number <= anchor.line; number++) {
    const point = points.get(anchorKey(anchor.side, number));
    if (!point || point.hunk !== first.hunk || point.line !== first.line + number - start) return null;
  }
  const mapped = { path: anchor.path, side: anchor.side, line: first.line + anchor.line - start };
  if (anchor.start_line != null) mapped.start_line = first.line;
  return { anchor: mapped, hunk: first.hunk };
}
