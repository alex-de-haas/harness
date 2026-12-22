use super::*;
use sqlx::SqliteConnection;

// Only ordinary prompts can become browser drafts. Other jobs have their own
// authorization, structured response or immutable retry inputs.
pub(super) const EDITABLE: &str = "j.state='queued'
    AND NOT EXISTS(SELECT 1 FROM live_inputs WHERE job=j.id)
    AND NOT EXISTS(SELECT 1 FROM decision_replies WHERE job=j.id)
    AND NOT EXISTS(SELECT 1 FROM external_launches WHERE job=j.id)
    AND NOT EXISTS(SELECT 1 FROM delegated_chats WHERE job=j.id)
    AND NOT EXISTS(SELECT 1 FROM message_retries WHERE job=j.id)";

pub(super) async fn edit(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param((chat, job)): Param<(String, String)>,
    Json(body): Json<Value>,
) -> Reply {
    let request = request_id(&body)?;
    let fingerprint = providers::fingerprint(&json!(["edit", chat, job]));
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if replayed(&mut tx, &actor.user, &request, &fingerprint)
        .await?
        .is_some()
    {
        return ok();
    }
    let editable = sqlx::query_scalar::<_, bool>(&format!(
        "SELECT {EDITABLE} FROM jobs j JOIN chats c ON c.id=j.chat
         WHERE c.owner=? AND c.id=? AND j.id=?"
    ))
    .bind(&actor.user)
    .bind(&chat)
    .bind(&job)
    .fetch_one(&mut *tx)
    .await?;
    if !editable {
        return Err(conflict("Сообщение уже недоступно для редактирования."));
    }
    inputs::release_files(&mut tx, &actor.user, &job).await?;
    sqlx::query("DELETE FROM jobs WHERE id=?")
        .bind(&job)
        .execute(&mut *tx)
        .await?;
    record(&mut tx, &actor.user, &request, &fingerprint, &chat).await?;
    tx.commit().await?;
    app.wake.notify_one();
    ok()
}

pub(super) async fn replayed(
    db: &mut SqliteConnection,
    owner: &str,
    request: &str,
    fingerprint: &str,
) -> Result<Option<String>> {
    let previous = sqlx::query_as::<_, (String, String)>(
        "SELECT fingerprint,chat FROM requests WHERE owner=? AND request_id=?",
    )
    .bind(owner)
    .bind(request)
    .fetch_optional(db)
    .await?;
    match previous {
        Some((hash, chat)) if hash == fingerprint => Ok(Some(chat)),
        Some(_) => Err(conflict("Запрос с таким номером уже был выполнен")),
        None => Ok(None),
    }
}

pub(super) async fn record(
    db: &mut SqliteConnection,
    owner: &str,
    request: &str,
    fingerprint: &str,
    chat: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO requests(owner,request_id,fingerprint,chat) VALUES(?,?,?,?)")
        .bind(owner)
        .bind(request)
        .bind(fingerprint)
        .bind(chat)
        .execute(db)
        .await?;
    Ok(())
}
