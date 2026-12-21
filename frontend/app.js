import { changedWords, diffBlocks, indentationGuides, suggestionDiff } from './diff.js';
import { installRangeDrag, rangeAnchor } from './range-drag.js';
import { horizontalScroll, splitDivider } from './diff-scroll.js';
import { installRustHover } from './rust-hover.js';
import { windowDiff } from './diff-window.js';
import { createDiffSearch, diffLineKey as lineKey } from './diff-search.js';
import { contextGap, contextRows, revealContext } from './diff-context.js';
import { anchorKey, comparisonAnchors, translateAnchor } from './comparison-anchors.js';
import { installMentionSuggestions } from './mentions.js';

const native = globalThis.__TAURI__?.core;
const commentMarkdown = globalThis.markdownit({ html: false, breaks: true }).disable('image');
const invoke = (command, args) => native ? native.invoke(command, args)
  : Promise.reject(new Error('Open the desktop app to access local reviews.'));
const find = id => document.getElementById(id);
const screen = find('screen');
const commentPoints = new WeakMap();
const downloadOptionKeys = ['history', 'context', 'threads', 'mentions', 'rust', 'outline'];
const savedDownloadOptions = (localStorage.getItem('download-options') || '').split(',')
  .filter(key => downloadOptionKeys.includes(key));
const state = {
  view: 'library', library: [], current: null, diffMode: localStorage.getItem('diff-mode') || 'split',
  settings: null, selectedFile: 0, attaching: null, busy: false, refreshing: false, opening: false, loading: false,
  generating: new Set(), summaryErrors: new Map(), banner: null, libraryError: '',
  downloadOptions: new Set(savedDownloadOptions), extraDownloads: new Map(), lastLine: null, rangePick: null, discarding: new Set(), deleting: false,
  collapsedFiles: new Map(), closedDirectories: new Set(), horizontalOffsets: {}, rustStatus: new Map(),
  writeQueue: Promise.resolve(), pendingWrites: new Map(), writeTimer: null, drainingWrites: false, saving: 0, saveErrors: new Map(), revision: 0,
  splitWidth: Number(localStorage.getItem('split-width')) || 50, resumeTimer: null,
  resumeWrite: Promise.resolve(), pendingResume: null, writingResume: false,
  threadRequests: new Map(), threadErrors: new Map(), replyPublishing: new Set(),
  inlineThreads: null,
  contextFiles: new Map(),
  comparison: null, comparisonRequest: null, fullView: null, feedbackTarget: null,
};
const mentionLookups = new WeakMap();
function lookupMentions(workspace, online, retry = false) {
  if (!workspace) return null;
  const previous = mentionLookups.get(workspace);
  if (previous && (previous.online === online || (!online && previous.loaded)) && !(retry && previous.failed)) {
    return previous;
  }
  const lookup = { online, users: previous?.users || [], loaded: false, failed: false };
  lookup.done = invoke('mention_candidates', { id: workspace.id, online }).then(users => {
    lookup.users = users;
    lookup.loaded = true;
  }, error => {
    lookup.failed = true;
    throw error;
  });
  mentionLookups.set(workspace, lookup);
  return lookup;
}

installMentionSuggestions({
  participants: () => {
    const workspace = state.current;
    return [workspace?.snapshot.author, ...(workspace?.threads?.comments || []).map(comment => comment.user?.login)]
      .filter(Boolean).map(login => ({ login }));
  },
  repositoryUsers: () => lookupMentions(state.current, navigator.onLine),
});
const extraLabels = {
  history: 'PR commit history',
  context: 'Full file context',
  threads: 'GitHub review threads',
  mentions: 'GitHub mention suggestions',
  rust: 'Rust hints and dependencies',
  outline: 'AI outline and file teasers',
  checkpoint: 'Since my last review',
};
const extraDescriptions = {
  history: 'Compare any commit range offline.',
  context: 'Expand unchanged lines in the diff offline.',
  threads: 'Read existing comments and draft replies offline.',
  mentions: 'Find people by name or username when typing @ offline.',
  rust: 'Hover over Rust code for types and docs offline.',
  outline: 'Read a PR summary and a short preview of each file offline.',
  checkpoint: 'View changes since your last review offline.',
};

const reviewFiles = workspace => state.comparison?.files ?? workspace?.snapshot.files ?? [];
function comparisonMapping(file) {
  const mappings = state.comparison.mappings;
  if (!mappings.has(file.path)) {
    const full = state.current.snapshot.files.find(item => item.path === file.path);
    mappings.set(file.path, comparisonAnchors(file, state.comparison.end ? null : full));
  }
  return mappings.get(file.path);
}
const diffSearch = createDiffSearch({
  files: () => reviewFiles(state.current),
  reveal: revealDiffMatch,
});

function el(tag, className, value) {
  const item = document.createElement(tag);
  if (className) item.className = className;
  if (value !== undefined) item.textContent = value;
  return item;
}

function button(label, className, action) {
  const item = el('button', className, label);
  item.type = 'button';
  item.addEventListener('click', action);
  return item;
}

function message(error) {
  return typeof error === 'string' ? error : error?.message || 'Something went wrong.';
}

function announce(text) {
  find('announcement').textContent = text;
}

function connection() {
  find('connection').textContent = navigator.onLine ? 'Online' : 'Offline';
  find('connection').classList.toggle('offline', !navigator.onLine);
}

function unfinishedDraft(draft) {
  return draft.edit_body != null || (draft.ready === false && Boolean(draft.body.trim()));
}

function reviewingOwnPull(workspace) {
  const account = state.settings?.github_account;
  return Boolean(account && workspace.snapshot.author?.toLowerCase() === account.toLowerCase());
}

function selectOwnReviewComment() {
  const workspace = state.current;
  if (state.busy || workspace.pending || workspace.review.event === 'COMMENT' || !reviewingOwnPull(workspace)) return;
  workspace.review.event = 'COMMENT';
  find('review-event').value = 'COMMENT';
  queueReview(workspace, workspace.completeSummary);
}

function threadChangesOnly(workspace) {
  return Boolean(workspace.thread_resolutions?.length)
    && !workspace.review.body.trim()
    && !workspace.drafts.some(draft => draft.body.trim() || unfinishedDraft(draft))
    && !(workspace.replies || []).some(reply => reply.body.trim() || reply.marker);
}

function refreshControls() {
  const publish = find('publish');
  if (!publish || !state.current) return;
  const replies = (state.current.replies || []).filter(reply => reply.body.trim() || reply.marker);
  const unfinished = state.current.drafts.some(unfinishedDraft);
  const count = state.current.drafts.filter(draft => draft.ready !== false && draft.body.trim()).length
    + replies.length + (state.current.thread_resolutions?.length || 0);
  const review = state.current.review;
  const selfReview = reviewingOwnPull(state.current);
  const verdict = find('review-event');
  for (const option of verdict.options) option.disabled = selfReview && option.value !== 'COMMENT';
  verdict.title = selfReview ? 'Mäppchen selects Comment for your own PRs.' : '';
  const summary = Boolean(review?.body.trim());
  const resolutionsOnly = threadChangesOnly(state.current);
  const needsSummary = !state.current.pending && !summary && !resolutionsOnly;
  const summaryHint = 'Add a review summary in Draft review.';
  const label = resolutionsOnly ? 'Publish review' : review?.event === 'APPROVE' ? 'Publish approval'
    : review?.event === 'REQUEST_CHANGES' ? 'Publish change request' : 'Publish review';
  const publishLabel = find('publish-label');
  publishLabel.textContent = state.busy ? 'Checking GitHub…'
    : state.current.pending ? 'Check GitHub'
    : `${label}${count ? ` · ${count}` : ''}`;
  publish.disabled = state.busy || state.replyPublishing.size > 0 || (!state.current.pending &&
    (needsSummary || unfinished || state.saveErrors.size > 0));
  publish.title = needsSummary ? summaryHint
    : unfinished ? 'Finish open comments with Comment or Cancel before publishing.' : '';
  const noteStatus = find('review-note-status');
  const noteError = state.saveErrors.get('review');
  noteStatus.textContent = noteError || (needsSummary ? 'A summary is required to publish.'
    : state.current.progress?.done ? 'Review marked done' : 'Autosaves locally');
  noteStatus.classList.toggle('error-text', Boolean(noteError));
  const done = find('review-done');
  if (done) {
    done.checked = state.current.pendingDone ?? Boolean(state.current.progress?.done);
    done.disabled = state.busy || !state.current.progress?.completed_once;
  }
  const save = find('save-status');
  if (save) {
    save.textContent = state.saving ? 'Saving drafts…' : needsSummary ? summaryHint
      : unfinished ? 'Finish open comments to publish'
      : count ? `${count} local draft${count === 1 ? '' : 's'}` : '';
    if (state.saveErrors.size && !state.saving) {
      const retry = button('Retry draft save', 'text-button error-text', () => {
        if (state.saveErrors.has('review')) queueReview(state.current, state.current.completeSummary);
        if (state.saveErrors.has('review-done')) void queueReviewDone(state.current);
        for (const draft of state.current.drafts) {
          if (state.saveErrors.has(draft.id)) void queueDraft(draft);
        }
        for (const reply of state.current.replies || []) {
          if (state.saveErrors.has(`reply:${reply.thread}`)) void queueReply(state.current, reply);
        }
        for (const [thread, resolved] of state.current.resolutionEdits || []) {
          if (state.saveErrors.has(`resolution:${thread}`)) queueThreadResolution(state.current, thread, resolved);
        }
      });
      retry.title = [...state.saveErrors.values()][0];
      save.replaceChildren(retry);
    }
  }
}

async function loadLibrary() {
  try {
    state.library = await invoke('library');
    state.libraryError = '';
  } catch (error) {
    state.libraryError = message(error);
  }
}

async function showLibrary() {
  if (state.busy) return;
  await flushWrites();
  if (state.saveErrors.size) {
    state.banner = { text: 'A draft could not be saved. Retry the save or remove the affected draft before leaving.', tone: 'error' };
    render(true);
    return;
  }
  const revision = ++state.revision;
  await saveReadingPosition();
  diffSearch.reset();
  state.view = 'library';
  state.current = null;
  render();
  await loadLibrary();
  if (revision === state.revision) render();
}

function activate(workspace) {
  diffSearch.reset();
  closeInlineThreads();
  state.revision++;
  state.view = 'review';
  state.current = workspace;
  workspace.review ??= { event: 'COMMENT', body: '' };
  workspace.viewed ??= [];
  state.banner = null;
  state.comparison = state.comparisonRequest = state.fullView = null;
  state.feedbackTarget = null;
  applyResume(workspace);
  state.attaching = null;
  state.lastLine = state.rangePick = null;
  void prepareRustHints(workspace, false);
}

function libraryView() {
  const page = el('div', 'library');
  const hero = el('section', 'hero');
  hero.append(el('div', 'eyebrow', 'REVIEW LIBRARY'), el('h1', '', 'Pull requests'),
    el('p', 'intro', 'Download a GitHub PR to review its changes and draft comments offline.'));
  const form = el('form', 'download-form');
  const label = el('label', 'sr-only', 'GitHub pull request URL');
  label.htmlFor = 'pr-url';
  const input = el('input', 'url-input');
  input.id = 'pr-url';
  input.type = 'url';
  input.required = true;
  input.spellcheck = false;
  input.placeholder = 'https://github.com/owner/repo/pull/123';
  input.value = state.url || '';
  input.disabled = state.loading || state.deleting;
  input.addEventListener('input', () => { state.url = input.value; });
  const submit = el('button', 'primary', state.loading ? 'Downloading…' : 'Download PR');
  submit.type = 'submit';
  submit.disabled = state.loading || state.deleting;
  const fields = el('div', 'download-fields');
  fields.append(label, input, submit);
  const extras = el('details', 'download-options');
  extras.open = state.downloadOptionsOpen || false;
  extras.addEventListener('toggle', () => {
    if (extras.isConnected) state.downloadOptionsOpen = extras.open;
  });
  extras.append(el('summary', '', 'Optional extras'));
  const options = el('div', 'download-checks');
  for (const key of downloadOptionKeys) {
    options.append(extraCheckbox(key, state.downloadOptions, state.loading, () => {
      localStorage.setItem('download-options', [...state.downloadOptions].join(','));
    }));
  }
  extras.append(options);
  form.append(fields, extras);
  form.addEventListener('submit', async event => {
    event.preventDefault();
    const selected = new Set(state.downloadOptions);
    state.loading = true;
    state.libraryError = '';
    render();
    try {
      const workspace = await invoke('download', { url: state.url });
      activate(workspace);
      state.url = '';
      if (selected.size) void downloadExtras(workspace, selected);
    } catch (error) {
      state.libraryError = message(error);
    } finally {
      state.loading = false;
      render();
    }
  });
  hero.append(form);
  if (state.libraryError) {
    const error = el('p', 'notice error-text', state.libraryError);
    addNoticeDismissal(error, 'Dismiss download notice', () => {
      state.libraryError = '';
      render();
      screen.querySelector('.download-form input')?.focus({ preventScroll: true });
    });
    hero.append(error);
  }
  const downloads = el('section', 'downloads');
  downloads.append(el('h2', '', 'Downloaded reviews'));
  if (!state.library.length) {
    const empty = el('div', 'empty');
    empty.append(el('span', 'empty-icon', '↓'), el('p', '', 'No downloaded reviews yet.'));
    downloads.append(empty);
  }
  for (const item of state.library) {
    const entry = el('div', 'library-entry');
    const row = button('', 'library-row', async () => {
      if (state.opening || state.deleting) return;
      state.opening = true;
      try {
        await flushWrites();
        activate(await invoke('workspace', { id: item.id }));
      } catch (error) {
        state.libraryError = message(error);
      } finally {
        state.opening = false;
        render();
      }
    });
    const details = el('span', 'library-detail');
    details.append(el('span', 'library-title', item.title), el('span', 'muted mono', item.label));
    const cache = libraryCacheIcons(item);
    row.setAttribute('aria-describedby', `cache-details-${item.id}`);
    const status = item.review_status || (item.resumable ? 'in_progress' : 'not_started');
    const [label, symbol] = { not_started: ['Start review', '→'], in_progress: ['Continue review', '↪'],
      done: ['Review done', '✓'] }[status];
    const action = el('span', `library-review-status ${status}`);
    const glyph = el('span', 'library-review-glyph', symbol);
    glyph.setAttribute('aria-hidden', 'true');
    action.append(glyph, el('span', '', label));
    row.append(cache, details, action);
    row.disabled = state.deleting;
    const remove = button('', 'quiet library-delete', () => deleteDownload(item));
    const trash = el('span', 'trash-icon');
    trash.setAttribute('aria-hidden', 'true');
    remove.append(trash);
    remove.setAttribute('aria-label', `Delete download for ${item.label}`);
    remove.title = 'Delete download';
    remove.disabled = state.deleting || state.opening || state.loading;
    entry.append(row, remove);
    downloads.append(entry);
  }
  page.append(hero, downloads);
  return page;
}

function libraryCacheIcons(item) {
  const icons = el('span', 'library-cache');
  const offline = el('span', `download-icon${item.incomplete_diff ? ' partial' : ' cached'}`, item.incomplete_diff ? '↓' : '✓');
  offline.setAttribute('aria-hidden', 'true');
  icons.append(offline);
  const ai = el('span', `library-ai${item.summary_cached ? '' : ' unavailable'}`, '✦');
  ai.setAttribute('aria-hidden', 'true');
  icons.append(ai);
  const tooltip = el('span', 'cache-tooltip');
  tooltip.id = `cache-details-${item.id}`;
  tooltip.setAttribute('role', 'tooltip');
  tooltip.append(el('strong', '', item.incomplete_diff ? 'Available offline · partial diff' : 'Available offline'),
    el('span', '', item.summary_cached ? 'AI outline cached' : 'AI outline not cached'),
    el('span', '', item.threads_cached ? 'Review threads cached' : 'Current review threads not cached'));
  if (item.rust && state.settings?.macos) {
    tooltip.append(el('span', '', {
      dependencies: 'Rust dependencies cached',
      source: 'Rust source cached',
      missing: 'Rust source not cached',
    }[item.rust]));
  }
  icons.append(tooltip);
  return icons;
}

async function deleteDownload(item) {
  if (state.deleting || state.opening || state.loading) return;
  const confirmed = await confirmAction(
    `Delete ${item.label}?`,
    'Delete all downloaded revisions, unpublished drafts, Git history, and cached Rust source for this PR. Published reviews stay on GitHub.',
    'Delete download',
  );
  if (!confirmed) return;
  state.deleting = true;
  state.libraryError = '';
  render();
  try {
    await invoke('delete_download', { id: item.id });
    state.rustStatus.clear();
    state.summaryErrors.clear();
    state.threadErrors.clear();
    state.extraDownloads.delete(item.id);
    state.library = state.library.filter(entry => entry.id !== item.id);
    announce('Downloaded review deleted.');
    await loadLibrary();
  } catch (error) {
    state.libraryError = message(error);
  } finally {
    state.deleting = false;
    render();
  }
}

async function generate(id) {
  if (state.generating.has(id)) return;
  state.generating.add(id);
  state.summaryErrors.delete(id);
  try {
    const result = await invoke('summarize', { id });
    if (state.current?.id === id) state.current.snapshot = result.snapshot;
    announce('Outline and file teasers are ready offline.');
  } catch (error) {
    state.summaryErrors.set(id, message(error));
    try {
      const partial = await invoke('workspace', { id });
      if (state.current?.id === id) state.current.snapshot = partial.snapshot;
    } catch {
      // Keep the loaded snapshot if local storage could not be read.
    }
  } finally {
    state.generating.delete(id);
    if (state.view === 'review' && state.current.id === id) render(true, { tree: true });
    else if (state.view === 'library' && !state.opening && !state.loading) await refreshLibraryStatus();
  }
}

function requestSummary() {
  if (!state.settings?.openai) {
    void showSettings();
    return;
  }
  void generate(state.current.id);
  render(true);
}

function pullUrl(workspace = state.current) {
  const { owner, repo, number } = workspace.snapshot.pull;
  return `https://github.com/${owner}/${repo}/pull/${number}`;
}

async function openUrl(url, command = 'open_github') {
  try {
    await invoke(command, { url });
  } catch (error) {
    announce(message(error));
    state.banner = { text: message(error), tone: 'error' };
    render(true);
  }
}

