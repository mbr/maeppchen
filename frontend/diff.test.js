import assert from 'node:assert/strict';
import test from 'node:test';
import { alignedRows, changedWords, diffBlocks, indentationGuides, suggestionDiff, wordChanges } from './diff.js';

test('pairs replacements and retains original line numbers on both sides', () => {
  const context = { text: 'unchanged', old: 8, new: 11 };
  const removed = { text: 'old', old: 9, new: null };
  const added = { text: 'new', old: null, new: 12 };
  const extra = { text: 'extra', old: null, new: 13 };
  assert.deepEqual(alignedRows([context, removed, added, extra], true), [
    [context, context], [removed, added], [null, extra],
  ]);
  assert.deepEqual(alignedRows([context, removed, added, extra], false), [
    [context], [removed], [added], [extra],
  ]);
});

test('word fragments leave shared punctuation and whitespace intact', () => {
  const [before, after] = wordChanges('return old(value);', 'return fresh(value);');
  assert.equal(before.filter(part => part.changed).map(part => part.text).join(''), 'old');
  assert.equal(after.filter(part => part.changed).map(part => part.text).join(''), 'fresh');
  assert.equal(before.map(part => part.text).join(''), 'return old(value);');
  assert.equal(after.map(part => part.text).join(''), 'return fresh(value);');
});

test('suggestions diff the selected text against the replacement and retain matching lines', () => {
  assert.deepEqual(suggestionDiff('start\nold\nkeep\nlast', 'start\nnew\nkeep\nextra\nlast\n'), [
    { kind: 'context', text: 'start' },
    { kind: 'removed', text: 'old' },
    { kind: 'added', text: 'new' },
    { kind: 'context', text: 'keep' },
    { kind: 'added', text: 'extra' },
    { kind: 'context', text: 'last' },
  ]);
});

test('an empty suggestion deletes the selection and a blank line replaces it', () => {
  const removed = { kind: 'removed', text: '  value' };
  assert.deepEqual(suggestionDiff('  value', ''), [removed]);
  assert.deepEqual(suggestionDiff('  value', '\n'), [removed, { kind: 'added', text: '' }]);
  assert.deepEqual(suggestionDiff('', '\n'), [{ kind: 'context', text: '' }]);
});

test('marks independent block edges and spacers on both sides of a multi-line change', () => {
  const removed = { text: 'old', old: 9, new: null };
  const first = { text: 'first', old: null, new: 12 };
  const middle = { text: 'middle', old: null, new: 13 };
  const last = { text: 'last', old: null, new: 14 };
  const blocks = diffBlocks([removed, first, middle, last], true);
  assert.deepEqual(blocks.map(row => row.map(({ kind, first, last }) => [kind, first, last])), [
    [['removed', true, true], ['added', true, false]],
    [['spacer', true, false], ['added', false, false]],
    [['spacer', false, true], ['added', false, true]],
  ]);
  assert.equal(changedWords(blocks).size, 0);
});

test('highlights changed words on both sides within a multiline replacement', () => {
  const removed = [
    { text: 'let channel = old(source);', old: 10, new: null },
    { text: 'emit(previous, target);', old: 11, new: null },
  ];
  const added = [
    { text: 'trace("begin");', old: null, new: 10 },
    { text: 'let channel = fresh(source);', old: null, new: 11 },
    { text: 'emit(current, target);', old: null, new: 12 },
  ];
  const changes = changedWords(diffBlocks([...removed, ...added], true));
  const highlights = line => changes.get(line)?.filter(part => part.changed).map(part => part.text).join('');
  assert.deepEqual(removed.map(highlights), ['old', 'previous']);
  assert.deepEqual(added.map(highlights), [undefined, 'fresh', 'current']);
});

test('keeps word matching within one contiguous block of edits', () => {
  const old = { text: 'return old(value);', old: 1, new: null };
  const context = { text: 'log(value);', old: 2, new: 1 };
  const next = { text: 'return fresh(value);', old: null, new: 2 };
  assert.equal(changedWords(diffBlocks([old, context, next], true)).size, 0);
});

test('indent guides meet across blank lines, with tab stops and independent columns', () => {
  const old = text => ({ line: { text } });
  const rows = [[old('\tfn f()'), old('        before')],
    [old(''), { line: null }], [old('    after'), old('            after')]];
  assert.deepEqual(indentationGuides(rows), [[4, 8], [4, 8], [4, 12]]);
});
