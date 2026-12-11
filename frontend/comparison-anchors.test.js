import assert from 'node:assert/strict';
import test from 'node:test';
import { comparisonAnchors, translateAnchor } from './comparison-anchors.js';

const path = 'src/review.rs';
const context = (old, next, text) => ({ old, new: next, text });
const add = (next, text) => context(null, next, text);
const remove = (old, text) => context(old, null, text);
const file = (...hunks) => ({ path, hunks });
const hunk = (header, ...lines) => ({ header, lines });

test('uses shared head coordinates and projects canonical draft ranges back to the comparison', () => {
  const full = file(hunk('@@ -30,3 +5,3 @@',
    context(30, 5, 'start'), remove(31, 'old'), add(6, 'new'), context(32, 7, 'end')));
  const comparison = file(hunk('@@ -90,3 +5,4 @@',
    context(90, 5, 'start'), remove(91, 'old'), add(6, 'new'), context(92, 7, 'end'), add(8, 'comparison only')));
  const mapping = comparisonAnchors(comparison, full);
  const rightRange = { path, side: 'RIGHT', start_line: 5, line: 7 };
  assert.deepEqual(translateAnchor(mapping.toFull, rightRange), { anchor: rightRange, hunk: 0 });
  assert.equal(translateAnchor(mapping.toFull, { ...rightRange, line: 8 }), null);
  const oldLine = { path, side: 'LEFT', line: 91 };
  const canonical = { path, side: 'LEFT', line: 31 };
  assert.deepEqual(translateAnchor(mapping.toFull, oldLine), { anchor: canonical, hunk: 0 });
  assert.deepEqual(translateAnchor(mapping.toComparison, canonical), { anchor: oldLine, hunk: 0 });
});

test('maps a unique deletion span at the same boundary and rejects ambiguous or moved text', () => {
  const full = file(hunk('@@ -20,2 +3,0 @@', remove(20, 'first'), remove(21, 'second')));
  const comparison = file(hunk('@@ -40,3 +3,0 @@',
    remove(40, 'other'), remove(41, 'first'), remove(42, 'second')));
  const requested = { path, side: 'LEFT', start_line: 41, line: 42 };
  const maps = comparisonAnchors(comparison, full);
  assert.deepEqual(translateAnchor(maps.toFull, requested), {
    anchor: { path, side: 'LEFT', start_line: 20, line: 21 }, hunk: 0,
  });
  assert.equal(translateAnchor(maps.toFull, { ...requested, start_line: 40 }), null);
  const moved = file(hunk('@@ -40,2 +8,0 @@', remove(40, 'first'), remove(41, 'second')));
  assert.equal(comparisonAnchors(moved, full).toFull.size, 0);
  const repeated = file(hunk('@@ -40,4 +3,0 @@',
    remove(40, 'first'), remove(41, 'second'), remove(42, 'first'), remove(43, 'second')));
  assert.equal(comparisonAnchors(repeated, full).toFull.size, 0);
});

test('rejects a comparison range that crosses canonical hunks or has different head text', () => {
  const full = file(hunk('@@ -20 +6 @@', context(20, 6, 'one')),
    hunk('@@ -30 +7 @@', context(30, 7, 'two')));
  const comparison = file(hunk('@@ -40,2 +6,2 @@', context(40, 6, 'one'), context(41, 7, 'two')));
  const points = comparisonAnchors(comparison, full).toFull;
  assert.equal(translateAnchor(points, { path, side: 'RIGHT', start_line: 6, line: 7 }), null);
  const different = file(hunk('@@ -40 +6 @@', context(40, 6, 'different')));
  assert.equal(comparisonAnchors(different, full).toFull.size, 0);
});