function reviewHeader(workspace, descriptionOpen = false) {
  const { snapshot, id } = workspace;
  const header = el('section', 'review-header');
  const heading = el('div', 'review-heading');
  const meta = el('div', 'meta');
  const ready = snapshot.outline.length && snapshot.files.every(file => file.teaser !== null);
  const status = state.extraDownloads.get(id)?.pending ? 'Preparing extras…' : ready ? 'Ready offline' : state.generating.has(id) ? 'Generating AI outline…' : 'Diff saved offline';
  const pr = snapshot.pull;
  const github = button(`${pr.owner}/${pr.repo} #${pr.number} ↗`, 'text-button mono', () => openUrl(pullUrl(workspace)));
  const offline = button(status, `status-pill offline-status${ready ? ' ready' : ''}`, showOfflineReadiness);
  offline.setAttribute('aria-label', 'Offline readiness');
  offline.title = 'Offline readiness';
  meta.append(github, offline);
  const totals = reviewFiles(workspace).reduce(([added, removed], file) => [added + file.additions, removed + file.deletions], [0, 0]);
  const changes = el('span', 'change-total');
  changes.append(el('span', '', `${totals[0] + totals[1]} changed lines`),
    el('span', 'insertions mono', `+${totals[0]}`), el('span', 'deletions mono', `−${totals[1]}`));
  meta.append(changes);
  const refresh = button(state.refreshing ? 'Refreshing…' : 'Refresh PR', 'small-button', refreshReview);
  refresh.disabled = state.busy || workspace.pending;
  meta.append(refresh, button('Review threads', 'small-button', showReviewThreads));
  if (workspace.pending && noticeDismissed(workspace, 'pending')) {
    meta.append(button('Submission options', 'small-button', () => restoreNotice(workspace, 'pending')));
  }
  if (noticeDismissed(workspace, 'older') && earlierDrafts(workspace).length) {
    meta.append(button('Show earlier drafts', 'small-button', () => restoreNotice(workspace, 'older')));
  }
  const doneLabel = el('label', 'check-label review-done-label');
  const done = el('input');
  done.type = 'checkbox';
  done.id = 'review-done';
  done.checked = workspace.pendingDone ?? Boolean(workspace.progress?.done);
  done.disabled = state.busy || !workspace.progress?.completed_once;
  done.addEventListener('change', () => {
    workspace.pendingDone = done.checked;
    queueReviewDone(workspace);
    void flushWrites();
  });
  doneLabel.append(done, document.createTextNode('Review done'));
  meta.append(doneLabel);
  const missing = reviewFiles(workspace).filter(file => !file.hunks.length && (file.additions || file.deletions)).length;
  if (missing) {
    const coverage = el('span', 'caution-pill', `${missing} without text diff`);
    coverage.title = 'GitHub omitted these patches or returned incomplete text.';
    meta.append(coverage);
  }
  const title = el('div', 'review-title-row');
  title.append(el('h1', '', snapshot.title));
  if (snapshot.description?.trim()) {
    const description = button('Description', 'description-toggle', () => {
      const panel = find('pr-description');
      panel.hidden = !panel.hidden;
      description.setAttribute('aria-expanded', String(!panel.hidden));
      updateDescription(panel, snapshot.description);
    });
    description.id = 'pr-description-toggle';
    description.setAttribute('aria-label', 'PR description');
    description.setAttribute('aria-controls', 'pr-description');
    description.setAttribute('aria-expanded', String(descriptionOpen));
    const chevron = el('span', 'chevron');
    chevron.setAttribute('aria-hidden', 'true');
    description.append(chevron);
    title.append(description);
  }
  heading.append(meta, title);
  const actions = el('div', 'review-actions');
  const publish = button('', 'primary', () => publishReview());
  publish.id = 'publish';
  const publishLabel = el('span');
  publishLabel.id = 'publish-label';
  publish.append(publishLabel);
  const saved = el('span', 'muted small');
  saved.id = 'save-status';
  const buttons = el('div', 'review-buttons');
  const options = button('Draft review', 'small-button', showReviewDraft);
  options.disabled = state.busy || workspace.pending;
  buttons.append(options, publish);
  actions.append(buttons, saved);
  header.append(heading, actions);
  return header;
}

function noticeDismissed(workspace, kind) {
  return workspace.dismissed_notices?.includes(kind) ?? false;
}

function saveNoticeDismissal(workspace, kind, dismissed, onSaved) {
  const event = kind === 'receipt' ? workspace.review_url : kind === 'pending' ? workspace.pending_notice : '';
  const key = `notice:${workspace.id}:${kind}`;
  queueWrite(key, 'set_review_notice_dismissed', { id: workspace.id, kind, event, dismissed }, () => {
    const notices = new Set(workspace.dismissed_notices);
    if (dismissed) notices.add(kind);
    else notices.delete(kind);
    workspace.dismissed_notices = [...notices];
    if (state.current === workspace) onSaved();
  }, error => {
    if (!error) return;
    state.saveErrors.delete(key);
    if (state.current === workspace) {
      state.banner = { text: `Could not save the notice preference. ${error}`, tone: 'error' };
      render(true);
    }
  });
  void flushWrites();
}

function restoreNotice(workspace, kind) {
  saveNoticeDismissal(workspace, kind, false, () => {
    render(true);
    find(`dismiss-notice-${kind}`)?.focus({ preventScroll: true });
  });
}

function addNoticeDismissal(notice, label, dismiss, kind) {
  const close = button('×', 'notice-dismiss', dismiss);
  close.setAttribute('aria-label', label);
  close.title = label;
  if (kind) close.id = `dismiss-notice-${kind}`;
  notice.classList.add('dismissible-notice');
  notice.append(close);
}

function earlierDrafts(workspace) {
  return workspace.drafts.filter(draft => draft.snapshot !== workspace.id && draft.body.trim());
}

function reviewBanner(workspace) {
  const wrapped = el('div', 'banners');
  if (state.comparison) {
    const short = sha => sha.slice(0, 7);
    const { base, end } = state.comparison;
    const hint = end ? 'Open the file in Full PR to comment.' : 'Comment on lines that match Full PR. Mark files Viewed in Full PR.';
    const note = el('p', 'comparison-note', `Comparing ${short(base)} → ${short(end || workspace.snapshot.head)}. ${hint}`);
    const previous = earlierDrafts(workspace)[0];
    if (previous) note.append(button('Place earlier drafts', 'text-button', () => focusEarlierDraft(previous)));
    wrapped.append(note);
  }
  const redraw = () => {
    render(true);
    (screen.querySelector('.banners .notice-dismiss')
      || screen.querySelector('.review-heading .meta button'))?.focus({ preventScroll: true });
  };
  const dismiss = kind => saveNoticeDismissal(workspace, kind, true, redraw);
  if (state.banner) {
    const currentBanner = state.banner;
    const { text, tone, url, remainingReplies } = currentBanner;
    const banner = el('div', `notice ${tone || ''}`, text);
    banner.setAttribute('role', 'status');
    if (url) banner.append(button('Open review ↗', 'text-button', () => openUrl(url)));
    if (remainingReplies) banner.append(button('Review remaining replies', 'text-button', showReviewThreads));
    addNoticeDismissal(banner, 'Dismiss review notice', () => {
      const clear = () => {
        if (state.banner === currentBanner) state.banner = null;
        redraw();
      };
      if (url && url === workspace.review_url) saveNoticeDismissal(workspace, 'receipt', true, clear);
      else clear();
    }, 'message');
    wrapped.append(banner);
  } else if (workspace.review_url && !noticeDismissed(workspace, 'receipt')) {
    const receipt = el('div', 'notice success', 'Review published.');
    receipt.append(button('Open review ↗', 'text-button', () => openUrl(workspace.review_url)));
    addNoticeDismissal(receipt, 'Dismiss published review notice', () => dismiss('receipt'), 'receipt');
    wrapped.append(receipt);
  }
  if (workspace.pending && !noticeDismissed(workspace, 'pending')) {
    const pending = el('div', 'notice warning', 'A previous submission needs confirmation.');
    pending.append(button('Open PR ↗', 'text-button', () => openUrl(pullUrl(workspace))),
      button('Unlock drafts…', 'text-button', () => publishReview(true)));
    addNoticeDismissal(pending, 'Dismiss submission notice', () => dismiss('pending'), 'pending');
    wrapped.append(pending);
  }
  const report = workspace.refresh;
  if (report && (report.changed.length || report.removed.length) && !noticeDismissed(workspace, 'refresh')) {
    const notice = el('div', 'notice');
    const changes = el('details', 'refresh-report');
    const total = report.changed.length + report.removed.length;
    const carried = report.carried_drafts ? ` · ${report.carried_drafts} draft${report.carried_drafts === 1 ? '' : 's'} reattached` : '';
    changes.append(el('summary', '', `${total} file${total === 1 ? '' : 's'} updated since the previous download${carried}`));
    const files = el('ul');
    for (const path of report.changed) {
      const item = el('li');
      const index = workspace.snapshot.files.findIndex(file => file.path === path);
      item.append(button(path, 'text-button mono', () => jumpToFullFile(index)));
      files.append(item);
    }
    for (const path of report.removed) files.append(el('li', 'mono muted', `${path} · removed from diff`));
    changes.append(files);
    notice.append(changes);
    addNoticeDismissal(notice, 'Dismiss refresh report', () => dismiss('refresh'), 'refresh');
    wrapped.append(notice);
  }
  if (state.rangePick) {
    const information = el('div', 'notice', `Line ${state.rangePick.point.line} selected. Choose the other line on the same side in this hunk.`);
    information.append(button('Cancel range', 'text-button', () => {
      state.rangePick = null;
      render(true);
    }));
    wrapped.append(information);
  }
  const older = earlierDrafts(workspace);
  if (older.length && !noticeDismissed(workspace, 'older')) {
    const block = el('div', 'notice warning stale');
    const attaching = older.find(item => item.id === state.attaching);
    const instruction = attaching?.anchor.line === 0 ? 'Choose Comment on file in the refreshed diff to place this draft.'
      : 'Click a line number in the refreshed diff to place this draft.';
    block.append(el('strong', '', attaching ? instruction : 'These drafts are attached to an older revision.'));
    for (const draft of older) {
      const row = el('div', 'old-draft');
      row.dataset.earlierDraft = draft.id;
      const label = el('div', 'old-draft-label');
      label.append(el('span', 'mono', `${draft.anchor.path}:${anchorLabel(draft.anchor)} · ${draft.anchor.line === 0 ? 'file comment' : draft.anchor.side.toLowerCase()}`),
        el('span', '', draft.body.trim() || 'Empty draft'));
      const picking = state.attaching === draft.id;
      const place = button(picking ? 'Cancel' : 'Place draft', 'small-button', () => {
        if (state.comparison) showComparison(null);
        state.attaching = picking ? null : draft.id;
        state.rangePick = null;
        render(true);
      });
      const discard = button('Delete', 'text-button', () => discardDraft(draft, true));
      place.disabled = discard.disabled = workspace.pending || state.busy;
      row.append(label, place, discard);
      block.append(row);
    }
    addNoticeDismissal(block, 'Dismiss earlier drafts notice', () => {
      if (state.attaching) state.attaching = state.rangePick = null;
      dismiss('older');
    }, 'older');
    wrapped.append(block);
  }
  return wrapped;
}

function outlineView(workspace) {
  const outline = el('section', 'outline');
  const title = el('div', 'outline-title');
  title.append(el('span', 'spark', '✦'), el('h2', '', 'AI outline'));
  outline.append(title);
  if (workspace.snapshot.outline.length) {
    const list = el('ul');
    for (const point of workspace.snapshot.outline) list.append(el('li', '', point));
    outline.append(list);
  } else {
    const running = state.generating.has(workspace.id);
    const error = state.summaryErrors.get(workspace.id);
    const action = state.settings?.openai ? 'Generate AI outline' : 'Choose summary provider';
    outline.append(el('p', error ? 'error-text' : 'muted',
      running ? 'Writing an outline and a teaser for each changed file…'
        : error || 'Generate an outline and per-file teasers while connected.'));
    if (!running) outline.append(button(error && state.settings?.openai ? 'Retry summary' : action, 'small-button', requestSummary));
  }
  return outline;
}

function commentIcon(count, threads = false) {
  const icon = threads ? el('span', 'comment-symbol file-thread-symbol') : el('span', 'file-draft-symbol', '✎');
  icon.setAttribute('role', 'img');
  setCommentIcon(icon, count, threads);
  return icon;
}

function setCommentIcon(icon, count, threads = false) {
  icon.hidden = count === 0;
  icon.title = threads ? `${count} existing review thread${count === 1 ? '' : 's'}`
    : `${count} draft comment${count === 1 ? '' : 's'}`;
  icon.setAttribute('aria-label', icon.title);
}

function refreshFileCommentMark(path) {
  const index = reviewFiles(state.current).findIndex(file => file.path === path);
  const icon = find(`file-comments-${index}`);
  if (!icon) return;
  const workspace = state.current;
  const drafts = workspace.drafts.filter(draft => draft.anchor.path === path && draft.body.trim()).length;
  const { paths } = indexThreads(workspace.threads);
  const replies = (workspace.replies || []).filter(reply => paths.get(reply.thread) === path && reply.body.trim()).length;
  setCommentIcon(icon, drafts + replies);
}

function refreshFileThreadMarks(workspace) {
  if (state.comparison) return;
  const { byFile } = indexThreads(workspace.threads);
  const drafts = fileDraftCounts(workspace);
  workspace.snapshot.files.forEach((file, index) => {
    const icon = find(`file-threads-${index}`);
    if (icon) setCommentIcon(icon, byFile.get(file.path) || 0, true);
    const pencil = find(`file-comments-${index}`);
    if (pencil) setCommentIcon(pencil, drafts.get(file.path) || 0);
  });
}

function fileDraftCounts(workspace) {
  const counts = new Map();
  const { paths } = indexThreads(workspace.threads);
  const count = (path, body) => {
    if (path && body.trim()) counts.set(path, (counts.get(path) || 0) + 1);
  };
  for (const draft of workspace.drafts) count(draft.anchor.path, draft.body);
  for (const reply of workspace.replies || []) count(paths.get(reply.thread), reply.body);
  return counts;
}

function fileTree(files) {
  const root = { children: [] };
  const folders = new Map();
  files.forEach((file, index) => {
    const parts = file.path.split('/');
    const name = parts.pop();
    let directory = root;
    let path = '';
    for (const part of parts) {
      path = path ? `${path}/${part}` : part;
      if (!folders.has(path)) {
        const folder = { name: part, path, children: [] };
        folders.set(path, folder);
        directory.children.push(folder);
      }
      directory = folders.get(path);
    }
    directory.children.push({ name, file, index });
  });
  return root.children;
}

function fileNav(workspace) {
  const nav = el('aside', 'file-nav');
  nav.id = 'file-nav';
  nav.setAttribute('aria-label', 'Changed files');
  const title = el('div', 'pane-label');
  title.append(el('h2', '', 'Changed files'));
  nav.append(title);
  const viewed = new Set(workspace.viewed);
  const comments = fileDraftCounts(workspace);
  const { byFile } = indexThreads(workspace.threads);

  function branch(entries) {
    const list = el('ul', 'file-tree');
    for (const entry of entries) {
      const li = el('li');
      if (entry.children) {
        const folder = el('details', 'tree-directory');
        folder.dataset.path = entry.path;
        folder.open = !state.closedDirectories.has(entry.path);
        const label = el('summary', 'directory-name');
        label.append(el('span', 'chevron'), el('span', 'folder-symbol'), el('span', '', entry.name));
        folder.append(label, branch(entry.children));
        folder.addEventListener('toggle', () => {
          if (!folder.isConnected) return;
          if (folder.open) state.closedDirectories.delete(entry.path);
          else state.closedDirectories.add(entry.path);
          scheduleReadingPosition();
        });
        li.append(folder);
      } else {
        const { file, index, name } = entry;
        const item = button('', 'file-link', () => jumpToFile(index));
        item.dataset.index = index;
        item.title = file.path;
        if (index === state.selectedFile) item.setAttribute('aria-current', 'true');
        const top = el('span', 'file-top');
        const badge = el('span', `file-status ${file.status}`, file.status[0]?.toUpperCase() || '·');
        badge.title = file.status;
        const icon = commentIcon(comments.get(file.path) || 0);
        icon.id = `file-comments-${index}`;
        const threads = commentIcon(byFile.get(file.path) || 0, true);
        threads.id = `file-threads-${index}`;
        const check = el('span', 'viewed-indicator', '✓');
        check.setAttribute('aria-label', 'Viewed');
        check.hidden = Boolean(state.comparison) || !viewed.has(file.path);
        item.classList.toggle('viewed', !check.hidden);
        top.append(badge, el('span', 'file-name', name), threads, icon, check);
        item.append(top);
        if (file.teaser) item.append(el('span', 'teaser', file.teaser));
        li.append(item);
      }
      list.append(li);
    }
    return list;
  }
  nav.append(branch(fileTree(reviewFiles(workspace))));
  return nav;
}

function selectFile(index) {
  state.selectedFile = index;
  const nav = find('file-nav');
  const item = nav?.querySelector(`[data-index="${index}"]`);
  const selected = nav?.querySelector('[aria-current]');
  if (selected !== item) {
    selected?.removeAttribute('aria-current');
    item?.setAttribute('aria-current', 'true');
  }
  const previous = find('previous-file');
  const next = find('next-file');
  if (previous) previous.disabled = index === 0;
  if (next) next.disabled = index >= reviewFiles(state.current).length - 1;
}

function scrollToDiffElement(element, smooth = true) {
  const scroll = find('diff-scroll');
  if (!element || !scroll) return;
  const offset = element.classList.contains('diff-file') ? 0 : 48;
  const top = offsetInScroll(element, scroll) - offset;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const nearby = !scroll.diffWindow || Math.abs(top - scroll.scrollTop) < scroll.clientHeight * 3;
  scroll.scrollTo({ top, behavior: smooth && nearby && !reduced ? 'smooth' : 'auto' });
}

function openDiffFile(index) {
  const file = reviewFiles(state.current)[index];
  if (!file) return;
  const nav = find('file-nav');
  let parent = nav?.querySelector(`[data-index="${index}"]`)?.parentElement;
  while (parent && parent !== nav) {
    if (parent.matches('details')) {
      state.closedDirectories.delete(parent.dataset.path);
      parent.open = true;
    }
    parent = parent.parentElement;
  }
  selectFile(index);
  setFileCollapsed(index, false);
  return find(`file-${index}`);
}

function jumpToFile(index, draft, display = draft?.anchor) {
  const section = openDiffFile(index);
  if (!section) return;
  const window = find('diff-scroll')?.diffWindow;
  let card;
  if (draft && state.current.id === draft.snapshot) {
    if (display.line) window?.mountLine(section, display.side, display.line);
    card = draftCard(draft.id);
    (draftInput(draft.id) || card)?.focus({ preventScroll: true });
  } else {
    window?.mountFirst(section);
  }
  scrollToDiffElement(card || section);
}

