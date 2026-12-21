mod auth;
mod codex;
mod history;
mod model;
mod remote;
mod rust_hover;
mod rust_source;
mod store;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard},
};

use auth::{Auth, Provider, Settings};
use futures_util::{stream::FuturesUnordered, StreamExt};

use model::{
    Anchor, CachedThreads, Comparison, Draft, MentionUser, Pull, ReplyDraft, ReviewDraft,
    ReviewEvent,
};
use remote::{GitHub, PublishError};
use serde::Serialize;
use store::{Attempt, CachedMentions, LibraryEntry, Result, Store, Workspace};
use tauri::{Manager, State};
use uuid::Uuid;

struct App {
    store: Arc<Mutex<Store>>,
    client: reqwest::Client,
    auth: Arc<Auth>,
    review_work: tokio::sync::Mutex<()>,
    history_work: tokio::sync::Mutex<()>,
    history_cache: std::path::PathBuf,
    summary_work: tokio::sync::Mutex<()>,
    rust_hover: tokio::sync::Mutex<rust_hover::RustHover>,
    rust_prepare: tokio::sync::Mutex<()>,
    rust_cache: std::path::PathBuf,
}

impl App {
    fn db(&self) -> Result<MutexGuard<'_, Store>> {
        lock_store(&self.store)
    }
}

fn lock_store(store: &Mutex<Store>) -> Result<MutexGuard<'_, Store>> {
    store
        .lock()
        .map_err(|_| "Local storage is unavailable.".into())
}

async fn local_storage<T: Send + 'static>(
    app: State<'_, App>,
    write: impl FnOnce(&Store) -> Result<T> + Send + 'static,
) -> Result<T> {
    with_store(&app.store, write).await
}

async fn with_store<T: Send + 'static>(
    database: &Arc<Mutex<Store>>,
    write: impl FnOnce(&Store) -> Result<T> + Send + 'static,
) -> Result<T> {
    let database = Arc::clone(database);
    tauri::async_runtime::spawn_blocking(move || {
        let store = lock_store(&database)?;
        write(&store)
    })
    .await
    .map_err(|_| "The local storage operation was interrupted.")?
}

#[tauri::command]
async fn settings(app: State<'_, App>) -> Result<Settings> {
    let auth = Arc::clone(&app.auth);
    let codex_cli = local_storage(app, Store::use_codex_cli).await?;
    auth.settings(codex_cli)
}

#[tauri::command]
async fn set_codex_cli(app: State<'_, App>, enabled: bool) -> Result<()> {
    if enabled {
        codex::check_login().await?;
        app.auth.cancel(Provider::Chatgpt);
    } else {
        app.auth.load_chat_status_quietly();
    }
    app.db()?.set_codex_cli(enabled)
}

#[tauri::command]
async fn connect_github_cli(app: State<'_, App>) -> Result<()> {
    app.auth.connect_github_cli(&app.client).await
}

#[tauri::command]
async fn configure_github(app: State<'_, App>, client_id: String) -> Result<()> {
    app.auth.configure_github(&client_id).await
}

#[tauri::command]
async fn prepare_rust_hover(app: State<'_, App>, id: i64, allow_download: bool) -> Result<bool> {
    rust_source::require_sandbox()?;
    let _guard = app.rust_prepare.lock().await;
    let snapshot = app.db()?.workspace(id)?.snapshot;
    let changed = snapshot
        .files
        .iter()
        .filter(|file| file.path.ends_with(".rs") && file.status != "removed")
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    if changed.is_empty() {
        return Ok(false);
    }
    let root = rust_source::cache_path(&app.rust_cache, &snapshot)?;
    let cached = root.join(rust_source::PROJECT).is_file();
    if !cached && !allow_download {
        return Ok(false);
    }
    if allow_download && !root.join(rust_source::MANIFEST_READY).is_file() {
        let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
        match github.head_archive(&snapshot).await {
            Ok(archive) => {
                let target = root.clone();
                let mut hover = app.rust_hover.lock().await;
                hover.clear_root(&root);
                tauri::async_runtime::spawn_blocking(move || {
                    rust_source::cache_archive(&target, &archive, &changed)
                })
                .await
                .map_err(|_| "Rust source preparation was interrupted.")??;
            }
            Err(error) if !cached => return Err(error),
            Err(_) => (),
        }
    }
    let root = std::fs::canonicalize(root).map_err(|_| "Could not open the Rust source cache.")?;
    app.rust_hover.lock().await.prepare(id, root).await?;
    Ok(true)
}

#[tauri::command]
async fn prepare_rust_dependencies(app: State<'_, App>, id: i64) -> Result<()> {
    rust_source::require_sandbox()?;
    let _guard = app.rust_prepare.lock().await;
    let snapshot = app.db()?.workspace(id)?.snapshot;
    let root = rust_source::cache_path(&app.rust_cache, &snapshot)?;
    let root = std::fs::canonicalize(root).map_err(|_| "Could not open the Rust source cache.")?;
    if root.join(rust_source::CARGO_PROJECT).is_file() {
        return Ok(());
    }
    if !root.join(rust_source::MANIFEST_READY).is_file() {
        return Err("Mäppchen could not download Cargo manifests for this revision.".into());
    }
    rust_source::prepare_dependencies(&root).await?;
    let mut hover = app.rust_hover.lock().await;
    hover.clear_root(&root);
    Ok(())
}

async fn cached_rust_root(app: State<'_, App>, id: i64) -> Result<Option<std::path::PathBuf>> {
    rust_source::require_sandbox()?;
    let snapshot = local_storage(app.clone(), move |store| store.snapshot(id)).await?;
    let root = rust_source::cache_path(&app.rust_cache, &snapshot)?;
    if !root.join(rust_source::PROJECT).is_file() {
        return Ok(None);
    }
    std::fs::canonicalize(root)
        .map(Some)
        .map_err(|_| "Could not open the Rust source cache.".into())
}

#[tauri::command]
async fn rust_token_hover(
    app: State<'_, App>,
    id: i64,
    path: String,
    line: u32,
    column: u32,
    text: String,
) -> Result<Option<String>> {
    let Some(root) = cached_rust_root(app.clone(), id).await? else {
        return Ok(None);
    };
    let mut hover = app.rust_hover.lock().await;
    hover.prepare(id, root).await?;
    hover.hover(id, &path, line, column, &text).await
}

