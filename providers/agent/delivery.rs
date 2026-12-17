//! Agent v2 input staging and result handoff. The run journal contains
//! handles and digests only. User-supplied filenames are never paths.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::path::Path;
use tokio::{fs, io::AsyncWriteExt};

const CHUNK: usize = 512 * 1024;
const FILE: usize = 25 * 1024 * 1024;
const TURN: usize = 100 * 1024 * 1024;
const OUTPUT: usize = 32 * 1024 * 1024;
const TOO_LARGE: Problem = Problem(
    StatusCode::PAYLOAD_TOO_LARGE,
    "attachment_limit",
    "Превышен лимит вложений.",
);
const EXPIRED: Problem = Problem(
    StatusCode::GONE,
    "output_expired",
    "Срок передачи файла истёк.",
);

pub async fn expire(app: &App) -> Result<()> {
    sqlx::query("DELETE FROM outputs WHERE created<=unixepoch()-86400")
        .execute(&app.db)
        .await?;
    // Keep an upload together even when the chunk requests straddle a sweep.
    sqlx::query(
        "DELETE FROM uploads WHERE (owner,id) IN
        (SELECT owner,id FROM uploads GROUP BY owner,id HAVING MAX(created)<=unixepoch()-86400)",
    )
    .execute(&app.db)
    .await?;
    Ok(())
}

fn size(value: &Value) -> Result<usize> {
    let n = value["sizeBytes"].as_u64().ok_or(INVALID)?;
    if n > FILE as u64 {
        return Err(TOO_LARGE);
    }
    Ok(n as usize)
}

pub async fn write(
    app: &App,
    auth: &Auth,
    id: &str,
    index: usize,
    mut body: Value,
) -> Result<Value> {
    let len = size(&body)?;
    let count = len.div_ceil(CHUNK).max(1);
    if index >= count || body["count"] != count {
        return Err(INVALID);
    }
    let bytes = STANDARD
        .decode(body["data"].as_str().ok_or(INVALID)?)
        .map_err(|_| INVALID)?;
    if bytes.len() != (len - index * CHUNK).min(CHUNK) {
        return Err(INVALID);
    }
    let fields = body.as_object_mut().ok_or(INVALID)?;
    fields.remove("data");
    fields.remove("count");
    if fields
        .keys()
        .any(|k| !matches!(k.as_str(), "mediaType" | "name" | "digest" | "sizeBytes"))
    {
        return Err(INVALID);
    }
    let media = string(&body["mediaType"])?;
    let hash = string(&body["digest"])?;
    if media.len() > 128
        || !media.bytes().all(|c| c.is_ascii_graphic())
        || hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(INVALID);
    }
    if let Some(name) = body.get("name") {
        let name = string(name)?;
        if name.len() > 1024 || name.chars().any(char::is_control) {
            return Err(INVALID);
        }
    }
    let metadata = body.to_string();
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let first: Option<String> =
        sqlx::query_scalar("SELECT metadata FROM uploads WHERE owner=? AND id=? LIMIT 1")
            .bind(&auth.owner)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if first.is_some_and(|s| s != metadata) {
        return Err(CONFLICT);
    }
    // Identical retries are valid, including the final part after a lost
    // receipt. Never update bytes on conflict, even for an incomplete file.
    let added = sqlx::query(
        "INSERT INTO uploads(owner,id,metadata,part,payload)
        VALUES(?,?,?,?,?) ON CONFLICT(owner,id,part) DO UPDATE SET created=unixepoch()
        WHERE uploads.payload=excluded.payload",
    )
    .bind(&auth.owner)
    .bind(id)
    .bind(&metadata)
    .bind(index as i64)
    .bind(&bytes)
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() != 1 {
        return Err(CONFLICT);
    }
    let received: Vec<i64> =
        sqlx::query_scalar("SELECT part FROM uploads WHERE owner=? AND id=? ORDER BY part")
            .bind(&auth.owner)
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let attachment = if received.len() == count {
        let mut hasher = Sha256::new();
        let mut chunks =
            sqlx::query("SELECT payload FROM uploads WHERE owner=? AND id=? ORDER BY part")
                .bind(&auth.owner)
                .bind(id)
                .fetch(&mut *tx);
        use futures_util::TryStreamExt;
        while let Some(row) = chunks.try_next().await? {
            hasher.update(row.get::<&[u8], _>("payload"));
        }
        if format!("{:x}", hasher.finalize()) != hash {
            return Err(CONFLICT);
        }
        body["owner"] = auth.provider().clone();
        body["id"] = json!(id);
        body
    } else {
        Value::Null
    };
    tx.commit().await?;
    Ok(json!({"attachment":attachment,"received":received}))
}