function jumpToFullFile(index, draft) {
  if (state.comparison) showComparison(null);
  jumpToFile(index, draft);
}

function jumpToDraft(index, draft) {
  if (state.comparison && draft.snapshot === state.current.id) {
    const files = reviewFiles(state.current);
    const visible = files.findIndex(file => file.path === draft.anchor.path);
    const mapped = visible >= 0 && translateAnchor(comparisonMapping(files[visible]).toComparison, draft.anchor);
    if (mapped) {
      jumpToFile(visible, draft, mapped.anchor);
      return;
    }
  }
  jumpToFullFile(index, draft);
}

function focusEarlierDraft(draft) {
  const workspace = state.current;
  if (state.comparison) showComparison(null);
  const focus = () => screen.querySelector(`[data-earlier-draft="${CSS.escape(draft.id)}"] .small-button`)
    ?.focus();
  if (noticeDismissed(workspace, 'older')) {
    saveNoticeDismissal(workspace, 'older', false, () => { render(true); focus(); });
  } else focus();
}

function revealDiffMatch(match) {
  const section = openDiffFile(match.index);
  const scroll = find('diff-scroll');
  if (!section || !scroll) return null;
  scroll.diffWindow?.mountLine(section, match.side, match.number);
  const cell = section.querySelector(`[data-diff-line="${CSS.escape(match.key)}"]`);
  if (!cell) return null;
  const top = offsetInScroll(cell, scroll) - scroll.scrollTop;
  const header = section.querySelector('.diff-file-head').offsetHeight + 8;
  if (top < header || top + cell.offsetHeight > scroll.clientHeight) {
    scroll.scrollTop += top - header;
  }
  return cell.querySelector('code');
}

function anchorsMatch(left, right) {
  return left.path === right.path && left.side === right.side && left.line === right.line
    && (left.start_line ?? null) === (right.start_line ?? null);
}

function syntaxTokens(path, text) {
  if (path.endsWith('.md')) {
    return [...text.matchAll(/`[^`]+`/g)].map(match => ({ start: match.index, end: match.index + match[0].length, kind: 'syntax-code' }));
  }
  if (path.endsWith('.toml')) {
    return [...text.matchAll(/^\s*\[\[?([^\]]+)\]\]?/g)].map(match => {
      const start = match.index + match[0].indexOf(match[1]);
      return { start, end: start + match[1].length, kind: 'syntax-section' };
    });
  }
  if (!path.endsWith('.rs')) return [];
  const tokens = /(?<comment>\/\/.*)|(?<string>"(?:[^"\\]|\\.)*")|(?<keyword>\b(?:as|async|await|break|const|continue|crate|dyn|else|enum|fn|for|if|impl|in|let|loop|match|mod|move|mut|pub|ref|return|self|static|struct|super|trait|type|unsafe|use|where|while)\b)|(?<literal>\b(?:[0-9][a-zA-Z0-9_.]*|true|false)\b)|(?<type>\b[A-Z]\w*\b)|(?<call>\b[a-z_]\w*!?(?=\s*\())/g;
  return [...text.matchAll(tokens)].map(match => ({
    start: match.index, end: match.index + match[0].length,
    kind: `syntax-${Object.keys(match.groups).find(key => match.groups[key] !== undefined)}`,
  }));
}

function renderCode(file, text, fragments, side, indentation) {
  const code = el('code');
  code.dataset.side = side;
  const content = el('span', 'code-text');
  if (indentation) content.style.setProperty('--indent-width', `${indentation}ch`);
  code.append(content);
  const path = file.path.toLowerCase();
  const syntax = syntaxTokens(path, text);
  if (/^\s*#{1,6}\s/.test(text) && path.endsWith('.md')) code.classList.add('syntax-heading');
  let offset = 0;
  for (const fragment of fragments || [{ text, changed: false }]) {
    const end = offset + fragment.text.length;
    const target = fragment.changed ? el('mark') : content;
    let cursor = offset;
    for (const token of syntax) {
      const start = Math.max(cursor, token.start);
      const stop = Math.min(end, token.end);
      if (start >= stop) continue;
      if (cursor < start) target.append(document.createTextNode(text.slice(cursor, start)));
      target.append(el('span', token.kind, text.slice(start, stop)));
      cursor = stop;
    }
    if (cursor < end) target.append(document.createTextNode(text.slice(cursor, end)));
    if (fragment.changed) content.append(target);
    offset = end;
  }
  return code;
}

function commentCell(file, block, side, hunkIndex, fragments, selection, existing, indentation) {
  const { line, kind, first, last } = block;
  const cell = el('div', `diff-cell ${kind} ${side.toLowerCase()}-side`);
  if (!line) {
    const gap = el('span', 'spacer-fill');
    gap.setAttribute('aria-hidden', 'true');
    if (indentation) gap.style.setProperty('--indent-width', `${indentation}ch`);
    cell.append(gap);
    return cell;
  }
  if (kind !== 'context') {
    if (first) cell.classList.add('block-start');
    if (last) cell.classList.add('block-end');
  }
  const number = side === 'LEFT' ? line.old : line.new;
  cell.dataset.diffLine = lineKey(file.path, side, number);
  const point = { path: file.path, side, line: number, hunk: hunkIndex };
  if (selection) {
    cell.classList.add('comment-range');
    if (selection.first) cell.classList.add('comment-range-start');
    if (selection.last) cell.classList.add('comment-range-end');
  }
  // GitHub anchors context comments to the right side of the patch.
  const canAnchor = hunkIndex >= 0 && number != null && (side === 'RIGHT' || kind === 'removed');
  const mapped = state.comparison && canAnchor ? comparisonMapping(file).toFull.get(anchorKey(side, number)) : null;
  const commentable = canAnchor && (!state.comparison || mapped);
  const gutter = commentable
    ? button(number, 'gutter commentable', event => {
      if (event.detail === 0) clickLine(point, event.shiftKey);
    })
    : el('span', 'gutter', number);
  if (canAnchor) commentPoints.set(gutter, point);
  if (commentable) {
    const label = `Draft comment on ${side === 'LEFT' ? 'old' : 'new'} line ${number}`;
    gutter.title = `${label} · Drag to select a range`;
    gutter.setAttribute('aria-label', label);
    gutter.disabled = state.current.pending || state.busy;
    if (state.rangePick && samePoint(state.rangePick.point, point)) gutter.classList.add('range-start');
    if (existing) gutter.classList.add('has-draft');
  }
  if (canAnchor && !commentable) gutter.title = 'This line has no matching anchor in the Full PR diff.';
  if (side === 'RIGHT' && line.old != null && line.new != null) {
    cell.dataset.beforeContext = lineKey(file.path, 'LEFT', line.old);
  }
  const sign = el('span', 'sign');
  sign.dataset.symbol = kind === 'added' ? '+' : kind === 'removed' ? '−' : '';
  cell.append(gutter, sign, renderCode(file, line.text, fragments, side, indentation));
  if (!state.comparison) updateThreadMarker(cell, state.current, state.diffMode === 'split');
  return cell;
}

function anchorLabel(anchor) {
  return anchor.line === 0 ? 'Entire file' : anchor.start_line ? `${anchor.start_line}–${anchor.line}` : String(anchor.line);
}

function suggestionText(draft) {
  if (!draft.anchor.line || draft.anchor.side !== 'RIGHT') return null;
  const file = state.current.snapshot.files.find(file => file.path === draft.anchor.path);
  const start = draft.anchor.start_line ?? draft.anchor.line;
  const hunk = file?.hunks.find(hunk => hunk.lines.some(line => line.new === start)
    && hunk.lines.some(line => line.new === draft.anchor.line));
  if (!hunk) return null;
  return hunk.lines.filter(line => line.new != null && start <= line.new && line.new <= draft.anchor.line)
    .map(line => line.text).join('\n');
}

function draftEditor(draft, displayAnchor = draft.anchor) {
  const card = el('div', `draft-card ${draft.anchor.side.toLowerCase()}`);
  card.dataset.draftCard = draft.id;
  card.tabIndex = -1;
  const header = el('div', 'draft-header');
  const ready = draft.ready !== false;
  const editing = draft.edit_body != null;
  const locked = state.current.pending || state.busy || state.discarding.has(draft.id);
  const location = el('span', 'muted mono', displayAnchor.line === 0 ? 'Entire file'
    : `${displayAnchor.start_line ? 'Lines' : 'Line'} ${anchorLabel(displayAnchor)}`);
  if (anchorLabel(displayAnchor) !== anchorLabel(draft.anchor)) location.title = `Full PR: ${anchorLabel(draft.anchor)}`;
  header.append(el('strong', '', ready && !editing ? 'Pending comment' : 'Draft comment'), location);
  card.append(header);
  if (ready && !editing) {
    const actions = el('div', 'draft-actions');
    const edit = button('Edit', 'text-button', () => {
      draft.edit_body = draft.body;
      updateDraft(draft, true);
      draftInput(draft.id)?.focus({ preventScroll: true });
    });
    const remove = button('Delete', 'text-button', () => discardDraft(draft, true));
    edit.disabled = remove.disabled = locked;
    actions.append(edit, remove);
    header.append(actions);
    card.append(renderMarkdown(draft.body, suggestionText(draft)));
    return card;
  }

  const input = el('textarea', 'comment-input');
  input.dataset.draft = draft.id;
  input.setAttribute('aria-label', displayAnchor.line === 0 ? `Draft file comment for ${draft.anchor.path}`
    : `Draft comment for ${draft.anchor.path}, ${displayAnchor.start_line ? 'lines' : 'line'} ${anchorLabel(displayAnchor)}`);
  input.placeholder = 'Write a review comment…';
  input.rows = 2;
  input.maxLength = 65536;
  input.value = editing ? draft.edit_body : draft.body;
  input.readOnly = locked;
  const submit = button(editing ? 'Save comment' : 'Comment', 'primary small-button', () => {
    if (!input.value.trim() || locked) return;
    draft.body = input.value;
    draft.ready = true;
    delete draft.edit_body;
    updateDraft(draft, true);
    draftCard(draft.id)?.focus({ preventScroll: true });
    announce('Comment saved to the review draft.');
  });
  const cancel = button('Cancel', 'text-button draft-cancel', () => {
    if (editing) {
      delete draft.edit_body;
      updateDraft(draft, true);
      draftCard(draft.id)?.focus({ preventScroll: true });
    } else {
      void discardDraft(draft, false);
    }
  });
  cancel.disabled = locked;
  const replacement = suggestionText(draft);
  const suggest = replacement === null ? null : button('Add suggestion', 'text-button', () => {
    let fenceLength = 3;
    for (const match of replacement.matchAll(/`+/g)) fenceLength = Math.max(fenceLength, match[0].length + 1);
    const fence = '`'.repeat(fenceLength);
    const prefix = input.value.trim() ? input.value.trimEnd() + '\n\n' : '';
    const start = prefix.length + fence.length + 'suggestion\n'.length;
    const body = `${prefix}${fence}suggestion\n${replacement}\n${fence}\n`;
    if (body.length > input.maxLength) {
      announce('This suggestion exceeds the comment limit.');
      return;
    }
    input.value = body;
    input.dispatchEvent(new Event('input'));
    input.focus({ preventScroll: true });
    input.setSelectionRange(start, start + replacement.length);
  });
  if (suggest) {
    suggest.disabled = locked;
    const tools = el('div', 'draft-actions');
    tools.append(suggest);
    header.append(tools);
  }
  submit.disabled = locked || !input.value.trim();
  input.addEventListener('input', () => {
    if (editing) draft.edit_body = input.value;
    else draft.body = input.value;
    submit.disabled = locked || !input.value.trim();
    updateDraft(draft);
  });
  const actions = el('div', 'draft-actions draft-footer');
  actions.append(cancel, submit);
  if (!editing) {
    const workspace = state.current;
    card.addEventListener('focusout', () => scheduleEmptyDiscard(workspace, draft));
  }
  card.append(input, actions);
  return card;
}

function updateDraft(draft, renderCard = false) {
  void queueDraft(draft);
  if (renderCard) {
    void flushWrites();
    render(true, { paths: [draft.anchor.path] });
  } else {
    refreshFileCommentMark(draft.anchor.path);
    refreshControls();
  }
}

function renderMarkdown(body, original = null) {
  const preview = el('div', 'comment-markdown');
  preview.innerHTML = commentMarkdown.render(body);
  if (original !== null) {
    for (const code of preview.querySelectorAll('pre > .language-suggestion')) {
      const figure = el('figure', 'suggestion-diff');
      const lines = el('div', 'suggestion-lines');
      for (const { kind, text } of suggestionDiff(original, code.textContent)) {
        const row = el('div', `suggestion-line ${kind}`);
        const sign = el('span', '', { added: '+', removed: '−', context: ' ' }[kind]);
        row.append(sign, el('code', '', text));
        lines.append(row);
      }
      figure.append(el('figcaption', '', 'Suggested change'), lines);
      code.parentElement.replaceWith(figure);
    }
  }
  for (const link of preview.querySelectorAll('a[href]')) {
    const href = link.getAttribute('href');
    link.removeAttribute('href');
    let url;
    try {
      url = new URL(href, pullUrl() + '/');
    } catch {
      continue;
    }
    if (!['https:', 'http:'].includes(url.protocol) || url.username || url.password) continue;
    link.href = url.href;
    const open = event => {
      event.preventDefault();
      if (event.type === 'auxclick' && event.button !== 1) return;
      void openUrl(url.href, 'open_markdown_link');
    };
    link.addEventListener('click', open);
    link.addEventListener('auxclick', open);
  }
  return preview;
}

function createHunk(file, hunk, hunkIndex, drafts, split, window) {
  const section = el('div', 'hunk');
  const byLine = new Map();
  const ranges = [];
  const mapping = state.comparison && hunkIndex >= 0 ? comparisonMapping(file) : null;
  for (const draft of drafts) {
    if (!draft.anchor.line) continue;
    const mapped = mapping && translateAnchor(mapping.toComparison, draft.anchor);
    if (mapping && (!mapped || mapped.hunk !== hunkIndex)) continue;
    const anchor = mapped?.anchor ?? draft.anchor;
    const key = anchorKey(anchor.side, anchor.line);
    if (!byLine.has(key)) byLine.set(key, []);
    byLine.get(key).push({ draft, anchor });
    if (anchor.start_line != null) ranges.push(anchor);
  }
  const blocks = diffBlocks(hunk.lines, split);
  let changes;
  let guides;
  const rows = blocks.map(cells => cells.map((block, column) => {
    const { line } = block;
    const side = split ? (column === 0 ? 'LEFT' : 'RIGHT') : (line.new === null ? 'LEFT' : 'RIGHT');
    const number = side === 'LEFT' ? line?.old : line?.new;
    const selected = number != null && ranges.some(anchor => anchor.side === side
      && number >= anchor.start_line && number <= anchor.line);
    return { block, side, number, selected };
  }));
  const groupSize = 48;
  for (let start = 0; start < rows.length; start += groupSize) {
    const end = Math.min(start + groupSize, rows.length);
    const group = el('div', 'diff-row-group');
    group.style.setProperty('--diff-group-rows', end - start);
    section.append(group);

    function renderRows() {
      const fragments = changes ??= changedWords(split ? blocks : diffBlocks(hunk.lines, true));
      guides ??= indentationGuides(blocks);
      const content = document.createDocumentFragment();
      for (let rowIndex = start; rowIndex < end; rowIndex++) {
        const cells = rows[rowIndex];
        const row = el('div', 'diff-row');
        row.dataset.diffRow = rowIndex;
        const comments = [];
        for (const [column, { block, side, number, selected }] of cells.entries()) {
          const { line } = block;
          const atLine = line && (side === 'RIGHT' || line.new === null)
            ? byLine.get(`${side}:${number}`) || [] : [];
          const continues = index => rows[index]?.[column]?.selected && rows[index][column].side === side;
          const selection = selected ? { first: !continues(rowIndex - 1), last: !continues(rowIndex + 1) } : null;
          row.append(commentCell(file, block, side, hunkIndex, fragments.get(line), selection, atLine.length, guides[rowIndex][column]));
          comments.push(...atLine);
        }
        content.append(row);
        if (comments.length && split) {
          const editors = el('div', 'draft-row');
          for (const side of ['LEFT', 'RIGHT']) {
            const column = el('div');
            for (const comment of comments.filter(item => item.anchor.side === side)) {
              column.append(draftEditor(comment.draft, comment.anchor));
            }
            editors.append(column);
          }
          content.append(editors);
        } else {
          for (const comment of comments) content.append(draftEditor(comment.draft, comment.anchor));
        }
      }
      group.append(content);
    }

    const bounds = {};
    let hasEditor = false;
    if (window) {
      for (let row = start; row < end; row++) {
        for (const { block: { line }, side, number } of rows[row]) {
          if (number == null) continue;
          bounds[side] ??= [number, number];
          bounds[side][1] = number;
          if (side === 'RIGHT' || line.new === null) hasEditor ||= byLine.has(`${side}:${number}`);
        }
      }
    }
    // Draft editors keep their measured height, focus and manually resized textarea.
    if (window && !hasEditor) window.add(group, renderRows, bounds);
    else renderRows();
  }
  return section;
}

function fileIsCollapsed(workspace, path) {
  return state.collapsedFiles.get(path) ?? (!state.comparison && workspace.viewed.includes(path));
}

function setFileCollapsed(index, collapsed) {
  const file = reviewFiles(state.current)[index];
  const section = find(`file-${index}`);
  const body = find(`file-body-${index}`);
  const toggle = find(`file-toggle-${index}`);
  if (!file || !section || !body || !toggle) return;
  state.collapsedFiles.set(file.path, collapsed);
  if (body.hidden !== collapsed) {
    if (collapsed && state.inlineThreads?.filePath === file.path) closeInlineThreads();
    const scroll = find('diff-scroll');
    const position = captureDiffPosition(scroll);
    const fileTop = offsetInScroll(section, scroll);
    const wasReadingFile = scroll.scrollTop >= fileTop && scroll.scrollTop < fileTop + section.offsetHeight;
    body.hidden = collapsed;
    section.classList.toggle('collapsed', collapsed);
    if (collapsed && wasReadingFile) scroll.scrollTop = fileTop;
    else restoreDiffPosition(scroll, position);
  }
  toggle.setAttribute('aria-expanded', String(!collapsed));
  toggle.setAttribute('aria-label', `${collapsed ? 'Expand' : 'Collapse'} ${file.path}`);
  scheduleReadingPosition();
}

function updateViewedMarker(workspace, index) {
  const path = workspace.snapshot.files[index].path;
  const link = find('file-nav')?.querySelector(`[data-index="${index}"]`);
  const viewed = workspace.viewed.includes(path);
  link?.classList.toggle('viewed', viewed);
  const check = link?.querySelector('.viewed-indicator');
  if (check) check.hidden = !viewed;
  const progress = find('file-progress');
  if (progress) drawFileProgress(progress, workspace);
}

