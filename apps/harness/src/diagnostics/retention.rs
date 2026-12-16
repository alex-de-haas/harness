//! Retention is an operator-selected threshold for manual removal. No timer
//! runs this path. Counts refer to fragment bytes, not the SQLite file size.
use super::*;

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
    Ok(Json(json!({"days":days,"bytes":bytes,"calls":calls,
        "eligibleBytes":removable,"eligibleCalls":eligible})))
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
        "DELETE FROM diagnostic_fragments WHERE call IN (
        SELECT call FROM diagnostic_inventory WHERE owner=? AND finished<=?)",
    )
    .bind(&actor.user)
    .bind(before)
    .execute(&mut *tx)
    .await?;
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