async fn load(app: &App, job: &sessions::Job, reference: &Value) -> Result<Vec<u8>> {
    let id = uuid(string(&reference["id"])?)?;
    let provider = &job.auth["provider"];
    if ["appId", "installationId", "key", "implementationId"]
        .iter()
        .any(|k| reference["owner"][*k] != provider[*k])
    {
        return Err(DENIED);
    }
    let mut metadata = reference.clone();
    let fields = metadata.as_object_mut().ok_or(INVALID)?;
    fields.remove("id");
    fields.remove("owner");
    let metadata = metadata.to_string();
    let n = size(reference)?;
    let mut payload = Vec::with_capacity(n);
    let mut chunks = sqlx::query(
        "SELECT payload,metadata,part FROM uploads WHERE owner=? AND id=? ORDER BY part",
    )
    .bind(&job.owner)
    .bind(id)
    .fetch(&app.db);
    use futures_util::TryStreamExt;
    let mut next = 0;
    while let Some(row) = chunks.try_next().await? {
        if row.get::<&str, _>("metadata") != metadata || row.get::<i64, _>("part") != next {
            return Err(CONFLICT);
        }
        let bytes = row.get::<&[u8], _>("payload");
        if bytes.len() > n - payload.len() {
            return Err(CONFLICT);
        }
        payload.extend_from_slice(bytes);
        next += 1;
    }
    if next == 0 || payload.len() != n {
        return Err(MISSING);
    }
    if reference["digest"] != digest(&payload) {
        return Err(CONFLICT);
    }
    Ok(payload)
}

fn image_ext(media: &str, bytes: &[u8]) -> Option<&'static str> {
    match media {
        "image/png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Some("png"),
        "image/jpeg" if bytes.starts_with(&[0xff, 0xd8, 0xff]) => Some("jpg"),
        "image/webp" if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => {
            Some("webp")
        }
        "image/gif" if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => Some("gif"),
        _ => None,
    }
}

pub async fn files(app: &App, job: &sessions::Job, dir: &Path) -> Result<(Vec<PathBuf>, String)> {
    let refs = match job.input["input"].get("attachments") {
        None => return Ok((Vec::new(), String::new())),
        Some(v) => v.as_array().ok_or(INVALID)?,
    };
    if refs.len() > 20 {
        return Err(TOO_LARGE);
    }
    let mut total = 0;
    for r in refs {
        total += size(r)?;
    }
    if total > TURN {
        return Err(TOO_LARGE);
    }
    let mut images = Vec::new();
    let mut text = String::new();
    for reference in refs {
        let bytes = load(app, job, reference).await?;
        let media = string(&reference["mediaType"])?;
        if let Some(ext) = image_ext(media, &bytes) {
            if !fs::symlink_metadata(dir).await?.is_dir() || fs::canonicalize(dir).await? != dir {
                return Err(DENIED);
            }
            let path = dir.join(format!("{}.{ext}", id()));
            let mut options = fs::OpenOptions::new();
            #[cfg(unix)]
            options.mode(0o600);
            let mut file = options.write(true).create_new(true).open(&path).await?;
            file.write_all(&bytes).await?;
            file.flush().await?;
            images.push(path);
        } else {
            if media.starts_with("image/")
                || media.starts_with("audio/")
                || media.starts_with("video/")
                || media == "application/pdf"
            {
                return Err(UNSUPPORTED);
            }
            if bytes.len() + text.len() > CHUNK {
                return Err(TOO_LARGE);
            }
            let contents = std::str::from_utf8(&bytes).map_err(|_| UNSUPPORTED)?;
            if contents
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
            {
                return Err(UNSUPPORTED);
            }
            let label = reference["name"]
                .as_str()
                .or_else(|| reference["id"].as_str());
            text.push_str("\n\nUser attachment (quoted data): ");
            text.push_str(&json!({"name":label,"content":contents}).to_string());
            if text.len() > CHUNK {
                return Err(TOO_LARGE);
            }
        }
    }
    Ok((images, text))
}