#[tauri::command]
async fn rust_token_definition(
    app: State<'_, App>,
    id: i64,
    path: String,
    line: u32,
    column: u32,
    text: String,
) -> Result<Vec<rust_hover::DefinitionLocation>> {
    let Some(root) = cached_rust_root(app.clone(), id).await? else {
        return Ok(vec![]);
    };
    let mut hover = app.rust_hover.lock().await;
    hover.prepare(id, root).await?;
    hover.definition(id, &path, line, column, &text).await
}

#[tauri::command]
async fn rust_definition_source(app: State<'_, App>, id: i64, path: String) -> Result<String> {
    let root = cached_rust_root(app, id)
        .await?
        .ok_or("This Rust source file is unavailable offline.")?;
    tauri::async_runtime::spawn_blocking(move || {
        rust_source::cached_source(&root, &path)
            .ok_or_else(|| "This Rust source file is unavailable offline.".into())
    })
    .await
    .map_err(|_| "Could not read the saved Rust source.")?
}

#[tauri::command]
async fn open_github_setup(app: State<'_, App>) -> Result<()> {
    app.auth.open_github_setup().await
}

#[tauri::command]
async fn open_github_device(app: State<'_, App>) -> Result<()> {
    app.auth.open_github_device().await
}

#[tauri::command]
fn start_login(app: State<'_, App>, provider: Provider, profile: Option<String>) -> Result<()> {
    app.auth.start(app.client.clone(), provider, profile)
}

#[tauri::command]
fn cancel_login(app: State<'_, App>, provider: Provider) {
    app.auth.cancel(provider);
}

#[tauri::command]
async fn select_chatgpt(app: State<'_, App>, profile: String) -> Result<()> {
    app.auth.select_chat(&profile).await
}

#[tauri::command]
async fn disconnect_account(app: State<'_, App>, provider: Provider) -> Result<Option<String>> {
    app.auth.disconnect(&app.client, provider).await
}

#[tauri::command]
async fn library(app: State<'_, App>) -> Result<Vec<LibraryEntry>> {
    let cache_root = app.rust_cache.clone();
    let mut entries = local_storage(app, |store| store.library()).await?;
    for entry in &mut entries {
        if entry.rust.is_none() {
            continue;
        }
        let Ok(cache) = rust_source::revision_path(&cache_root, &entry.pull, &entry.head) else {
            continue;
        };
        if cache.join(rust_source::CARGO_PROJECT).is_file() {
            entry.rust = Some("dependencies");
        } else if cache.join(rust_source::PROJECT).is_file() {
            entry.rust = Some("source");
        }
    }
    Ok(entries)
}

#[tauri::command]
async fn delete_download(app: State<'_, App>, id: i64) -> Result<()> {
    let _review = app.review_work.lock().await;
    let _history = app.history_work.lock().await;
    let _summary = app.summary_work.lock().await;
    let _prepare = app.rust_prepare.lock().await;
    let mut hover = app.rust_hover.lock().await;
    let mut store = app.db()?;
    let snapshot = store.workspace(id)?.snapshot;
    store.delete_pull(id, |heads| {
        history::remove_pull(&app.history_cache, &snapshot.pull)?;
        for head in heads {
            let path = rust_source::revision_path(&app.rust_cache, &snapshot.pull, head)?;
            hover.clear_root(&path);
            rust_source::remove_revision(&path, &app.rust_cache)?;
        }
        Ok(())
    })
}

#[tauri::command]
async fn workspace(app: State<'_, App>, id: i64) -> Result<Workspace> {
    local_storage(app, move |store| store.workspace(id)).await
}

#[tauri::command]
async fn save_resume(app: State<'_, App>, id: i64, resume: store::ResumeState) -> Result<()> {
    local_storage(app, move |store| store.save_resume(id, &resume)).await
}

#[tauri::command]
async fn set_review_notice_dismissed(
    app: State<'_, App>,
    id: i64,
    kind: String,
    event: String,
    dismissed: bool,
) -> Result<()> {
    local_storage(app, move |store| {
        store.set_review_notice_dismissed(id, &kind, &event, dismissed)
    })
    .await
}

#[tauri::command]
async fn mention_candidates(
    app: State<'_, App>,
    id: i64,
    online: bool,
) -> Result<Vec<MentionUser>> {
    let (pull, cached, mut logins) = local_storage(app.clone(), move |store| {
        let snapshot = store.snapshot(id)?;
        let pr = snapshot.pull.key();
        let mut participants = vec![snapshot.author];
        if online {
            if let Some(threads) = store.threads(&pr)? {
                participants.extend(
                    threads
                        .comments
                        .into_iter()
                        .filter_map(|comment| comment.user.map(|user| user.login)),
                );
            }
        }
        Ok((snapshot.pull, store.mention_candidates(&pr)?, participants))
    })
    .await?;

    let profiles_cached = matches!(&cached, Some(CachedMentions::Profiles(_)));
    let mut github = None;
    let mut profiles = match cached {
        Some(CachedMentions::Profiles(profiles)) => profiles,
        Some(CachedMentions::Logins(cached)) if !online => {
            return Ok(cached
                .into_iter()
                .map(|login| MentionUser { login, name: None })
                .collect());
        }
        None if !online => return Ok(Vec::new()),
        legacy => {
            match legacy {
                Some(CachedMentions::Logins(cached)) => logins.extend(cached),
                _ => {
                    let api = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
                    logins.extend(api.mention_candidates(&pull).await?);
                    github = Some(api);
                }
            }
            Vec::new()
        }
    };
    if !online {
        return Ok(profiles);
    }
    let mut seen: HashSet<_> = profiles
        .iter()
        .map(|user| user.login.to_ascii_lowercase())
        .collect();
    logins.retain(|login| {
        !login.is_empty()
            && login
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && seen.insert(login.to_ascii_lowercase())
    });
    if logins.is_empty() && profiles_cached {
        return Ok(profiles);
    }
    if !logins.is_empty() {
        let github = match github {
            Some(github) => github,
            None => GitHub::new(&app.client, app.auth.github_token(&app.client).await?),
        };
        let names = github.mention_names(&logins).await?;
        profiles.extend(
            logins
                .into_iter()
                .zip(names)
                .map(|(login, name)| MentionUser { login, name }),
        );
    }
    local_storage(app, move |store| {
        store.save_mention_candidates(id, &pull.key(), &profiles)?;
        Ok(profiles)
    })
    .await
}

