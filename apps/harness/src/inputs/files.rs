use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) const MAX: usize = 25 * 1024 * 1024;
const CHUNK: usize = 512 * 1024;
const DRAFT_LIMIT: i64 = 128 * 1024 * 1024;

fn draft_limit() -> Problem {
    Problem(
        StatusCode::PAYLOAD_TOO_LARGE,
        "В черновиках можно хранить до 128 МБ файлов.",
    )
}

#[derive(serde::Deserialize)]
pub(super) struct Metadata {
    name: String,
}

pub(super) async fn stage(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(meta): Query<Metadata>,
    headers: axum::http::HeaderMap,
    data: Bytes,
) -> Reply {
    let name = meta.name.trim();
    if name.is_empty()
        || name.len() > 512
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || data.is_empty()
    {
        return Err(Problem(
            StatusCode::BAD_REQUEST,
            "Проверьте имя и содержимое файла.",
        ));
    }
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        .filter(|s| s.len() <= 128 && s.contains('/') && s.bytes().all(|c| c.is_ascii_graphic()))
        .unwrap_or("application/octet-stream");
    let id = id();
    // Bound the *aggregate* of unsubmitted browser drafts atomically.
    let result = sqlx::query(
        "INSERT INTO input_files(id,owner,name,mime,digest,data)
        SELECT ?,?,?,?,?,? WHERE (SELECT COALESCE(SUM(length(data)),0) FROM input_files
        WHERE owner=? AND job IS NULL) + ? <= ?",
    )
    .bind(&id)
    .bind(&a.user)
    .bind(name)
    .bind(mime)
    .bind(format!("{:x}", Sha256::digest(&data)))
    .bind(data.as_ref())
    .bind(&a.user)
    .bind(data.len() as i64)
    .bind(DRAFT_LIMIT)
    .execute(&app.db)
    .await?;
    if result.rows_affected() != 1 {
        return Err(draft_limit());
    }
    Ok(Json(
        json!({"id":id,"name":name,"sizeBytes":data.len(),"mediaType":mime}),
    ))
}

// The caller holds the queue write transaction. Overflow rolls back both
// the transfer to draft storage and the removal of the queued prompt.
pub async fn release_files(db: &mut sqlx::SqliteConnection, owner: &str, job: &str) -> Result<()> {
    let moved =
        sqlx::query("UPDATE input_files SET job=NULL,created=unixepoch() WHERE job=? AND owner=?")
            .bind(job)
            .bind(owner)
            .execute(&mut *db)
            .await?;
    if moved.rows_affected() > 0 {
        let total: i64 = sqlx::query_scalar(
            "SELECT sum(length(data)) FROM input_files WHERE owner=? AND job IS NULL",
        )
        .bind(owner)
        .fetch_one(db)
        .await?;
        if total > DRAFT_LIMIT {
            return Err(draft_limit());
        }
    }
    Ok(())
}

pub(super) async fn discard(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    sqlx::query("DELETE FROM input_files WHERE id=? AND owner=? AND job IS NULL")
        .bind(id)
        .bind(&a.user)
        .execute(&app.db)
        .await?;
    ok()
}

pub(super) async fn download(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param((chat, job, file)): Param<(String, String, String)>,
) -> Result<Response> {
    let data: Vec<u8> = sqlx::query_scalar(
        "SELECT f.data FROM message_files f
        JOIN jobs j ON j.id=f.job JOIN chats c ON c.id=j.chat
        WHERE c.owner=? AND f.owner=c.owner AND c.id=? AND j.id=? AND f.id=? AND j.state!='queued'",
    )
    .bind(a.user)
    .bind(chat)
    .bind(job)
    .bind(file)
    .fetch_one(&app.db)
    .await?;
    // User files may contain executable HTML/SVG. Never serve them inline.
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
        ],
        data,
    )
        .into_response())
}

pub(super) async fn upload(
    app: &App,
    actor: &Actor,
    job: &str,
    provider: &Value,
    command: &mut Value,
) -> Result<()> {
    // At most one file resident at a time. Never hold a SQLite connection
    // while Core authorizes the operation or the provider receives bytes.
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM message_files WHERE job=? AND owner=? ORDER BY position",
    )
    .bind(job)
    .bind(&actor.user)
    .fetch_all(&app.db)
    .await?;
    if ids.is_empty() {
        return Ok(());
    }
    let http = client(45)?;
    let owner = provider_ref(provider)?;
    let mut attachments = Vec::new();
    for file in ids {
        let row = sqlx::query(
            "SELECT name,mime,digest,data FROM message_files WHERE job=? AND owner=? AND id=?",
        )
        .bind(job)
        .bind(&actor.user)
        .bind(&file)
        .fetch_one(&app.db)
        .await?;
        let data = row.get::<&[u8], _>("data");
        let expected = json!({"owner":owner,"id":file,"digest":row.get::<&str,_>("digest"),
            "sizeBytes":data.len(),"mediaType":row.get::<&str,_>("mime"),"name":row.get::<&str,_>("name")});
        let mut complete = false;
        for (index, bytes) in data.chunks(CHUNK).enumerate() {
            // A stop can arrive while a large file is being uploaded. The
            // scheduler also guards command persistence with state='starting'.
            let active: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE id=? AND state='starting')",
            )
            .bind(job)
            .fetch_one(&app.db)
            .await?;
            if !active {
                return Ok(());
            }
            let path = format!("/attachments/{file}/chunks/{index}");
            let body = serde_json::to_vec(&json!({
                "digest":expected["digest"],"sizeBytes":data.len(),"mediaType":expected["mediaType"],
                "name":expected["name"],"count":data.len().div_ceil(CHUNK),"data":STANDARD.encode(bytes)
            })).map_err(|_| bad())?;
            let auth = app
                .bridge
                .call(
                    &actor.token,
                    Method::POST,
                    "/agent/authorize",
                    Some(
                        &json!({"provider":owner,"operation":"attachments.write","method":"PUT",
                    "path":path,"bodyHash":format!("{:x}",Sha256::digest(&body))}),
                    ),
                )
                .await?;
            if provider_ref(&auth["provider"])? != owner {
                return Err(conflict("Поставщик вложений изменился"));
            }
            let url = endpoint(field(&auth, "baseUrl")?, &path)?;
            let mut request = http
                .put(url)
                .bearer_auth(field(&auth, "token")?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(body);
            if !auth["admissionRef"].is_null() {
                request = request.header("X-Hosty-Agent-Admission", field(&auth, "admissionRef")?);
            }
            let result = json_reply(request.send().await.map_err(|_| unavailable())?).await?;
            if !result["attachment"].is_null() {
                verify_attachment(&result["attachment"], &expected)?;
                complete = true;
            }
        }
        if !complete {
            return Err(unavailable());
        }
        attachments.push(expected);
    }
    command["input"]["attachments"] = Value::Array(attachments);
    Ok(())
}

pub(super) fn verify_attachment(received: &Value, expected: &Value) -> Result<()> {
    if provider_ref(&received["owner"])? != expected["owner"]
        || ["id", "digest", "sizeBytes", "mediaType", "name"]
            .iter()
            .any(|key| received[*key] != expected[*key])
    {
        return Err(conflict("Провайдер подтвердил другое вложение"));
    }
    Ok(())
}