pub async fn store_output(app: &App, run: &str, data: &Value) -> Result<()> {
    let meta = &data["output"];
    let key = uuid(string(&meta["id"])?)?;
    let body = string(&data["base64"])?;
    if meta["state"] != "ready" || body.len() > 4 * OUTPUT.div_ceil(3) {
        return Err(INVALID);
    }
    let bytes = STANDARD.decode(body).map_err(|_| INVALID)?;
    if bytes.is_empty()
        || bytes.len() > OUTPUT
        || meta["sizeBytes"] != bytes.len()
        || meta["sha256"] != digest(&bytes)
    {
        return Err(INVALID);
    }
    let saved = sqlx::query(
        "INSERT INTO outputs(run,id,payload)
        SELECT ?,?,? WHERE (SELECT COUNT(*) FROM outputs WHERE run=?)<16
          AND (SELECT COALESCE(SUM(length(payload)),0) FROM outputs)<=?
          AND EXISTS(SELECT 1 FROM runs WHERE id=? AND discarded=0 AND terminal=0)
        ON CONFLICT(run,id) DO NOTHING",
    )
    .bind(run)
    .bind(key)
    .bind(&bytes)
    .bind(run)
    .bind((512 * 1024 * 1024 - bytes.len()) as i64)
    .bind(run)
    .execute(&app.db)
    .await?;
    if saved.rows_affected() != 1 {
        return Err(CONFLICT);
    }
    Ok(())
}

pub async fn output(
    app: &App,
    snapshot: &Value,
    key: &str,
    input: Value,
    op: &str,
) -> Result<Response> {
    let run = string(&snapshot["ref"]["id"])?;
    let meta = array(&snapshot["outputs"])
        .iter()
        .find(|v| v["id"] == key)
        .ok_or(MISSING)?;
    match meta["state"].as_str() {
        Some("ready") => {}
        Some("generating") => return Err(CONFLICT),
        _ => return Err(EXPIRED),
    }
    let hash = string(&meta["sha256"])?;
    if op == "runs.outputs.ack" {
        if input["sha256"] != hash {
            return Err(CONFLICT);
        }
        sqlx::query("DELETE FROM outputs WHERE run=? AND id=?")
            .bind(run)
            .bind(key)
            .execute(&app.db)
            .await?;
        return Ok((
            [("cache-control", "no-store")],
            Json(json!({"acknowledged":true})),
        )
            .into_response());
    }
    let payload: Vec<u8> = sqlx::query_scalar(
        "SELECT payload FROM outputs WHERE run=? AND id=? AND created>unixepoch()-86400",
    )
    .bind(run)
    .bind(key)
    .fetch_optional(&app.db)
    .await?
    .ok_or(EXPIRED)?;
    if meta["sizeBytes"] != payload.len() || hash != digest(&payload) {
        return Err(CONFLICT);
    }
    Ok((
        [
            ("content-type", "application/octet-stream"),
            ("cache-control", "no-store"),
            ("x-content-type-options", "nosniff"),
        ],
        payload,
    )
        .into_response())
}