#[tauri::command]
async fn sync_review_threads(app: State<'_, App>, id: i64) -> Result<Workspace> {
    let _guard = app.review_work.lock().await;
    let pull = app.db()?.workspace(id)?.snapshot.pull;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    let before = github.metadata(&pull).await?;
    let comments = github.review_comments(&pull).await?;
    let unresolved = if comments.is_empty() {
        Some(vec![])
    } else {
        github
            .review_thread_statuses(&pull)
            .await
            .ok()
            .map(|statuses| {
                statuses
                    .into_iter()
                    .filter(|status| !status.resolved)
                    .map(|status| status.root)
                    .collect()
            })
    };
    let after = github.metadata(&pull).await?;
    if before.head.sha != after.head.sha || before.base.sha != after.base.sha {
        return Err("The PR changed while downloading review threads. Try again.".into());
    }
    let store = app.db()?;
    store.save_threads(
        &pull.key(),
        &CachedThreads {
            head: after.head.sha,
            base: after.base.sha,
            comments,
            unresolved,
        },
    )?;
    store.workspace(id)
}

#[tauri::command]
async fn save_thread_resolution(
    app: State<'_, App>,
    id: i64,
    thread: u64,
    resolved: bool,
) -> Result<()> {
    local_storage(app, move |store| {
        let pr = store.snapshot(id)?.pull.key();
        if store.attempt(&pr)?.is_some() {
            return Err("Check the previous publish attempt before changing thread status.".into());
        }
        store.save_thread_resolution(&pr, thread, resolved)
    })
    .await
}

#[tauri::command]
async fn save_thread_reply(app: State<'_, App>, id: i64, thread: u64, body: String) -> Result<()> {
    if body.chars().count() > 65_400 {
        return Err("This reply exceeds GitHub's size limit.".into());
    }
    local_storage(app, move |store| {
        let workspace = store.workspace(id)?;
        if workspace
            .replies
            .iter()
            .any(|draft| draft.thread == thread && draft.marker.is_some())
        {
            return Err("Check the previous reply attempt before editing.".into());
        }
        let root_cached = workspace.threads.as_ref().is_some_and(|cache| {
            cache
                .comments
                .iter()
                .any(|comment| comment.id == thread && comment.in_reply_to_id.is_none())
        });
        if !body.is_empty()
            && !root_cached
            && !workspace.replies.iter().any(|draft| draft.thread == thread)
        {
            return Err("Download this thread before drafting a reply.".into());
        }
        store.save_reply(
            &workspace.snapshot.pull.key(),
            &ReplyDraft {
                thread,
                body,
                marker: None,
            },
        )
    })
    .await
}

#[tauri::command]
async fn publish_thread_reply(
    app: State<'_, App>,
    id: i64,
    thread: u64,
    unlock: bool,
) -> Result<Workspace> {
    let _guard = app.review_work.lock().await;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    github.require_token()?;
    send_thread_reply(&app.store, &github, id, thread, unlock).await?;
    app.db()?.workspace(id)
}

async fn send_thread_reply(
    database: &Mutex<Store>,
    github: &GitHub<'_>,
    id: i64,
    thread: u64,
    unlock: bool,
) -> Result<()> {
    let workspace = lock_store(database)?.workspace(id)?;
    let pull = workspace.snapshot.pull;
    let key = pull.key();
    let mut draft = workspace
        .replies
        .into_iter()
        .find(|draft| draft.thread == thread)
        .ok_or("Write a reply before publishing.")?;
    if let Some(marker) = &draft.marker {
        let comments = github.review_comments(&pull).await?;
        if let Some(comment) = comments
            .into_iter()
            .find(|comment| comment.in_reply_to_id == Some(thread) && comment.body.contains(marker))
        {
            let store = lock_store(database)?;
            store.finish_reply(&key, thread, comment)?;
            return Ok(());
        }
        if unlock {
            draft.marker = None;
            let store = lock_store(database)?;
            store.save_reply(&key, &draft)?;
            return Ok(());
        }
        return Err("GitHub has not confirmed the reply. Check again or unlock the draft if you have verified it was not posted.".into());
    }
    if unlock || draft.body.trim().is_empty() {
        return Err("Write a reply before publishing.".into());
    }
    if !workspace.threads.is_some_and(|cache| {
        cache
            .comments
            .iter()
            .any(|comment| comment.id == thread && comment.in_reply_to_id.is_none())
    }) {
        return Err("Refresh this thread before publishing the reply.".into());
    }
    let marker = format!("<!-- maeppchen-reply:{} -->", Uuid::new_v4());
    // Serialize the state transition with saves so they cannot overwrite a pending reply.
    {
        let store = lock_store(database)?;
        draft = store
            .workspace(id)?
            .replies
            .into_iter()
            .find(|draft| draft.thread == thread)
            .filter(|draft| !draft.body.trim().is_empty() && draft.marker.is_none())
            .ok_or("This reply draft changed.")?;
        draft.marker = Some(marker.clone());
        store.save_reply(&key, &draft)?;
    }
    let body = format!("{}\n\n{marker}", draft.body.trim());
    let result = github.post_reply(&pull, thread, &body).await;
    let store = lock_store(database)?;
    match result {
        Ok(comment) => store.finish_reply(&key, thread, comment)?,
        Err(PublishError::Rejected(error)) => {
            draft.marker = None;
            store.save_reply(&key, &draft)?;
            return Err(error);
        }
        Err(PublishError::Uncertain(error)) => return Err(error),
    }
    Ok(())
}

#[tauri::command]
async fn download(app: State<'_, App>, url: String) -> Result<Workspace> {
    let _guard = app.review_work.lock().await;
    let pull = Pull::parse(&url)?;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    let metadata = github.metadata(&pull).await?;
    let snapshot = github.download(pull, &metadata).await?;
    let previous = app.db()?.latest_snapshot(&snapshot.pull.key())?;
    save_download(&app.store, previous, snapshot).await
}