function drawFileProgress(progress, workspace) {
  const viewed = new Set(workspace.viewed);
  const total = workspace.snapshot.files.length;
  let count = 0;
  let reviewedLines = 0;
  let totalLines = 0;
  for (const file of workspace.snapshot.files) {
    const changedLines = file.additions + file.deletions;
    totalLines += changedLines;
    if (viewed.has(file.path)) {
      count++;
      reviewedLines += changedLines;
    }
  }
  const ring = progress.firstChild;
  ring.style.setProperty('--completion', `${total ? 100 * count / total : 0}%`);
  ring.setAttribute('role', 'progressbar');
  ring.setAttribute('aria-label', 'Files reviewed');
  ring.setAttribute('aria-valuemin', '0');
  ring.setAttribute('aria-valuemax', String(total || 1));
  ring.setAttribute('aria-valuenow', String(count));
  ring.setAttribute('aria-valuetext', `${count} of ${total} files reviewed`);
  const [fileLabel, lineLabel] = progress.lastChild.children;
  fileLabel.textContent = `${count}/${total} files reviewed`;
  lineLabel.textContent = `${reviewedLines.toLocaleString()}/${totalLines.toLocaleString()} lines reviewed`;
}

async function setViewed(workspace, index, input, checked) {
  if (input.disabled) return false;
  const path = workspace.snapshot.files[index].path;
  input.disabled = true;
  try {
    await invoke('set_file_viewed', { snapshot: workspace.id, path, viewed: checked });
    workspace.viewed = checked ? [...new Set([...workspace.viewed, path])]
      : workspace.viewed.filter(file => file !== path);
    if (state.current === workspace && !state.comparison) {
      const currentInput = find(`file-${index}`)?.querySelector('.viewed-toggle input');
      if (currentInput) currentInput.checked = checked;
      setFileCollapsed(index, checked);
      updateViewedMarker(workspace, index);
    }
    return true;
  } catch (error) {
    input.checked = !checked;
    announce(message(error));
    return false;
  } finally {
    input.disabled = false;
  }
}

function fileContent(file, index, drafts, split, collapsed, window) {
  const body = el('div', 'diff-file-body');
  body.id = `file-body-${index}`;
  body.hidden = collapsed;
  if (!state.comparison) {
    for (const draft of drafts) {
      if (!draft.anchor.line) body.append(draftEditor(draft));
    }
  }
  if (file.previous_path) body.append(el('p', 'rename mono', `Renamed from ${file.previous_path}`));
  if (split && file.hunks.length) {
    const columns = el('div', 'diff-columns');
    columns.append(el('span', '', 'Before'), el('span', '', 'After'));
    body.append(columns);
  }
  if (!file.hunks.length) {
    body.append(el('p', 'no-diff', file.additions || file.deletions
      ? 'GitHub did not provide a complete text diff for this file.' : 'No line-level changes available.'));
  }
  file.hunks.forEach((hunk, hunkIndex) => {
    addContextGap(body, file, hunkIndex, split, window);
    body.append(createHunk(file, hunk, hunkIndex, drafts, split, window));
  });
  if (file.hunks.length) addContextGap(body, file, file.hunks.length, split, window);
  return body;
}

function contextForFile(file) {
  return Array.from({ length: file.hunks.length + 1 }, (_, index) => contextAtGap(file, index));
}

function contextAtGap(file, index) {
  if (state.comparison || file.status === 'removed' || file.status === 'added') return null;
  const cache = state.contextFiles.get(file.path);
  const gap = contextGap(file.hunks, index, cache?.lines?.length);
  return gap && contextRows(gap, cache?.lines, cache?.revealed.get(index));
}

function addContextGap(body, file, index, split, window) {
  const context = contextAtGap(file, index);
  const header = context?.remaining === 0 ? null : file.hunks[index]?.header;
  const expandable = context && context.remaining !== 0;
  if (!header && !context) return;
  const section = el('div', 'expanded-context');
  if (context?.below.length) section.append(createHunk(file, { lines: context.below }, -1, [], split, window));
  if (!expandable && context?.above.length) section.append(createHunk(file, { lines: context.above }, -1, [], split, window));
  if (expandable || header) {
    const controls = el('div', 'context-controls');
    const arrows = el('div', 'context-arrows');
    const directions = !expandable ? []
      : index === 0 ? ['above'] : index === file.hunks.length ? ['below'] : ['below', 'above'];
    for (const direction of directions) {
      const action = button('', `context-arrow context-arrow-${direction}`, () => expandContext(file, index, direction, action));
      action.dataset.contextGap = index;
      action.title = `Show more context ${direction}`;
      action.setAttribute('aria-label', `${action.title} in ${file.path}`);
      const symbol = el('span', '', direction === 'above' ? '↑' : '↓');
      symbol.setAttribute('aria-hidden', 'true');
      action.append(symbol);
      arrows.append(action);
    }
    controls.append(arrows);
    if (header) controls.append(el('div', 'hunk-header', header));
    section.append(controls);
  }
  if (expandable && context.above.length) section.append(createHunk(file, { lines: context.above }, -1, [], split, window));
  body.append(section);
}

async function expandContext(file, index, direction, action) {
  const workspace = state.current;
  let cache = state.contextFiles.get(file.path);
  if (!cache) {
    cache = { lines: null, revealed: new Map(), request: null };
    state.contextFiles.set(file.path, cache);
  }
  const restoreFocus = document.activeElement === action;
  action.disabled = true;
  action.setAttribute('aria-busy', 'true');
  try {
    if (!cache.lines) {
      cache.request ||= invoke('expand_file_context', { id: workspace.id, path: file.path, allowDownload: navigator.onLine });
      const source = await cache.request;
      cache.lines = source.replace(/\r\n/g, '\n').replace(/\n$/, '').split('\n');
    }
    if (state.current !== workspace || state.comparison) return;
    cache.revealed.set(index, revealContext(cache.revealed.get(index), direction));
    render(true, { paths: [file.path] });
    if (restoreFocus && document.activeElement === document.body) {
      const fileIndex = workspace.snapshot.files.indexOf(file);
      find(`file-body-${fileIndex}`)?.querySelector(`[data-context-gap="${index}"].context-arrow-${direction}`)?.focus({ preventScroll: true });
    }
  } catch (error) {
    if (state.current === workspace && action.isConnected) {
      const notice = el('span', 'error-text', message(error));
      notice.setAttribute('role', 'status');
      const controls = action.closest('.context-controls');
      controls.querySelector('[role="status"]')?.remove();
      controls.append(notice);
    }
  } finally {
    cache.request = null;
    action.disabled = false;
    action.removeAttribute('aria-busy');
  }
}

function fileSection(workspace, file, index, drafts, split, window) {
  const collapsed = fileIsCollapsed(workspace, file.path);
  const section = el('article', `diff-file${collapsed ? ' collapsed' : ''}`);
  section.id = `file-${index}`;
  const head = el('header', 'diff-file-head');
  const toggle = button('', 'file-collapse', () => setFileCollapsed(index, !fileIsCollapsed(workspace, file.path)));
  toggle.id = `file-toggle-${index}`;
  toggle.append(el('span', 'chevron'));
  toggle.setAttribute('aria-expanded', String(!collapsed));
  toggle.setAttribute('aria-controls', `file-body-${index}`);
  toggle.setAttribute('aria-label', `${collapsed ? 'Expand' : 'Collapse'} ${file.path}`);
  head.append(toggle, el('h3', 'mono', file.path));
  const stats = el('span', 'stats mono');
  stats.append(el('span', 'insertions', `+${file.additions}`), el('span', 'deletions', `−${file.deletions}`));
  if (state.comparison) {
    head.append(stats);
    const fullIndex = workspace.snapshot.files.findIndex(item => item.path === file.path);
    if (fullIndex >= 0) head.append(button('Open in Full PR', 'text-button', () => jumpToFullFile(fullIndex)));
    section.append(head, fileContent(file, index, drafts, split, collapsed, window));
    return section;
  }
  const mark = el('label', 'check-label viewed-toggle');
  const viewed = el('input');
  viewed.type = 'checkbox';
  viewed.checked = workspace.viewed.includes(file.path);
  viewed.setAttribute('aria-label', `Mark ${file.path} as viewed`);
  viewed.addEventListener('change', () => void setViewed(workspace, index, viewed, viewed.checked));
  mark.append(viewed, document.createTextNode('Viewed'));
  const comment = button('Comment on file', 'text-button file-comment-button', () => {
    if (workspace.pending || state.busy) return;
    const attaching = workspace.drafts.find(draft => draft.id === state.attaching && !draft.anchor.line);
    openDiffFile(index);
    placeDraft({ path: file.path, side: 'RIGHT', line: 0 }, attaching?.id);
  });
  comment.disabled = workspace.pending || state.busy;
  const fileThreads = button('', 'file-thread-marker', () => toggleFileThreads(section, fileThreads));
  fileThreads.dataset.fileThreadPath = file.path;
  fileThreads.append(el('span', 'comment-symbol'), el('span', 'file-thread-count'));
  fileThreads.firstChild.setAttribute('aria-hidden', 'true');
  fileThreads.setAttribute('aria-expanded', 'false');
  updateFileThreadMarker(fileThreads, workspace);
  head.append(stats, fileThreads, comment, mark);
  section.append(head, fileContent(file, index, drafts, split, collapsed, window));
  return section;
}

function showComparison(comparison) {
  if (!state.comparison && comparison) {
    void saveReadingPosition();
    const { collapsedFiles, closedDirectories, horizontalOffsets, selectedFile } = state;
    state.fullView = { collapsedFiles, closedDirectories, horizontalOffsets, selectedFile };
  }
  state.comparison = comparison;
  if (comparison) {
    state.collapsedFiles = new Map();
    state.closedDirectories = new Set();
    state.horizontalOffsets = {};
    state.selectedFile = 0;
  } else {
    Object.assign(state, state.fullView);
    state.fullView = null;
  }
  state.attaching = state.rangePick = state.lastLine = null;
  diffSearch.reset();
  render(true, { diff: true, tree: true, comparison: true });
}

async function loadComparison(workspace, base, mode, end = null) {
  const request = {};
  state.comparisonRequest = request;
  find('diff-scope').disabled = true;
  try {
    const result = await invoke('load_comparison', { id: workspace.id, base, end, allowDownload: navigator.onLine });
    if (state.current !== workspace || state.comparisonRequest !== request) return false;
    if (end) {
      workspace.cached_ranges ??= [];
      if (!workspace.cached_ranges.some(range => range.base === result.base && range.end === end)) {
        workspace.cached_ranges.push({ base: result.base, end });
      }
    } else {
      workspace.cached_comparisons = [...new Set([...(workspace.cached_comparisons || []), result.base])];
    }
    showComparison({ ...result, mode, end, mappings: new Map() });
    return true;
  } finally {
    if (state.comparisonRequest === request) clearComparisonRequest();
  }
}

function clearComparisonRequest() {
  state.comparisonRequest = null;
  const trigger = find('diff-scope');
  if (trigger) trigger.disabled = false;
}

function scopeButton(workspace) {
  const { mode, base, end } = state.comparison || {};
  const label = end ? `${base.slice(0, 7)} → ${end.slice(0, 7)}`
    : mode === 'custom' ? `Base ${base.slice(0, 7)}` : mode === 'since' ? 'Since my last review' : 'Full PR';
  const trigger = button('', 'diff-scope', () => showBasePicker(workspace));
  trigger.id = 'diff-scope';
  trigger.setAttribute('aria-label', `Compare changes: ${label}`);
  trigger.setAttribute('aria-controls', 'base-picker');
  trigger.setAttribute('aria-haspopup', 'dialog');
  const chevron = el('span', 'chevron');
  chevron.setAttribute('aria-hidden', 'true');
  trigger.append(el('span', 'diff-scope-label', label), chevron);
  trigger.disabled = Boolean(state.comparisonRequest);
  return trigger;
}

const comparisonCommitRequests = new Map();

function getComparisonCommits(workspace) {
  const { id } = workspace;
  if (!comparisonCommitRequests.has(id)) {
    const request = invoke('comparison_commits', { id, allowDownload: navigator.onLine })
      .finally(() => comparisonCommitRequests.delete(id));
    comparisonCommitRequests.set(id, request);
  }
  return comparisonCommitRequests.get(id);
}

function showBasePicker(workspace) {
  const dialog = find('base-picker');
  const choices = find('base-choices');
  const modes = find('base-modes');
  const status = find('base-picker-status');
  const manual = find('base-manual');
  const manualRow = find('base-sha-row');
  const input = find('base-sha');
  const endSelect = find('base-end');
  const selection = find('base-selection');
  const submit = find('compare-submit');
  const form = dialog.querySelector('form');
  const head = workspace.snapshot.head;
  const cached = workspace.cached_comparisons || [];
  const ranges = workspace.cached_ranges || [];
  const checkpoint = workspace.last_reviewed_head;
  const fallback = new Set([...cached, ...ranges.map(range => range.base), ...(workspace.comparison_bases || [])]);
  const current = state.comparison;
  let selected = current?.mode === 'custom' ? current.base : current?.mode || 'full';
  let commits = [];
  let rangesReady = false;

  const row = (value, subject, sha = '', unavailable = '') => {
    const label = el('label', 'base-choice');
    if (unavailable) label.title = unavailable;
    const radio = el('input');
    radio.type = 'radio';
    radio.name = 'base-choice';
    radio.value = value;
    radio.checked = selected === value && !input.value.trim();
    radio.disabled = Boolean(unavailable);
    const check = el('span', 'base-choice-check');
    check.setAttribute('aria-hidden', 'true');
    const title = el('span', 'base-choice-subject', subject || sha.slice(0, 7));
    title.title = unavailable || subject;
    label.append(radio, check, title);
    if (subject && sha) label.append(el('span', 'base-choice-sha mono', sha.slice(0, 7)));
    return label;
  };

  const needsDownload = 'Download a comparison for this base while online or use PR commit history in Offline readiness.';
  const downloadedBase = base => rangesReady && commits.some(({ sha }) => sha.startsWith(base));
  const renderModes = () => {
    const focused = modes.contains(document.activeElement) ? document.activeElement.value : null;
    const sinceUnavailable = !checkpoint ? 'Complete a review on an earlier revision first.'
      : !navigator.onLine && !cached.includes(checkpoint) && !downloadedBase(checkpoint) ? needsDownload : '';
    const rows = [row('full', 'Full PR'), row('since', 'Since my last review', '', sinceUnavailable)];
    modes.replaceChildren(...rows);
    if (focused) rows.find(label => label.firstChild.value === focused)?.firstChild.focus({ preventScroll: true });
  };
  const renderCommits = () => {
    const active = choices.contains(document.activeElement) ? document.activeElement.value : null;
    const scroll = choices.scrollTop;
    const subjects = new Map(commits.map(({ sha, subject }) => [sha, subject]));
    for (const sha of fallback) if (!subjects.has(sha)) subjects.set(sha, '');
    const rows = [...subjects].map(([sha, subject]) => row(
      sha, subject, sha, !navigator.onLine && !cached.includes(sha) && !downloadedBase(sha) && !ranges.some(range => range.base === sha)
        ? needsDownload : '',
    ));
    choices.replaceChildren(...rows);
    if (active) rows.find(label => label.firstChild.value === active)?.firstChild.focus({ preventScroll: true });
    choices.scrollTop = scroll;
  };
  const setManual = open => {
    manualRow.hidden = !open;
    manual.setAttribute('aria-expanded', String(open));
  };
  const baseValue = () => input.value.trim().toLowerCase() || (selected === 'full' || selected === 'since' ? '' : selected);
  const renderEnds = (previousEnd = endSelect.value) => {
    const base = baseValue();
    const index = commits.findIndex(({ sha }) => sha.startsWith(base));
    const ends = index < 0 ? commits : commits.slice(0, index);
    const candidates = new Map([[head, 'PR head']]);
    if (base) {
      for (const { sha, subject } of ends) candidates.set(sha, subject ? `${subject} · ${sha.slice(0, 7)}` : sha.slice(0, 7));
      for (const range of ranges) {
        if (range.base.startsWith(base) && !candidates.has(range.end)) candidates.set(range.end, range.end.slice(0, 7));
      }
    }
    const fromHistory = Boolean(base && downloadedBase(base));
    const options = [...candidates].map(([sha, title]) => {
      const option = el('option', '', title);
      option.value = sha;
      option.disabled = Boolean(base && (sha.startsWith(base) || (!navigator.onLine && !fromHistory && !(
        sha === head ? cached.some(item => item.startsWith(base)) : ranges.some(range => range.end === sha && range.base.startsWith(base))
      ))));
      return option;
    });
    endSelect.replaceChildren(...options);
    endSelect.value = options.find(option => option.value === previousEnd && !option.disabled)?.value
      || options.find(option => !option.disabled)?.value || '';
    endSelect.disabled = !base || !endSelect.value;
    submit.disabled = selection.disabled || Boolean(base && !endSelect.value);
    if (base && !endSelect.value && !selection.disabled) {
      status.textContent = navigator.onLine ? 'Choose a base before the end commit.' : 'No comparison for this base is cached.';
    }
  };

  selection.disabled = false;
  input.value = '';
  setManual(false);
  status.textContent = '';
  renderModes();
  renderCommits();
  renderEnds(current?.end || head);
  dialog.showModal();
  find('base-picker-title').focus({ preventScroll: true });

  const updateSelection = event => {
    if (event.target.name !== 'base-choice') return;
    selected = event.target.value;
    input.value = '';
    status.textContent = '';
    setManual(false);
    renderEnds();
  };
  manual.onclick = () => {
    const open = manualRow.hidden;
    setManual(open);
    if (open) input.focus();
    else {
      input.value = '';
      input.oninput();
    }
  };
  input.oninput = () => {
    status.textContent = '';
    if (input.value.trim()) {
      const checked = form.querySelector('input:checked');
      if (checked) checked.checked = false;
    } else {
      form.elements['base-choice'].value = selected;
    }
    renderEnds();
  };
  form.onchange = updateSelection;
  const finish = () => {
    dialog.close();
    find('diff-scope')?.focus({ preventScroll: true });
  };
  form.onsubmit = async event => {
    event.preventDefault();
    if (submit.disabled || state.comparisonRequest) return;
    const custom = baseValue();
    if (!custom && selected === 'full') {
      if (state.comparison) showComparison(null);
      finish();
      return;
    }
    const mode = custom ? 'custom' : 'since';
    const base = custom || checkpoint;
    const end = custom && endSelect.value !== head ? endSelect.value : null;
    if (current?.base === base && current.mode === mode && current.end === end) {
      finish();
      return;
    }
    submit.disabled = true;
    selection.disabled = true;
    status.textContent = 'Loading comparison…';
    try {
      if (await loadComparison(workspace, base, mode, end)) finish();
    } catch (error) {
      if (dialog.open && form.onchange === updateSelection) status.textContent = message(error);
    } finally {
      if (form.onchange === updateSelection) {
        selection.disabled = false;
        submit.disabled = Boolean(baseValue() && !endSelect.value);
      }
    }
  };
  void getComparisonCommits(workspace).then(history => {
    if (!dialog.open || form.onchange !== updateSelection) return;
    const end = endSelect.value || current?.end || head;
    commits = history.commits;
    rangesReady = history.ranges_ready;
    if (!selection.disabled) status.textContent = '';
    renderModes();
    renderCommits();
    renderEnds(end);
  }).catch(() => {});
}

