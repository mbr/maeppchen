use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

use crate::{
    model::{Comparison, File, Pull, Snapshot},
    remote::{recover_patches, valid_comparison_base},
    store::Result,
};

fn pull_path(root: &Path, pull: &Pull) -> PathBuf {
    root.join(format!("{}+{}+{}", pull.owner, pull.repo, pull.number))
}

pub fn revision_path(root: &Path, snapshot: &Snapshot) -> Result<PathBuf> {
    if !is_commit(&snapshot.base) || !is_commit(&snapshot.head) {
        return Err("The downloaded PR has an invalid commit SHA.".into());
    }
    Ok(pull_path(root, &snapshot.pull).join(format!("{}-{}", snapshot.base, snapshot.head)))
}

pub fn remove_pull(root: &Path, pull: &Pull) -> Result<()> {
    match std::fs::remove_dir_all(pull_path(root, pull)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Could not remove downloaded PR history: {error}")),
    }
}

fn is_commit(sha: &str) -> bool {
    sha.len() == 40 && valid_comparison_base(sha)
}

fn git(directory: &Path) -> Command {
    let binary = if let Some(path) = option_env!("MAEPPCHEN_GIT") {
        PathBuf::from(path)
    } else if cfg!(all(target_os = "macos", not(test))) {
        PathBuf::from("/usr/bin/git")
    } else {
        // Resolve Git before clearing PATH. Never search the PR cache for tools.
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("git"))
            .find(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("git"))
    };
    let mut command = Command::new(binary);
    command
        .current_dir(directory)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

pub async fn download(
    path: &Path,
    pull: &Pull,
    commits: &[String],
    token: Option<&str>,
) -> Result<()> {
    let url = format!("https://github.com/{}/{}.git", pull.owner, pull.repo);
    fetch(path, &url, commits, token).await
}

async fn fetch(path: &Path, url: &str, commits: &[String], token: Option<&str>) -> Result<()> {
    if commits.is_empty() || commits.iter().any(|sha| !is_commit(sha)) {
        return Err("The PR’s commit list contains an invalid SHA.".into());
    }
    if path.is_dir() {
        return Ok(());
    }
    let parent = path.parent().ok_or("Invalid PR history directory.")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Could not create the history cache: {error}"))?;
    let staging = tempfile::Builder::new()
        .prefix(".download-")
        .tempdir_in(parent)
        .map_err(|error| format!("Could not create the history cache: {error}"))?;
    if !git(staging.path())
        .args(["init", "--bare", "--quiet", "--template="])
        .status()
        .await
        .map_err(|_| {
            if cfg!(target_os = "macos") {
                "Could not start Git. Install the macOS Command Line Tools to download PR history."
            } else {
                "Could not start Git. Install Git and make sure it is on PATH to download PR history."
            }
        })?
        .success()
    {
        return Err("Could not initialize local Git storage for the PR.".into());
    }
    let mut command = git(staging.path());
    command.args([
        "-c",
        "http.followRedirects=false",
        "-c",
        "fetch.fsckObjects=true",
        "fetch",
        "--quiet",
        "--depth=1",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-auto-gc",
        "--no-write-fetch-head",
        "--stdin",
        url,
    ]);
    if let Some(token) = token {
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraHeader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!(
                    "Authorization: Basic {}",
                    STANDARD.encode(format!("x-access-token:{token}"))
                ),
            );
    }
    let refspecs: String = commits
        .iter()
        .map(|sha| format!("{sha}:refs/maeppchen/{sha}\n"))
        .collect();
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not start the Git history download.")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or("Could not send the PR commit list to Git.")?;
    let fetched = tokio::time::timeout(Duration::from_secs(600), async {
        stdin.write_all(refspecs.as_bytes()).await?;
        drop(stdin);
        child.wait().await
    })
    .await
    .map_err(|_| "The PR history download timed out.")?;
    if !fetched.is_ok_and(|status| status.success()) {
        return Err("Git could not fetch all PR commits. Check your connection and GitHub repository access.".into());
    }

    let refs = git(staging.path())
        .args(["for-each-ref", "--format=%(objectname)", "refs/maeppchen/"])
        .output()
        .await
        .map_err(|_| "Could not verify the downloaded PR history.")?;
    let received: std::collections::HashSet<_> = refs.stdout.split(|byte| *byte == b'\n').collect();
    if !refs.status.success() || commits.iter().any(|sha| !received.contains(sha.as_bytes())) {
        return Err("GitHub did not return all the requested PR commits.".into());
    }
    std::fs::rename(staging.path(), path)
        .map_err(|error| format!("Could not save downloaded PR history: {error}"))?;
    Ok(())
}