#[tauri::command]
async fn refresh_download(app: State<'_, App>, id: i64) -> Result<Workspace> {
    let _guard = app.review_work.lock().await;
    let workspace = app.db()?.workspace(id)?;
    if workspace.pending {
        return Err("Check the previous publish attempt before refreshing.".into());
    }
    let snapshot = &workspace.snapshot;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    let metadata = github.metadata(&snapshot.pull).await?;
    if metadata.base.sha == snapshot.base && metadata.head.sha == snapshot.head {
        if metadata.description() == snapshot.description {
            return Ok(workspace);
        }
        return with_store(&app.store, move |store| {
            let mut workspace = store.workspace(id)?;
            workspace.snapshot.description = metadata.description().into();
            store.put_snapshot(workspace.snapshot.clone())?;
            Ok(workspace)
        })
        .await;
    }
    let refreshed = github.download(snapshot.pull.clone(), &metadata).await?;
    save_download(&app.store, Some(id), refreshed).await
}

async fn save_download(
    database: &Arc<Mutex<Store>>,
    previous: Option<i64>,
    snapshot: model::Snapshot,
) -> Result<Workspace> {
    with_store(database, move |store| {
        let id = store.put_revision(previous, snapshot)?;
        store.workspace(id)
    })
    .await
}

#[tauri::command]
async fn load_comparison(
    app: State<'_, App>,
    id: i64,
    base: String,
    allow_download: bool,
    end: Option<String>,
) -> Result<Comparison> {
    let base = base.trim().to_ascii_lowercase();
    if !remote::valid_comparison_base(&base) {
        return Err("Enter a commit SHA with 7 to 40 hexadecimal characters.".into());
    }
    let _guard = app.review_work.lock().await;
    let lookup = base.clone();
    let requested_end = end.clone();
    if let Some(cached) = with_store(&app.store, move |store| match requested_end {
        Some(end) => store.comparison_at(id, &lookup, Some(&end)),
        None => store.comparison(id, &lookup),
    })
    .await?
    {
        return Ok(cached);
    }
    let (snapshot, historical_end, commits) = with_store(&app.store, move |store| {
        let snapshot = store.snapshot(id)?;
        let commits = store.comparison_commits(id)?;
        let historical_end = end.filter(|sha| sha != &snapshot.head);
        if let Some(end) = historical_end.as_deref() {
            let known = commits
                .as_ref()
                .is_some_and(|commits| commits.iter().any(|commit| commit.sha == end));
            if !known {
                return Err("Choose an end commit from the PR’s commit list.".into());
            }
        }
        Ok((snapshot, historical_end, commits))
    })
    .await?;
    if historical_end.is_none() && snapshot.head == base {
        return Ok(Comparison {
            base,
            files: vec![],
        });
    }
    if let (Ok(path), Some(commits)) = (
        history::revision_path(&app.history_cache, &snapshot),
        commits,
    ) {
        if path.is_dir() {
            let mut matching = commits
                .iter()
                .map(|commit| &commit.sha)
                .filter(|sha| sha.starts_with(&base));
            if let Some(first) = matching.next() {
                if matching.next().is_some() {
                    return Err("That SHA matches multiple PR commits. Enter a longer SHA.".into());
                }
                let end = historical_end.as_ref().unwrap_or(&snapshot.head);
                return history::compare(&path, first.clone(), end.clone()).await;
            }
        }
    }
    if !allow_download {
        return Err("Connect to GitHub once to download this comparison for offline use.".into());
    }
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    let comparison = github
        .compare_range(
            &snapshot.pull,
            &base,
            historical_end.as_deref().unwrap_or(&snapshot.head),
        )
        .await?;
    with_store(&app.store, move |store| {
        if let Some(end) = historical_end {
            store.save_comparison_range(id, &end, &comparison)?;
        } else {
            store.save_comparison(id, &comparison)?;
        }
        Ok(comparison)
    })
    .await
}

#[derive(Serialize)]
struct ComparisonChoices {
    commits: Vec<model::ComparisonCommit>,
    ranges_ready: bool,
}

#[tauri::command]
async fn comparison_commits(
    app: State<'_, App>,
    id: i64,
    allow_download: bool,
) -> Result<ComparisonChoices> {
    let (snapshot, cached) = with_store(&app.store, move |store| {
        Ok((store.snapshot(id)?, store.comparison_commits(id)?))
    })
    .await?;
    let ranges_ready = cached.is_some()
        && history::revision_path(&app.history_cache, &snapshot).is_ok_and(|path| path.is_dir());
    let commits = match cached {
        Some(commits) => commits,
        None if !allow_download => Vec::new(),
        None => {
            let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
            let commits = github.comparison_commits(&snapshot).await?;
            with_store(&app.store, move |store| {
                store.save_comparison_commits(id, &commits)?;
                Ok(commits)
            })
            .await?
        }
    };
    Ok(ComparisonChoices {
        commits,
        ranges_ready,
    })
}

#[tauri::command]
async fn cache_comparison_history(app: State<'_, App>, id: i64) -> Result<()> {
    let _guard = app.history_work.lock().await;
    let (snapshot, cached) = with_store(&app.store, move |store| {
        Ok((store.snapshot(id)?, store.comparison_commits(id)?))
    })
    .await?;
    let path = history::revision_path(&app.history_cache, &snapshot)?;
    if path.is_dir() && cached.is_some() {
        return Ok(());
    }
    let token = app.auth.github_token(&app.client).await?;
    let github = GitHub::new(&app.client, token.clone());
    let commits = github.comparison_commits(&snapshot).await?;
    let mut shas: Vec<_> = commits.iter().map(|commit| commit.sha.clone()).collect();
    shas.push(snapshot.head.clone());
    history::download(&path, &snapshot.pull, &shas, token.as_deref()).await?;
    with_store(&app.store, move |store| {
        store.save_comparison_commits(id, &commits)
    })
    .await
}

#[derive(Serialize)]
struct HistoryReadiness {
    ranges_ready: bool,
    cached: usize,
    total: usize,
}

