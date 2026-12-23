//! Storage limits affect new fragments only. Cleanup preserves measurements and replay fences.
use super::*;

async fn policy(db: &mut SqliteConnection, owner: &str) -> Result<(bool, i64, bool)> {
    Ok(
        sqlx::query_as("SELECT auto,kib,tokenize FROM diagnostic_policy WHERE owner=?")
            .bind(owner)
            .fetch_optional(db)
            .await?
            .unwrap_or((false, 8, false)),
    )
}

pub(crate) async fn sweep(pool: &SqlitePool) -> Result<()> {
    // Reuse the maintenance loop. No scan of payloads or histories when disabled.
    if !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM diagnostic_policy WHERE auto)")
        .fetch_one(pool)
        .await?
    {
        return Ok(());
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        "UPDATE diagnostic_runs SET cleared=1 WHERE job IN (
        SELECT r.job FROM diagnostic_runs r JOIN jobs j ON j.id=r.job
        JOIN chats c ON c.id=j.chat JOIN diagnostic_policy p ON p.owner=c.owner
        JOIN diagnostic_settings s ON s.owner=c.owner
        WHERE p.auto AND r.cleared=0 AND j.state IN ('succeeded','failed','cancelled')
        AND r.finished<=unixepoch()-s.days*86400 ORDER BY r.finished LIMIT 32)",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn days(db: &mut SqliteConnection, owner: &str) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT days FROM diagnostic_settings WHERE owner=?")
            .bind(owner)
            .fetch_optional(db)
            .await?
            .unwrap_or(30),
    )
}

fn cutoff(days: i64) -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp() - days * 86_400
}

async fn stats(db: &mut SqliteConnection, owner: &str, days: i64) -> Reply {
    let (auto, kib, tokenize) = policy(&mut *db, owner).await?;
    let before = cutoff(days);
    let (calls, bytes, eligible, removable): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(bytes),0), COUNT(*) FILTER(WHERE finished<=?),
            COALESCE(SUM(bytes) FILTER(WHERE finished<=?),0)
         FROM diagnostic_inventory WHERE owner=?",
    )
    .bind(before)
    .bind(before)
    .bind(owner)
    .fetch_one(db)
    .await?;
    Ok(Json(
        json!({"days":days,"automatic":auto,"limitKiB":kib,"tokenizeTools":tokenize,"bytes":bytes,"calls":calls,
        "eligibleBytes":removable,"eligibleCalls":eligible}),
    ))
}

pub(super) async fn get(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let mut tx = app.db.begin().await?;
    let n = days(&mut tx, &actor.user).await?;
    let report = stats(&mut tx, &actor.user, n).await?;
    tx.commit().await?;
    Ok(report)
}

pub(super) async fn save(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    let n = v["days"]
        .as_i64()
        .filter(|n| (1..=3650).contains(n))
        .ok_or_else(bad)?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let (auto, kib, tokenize) = policy(&mut tx, &actor.user).await?;
    let auto = match v.get("automatic") {
        Some(a) => a.as_bool().ok_or_else(bad)?,
        None => auto,
    };
    let tokenize = match v.get("tokenizeTools") {
        Some(flag) => flag.as_bool().ok_or_else(bad)?,
        None => tokenize,
    };
    let kib = match v.get("limitKiB") {
        Some(k) => k.as_i64().filter(|n| (1..=8).contains(n)).ok_or_else(bad)?,
        None => kib,
    };
    sqlx::query(
        "INSERT INTO diagnostic_policy(owner,auto,kib,tokenize) VALUES(?,?,?,?)
        ON CONFLICT(owner) DO UPDATE SET auto=excluded.auto,kib=excluded.kib,tokenize=excluded.tokenize",
    )
    .bind(&actor.user)
    .bind(auto)
    .bind(kib)
    .bind(tokenize)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO diagnostic_settings(owner,days) VALUES(?,?)
        ON CONFLICT(owner) DO UPDATE SET days=excluded.days",
    )
    .bind(&actor.user)
    .bind(n)
    .execute(&mut *tx)
    .await?;
    let report = stats(&mut tx, &actor.user, n).await?;
    tx.commit().await?;
    Ok(report)
}

pub(super) async fn clear(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    if v["confirm"] != true {
        return Err(bad());
    }
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let n = days(&mut tx, &actor.user).await?;
    if v["days"].as_i64() != Some(n) {
        return Err(conflict("Срок хранения изменился. Обновите настройки."));
    }
    let before = cutoff(n);
    sqlx::query(
        "UPDATE diagnostic_runs SET cleared=1 WHERE job IN (
        SELECT job FROM diagnostic_inventory WHERE owner=? AND finished<=?)",
    )
    .bind(&actor.user)
    .bind(before)
    .execute(&mut *tx)
    .await?;
    let report = stats(&mut tx, &actor.user, n).await?;
    tx.commit().await?;
    Ok(report)
}