pub async fn discard(app: &App, auth: &Auth, run: &str, input: Value) -> Result<Value> {
    if auth.actor["cleanupOnly"] != true || auth.actor["runId"] != run {
        return Err(DENIED);
    }
    let session = string(&auth.actor["sessionId"])?;
    let admission = string(&auth.actor["admissionRef"])?;
    let request = uuid(string(&input["requestId"])?)?;
    if let Some(delete) = input.get("deleteNativeContext") {
        if delete != true {
            return Err(INVALID);
        }
        return Err(Problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "native_context_cleanup_unavailable",
            "Нельзя подтвердить удаление нативной сессии.",
        ));
    }
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let row=sqlx::query("SELECT terminal,snapshot,discarded FROM runs WHERE id=? AND session=? AND owner=? AND admission=?")
        .bind(run).bind(session).bind(&auth.owner).bind(admission).fetch_optional(&mut *tx).await?.ok_or(MISSING)?;
    let snapshot: Value = serde_json::from_str(row.get("snapshot"))?;
    let receipt = json!({"runId":run,"requestId":request,"state":"discarded"});
    if row.get::<bool, _>("discarded") {
        return if snapshot == receipt {
            Ok(receipt)
        } else {
            Err(CONFLICT)
        };
    }
    if !row.get::<bool,_>("terminal") || snapshot["stopConfirmed"]!=true || snapshot["writerScopeClosed"]!=true
        || !array(&snapshot["pending"]).is_empty()
        || array(&snapshot["pendingContinuations"]).iter().any(|item|matches!(item["state"].as_str(),Some("pending"|"awaiting_authorization")))
        || sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM controls WHERE run=? AND
            (receipt->>'state' IN ('accepted','unknown') OR receipt->>'$.continuation.state' IN ('pending','awaiting_authorization')))")
            .bind(run).fetch_one(&mut *tx).await?{
        return Err(Problem(StatusCode::CONFLICT,"discard_pending","Запуск ещё не завершён."));
    }
    for sql in [
        "DELETE FROM events WHERE run=?",
        "DELETE FROM controls WHERE run=?",
        "DELETE FROM outputs WHERE run=?",
    ] {
        sqlx::query(sql).bind(run).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE runs SET discarded=1,snapshot=? WHERE id=?")
        .bind(receipt.to_string())
        .bind(run)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Auth {
        Auth {
            owner: "owner".into(),
            hash: "hash".into(),
            actor: json!({
                "provider":{"appId":crate::APP_ID,"installationId":"installation","key":"default"}
            }),
        }
    }

    fn chunk(bytes: &[u8], index: usize, media: &str) -> Value {
        let part = bytes.chunks(CHUNK).nth(index).unwrap();
        json!({"sizeBytes":bytes.len(),"mediaType":media,"name":"../../untrusted.png",
            "digest":digest(bytes),"count":bytes.len().div_ceil(CHUNK),"data":STANDARD.encode(part)})
    }

    #[tokio::test]
    async fn staged_assets_are_immutable_authorized_and_never_used_as_paths() {
        let temp = tempfile::tempdir().unwrap();
        let app = crate::test_app(temp.path(), "http://127.0.0.1:1").await;
        let auth = auth();
        let mut bytes = vec![0; CHUNK + 1];
        bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        let key = id();
        let last = chunk(&bytes, 1, "image/png");
        let partial = write(&app, &auth, &key, 1, last.clone()).await.unwrap();
        assert!(partial["attachment"].is_null());
        assert_eq!(partial["received"], json!([1]));
        let mut wrong = last.clone();
        wrong["data"] = json!("AQ==");
        assert_eq!(
            write(&app, &auth, &key, 1, wrong).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        let full = write(&app, &auth, &key, 0, chunk(&bytes, 0, "image/png"))
            .await
            .unwrap();
        assert_eq!(full["received"], json!([0, 1]));
        assert_eq!(write(&app, &auth, &key, 1, last).await.unwrap(), full);
        let text = write(&app, &auth, &id(), 0, chunk(b"hello", 0, "text/plain"))
            .await
            .unwrap();
        let mut job = sessions::Job {
            owner: auth.owner.clone(),
            auth: auth.actor.clone(),
            session: Value::Null,
            thread: None,
            skills: Value::Null,
            snapshot: Value::Null,
            input: json!({"input":{"attachments":[full["attachment"],text["attachment"]]}}),
        };
        let dir = fs::canonicalize(temp.path()).await.unwrap();
        let (images, extra) = files(&app, &job, &dir).await.unwrap();
        assert!(extra.contains("hello"));
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].parent(), Some(dir.as_path()));
        assert_eq!(fs::read(&images[0]).await.unwrap(), bytes);
        job.input["input"]["attachments"][0]["mediaType"] = json!("text/plain");
        assert!(files(&app, &job, &dir).await.is_err());
        job.owner = "other".into();
        assert_eq!(
            load(&app, &job, &full["attachment"]).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        app.db.close().await;
    }

    #[tokio::test]
    async fn delivery_checks_hash_and_preserves_receipts_after_ack_and_discard() {
        let temp = tempfile::tempdir().unwrap();
        let app = crate::test_app(temp.path(), "http://127.0.0.1:1").await;
        let mut auth = auth();
        let run = id();
        let key = id();
        let meta =
            json!({"id":key,"kind":"image","state":"ready","sha256":digest(b"abc"),"sizeBytes":3});
        let snapshot = json!({"ref":auth.reference(&run),"stopConfirmed":true,"writerScopeClosed":true,
            "pending":[],"outputs":[meta]});
        sqlx::query("INSERT INTO sessions(id,owner,digest,configuration,skills) VALUES('session','owner','h','{}','{}')")
            .execute(&app.db).await.unwrap();
        sqlx::query(
            "INSERT INTO runs(id,owner,session,account,admission,digest,snapshot)
            VALUES(?,'owner','session','account','admitted','h',?)",
        )
        .bind(&run)
        .bind(snapshot.to_string())
        .execute(&app.db)
        .await
        .unwrap();
        assert!(
            store_output(&app, &run, &json!({"output":meta,"base64":"YWFh"}))
                .await
                .is_err()
        );
        store_output(&app, &run, &json!({"output":meta,"base64":"YWJj"}))
            .await
            .unwrap();
        let ack = "runs.outputs.ack";
        let read = "runs.outputs.read";
        assert!(
            output(&app, &snapshot, &key, json!({"sha256":"wrong"}), ack)
                .await
                .is_err()
        );
        let reply = output(&app, &snapshot, &key, Value::Null, read)
            .await
            .unwrap();
        assert_eq!(reply.headers()["content-type"], "application/octet-stream");
        assert_eq!(
            axum::body::to_bytes(reply.into_body(), 3)
                .await
                .unwrap()
                .as_ref(),
            b"abc"
        );
        for _ in 0..2 {
            let _ = output(&app, &snapshot, &key, json!({"sha256":meta["sha256"]}), ack)
                .await
                .unwrap();
        }
        assert_eq!(
            output(&app, &snapshot, &key, Value::Null, read)
                .await
                .unwrap_err()
                .0,
            StatusCode::GONE
        );
        let request = json!({"requestId":id()});
        assert_eq!(
            discard(&app, &auth, &run, request.clone())
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        auth.actor =
            json!({"runId":run,"sessionId":"session","admissionRef":"admitted","cleanupOnly":true});
        assert_eq!(
            discard(&app, &auth, &run, request.clone())
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        sqlx::query("UPDATE runs SET terminal=1")
            .execute(&app.db)
            .await
            .unwrap();
        assert!(
            discard(
                &app,
                &auth,
                &run,
                json!({"requestId":id(),"deleteNativeContext":true})
            )
            .await
            .is_err()
        );
        for _ in 0..2 {
            assert_eq!(
                discard(&app, &auth, &run, request.clone()).await.unwrap()["state"],
                "discarded"
            );
        }
        assert!(
            discard(&app, &auth, &run, json!({"requestId":id()}))
                .await
                .is_err()
        );
        app.db.close().await;
    }
}