function cancelBasePicker(event) {
  event.preventDefault();
  clearComparisonRequest();
  find('base-picker').close();
  find('diff-scope')?.focus({ preventScroll: true });
}

find('compare-cancel').addEventListener('click', cancelBasePicker);
find('base-picker').addEventListener('cancel', cancelBasePicker);

function diffView(workspace) {
  const split = state.diffMode === 'split';
  const panel = el('section', 'diff-panel');
  panel.setAttribute('aria-label', 'Pull request diff');
  const bar = el('div', 'pane-label diff-toolbar');
  const title = scopeButton(workspace);
  const files = reviewFiles(workspace);
  const modes = el('div', 'segmented');
  modes.setAttribute('aria-label', 'Diff layout');
  for (const mode of ['split', 'unified']) {
    const toggle = button(mode === 'split' ? 'Split' : 'Unified', '', () => {
      if (state.diffMode === mode) return;
      state.diffMode = mode;
      localStorage.setItem('diff-mode', mode);
      render(true, { diff: true });
      scheduleReadingPosition();
      find('diff-scroll')?.closest('.diff-panel')?.querySelector('[aria-pressed="true"]')?.focus({ preventScroll: true });
    });
    toggle.setAttribute('aria-pressed', String(state.diffMode === mode));
    modes.append(toggle);
  }
  const nav = el('div', 'diff-toolbar-actions');
  const progress = el('div', 'file-progress');
  progress.id = 'file-progress';
  progress.title = 'Full PR progress. Reviewed lines are additions and deletions in files marked Viewed.';
  const counts = el('div', 'file-progress-counts mono');
  const fileCount = el('span');
  fileCount.id = 'viewed-count';
  const lineProgress = el('span');
  lineProgress.id = 'viewed-line-count';
  counts.append(fileCount, lineProgress);
  progress.append(el('span', 'file-progress-ring'), counts);
  drawFileProgress(progress, workspace);
  nav.append(progress);
  const previous = button('↑', 'small-button', () => jumpToFile(state.selectedFile - 1));
  const next = button('↓', 'small-button', () => jumpToFile(state.selectedFile + 1));
  previous.id = 'previous-file';
  next.id = 'next-file';
  previous.setAttribute('aria-label', 'Previous changed file');
  next.setAttribute('aria-label', 'Next changed file');
  next.title = '⌥↓ Next unviewed · ⌥⇧↓ Mark viewed and advance · ⌥→ Next draft or unresolved thread';
  if (files.length > 1) nav.append(previous, next);
  const search = button('Find', 'small-button', () => diffSearch.open());
  search.title = state.settings?.macos ? 'Find in diff (⌘F)' : 'Find in diff (Ctrl+F)';
  search.setAttribute('aria-label', 'Open diff search');
  nav.append(search, modes);
  bar.append(title, nav);
  const scroll = el('div', `diff-scroll ${split ? 'split' : 'unified'}`);
  scroll.id = 'diff-scroll';
  const lineCount = files.reduce((total, file) =>
    file.hunks.reduce((count, hunk) => count + hunk.lines.length, total), 0);
  scroll.diffWindow = lineCount >= 1200 ? windowDiff(scroll) : null;
  installRustHover(scroll, {
    lookup: (path, line, column, text) => invoke('rust_token_hover', { id: workspace.id, path, line, column, text }),
    definition: (path, line, column, text) => invoke('rust_token_definition', { id: workspace.id, path, line, column, text }),
    definitionSource: path => invoke('rust_definition_source', { id: workspace.id, path }),
    isEnabled: side => side === 'RIGHT' && !state.comparison?.end && state.current?.id === workspace.id && state.rustStatus.get(workspace.id)?.ready,
    highlight: value => syntaxTokens('hover.rs', value),
  });
  installRangeDrag(scroll, gutter => commentPoints.get(gutter), clickLine, (start, end) => {
    setRange({ point: start, draft: state.rangePick?.draft || state.attaching }, end);
  }, () => !state.busy && !state.current.pending);
  if (!files.length) scroll.append(el('p', 'no-diff', state.comparison ? 'No changes between these commits.' : 'This pull request has no changed files.'));
  const drafts = groupDrafts(workspace);
  const sections = files.map((file, index) =>
    fileSection(workspace, file, index, drafts.get(file.path) || [], split, scroll.diffWindow));
  for (const section of sections) scroll.append(section);
  let frame = null;
  scroll.addEventListener('scroll', () => {
    if (frame !== null || !sections.length) return;
    frame = requestAnimationFrame(() => {
      frame = null;
      if (!scroll.isConnected) return;
      const boundary = scroll.scrollTop + 36;
      let from = 0;
      let to = sections.length - 1;
      while (from < to) {
        const middle = Math.ceil((from + to) / 2);
        if (sections[middle].offsetTop <= boundary) from = middle;
        else to = middle - 1;
      }
      if (from !== state.selectedFile) selectFile(from);
      scheduleReadingPosition();
    });
  }, { passive: true });
  const tracks = el('div', `diff-scrollbars${split ? ' split' : ''}`);
  tracks.hidden = true;
  scroll.measureHorizontal = horizontalScroll(scroll, tracks, state.horizontalOffsets, scroll.diffWindow && files, () =>
    files.filter(file => state.contextFiles.has(file.path)).map(file => ({
      path: file.path, hunks: contextForFile(file).filter(Boolean).flatMap(({ above, below }) => [{ lines: above }, { lines: below }]),
    })));
  panel.append(bar, scroll, tracks);
  diffSearch.attach(bar, scroll, search);
  tracks.addEventListener('scroll', scheduleReadingPosition, true);
  if (split) panel.append(splitDivider(panel, state.splitWidth, width => {
    state.splitWidth = width;
    scheduleReadingPosition();
  }));
  return panel;
}

function groupDrafts(workspace) {
  const groups = new Map();
  for (const draft of workspace.drafts) {
    if (draft.snapshot !== workspace.id) continue;
    const path = draft.anchor.path;
    if (!groups.has(path)) groups.set(path, []);
    groups.get(path).push(draft);
  }
  return groups;
}

function updateDescription(slot, description = '') {
  if (!description.trim()) slot.hidden = true;
  if (slot.hidden || description === slot.source) return;
  slot.source = description;
  slot.replaceChildren(renderMarkdown(description));
}

function reviewView() {
  const workspace = state.current;
  const page = el('div', 'review');
  page.dataset.snapshot = workspace.id;
  const sidebar = el('div', 'sidebar');
  sidebar.append(outlineView(workspace), fileNav(workspace));
  const body = el('div', 'review-body');
  body.append(sidebar, diffView(workspace));
  const description = el('section', 'pr-description');
  description.id = 'pr-description';
  description.setAttribute('aria-labelledby', 'pr-description-toggle');
  description.hidden = true;
  page.append(reviewHeader(workspace), description, reviewBanner(workspace), body);
  return page;
}

function draftInput(id) {
  return screen.querySelector(`[data-draft="${CSS.escape(id)}"]`);
}

function draftCard(id) {
  return screen.querySelector(`[data-draft-card="${CSS.escape(id)}"]`);
}

function offsetInScroll(element, scroll) {
  return scroll.scrollTop + element.getBoundingClientRect().top - scroll.getBoundingClientRect().top;
}

function captureDiffPosition(scroll) {
  if (!scroll) return null;
  const rect = scroll.getBoundingClientRect();
  const top = rect.top + 44;
  const hit = document.elementFromPoint(rect.left + Math.min(70, rect.width / 2), top);
  const hitCell = hit?.closest('[data-diff-line]');
  const cell = hitCell?.classList.contains('context') && hitCell.nextElementSibling?.matches('[data-diff-line]')
    ? hitCell.nextElementSibling
    : hitCell || hit?.closest('.diff-row')?.querySelector('[data-diff-line]');
  const file = hit?.closest('.diff-file') || find(`file-${state.selectedFile}`);
  return {
    top: scroll.scrollTop,
    line: cell?.dataset.diffLine,
    lineOffset: cell ? cell.getBoundingClientRect().top - rect.top : 0,
    path: file && reviewFiles(state.current)[Number(file.id.slice(5))]?.path,
    fileOffset: file ? scroll.scrollTop - offsetInScroll(file, scroll) : 0,
  };
}

function restoreDiffPosition(scroll, position) {
  if (!scroll || !position) return;
  const index = reviewFiles(state.current).findIndex(item => item.path === position.path);
  const file = index >= 0 ? find(`file-${index}`) : null;
  if (position.line && scroll.diffWindow) {
    const [, side, number] = JSON.parse(position.line);
    scroll.diffWindow.mountLine(file, side, number);
  }
  const line = position.line && scroll.querySelector(`[data-diff-line="${CSS.escape(position.line)}"]`);
  if (line?.getClientRects().length) {
    scroll.scrollTop = offsetInScroll(line, scroll) - position.lineOffset;
    return;
  }
  scroll.scrollTop = file ? offsetInScroll(file, scroll) + position.fileOffset : position.top;
}

function applyResume(workspace) {
  const resume = workspace.resume;
  state.diffMode = resume?.diffMode || localStorage.getItem('diff-mode') || 'split';
  state.splitWidth = resume?.splitWidth || Number(localStorage.getItem('split-width')) || 50;
  state.collapsedFiles = new Map(Object.entries(resume?.collapsedFiles || {}));
  state.closedDirectories = new Set(resume?.closedDirectories);
  state.contextFiles = new Map();
  state.horizontalOffsets = { ...resume?.horizontalOffsets };
  state.selectedFile = Math.max(0, workspace.snapshot.files.findIndex(file => file.path === resume?.position?.path));
}

function scheduleReadingPosition() {
  if (state.view !== 'review' || state.comparison || state.resumeTimer != null) return;
  state.resumeTimer = setTimeout(saveReadingPosition, 200);
}

async function saveReadingPosition() {
  clearTimeout(state.resumeTimer);
  state.resumeTimer = null;
  const workspace = state.current;
  if (state.comparison) return;
  const position = captureDiffPosition(find('diff-scroll'));
  if (state.view !== 'review' || !workspace || !position) return;
  const resume = {
    position, diffMode: state.diffMode, splitWidth: state.splitWidth,
    collapsedFiles: Object.fromEntries(state.collapsedFiles),
    closedDirectories: [...state.closedDirectories],
    horizontalOffsets: { ...state.horizontalOffsets },
  };
  workspace.resume = resume;
  state.pendingResume = { id: workspace.id, resume };
  if (!state.writingResume) {
    state.writingResume = true;
    state.resumeWrite = (async () => {
      try {
        while (state.pendingResume) {
          const pending = state.pendingResume;
          state.pendingResume = null;
          await invoke('save_resume', pending).catch(() => {});
        }
      } finally {
        state.writingResume = false;
      }
    })();
  }
  await state.resumeWrite;
}

function refreshRangeMarker(scroll) {
  scroll?.querySelector('.range-start')?.classList.remove('range-start');
  if (!state.rangePick || !scroll) return;
  const { path, side, line } = state.rangePick.point;
  const cell = scroll.querySelector(`[data-diff-line="${CSS.escape(lineKey(path, side, line))}"]`);
  cell?.querySelector('.gutter')?.classList.add('range-start');
}

function render(keepFocus = false, updates = {}) {
  const home = state.view === 'library';
  if (!home) selectOwnReviewComment();
  find('rust-tooltip').hidden = true;
  find('breadcrumb').textContent = home ? 'Review library' : 'Pull request review';
  find('home-button').disabled = state.busy;
  const page = screen.firstElementChild;
  if (home || !keepFocus || page?.dataset.snapshot !== String(state.current.id)) {
    closeInlineThreads();
    find('diff-scroll')?.diffWindow?.disconnect();
    screen.replaceChildren(home ? libraryView() : reviewView());
    if (!home) {
      restoreDiffPosition(find('diff-scroll'), state.current.resume?.position);
      selectFile(state.selectedFile);
      refreshControls();
    }
    return;
  }

  const oldScroll = find('diff-scroll');
  const position = updates.comparison ? (state.comparison ? { top: 0 } : state.current.resume?.position)
    : updates.diff || updates.paths?.length ? captureDiffPosition(oldScroll) : null;
  const active = document.activeElement;
  const focused = active?.dataset.draft;
  const selection = focused ? [active.selectionStart, active.selectionEnd] : [];
  const description = find('pr-description');
  updateDescription(description, state.current.snapshot.description);
  page.querySelector('.review-header').replaceWith(reviewHeader(state.current, !description.hidden));
  if (active?.id === 'pr-description-toggle') find('pr-description-toggle')?.focus({ preventScroll: true });
  page.querySelector('.banners').replaceWith(reviewBanner(state.current));
  page.querySelector('.outline').replaceWith(outlineView(state.current));
  if (updates.tree) {
    const oldTree = find('file-nav');
    const top = oldTree.scrollTop;
    const tree = fileNav(state.current);
    oldTree.replaceWith(tree);
    tree.scrollTop = top;
  }
  if (updates.diff) {
    closeInlineThreads();
    oldScroll.diffWindow?.disconnect();
    page.querySelector('.diff-panel').replaceWith(diffView(state.current));
  } else if (updates.paths?.length) {
    const drafts = groupDrafts(state.current);
    const files = reviewFiles(state.current);
    for (const path of new Set(updates.paths)) {
      const index = files.findIndex(file => file.path === path);
      const file = files[index];
      const content = find(`file-body-${index}`);
      if (content) {
        if (state.inlineThreads && content.contains(state.inlineThreads.element)) closeInlineThreads();
        oldScroll.diffWindow?.remove(content);
        content.replaceWith(fileContent(file, index, drafts.get(path) || [], state.diffMode === 'split', content.hidden, oldScroll.diffWindow));
      }
      refreshFileCommentMark(path);
    }
  }
  const scroll = find('diff-scroll');
  restoreDiffPosition(scroll, position);
  if (updates.paths?.length) scroll.measureHorizontal?.();
  refreshRangeMarker(scroll);
  if (focused && !active.isConnected && !find('confirmation').open) {
    const input = draftInput(focused);
    input?.focus({ preventScroll: true });
    input?.setSelectionRange(...selection);
  }
  selectFile(state.selectedFile);
  refreshControls();
}

function queueWrite(key, command, args, onSaved, onSettled) {
  if (!state.pendingWrites.has(key)) state.saving++;
  state.pendingWrites.set(key, { command, args, onSaved, onSettled });
  refreshControls();
  clearTimeout(state.writeTimer);
  state.writeTimer = setTimeout(flushWrites, 350);
}

function flushWrites() {
  clearTimeout(state.writeTimer);
  state.writeTimer = null;
  if (state.drainingWrites) return state.writeQueue;
  if (!state.pendingWrites.size) return state.writeQueue;
  state.drainingWrites = true;
  state.writeQueue = (async () => {
    try {
      while (state.pendingWrites.size) {
        const [key, { command, args, onSaved, onSettled }] = state.pendingWrites.entries().next().value;
        state.pendingWrites.delete(key);
        try {
          const result = await invoke(command, args);
          onSaved?.(result);
          state.saveErrors.delete(key);
        } catch (error) {
          state.saveErrors.set(key, message(error));
          announce(`Draft save failed. ${message(error)}`);
        } finally {
          state.saving--;
          onSettled?.(state.saveErrors.get(key));
          refreshControls();
        }
      }
    } finally {
      state.drainingWrites = false;
    }
  })();
  return state.writeQueue;
}

function queueReview(workspace, complete = false) {
  workspace.completeSummary = complete;
  return queueWrite('review', 'save_review', {
    snapshot: workspace.id, review: { ...workspace.review }, autoDone: workspace.autoDone ?? workspace.progress?.auto_done ?? true,
    complete,
  }, progress => {
    if (progress) workspace.progress = progress;
    if (complete) workspace.completeSummary = false;
  });
}

function queueReviewDone(workspace) {
  const done = workspace.pendingDone;
  return queueWrite('review-done', 'set_review_done', { id: workspace.id, done }, progress => {
    if (progress) workspace.progress = progress;
    if (workspace.pendingDone === done) delete workspace.pendingDone;
  });
}

function queueDraft(draft) {
  if (state.discarding.has(draft.id)) return state.writeQueue;
  return queueWrite(draft.id, 'save_draft',
    { id: draft.id, snapshot: draft.snapshot, anchor: draft.anchor, body: draft.body,
      ready: draft.ready !== false, editBody: draft.edit_body ?? null });
}

