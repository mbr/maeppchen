import assert from 'node:assert/strict';
import test from 'node:test';
import { rangeAnchor } from './range-drag.js';

const point = (line, extra = {}) => ({ path: 'src/review.rs', side: 'RIGHT', hunk: 2, line, ...extra });

test('dragging either direction produces the same GitHub range', () => {
  const expected = { path: 'src/review.rs', side: 'RIGHT', start_line: 5, line: 12 };
  assert.deepEqual(rangeAnchor(point(5), point(12)), expected);
  assert.deepEqual(rangeAnchor(point(12), point(5)), expected);
  assert.deepEqual(rangeAnchor(point(5), point(5)), { path: 'src/review.rs', side: 'RIGHT', line: 5 });
});

test('a range remains within one file, diff side, and hunk', () => {
  assert.equal(rangeAnchor(point(5), point(12, { side: 'LEFT' })), null);
  assert.equal(rangeAnchor(point(5), point(12, { hunk: 3 })), null);
  assert.equal(rangeAnchor(point(5), point(12, { path: 'different.rs' })), null);
});