pub async fn compare(path: &Path, base: String, end: String) -> Result<Comparison> {
    if !is_commit(&base) || !is_commit(&end) {
        return Err("Invalid comparison endpoints.".into());
    }
    const MAX_DIFF_BYTES: u64 = 64 * 1024 * 1024;
    let mut child = git(path)
        .args([
            "diff",
            "--raw",
            "--numstat",
            "--patch",
            "-z",
            "--find-renames",
            "--unified=3",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &base,
            &end,
            "--",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not start Git to compare the downloaded commits.")?;
    let stdout = child
        .stdout
        .take()
        .ok_or("Could not read the Git comparison.")?;
    let mut output = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        stdout.take(MAX_DIFF_BYTES + 1).read_to_end(&mut output).await
            .map_err(|_| "Could not read the Git comparison.")?;
        if output.len() as u64 > MAX_DIFF_BYTES {
            return Err("The local comparison exceeds Mäppchen’s 64 MB diff limit.");
        }
        if !child.wait().await.is_ok_and(|status| status.success()) {
            return Err("Could not compare the downloaded commits. Check the PR history in Offline readiness.");
        }
        Ok(())
    }).await.map_err(|_| "The local comparison timed out.")??;
    let files = tauri::async_runtime::spawn_blocking(move || parse_diff(&output))
        .await
        .map_err(|_| "Local diff parsing was interrupted.")??;
    Ok(Comparison { base, files })
}

