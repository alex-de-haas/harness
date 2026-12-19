//! Run outputs outlive the provider's temporary copy. Snapshot ingestion
//! only schedules work. A separate bounded worker handles delivery and receipts.
use super::*;
use axum::{
    Extension,
    extract::{Path as Param, Request, State},
};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};
use tokio::fs;
use tower::ServiceExt;

const MAX_SIZE: u64 = 32 * 1024 * 1024;
const MAX_OUTPUTS: usize = 16;

fn safe_name(value: &Value, kind: &str) -> String {
    let name = value.as_str().unwrap_or("").trim();
    if name.is_empty()
        || name.len() > 240
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return match kind {
            "image" => "Изображение",
            "audio" => "Аудио",
            "video" => "Видео",
            _ => "Файл",
        }
        .into();
    }
    name.into()
}

// Active document formats (including SVG) are downloads, never inline media.
fn media(kind: &str, mime: &str) -> bool {
    matches!(
        (kind, mime),
        (
            "image",
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
        ) | (
            "audio",
            "audio/mpeg"
                | "audio/wav"
                | "audio/ogg"
                | "audio/webm"
                | "audio/mp4"
                | "audio/flac"
                | "audio/aac"
        ) | ("video", "video/mp4" | "video/webm" | "video/ogg")
    )
}

pub fn output_id(entry: &Value) -> Option<&str> {
    let key = entry["id"].as_str()?;
    Uuid::parse_str(key)
        .is_ok_and(|v| v.to_string() == key)
        .then_some(key)
}

pub fn entries(snapshot: &Value) -> impl Iterator<Item = (&str, &Value)> {
    snapshot["outputs"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_OUTPUTS)
        .filter_map(|entry| Some((output_id(entry)?, entry)))
}

