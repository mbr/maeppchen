use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::model::{
    Anchor, CachedThreads, Comparison, Draft, MentionUser, ReplyDraft, ReviewDraft, Side, Snapshot,
};

pub type Result<T> = std::result::Result<T, String>;

fn db_error(error: rusqlite::Error) -> String {
    format!("Local storage: {error}")
}

fn encode<T: Serialize>(data: &T) -> Result<String> {
    serde_json::to_string(data).map_err(|error| error.to_string())
}

fn decode<T: for<'a> Deserialize<'a>>(data: &str) -> Result<T> {
    serde_json::from_str(data).map_err(|error| error.to_string())
}

pub struct Store(Connection);

#[derive(Deserialize)]
#[serde(untagged)]
pub enum CachedMentions {
    Profiles(Vec<MentionUser>),
    Logins(Vec<String>),
}

#[derive(Default, Deserialize, Serialize)]
pub struct GitHubPreferences {
    pub client_id: Option<String>,
    pub cli_account: Option<String>,
}

#[derive(Serialize)]
pub struct LibraryEntry {
    pub id: i64,
    pub label: String,
    pub title: String,
    pub resumable: bool,
    pub review_status: &'static str,
    #[serde(skip)]
    pub pull: crate::model::Pull,
    #[serde(skip)]
    pub head: String,
    pub incomplete_diff: bool,
    pub summary_cached: bool,
    pub threads_cached: bool,
    pub rust: Option<&'static str>,
}

#[derive(Serialize)]
pub struct ReviewProgress {
    pub done: bool,
    pub auto_done: bool,
    pub completed_once: bool,
}

