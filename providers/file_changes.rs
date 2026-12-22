//! Compact Codex file metadata shared by the provider and legacy diagnostic reader.
use serde::{Deserialize, Serialize};
use serde_json::Value;

// Keep event and snapshot sizes bounded even for a generated tree.
const MAX_FILES: usize = 24;
const MAX_PATH_BYTES: usize = 240;

#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Lines {
    additions: u32,
    deletions: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Add,
    Delete,
    Update,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Serialize, Deserialize)]
struct File {
    path: String,
    kind: Kind,
    lines: Option<Lines>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Changes {
    files: Vec<File>,
    file_count: u32,
    lines: Option<Lines>,
    partial: bool,
}

impl Changes {
    pub(crate) fn collect(changes: &[Value]) -> Option<Self> {
        if changes.is_empty() {
            return None;
        }
        let mut summary = Self {
            file_count: u32::try_from(changes.len()).ok()?,
            ..Self::default()
        };
        for change in changes {
            let kind = match change["kind"]["type"]
                .as_str()
                .or_else(|| change["kind"].as_str())
            {
                Some("add") => Kind::Add,
                Some("delete") => Kind::Delete,
                Some("update") => Kind::Update,
                _ => Kind::Unknown,
            };
            let lines = if change["truncated"] == true {
                None
            } else {
                change["diff"]
                    .as_str()
                    .or_else(|| change["unified_diff"].as_str())
                    .and_then(|diff| count(&kind, diff))
            };
            if let Some(stats) = &lines {
                let total = summary.lines.get_or_insert_default();
                total.additions = total.additions.checked_add(stats.additions)?;
                total.deletions = total.deletions.checked_add(stats.deletions)?;
            } else {
                summary.partial = true;
            }
            if summary.files.len() < MAX_FILES {
                let raw = change["path"].as_str().unwrap_or_default();
                let start = raw.ceil_char_boundary(raw.len().saturating_sub(MAX_PATH_BYTES));
                let mut path = raw[start..]
                    .replace('\\', "/")
                    .replace(char::is_control, "");
                if start > 0 {
                    path.insert(0, '…');
                }
                summary.files.push(File { path, kind, lines });
            }
        }
        Some(summary)
    }
}

impl TryFrom<&Value> for Changes {
    type Error = ();

    fn try_from(value: &Value) -> Result<Self, Self::Error> {
        let files = value["files"].as_array().ok_or(())?;
        if files.is_empty() || files.len() > MAX_FILES {
            return Err(());
        }
        let result: Self = serde_json::from_value(value.clone()).map_err(|_| ())?;
        (result.files.len() == (result.file_count as usize).min(MAX_FILES)
            && result.files.iter().all(|f| {
                f.path.len() <= MAX_PATH_BYTES + '…'.len_utf8()
                    && !f.path.contains(char::is_control)
            }))
        .then_some(result)
        .ok_or(())
    }
}

fn count(kind: &Kind, diff: &str) -> Option<Lines> {
    // Codex sends the file body for add/delete and a unified patch for update.
    match kind {
        Kind::Add => Some(Lines {
            additions: diff.lines().count().try_into().ok()?,
            deletions: 0,
        }),
        Kind::Delete => Some(Lines {
            additions: 0,
            deletions: diff.lines().count().try_into().ok()?,
        }),
        Kind::Update | Kind::Unknown => patch(diff),
    }
}

fn range(token: &str, sign: char) -> Option<usize> {
    let token = token.strip_prefix(sign)?;
    let (start, length) = token.split_once(',').unwrap_or((token, "1"));
    start.parse::<usize>().ok()?;
    length.parse().ok()
}

fn patch(diff: &str) -> Option<Lines> {
    let mut stats = Lines::default();
    let mut found = false;
    let (mut before, mut after) = (0usize, 0usize);
    for line in diff.lines() {
        if line.starts_with("@@ ") {
            if before != 0 || after != 0 {
                return None;
            }
            let mut fields = line.split_whitespace().skip(1);
            before = range(fields.next()?, '-')?;
            after = range(fields.next()?, '+')?;
            if fields.next()? != "@@" {
                return None;
            }
            found = true;
        } else if found {
            match line.as_bytes().first()? {
                b'+' => {
                    after = after.checked_sub(1)?;
                    stats.additions += 1;
                }
                b'-' => {
                    before = before.checked_sub(1)?;
                    stats.deletions += 1;
                }
                b' ' => {
                    before = before.checked_sub(1)?;
                    after = after.checked_sub(1)?;
                }
                b'\\' => (),
                _ => return None,
            }
        }
    }
    (found && before == 0 && after == 0).then_some(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_counts_complete_hunks_including_header_like_content() {
        let diff = "--- old\n+++ new\n@@ -3,2 +3,3 @@\n a\n---x\n+++y\n+z\n@@ -8 +9,0 @@\n-end\n\\ No newline at end of file\n";
        assert_eq!(
            patch(diff),
            Some(Lines {
                additions: 2,
                deletions: 2
            })
        );
        assert_eq!(patch("@@ -1 +1 @@\n-old\n"), None);
        assert_eq!(patch("Binary files differ"), None);
    }

    #[test]
    fn partial_batches_preserve_known_totals_and_limit_names() {
        let mut files =
            vec![json!({"kind":"add","path":"新".repeat(300),"diff":"a\nb\n"}); MAX_FILES];
        files.push(json!({"kind":{"type":"delete"},"diff":"old"}));
        files.push(json!({"kind":"update"}));
        let summary = Changes::collect(&files).unwrap();
        assert_eq!(summary.files.len(), MAX_FILES);
        assert_eq!(
            summary.lines,
            Some(Lines {
                additions: 48,
                deletions: 1
            })
        );
        assert!(summary.partial);
        assert!(Changes::try_from(&json!(summary)).is_ok());
        assert!(Changes::try_from(&json!({"files":[]})).is_err());
    }
}