pub async fn observe(
    db: &mut SqliteConnection,
    job: &str,
    snapshot: &Value,
    run_state: &str,
) -> Result<Vec<Value>> {
    let mut ids = Vec::new();
    for (key, entry) in entries(snapshot) {
        let Some(mut kind @ ("file" | "image" | "audio" | "video")) = entry["kind"].as_str() else {
            continue;
        };
        let mut mime = entry["mimeType"].as_str().unwrap_or_default();
        let size = entry["sizeBytes"].as_u64().unwrap_or(u64::MAX);
        let sha = entry["sha256"].as_str().unwrap_or_default();
        let valid = size <= MAX_SIZE
            && sha.len() == 64
            && sha.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'));
        let state = match entry["state"].as_str() {
            Some("ready") if valid => "saving",
            Some("ready") => "failed",
            Some(s @ ("generating" | "cancelled" | "failed" | "expired")) => s,
            _ => continue,
        };
        let name = safe_name(&entry["name"], kind);
        if !media(kind, mime) {
            if state == "saving" {
                kind = "file";
            }
            mime = "application/octet-stream";
        }
        // Never allow a later snapshot (including expiry after receipt) to
        // replace bytes already promised for the same run and output id.
        sqlx::query("INSERT INTO outputs(job,id,storage_key,kind,state,name,mime,size,digest,retry_at)
            SELECT ?,?,?,?,?,?,?,?,?,? WHERE (SELECT COUNT(*) FROM outputs WHERE job=?) < ? OR EXISTS
            (SELECT 1 FROM outputs WHERE job=? AND id=?)
            ON CONFLICT(job,id) DO UPDATE SET kind=excluded.kind,state=excluded.state,name=excluded.name,
              mime=excluded.mime,size=excluded.size,digest=excluded.digest,retry_at=excluded.retry_at
            WHERE outputs.state='generating' AND excluded.state!='generating'")
            .bind(job).bind(key).bind(id()).bind(kind).bind(state).bind(name).bind(mime)
            .bind(if valid {size as i64} else {0}).bind(if valid {sha} else {""})
            .bind((state=="saving").then_some(0_i64))
            .bind(job).bind(MAX_OUTPUTS as i64).bind(job).bind(key).execute(&mut *db).await?;
        ids.push(json!({"id":key}));
    }
    if matches!(run_state, "succeeded" | "failed" | "cancelled") {
        sqlx::query("UPDATE outputs SET state=? WHERE job=? AND state='generating'")
            .bind(if run_state == "cancelled" {
                "cancelled"
            } else {
                "failed"
            })
            .bind(job)
            .execute(db)
            .await?;
    }
    Ok(ids)
}

pub async fn history(db: &mut SqliteConnection, chat: &str) -> Result<HashMap<String, Vec<Value>>> {
    let rows = sqlx::query(
        "SELECT o.* FROM outputs o JOIN jobs j ON o.job=j.id WHERE j.chat=? ORDER BY o.rowid",
    )
    .bind(chat)
    .fetch_all(db)
    .await?;
    let mut files = HashMap::<String, Vec<Value>>::new();
    for row in rows {
        let job = row.get::<&str, _>("job");
        let key = row.get::<&str, _>("id");
        let name = row.get::<&str, _>("name");
        let state = row.get::<&str, _>("state");
        let mut output =
            json!({"id":key,"name":name,"kind":row.get::<&str,_>("kind"),"state":state});
        if state == "ready" {
            output["mimeType"] = json!(row.get::<&str, _>("mime"));
            output["sizeBytes"] = json!(row.get::<i64, _>("size"));
            output["url"] = json!(format!("/api/chats/{chat}/outputs/{job}/{key}"));
        }
        files.entry(job.into()).or_default().push(json!({
            "role":"output","id":format!("{job}:output:{key}"),"text":name,"output":output
        }));
    }
    Ok(files)
}

pub async fn download(
    State(app): State<App>,
    Extension(actor): Extension<auth::Actor>,
    Param((chat, job, key)): Param<(String, String, String)>,
    request: Request,
) -> Result<Response> {
    let storage = sqlx::query_scalar::<_, String>(
        "SELECT o.storage_key FROM outputs o
        JOIN jobs j ON j.id=o.job JOIN chats c ON c.id=j.chat
        WHERE c.owner=? AND c.id=? AND o.job=? AND o.id=? AND o.state='ready'",
    )
    .bind(actor.user)
    .bind(chat)
    .bind(job)
    .bind(key)
    .fetch_one(&app.db)
    .await?;
    let path = app.output_dir.join(storage);
    let mut res = ServeFile::new(path)
        .oneshot(request)
        .await
        .unwrap()
        .into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    res.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    Ok(res)
}

async fn persist(dir: &Path, key: &str, bytes: &[u8]) -> std::io::Result<()> {
    let temp = dir.join(format!("{key}.part"));
    let mut f = fs::File::create(&temp).await?;
    f.write_all(bytes).await?;
    f.sync_all().await?;
    drop(f);
    fs::rename(&temp, dir.join(key)).await?;
    Ok(())
}

// The process may have exited after the atomic rename but before the SQL
// commit. Verify the existing file even if the source is no longer available.
async fn committed(path: &Path, size: usize, digest: &str) -> std::io::Result<bool> {
    let file = match fs::File::open(path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    if file.metadata().await?.len() != size as u64 {
        return Ok(false);
    }
    let mut bytes = Vec::with_capacity(size);
    file.take(size as u64 + 1).read_to_end(&mut bytes).await?;
    Ok(bytes.len() == size && format!("{:x}", Sha256::digest(&bytes)) == digest)
}

fn storage_error(_: std::io::Error) -> Problem {
    Problem(
        StatusCode::INSUFFICIENT_STORAGE,
        "Не удалось сохранить файл",
    )
}

// The only process writing into output_dir also drains its deletion log.
// A failed or interrupted unlink stays queued across restarts.
pub(super) async fn cleanup(app: &App) -> Result<()> {
    let keys = sqlx::query_scalar::<_, String>("SELECT storage_key FROM output_cleanup LIMIT 64")
        .fetch_all(&app.db)
        .await?;
    'keys: for key in keys {
        for suffix in ["", ".part"] {
            if let Err(e) = fs::remove_file(app.output_dir.join(format!("{key}{suffix}"))).await
                && e.kind() != std::io::ErrorKind::NotFound
            {
                continue 'keys;
            }
        }
        sqlx::query("DELETE FROM output_cleanup WHERE storage_key=?")
            .bind(key)
            .execute(&app.db)
            .await?;
    }
    Ok(())
}

async fn deliver(app: &App, token: &str, row: &SqliteRow) -> Result<()> {
    let binding = read_json(row.get("binding"))?;
    let agent = app.core.agent(token, &binding["provider"])?;
    let job = row.get::<&str, _>("job");
    let key = row.get::<&str, _>("id");
    let digest = row.get::<&str, _>("digest");
    let storage = row.get::<&str, _>("storage_key");
    if row.get::<&str, _>("state") == "saving" {
        let size = row.get::<i64, _>("size") as usize;
        if !committed(&app.output_dir.join(storage), size, digest)
            .await
            .map_err(storage_error)?
        {
            let bytes = match agent.output(job, key, size, digest).await {
                Err(e) if e.status() == Some(410) || e.code() == "response_invalid" => {
                    let state = if e.status() == Some(410) {
                        "expired"
                    } else {
                        "failed"
                    };
                    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
                    sqlx::query("INSERT OR IGNORE INTO output_cleanup VALUES(?)")
                        .bind(storage)
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query("UPDATE outputs SET state=?,retry_at=NULL WHERE storage_key=?")
                        .bind(state)
                        .bind(storage)
                        .execute(&mut *tx)
                        .await?;
                    tx.commit().await?;
                    return Ok(());
                }
                other => other?,
            };
            persist(&app.output_dir, storage, &bytes)
                .await
                .map_err(storage_error)?;
        }
        #[cfg(unix)]
        fs::File::open(&app.output_dir)
            .await
            .map_err(storage_error)?
            .sync_all()
            .await
            .map_err(storage_error)?;
        // Never acknowledge before both the bytes and their metadata are durable.
        // Chat deletion during the download removes the row and enqueues cleanup.
        sqlx::query("UPDATE outputs SET state='ready',attempts=0,retry_at=0 WHERE storage_key=?")
            .bind(storage)
            .execute(&app.db)
            .await?;
    } else {
        agent.ack_output(job, key, digest).await?;
        sqlx::query("UPDATE outputs SET retry_at=NULL WHERE storage_key=?")
            .bind(storage)
            .execute(&app.db)
            .await?;
    }
    Ok(())
}

// Revocation is permanent. Finish locally without borrowing a browser token
// or reporting an ACK we cannot send. Preserve already accepted bytes, even
// after a crash between the atomic rename and the metadata commit.
async fn retire_revoked(app: &App, row: &SqliteRow) -> Result<bool> {
    let storage = row.get::<&str, _>("storage_key");
    let ready = row.get::<&str, _>("state") == "ready"
        || committed(
            &app.output_dir.join(storage),
            row.get::<i64, _>("size") as usize,
            row.get("digest"),
        )
        .await
        .unwrap_or(false);
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if !ready {
        sqlx::query("INSERT OR IGNORE INTO output_cleanup VALUES(?)")
            .bind(storage)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE outputs SET state=?,retry_at=NULL WHERE storage_key=?")
        .bind(if ready { "ready" } else { "failed" })
        .bind(storage)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn step(app: &App) -> Result<bool> {
    let users = app.credentials.lock().await.clone();
    // A deliverable stays attached to its opening grant even after the job
    // completes. Keep the receipt retry on that same authority after a restart.
    let rows = sqlx::query(
            "SELECT o.*,j.binding,c.owner,g.launch_ref,g.revoked FROM outputs o JOIN jobs j ON j.id=o.job
            JOIN chats c ON j.chat=c.id LEFT JOIN external_launch_grants g ON g.job=o.job
            WHERE o.retry_at IS NOT NULL AND (o.retry_at<=unixepoch() OR g.revoked=1)
            AND (g.job IS NOT NULL OR c.owner IN (SELECT value FROM json_each(?)))
            ORDER BY COALESCE(g.revoked,0) DESC,o.retry_at,o.rowid LIMIT 8",
        )
        .bind(json!(users.keys().collect::<Vec<_>>()).to_string())
        .fetch_all(&app.db)
        .await?;
    for row in rows {
        let owner = row.get::<&str, _>("owner");
        let job = row.get::<&str, _>("job");
        let result = if let Some(reference) = row.get::<Option<&str>, _>("launch_ref") {
            if row.get::<bool, _>("revoked") {
                return retire_revoked(app, &row).await;
            }
            match external::token(app, job, reference, false).await {
                Ok(token) => {
                    let result = deliver(app, &token, &row).await;
                    if matches!(
                        result,
                        Err(Problem(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _))
                    ) {
                        external::invalidate(app, job).await;
                    }
                    result
                }
                Err(Problem(StatusCode::FORBIDDEN, _)) => return retire_revoked(app, &row).await,
                Err(problem) => Err(problem),
            }
        } else {
            let Some(token) = users.get(owner) else {
                continue;
            };
            // A provider rejecting one output must not invalidate the user's
            // credentials for unrelated jobs. Only Core can do that.
            match auth::verify(app, token).await {
                Ok((actor, _)) if actor.user == owner => {}
                Err(Problem(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _)) => {
                    let mut tokens = app.credentials.lock().await;
                    if tokens.get(owner) == Some(token) {
                        tokens.remove(owner);
                    }
                    continue;
                }
                _ => continue,
            }
            deliver(app, token, &row).await
        };
        if let Err(problem) = result {
            let storage = row.get::<&str, _>("storage_key");
            let tries = row.get::<i64, _>("attempts") + 1;
            // A transport outage can last most of the provider's 24h window.
            let exhausted = tries
                >= if problem.0 == StatusCode::BAD_GATEWAY {
                    300
                } else {
                    12
                };
            let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
            if exhausted && row.get::<&str, _>("state") == "saving" {
                sqlx::query("INSERT OR IGNORE INTO output_cleanup VALUES(?)")
                    .bind(storage)
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("UPDATE outputs SET attempts=?,retry_at=?,
                state=CASE WHEN state='saving' AND ? THEN 'failed' ELSE state END WHERE storage_key=?")
                .bind(tries)
                .bind((!exhausted).then(||time::OffsetDateTime::now_utc().unix_timestamp()+(1_i64<<tries.min(9)).min(300)))
                .bind(exhausted).bind(storage).execute(&mut *tx).await?;
            tx.commit().await?;
        }
        return Ok(true);
    }
    Ok(false)
}

// One worker caps binary transfers to one bounded buffer, independent of
// the number of active agents. Receipts retry without re-downloading bytes.
pub async fn serve(app: App) {
    loop {
        if cleanup(&app).await.is_err() {
            eprintln!("Output cleanup deferred")
        }
        if !matches!(step(&app).await, Ok(true)) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}
