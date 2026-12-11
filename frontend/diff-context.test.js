import assert from 'node:assert/strict';
import test from 'node:test';
import { contextGap, contextRows, revealContext } from './diff-context.js';

test('numbers both sides of a gap and never duplicates lines when revealing both ends', () => {
  const hunks = [{ header: '@@ -3,2 +3,4 @@' }, { header: '@@ -29,2 +31,2 @@' }];
  const text = Array.from({ length: 50 }, (_, index) => String(index + 1));
  const gap = contextGap(hunks, 1, text.length);
  const rows = contextRows(gap, text, revealContext(revealContext({}, 'above'), 'below'));
  const all = [...rows.below, ...rows.above];
  assert.equal(rows.remaining, 0);
  assert.equal(all.length, 24);
  assert.deepEqual(all[0], { text: '7', old: 5, new: 7 });
  assert.deepEqual(all.at(-1), { text: '30', old: 28, new: 30 });
});

test('uses the boundary after a zero-length side and skips mismatched gaps', () => {
  const hunks = [{ header: '@@ -7,2 +6,0 @@' }];
  assert.deepEqual(contextGap(hunks, 0, 20), { old: 1, start: 1, end: 7 });
  assert.deepEqual(contextGap(hunks, 1, 20), { old: 9, start: 7, end: 21 });
  assert.equal(contextGap([{ header: '@@ -7,2 +8,2 @@' }], 0, 20), null);
});
