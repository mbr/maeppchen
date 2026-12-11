import assert from 'node:assert/strict';
import test from 'node:test';
import { diffLineKey, findDiffMatches } from './diff-search.js';

test('finds diff text across files and hunks with one result per context occurrence', () => {
  const files = [
    { path: 'first.rs', hunks: [{ lines: [
      { old: 4, new: null, text: 'old hit' },
      { old: null, new: 8, text: 'new HIT' },
      { old: 5, new: 9, text: 'context hit hit' },
    ] }] },
    { path: 'last.rs', hunks: [{ lines: [] }, { lines: [
      { old: null, new: 900, text: 'distant hit' },
    ] }] },
  ];
  assert.deepEqual(findDiffMatches(files, 'hit').map(({ index, key, start }) => [index, key, start]), [
    [0, diffLineKey('first.rs', 'LEFT', 4), 4],
    [0, diffLineKey('first.rs', 'RIGHT', 8), 4],
    [0, diffLineKey('first.rs', 'RIGHT', 9), 8],
    [0, diffLineKey('first.rs', 'RIGHT', 9), 12],
    [1, diffLineKey('last.rs', 'RIGHT', 900), 8],
  ]);
});

test('treats search punctuation literally and retains UTF-16 columns for highlights', () => {
  const files = [{ path: 'last.rs', hunks: [{ lines: [{ old: null, new: 2, text: '🚀 [A.*] [b.*]' }] }] }];
  assert.deepEqual(findDiffMatches(files, '[a.*]').map(({ start, end }) => [start, end]), [[3, 8]]);
  assert.deepEqual(findDiffMatches(files, ''), []);
});