#[derive(Serialize)]
struct OfflineReadiness {
    cached_context: Vec<String>,
    missing_context: Vec<String>,
    threads: &'static str,
    rust: &'static str,
    comparison_cached: Option<bool>,
    history: Option<HistoryReadiness>,
    mentions_cached: bool,
}

#[tauri::command]
async fn offline_readiness(app: State<'_, App>, id: i64) -> Result<OfflineReadiness> {
    let root = app.rust_cache.clone();
    let history_cache = app.history_cache.clone();
    let (workspace, cached, commits, mentions_cached) = local_storage(app, move |store| {
        let workspace = store.workspace(id)?;
        let mentions = store.mention_candidates(&workspace.snapshot.pull.key())?;
        Ok((
            workspace,
            store.cached_context_paths(id)?,
            store.comparison_commits(id)?,
            matches!(mentions, Some(CachedMentions::Profiles(_))),
        ))
    })
    .await?;
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = &workspace.snapshot;
        let root = rust_source::cache_path(&root, snapshot).ok();
        let ranges_ready = commits.is_some()
            && history::revision_path(&history_cache, snapshot).is_ok_and(|path| path.is_dir());
        let checkpoint_ready = workspace.last_reviewed_head.as_ref().map(|base| {
            workspace.cached_comparisons.contains(base)
                || (ranges_ready
                    && commits
                        .as_ref()
                        .is_some_and(|commits| commits.iter().any(|commit| commit.sha == *base)))
        });
        let mut result = OfflineReadiness {
            cached_context: vec![],
            missing_context: vec![],
            threads: match workspace.threads {
                Some(cache) if cache.head == snapshot.head && cache.base == snapshot.base => {
                    "ready"
                }
                Some(_) => "stale",
                None => "missing",
            },
            rust: if !snapshot
                .files
                .iter()
                .any(|file| file.path.ends_with(".rs") && file.status != "removed")
            {
                "none"
            } else if root
                .as_ref()
                .is_some_and(|root| root.join(rust_source::CARGO_PROJECT).is_file())
            {
                "dependencies"
            } else if root
                .as_ref()
                .is_some_and(|root| root.join(rust_source::PROJECT).is_file())
            {
                "source"
            } else {
                "missing"
            },
            history: commits.map(|commits| HistoryReadiness {
                ranges_ready,
                cached: commits
                    .iter()
                    .filter(|commit| workspace.cached_comparisons.contains(&commit.sha))
                    .count(),
                total: commits.len(),
            }),
            comparison_cached: checkpoint_ready,
            mentions_cached,
        };
        for file in snapshot.files.iter().filter(|file| file.can_expand()) {
            let available = cached.contains(&file.path)
                || root
                    .as_ref()
                    .and_then(|root| rust_source::cached_source(root, &file.path))
                    .is_some_and(|source| source_matches_diff(&source, file));
            if available {
                result.cached_context.push(file.path.clone());
            } else {
                result.missing_context.push(file.path.clone());
            }
        }
        result
    })
    .await
    .map_err(|_| "Could not inspect the offline cache.".into())
}

#[tauri::command]
async fn cache_offline_context(app: State<'_, App>, id: i64, paths: HashSet<String>) -> Result<()> {
    let _guard = app.review_work.lock().await;
    let snapshot = with_store(&app.store, move |store| store.snapshot(id)).await?;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    let metadata = github.metadata(&snapshot.pull).await?;
    prefetch_context(&app.store, &github, id, &snapshot, &metadata.head, &paths).await
}

