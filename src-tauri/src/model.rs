use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MentionUser {
    pub login: String,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Pull {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl Pull {
    pub fn parse(input: &str) -> Result<Self, String> {
        let url =
            reqwest::Url::parse(input.trim()).map_err(|_| "Enter a GitHub pull request URL.")?;
        let parts: Vec<_> = url
            .path()
            .trim_end_matches('/')
            .split('/')
            .skip(1)
            .collect();
        let [owner, repo, "pull", number, rest @ ..] = parts.as_slice() else {
            return Err("Use a URL like https://github.com/owner/repo/pull/123.".into());
        };
        let valid_name = |value: &str| {
            !matches!(value, "" | "." | "..")
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        };
        if url.scheme() != "https"
            || url.host_str() != Some("github.com")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || !valid_name(owner)
            || !valid_name(repo)
            || !matches!(rest, [] | ["files" | "changes" | "commits" | "checks"])
        {
            return Err("Use a pull request URL on https://github.com.".into());
        }
        let number = number
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("Enter a valid pull request number.")?;
        Ok(Self {
            owner: owner.to_ascii_lowercase(),
            repo: repo.to_ascii_lowercase(),
            number,
        })
    }

    pub fn key(&self) -> String {
        format!("{}/{}#{}", self.owner, self.repo, self.number)
    }

    pub fn api_path(&self) -> String {
        format!("/repos/{}/{}/pulls/{}", self.owner, self.repo, self.number)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub pull: Pull,
    pub title: String,
    pub description: String,
    pub author: String,
    pub base: String,
    pub head: String,
    pub files: Vec<File>,
    pub outline: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Comparison {
    pub base: String,
    pub files: Vec<File>,
}

#[derive(Deserialize, Serialize)]
pub struct ComparisonCommit {
    pub sha: String,
    pub subject: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct File {
    pub path: String,
    pub previous_path: Option<String>,
    pub status: String,
    pub additions: usize,
    pub deletions: usize,
    pub hunks: Vec<Hunk>,
    pub teaser: Option<String>,
    #[serde(default)]
    pub blob: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Line {
    pub text: String,
    pub old: Option<u32>,
    pub new: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Anchor {
    pub path: String,
    pub side: Side,
    // A zero line number anchors the comment to the whole file.
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
}

impl Anchor {
    pub fn is_file(&self) -> bool {
        self.line == 0
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Draft {
    pub id: String,
    pub snapshot: i64,
    pub anchor: Anchor,
    pub body: String,
    #[serde(default = "confirmed_draft")]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_body: Option<String>,
}

fn confirmed_draft() -> bool {
    true
}

impl Draft {
    pub fn unfinished(&self) -> bool {
        self.edit_body.is_some() || (!self.ready && !self.body.trim().is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReviewComment {
    pub id: u64,
    pub in_reply_to_id: Option<u64>,
    pub path: String,
    pub line: Option<u32>,
    pub original_line: Option<u32>,
    pub side: Option<Side>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_type: Option<String>,
    pub body: String,
    pub user: Option<CommentUser>,
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CommentUser {
    pub login: String,
}

#[derive(Deserialize, Serialize)]
pub struct CachedThreads {
    pub head: String,
    pub base: String,
    pub comments: Vec<ReviewComment>,
    #[serde(default)]
    pub unresolved: Option<Vec<u64>>,
}

#[derive(Serialize)]
pub struct ThreadResolutionDraft {
    pub thread: u64,
    pub resolved: bool,
}

#[derive(Deserialize, Serialize)]
pub struct ReplyDraft {
    pub thread: u64,
    pub body: String,
    pub marker: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReviewEvent {
    #[default]
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ReviewDraft {
    pub event: ReviewEvent,
    pub body: String,
}

impl Snapshot {
    pub fn has_anchor(&self, anchor: &Anchor) -> bool {
        let Some(file) = self.files.iter().find(|file| file.path == anchor.path) else {
            return false;
        };
        if anchor.is_file() {
            return anchor.start_line.is_none();
        }
        if anchor.start_line.is_some_and(|start| start >= anchor.line) {
            return false;
        }
        file.hunks.iter().any(|hunk| {
            let has_line = |number| {
                hunk.lines.iter().any(|line| match anchor.side {
                    Side::Left => line.old == Some(number) && line.new.is_none(),
                    Side::Right => line.new == Some(number),
                })
            };
            has_line(anchor.line) && anchor.start_line.is_none_or(has_line)
        })
    }

    pub fn remap_anchor(&self, previous: &Self, anchor: &Anchor) -> Option<Anchor> {
        let old = previous
            .files
            .iter()
            .find(|file| file.path == anchor.path)?;
        let new = self
            .files
            .iter()
            .find(|file| file.path == anchor.path)
            .or_else(|| {
                let mut renamed = self
                    .files
                    .iter()
                    .filter(|file| file.previous_path.as_ref() == Some(&anchor.path));
                let file = renamed.next()?;
                renamed.next().is_none().then_some(file)
            })?;
        if anchor.is_file() {
            return Some(Anchor {
                path: new.path.clone(),
                ..anchor.clone()
            });
        }
        if new.same_diff(old) && self.has_anchor(anchor) {
            return Some(anchor.clone());
        }

        let left = anchor.side == Side::Left;
        let number = |line: &Line| if left { line.old } else { line.new };
        let start = anchor.start_line.unwrap_or(anchor.line);
        let signature: Vec<_> = old
            .hunks
            .iter()
            .find(|hunk| {
                [start, anchor.line]
                    .into_iter()
                    .all(|target| hunk.lines.iter().any(|line| number(line) == Some(target)))
            })?
            .lines
            .iter()
            .filter(|line| number(line).is_some_and(|num| (start..=anchor.line).contains(&num)))
            .map(|line| (line.text.as_str(), line.old.is_some(), line.new.is_some()))
            .collect();
        if signature.len() != usize::try_from(anchor.line.checked_sub(start)?).ok()? + 1 {
            return None;
        }

        let mut found = None;
        for hunk in &new.hunks {
            let lines: Vec<_> = hunk
                .lines
                .iter()
                .filter(|line| number(line).is_some())
                .collect();
            for span in lines.windows(signature.len()) {
                if !span.iter().zip(&signature).all(|(line, expected)| {
                    (line.text.as_str(), line.old.is_some(), line.new.is_some()) == *expected
                }) {
                    continue;
                }
                let candidate = Anchor {
                    path: new.path.clone(),
                    side: anchor.side.clone(),
                    line: number(span.last()?)?,
                    start_line: anchor.start_line.and_then(|_| number(span[0])),
                };
                if self.has_anchor(&candidate) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(candidate);
                }
            }
        }
        found
    }
}

impl File {
    pub fn can_expand(&self) -> bool {
        !matches!(self.status.as_str(), "added" | "removed") && !self.hunks.is_empty()
    }

    pub fn same_diff(&self, other: &Self) -> bool {
        self.path == other.path
            && self.previous_path == other.previous_path
            && self.status == other.status
            && self.additions == other.additions
            && self.deletions == other.deletions
            && self.hunks == other.hunks
            && match (&self.blob, &other.blob) {
                (Some(current), Some(previous)) => current == previous,
                _ => !self.hunks.is_empty(),
            }
    }
}

pub fn parse_patch(patch: &str, additions: usize, deletions: usize) -> Option<Vec<Hunk>> {
    fn range(value: &str, prefix: char) -> Option<(u32, u32)> {
        let value = value.strip_prefix(prefix)?;
        let (start, count) = value.split_once(',').unwrap_or((value, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    }

    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old, mut new, mut old_left, mut new_left) = (0u32, 0u32, 0u32, 0u32);
    let (mut found_additions, mut found_deletions) = (0, 0);

    for line in patch.split_terminator('\n') {
        if let Some(header) = line.strip_prefix("@@ ") {
            if old_left != 0 || new_left != 0 {
                return None;
            }
            let (ranges, _) = header.split_once(" @@")?;
            let (old_range, new_range) = ranges.split_once(' ')?;
            (old, old_left) = range(old_range, '-')?;
            (new, new_left) = range(new_range, '+')?;
            hunks.push(Hunk {
                header: line.to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        if line == "\\ No newline at end of file" {
            continue;
        }
        let hunk = hunks.last_mut()?;
        let prefix = line.as_bytes().first()?;
        let (old_number, new_number) = match prefix {
            b' ' | b'+' | b'-' => {
                let old_number = if *prefix != b'+' {
                    old_left = old_left.checked_sub(1)?;
                    let number = old;
                    old = old.checked_add(1)?;
                    Some(number)
                } else {
                    found_additions += 1;
                    None
                };
                let new_number = if *prefix != b'-' {
                    new_left = new_left.checked_sub(1)?;
                    let number = new;
                    new = new.checked_add(1)?;
                    Some(number)
                } else {
                    found_deletions += 1;
                    None
                };
                (old_number, new_number)
            }
            _ => return None,
        };
        hunk.lines.push(Line {
            text: line[1..].to_owned(),
            old: old_number,
            new: new_number,
        });
    }

    (old_left == 0 && new_left == 0 && found_additions == additions && found_deletions == deletions)
        .then_some(hunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_drafts_preserve_confirmation_and_pending_edits() {
        let mut data = serde_json::json!({
            "id": "legacy-draft",
            "snapshot": 1,
            "anchor": { "path": "src/lib.rs", "side": "RIGHT", "line": 3 },
            "body": "**Existing comment**"
        });
        let legacy: Draft = serde_json::from_value(data.clone()).unwrap();
        assert!(legacy.ready);
        assert!(!legacy.unfinished());

        data["ready"] = false.into();
        let composing: Draft = serde_json::from_value(data).unwrap();
        assert!(composing.unfinished());

        let mut editing = legacy;
        editing.edit_body = Some("Pending edit".into());
        let reopened: Draft =
            serde_json::from_str(&serde_json::to_string(&editing).unwrap()).unwrap();
        assert!(reopened.unfinished());
        assert_eq!(reopened.body, "**Existing comment**");
        assert_eq!(reopened.edit_body.as_deref(), Some("Pending edit"));
    }

    #[test]
    fn range_anchor_must_use_valid_endpoints_in_one_hunk() {
        let hunks = parse_patch(
            "@@ -3,3 +3,3 @@\n context\n-old\n+new\n tail\n@@ -10,0 +11 @@\n+another",
            2,
            1,
        )
        .unwrap();
        let snapshot = Snapshot {
            pull: Pull::parse("https://github.com/lens/example/pull/1").unwrap(),
            title: String::new(),
            description: String::new(),
            author: String::new(),
            base: "base".into(),
            head: "head".into(),
            outline: vec![],
            files: vec![File {
                blob: None,
                path: "file.txt".into(),
                previous_path: None,
                status: "modified".into(),
                additions: 2,
                deletions: 1,
                hunks,
                teaser: None,
            }],
        };
        let mut anchor: Anchor =
            serde_json::from_str(r#"{"path":"file.txt","side":"RIGHT","line":4}"#).unwrap();
        assert!(snapshot.has_anchor(&anchor));
        anchor.start_line = Some(3);
        assert!(snapshot.has_anchor(&anchor));
        anchor.line = 11;
        assert!(!snapshot.has_anchor(&anchor));
        anchor.line = 4;
        anchor.side = Side::Left;
        assert!(!snapshot.has_anchor(&anchor));

        anchor.line = 0;
        assert!(!snapshot.has_anchor(&anchor));
        anchor.start_line = None;
        assert!(snapshot.has_anchor(&anchor));
        let mut renamed = snapshot.clone();
        renamed.files[0].previous_path = Some("file.txt".into());
        renamed.files[0].path = "renamed.txt".into();
        renamed.files[0].hunks.clear();
        let remapped = renamed.remap_anchor(&snapshot, &anchor).unwrap();
        assert!(remapped.is_file() && renamed.has_anchor(&remapped));
        assert_eq!(remapped.path, "renamed.txt");
    }

    #[test]
    fn validates_urls_and_diff_coordinates() {
        assert_eq!(
            Pull::parse("https://github.com/Org/Repo/pull/6/files?x=1")
                .unwrap()
                .key(),
            "org/repo#6"
        );
        assert!(Pull::parse("https://github.com.example.org/a/b/pull/2").is_err());
        let hunks = parse_patch("@@ -5,2 +9,2 @@ section\n context\n-previous\n+replacement\n\\ No newline at end of file", 1, 1).unwrap();
        let lines = &hunks[0].lines;
        assert_eq!((lines[0].old, lines[0].new), (Some(5), Some(9)));
        assert_eq!((lines[1].old, lines[1].new), (Some(6), None));
        assert_eq!((lines[2].old, lines[2].new), (None, Some(10)));
        assert!(parse_patch("@@ -5,2 +9,2 @@\n context\n-previous", 1, 1).is_none());
        assert_eq!(
            parse_patch("@@ -0,0 +1 @@\n+first", 1, 0).unwrap()[0].lines[0].new,
            Some(1)
        );
    }
}