function showReviewDraft() {
  const workspace = state.current;
  find('review-event').value = workspace.review.event;
  find('review-note').value = workspace.review.body;
  find('review-auto-done').checked = workspace.autoDone ?? workspace.progress?.auto_done ?? true;
  const groups = new Map();
  for (const draft of workspace.drafts) {
    if (!draft.body.trim()) continue;
    const path = draft.anchor.path;
    if (!groups.has(path)) groups.set(path, []);
    groups.get(path).push(draft);
  }
  const comments = find('review-comments');
  comments.replaceChildren();
  const replies = (workspace.replies || []).filter(reply => reply.body.trim() || reply.marker);
  const resolutions = workspace.thread_resolutions || [];
  if (!groups.size && !replies.length && !resolutions.length) comments.append(el('p', 'muted', 'No draft comments in this review.'));
  for (const [path, drafts] of groups) {
    const section = el('section', 'review-comment-file');
    section.append(el('h4', 'mono', path));
    const list = el('ul');
    const index = workspace.snapshot.files.findIndex(file => file.path === path);
    for (const draft of drafts) {
      const item = el('li');
      const earlier = draft.snapshot !== workspace.id ? ' · Earlier revision' : '';
      const side = draft.anchor.side === 'LEFT' ? 'Old' : 'New';
      const details = draft.anchor.line === 0 ? `Entire file${earlier}`
        : `${side} ${draft.anchor.start_line ? 'lines' : 'line'} ${anchorLabel(draft.anchor)}${earlier}`;
      const jump = button('', 'review-comment-link', () => {
        find('review-options').close();
        requestAnimationFrame(() => { if (state.current === workspace) jumpToDraft(index, draft); });
      });
      jump.disabled = index < 0;
      jump.setAttribute('aria-label', `Jump to ${path}, ${details}`);
      jump.append(el('span', 'mono', unfinishedDraft(draft) ? `${details} · Editing` : details),
        el('span', 'comment-preview', draft.edit_body ?? draft.body));
      item.append(jump);
      list.append(item);
    }
    section.append(list);
    comments.append(section);
  }
  if (replies.length) {
    const section = el('section', 'review-comment-file');
    section.append(el('h4', '', 'Thread replies'));
    const list = el('ul');
    const roots = new Map((workspace.threads?.comments || []).map(comment => [comment.id, comment]));
    for (const reply of replies) {
      const item = el('li');
      const root = roots.get(reply.thread);
      const label = root ? `${root.path}${root.line ? `:${root.line}` : ''}` : `Thread ${reply.thread}`;
      const jump = button('', 'review-comment-link', () => {
        find('review-options').close();
        showReviewThreads(reply.thread);
      });
      jump.setAttribute('aria-label', `Open thread reply for ${label}`);
      jump.append(el('span', 'mono', label), el('span', 'comment-preview', reply.body));
      item.append(jump);
      list.append(item);
    }
    section.append(list);
    comments.append(section);
  }
  if (resolutions.length) {
    const section = el('section', 'review-comment-file');
    section.append(el('h4', '', 'Thread status changes'));
    const list = el('ul');
    const { paths } = indexThreads(workspace.threads);
    for (const { thread, resolved } of resolutions) {
      const item = el('li');
      const path = paths.get(thread) || `Thread ${thread}`;
      const jump = button('', 'review-comment-link', () => {
        find('review-options').close();
        showReviewThreads(thread);
      });
      jump.append(el('span', 'mono', path), el('span', 'comment-preview', resolved ? 'Resolve thread' : 'Reopen thread'));
      item.append(jump);
      list.append(item);
    }
    section.append(list);
    comments.append(section);
  }
  refreshControls();
  find('review-options').showModal();
}

function changeReviewOptions() {
  if (state.current.pending || state.busy) return;
  const event = reviewingOwnPull(state.current) ? 'COMMENT' : find('review-event').value;
  state.current.review = { event, body: find('review-note').value };
  state.current.autoDone = find('review-auto-done').checked;
  void queueReview(state.current);
}

find('review-event').addEventListener('change', changeReviewOptions);
find('review-note').addEventListener('input', changeReviewOptions);
find('review-auto-done').addEventListener('change', changeReviewOptions);
find('review-options').querySelector('form').addEventListener('submit', async event => {
  event.preventDefault();
  if (state.busy || state.current?.pending) return;
  const workspace = state.current;
  const submit = find('review-summary-done');
  submit.disabled = true;
  changeReviewOptions();
  queueReview(workspace, true);
  await flushWrites();
  submit.disabled = false;
  if (!state.saveErrors.has('review') && state.current === workspace) find('review-options').close();
});
find('review-options').addEventListener('close', () => void flushWrites());

function draftId() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, value => value.toString(16).padStart(2, '0')).join('');
  return hex.replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, '$1-$2-$3-$4-$5');
}

function samePoint(a, b) {
  return a.path === b.path && a.hunk === b.hunk && a.side === b.side && a.line === b.line;
}

function setRange(pick, point) {
  const anchor = rangeAnchor(pick.point, point);
  if (!anchor) {
    state.banner = { text: 'Select both ends on the same side of one diff hunk.', tone: 'warning' };
    render(true);
    return;
  }
  if (pick.stale && !anchor.start_line) return;
  placeDraft(anchor, pick.draft, point);
}

function placeDraft(anchor, id, point) {
  const workspace = state.current;
  if (state.comparison) {
    const file = state.comparison.files.find(item => item.path === anchor.path);
    const mapped = file && translateAnchor(comparisonMapping(file).toFull, anchor);
    if (!mapped) {
      state.banner = { text: 'Select lines that map to one hunk in Full PR, or open Full PR to comment there.', tone: 'warning' };
      render(true);
      return;
    }
    anchor = mapped.anchor;
  }
  const focusedId = document.activeElement?.dataset.draft;
  const previousDraft = focusedId && workspace.drafts.find(item => item.id === focusedId);
  let draft = id ? state.current.drafts.find(item => item.id === id)
    : state.current.drafts.find(item => item.snapshot === state.current.id && anchorsMatch(item.anchor, anchor));
  if (draft && (state.discarding.has(draft.id) || Boolean(draft.anchor.line) !== Boolean(anchor.line))) return;
  const previousPath = draft?.anchor.path;
  if (!draft) {
    draft = { id: draftId(), snapshot: state.current.id, anchor, body: '', ready: false };
    state.current.drafts.push(draft);
  } else if (id) {
    draft.snapshot = state.current.id;
    draft.anchor = anchor;
    if (draft.body) void queueDraft(draft);
  }
  state.lastLine = point ? { point, draft: draft.id } : null;
  state.attaching = state.rangePick = null;
  render(true, { paths: previousPath ? [previousPath, anchor.path] : [anchor.path] });
  const card = draftCard(draft.id);
  (draftInput(draft.id) || card)?.focus({ preventScroll: true });
  if (previousDraft && previousDraft !== draft) scheduleEmptyDiscard(workspace, previousDraft);
  if (card) {
    const scroll = find('diff-scroll');
    const viewport = scroll.getBoundingClientRect();
    const bounds = card.getBoundingClientRect();
    if (bounds.bottom > viewport.bottom) scroll.scrollTop += bounds.bottom - viewport.bottom + 8;
    else if (bounds.top < viewport.top + 40) scroll.scrollTop += bounds.top - viewport.top - 45;
  }
}

function clickLine(point, shift) {
  if (state.current.pending || state.busy) return;
  if (state.rangePick) {
    setRange(state.rangePick, point);
    return;
  }
  if (state.attaching) {
    const draft = state.current.drafts.find(item => item.id === state.attaching);
    if (draft?.anchor.line === 0) return;
    if (draft?.anchor.start_line) {
      state.rangePick = { point, draft: draft.id, stale: true };
      render(true);
      return;
    }
  }
  if (shift && state.lastLine && !state.attaching) {
    setRange(state.lastLine, point);
    return;
  }
  const { path, side, line } = point;
  placeDraft({ path, side, line }, state.attaching, point);
}

const confirmation = find('confirmation');
let pendingConfirmation = null;

function finishConfirmation(accepted) {
  const resolve = pendingConfirmation;
  if (!resolve) return;
  pendingConfirmation = null;
  if (confirmation.open) confirmation.close();
  resolve(accepted);
}

find('confirmation-cancel').addEventListener('click', () => finishConfirmation(false));
find('confirmation-accept').addEventListener('click', () => finishConfirmation(true));
confirmation.addEventListener('cancel', event => {
  event.preventDefault();
  finishConfirmation(false);
});
confirmation.addEventListener('close', () => {
  if (!confirmation.open) finishConfirmation(false);
});

function confirmAction(title, description, action) {
  if (pendingConfirmation || confirmation.open) return Promise.resolve(false);
  find('confirmation-title').textContent = title;
  find('confirmation-text').textContent = description;
  find('confirmation-accept').textContent = action;
  return new Promise(resolve => {
    pendingConfirmation = resolve;
    confirmation.showModal();
    find('confirmation-cancel').focus({ preventScroll: true });
  });
}

const emptyDrafts = new Map();
let pointerHeld = false;
let discardTimer = null;

function flushEmptyDrafts() {
  discardTimer = null;
  if (pointerHeld) return;
  for (const [id, { workspace, draft }] of emptyDrafts) {
    emptyDrafts.delete(id);
    if (state.current !== workspace || draft.body.trim() || !workspace.drafts.includes(draft)) continue;
    const editor = draftInput(id)?.closest('.draft-card');
    if (editor?.contains(document.activeElement)) continue;
    void discardDraft(draft, false, true);
  }
}

function queueEmptyDiscardCheck() {
  if (emptyDrafts.size && !pointerHeld && discardTimer === null) {
    // Wait for the click that moved focus before changing the diff's height.
    discardTimer = setTimeout(flushEmptyDrafts, 0);
  }
}

function scheduleEmptyDiscard(workspace, draft) {
  if (draft.body.trim() || state.discarding.has(draft.id)) return;
  emptyDrafts.set(draft.id, { workspace, draft });
  queueEmptyDiscardCheck();
}

document.addEventListener('pointerdown', event => {
  if (event.isPrimary) pointerHeld = true;
}, true);
for (const type of ['pointerup', 'pointercancel']) {
  window.addEventListener(type, event => {
    if (!event.isPrimary) return;
    pointerHeld = false;
    queueEmptyDiscardCheck();
  }, true);
}
window.addEventListener('blur', () => {
  pointerHeld = false;
  queueEmptyDiscardCheck();
});

async function discardDraft(draft, confirmDiscard, automatic = false) {
  if (state.busy || state.current.pending || state.discarding.has(draft.id)) return;
  const workspace = state.current;
  if (confirmDiscard && !await confirmAction('Delete comment?', 'This comment will be removed from the review draft.', 'Delete comment')) return;
  if (state.current !== workspace || state.busy || workspace.pending || state.discarding.has(draft.id)) return;
  state.discarding.add(draft.id);
  if (state.view === 'review') {
    if (automatic) {
      const input = draftInput(draft.id);
      if (input) {
        input.readOnly = true;
        const button = input.closest('.draft-card')?.querySelector('.draft-cancel');
        if (button) button.disabled = true;
      }
      refreshControls();
    } else render(true, { paths: [draft.anchor.path] });
  }
  queueWrite(draft.id, 'delete_draft', { snapshot: workspace.id, id: draft.id }, () => {
    workspace.drafts = workspace.drafts.filter(item => item.id !== draft.id);
    if (state.attaching === draft.id) state.attaching = null;
    if (state.lastLine?.draft === draft.id) state.lastLine = null;
    if (state.rangePick?.draft === draft.id) state.rangePick = null;
    if (!automatic) announce(confirmDiscard ? 'Comment deleted.' : 'Comment canceled.');
  }, error => {
    state.discarding.delete(draft.id);
    if (error) state.banner = { text: error, tone: 'error' };
    if (state.current === workspace && state.view === 'review') render(true, { paths: [draft.anchor.path] });
  });
  await flushWrites();

}

async function publishReview(unlock = false) {
  if (state.busy || state.replyPublishing.size) return;
  if (!unlock && !state.current.pending && ((!state.current.review.body.trim()
    && !threadChangesOnly(state.current)) || state.current.drafts.some(unfinishedDraft))) return;
  if (unlock && !await confirmAction('Unlock drafts?', 'If the submission appeared on GitHub, choose Cancel and use Check GitHub.', 'Unlock drafts')) return;
  state.busy = true;
  state.banner = null;
  const id = state.current.id;
  render(true, { diff: true });
  let next = null;
  try {
    await saveReadingPosition();
    await flushWrites();
    if (state.saveErrors.size) throw new Error([...state.saveErrors.values()][0]);
    const outcome = await invoke(unlock ? 'unlock_drafts' : 'publish', { id });
    if (outcome.status === 'updated') {
      next = outcome.workspace;
      state.banner = { text: 'The PR changed while you were reviewing. Check the refreshed diff before publishing.', tone: 'warning' };
    } else if (outcome.status === 'published' || outcome.status === 'partial') {
      const replies = outcome.replies_sent || 0;
      const synced = outcome.thread_changes_sent || 0;
      const savedReplies = outcome.replies_remaining || 0;
      const savedChanges = outcome.thread_changes_remaining || 0;
      const notices = [
        outcome.url && 'Review published.',
        replies && `${replies} thread repl${replies === 1 ? 'y' : 'ies'} published.`,
        synced && `${synced} thread status change${synced === 1 ? '' : 's'} synced.`,
        savedReplies && `${savedReplies} thread repl${savedReplies === 1 ? 'y remains' : 'ies remain'} saved.`,
        savedChanges && `${savedChanges} thread status change${savedChanges === 1 ? ' remains' : 's remain'} saved.`,
        outcome.message,
      ].filter(Boolean);
      state.banner = {
        text: notices.join(' '), tone: outcome.status === 'partial' ? 'warning' : 'success',
        url: outcome.url, remainingReplies: savedReplies > 0,
      };
    } else if (outcome.status === 'uncertain') {
      state.banner = { text: outcome.message, tone: 'warning' };
    } else {
      state.banner = { text: 'Drafts unlocked. Publish when you’re ready.', tone: 'success' };
    }
  } catch (error) {
    state.banner = { text: message(error), tone: 'error' };
  } finally {
    try {
      state.current = next || await invoke('workspace', { id });
      state.current.review ??= { event: 'COMMENT', body: '' };
      state.current.viewed ??= [];
    } catch (error) {
      state.banner ||= { text: message(error), tone: 'error' };
    }
    state.busy = false;
    if (next) {
      diffSearch.reset();
      state.comparison = state.comparisonRequest = state.fullView = null;
      state.attaching = state.lastLine = state.rangePick = null;
      applyResume(state.current);
      void prepareRustHints(state.current, false);
    }
    render(!next, { diff: true, tree: true });
  }
}

async function refreshReview() {
  if (state.busy || state.current?.pending) return;
  if (!navigator.onLine) {
    state.banner = { text: 'Connect to GitHub to refresh this PR.', tone: 'warning' };
    render(true);
    return;
  }
  const id = state.current.id;
  state.busy = state.refreshing = true;
  state.banner = null;
  render(true, { diff: true });
  try {
    await saveReadingPosition();
    await flushWrites();
    if (state.saveErrors.size) throw new Error('Retry the draft save before refreshing.');
    const workspace = await invoke('refresh_download', { id });
    let text;
    if (workspace.id === id) {
      state.current = workspace;
      text = 'The downloaded diff is up to date.';
    } else {
      activate(workspace);
      text = 'Downloaded the latest revision.';
    }
    const threadsRefreshed = !workspace.threads || await syncReviewThreads(workspace);
    state.banner = threadsRefreshed
      ? { text, tone: 'success' }
      : { text: `${text} Could not refresh review threads. ${state.threadErrors.get(workspace.id) || 'Connect to GitHub to try again.'}`, tone: 'warning' };
  } catch (error) {
    state.banner = { text: message(error), tone: 'error' };
  } finally {
    state.busy = state.refreshing = false;
    render(true, { diff: true, tree: true });
  }
}

const threadsDialog = find('review-threads');
const threadIndexes = new WeakMap();
const emptyThreads = { groups: new Map(), anchors: new Map(), fileAnchors: new Map(), paths: new Map(), byFile: new Map() };

function threadsMatchRevision(workspace) {
  const cache = workspace.threads;
  return cache?.head === workspace.snapshot.head && cache?.base === workspace.snapshot.base;
}

function indexThreads(cache) {
  if (!cache) return emptyThreads;
  const saved = threadIndexes.get(cache);
  if (saved) return saved;
  const groups = new Map();
  const anchors = new Map();
  const fileAnchors = new Map();
  for (const comment of cache.comments) {
    const root = comment.in_reply_to_id ?? comment.id;
    if (!groups.has(root)) groups.set(root, []);
    groups.get(root).push(comment);
    if (comment.in_reply_to_id != null) continue;
    if (comment.subject_type === 'file') {
      if (!fileAnchors.has(comment.path)) fileAnchors.set(comment.path, []);
      fileAnchors.get(comment.path).push(root);
    } else if (comment.line != null) {
      const key = lineKey(comment.path, comment.side || 'RIGHT', comment.line);
      if (!anchors.has(key)) anchors.set(key, []);
      anchors.get(key).push(root);
    }
  }
  const paths = new Map();
  const byFile = new Map();
  for (const [id, comments] of groups) {
    const path = (comments.find(comment => comment.id === id) || comments[0]).path;
    paths.set(id, path);
    byFile.set(path, (byFile.get(path) || 0) + 1);
  }
  const index = { groups, anchors, fileAnchors, paths, byFile };
  threadIndexes.set(cache, index);
  return index;
}

function threadsAt(cell, workspace, split) {
  if (!threadsMatchRevision(workspace)) return [];
  const { anchors } = indexThreads(workspace.threads);
  const direct = anchors.get(cell.dataset.diffLine) || [];
  const before = !split && anchors.get(cell.dataset.beforeContext);
  return before ? [...direct, ...before] : direct;
}

function updateThreadMarker(cell, workspace, split) {
  const sign = cell.querySelector('.sign');
  const ids = threadsAt(cell, workspace, split);
  let mark = sign.querySelector('button');
  if (!ids.length) {
    mark?.remove();
    sign.setAttribute('aria-hidden', 'true');
    return;
  }
  if (!mark) {
    mark = button('', 'line-thread-marker', () => toggleInlineThreads(cell, mark));
    mark.append(el('span', 'comment-symbol'));
    mark.firstChild.setAttribute('aria-hidden', 'true');
    mark.setAttribute('aria-expanded', 'false');
    sign.append(mark);
  }
  const [, side, line] = JSON.parse(cell.dataset.diffLine);
  const label = ids.length === 1 ? 'Review thread' : `${ids.length} review threads`;
  mark.setAttribute('aria-label', `${label} on ${side === 'LEFT' ? 'old' : 'new'} line ${line}`);
  mark.title = label;
  sign.removeAttribute('aria-hidden');
}

function fileThreadsAt(path, workspace) {
  return threadsMatchRevision(workspace) ? indexThreads(workspace.threads).fileAnchors.get(path) || [] : [];
}

function updateFileThreadMarker(marker, workspace) {
  const path = marker.dataset.fileThreadPath;
  const count = fileThreadsAt(path, workspace).length;
  marker.hidden = !count;
  marker.setAttribute('aria-label', `File review threads for ${path}`);
  marker.title = `${count} file review thread${count === 1 ? '' : 's'}`;
  marker.lastChild.textContent = count;
  marker.lastChild.setAttribute('aria-hidden', 'true');
}

function refreshThreadMarkers(workspace) {
  if (state.comparison) return;
  if (state.current !== workspace || state.view !== 'review') return;
  const scroll = find('diff-scroll');
  for (const cell of scroll?.querySelectorAll('[data-diff-line]') || []) {
    updateThreadMarker(cell, workspace, state.diffMode === 'split');
  }
  for (const marker of scroll?.querySelectorAll('.file-thread-marker') || []) {
    updateFileThreadMarker(marker, workspace);
  }
}

