import assert from 'node:assert/strict';
import test from 'node:test';
import { matchingPeople, mentionAtCaret } from './mentions.js';

test('completes the mention at the caret, including an existing suffix', () => {
  assert.deepEqual(mentionAtCaret('Ask @Alice, please.', 7), { start: 4, end: 10, query: 'al' });
  assert.deepEqual(mentionAtCaret('(@', 2), { start: 1, end: 2, query: '' });
  assert.equal(mentionAtCaret('@alice', 2, 5), null);
});

test('ignores email addresses, paths, and team names', () => {
  assert.equal(mentionAtCaret('me@example.org', 8), null);
  assert.equal(mentionAtCaret('é@example.org', 5), null);
  assert.equal(mentionAtCaret('/@scope/module', 5), null);
  assert.equal(mentionAtCaret('@team/group', 5), null);
});

test('shows participants first and deduplicates GitHub logins case-insensitively', () => {
  const cachedAlice = { login: 'alice', name: 'Alice Adams' };
  const match = matchingPeople('al', [{ login: 'Alice' }, { login: 'alex' }],
    [cachedAlice, { login: 'alexa' }, { login: 'sally' }]);
  assert.deepEqual(match, [cachedAlice, { login: 'alex' }, { login: 'alexa' }]);
});

test('finds given names and other name parts with or without accents', () => {
  const users = [{ login: 'bluebird', name: 'Élodie O’Connor' }, { login: 'turing', name: null }];
  assert.deepEqual(mentionAtCaret('@Élo', 4), { start: 0, end: 4, query: 'élo' });
  assert.deepEqual(matchingPeople('elo', [], users), [users[0]]);
  assert.deepEqual(matchingPeople("o'con", [], users), [users[0]]);
  assert.deepEqual(matchingPeople('tur', [], users), [users[1]]);
});
