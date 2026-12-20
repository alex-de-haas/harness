use super::*;
use tokio::sync::Notify;

static CHANGES: Notify = Notify::const_new();

pub fn changed() {
    CHANGES.notify_one();
}

// One writer publishes complete snapshots. Persist before calling Core so
// a crash or a lost response retries exactly the same revision and members.
async fn persist(db: &sqlx::SqlitePool, kind: &str, members: &[Value]) -> Result<i64> {
    let encoded = serde_json::to_string(members)?;
    let revision = sqlx::query_scalar(
        "INSERT INTO speech_catalog(kind,revision,members) VALUES(?,1,?)
         ON CONFLICT(kind) DO UPDATE SET revision=revision+1, members=excluded.members
         WHERE members<>excluded.members RETURNING revision",
    )
    .bind(kind)
    .bind(encoded)
    .fetch_optional(db)
    .await?;
    if let Some(revision) = revision {
        return Ok(revision);
    }
    Ok(
        sqlx::query_scalar("SELECT revision FROM speech_catalog WHERE kind=?")
            .bind(kind)
            .fetch_one(db)
            .await?,
    )
}

pub(super) async fn publish(app: &App, kind: &str) -> Result<()> {
    let mut connections = accounts::list(app, kind).await?;
    connections.sort_by(|a, b| a.id.cmp(&b.id));
    let members: Vec<Value> = connections
        .into_iter()
        .map(|a| json!({"id":a.id,"displayName":a.name,"available":a.ready}))
        .collect();
    let revision = persist(&app.db, kind, &members).await?;
    let receipt = app
        .service(
            &format!("/providers/{kind}/implementations"),
            &json!({"key":"default","revision":revision,"implementations":members}),
        )
        .await?;
    if receipt["revision"] != revision {
        return Err(UNAVAILABLE);
    }
    Ok(())
}

pub(super) async fn init(db: &sqlx::SqlitePool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS speech_catalog(
         kind TEXT PRIMARY KEY, revision INTEGER NOT NULL CHECK(revision BETWEEN 1 AND 9007199254740991),
         members TEXT NOT NULL)",
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn run_catalog(app: App) {
    while init(&app.db).await.is_err() {
        eprintln!("Cannot initialize speech catalog. Retrying.");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let mut retry = 5;
    loop {
        // A grant can be missing for one reviewed role independently.
        let (stt, tts, live) =
            tokio::join!(publish(&app, STT), publish(&app, TTS), publish(&app, LIVE));
        let delay = if stt.is_ok() && tts.is_ok() && live.is_ok() {
            retry = 5;
            60
        } else {
            if retry == 5 {
                eprintln!("Could not publish all speech implementations. Retrying.");
            }
            let delay = retry;
            retry = (retry * 2).min(60);
            delay
        };
        tokio::select! {
            _ = CHANGES.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catalog_retries_preserve_identity_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("speech.sqlite");
        let dsn = format!("sqlite://{}?mode=rwc", db_path.to_string_lossy());
        let db = sqlx::SqlitePool::connect(&dsn).await.unwrap();
        init(&db).await.unwrap();
        let members = [json!({"id":"one","displayName":"One","available":true})];
        assert_eq!(persist(&db, STT, &members).await.unwrap(), 1);
        assert_eq!(persist(&db, STT, &members).await.unwrap(), 1);
        assert_eq!(persist(&db, TTS, &[]).await.unwrap(), 1);
        assert_eq!(persist(&db, TTS, &members).await.unwrap(), 2);
        db.close().await;
        let db = sqlx::SqlitePool::connect(&dsn).await.unwrap();
        init(&db).await.unwrap();
        assert_eq!(persist(&db, TTS, &members).await.unwrap(), 2);
        assert_eq!(persist(&db, TTS, &[]).await.unwrap(), 3);
        assert_eq!(persist(&db, STT, &members).await.unwrap(), 1);
        db.close().await;
    }
}