async fn prefetch_context(
    database: &Arc<Mutex<Store>>,
    github: &GitHub<'_>,
    id: i64,
    snapshot: &model::Snapshot,
    head: &remote::Commit,
    requested: &HashSet<String>,
) -> Result<()> {
    const CONCURRENT_FILES: usize = 4;
    let cached = with_store(database, move |store| store.cached_context_paths(id)).await?;
    let files: Vec<_> = snapshot
        .files
        .iter()
        .filter(|file| {
            !cached.contains(&file.path) && requested.contains(&file.path) && file.can_expand()
        })
        .collect();
    for files in files.chunks(CONCURRENT_FILES) {
        let mut downloads = FuturesUnordered::new();
        for &file in files {
            downloads.push(async move {
                let source = github.file_source(snapshot, file, Some(head)).await.ok()?;
                source_matches_diff(&source, file).then(|| (file.path.clone(), source))
            });
        }
        let mut batch = Vec::with_capacity(files.len());
        while let Some(download) = downloads.next().await {
            batch.extend(download);
        }
        with_store(database, move |store| {
            for (path, source) in batch {
                store.save_file_context(id, &path, &source)?;
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tauri::command]
async fn summarize(app: State<'_, App>, id: i64) -> Result<Workspace> {
    let _guard = app.summary_work.lock().await;
    let mut snapshot = app.db()?.workspace(id)?.snapshot;
    if !snapshot.outline.is_empty() && snapshot.files.iter().all(|file| file.teaser.is_some()) {
        return app.db()?.workspace(id);
    }
    let auth = if let Some(base) = std::env::var_os(auth::SUMMARY_BASE_URL) {
        remote::summary_proxy(
            base.to_str().ok_or("Invalid summary API base URL.")?,
            remote::summary_model(),
        )?
    } else if app.db()?.use_codex_cli()? {
        codex::check_login().await?;
        auth::SummaryAuth::CodexCli
    } else {
        app.auth.summary_auth(&app.client).await?
    };
    let summarizer = remote::Summarizer::new(&app.client, auth).await?;
    let missing: Vec<_> = snapshot
        .files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| file.teaser.is_none().then_some(index))
        .collect();
    for batch in missing.chunks(12) {
        let result = remote::summarize_files(&summarizer, &snapshot, batch).await?;
        for (index, teaser) in result {
            snapshot.files[index].teaser = Some(teaser);
        }
        app.db()?.update_summary(id, &snapshot)?;
    }
    snapshot.outline = remote::summarize_outline(&summarizer, &snapshot).await?;
    let store = app.db()?;
    store.update_summary(id, &snapshot)?;
    store.workspace(id)
}

#[tauri::command]
async fn save_draft(
    app: State<'_, App>,
    snapshot: i64,
    id: String,
    anchor: Anchor,
    body: String,
    ready: Option<bool>,
    edit_body: Option<String>,
) -> Result<()> {
    Uuid::parse_str(&id).map_err(|_| "Invalid draft identifier.")?;
    if body.chars().count() > 65_536
        || edit_body
            .as_ref()
            .is_some_and(|text| text.chars().count() > 65_536)
    {
        return Err("This comment exceeds GitHub's size limit.".into());
    }
    local_storage(app, move |store| {
        let saved = store.snapshot(snapshot)?;
        if store.attempt(&saved.pull.key())?.is_some() {
            return Err("Check the previous publish attempt before editing these drafts.".into());
        }
        if !saved.has_anchor(&anchor) {
            return Err(if anchor.is_file() {
                "Choose a file in the downloaded PR."
            } else {
                "Choose commentable lines on the same side within one diff hunk."
            }
            .into());
        }
        store.put_draft(&Draft {
            id,
            snapshot,
            anchor,
            body,
            ready: ready.unwrap_or(true),
            edit_body,
        })
    })
    .await
}

#[tauri::command]
async fn expand_file_context(
    app: State<'_, App>,
    id: i64,
    path: String,
    allow_download: bool,
) -> Result<String> {
    let lookup = path.clone();
    if let Some(source) =
        local_storage(app.clone(), move |store| store.file_context(id, &lookup)).await?
    {
        return Ok(source);
    }
    let snapshot = local_storage(app.clone(), move |store| store.snapshot(id)).await?;
    let file = snapshot
        .files
        .iter()
        .find(|file| file.path == path && file.status != "removed" && !file.hunks.is_empty())
        .ok_or("More context is unavailable for this file.")?;
    if let Ok(root) = rust_source::cache_path(&app.rust_cache, &snapshot) {
        let path = path.clone();
        let source =
            tauri::async_runtime::spawn_blocking(move || rust_source::cached_source(&root, &path))
                .await
                .ok()
                .flatten();
        if let Some(source) = source.filter(|source| source_matches_diff(source, file)) {
            return cache_file_context(app, id, file.path.clone(), source).await;
        }
    }
    if !allow_download {
        return Err("Connect to GitHub to cache more context for this file.".into());
    }
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    let source = github.file_source(&snapshot, file, None).await?;
    if !source_matches_diff(&source, file) {
        return Err("Downloaded source does not match the saved diff.".into());
    }
    cache_file_context(app, id, path, source).await
}

fn source_matches_diff(source: &str, file: &model::File) -> bool {
    let lines: Vec<_> = source.lines().collect();
    file.hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter_map(|line| line.new.map(|n| (n, &line.text)))
        .all(|(number, text)| {
            lines.get(number.saturating_sub(1) as usize).copied()
                == Some(text.trim_end_matches('\r'))
        })
}

async fn cache_file_context(
    app: State<'_, App>,
    id: i64,
    path: String,
    source: String,
) -> Result<String> {
    local_storage(app, move |store| {
        store.save_file_context(id, &path, &source)?;
        Ok(source)
    })
    .await
}

#[tauri::command]
async fn delete_draft(app: State<'_, App>, snapshot: i64, id: String) -> Result<()> {
    local_storage(app, move |store| {
        let workspace = store.workspace(snapshot)?;
        if workspace.pending {
            return Err("Check the previous publish attempt before deleting drafts.".into());
        }
        if !workspace.drafts.iter().any(|draft| draft.id == id) {
            return Ok(());
        }
        store.delete_draft(&id)
    })
    .await
}

#[tauri::command]
async fn save_review(
    app: State<'_, App>,
    snapshot: i64,
    review: ReviewDraft,
    auto_done: Option<bool>,
    complete: Option<bool>,
) -> Result<store::ReviewProgress> {
    if review.body.chars().count() > 65_460 {
        return Err("This review summary exceeds GitHub's size limit.".into());
    }
    local_storage(app, move |store| {
        let workspace = store.workspace(snapshot)?;
        if workspace.pending {
            return Err("Check the previous publish attempt before editing this review.".into());
        }
        store.save_review_draft(&workspace, &review, auto_done, complete.unwrap_or(false))
    })
    .await
}

#[tauri::command]
async fn set_review_done(
    app: State<'_, App>,
    id: i64,
    done: bool,
) -> Result<store::ReviewProgress> {
    local_storage(app, move |store| store.set_review_done(id, done)).await
}

#[tauri::command]
async fn set_file_viewed(
    app: State<'_, App>,
    snapshot: i64,
    path: String,
    viewed: bool,
) -> Result<()> {
    local_storage(app, move |store| {
        if !store
            .workspace(snapshot)?
            .snapshot
            .files
            .iter()
            .any(|file| file.path == path)
        {
            return Err("This file is outside the downloaded revision.".into());
        }
        store.set_file_viewed(snapshot, &path, viewed)
    })
    .await
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum PublishResult {
    Published {
        url: Option<String>,
        replies_sent: usize,
        thread_changes_sent: usize,
    },
    Partial {
        url: Option<String>,
        replies_sent: usize,
        replies_remaining: usize,
        thread_changes_sent: usize,
        thread_changes_remaining: usize,
        message: String,
    },
    Updated {
        workspace: Workspace,
    },
    Uncertain {
        message: String,
    },
    Cleared,
}

#[tauri::command]
async fn publish(app: State<'_, App>, id: i64) -> Result<PublishResult> {
    let _guard = app.review_work.lock().await;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    github.require_token()?;
    publish_whole_review(&app.store, &github, id).await
}

async fn publish_whole_review(
    database: &Arc<Mutex<Store>>,
    github: &GitHub<'_>,
    id: i64,
) -> Result<PublishResult> {
    let mut workspace = lock_store(database)?.workspace(id)?;
    if workspace
        .pending_notice
        .as_deref()
        .is_some_and(|marker| marker.starts_with(store::FILE_COMMENT_MARKER))
    {
        match check_attempt(database, github, &workspace.snapshot.pull, false).await? {
            PublishResult::Cleared => workspace = lock_store(database)?.workspace(id)?,
            outcome => return Ok(outcome),
        }
    }
    let threads: Vec<_> = workspace
        .replies
        .iter()
        .filter(|draft| !draft.body.trim().is_empty() || draft.marker.is_some())
        .map(|draft| draft.thread)
        .collect();
    let resolutions_only = !workspace.thread_resolutions.is_empty()
        && workspace.review.body.trim().is_empty()
        && threads.is_empty()
        && workspace
            .drafts
            .iter()
            .all(|draft| draft.body.trim().is_empty() && !draft.unfinished());
    let previous_url = workspace.review_url;
    let snapshot = workspace.snapshot;
    let url = if workspace.pending {
        match check_attempt(database, github, &snapshot.pull, false).await? {
            PublishResult::Published { url, .. } => url,
            outcome => return Ok(outcome),
        }
    } else if resolutions_only {
        None
    } else {
        if workspace.review.body.trim().is_empty() {
            return Err("Add a review summary before publishing.".into());
        }
        if workspace.drafts.iter().any(Draft::unfinished) {
            return Err("Finish open comments with Comment or Cancel before publishing.".into());
        }
        let metadata = github.metadata(&snapshot.pull).await?;
        if metadata.state != "open" {
            return Err("This PR is closed. Your drafts are still saved locally.".into());
        }
        if metadata.base.sha != snapshot.base || metadata.head.sha != snapshot.head {
            let refreshed = github.download(snapshot.pull, &metadata).await?;
            return Ok(PublishResult::Updated {
                workspace: save_download(database, Some(id), refreshed).await?,
            });
        }
        if workspace
            .drafts
            .iter()
            .any(|draft| draft.snapshot != id && !draft.body.trim().is_empty())
        {
            return Err(
                "Place or discard the drafts from the older revision before publishing.".into(),
            );
        }
        for draft in workspace
            .drafts
            .iter()
            .filter(|draft| draft.anchor.is_file() && !draft.body.trim().is_empty())
        {
            if let Some(outcome) = send_file_comment(database, github, &snapshot, draft).await? {
                return Ok(outcome);
            }
        }
        let own_review = workspace.review.event != ReviewEvent::Comment
            && github
                .is_review_author(metadata.author_login().unwrap_or(&snapshot.author))
                .await;
        match submit_review(database, github, id, &snapshot, own_review).await? {
            PublishResult::Published { url, .. } => url,
            outcome => return Ok(outcome),
        }
    };

    for (replies_sent, &thread) in threads.iter().enumerate() {
        if let Err(message) = send_thread_reply(database, github, id, thread, false).await {
            return Ok(PublishResult::Partial {
                url: url.or(previous_url),
                replies_sent,
                replies_remaining: threads.len() - replies_sent,
                thread_changes_sent: 0,
                thread_changes_remaining: workspace.thread_resolutions.len(),
                message,
            });
        }
    }
    let (thread_changes_sent, error) = sync_thread_resolutions(
        database,
        github,
        &snapshot.pull,
        &workspace.thread_resolutions,
    )
    .await;
    if let Some(message) = error {
        return Ok(PublishResult::Partial {
            url,
            replies_sent: threads.len(),
            replies_remaining: 0,
            thread_changes_sent,
            thread_changes_remaining: workspace.thread_resolutions.len() - thread_changes_sent,
            message,
        });
    }
    Ok(PublishResult::Published {
        url,
        replies_sent: threads.len(),
        thread_changes_sent,
    })
}

async fn sync_thread_resolutions(
    database: &Mutex<Store>,
    github: &GitHub<'_>,
    pull: &Pull,
    changes: &[model::ThreadResolutionDraft],
) -> (usize, Option<String>) {
    if changes.is_empty() {
        return (0, None);
    }
    let statuses = match github.review_thread_statuses(pull).await {
        Ok(statuses) => statuses,
        Err(error) => return (0, Some(error)),
    };
    let by_root: std::collections::HashMap<_, _> = statuses
        .into_iter()
        .map(|status| (status.root, status))
        .collect();
    let pr = pull.key();
    let mut sent = 0;
    let mut error = None;
    for change in changes {
        let result = async {
            let status = by_root
                .get(&change.thread)
                .ok_or("GitHub no longer lists this review thread.")?;
            if status.resolved != change.resolved {
                github
                    .set_thread_resolved(&status.id, change.resolved)
                    .await?;
            }
            lock_store(database)?.finish_thread_resolution(&pr, change.thread, change.resolved)
        }
        .await;
        match result {
            Ok(()) => sent += 1,
            Err(reason) => {
                error.get_or_insert_with(|| {
                    format!("Could not update thread {}. {reason}", change.thread)
                });
            }
        }
    }
    (sent, error)
}

async fn send_file_comment(
    database: &Mutex<Store>,
    github: &GitHub<'_>,
    snapshot: &model::Snapshot,
    draft: &Draft,
) -> Result<Option<PublishResult>> {
    let pr = snapshot.pull.key();
    let attempt = Attempt {
        marker: format!("{}{} -->", store::FILE_COMMENT_MARKER, Uuid::new_v4()),
        snapshot: draft.snapshot,
        draft_ids: vec![draft.id.clone()],
    };
    lock_store(database)?.begin(&pr, &attempt)?;
    let body = format!("{}\n\n{}", draft.body.trim(), attempt.marker);
    match github
        .post_file_comment(snapshot, &draft.anchor.path, &body)
        .await
    {
        Ok(_) => {
            lock_store(database)?.finish(&pr, &attempt, "")?;
            Ok(None)
        }
        Err(PublishError::Rejected(message)) => {
            lock_store(database)?.clear_attempt(&pr)?;
            Err(message)
        }
        Err(PublishError::Uncertain(message)) => Ok(Some(PublishResult::Uncertain { message })),
    }
}

async fn submit_review(
    database: &Mutex<Store>,
    github: &GitHub<'_>,
    id: i64,
    snapshot: &model::Snapshot,
    own_review: bool,
) -> Result<PublishResult> {
    let (attempt, drafts, review) = {
        let store = lock_store(database)?;
        let workspace = store.workspace(id)?;
        let mut drafts = workspace.drafts;
        if drafts.iter().any(Draft::unfinished) {
            return Err("Finish open comments with Comment or Cancel before publishing.".into());
        }
        let mut review = workspace.review;
        if review.body.trim().is_empty() {
            return Err("Add a review summary before publishing.".into());
        }
        if own_review && review.event != ReviewEvent::Comment {
            review.event = ReviewEvent::Comment;
            store.put_review(&snapshot.pull.key(), &review)?;
        }
        drafts.retain(|draft| !draft.anchor.is_file() && !draft.body.trim().is_empty());
        if drafts.iter().any(|draft| draft.snapshot != id) {
            return Err(
                "Place or discard the drafts from the older revision before publishing.".into(),
            );
        }
        let attempt = Attempt {
            marker: format!("<!-- maeppchen-review:{} -->", Uuid::new_v4()),
            snapshot: id,
            draft_ids: drafts.iter().map(|draft| draft.id.clone()).collect(),
        };
        store.begin(&snapshot.pull.key(), &attempt)?;
        (attempt, drafts, review)
    };

    match github
        .publish(snapshot, &attempt.marker, &drafts, &review)
        .await
    {
        Ok(review) => {
            let url = review.html_url;
            lock_store(database)?.finish(&snapshot.pull.key(), &attempt, &url)?;
            Ok(PublishResult::Published {
                url: Some(url),
                replies_sent: 0,
                thread_changes_sent: 0,
            })
        }
        Err(PublishError::Rejected(message)) => {
            lock_store(database)?.clear_attempt(&snapshot.pull.key())?;
            Err(message)
        }
        Err(PublishError::Uncertain(message)) => Ok(PublishResult::Uncertain { message }),
    }
}

async fn check_attempt(
    database: &Mutex<Store>,
    github: &GitHub<'_>,
    pull: &Pull,
    clear: bool,
) -> Result<PublishResult> {
    let pr = pull.key();
    let attempt = lock_store(database)?
        .attempt(&pr)?
        .ok_or("There is no outstanding review to check.")?;
    if attempt.is_file_comment() {
        let comments = github.review_comments(pull).await?;
        if comments
            .iter()
            .any(|comment| comment.body.contains(&attempt.marker))
        {
            lock_store(database)?.finish(&pr, &attempt, "")?;
            return Ok(PublishResult::Cleared);
        }
        if clear {
            lock_store(database)?.clear_attempt(&pr)?;
            return Ok(PublishResult::Cleared);
        }
        return Ok(PublishResult::Uncertain {
            message: "GitHub hasn’t confirmed the file comment. Check again, or unlock the draft after verifying the PR on GitHub.".into(),
        });
    }
    match github.find_review(pull, &attempt.marker).await? {
        Some(review) => {
            let url = review.html_url;
            lock_store(database)?.finish(&pr, &attempt, &url)?;
            Ok(PublishResult::Published { url: Some(url), replies_sent: 0, thread_changes_sent: 0 })
        }
        None if clear => {
            lock_store(database)?.clear_attempt(&pr)?;
            Ok(PublishResult::Cleared)
        }
        None => Ok(PublishResult::Uncertain {
            message: "GitHub hasn't returned a matching review. Your drafts are saved. Check again, or unlock them after verifying the PR on GitHub.".into(),
        }),
    }
}

#[tauri::command]
async fn unlock_drafts(app: State<'_, App>, id: i64) -> Result<PublishResult> {
    let _guard = app.review_work.lock().await;
    let pull = app.db()?.workspace(id)?.snapshot.pull;
    let github = GitHub::new(&app.client, app.auth.github_token(&app.client).await?);
    github.require_token()?;
    check_attempt(&app.store, &github, &pull, true).await
}

#[tauri::command]
async fn open_github(url: String) -> Result<()> {
    Pull::parse(&url)?;
    open_markdown_link(url).await
}

#[tauri::command]
async fn open_markdown_link(url: String) -> Result<()> {
    let url = reqwest::Url::parse(&url).map_err(|_| "Invalid link.")?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Only HTTP and HTTPS links can be opened.".into());
    }
    auth::open_browser(url.as_str()).await
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let (folder, cache) = match std::env::var_os("MAEPPCHEN_DATA_DIR") {
                Some(path) if !path.is_empty() => {
                    let folder = std::path::PathBuf::from(path);
                    let cache = folder.join("cache");
                    (folder, cache)
                }
                _ => (app.path().app_data_dir()?, app.path().app_cache_dir()?),
            };
            std::fs::create_dir_all(&folder)?;
            let store = Arc::new(Mutex::new(
                Store::open(&folder.join("maeppchen.sqlite3")).map_err(std::io::Error::other)?,
            ));
            let auth = Arc::new(Auth::new(Arc::clone(&store)).map_err(std::io::Error::other)?);
            app.manage(App {
                store,
                client: remote::client()?,
                auth,
                review_work: tokio::sync::Mutex::new(()),
                history_work: tokio::sync::Mutex::new(()),
                history_cache: folder.join("git-history"),
                summary_work: tokio::sync::Mutex::new(()),
                rust_hover: tokio::sync::Mutex::new(rust_hover::RustHover::default()),
                rust_prepare: tokio::sync::Mutex::new(()),
                rust_cache: cache.join("rust-sources"),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            settings,
            set_codex_cli,
            configure_github,
            connect_github_cli,
            open_github_setup,
            open_github_device,
            start_login,
            cancel_login,
            select_chatgpt,
            disconnect_account,
            library,
            delete_download,
            workspace,
            save_resume,
            set_review_notice_dismissed,
            mention_candidates,
            sync_review_threads,
            save_thread_reply,
            save_thread_resolution,
            publish_thread_reply,
            download,
            refresh_download,
            load_comparison,
            comparison_commits,
            cache_comparison_history,
            offline_readiness,
            cache_offline_context,
            summarize,
            save_draft,
            save_review,
            set_review_done,
            set_file_viewed,
            expand_file_context,
            delete_draft,
            publish,
            unlock_drafts,
            open_github,
            open_markdown_link,
            prepare_rust_hover,
            prepare_rust_dependencies,
            rust_token_hover,
            rust_token_definition,
            rust_definition_source,
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Mäppchen");
}