function closeInlineThreads(restoreFocus = false) {
  const panel = state.inlineThreads;
  if (!panel) return;
  state.inlineThreads = null;
  const scroll = panel.group.closest('.diff-scroll');
  const bounds = panel.element.getBoundingClientRect();
  const above = scroll && bounds.bottom <= scroll.getBoundingClientRect().top;
  panel.element.remove();
  panel.marker.setAttribute('aria-expanded', 'false');
  panel.marker.removeAttribute('aria-controls');
  delete panel.group.dataset.threadOpen;
  if (above) scroll.scrollTop -= bounds.height;
  if (restoreFocus && panel.marker.isConnected) panel.marker.focus({ preventScroll: true });
  if (!panel.filePath) scroll?.diffWindow?.release(panel.group);
}

function toggleInlineThreads(cell, marker) {
  const group = cell.closest('.diff-row-group');
  const row = cell.closest('.diff-row');
  const side = cell.classList.contains('left-side') ? 'left-side' : 'right-side';
  toggleThreadPanel(marker, group, row, `inline-review-threads ${side}`, { cell });
}

function toggleFileThreads(section, marker) {
  toggleThreadPanel(marker, section, section.querySelector('.diff-file-head'), 'file-review-threads', {
    filePath: marker.dataset.fileThreadPath,
  });
}

function toggleThreadPanel(marker, group, after, className, target) {
  const wasOpen = state.inlineThreads?.marker === marker;
  closeInlineThreads(wasOpen);
  if (wasOpen) return;
  const element = el('section', className);
  element.id = 'inline-review-threads';
  element.setAttribute('aria-label', target.filePath ? 'File review threads' : 'Inline review threads');
  if (!target.filePath) group.dataset.threadOpen = 'true';
  after.after(element);
  marker.setAttribute('aria-expanded', 'true');
  marker.setAttribute('aria-controls', element.id);
  state.inlineThreads = { ...target, element, marker, group };
  drawInlineThreads();
  const body = element.firstElementChild;
  const scroll = group.closest('.diff-scroll');
  if (body && body.getBoundingClientRect().top + 90 > scroll.getBoundingClientRect().bottom) {
    scrollToDiffElement(target.cell || group, false);
  }
}

function revealFileThread(index, thread) {
  const file = find(`file-${index}`);
  const marker = file?.querySelector('.file-thread-marker');
  if (!marker || marker.hidden || !fileThreadsAt(marker.dataset.fileThreadPath, state.current).includes(thread)) return false;
  jumpToFile(index);
  if (state.inlineThreads?.marker !== marker) toggleFileThreads(file, marker);
  state.inlineThreads?.element.querySelector(`[data-thread="${thread}"] summary`)?.focus({ preventScroll: true });
  return true;
}

function redrawThreadEditors(container, content) {
  const input = document.activeElement;
  const focused = container.contains(input) ? input.dataset.reply : undefined;
  const selection = focused ? [input.selectionStart, input.selectionEnd] : [];
  container.replaceChildren(content);
  if (focused) {
    const editor = container.querySelector(`[data-reply="${CSS.escape(focused)}"]`);
    editor?.focus({ preventScroll: true });
    editor?.setSelectionRange(...selection);
  }
}

function drawInlineThreads() {
  const panel = state.inlineThreads;
  const workspace = state.current;
  if (!panel || !workspace) return;
  const ids = panel.filePath ? fileThreadsAt(panel.filePath, workspace)
    : threadsAt(panel.cell, workspace, state.diffMode === 'split');
  if (!ids.length) {
    closeInlineThreads();
    return;
  }
  const body = el('div', 'inline-thread-body');
  const header = el('div', 'inline-thread-heading');
  const label = panel.filePath ? 'File review threads' : ids.length === 1 ? 'Review thread' : 'Review threads';
  header.append(el('strong', '', label),
    button('Close', 'text-button', () => closeInlineThreads(true)));
  body.append(header);
  const error = state.threadErrors.get(workspace.id);
  if (error) body.append(el('p', 'error-text', error));
  const { groups } = indexThreads(workspace.threads);
  for (const id of ids) {
    body.append(renderReviewThread(workspace, id, groups.get(id), {
      inline: true, open: true, reply: workspace.replies?.find(reply => reply.thread === id),
    }));
  }
  redrawThreadEditors(panel.element, body);
}

function queueThreadResolution(workspace, thread, resolved) {
  workspace.resolutionEdits ??= new Map();
  workspace.resolutionEdits.set(thread, resolved);
  queueWrite(`resolution:${thread}`, 'save_thread_resolution', { id: workspace.id, thread, resolved }, () => {
    if (workspace.resolutionEdits.get(thread) === resolved) workspace.resolutionEdits.delete(thread);
  });
}

function cachedThreadResolution(workspace, thread) {
  return workspace.threads?.unresolved == null ? null : !workspace.threads.unresolved.includes(thread);
}

function threadResolutionControls(workspace, thread) {
  const baseline = cachedThreadResolution(workspace, thread);
  if (baseline == null) return [];
  const status = el('span', 'thread-resolution-status muted');
  const pending = () => workspace.thread_resolutions?.find(change => change.thread === thread);
  const action = button('', 'small-button', () => {
    if (state.busy || workspace.pending) return;
    const resolved = pending() ? baseline : !baseline;
    workspace.thread_resolutions = (workspace.thread_resolutions || []).filter(change => change.thread !== thread);
    if (resolved !== baseline) workspace.thread_resolutions.push({ thread, resolved });
    queueThreadResolution(workspace, thread, resolved);
    update();
  });
  const update = () => {
    const change = pending();
    action.textContent = change ? 'Undo status change' : baseline ? 'Reopen thread' : 'Resolve thread';
    status.textContent = change ? (change.resolved ? 'Resolve queued' : 'Reopen queued')
      : baseline ? 'Resolved' : 'Open';
    action.disabled = state.busy || workspace.pending;
  };
  update();
  return [action, status];
}

function queueReply(workspace, reply) {
  return queueWrite(`reply:${reply.thread}`, 'save_thread_reply',
    { id: workspace.id, thread: reply.thread, body: reply.body });
}

function showReviewThreads(thread) {
  if (!state.current) return;
  closeInlineThreads();
  drawReviewThreads();
  threadsDialog.showModal();
  if (typeof thread === 'number') {
    const target = threadsDialog.querySelector(`[data-thread="${thread}"]`);
    if (target) {
      target.open = true;
      target.scrollIntoView({ block: 'nearest' });
      target.querySelector('summary')?.focus({ preventScroll: true });
    }
  }
}

function drawReviewThreads() {
  const workspace = state.current;
  if (!workspace) return;
  const list = find('review-thread-list');
  const open = new Set([...list.querySelectorAll('details[open]')].map(item => item.dataset.thread));
  const syncing = state.threadRequests.has(workspace.id);
  const cache = workspace.threads;
  const sync = find('sync-review-threads');
  sync.disabled = syncing || !navigator.onLine || state.replyPublishing.size > 0;
  sync.textContent = syncing ? 'Downloading…' : cache ? 'Refresh threads' : 'Download threads';
  find('review-threads-status').textContent = state.threadErrors.get(workspace.id)
    || (cache ? threadsMatchRevision(workspace) ? 'Downloaded for offline reading.' : 'Cached from a different revision.'
      : 'Connect to GitHub to download review threads.');
  const groups = new Map(indexThreads(cache).groups);
  const replies = new Map((workspace.replies || []).map(reply => [reply.thread, reply]));
  for (const id of replies.keys()) if (!groups.has(id)) groups.set(id, []);
  const content = document.createDocumentFragment();
  if (!groups.size && cache) content.append(el('p', 'muted', 'No review threads.'));
  for (const [id, comments] of groups) {
    const reply = replies.get(id);
    content.append(renderReviewThread(workspace, id, comments, {
      open: open.has(String(id)) || Boolean(reply) || groups.size === 1, reply,
    }));
  }
  redrawThreadEditors(list, content);
}

function renderReviewThread(workspace, id, comments, { inline, open, reply }) {
  const root = comments.find(comment => comment.id === id);
  const first = root || comments[0];
  const details = el('details', 'review-thread');
  details.dataset.thread = id;
  details.open = open;
  const count = `${comments.length} comment${comments.length === 1 ? '' : 's'}`;
  const number = first?.line || first?.original_line;
  details.append(el('summary', 'mono', inline ? count : first
    ? `${first.path}${number ? `:${number}` : ''}${first.subject_type === 'file' ? ' · Entire file' : ''} · ${count}`
    : 'Reply draft for a thread missing from the cache'));
  const actions = el('div', 'thread-actions');
  const index = !inline && workspace.snapshot.files.findIndex(file => file.path === first?.path);
  if (!inline && index >= 0) actions.append(button('Jump to diff', 'small-button', () => {
    threadsDialog.close();
    requestAnimationFrame(() => {
      if (state.current !== workspace) return;
      if (state.comparison) showComparison(null);
      if (first.subject_type === 'file' && revealFileThread(index, id)) return;
      const side = first.side || 'RIGHT';
      const number = threadsMatchRevision(workspace) && first.line;
      if (!number || !revealDiffMatch({ index, side, number, key: lineKey(first.path, side, number) })) jumpToFile(index);
    });
  }));
  if (root) actions.append(...threadResolutionControls(workspace, id));
  actions.append(button('Open on GitHub ↗', 'small-button', () => openUrl(`${pullUrl(workspace)}#discussion_r${id}`)));
  details.append(actions);
  for (const comment of comments) {
    const item = el('article', 'thread-comment');
    item.append(el('strong', '', comment.user?.login || 'GitHub user'),
      el('p', '', comment.body.replace(/\s*<!-- maeppchen-(?:reply|file):[0-9a-f-]+ -->\s*$/i, '')));
    details.append(item);
  }
  if (root || reply) details.append(threadReplyEditor(workspace, id, reply, Boolean(root)));
  return details;
}

function redrawThreadViews() {
  if (threadsDialog.open) drawReviewThreads();
  drawInlineThreads();
}

function threadReplyEditor(workspace, thread, existing, hasRoot) {
  const editor = el('div', 'thread-reply');
  const reply = existing || { thread, body: '', marker: null };
  const input = el('textarea', 'comment-input');
  input.rows = 2;
  input.maxLength = 65_400;
  input.placeholder = 'Draft a reply…';
  input.dataset.reply = thread;
  input.setAttribute('aria-label', `Draft reply to thread ${thread}`);
  input.value = reply.body;
  const busy = state.busy || state.replyPublishing.size > 0;
  input.readOnly = busy || Boolean(reply.marker);
  const send = button(reply.marker ? 'Check reply delivery' : 'Publish reply', 'small-button', () =>
    publishThreadReply(workspace, thread));
  const updateButton = () => {
    send.disabled = busy || !navigator.onLine || (!reply.marker && (!hasRoot || !reply.body.trim()));
  };
  updateButton();
  input.addEventListener('input', () => {
    workspace.replies ??= [];
    if (!workspace.replies.includes(reply)) workspace.replies.push(reply);
    reply.body = input.value;
    const path = indexThreads(workspace.threads).paths.get(thread);
    if (path) refreshFileCommentMark(path);
    void queueReply(workspace, reply);
    updateButton();
  });
  const actions = el('div', 'thread-actions');
  actions.append(send);
  if (reply.marker) {
    const unlock = button('Unlock reply…', 'quiet', async () => {
      if (await confirmAction('Unlock reply?', 'If the reply is already on GitHub, keep it locked and check delivery.', 'Unlock reply')) {
        void publishThreadReply(workspace, thread, true);
      }
    });
    unlock.disabled = busy || !navigator.onLine;
    actions.append(unlock);
  }
  editor.append(input, actions);
  return editor;
}

async function syncReviewThreads(workspace) {
  if (!navigator.onLine) return false;
  const pending = state.threadRequests.get(workspace.id);
  if (pending) return pending.then(() => true, () => false);
  const request = invoke('sync_review_threads', { id: workspace.id });
  state.threadRequests.set(workspace.id, request);
  state.threadErrors.delete(workspace.id);
  if (threadsDialog.open && state.current === workspace) drawReviewThreads();
  try {
    const result = await request;
    workspace.threads = result.threads;
    mentionLookups.delete(workspace);
    if (state.current?.id === workspace.id) {
      state.current.threads = result.threads;
      mentionLookups.delete(state.current);
      refreshThreadMarkers(state.current);
      refreshFileThreadMarks(state.current);
    }
    return true;
  } catch (error) {
    state.threadErrors.set(workspace.id, message(error));
    return false;
  } finally {
    state.threadRequests.delete(workspace.id);
    if (state.current?.id === workspace.id) redrawThreadViews();
    if (offlinePanel?.workspace === workspace && !state.extraDownloads.get(workspace.id)?.pending) void inspectOfflineReadiness(offlinePanel);
    if (state.view === 'library' && !state.opening && !state.loading) await refreshLibraryStatus();
  }
}

function needsThreadsSync(workspace) {
  return !workspace.threads || Boolean(state.settings?.github && workspace.threads.unresolved == null);
}

async function publishThreadReply(workspace, thread, unlock = false) {
  if (state.busy || state.replyPublishing.size) return;
  state.replyPublishing.add(thread);
  refreshControls();
  redrawThreadViews();
  let result;
  try {
    await flushWrites();
    if (state.saveErrors.has(`reply:${thread}`)) throw new Error('Retry saving the reply before publishing.');
    result = await invoke('publish_thread_reply', { id: workspace.id, thread, unlock });
    state.threadErrors.delete(workspace.id);
  } catch (error) {
    state.threadErrors.set(workspace.id, message(error));
    if (!state.saveErrors.has(`reply:${thread}`)) result = await invoke('workspace', { id: workspace.id }).catch(() => null);
  } finally {
    if (result) {
      workspace.threads = result.threads;
      workspace.replies = result.replies;
      const path = indexThreads(workspace.threads).paths.get(thread);
      if (state.current === workspace && path) refreshFileCommentMark(path);
    }
    state.replyPublishing.delete(thread);
    refreshControls();
    if (state.current === workspace) redrawThreadViews();
  }
}

async function refreshLibraryStatus() {
  const revision = state.revision;
  await loadLibrary();
  if (state.view === 'library' && state.revision === revision) render();
}

function prepareRustHints(workspace, allowDownload) {
  if (!allowDownload && state.settings?.macos === false) return;
  if (!workspace.snapshot.files.some(file => file.path.endsWith('.rs') && file.status !== 'removed')) return;
  const previous = state.rustStatus.get(workspace.id);
  if (previous?.pending) {
    if (allowDownload && !previous.allowDownload) return previous.promise.then(() => prepareRustHints(workspace, true));
    return previous.promise;
  }
  const status = { ...previous, pending: true, allowDownload, error: '' };
  state.rustStatus.set(workspace.id, status);
  status.promise = (async () => {
    try {
      status.ready = await invoke('prepare_rust_hover', { id: workspace.id, allowDownload });
      if (status.ready && allowDownload && !status.complete) {
        await invoke('prepare_rust_dependencies', { id: workspace.id });
        status.complete = true;
      }
    } catch (error) {
      status.error = message(error);
    } finally {
      status.pending = false;
      if (state.view === 'library' && !state.opening && !state.loading) await refreshLibraryStatus();
      if (offlinePanel?.workspace === workspace && !state.extraDownloads.get(workspace.id)?.pending) void inspectOfflineReadiness(offlinePanel);
    }
  })();
  return status.promise;
}

function extraCheckbox(key, selected, disabled, onChange) {
  const label = el('label', 'check-label extra-check');
  const input = el('input');
  input.type = 'checkbox';
  const unsupported = key === 'rust' && state.settings?.macos === false;
  if (unsupported) selected.delete(key);
  input.checked = selected.has(key);
  input.disabled = disabled || unsupported;
  input.addEventListener('change', () => {
    if (input.checked) selected.add(key);
    else selected.delete(key);
    onChange?.();
  });
  const text = key === 'outline' ? 'Generate AI outline and file teasers' : extraLabels[key];
  const copy = el('span', 'extra-check-copy');
  const description = unsupported ? 'Requires the macOS sandbox.' : extraDescriptions[key];
  copy.append(el('span', 'extra-check-title', text), ' ', el('span', 'extra-check-description', description));
  label.append(input, copy);
  return label;
}

async function downloadExtras(workspace, selected, report) {
  const { id } = workspace;
  if (state.extraDownloads.get(id)?.pending || !navigator.onLine) return;
  const download = { pending: true, error: '' };
  state.extraDownloads.set(id, download);
  const panel = offlinePanel?.workspace.id === id ? offlinePanel : null;
  if (panel) drawOfflineReadiness(panel);
  if (state.current?.id === id && !state.loading) render(true);

  const rememberComparisons = bases => {
    for (const item of new Set([workspace, state.current])) {
      if (item?.id === id) item.cached_comparisons = [...new Set([...(item.cached_comparisons || []), ...bases])];
    }
  };
  const rust = selected.has('rust') ? prepareRustHints(workspace, true) : null;
  const history = selected.has('history') ? invoke('cache_comparison_history', { id }) : null;
  const threads = selected.has('threads') ? syncReviewThreads(workspace) : null;
  const jobs = {
    rust: async () => {
      await rust;
      return state.rustStatus.get(id)?.error;
    },
    history: () => history,
    threads: async () => {
      await threads;
      return state.threadErrors.get(id);
    },
    mentions: async () => {
      if (threads) await threads;
      const active = state.current?.id === id ? state.current : workspace;
      await lookupMentions(active, true, true).done;
    },
    outline: async () => {
      await generate(id);
      return state.summaryErrors.get(id);
    },
    context: async () => {
      if (rust) await rust;
      const before = report && !rust ? report : await invoke('offline_readiness', { id });
      if (!before.missing_context.length) return;
      await invoke('cache_offline_context', { id, paths: before.missing_context });
      const after = await invoke('offline_readiness', { id });
      if (after.missing_context.length) return `${after.missing_context.length} files could not be cached.`;
    },
    checkpoint: async () => {
      if (history) await history.catch(() => {});
      const base = workspace.last_reviewed_head;
      if (!base || workspace.cached_comparisons?.includes(base)) return;
      const result = await invoke('load_comparison', { id, base, allowDownload: true });
      rememberComparisons([result.base]);
    },
  };
  const results = await Promise.all([...selected].map(async key => {
    try {
      const error = await jobs[key]();
      return error ? `${extraLabels[key]}: ${error}` : '';
    } catch (error) {
      return `${extraLabels[key]}: ${message(error)}`;
    }
  }));
  download.pending = false;
  download.error = results.filter(Boolean).join(' ');
  if (state.extraDownloads.get(id) !== download) return;
  if (state.current?.id === id) {
    announce(download.error || 'Selected extras are ready offline.');
    render(true);
  }
  if (offlinePanel?.workspace.id === id) {
    offlinePanel.selected.clear();
    await inspectOfflineReadiness(offlinePanel);
  }
}

