//! File tools are scoped to leased directories. Traverse one component per
//! capability, without following symlinks. No user-supplied shell command runs.
use super::*;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX_FILE: usize = 1024 * 1024;
type ToolResult<T> = std::result::Result<T, &'static str>;
const PATH_ERROR: &str = "Select a regular path within a leased worktree. Links and protected directories are unavailable.";
const READ_ERROR: &str = "Expected a readable UTF-8 text file of at most 1 MiB.";
const WRITE_ERROR: &str = "Could not apply the change. Inspect the file before retrying.";

pub(super) fn definitions() -> Vec<Value> {
    let path = json!({"type":"string","maxLength":2048});
    let text = json!({"type":"string","maxLength":32000});
    let start = json!({"type":"integer","minimum":0});
    vec![
        tools::schema(
            "read_file",
            "Read text starting at a character offset.",
            json!({
                "path":path,"offset":start,"length":{"type":"integer","minimum":1,"maximum":24000}
            }),
            &["path"],
        ),
        tools::schema(
            "list_directory",
            "List a page of directory entries.",
            json!({
                "path":path,"offset":start
            }),
            &[],
        ),
        tools::schema(
            "search_text",
            "Search for literal text in a directory.",
            json!({
                "path":path,"query":{"type":"string","minLength":1,"maxLength":1000}
            }),
            &["query"],
        ),
        tools::schema(
            "apply_patch",
            "With user approval, replace one unique occurrence of old_text. Use empty old_text only for a new file.",
            json!({
                "path":path,"old_text":text,"new_text":text
            }),
            &["path", "old_text", "new_text"],
        ),
    ]
}

fn safe(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains([':', '/', '\\', '\0'])
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            ".git" | ".codex" | ".agents"
        )
}

fn select(roots: &[PathBuf], raw: &str) -> ToolResult<PathBuf> {
    if raw.is_empty() || raw.len() > 2048 {
        return Err(PATH_ERROR);
    }
    let path = Path::new(raw);
    let (root, relative) = if path.is_absolute() {
        roots
            .iter()
            .find_map(|r| path.strip_prefix(r).ok().map(|p| (r, p)))
            .ok_or(PATH_ERROR)?
    } else {
        (roots.first().ok_or(PATH_ERROR)?, path)
    };
    if !root.is_absolute() || root.parent().is_none() {
        return Err(PATH_ERROR);
    }
    let mut full = root.clone();
    for component in relative.components() {
        match component {
            Component::CurDir => (),
            Component::Normal(name) if name.to_str().is_some_and(safe) => full.push(name),
            _ => return Err(PATH_ERROR),
        }
    }
    Ok(full)
}

fn directory(path: &Path) -> ToolResult<Dir> {
    // Core provides canonical absolute roots. Open even the ancestors
    // without following replacements made between lease and tool dispatch.
    let anchor = path
        .ancestors()
        .last()
        .filter(|p| p.is_absolute())
        .ok_or(PATH_ERROR)?;
    let mut dir = Dir::open_ambient_dir(anchor, ambient_authority()).map_err(|_| PATH_ERROR)?;
    for segment in path
        .strip_prefix(anchor)
        .map_err(|_| PATH_ERROR)?
        .components()
    {
        let Component::Normal(name) = segment else {
            return Err(PATH_ERROR);
        };
        dir = dir.open_dir_nofollow(name).map_err(|_| PATH_ERROR)?;
    }
    Ok(dir)
}

fn target(path: &Path) -> ToolResult<(Dir, &str)> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| safe(n))
        .ok_or(PATH_ERROR)?;
    Ok((directory(path.parent().ok_or(PATH_ERROR)?)?, name))
}

fn read(dir: &Dir, name: &str) -> ToolResult<(String, std::fs::Permissions)> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir
        .open_with(name, &opts)
        .map_err(|_| READ_ERROR)?
        .into_std();
    let info = file.metadata().map_err(|_| READ_ERROR)?;
    if !info.is_file() || info.len() > MAX_FILE as u64 {
        return Err(READ_ERROR);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if info.nlink() != 1 {
            return Err(PATH_ERROR);
        }
    }
    let mut text = String::new();
    file.take((MAX_FILE + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|_| READ_ERROR)?;
    if text.len() > MAX_FILE || text.contains('\0') {
        return Err(READ_ERROR);
    }
    Ok((text, info.permissions()))
}

fn page(dir: &Dir, offset: usize) -> ToolResult<Value> {
    let mut entries = vec![];
    for item in dir.entries().map_err(|_| PATH_ERROR)?.take(4097) {
        let item = item.map_err(|_| PATH_ERROR)?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if !safe(&name) {
            continue;
        }
        let kind = item.file_type().map_err(|_| PATH_ERROR)?;
        if kind.is_file() || kind.is_dir() {
            entries.push((name, kind.is_dir()));
        }
    }
    entries.sort_unstable();
    let total = entries.len();
    let entries: Vec<_> = entries
        .into_iter()
        .skip(offset)
        .take(100)
        .map(|(name, dir)| json!({"name":name,"directory":dir}))
        .collect();
    Ok(json!({"entries":entries,"more":offset.saturating_add(100)<total}))
}