impl Default for ReviewProgress {
    fn default() -> Self {
        Self {
            done: false,
            auto_done: true,
            completed_once: false,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingPosition {
    pub top: f64,
    pub line: Option<String>,
    pub line_offset: f64,
    pub path: Option<String>,
    pub file_offset: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeState {
    pub position: ReadingPosition,
    pub diff_mode: String,
    pub split_width: u8,
    pub collapsed_files: std::collections::BTreeMap<String, bool>,
    pub closed_directories: Vec<String>,
    pub horizontal_offsets: std::collections::BTreeMap<String, f64>,
}

#[derive(Serialize)]
pub struct Workspace {
    pub id: i64,
    pub snapshot: Snapshot,
    pub drafts: Vec<Draft>,
    pub review: ReviewDraft,
    pub viewed: Vec<String>,
    pub pending: bool,
    pub pending_notice: Option<String>,
    pub review_url: Option<String>,
    pub dismissed_notices: Vec<String>,
    pub last_reviewed_head: Option<String>,
    pub comparison_bases: Vec<String>,
    pub cached_comparisons: Vec<String>,
    pub cached_ranges: Vec<CachedRange>,
    pub resume: Option<ResumeState>,
    pub refresh: Option<RefreshReport>,
    pub threads: Option<CachedThreads>,
    pub replies: Vec<ReplyDraft>,
    pub thread_resolutions: Vec<crate::model::ThreadResolutionDraft>,
    pub progress: ReviewProgress,
}

#[derive(Serialize)]
pub struct CachedRange {
    base: String,
    end: String,
}

#[derive(Default, Deserialize, Serialize)]
pub struct RefreshReport {
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub carried_drafts: usize,
}

pub struct Attempt {
    pub marker: String,
    pub snapshot: i64,
    pub draft_ids: Vec<String>,
}

pub const FILE_COMMENT_MARKER: &str = "<!-- maeppchen-file:";

impl Attempt {
    pub fn is_file_comment(&self) -> bool {
        self.marker.starts_with(FILE_COMMENT_MARKER)
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path).map_err(db_error)?;
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .map_err(db_error)?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS snapshots (
               id INTEGER PRIMARY KEY,
               pr TEXT NOT NULL,
               base TEXT NOT NULL,
               head TEXT NOT NULL,
               title TEXT NOT NULL,
               data TEXT NOT NULL,
               seen INTEGER NOT NULL,
               review_url TEXT,
               UNIQUE(pr, base, head)
             );
             CREATE TABLE IF NOT EXISTS drafts (
               id TEXT PRIMARY KEY,
               snapshot INTEGER NOT NULL REFERENCES snapshots(id),
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS attempts (
               pr TEXT PRIMARY KEY,
               snapshot INTEGER NOT NULL REFERENCES snapshots(id),
               marker TEXT NOT NULL,
               draft_ids TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS preferences (
               name TEXT PRIMARY KEY,
               value INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS review_drafts (
               pr TEXT PRIMARY KEY,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS viewed_files (
               snapshot INTEGER NOT NULL REFERENCES snapshots(id),
               path TEXT NOT NULL,
               PRIMARY KEY(snapshot, path)
             );
             CREATE TABLE IF NOT EXISTS account_preferences (
               name TEXT PRIMARY KEY,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS review_positions (
               snapshot INTEGER PRIMARY KEY REFERENCES snapshots(id) ON DELETE CASCADE,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS review_notice_dismissals (
               snapshot INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
               kind TEXT NOT NULL,
               event TEXT NOT NULL,
               PRIMARY KEY(snapshot, kind, event)
             );
             CREATE TABLE IF NOT EXISTS comparisons (
               snapshot INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
               base TEXT NOT NULL,
               data TEXT NOT NULL,
               PRIMARY KEY(snapshot, base)
             );
             CREATE TABLE IF NOT EXISTS comparison_ranges (
               snapshot INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
               base TEXT NOT NULL,
               end_commit TEXT NOT NULL,
               data TEXT NOT NULL,
               PRIMARY KEY(snapshot, end_commit, base)
             );
             CREATE TABLE IF NOT EXISTS comparison_commit_lists (
               snapshot INTEGER PRIMARY KEY REFERENCES snapshots(id) ON DELETE CASCADE,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS file_context (
               snapshot INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
               path TEXT NOT NULL,
               source TEXT NOT NULL,
               PRIMARY KEY(snapshot, path)
             );
             CREATE TABLE IF NOT EXISTS review_progress (
               snapshot INTEGER PRIMARY KEY REFERENCES snapshots(id) ON DELETE CASCADE,
               done INTEGER NOT NULL,
               auto_done INTEGER NOT NULL,
               completed_once INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS refresh_reports (
               snapshot INTEGER PRIMARY KEY REFERENCES snapshots(id) ON DELETE CASCADE,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS review_threads (
               pr TEXT PRIMARY KEY,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS mention_candidates (
               pr TEXT PRIMARY KEY,
               data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS thread_resolution_drafts (
               pr TEXT NOT NULL,
               thread INTEGER NOT NULL,
               resolved INTEGER NOT NULL,
               PRIMARY KEY(pr, thread)
             );
             CREATE TABLE IF NOT EXISTS reply_drafts (
               pr TEXT NOT NULL,
               thread INTEGER NOT NULL,
               data TEXT NOT NULL,
               PRIMARY KEY(pr, thread)
             );",
            )
            .map_err(db_error)?;
        let migration = rusqlite::Transaction::new_unchecked(
            &connection,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        let has_completion_history: bool = migration
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info('review_progress') WHERE name='completed_once')",
                [],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if !has_completion_history {
            migration
                .execute_batch(
                    "ALTER TABLE review_progress ADD COLUMN completed_once INTEGER NOT NULL DEFAULT 0;
                     UPDATE review_progress SET completed_once=1 WHERE done=1;",
                )
                .map_err(db_error)?;
        }
        migration.commit().map_err(db_error)?;
        Ok(Self(connection))
    }

    pub fn use_codex_cli(&self) -> Result<bool> {
        self.0
            .query_row(
                "SELECT value FROM preferences WHERE name = 'codex_cli'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map(|value| value.unwrap_or(false))
            .map_err(db_error)
    }

    pub fn set_codex_cli(&self, enabled: bool) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO preferences(name, value) VALUES ('codex_cli', ?1)
             ON CONFLICT(name) DO UPDATE SET value=excluded.value",
                [enabled],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn github_preferences(&self) -> Result<Option<GitHubPreferences>> {
        let value = self
            .0
            .query_row(
                "SELECT data FROM account_preferences WHERE name = 'github'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?;
        value.map(|value| decode(&value)).transpose()
    }

    pub fn set_github_preferences(&self, preferences: &GitHubPreferences) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO account_preferences(name, data) VALUES ('github', ?1)
             ON CONFLICT(name) DO UPDATE SET data=excluded.data",
                [encode(preferences)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn active_chat_profile(&self) -> Result<Option<String>> {
        self.0
            .query_row(
                "SELECT data FROM account_preferences WHERE name = 'chatgpt_active'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)
    }

    pub fn set_active_chat_profile(&self, profile: &str) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO account_preferences(name, data) VALUES ('chatgpt_active', ?1)
             ON CONFLICT(name) DO UPDATE SET data=excluded.data",
                [profile],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn library(&self) -> Result<Vec<LibraryEntry>> {
        let mut statement = self
            .0
            .prepare(
                "SELECT id, pr, title, EXISTS (SELECT 1 FROM review_positions WHERE snapshot = snapshots.id),
                 json_extract(data,'$.pull.owner'), json_extract(data,'$.pull.repo'),
                 json_extract(data,'$.pull.number'), head,
                 EXISTS (SELECT 1 FROM json_each(snapshots.data,'$.files')
                    WHERE json_array_length(value,'$.hunks')=0
                    AND (json_extract(value,'$.additions')>0 OR json_extract(value,'$.deletions')>0)),
                 json_array_length(data,'$.outline')>0 AND NOT EXISTS (
                    SELECT 1 FROM json_each(snapshots.data,'$.files') WHERE json_extract(value,'$.teaser') IS NULL),
                 EXISTS (SELECT 1 FROM review_threads WHERE pr = snapshots.pr
                    AND json_extract(review_threads.data,'$.head')=snapshots.head
                    AND json_extract(review_threads.data,'$.base')=snapshots.base),
                 EXISTS (SELECT 1 FROM json_each(snapshots.data,'$.files')
                    WHERE json_extract(value,'$.path') LIKE '%.rs' AND json_extract(value,'$.status') <> 'removed'),
                 COALESCE((SELECT done FROM review_progress WHERE snapshot=snapshots.id),0),
                 EXISTS (SELECT 1 FROM drafts JOIN snapshots AS anchor ON anchor.id=drafts.snapshot WHERE anchor.pr=snapshots.pr)
                    OR EXISTS (SELECT 1 FROM viewed_files WHERE snapshot=snapshots.id)
                    OR EXISTS (SELECT 1 FROM reply_drafts WHERE pr=snapshots.pr)
                    OR EXISTS (SELECT 1 FROM review_drafts WHERE pr=snapshots.pr
                        AND (trim(json_extract(review_drafts.data,'$.body'))<>'' OR json_extract(review_drafts.data,'$.event')<>'COMMENT'))
                    OR EXISTS (SELECT 1 FROM refresh_reports WHERE snapshot=snapshots.id)
                    OR EXISTS (SELECT 1 FROM review_progress WHERE snapshot=snapshots.id)
                    OR review_url IS NOT NULL
                 FROM snapshots WHERE id = (
               SELECT current.id FROM snapshots AS current WHERE current.pr = snapshots.pr
               ORDER BY current.seen DESC, current.id DESC LIMIT 1
             ) ORDER BY seen DESC, id DESC",
            )
            .map_err(db_error)?;
        let entries = statement
            .query_map([], |row| {
                let resumable: bool = row.get(3)?;
                Ok(LibraryEntry {
                    id: row.get(0)?,
                    label: row.get(1)?,
                    title: row.get(2)?,
                    resumable,
                    review_status: if row.get::<_, bool>(12)? {
                        "done"
                    } else if resumable || row.get::<_, bool>(13)? {
                        "in_progress"
                    } else {
                        "not_started"
                    },
                    pull: crate::model::Pull {
                        owner: row.get(4)?,
                        repo: row.get(5)?,
                        number: row.get(6)?,
                    },
                    head: row.get(7)?,
                    incomplete_diff: row.get(8)?,
                    summary_cached: row.get(9)?,
                    threads_cached: row.get(10)?,
                    rust: row.get::<_, bool>(11)?.then_some("missing"),
                })
            })
            .map_err(db_error)?;
        entries.collect::<rusqlite::Result<_>>().map_err(db_error)
    }

    fn progress(&self, id: i64) -> Result<ReviewProgress> {
        self.0
            .query_row(
                "SELECT done,auto_done,completed_once FROM review_progress WHERE snapshot=?1",
                [id],
                |row| {
                    Ok(ReviewProgress {
                        done: row.get(0)?,
                        auto_done: row.get(1)?,
                        completed_once: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)
            .map(|saved| saved.unwrap_or_default())
    }

    fn save_progress(&self, id: i64, progress: &ReviewProgress) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO review_progress(snapshot,done,auto_done,completed_once) VALUES (?1,?2,?3,?4)",
                params![id, progress.done, progress.auto_done, progress.completed_once],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn set_review_done(&self, id: i64, done: bool) -> Result<ReviewProgress> {
        let mut progress = self.progress(id)?;
        if done && !progress.completed_once {
            return Err("Press Done in Draft review to mark the review complete.".into());
        }
        progress.done = done;
        self.save_progress(id, &progress)?;
        Ok(progress)
    }

    pub fn save_review_draft(
        &self,
        workspace: &Workspace,
        review: &ReviewDraft,
        auto_done: Option<bool>,
        complete: bool,
    ) -> Result<ReviewProgress> {
        let auto_done = auto_done.unwrap_or(workspace.progress.auto_done);
        let mark_done = complete && auto_done && !review.body.trim().is_empty();
        let progress = ReviewProgress {
            done: workspace.progress.done || mark_done,
            auto_done,
            completed_once: workspace.progress.completed_once || mark_done,
        };
        let tx = self.0.unchecked_transaction().map_err(db_error)?;
        self.put_review(&workspace.snapshot.pull.key(), review)?;
        self.save_progress(workspace.id, &progress)?;
        tx.commit().map_err(db_error)?;
        Ok(progress)
    }

    pub fn threads(&self, pr: &str) -> Result<Option<CachedThreads>> {
        self.0
            .query_row("SELECT data FROM review_threads WHERE pr=?1", [pr], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(db_error)?
            .map(|data| decode(&data))
            .transpose()
    }

    pub fn save_threads(&self, pr: &str, threads: &CachedThreads) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO review_threads(pr,data) VALUES (?1,?2)",
                params![pr, encode(threads)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    fn thread_resolutions(&self, pr: &str) -> Result<Vec<crate::model::ThreadResolutionDraft>> {
        self.0
            .prepare(
                "SELECT thread,resolved FROM thread_resolution_drafts WHERE pr=?1 ORDER BY thread",
            )
            .map_err(db_error)?
            .query_map([pr], |row| {
                Ok(crate::model::ThreadResolutionDraft {
                    thread: row.get(0)?,
                    resolved: row.get(1)?,
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    pub fn save_thread_resolution(&self, pr: &str, thread: u64, resolved: bool) -> Result<()> {
        let cache = self
            .threads(pr)?
            .ok_or("Download the review threads first.")?;
        if !cache
            .comments
            .iter()
            .any(|comment| comment.id == thread && comment.in_reply_to_id.is_none())
        {
            return Err("Download the review thread before changing its status.".into());
        }
        if cache
            .unresolved
            .as_ref()
            .is_some_and(|ids| resolved != ids.contains(&thread))
        {
            self.0
                .execute(
                    "DELETE FROM thread_resolution_drafts WHERE pr=?1 AND thread=?2",
                    params![pr, thread],
                )
                .map_err(db_error)?;
        } else {
            self.0
                .execute(
                    "INSERT INTO thread_resolution_drafts(pr,thread,resolved) VALUES (?1,?2,?3)
                 ON CONFLICT(pr,thread) DO UPDATE SET resolved=excluded.resolved",
                    params![pr, thread, resolved],
                )
                .map_err(db_error)?;
        }
        Ok(())
    }

    pub fn finish_thread_resolution(&self, pr: &str, thread: u64, resolved: bool) -> Result<()> {
        let tx = self.0.unchecked_transaction().map_err(db_error)?;
        if let Some(mut cache) = self.threads(pr)? {
            if let Some(unresolved) = &mut cache.unresolved {
                unresolved.retain(|id| *id != thread);
                if !resolved {
                    unresolved.push(thread);
                }
                self.save_threads(pr, &cache)?;
            }
        }
        self.0
            .execute(
                "DELETE FROM thread_resolution_drafts WHERE pr=?1 AND thread=?2 AND resolved=?3",
                params![pr, thread, resolved],
            )
            .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }

    pub fn save_reply(&self, pr: &str, reply: &ReplyDraft) -> Result<()> {
        if reply.body.is_empty() && reply.marker.is_none() {
            self.0
                .execute(
                    "DELETE FROM reply_drafts WHERE pr=?1 AND thread=?2",
                    params![pr, reply.thread],
                )
                .map_err(db_error)?;
        } else {
            self.0
                .execute(
                    "INSERT OR REPLACE INTO reply_drafts(pr,thread,data) VALUES (?1,?2,?3)",
                    params![pr, reply.thread, encode(reply)?],
                )
                .map_err(db_error)?;
        }
        Ok(())
    }

    pub fn finish_reply(
        &self,
        pr: &str,
        thread: u64,
        comment: crate::model::ReviewComment,
    ) -> Result<()> {
        let tx = self.0.unchecked_transaction().map_err(db_error)?;
        if let Some(mut cache) = self.threads(pr)? {
            if !cache
                .comments
                .iter()
                .any(|existing| existing.id == comment.id)
            {
                cache.comments.push(comment);
                self.save_threads(pr, &cache)?;
            }
        }
        self.save_reply(
            pr,
            &ReplyDraft {
                thread,
                body: String::new(),
                marker: None,
            },
        )?;
        tx.commit().map_err(db_error)
    }

    pub fn save_resume(&self, id: i64, resume: &ResumeState) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO review_positions(snapshot,data) VALUES (?1,?2)
             ON CONFLICT(snapshot) DO UPDATE SET data=excluded.data",
                params![id, encode(resume)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    fn resume(&self, id: i64) -> Result<Option<ResumeState>> {
        self.0
            .query_row(
                "SELECT data FROM review_positions WHERE snapshot=?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?
            .map(|data| decode(&data))
            .transpose()
    }

    pub fn latest_snapshot(&self, pr: &str) -> Result<Option<i64>> {
        self.0
            .query_row(
                "SELECT id FROM snapshots WHERE pr=?1 ORDER BY seen DESC, id DESC LIMIT 1",
                [pr],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)
    }

    pub fn put_revision(&self, previous: Option<i64>, snapshot: Snapshot) -> Result<i64> {
        let Some(previous) = previous else {
            return self.put_snapshot(snapshot);
        };
        let old = self.workspace(previous)?;
        if old.snapshot.base == snapshot.base && old.snapshot.head == snapshot.head {
            return self.put_snapshot(snapshot);
        }
        if old.pending {
            return Err(
                "Check the previous publish attempt before fetching a new revision.".into(),
            );
        }
        let old_files: std::collections::HashMap<_, _> = old
            .snapshot
            .files
            .iter()
            .map(|file| (file.path.as_str(), file))
            .collect();
        let paths: std::collections::HashSet<_> = snapshot
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        let mut report = RefreshReport {
            changed: snapshot
                .files
                .iter()
                .filter(|file| {
                    old_files
                        .get(file.path.as_str())
                        .is_none_or(|old| !file.same_diff(old))
                })
                .map(|file| file.path.clone())
                .collect(),
            removed: old
                .snapshot
                .files
                .iter()
                .filter(|file| !paths.contains(file.path.as_str()))
                .map(|file| file.path.clone())
                .collect(),
            carried_drafts: 0,
        };
        let tx = self.0.unchecked_transaction().map_err(db_error)?;
        let id = self.put_snapshot(snapshot.clone())?;
        self.save_progress(
            id,
            &ReviewProgress {
                done: false,
                auto_done: old.progress.auto_done,
                ..self.progress(id)?
            },
        )?;
        let changed: std::collections::HashSet<_> =
            report.changed.iter().map(String::as_str).collect();
        for path in &report.changed {
            self.set_file_viewed(id, path, false)?;
        }
        for path in &old.viewed {
            if paths.contains(path.as_str()) && !changed.contains(path.as_str()) {
                self.set_file_viewed(id, path, true)?;
            }
        }
        for mut draft in old
            .drafts
            .into_iter()
            .filter(|draft| draft.snapshot == previous)
        {
            if let Some(anchor) = snapshot.remap_anchor(&old.snapshot, &draft.anchor) {
                draft.anchor = anchor;
                draft.snapshot = id;
                self.put_draft(&draft)?;
                report.carried_drafts += 1;
            }
        }
        if let Some(mut resume) = old.resume {
            resume.collapsed_files.retain(|path, _| {
                paths.contains(path.as_str()) && !changed.contains(path.as_str())
            });
            resume.position.line = resume.position.line.as_deref().and_then(|key| {
                let (path, side, line) = serde_json::from_str::<(String, Side, u32)>(key).ok()?;
                let anchor = snapshot.remap_anchor(
                    &old.snapshot,
                    &Anchor {
                        path,
                        side,
                        line,
                        start_line: None,
                    },
                )?;
                resume.position.path = Some(anchor.path.clone());
                encode(&(anchor.path, anchor.side, anchor.line)).ok()
            });
            if resume
                .position
                .path
                .as_deref()
                .is_some_and(|path| !paths.contains(path))
            {
                resume.position.path = None;
                resume.position.top = 0.0;
                resume.position.file_offset = 0.0;
            }
            self.save_resume(id, &resume)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO refresh_reports(snapshot,data) VALUES (?1,?2)",
            params![id, encode(&report)?],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(id)
    }

    pub fn delete_pull(
        &mut self,
        id: i64,
        remove_sources: impl FnOnce(&[String]) -> Result<()>,
    ) -> Result<()> {
        let tx = self.0.transaction().map_err(db_error)?;
        let pr: String = tx
            .query_row("SELECT pr FROM snapshots WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        let heads =
            {
                let mut statement = tx.prepare(
                "SELECT DISTINCT head FROM snapshots AS removed WHERE pr=?1 AND NOT EXISTS (
                    SELECT 1 FROM snapshots AS kept WHERE kept.head=removed.head AND kept.pr<>?1
                    AND substr(kept.pr,1,instr(kept.pr,'#'))=substr(?1,1,instr(?1,'#'))
                )"
            ).map_err(db_error)?;
                let rows = statement
                    .query_map([&pr], |row| row.get(0))
                    .map_err(db_error)?;
                rows.collect::<rusqlite::Result<Vec<String>>>()
                    .map_err(db_error)?
            };
        for sql in [
            "DELETE FROM drafts WHERE snapshot IN (SELECT id FROM snapshots WHERE pr=?1)",
            "DELETE FROM viewed_files WHERE snapshot IN (SELECT id FROM snapshots WHERE pr=?1)",
            "DELETE FROM attempts WHERE pr=?1",
            "DELETE FROM review_drafts WHERE pr=?1",
            "DELETE FROM review_threads WHERE pr=?1",
            "DELETE FROM mention_candidates WHERE pr=?1",
            "DELETE FROM reply_drafts WHERE pr=?1",
            "DELETE FROM thread_resolution_drafts WHERE pr=?1",
            "DELETE FROM snapshots WHERE pr=?1",
        ] {
            tx.execute(sql, [&pr]).map_err(db_error)?;
        }
        remove_sources(&heads)?;
        tx.commit().map_err(db_error)?;
        // Secure deletion clears the removed records. Compact when no other
        // connection is holding the database open for a read.
        let _ = self.0.execute_batch("VACUUM");
        Ok(())
    }

    pub fn put_snapshot(&self, mut snapshot: Snapshot) -> Result<i64> {
        let pr = snapshot.pull.key();
        let existing: Option<String> = self
            .0
            .query_row(
                "SELECT data FROM snapshots WHERE pr=?1 AND base=?2 AND head=?3",
                params![pr, snapshot.base, snapshot.head],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(existing) = existing {
            let cached: Snapshot = decode(&existing)?;
            let mut files: std::collections::HashMap<_, _> = cached
                .files
                .into_iter()
                .map(|file| (file.path.clone(), file))
                .collect();
            for file in &mut snapshot.files {
                if let Some(saved) = files.remove(&file.path) {
                    file.teaser = saved.teaser;
                    if file.hunks.is_empty() {
                        file.hunks = saved.hunks;
                    }
                }
            }
            snapshot.outline = cached.outline;
        }
        self.0.query_row(
            "INSERT INTO snapshots (pr,base,head,title,data,seen)
             VALUES (?1,?2,?3,?4,?5,(SELECT COALESCE(MAX(seen),0)+1 FROM snapshots))
             ON CONFLICT(pr,base,head) DO UPDATE SET seen=excluded.seen,title=excluded.title,data=excluded.data
             RETURNING id",
            params![pr, snapshot.base, snapshot.head, snapshot.title, encode(&snapshot)?],
            |row| row.get(0),
        ).map_err(db_error)
    }

    pub fn update_summary(&self, id: i64, summary: &Snapshot) -> Result<()> {
        let data: String = self
            .0
            .query_row("SELECT data FROM snapshots WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        let mut snapshot: Snapshot = decode(&data)?;
        let teasers: std::collections::HashMap<_, _> = summary
            .files
            .iter()
            .filter_map(|file| file.teaser.as_ref().map(|teaser| (&file.path, teaser)))
            .collect();
        for file in &mut snapshot.files {
            if let Some(teaser) = teasers.get(&file.path) {
                file.teaser = Some((*teaser).clone());
            }
        }
        if !summary.outline.is_empty() {
            snapshot.outline.clone_from(&summary.outline);
        }
        self.0
            .execute(
                "UPDATE snapshots SET data=?1 WHERE id=?2",
                params![encode(&snapshot)?, id],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn put_review(&self, pr: &str, review: &ReviewDraft) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO review_drafts(pr, data) VALUES (?1, ?2)
             ON CONFLICT(pr) DO UPDATE SET data=excluded.data",
                params![pr, encode(review)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn set_file_viewed(&self, snapshot: i64, path: &str, viewed: bool) -> Result<()> {
        if viewed {
            self.0.execute(
                "INSERT OR IGNORE INTO viewed_files(snapshot, path) VALUES (?1, ?2)",
                params![snapshot, path],
            )
        } else {
            self.0.execute(
                "DELETE FROM viewed_files WHERE snapshot=?1 AND path=?2",
                params![snapshot, path],
            )
        }
        .map_err(db_error)?;
        Ok(())
    }

    pub fn workspace(&self, id: i64) -> Result<Workspace> {
        let (pr, data, review_url): (String, String, Option<String>) = self
            .0
            .query_row(
                "SELECT pr,data,review_url FROM snapshots WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(db_error)?;
        let mut statement = self
            .0
            .prepare(
                "SELECT drafts.data FROM drafts JOIN snapshots ON snapshots.id=drafts.snapshot
             WHERE snapshots.pr=?1 ORDER BY drafts.rowid",
            )
            .map_err(db_error)?;
        let drafts = statement
            .query_map([&pr], |row| row.get::<_, String>(0))
            .map_err(db_error)?
            .map(|row| decode(&row.map_err(db_error)?))
            .collect::<Result<_>>()?;
        let review = self
            .0
            .query_row("SELECT data FROM review_drafts WHERE pr=?1", [&pr], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(db_error)?
            .map(|data| decode(&data))
            .transpose()?
            .unwrap_or_default();
        let mut viewed_statement = self
            .0
            .prepare("SELECT path FROM viewed_files WHERE snapshot=?1")
            .map_err(db_error)?;
        let viewed = viewed_statement
            .query_map([id], |row| row.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let mut reply_statement = self
            .0
            .prepare("SELECT data FROM reply_drafts WHERE pr=?1 ORDER BY thread")
            .map_err(db_error)?;
        let replies = reply_statement
            .query_map([&pr], |row| row.get::<_, String>(0))
            .map_err(db_error)?
            .map(|row| decode(&row.map_err(db_error)?))
            .collect::<Result<_>>()?;
        let progress = self.progress(id)?;
        let pending_notice = self.attempt(&pr)?.map(|attempt| attempt.marker);
        let dismissed_notices = self
            .0
            .prepare(
                "SELECT kind FROM review_notice_dismissals WHERE snapshot=?1 AND (
                    kind IN ('refresh', 'older')
                    OR (kind='receipt' AND event=?2)
                    OR (kind='pending' AND event=?3)
                 )",
            )
            .map_err(db_error)?
            .query_map(params![id, review_url, pending_notice], |row| row.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let snapshot: Snapshot = decode(&data)?;
        let last_reviewed_head = self
            .0
            .query_row(
                "SELECT s.head FROM snapshots s LEFT JOIN review_progress r ON r.snapshot=s.id
             WHERE s.pr=?1 AND s.id<?2 AND s.head<>?3 AND (r.done=1 OR s.review_url IS NOT NULL)
             ORDER BY s.id DESC LIMIT 1",
                params![pr, id, snapshot.head],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let cached_comparisons: Vec<String> = self
            .0
            .prepare("SELECT base FROM comparisons WHERE snapshot=?1")
            .map_err(db_error)?
            .query_map([id], |row| row.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let cached_ranges = self
            .0
            .prepare("SELECT base, end_commit FROM comparison_ranges WHERE snapshot=?1")
            .map_err(db_error)?
            .query_map([id], |row| {
                Ok(CachedRange {
                    base: row.get(0)?,
                    end: row.get(1)?,
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let comparison_bases = self.0.prepare(
            "SELECT head FROM snapshots WHERE pr=?1 AND head<>?2 GROUP BY head ORDER BY MAX(id) DESC LIMIT 50"
        ).map_err(db_error)?.query_map(params![pr, snapshot.head], |row| row.get(0)).map_err(db_error)?
            .collect::<rusqlite::Result<_>>().map_err(db_error)?;
        Ok(Workspace {
            id,
            snapshot,
            drafts,
            review,
            viewed,
            pending: pending_notice.is_some(),
            pending_notice,
            review_url,
            dismissed_notices,
            last_reviewed_head,
            comparison_bases,
            cached_comparisons,
            cached_ranges,
            resume: self.resume(id)?,
            threads: self.threads(&pr)?,
            replies,
            thread_resolutions: self.thread_resolutions(&pr)?,
            progress,
            refresh: self
                .0
                .query_row(
                    "SELECT data FROM refresh_reports WHERE snapshot=?1",
                    [id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(db_error)?
                .map(|data| decode(&data))
                .transpose()?,
        })
    }

    pub fn comparison(&self, id: i64, base: &str) -> Result<Option<Comparison>> {
        self.comparison_at(id, base, None)
    }

    pub fn comparison_at(
        &self,
        id: i64,
        base: &str,
        end: Option<&str>,
    ) -> Result<Option<Comparison>> {
        let mut statement = self
            .0
            .prepare(
                "SELECT data FROM comparisons WHERE snapshot=?1 AND base LIKE ?2 AND ?3 IS NULL
                 UNION ALL
                 SELECT data FROM comparison_ranges WHERE snapshot=?1 AND base LIKE ?2 AND end_commit=?3
                 LIMIT 2",
            )
            .map_err(db_error)?;
        let mut rows = statement
            .query(params![id, format!("{base}%"), end])
            .map_err(db_error)?;
        let Some(row) = rows.next().map_err(db_error)? else {
            return Ok(None);
        };
        let data = row.get::<_, String>(0).map_err(db_error)?;
        if rows.next().map_err(db_error)?.is_some() {
            return Ok(None);
        }
        decode(&data).map(Some)
    }

    pub fn save_comparison(&self, id: i64, comparison: &Comparison) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO comparisons(snapshot,base,data) VALUES (?1,?2,?3)",
                params![id, comparison.base, encode(comparison)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn save_comparison_range(&self, id: i64, end: &str, comparison: &Comparison) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO comparison_ranges(snapshot,base,end_commit,data) VALUES (?1,?2,?3,?4)",
                params![id, comparison.base, end, encode(comparison)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn comparison_commits(
        &self,
        id: i64,
    ) -> Result<Option<Vec<crate::model::ComparisonCommit>>> {
        self.0
            .query_row(
                "SELECT data FROM comparison_commit_lists WHERE snapshot=?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?
            .map(|data| decode(&data))
            .transpose()
    }

    pub fn save_comparison_commits(
        &self,
        id: i64,
        commits: &[crate::model::ComparisonCommit],
    ) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO comparison_commit_lists(snapshot,data) VALUES (?1,?2)",
                params![id, encode(&commits)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn set_review_notice_dismissed(
        &self,
        id: i64,
        kind: &str,
        event: &str,
        dismissed: bool,
    ) -> Result<()> {
        let valid = match kind {
            "receipt" | "pending" => !event.is_empty() && event.len() <= 2048,
            "refresh" | "older" => event.is_empty(),
            _ => false,
        };
        if !valid {
            return Err("Invalid review notice.".into());
        }
        let statement = if dismissed {
            "INSERT OR IGNORE INTO review_notice_dismissals(snapshot, kind, event) VALUES (?1, ?2, ?3)"
        } else {
            "DELETE FROM review_notice_dismissals WHERE snapshot=?1 AND kind=?2 AND event=?3"
        };
        self.0
            .execute(statement, params![id, kind, event])
            .map_err(db_error)?;
        Ok(())
    }

    pub fn mention_candidates(&self, pr: &str) -> Result<Option<CachedMentions>> {
        let data: Option<String> = self
            .0
            .query_row(
                "SELECT data FROM mention_candidates WHERE pr=?1",
                [pr],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        data.as_deref().map(decode).transpose()
    }

    pub fn save_mention_candidates(&self, id: i64, pr: &str, users: &[MentionUser]) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO mention_candidates(pr,data) SELECT pr,?3 FROM snapshots WHERE id=?1 AND pr=?2",
            params![id, pr, encode(&users)?],
        ).map_err(db_error)?;
        Ok(())
    }

    pub fn snapshot(&self, id: i64) -> Result<Snapshot> {
        let data: String = self
            .0
            .query_row("SELECT data FROM snapshots WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        decode(&data)
    }

    pub fn file_context(&self, id: i64, path: &str) -> Result<Option<String>> {
        self.0
            .query_row(
                "SELECT source FROM file_context WHERE snapshot=?1 AND path=?2",
                params![id, path],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)
    }

    pub fn cached_context_paths(&self, id: i64) -> Result<std::collections::HashSet<String>> {
        self.0
            .prepare("SELECT path FROM file_context WHERE snapshot=?1")
            .map_err(db_error)?
            .query_map([id], |row| row.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    pub fn save_file_context(&self, id: i64, path: &str, source: &str) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO file_context(snapshot,path,source) VALUES (?1,?2,?3)",
                params![id, path, source],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn put_draft(&self, draft: &Draft) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO drafts(id,snapshot,data) VALUES (?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET snapshot=excluded.snapshot,data=excluded.data",
                params![draft.id, draft.snapshot, encode(draft)?],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn delete_draft(&self, id: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM drafts WHERE id=?1", [id])
            .map_err(db_error)?;
        Ok(())
    }

    pub fn attempt(&self, pr: &str) -> Result<Option<Attempt>> {
        let row: Option<(String, i64, String)> = self
            .0
            .query_row(
                "SELECT marker,snapshot,draft_ids FROM attempts WHERE pr=?1",
                [pr],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(db_error)?;
        row.map(|(marker, snapshot, data)| {
            Ok(Attempt {
                marker,
                snapshot,
                draft_ids: decode(&data)?,
            })
        })
        .transpose()
    }

    pub fn begin(&self, pr: &str, attempt: &Attempt) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO attempts(pr,snapshot,marker,draft_ids) VALUES (?1,?2,?3,?4)",
                params![
                    pr,
                    attempt.snapshot,
                    attempt.marker,
                    encode(&attempt.draft_ids)?
                ],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn clear_attempt(&self, pr: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM attempts WHERE pr=?1", [pr])
            .map_err(db_error)?;
        Ok(())
    }

    pub fn finish(&mut self, pr: &str, attempt: &Attempt, url: &str) -> Result<()> {
        let tx = self.0.transaction().map_err(db_error)?;
        if !attempt.is_file_comment() {
            tx.execute(
                "UPDATE snapshots SET review_url=?1 WHERE id=?2",
                params![url, attempt.snapshot],
            )
            .map_err(db_error)?;
            tx.execute("DELETE FROM review_drafts WHERE pr=?1", [pr])
                .map_err(db_error)?;
        }
        for id in &attempt.draft_ids {
            tx.execute("DELETE FROM drafts WHERE id=?1", [id])
                .map_err(db_error)?;
        }
        tx.execute("DELETE FROM attempts WHERE pr=?1", [pr])
            .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Anchor, Pull, Side};

    #[test]
    fn comparisons_use_a_completed_revision_and_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("maeppchen.sqlite3");
        let mut snapshot = Snapshot {
            pull: Pull::parse("https://github.com/lens/example/pull/20").unwrap(),
            title: "Review checkpoints".into(),
            description: String::new(),
            author: "reviewer".into(),
            base: "0".repeat(40),
            head: "a".repeat(40),
            files: vec![],
            outline: vec![],
        };
        let base = snapshot.head.clone();
        let store = Store::open(&database).unwrap();
        let reviewed = store.put_snapshot(snapshot.clone()).unwrap();
        store
            .save_review_draft(
                &store.workspace(reviewed).unwrap(),
                &ReviewDraft {
                    body: "Reviewed".into(),
                    ..ReviewDraft::default()
                },
                None,
                true,
            )
            .unwrap();
        snapshot.head = "b".repeat(40);
        store.put_snapshot(snapshot.clone()).unwrap();
        snapshot.head = "c".repeat(40);
        let current = store.put_snapshot(snapshot).unwrap();
        assert_eq!(
            store
                .workspace(current)
                .unwrap()
                .last_reviewed_head
                .as_deref(),
            Some(base.as_str())
        );
        store
            .save_comparison(
                current,
                &Comparison {
                    base: base.clone(),
                    files: vec![],
                },
            )
            .unwrap();
        let range_base = "d".repeat(40);
        let range_end = "b".repeat(40);
        store
            .save_comparison_range(
                current,
                &range_end,
                &Comparison {
                    base: range_base.clone(),
                    files: vec![],
                },
            )
            .unwrap();
        let commits = [crate::model::ComparisonCommit {
            sha: base.clone(),
            subject: "Previously reviewed".into(),
        }];
        store.save_comparison_commits(current, &commits).unwrap();
        drop(store);

        let mut store = Store::open(&database).unwrap();
        let saved_commits = store.comparison_commits(current).unwrap().unwrap();
        assert_eq!(saved_commits.len(), 1);
        assert_eq!(saved_commits[0].sha, base);
        assert_eq!(saved_commits[0].subject, "Previously reviewed");
        assert_eq!(
            store.comparison(current, &base[..7]).unwrap().unwrap().base,
            base
        );
        assert_eq!(store.workspace(current).unwrap().cached_comparisons, [base]);
        let ranges = store.workspace(current).unwrap().cached_ranges;
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].end, range_end);
        assert_eq!(
            store
                .comparison_at(current, "ddddddd", Some(&range_end))
                .unwrap()
                .unwrap()
                .base,
            range_base
        );
        assert!(store.comparison(current, "ddddddd").unwrap().is_none());
        store.delete_pull(current, |_| Ok(())).unwrap();
        assert!(store.comparison(current, "aaaaaaa").unwrap().is_none());
        assert!(store
            .comparison_at(current, "ddddddd", Some(&range_end))
            .unwrap()
            .is_none());
        assert!(store.comparison_commits(current).unwrap().is_none());
    }

    #[test]
    fn dismissals_survive_reopening_without_hiding_new_submission_events() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("maeppchen.sqlite3");
        let snapshot = Snapshot {
            pull: Pull::parse("https://github.com/lens/example/pull/20").unwrap(),
            title: "Review notices".into(),
            description: String::new(),
            author: "reviewer".into(),
            base: "base".into(),
            head: "head".into(),
            files: vec![],
            outline: vec![],
        };
        let pr = snapshot.pull.key();
        let mut store = Store::open(&path).unwrap();
        let id = store.put_snapshot(snapshot).unwrap();
        let attempt = |label: &str| Attempt {
            marker: label.into(),
            snapshot: id,
            draft_ids: vec![],
        };
        let first = attempt("first attempt");
        let first_url = "https://github.com/lens/example/pull/20#pullrequestreview-1";
        store.begin(&pr, &first).unwrap();
        store
            .set_review_notice_dismissed(id, "pending", &first.marker, true)
            .unwrap();
        assert!(store
            .workspace(id)
            .unwrap()
            .dismissed_notices
            .contains(&"pending".into()));
        store.finish(&pr, &first, first_url).unwrap();
        for (kind, event) in [("receipt", first_url), ("refresh", ""), ("older", "")] {
            store
                .set_review_notice_dismissed(id, kind, event, true)
                .unwrap();
        }
        let second = attempt("second attempt");
        store.begin(&pr, &second).unwrap();
        drop(store);

        let mut reopened = Store::open(&path).unwrap();
        let workspace = reopened.workspace(id).unwrap();
        assert_eq!(
            workspace.pending_notice.as_deref(),
            Some(second.marker.as_str())
        );
        let mut dismissed = workspace.dismissed_notices;
        dismissed.sort_unstable();
        assert_eq!(dismissed, ["older", "receipt", "refresh"]);
        reopened
            .set_review_notice_dismissed(id, "older", "", false)
            .unwrap();
        reopened
            .finish(
                &pr,
                &second,
                "https://github.com/lens/example/pull/20#pullrequestreview-2",
            )
            .unwrap();
        assert_eq!(
            reopened.workspace(id).unwrap().dismissed_notices,
            ["refresh"]
        );
        reopened.delete_pull(id, |_| Ok(())).unwrap();
        let remaining: u64 = reopened
            .0
            .query_row("SELECT COUNT(*) FROM review_notice_dismissals", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn completion_is_local_to_the_revision_and_respects_the_summary_checkbox() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("maeppchen.sqlite3");
        let store = Store::open(&db).unwrap();
        let mut snapshot = Snapshot {
            pull: Pull::parse("https://github.com/lens/example/pull/42").unwrap(),
            title: "Review progress".into(),
            description: String::new(),
            author: "reviewer".into(),
            base: "base".into(),
            head: "first".into(),
            files: vec![],
            outline: vec![],
        };
        let id = store.put_revision(None, snapshot.clone()).unwrap();
        assert_eq!(store.library().unwrap()[0].review_status, "not_started");
        assert!(store.set_review_done(id, true).is_err());
        let workspace = store.workspace(id).unwrap();
        assert!(workspace.progress.auto_done);
        store
            .save_file_context(id, "fixture.rs", "cached source")
            .unwrap();
        let note = |body: &str| ReviewDraft {
            event: crate::model::ReviewEvent::Comment,
            body: body.into(),
        };
        assert!(
            !store
                .save_review_draft(&workspace, &note("Autosaved"), None, false)
                .unwrap()
                .done
        );
        assert!(
            !store
                .save_review_draft(&workspace, &note("  "), None, true)
                .unwrap()
                .done
        );
        assert_eq!(store.library().unwrap()[0].review_status, "in_progress");
        let workspace = store.workspace(id).unwrap();
        assert!(
            !store
                .save_review_draft(&workspace, &note("Still reviewing."), Some(false), true)
                .unwrap()
                .done
        );
        drop(store);

        let store = Store::open(&db).unwrap();
        assert_eq!(
            store.file_context(id, "fixture.rs").unwrap().as_deref(),
            Some("cached source")
        );
        let workspace = store.workspace(id).unwrap();
        assert!(!workspace.progress.auto_done);
        assert!(
            store
                .save_review_draft(&workspace, &workspace.review, Some(true), true)
                .unwrap()
                .done
        );
        assert_eq!(store.library().unwrap()[0].review_status, "done");
        store
            .0
            .execute_batch("ALTER TABLE review_progress DROP COLUMN completed_once;")
            .unwrap();
        drop(store);

        let store = Store::open(&db).unwrap();
        let reopened = store.set_review_done(id, false).unwrap();
        assert!(!reopened.done);
        assert!(reopened.completed_once);
        drop(store);

        let mut store = Store::open(&db).unwrap();
        let workspace = store.workspace(id).unwrap();
        assert!(workspace.progress.completed_once);
        let verdict_only = ReviewDraft {
            event: crate::model::ReviewEvent::Approve,
            body: workspace.review.body.clone(),
        };
        assert!(
            !store
                .save_review_draft(&workspace, &verdict_only, None, false)
                .unwrap()
                .done
        );
        store.set_review_done(id, true).unwrap();
        snapshot.head = "second".into();
        let newer = store.put_revision(Some(id), snapshot).unwrap();
        assert!(!store.workspace(newer).unwrap().progress.done);
        assert!(store.set_review_done(newer, true).is_err());
        assert!(store.workspace(id).unwrap().progress.done);
        assert_eq!(store.library().unwrap()[0].review_status, "in_progress");
        store.delete_pull(newer, |_| Ok(())).unwrap();
        assert!(store.file_context(id, "fixture.rs").unwrap().is_none());
        let saved: i64 = store
            .0
            .query_row("SELECT count(*) FROM review_progress", [], |row| row.get(0))
            .unwrap();
        assert_eq!(saved, 0);
    }

    #[test]
    fn refresh_carries_unique_anchors_and_unchanged_viewed_files_and_preserves_offline_data() {
        use crate::model::{File, Hunk, Line, ReviewComment};
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("maeppchen.sqlite3");
        let store = Store::open(&db).unwrap();
        let file = |path: &str, rows: &[(u32, &str)]| File {
            path: path.into(),
            previous_path: None,
            status: "added".into(),
            additions: rows.len(),
            deletions: 0,
            teaser: Some("Purpose".into()),
            blob: None,
            hunks: vec![Hunk {
                header: "@@".into(),
                lines: rows
                    .iter()
                    .map(|(number, text)| Line {
                        text: (*text).into(),
                        old: None,
                        new: Some(*number),
                    })
                    .collect(),
            }],
        };
        let mut snapshot = Snapshot {
            pull: Pull::parse("https://github.com/lens/example/pull/12").unwrap(),
            title: "Saved pull request".into(),
            description: String::new(),
            author: "reviewer".into(),
            base: "base".into(),
            head: "first".into(),
            outline: vec!["Summary".into()],
            files: vec![
                file("moved.rs", &[(1, "unique"), (2, "ambiguous")]),
                file("same.rs", &[(1, "stable")]),
            ],
        };
        let key = snapshot.pull.key();
        let first = store.put_revision(None, snapshot.clone()).unwrap();
        for path in ["same.rs", "moved.rs"] {
            store.set_file_viewed(first, path, true).unwrap();
        }
        for (line, text) in [(1, "unique"), (2, "ambiguous")] {
            store
                .put_draft(&Draft {
                    id: text.into(),
                    snapshot: first,
                    body: text.into(),
                    ready: true,
                    edit_body: None,
                    anchor: Anchor {
                        path: "moved.rs".into(),
                        side: Side::Right,
                        line,
                        start_line: None,
                    },
                })
                .unwrap();
        }
        store
            .save_resume(
                first,
                &ResumeState {
                    position: ReadingPosition {
                        top: 610.0,
                        line: Some(r#"["moved.rs","RIGHT",1]"#.into()),
                        line_offset: 45.0,
                        path: Some("moved.rs".into()),
                        file_offset: 125.0,
                    },
                    diff_mode: "split".into(),
                    split_width: 62,
                    collapsed_files: [("moved.rs".into(), true)].into(),
                    closed_directories: vec!["src".into()],
                    horizontal_offsets: [("RIGHT".into(), 40.0)].into(),
                },
            )
            .unwrap();
        let comment = ReviewComment {
            id: 123,
            in_reply_to_id: None,
            path: "moved.rs".into(),
            line: Some(1),
            original_line: Some(1),
            side: Some(Side::Right),
            subject_type: None,
            body: "Offline thread".into(),
            user: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        store
            .save_threads(
                &key,
                &CachedThreads {
                    head: "first".into(),
                    base: "base".into(),
                    comments: vec![comment.clone()],
                    unresolved: Some(vec![123]),
                },
            )
            .unwrap();
        store
            .save_reply(
                &key,
                &ReplyDraft {
                    thread: 123,
                    body: "Offline reply".into(),
                    marker: None,
                },
            )
            .unwrap();
        let entry = store.library().unwrap().remove(0);
        assert!(
            entry.resumable
                && entry.summary_cached
                && entry.threads_cached
                && !entry.incomplete_diff
        );
        assert_eq!(entry.rust, Some("missing"));
        snapshot.head = "second".into();
        snapshot.files[0] = file(
            "moved.rs",
            &[(11, "unique"), (12, "ambiguous"), (13, "ambiguous")],
        );
        let refreshed = store.put_revision(Some(first), snapshot).unwrap();
        let person = MentionUser {
            login: "teammate".into(),
            name: Some("Test Person".into()),
        };
        store
            .0
            .execute(
                "INSERT INTO mention_candidates(pr, data) VALUES (?1, ?2)",
                params![key, r#"["teammate"]"#],
            )
            .unwrap();
        assert!(matches!(
            store.mention_candidates(&key).unwrap(),
            Some(CachedMentions::Logins(logins)) if logins == ["teammate"]
        ));
        store
            .save_mention_candidates(first, &key, std::slice::from_ref(&person))
            .unwrap();
        store.save_thread_resolution(&key, 123, true).unwrap();
        store.save_thread_resolution(&key, 123, false).unwrap();
        assert!(store
            .workspace(first)
            .unwrap()
            .thread_resolutions
            .is_empty());
        store.save_thread_resolution(&key, 123, true).unwrap();
        drop(store);

        let mut store = Store::open(&db).unwrap();
        let workspace = store.workspace(refreshed).unwrap();
        assert!(matches!(
            store.mention_candidates(&key).unwrap(),
            Some(CachedMentions::Profiles(users)) if users == [person.clone()]
        ));
        assert_eq!(workspace.viewed, ["same.rs"]);
        assert_eq!(workspace.drafts[0].snapshot, refreshed);
        assert_eq!(workspace.drafts[0].anchor.line, 11);
        assert_eq!(workspace.drafts[1].snapshot, first);
        assert_eq!(workspace.refresh.unwrap().changed, ["moved.rs"]);
        let resume = workspace.resume.unwrap();
        assert_eq!(
            resume.position.line.as_deref(),
            Some(r#"["moved.rs","RIGHT",11]"#)
        );
        assert_eq!(resume.split_width, 62);
        assert!(resume.collapsed_files.is_empty());
        assert_eq!(
            workspace.threads.unwrap().comments[0].body,
            "Offline thread"
        );
        assert_eq!(workspace.thread_resolutions.len(), 1);
        assert!(workspace.thread_resolutions[0].resolved);
        store.finish_thread_resolution(&key, 123, true).unwrap();
        assert!(store
            .workspace(refreshed)
            .unwrap()
            .thread_resolutions
            .is_empty());
        assert!(store
            .threads(&key)
            .unwrap()
            .unwrap()
            .unresolved
            .unwrap()
            .is_empty());
        store.save_thread_resolution(&key, 123, false).unwrap();
        assert_eq!(workspace.replies[0].body, "Offline reply");
        assert!(!store.library().unwrap()[0].threads_cached);
        store
            .finish_reply(
                &key,
                123,
                ReviewComment {
                    id: 124,
                    in_reply_to_id: Some(123),
                    ..comment
                },
            )
            .unwrap();
        assert!(store.workspace(refreshed).unwrap().replies.is_empty());
        assert_eq!(store.threads(&key).unwrap().unwrap().comments.len(), 2);
        store.delete_pull(refreshed, |_| Ok(())).unwrap();
        store
            .save_mention_candidates(first, &key, &[person])
            .unwrap();
        for table in [
            "review_positions",
            "refresh_reports",
            "review_threads",
            "mention_candidates",
            "reply_drafts",
            "thread_resolution_drafts",
        ] {
            let rows: i64 = store
                .0
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(rows, 0, "{table}");
        }
    }

    #[test]
    fn drafts_and_publish_attempt_survive_reopening_until_confirmed() {
        let path =
            std::env::temp_dir().join(format!("maeppchen-test-{}.sqlite3", uuid::Uuid::new_v4()));
        let mut snapshot = Snapshot {
            pull: Pull::parse("https://github.com/lens/example/pull/20").unwrap(),
            title: "Add regression coverage".into(),
            description: String::new(),
            author: "reviewer".into(),
            base: "base".into(),
            head: "original".into(),
            files: vec![],
            outline: vec!["Adds a regression test".into()],
        };
        let store = Store::open(&path).unwrap();
        assert!(!store.use_codex_cli().unwrap());
        store.set_codex_cli(true).unwrap();
        let original = store.put_snapshot(snapshot.clone()).unwrap();
        let mut draft = Draft {
            id: "draft-1".into(),
            snapshot: original,
            anchor: Anchor {
                path: "example.rs".into(),
                side: Side::Left,
                line: 12,
                start_line: None,
            },
            body: "Does this cover the old behavior?".into(),
            ready: true,
            edit_body: None,
        };
        store.put_draft(&draft).unwrap();
        store.set_file_viewed(original, "example.rs", true).unwrap();
        store
            .put_review(
                &snapshot.pull.key(),
                &ReviewDraft {
                    body: "Please revise.".into(),
                    event: crate::model::ReviewEvent::RequestChanges,
                },
            )
            .unwrap();
        snapshot.head = "refreshed".into();
        let refreshed = store.put_snapshot(snapshot.clone()).unwrap();
        assert_eq!(store.library().unwrap()[0].id, refreshed);
        assert_eq!(
            store.workspace(refreshed).unwrap().drafts[0].snapshot,
            original
        );
        draft.snapshot = refreshed;
        draft.anchor.line = 14;
        store.put_draft(&draft).unwrap();
        let key = snapshot.pull.key();
        store
            .begin(
                &key,
                &Attempt {
                    marker: "review marker".into(),
                    snapshot: refreshed,
                    draft_ids: vec![draft.id.clone()],
                },
            )
            .unwrap();
        drop(store);

        let mut store = Store::open(&path).unwrap();
        assert!(store.use_codex_cli().unwrap());
        let reopened = store.workspace(refreshed).unwrap();
        assert_eq!(reopened.snapshot.outline, snapshot.outline);
        assert_eq!(reopened.review.body, "Please revise.");
        assert!(reopened.viewed.is_empty());
        assert_eq!(store.workspace(original).unwrap().viewed, ["example.rs"]);
        assert_eq!(reopened.drafts[0].body, draft.body);
        assert_eq!(reopened.drafts[0].anchor, draft.anchor);
        assert!(reopened.pending);
        let attempt = store.attempt(&key).unwrap().unwrap();
        assert_eq!(attempt.marker, "review marker");
        let url = "https://github.com/lens/example/pull/20#pullrequestreview-100";
        store.finish(&key, &attempt, url).unwrap();
        let confirmed = store.workspace(refreshed).unwrap();
        assert!(!confirmed.pending);
        assert!(confirmed.drafts.is_empty());
        assert!(confirmed.review.body.is_empty());
        assert_eq!(confirmed.review_url.as_deref(), Some(url));

        store.put_draft(&draft).unwrap();
        store.put_review(&key, &confirmed.review).unwrap();
        store.begin(&key, &attempt).unwrap();
        snapshot.pull.number += 1;
        let remaining = store.put_snapshot(snapshot).unwrap();
        assert!(store
            .delete_pull(refreshed, |_| Err("cache error".into()))
            .is_err());
        assert!(store.workspace(refreshed).unwrap().pending);
        store
            .delete_pull(refreshed, |heads| {
                assert_eq!(heads, ["original"]);
                Ok(())
            })
            .unwrap();
        assert!(store.workspace(original).is_err());
        assert!(store.workspace(refreshed).is_err());
        assert_eq!(store.library().unwrap()[0].id, remaining);
        for table in ["drafts", "review_drafts", "viewed_files", "attempts"] {
            let rows: i64 = store
                .0
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(rows, 0, "{table}");
        }
        drop(store);
        std::fs::remove_file(path).unwrap();
    }
}