let offlinePanel = null;

function showOfflineReadiness() {
  const workspace = state.current;
  offlinePanel = { workspace, report: null, selected: new Set() };
  find('offline-readiness').showModal();
  drawOfflineReadiness(offlinePanel);
  void inspectOfflineReadiness(offlinePanel);
}

async function inspectOfflineReadiness(panel) {
  const request = invoke('offline_readiness', { id: panel.workspace.id });
  panel.request = request;
  try {
    const report = await request;
    if (offlinePanel === panel && panel.request === request) {
      panel.report = report;
      panel.error = '';
    }
  } catch (error) {
    if (offlinePanel === panel && panel.request === request) panel.error = message(error);
  }
  if (offlinePanel === panel && panel.request === request) drawOfflineReadiness(panel);
}

function drawOfflineReadiness(panel) {
  const { workspace, report, selected } = panel;
  const download = state.extraDownloads.get(workspace.id);
  const busy = Boolean(download?.pending);
  const submit = find('offline-download');
  const output = find('offline-details');
  find('offline-status').textContent = busy ? 'Preparing selected extras…' : panel.error || download?.error || '';
  const updateSubmit = () => {
    submit.textContent = selected.has('outline')
      ? (selected.size === 1 ? 'Generate outline' : 'Prepare selected')
      : 'Download selected';
    submit.disabled = busy || !navigator.onLine || !report || !selected.size;
  };
  updateSubmit();
  if (!report) {
    output.textContent = panel.error ? '' : 'Checking the local cache…';
    return;
  }
  output.replaceChildren();
  const statuses = el('dl', 'offline-items');
  const options = el('div', 'download-checks');
  const row = (key, status, available) => {
    statuses.append(el('dt', '', extraLabels[key]), el('dd', '', status));
    if (available) selected.delete(key);
    else options.append(extraCheckbox(key, selected, busy || !navigator.onLine, updateSubmit));
  };
  const { cached_context: cached, missing_context: missing, history } = report;
  const historyStatus = history?.ranges_ready ? 'All commit ranges available offline'
    : history?.cached ? `${history.cached}/${history.total} base comparisons cached` : 'Not downloaded';
  row('history', historyStatus, history?.ranges_ready);
  row('context', `${cached.length}/${cached.length + missing.length} files cached`, !missing.length);
  const threadsReady = report.threads === 'ready';
  const missingResolution = threadsReady && needsThreadsSync(workspace);
  row('threads', missingResolution ? 'Cached · resolution status unavailable'
    : { ready: 'Cached for this revision', stale: 'Cached for an earlier revision', missing: 'Not downloaded' }[report.threads],
    threadsReady && !missingResolution);
  row('mentions', report.mentions_cached ? 'Saved for offline use' : 'Not downloaded', report.mentions_cached);
  if (report.rust !== 'none' && state.settings?.macos === false) {
    row('rust', 'Requires the macOS sandbox', true);
  } else if (report.rust !== 'none') row('rust', {
    dependencies: 'Source and dependencies cached',
    source: 'Source cached',
    missing: 'Not downloaded',
  }[report.rust], report.rust === 'dependencies');
  const outlineReady = workspace.snapshot.outline.length > 0 && workspace.snapshot.files.every(file => file.teaser);
  row('outline', outlineReady ? 'Saved for offline use' : 'Not generated', outlineReady);
  if (report.comparison_cached != null) row('checkpoint', report.comparison_cached ? 'Cached' : 'Not downloaded', report.comparison_cached);
  output.append(statuses);
  for (const [label, paths] of [['Files with cached context', cached], ['Files missing context', missing]]) {
    if (!paths.length) continue;
    const details = el('details');
    const list = el('ul', 'offline-paths mono');
    for (const path of paths) list.append(el('li', '', path));
    details.append(el('summary', '', `${label} (${paths.length})`), list);
    output.append(details);
  }
  if (options.childElementCount) {
    const group = el('fieldset', 'offline-options');
    group.append(el('legend', '', 'Prepare for offline use'), options);
    output.append(group);
  }
  updateSubmit();
}

find('offline-download').addEventListener('click', () => {
  const panel = offlinePanel;
  if (panel?.report && panel.selected.size) void downloadExtras(panel.workspace, new Set(panel.selected), panel.report);
});
find('offline-close').addEventListener('click', () => find('offline-readiness').close());
find('offline-readiness').addEventListener('close', () => { offlinePanel = null; });

const dialog = find('settings');
let settingsPoll = null;
let settingsBusy = false;

function loginStatus(progress, fallback) {
  return progress?.error || (progress?.waiting ? fallback : '');
}

function drawSettings() {
  const settings = state.settings;
  if (!settings) return;
  const github = settings.github_login;
  const chatgpt = settings.chatgpt_login;
  find('github-setup').hidden = !settings.macos;
  const hasClient = settings.macos && Boolean(settings.github_client_id);
  const githubState = find('github-state');
  if (settings.github_cli) {
    githubState.textContent = `Using GitHub CLI as @${settings.github_account}`;
  } else if (!settings.macos) {
    githubState.textContent = settings.github ? 'Using GITHUB_TOKEN.'
      : 'Run gh auth login --hostname github.com in a terminal, then choose Use GitHub CLI. You can also set GITHUB_TOKEN.';
  } else if (settings.github_account) {
    githubState.textContent = settings.github ? `Signed in as @${settings.github_account}` : `Reconnect @${settings.github_account}`;
  } else {
    githubState.textContent = settings.github ? 'Using an existing GitHub credential.'
      : 'Use your GitHub CLI login to access repositories and publish comments.';
  }
  find('github-login-status').textContent = loginStatus(github, 'Waiting for GitHub authorization…');
  find('github-code').value = github?.code || '';
  find('github-device').hidden = !github?.code;
  if (document.activeElement !== find('github-client-id')) {
    find('github-client-id').value = settings.github_client_id || '';
  }
  const githubActions = find('github-actions');
  githubActions.replaceChildren();
  if (github?.waiting) {
    githubActions.append(button('Cancel sign-in', 'small-button', () => authAction('cancel_login', { provider: 'github' })));
  } else {
    githubActions.append(button(settings.github_cli ? 'Reconnect GitHub CLI' : 'Use GitHub CLI', 'primary',
      () => authAction('connect_github_cli')));
    if (hasClient) {
      githubActions.append(button(settings.github_managed && settings.github ? 'Reconnect GitHub App' : 'Sign in with GitHub',
        'small-button', () => authAction('start_login', { provider: 'github' })));
    }
    if (settings.github_cli || (settings.macos && settings.github)) {
      githubActions.append(button(settings.github_cli ? 'Disconnect CLI' : 'Sign out', 'small-button',
        () => authAction('disconnect_account', { provider: 'github' })));
    }
  }
  for (const control of githubActions.children) control.disabled ||= settingsBusy;

  if (settings.summary_proxy) {
    find('codex-heading').textContent = 'AI summaries';
    find('codex-state').textContent = 'Using the configured Chat Completions server instead of a linked account. Outlines send PR details and code excerpts to this server.';
    find('chatgpt-panel').hidden = true;
    return;
  }
  const useCodex = Boolean(settings.codex_cli);
  find('codex-state').textContent = useCodex
    ? 'Selected for AI outlines and file teasers. Mäppchen uses the CLI’s existing ChatGPT session.'
    : 'Use the ChatGPT login already connected to Codex CLI for summaries.';
  const switchLabel = settings.macos ? 'Switch to ChatGPT or API key' : 'Switch to API key';
  const codexAction = button(useCodex ? switchLabel : 'Use Codex CLI',
    useCodex ? 'small-button' : 'primary', () => authAction('set_codex_cli', { enabled: !useCodex }));
  codexAction.disabled = settingsBusy;
  find('codex-actions').replaceChildren(codexAction);
  find('chatgpt-panel').hidden = useCodex;

  if (!settings.macos) {
    find('chatgpt-heading').textContent = 'OpenAI API';
    find('chatgpt-state').textContent = settings.openai
      ? 'Using OPENAI_API_KEY.'
      : 'Set OPENAI_API_KEY when launching the app to use an OpenAI API key.';
    return;
  }
  const profiles = settings.chatgpt_profiles || [];
  const current = profiles.find(profile => profile.id === settings.chatgpt_active);
  find('chatgpt-state').textContent = current
    ? (current.connected ? `Signed in as ${current.label}` : `Reconnect ${current.label}`)
    : settings.openai ? 'Using an existing OpenAI credential.' : 'Use your ChatGPT plan to generate outlines and teasers.';
  find('chatgpt-login-status').textContent = loginStatus(chatgpt, 'Finish signing in and granting plan access in your browser…');
  const profilesElement = find('chatgpt-profiles');
  if (profiles.length) {
    const select = el('select', 'account-picker');
    select.setAttribute('aria-label', 'ChatGPT account');
    select.disabled = settingsBusy || Boolean(chatgpt?.waiting);
    for (const profile of profiles) {
      const duplicate = profiles.filter(item => item.label === profile.label).length > 1;
      const label = duplicate ? `${profile.label} · ${profile.id.slice(-6)}` : profile.label;
      const option = el('option', '', profile.connected ? label : `${label} (signed out)`);
      option.value = profile.id;
      select.append(option);
    }
    select.value = settings.chatgpt_active || '';
    select.addEventListener('change', () => authAction('select_chatgpt', { profile: select.value }));
    profilesElement.replaceChildren(select);
  } else {
    profilesElement.replaceChildren();
  }
  const chatActions = find('chatgpt-actions');
  if (chatgpt?.waiting) {
    chatActions.replaceChildren(button('Cancel sign-in', 'small-button', () => authAction('cancel_login', { provider: 'chatgpt' })));
  } else {
    const title = current?.connected ? 'Reconnect ChatGPT' : 'Continue with ChatGPT';
    chatActions.replaceChildren(button(title, 'primary', () =>
      authAction('start_login', { provider: 'chatgpt', profile: current?.id ?? null })));
    if (current) {
      chatActions.append(button('Add account', 'small-button', () =>
        authAction('start_login', { provider: 'chatgpt', profile: null })));
    }
    if (settings.openai) {
      chatActions.append(button('Sign out', 'small-button', () => authAction('disconnect_account', { provider: 'chatgpt' })));
    }
  }
  for (const control of chatActions.children) control.disabled = settingsBusy;
}

async function refreshSettings() {
  const previous = state.settings;
  const settings = await invoke('settings');
  state.settings = settings;
  if (JSON.stringify(previous) !== JSON.stringify(settings)) {
    drawSettings();
    if (state.view === 'review') {
      selectOwnReviewComment();
      if (Boolean(previous?.openai) !== Boolean(settings.openai)) render(true);
      else refreshControls();
    }
  }
  if (!settingsPoll && (settings.github_login?.waiting || settings.chatgpt_login?.waiting)) {
    settingsPoll = setTimeout(() => {
      settingsPoll = null;
      refreshSettings().catch(error => { find('settings-status').textContent = message(error); });
    }, 700);
  }
}

async function authAction(command, args = {}) {
  if (settingsBusy) return;
  settingsBusy = true;
  clearTimeout(settingsPoll);
  settingsPoll = null;
  find('settings-status').textContent = '';
  drawSettings();
  try {
    const status = await invoke(command, args);
    if (typeof status === 'string') find('settings-status').textContent = status;
    if (command === 'configure_github') {
      find('github-client-id').blur();
      find('github-setup').open = false;
    }
    clearTimeout(settingsPoll);
    await refreshSettings();
  } catch (error) {
    find('settings-status').textContent = message(error);
  } finally {
    settingsBusy = false;
    drawSettings();
  }
}

async function showSettings() {
  find('settings-status').textContent = '';
  if (!dialog.open) dialog.showModal();
  clearTimeout(settingsPoll);
  try {
    await refreshSettings();
    drawSettings();
  } catch (error) {
    find('settings-status').textContent = message(error);
  }
}

find('github-app-form').addEventListener('submit', event => {
  event.preventDefault();
  void authAction('configure_github', { clientId: find('github-client-id').value });
});
find('copy-github-code').addEventListener('click', async () => {
  const code = find('github-code');
  try {
    await navigator.clipboard.writeText(code.value);
    announce('GitHub verification code copied.');
  } catch {
    code.focus();
    code.select();
    announce('GitHub verification code selected. Press Command+C to copy it.');
  }
});
find('open-github-device').addEventListener('click', () => authAction('open_github_device'));
find('register-github-app').addEventListener('click', () => authAction('open_github_setup'));
find('settings-button').addEventListener('click', () => showSettings());
find('close-settings').addEventListener('click', () => dialog.close());
find('home-button').addEventListener('click', () => showLibrary());
find('close-review-threads').addEventListener('click', () => threadsDialog.close());
find('sync-review-threads').addEventListener('click', () => void syncReviewThreads(state.current));

function nextUnviewed(workspace, from = state.selectedFile) {
  const files = workspace.snapshot.files;
  const viewed = new Set(workspace.viewed);
  for (let offset = 1; offset <= files.length; offset++) {
    const index = (from + offset) % files.length;
    if (viewed.has(files[index].path)) continue;
    jumpToFullFile(index);
    announce(`Next unviewed file: ${files[index].path}`);
    return;
  }
  announce('All changed files are viewed.');
}

async function markViewedAndAdvance(workspace) {
  if (state.comparison) {
    announce('Open Full PR to mark a file viewed.');
    return;
  }
  const index = state.selectedFile;
  const input = find(`file-${index}`)?.querySelector('.viewed-toggle input');
  if (!input || !workspace.snapshot.files[index]) return;
  if (input.checked || await setViewed(workspace, index, input, true)) {
    if (state.current === workspace && !state.comparison) nextUnviewed(workspace, index);
  }
}

function nextFeedback(workspace) {
  const indices = new Map(workspace.snapshot.files.map((file, index) => [file.path, index]));
  const items = workspace.drafts.filter(draft => (draft.edit_body ?? draft.body).trim()).map(draft => ({
    key: draft.id, draft, index: indices.get(draft.anchor.path) ?? Infinity, line: draft.anchor.line,
  }));
  const ids = new Set(workspace.threads?.unresolved ?? []);
  for (const change of workspace.thread_resolutions || []) {
    if (change.resolved) ids.delete(change.thread);
    else ids.add(change.thread);
  }
  for (const reply of workspace.replies || []) if (reply.body.trim() || reply.marker) ids.add(reply.thread);
  const { groups } = indexThreads(workspace.threads);
  for (const id of ids) {
    const root = groups.get(id)?.find(comment => comment.id === id);
    if (!root && !(workspace.replies || []).some(reply => reply.thread === id)) continue;
    items.push({ key: `thread:${id}`, thread: id, root,
      index: indices.get(root?.path) ?? Infinity, line: root?.line ?? root?.original_line ?? Infinity });
  }
  if (!items.length) {
    announce(workspace.threads?.unresolved == null ? 'Refresh review threads to check for unresolved threads.'
      : 'No draft comments or unresolved threads.');
    return;
  }
  items.sort((a, b) => (a.index - b.index || a.line - b.line || 0));
  const last = items.findIndex(item => item.key === state.feedbackTarget);
  const current = indices.get(reviewFiles(workspace)[state.selectedFile]?.path) ?? 0;
  const item = last >= 0 ? items[(last + 1) % items.length] : items.find(item => item.index >= current) ?? items[0];
  state.feedbackTarget = item.key;
  if (item.draft) {
    if (item.draft.snapshot !== workspace.id) focusEarlierDraft(item.draft);
    else if (Number.isFinite(item.index)) jumpToDraft(item.index, item.draft);
    return;
  }
  const root = item.root;
  if (root?.subject_type === 'file' && Number.isFinite(item.index)) {
    if (state.comparison) showComparison(null);
    if (revealFileThread(item.index, item.thread)) return;
  }
  if (root?.line && Number.isFinite(item.index) && threadsMatchRevision(workspace)) {
    if (state.comparison) showComparison(null);
    const side = root.side || 'RIGHT';
    const code = revealDiffMatch({ index: item.index, side, number: root.line, key: lineKey(root.path, side, root.line) });
    const cell = code?.closest('.diff-cell');
    const marker = cell?.querySelector('.line-thread-marker');
    if (marker && threadsAt(cell, workspace, state.diffMode === 'split').length === 1) {
      if (state.inlineThreads?.cell !== cell) toggleInlineThreads(cell, marker);
      marker.focus({ preventScroll: true });
      return;
    }
  }
  showReviewThreads(item.thread);
}
window.addEventListener('pagehide', () => {
  void flushWrites();
  void saveReadingPosition();
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    void flushWrites();
    void saveReadingPosition();
  }
});
document.addEventListener('keydown', event => {
  if (event.defaultPrevented || event.isComposing || state.view !== 'review' || document.querySelector('dialog[open]')) return;
  const command = (event.metaKey || event.ctrlKey) && !event.altKey;
  const key = event.key.toLowerCase();
  if (command && key === 'f') {
    event.preventDefault();
    diffSearch.open();
  } else if (command && key === 'g' && diffSearch.isOpen) {
    event.preventDefault();
    diffSearch.step(event.shiftKey ? -1 : 1);
  } else if (key === 'escape' && diffSearch.isOpen) {
    event.preventDefault();
    diffSearch.close();
  } else if (key === 'escape' && state.inlineThreads
      && (state.inlineThreads.element.contains(event.target) || state.inlineThreads.marker === event.target)) {
    event.preventDefault();
    closeInlineThreads(true);
  } else if (event.altKey && !event.ctrlKey && !event.metaKey && !event.repeat && !state.busy
      && !event.target.closest?.('input, textarea, select, [contenteditable]:not([contenteditable="false"])')) {
    const workspace = state.current;
    if (key === 'arrowdown') {
      event.preventDefault();
      if (event.shiftKey) void markViewedAndAdvance(workspace);
      else if (state.comparison) {
        const path = reviewFiles(workspace)[state.selectedFile]?.path;
        const index = workspace.snapshot.files.findIndex(file => file.path === path);
        showComparison(null);
        nextUnviewed(workspace, index);
      } else nextUnviewed(workspace);
    } else if (key === 'arrowright' && !event.shiftKey) {
      event.preventDefault();
      nextFeedback(workspace);
    }
  }
});
window.addEventListener('online', () => {
  connection();
  redrawThreadViews();
  if (offlinePanel) drawOfflineReadiness(offlinePanel);
});
window.addEventListener('offline', () => {
  connection();
  redrawThreadViews();
  if (offlinePanel) drawOfflineReadiness(offlinePanel);
});
connection();
render();
Promise.all([
  loadLibrary(),
  invoke('settings').then(settings => { state.settings = settings; }).catch(() => {}),
]).then(() => {
  if (state.view === 'library') render();
  else {
    selectOwnReviewComment();
    refreshControls();
  }
});