fn parse_diff(bytes: &[u8]) -> Result<Vec<File>> {
    let patch_start = bytes.windows(2).position(|pair| pair == b"\0\0");
    let metadata = patch_start.map_or(bytes, |index| &bytes[..=index]);
    let mut fields = metadata.split(|byte| *byte == b'\0').peekable();
    let next_path = |field: Option<&[u8]>| -> Option<String> {
        field
            .filter(|field| !field.is_empty())
            .map(|field| String::from_utf8_lossy(field).into_owned())
    };
    let mut files = Vec::new();
    while fields.peek().is_some_and(|field| field.starts_with(b":")) {
        let header = fields.next().unwrap();
        let status = header
            .split(|byte| *byte == b' ')
            .nth(4)
            .and_then(|marker| marker.first());
        let first = next_path(fields.next()).ok_or("Git returned an incomplete file path.")?;
        let moved = matches!(status, Some(b'R' | b'C'));
        let (path, previous_path) = if moved {
            (
                next_path(fields.next()).ok_or("Git returned an incomplete rename.")?,
                Some(first),
            )
        } else {
            (first, None)
        };
        let status = match status {
            Some(b'A') => "added",
            Some(b'D') => "removed",
            Some(b'R') => "renamed",
            Some(b'C') => "copied",
            _ => "modified",
        };
        files.push(File {
            path,
            previous_path,
            status: status.into(),
            additions: 0,
            deletions: 0,
            hunks: vec![],
            teaser: None,
            blob: None,
        });
    }
    for file in &mut files {
        // Raw and numstat records are returned in the same order.
        let stats = fields
            .next()
            .ok_or("Git returned incomplete line counts.")?;
        let mut parts = stats.splitn(3, |byte| *byte == b'\t');
        let count = |part: Option<&[u8]>| -> Option<usize> {
            let text = std::str::from_utf8(part?).ok()?;
            if text == "-" {
                Some(0)
            } else {
                text.parse().ok()
            }
        };
        file.additions = count(parts.next()).ok_or("Git returned an invalid addition count.")?;
        file.deletions = count(parts.next()).ok_or("Git returned an invalid deletion count.")?;
        if parts.next() == Some(b"") {
            fields.next();
            fields.next();
        }
    }
    if let Some(index) = patch_start {
        recover_patches(&mut files, &String::from_utf8_lossy(&bytes[index + 2..]));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn run(directory: &Path, args: &[&str]) -> String {
        let output = git(directory).args(args).output().await.unwrap();
        assert!(output.status.success(), "Git command failed: {args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    async fn commit(directory: &Path, subject: &str) -> String {
        run(directory, &["add", "-A"]).await;
        run(
            directory,
            &[
                "-c",
                "user.name=Mäppchen",
                "-c",
                "user.email=maeppchen@example.com",
                "commit",
                "-m",
                subject,
            ],
        )
        .await;
        run(directory, &["rev-parse", "HEAD"]).await
    }

    #[test]
    fn shallow_history_compares_any_saved_pair_without_the_source_repository() {
        tauri::async_runtime::block_on(async {
            let source = tempfile::tempdir().unwrap();
            let storage = tempfile::tempdir().unwrap();
            let directory = source.path();
            run(directory, &["init", "--template="]).await;
            let first = commit_initial(directory).await;
            std::fs::write(directory.join("main.rs"), "fn old() {}\nfn second() {}\n").unwrap();
            std::fs::rename(
                directory.join("rename from.txt"),
                directory.join("rename to.txt"),
            )
            .unwrap();
            std::fs::remove_file(directory.join("binary.dat")).unwrap();
            std::fs::remove_file(directory.join("remove.txt")).unwrap();
            std::fs::write(directory.join("fresh.txt"), "Added file\n").unwrap();
            let middle = commit(directory, "Middle").await;
            std::fs::write(
                directory.join("main.rs"),
                "fn old() {}\nfn final_version() {}\n",
            )
            .unwrap();
            let head = commit(directory, "Head").await;

            let snapshot = Snapshot {
                pull: Pull::parse("https://github.com/lens/test/pull/7").unwrap(),
                title: String::new(),
                description: String::new(),
                author: String::new(),
                base: "a".repeat(40),
                head: head.clone(),
                files: vec![],
                outline: vec![],
            };
            let path = revision_path(storage.path(), &snapshot).unwrap();
            let url = reqwest::Url::from_directory_path(directory).unwrap();
            fetch(
                &path,
                url.as_str(),
                &[first.clone(), middle.clone(), head.clone()],
                None,
            )
            .await
            .unwrap();
            drop(source);

            let comparison = compare(&path, first.clone(), middle.clone()).await.unwrap();
            let file = |name| {
                comparison
                    .files
                    .iter()
                    .find(|file| file.path == name)
                    .unwrap()
            };
            assert_eq!(
                file("rename to.txt").previous_path.as_deref(),
                Some("rename from.txt")
            );
            assert_eq!(file("binary.dat").status, "removed");
            assert!(file("binary.dat").hunks.is_empty());
            assert_eq!(file("remove.txt").hunks[0].lines[0].text, "Removed file");
            assert_eq!(file("fresh.txt").hunks[0].lines[0].text, "Added file");
            let code = file("main.rs");
            assert_eq!((code.additions, code.deletions), (1, 0));
            assert_eq!(code.hunks[0].lines.last().unwrap().text, "fn second() {}");

            let next = compare(&path, middle, head).await.unwrap();
            assert_eq!(next.files.len(), 1);
            assert_eq!(
                next.files[0].hunks[0].lines.last().unwrap().text,
                "fn final_version() {}"
            );
            assert!(compare(&path, first.clone(), first)
                .await
                .unwrap()
                .files
                .is_empty());

            remove_pull(storage.path(), &snapshot.pull).unwrap();
            assert!(!path.exists());
            assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 0);
        });
    }

    async fn commit_initial(directory: &Path) -> String {
        std::fs::write(directory.join("main.rs"), "fn old() {}\n").unwrap();
        std::fs::write(directory.join("rename from.txt"), "Unchanged contents\n").unwrap();
        std::fs::write(directory.join("remove.txt"), "Removed file\n").unwrap();
        std::fs::write(directory.join("binary.dat"), b"\0binary").unwrap();
        commit(directory, "Initial").await
    }
}
