use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::path::Path;
use uuid::Uuid;

const MAX_SIZE: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Images {
    pending: HashMap<String, String>,
    count: usize,
}

fn image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

// Never follow arbitrary model-provided filenames or file IDs. Only read an
// image saved by this exact tool and thread in the account's private home.
#[cfg(unix)]
fn saved(home: &Path, thread: &str, item: &str, path: &str) -> Option<Vec<u8>> {
    use std::{
        fs,
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    for id in [thread, item] {
        if id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return None;
        }
    }
    let file = Path::new(path);
    let ext = file.extension()?.to_str()?;
    let root = home.join("generated_images");
    let owner = root.join(thread);
    if !matches!(ext, "png" | "gif")
        || file != owner.join(format!("{item}.{ext}"))
        || !home.is_absolute()
        || file.canonicalize().ok()? != file
    {
        return None;
    }
    let before = fs::symlink_metadata(file).ok()?;
    if !before.is_file() || before.nlink() != 1 || before.len() > MAX_SIZE as u64 {
        return None;
    }
    let fd = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
        .ok()?;
    let now = fd.metadata().ok()?;
    if !now.is_file()
        || now.nlink() != 1
        || now.ino() != before.ino()
        || now.dev() != before.dev()
        || now.len() != before.len()
        || file.canonicalize().ok()? != file
    {
        return None;
    }
    let mut bytes = vec![];
    fd.take(MAX_SIZE as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() == before.len() as usize).then_some(bytes)
}

#[cfg(not(unix))]
fn saved(_: &Path, _: &str, _: &str, _: &str) -> Option<Vec<u8>> {
    // No reliable hard-link count check on all supported platforms.
    None
}

fn ready(output: &mut Value, item: &Value, home: &Path, thread: &str, id: &str) -> Option<String> {
    let bytes = if let Some(raw) = item["result"].as_str().filter(|s| !s.is_empty()) {
        if raw.len() > 4 * MAX_SIZE.div_ceil(3) {
            return None;
        }
        STANDARD.decode(raw).ok()?
    } else {
        saved(home, thread, id, item["savedPath"].as_str()?)?
    };
    if bytes.len() > MAX_SIZE {
        return None;
    }
    let (mime, ext) = image_type(&bytes)?;
    output["state"] = json!("ready");
    output["name"] = json!(format!("image-{}.{ext}", output["id"].as_str()?));
    output["mimeType"] = json!(mime);
    output["sizeBytes"] = json!(bytes.len());
    output["sha256"] = json!(format!("{:x}", Sha256::digest(&bytes)));
    Some(STANDARD.encode(bytes))
}

impl Images {
    pub(super) fn observe(
        &mut self,
        id: &str,
        item: &Value,
        done: bool,
        home: &Path,
        thread: &str,
    ) -> Option<Value> {
        let handle = if let Some(pending) = self.pending.get(id) {
            if !done {
                return None;
            }
            pending.clone()
        } else {
            if self.count >= 8 {
                return None;
            }
            self.count += 1;
            Uuid::new_v4().to_string()
        };
        let mut output = json!({"id":handle,"kind":"image","state":"generating"});
        if !done {
            self.pending.insert(id.to_owned(), handle);
        } else {
            self.pending.remove(id);
            if item["status"] == "completed"
                && item["failure"].is_null()
                && let Some(data) = ready(&mut output, item, home, thread, id)
            {
                let mut value = event("output", json!({"output":output}));
                value["data"]["base64"] = Value::String(data);
                return Some(value);
            }
            output["state"] = if matches!(item["status"].as_str(), Some("cancelled" | "canceled")) {
                json!("cancelled")
            } else {
                json!("failed")
            };
        }
        Some(event("output", json!({"output":output})))
    }

    pub(super) fn finish(self, status: &str) -> Vec<Value> {
        let state = if status == "cancelled" {
            "cancelled"
        } else {
            "failed"
        };
        self.pending
            .into_values()
            .map(|id| {
                event(
                    "output",
                    json!({"output":{"id":id,"kind":"image","state":state}}),
                )
            })
            .collect()
    }
}

#[test]
fn generation_emits_matching_ids_and_does_not_read_arbitrary_paths() {
    let mut images = Images::default();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let data = b"\x89PNG\r\n\x1a\n";
    let start = images
        .observe("item", &json!({}), false, home, "thread")
        .unwrap();
    let done = images
        .observe(
            "item",
            &json!({"status":"completed","result":STANDARD.encode(data)}),
            true,
            home,
            "thread",
        )
        .unwrap();
    assert_eq!(start["data"]["output"]["id"], done["data"]["output"]["id"]);
    assert_eq!(done["data"]["output"]["state"], "ready");
    let path = home.join("unrelated.png");
    std::fs::write(&path, data).unwrap();
    let blocked = images
        .observe(
            "bad",
            &json!({"status":"completed","savedPath":path}),
            true,
            home,
            "thread",
        )
        .unwrap();
    assert_eq!(blocked["data"]["output"]["state"], "failed");
    assert!(blocked["data"].get("base64").is_none());
}
