export function mentionAtCaret(value, start, end = start) {
  if (start !== end) return null;
  const match = /(?:^|[^\p{L}\p{M}\p{N}_.@/-])@([\p{L}\p{M}\p{N}_'’-]*)$/u.exec(value.slice(0, start));
  if (!match) return null;
  const suffix = /^[\p{L}\p{M}\p{N}_-]*/u.exec(value.slice(start))[0];
  const endOfMention = start + suffix.length;
  if (/^[\p{L}\p{N}_@/-]/u.test(value.slice(endOfMention))) return null;
  return { start: start - match[1].length - 1, end: endOfMention, query: match[1].toLowerCase() };
}

const searchable = text => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().replaceAll('’', "'");

export function matchingPeople(query, participants, cached) {
  const people = new Map();
  for (const person of [...participants, ...cached]) {
    const { login, name } = person;
    if (!login || !/^[a-z0-9][a-z0-9_-]*$/i.test(login)) continue;
    const key = login.toLowerCase();
    if (!people.has(key) || (!people.get(key).name && name)) people.set(key, person);
  }
  const prefix = searchable(query);
  return [...people.values()].filter(({ login, name }) =>
    login.toLowerCase().startsWith(prefix) ||
    (name && searchable(name).split(/[^\p{L}\p{N}’'-]+/u).some(part => part.startsWith(prefix)))
  ).slice(0, 7);
}

export function installMentionSuggestions({ participants, repositoryUsers }) {
  const popup = document.createElement('div');
  popup.className = 'mention-list';
  popup.id = 'mention-suggestions';
  popup.setAttribute('role', 'listbox');
  popup.setAttribute('aria-label', 'GitHub mention suggestions');
  let editor;
  let matches = [];
  let selected = 0;
  let pending;

  function close() {
    editor?.removeAttribute('aria-controls');
    editor?.removeAttribute('aria-activedescendant');
    popup.remove();
    editor = null;
    matches = [];
    pending = null;
  }

  function activeMention(input) {
    return input?.matches?.('textarea.comment-input:not([readonly]):not([disabled])')
      && mentionAtCaret(input.value, input.selectionStart, input.selectionEnd);
  }

  function position() {
    const rect = editor.getBoundingClientRect();
    const { clientWidth, clientHeight } = document.documentElement;
    if (!rect.width || rect.bottom <= 0 || rect.top >= clientHeight) {
      close();
      return;
    }
    popup.style.width = Math.min(260, clientWidth - 16) + 'px';
    popup.style.left = Math.max(8, Math.min(rect.left, clientWidth - popup.offsetWidth - 8)) + 'px';
    const below = rect.bottom + popup.offsetHeight + 12 <= clientHeight;
    popup.style.top = Math.max(8, below ? rect.bottom + 4 : rect.top - popup.offsetHeight - 4) + 'px';
  }

  function highlight(index) {
    selected = index;
    Array.from(popup.children).forEach((option, i) => {
      option.setAttribute('aria-selected', String(i === index));
    });
    editor.setAttribute('aria-activedescendant', popup.children[index].id);
  }

  function render(people, preferred) {
    matches = people;
    if (!matches.length) {
      editor.removeAttribute('aria-controls');
      editor.removeAttribute('aria-activedescendant');
      popup.remove();
      return;
    }
    popup.replaceChildren(...matches.map(({ login, name }, index) => {
      const option = document.createElement('div');
      option.id = popup.id + '-' + index;
      option.dataset.index = index;
      option.setAttribute('role', 'option');
      if (name) {
        const label = document.createElement('span');
        label.textContent = name;
        option.append(label);
      }
      const handle = document.createElement('span');
      handle.className = name ? 'mention-handle' : '';
      handle.textContent = '@' + login;
      option.append(handle);
      return option;
    }));
    (editor.closest('dialog') || document.body).append(popup);
    editor.setAttribute('aria-controls', popup.id);
    highlight(Math.max(0, matches.findIndex(person => person.login === preferred)));
    position();
  }

  function update(input) {
    const token = activeMention(input);
    if (!token || document.activeElement !== input) {
      if (editor === input) close();
      return;
    }
    if (editor !== input) {
      close();
      editor = input;
    }
    const lookup = repositoryUsers();
    if (lookup !== pending) {
      pending = lookup;
      lookup?.done.then(() => {
        if (pending === lookup && editor === input) update(input);
      }, () => {});
    }
    render(matchingPeople(token.query, participants(), lookup?.users || []), matches[selected]?.login);
  }

  function insert(login) {
    const input = editor;
    const token = activeMention(input);
    if (!token || !login || document.activeElement !== input) return;
    const next = input.value[token.end];
    const replacement = '@' + login + (!next || /[\p{L}\p{N}]/u.test(next) ? ' ' : '');
    if (input.maxLength >= 0 && input.value.length - (token.end - token.start) + replacement.length > input.maxLength) return;
    input.setRangeText(replacement, token.start, token.end, 'end');
    // Keep the existing draft and autosave handlers in charge of persisting the edit.
    const caret = input.selectionStart;
    input.dispatchEvent(new Event('input'));
    close();
    if (next === ' ') input.setSelectionRange(caret + 1, caret + 1);
  }

  document.addEventListener('input', event => {
    if (!event.isComposing) update(event.target);
  }, true);
  document.addEventListener('compositionend', event => update(event.target));
  document.addEventListener('click', event => {
    if (event.target.matches('textarea.comment-input')) update(event.target);
  });
  document.addEventListener('focusout', event => {
    if (event.target === editor) close();
  });
  document.addEventListener('selectionchange', () => {
    if (editor && !activeMention(editor)) close();
  });
  document.addEventListener('scroll', () => {
    if (editor?.isConnected && popup.isConnected) position();
    else if (editor && !editor.isConnected) close();
  }, true);
  window.addEventListener('resize', close);
  document.addEventListener('keyup', event => {
    if (!event.isComposing && ['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) update(event.target);
  });
  document.addEventListener('keydown', event => {
    if (editor !== event.target || event.isComposing) return;
    if (event.key === 'Escape') {
      const visible = popup.isConnected;
      close();
      if (!visible) return;
    } else {
      if (!popup.isConnected || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
      if (event.key === 'ArrowDown') highlight((selected + 1) % matches.length);
      else if (event.key === 'ArrowUp') highlight((selected + matches.length - 1) % matches.length);
      else if (event.key === 'Enter' || event.key === 'Tab') insert(matches[selected].login);
      else return;
    }
    event.preventDefault();
    event.stopPropagation();
  }, true);
  popup.addEventListener('mousedown', event => event.preventDefault());
  popup.addEventListener('click', event => insert(matches[event.target.closest('[role="option"]')?.dataset.index]?.login));
}