struct Search<'a> {
    query: &'a str,
    hits: Vec<Value>,
    items: usize,
    bytes: usize,
    truncated: bool,
}
impl Search<'_> {
    fn visit(&mut self, dir: &Dir, base: &Path, depth: u8) -> ToolResult<()> {
        for entry in dir.entries().map_err(|_| PATH_ERROR)? {
            if self.items >= 2000 || self.hits.len() >= 64 || self.bytes >= 8 * MAX_FILE {
                self.truncated = true;
                break;
            }
            self.items += 1;
            let Ok(item) = entry else { continue };
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if !safe(&name)
                || matches!(
                    name.as_str(),
                    "target" | "node_modules" | "dist" | "build" | ".next"
                )
            {
                continue;
            }
            let Ok(kind) = item.file_type() else { continue };
            let path = base.join(&name);
            if kind.is_dir() && depth < 12 {
                if let Ok(child) = dir.open_dir_nofollow(&name) {
                    let _ = self.visit(&child, &path, depth + 1);
                }
            } else if kind.is_file()
                && let Ok((text, _)) = read(dir, &name)
            {
                self.bytes += text.len();
                for (idx, line) in text.lines().enumerate() {
                    if line.contains(self.query) {
                        self.hits.push(json!({"path":path,"line":idx+1,"text":line.chars().take(240).collect::<String>()}));
                        if self.hits.len() >= 64 {
                            self.truncated = true;
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn inspect(name: &str, path: &Path, args: &Value) -> ToolResult<Value> {
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    match name {
        "read_file" => {
            let (dir, file) = target(path)?;
            let (text, _) = read(&dir, file)?;
            let length = args["length"].as_u64().unwrap_or(4000).clamp(1, 24000) as usize;
            let total = text.chars().count();
            let part: String = text.chars().skip(offset).take(length).collect();
            Ok(
                json!({"content":part,"totalCharacters":total,"truncated":offset.saturating_add(length)<total}),
            )
        }
        "list_directory" => page(&directory(path)?, offset),
        "search_text" => {
            let query = args["query"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1000)
                .ok_or("Supply a short search query.")?;
            let mut search = Search {
                query,
                hits: vec![],
                items: 0,
                bytes: 0,
                truncated: false,
            };
            search.visit(&directory(path)?, Path::new(""), 0)?;
            Ok(json!({"matches":search.hits,"truncated":search.truncated}))
        }
        _ => Err(PATH_ERROR),
    }
}

struct Change {
    path: PathBuf,
    expected: Option<String>,
    content: String,
}

impl Change {
    fn inspect(path: PathBuf, args: &Value) -> ToolResult<Self> {
        let (dir, name) = target(&path)?;
        let field = |key: &str| {
            args[key]
                .as_str()
                .filter(|s| s.len() <= 32000 && !s.contains('\0'))
                .ok_or("Supply two bounded text fields.")
        };
        let old = field("old_text")?;
        let new = field("new_text")?;
        let (expected, content) = if old.is_empty() {
            if !matches!(dir.symlink_metadata(name),Err(e) if e.kind()==io::ErrorKind::NotFound) {
                return Err("The file already exists or is inaccessible.");
            }
            (None, new.to_owned())
        } else {
            let (text, permissions) = read(&dir, name)?;
            if permissions.readonly() || text.matches(old).count() != 1 {
                return Err("Expected one exact match in a writable file.");
            }
            let updated = text.replacen(old, new, 1);
            if updated.len() > MAX_FILE {
                return Err(WRITE_ERROR);
            }
            (Some(text), updated)
        };
        Ok(Self {
            path,
            expected,
            content,
        })
    }

    fn commit(self) -> ToolResult<Value> {
        let (dir, name) = target(&self.path)?;
        let temp = format!(".ollama-{}.tmp", id());
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true).follow(FollowSymlinks::No);
        let mut file = dir
            .open_with(&temp, &opts)
            .map_err(|_| WRITE_ERROR)?
            .into_std();
        let write = || -> ToolResult<()> {
            file.write_all(self.content.as_bytes())
                .map_err(|_| WRITE_ERROR)?;
            file.sync_all().map_err(|_| WRITE_ERROR)?;
            if let Some(expected) = self.expected {
                let (current, perm) = read(&dir, name)?;
                if current != expected || perm.readonly() {
                    return Err("The file changed after approval. Read it again.");
                }
                file.set_permissions(perm).map_err(|_| WRITE_ERROR)?;
                drop(file);
                dir.rename(&temp, &dir, name).map_err(|_| WRITE_ERROR)?;
            } else {
                drop(file);
                // Link rather than overwrite if a file appeared during approval.
                dir.hard_link(&temp, &dir, name).map_err(|_| WRITE_ERROR)?;
            }
            Ok(())
        };
        let result = write();
        let _ = dir.remove_file(&temp);
        result?;
        Ok(json!({"updated":self.path,"bytes":self.content.len()}))
    }
}

pub(super) async fn call(
    channel: &mut Channel,
    roots: &[PathBuf],
    name: &str,
    args: &Value,
) -> Result<(bool, String)> {
    let raw = match args.get("path") {
        Some(v) => v.as_str().unwrap_or(""),
        None if matches!(name, "list_directory" | "search_text") => ".",
        _ => "",
    };
    let path = match select(roots, raw) {
        Ok(v) => v,
        Err(e) => return Ok((false, e.into())),
    };
    if matches!(name, "read_file" | "apply_patch") && roots.contains(&path) {
        return Ok((false, PATH_ERROR.into()));
    }
    let input = args.clone();
    let result = if name == "apply_patch" {
        let change = tokio::task::spawn_blocking(move || Change::inspect(path, &input))
            .await
            .map_err(|_| CONFLICT)?;
        let change = match change {
            Ok(v) => v,
            Err(e) => return Ok((false, e.into())),
        };
        let answer=channel.request("item/fileChange/requestApproval",json!({
            "grantRoot":change.path,
            "reason":format!("Изменение одного файла. Заменить:\n{}\nНа:\n{}",args["old_text"].as_str().unwrap_or_default(),args["new_text"].as_str().unwrap_or_default())
        })).await?;
        if answer["decision"] != "accept" {
            return Ok((false, "The user declined this change.".into()));
        }
        // The user may have left this prompt open while Core revoked access.
        // Reconfirm the exact lease after approval and before writing.
        let root = roots
            .iter()
            .filter(|root| change.path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .ok_or(CONFLICT)?;
        let grant = channel
            .request(
                "item/permissions/requestApproval",
                json!({"permissions":{"fileSystem":{"write":[root]}}}),
            )
            .await?;
        if grant["scope"] != "turn" || grant["permissions"]["fileSystem"]["write"] != json!([root])
        {
            return Ok((false, "Core could not confirm the worktree lease.".into()));
        }
        // Join this bounded write even if cancellation has just been requested.
        tokio::task::spawn_blocking(move || change.commit())
            .await
            .map_err(|_| CONFLICT)?
    } else {
        let name = name.to_owned();
        tokio::task::spawn_blocking(move || inspect(&name, &path, &input))
            .await
            .map_err(|_| CONFLICT)?
    };
    Ok(match result {
        Ok(value) => (true, value.to_string()),
        Err(reason) => (false, reason.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn limits_to_worktrees_and_checks_the_approved_version() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let roots = vec![root.clone()];
        for path in [
            "../other",
            "a/../../other",
            ".git/config",
            ".codex/skills",
            "bad:stream",
        ] {
            assert!(select(&roots, path).is_err());
        }
        assert!(select(&roots, root.parent().unwrap().to_str().unwrap()).is_err());
        let file = select(&roots, "dummy.txt").unwrap();
        let create = json!({"old_text":"","new_text":"one"});
        Change::inspect(file.clone(), &create)
            .unwrap()
            .commit()
            .unwrap();
        assert!(Change::inspect(file.clone(), &create).is_err());
        let patch = json!({"old_text":"one","new_text":"two"});
        let pending = Change::inspect(file.clone(), &patch).unwrap();
        fs::write(&file, "different").unwrap();
        assert!(pending.commit().is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "different");
        fs::write(&file, "one").unwrap();
        Change::inspect(file.clone(), &patch)
            .unwrap()
            .commit()
            .unwrap();
        let read = inspect("read_file", &file, &json!({})).unwrap();
        assert_eq!(read["content"], "two");
        let hits = inspect("search_text", &root, &json!({"query":"two"})).unwrap();
        assert_eq!(hits["matches"][0]["path"], "dummy.txt");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_in_paths_and_at_the_leaf() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir(root.join("tree")).unwrap();
        fs::write(root.join("outside"), "untouched").unwrap();
        std::os::unix::fs::symlink(&root, root.join("tree/link")).unwrap();
        std::os::unix::fs::symlink(root.join("outside"), root.join("tree/file")).unwrap();
        for path in [root.join("tree/link/outside"), root.join("tree/file")] {
            assert!(inspect("read_file", &path, &json!({})).is_err());
            assert!(
                Change::inspect(path, &json!({"old_text":"untouched","new_text":"other"})).is_err()
            );
        }
        assert_eq!(
            fs::read_to_string(root.join("outside")).unwrap(),
            "untouched"
        );
    }
}
