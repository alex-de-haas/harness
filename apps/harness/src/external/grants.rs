//! Only a non-bearer reference survives restart. Core authenticates this
//! installation and revalidates the original caller before issuing a short,
//! run-specific credential. Never put that credential in the browser map.
use super::*;

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub(crate) type Grants = Arc<Mutex<HashMap<String, (String, Instant)>>>;

pub(super) async fn retain(
    app: &App,
    caller: &Caller,
    job: &str,
    executor: Option<&Value>,
) -> Result<String> {
    let mut request = json!({"token": caller.token, "runId":job});
    if let Some(executor) = executor {
        request["executor"] = executor.clone();
    }
    let grant = app
        .bridge
        .service(Method::POST, "/agent/launch/retain", Some(&request))
        .await?;
    grant["launchRef"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')))
        .map(str::to_owned)
        .ok_or_else(unavailable)
}

// Claim a slot before renewing. An arbitrarily long queue needs no tokens.
pub(crate) async fn pending(app: &App) -> crate::Result<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT j.chat,c.owner FROM external_launch_grants g JOIN external_launches l ON l.job=g.job
         JOIN jobs j ON j.id=g.job JOIN chats c ON c.id=j.chat AND l.owner=c.owner
         WHERE (g.job=c.id OR EXISTS(SELECT 1 FROM external_continuations WHERE job=g.job))
           AND g.revoked=0 AND j.retry_at<=unixepoch()
           AND (j.state IN ('starting','running','stopping') OR (j.state='queued' AND c.paused=0))
         ORDER BY j.seq",
    )
    .fetch_all(&app.db)
    .await?)
}

pub(crate) async fn invalidate(app: &App, job: &str) {
    app.launches.lock().await.remove(job);
}

const REVOKED: &str = "Core отозвал разрешение внешнего запуска. Проверьте состояние в Harness.";

async fn revoke(app: &App, job: &str, reference: &str, queued: bool) -> crate::Result<()> {
    invalidate(app, job).await;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("UPDATE external_launch_grants SET revoked=1 WHERE job=? AND launch_ref=?")
        .bind(job)
        .bind(reference)
        .execute(&mut *tx)
        .await?;
    // Only the queue or a definitely unsent opening can be rejected locally.
    // Once a PUT could have reached the provider, keep the same run ID and
    // slot for observation/fencing under the owner's ordinary authorization.
    // A concurrent stop may have landed during the renewal RPC.
    sqlx::query(
        "UPDATE jobs SET state='cancelled' WHERE id=? AND state='stopping' AND (command IS NULL OR ?)",
    )
    .bind(job)
    .bind(queued)
    .execute(&mut *tx)
    .await?;
    let rejected = sqlx::query(
        "UPDATE jobs SET state='failed' WHERE id=? AND state='starting' AND (command IS NULL OR ?)",
    )
    .bind(job)
    .bind(queued)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    sqlx::query("UPDATE chats SET updated=?,paused=CASE WHEN ? THEN 1 ELSE paused END,problem=?
        WHERE id=(SELECT chat FROM jobs WHERE id=?) AND EXISTS(SELECT 1 FROM jobs WHERE id=? AND (state IN ('starting','running','stopping') OR ?))")
        .bind(crate::now()).bind(rejected).bind(REVOKED).bind(job).bind(job).bind(rejected)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    app.wake.notify_one();
    Ok(())
}

pub(crate) async fn token(
    app: &App,
    job: &str,
    reference: &str,
    queued: bool,
) -> crate::Result<String> {
    if let Some((token, until)) = app.launches.lock().await.get(job)
        && *until > Instant::now()
    {
        return Ok(token.clone());
    }
    let grant = match app
        .bridge
        .service(
            Method::POST,
            "/agent/launch/renew",
            Some(&json!({"launchRef":reference,"runId":job})),
        )
        .await
    {
        Ok(v) => v,
        Err(Problem(StatusCode::FORBIDDEN, _)) => {
            revoke(app, job, reference, queued).await?;
            return Err(Problem(StatusCode::FORBIDDEN, REVOKED));
        }
        // A missing endpoint during a Core upgrade is not evidence that the
        // provider refused admission. Retry under the same run identity.
        Err(_) => return Err(crate::providers::unavailable()),
    };
    let token = grant["token"]
        .as_str()
        .filter(|s| {
            s.starts_with("hosty_provider.2.")
                && s.len() <= 32768
                && !s.contains(char::is_whitespace)
        })
        .ok_or_else(crate::providers::unavailable)?;
    let expiry = time::OffsetDateTime::parse(
        grant["expiresAt"]
            .as_str()
            .ok_or_else(crate::providers::unavailable)?,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| crate::providers::unavailable())?;
    let ttl = (expiry - time::OffsetDateTime::now_utc()).whole_seconds();
    if ttl <= 0 {
        return Err(crate::providers::unavailable());
    }
    if ttl > 30 {
        app.launches.lock().await.insert(
            job.into(),
            (
                token.into(),
                Instant::now() + Duration::from_secs((ttl - 30).min(90) as u64),
            ),
        );
    }
    Ok(token.into())
}

// An independent outbox drains after the terminal snapshot and every scheduled
// output transfer (including its ACK). Deletion also retires the grant. A
// network failure never blocks the scheduler or drops the durable reference.
pub(crate) async fn release_due(app: &App) {
    loop {
        if !matches!(release_one(app).await, Ok(true)) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

async fn release_one(app: &App) -> crate::Result<bool> {
    let Some((job,reference))=sqlx::query_as::<_,(String,String)>(
        "SELECT g.job,g.launch_ref FROM external_launch_grants g LEFT JOIN jobs j ON j.id=g.job
         WHERE g.retry_at<=unixepoch() AND (j.id IS NULL OR j.state IN ('succeeded','failed','cancelled'))
         AND NOT EXISTS(SELECT 1 FROM outputs o WHERE o.job=g.job AND o.retry_at IS NOT NULL)
         ORDER BY g.retry_at LIMIT 1")
        .fetch_optional(&app.db).await? else { return Ok(false); };
    invalidate(app, &job).await;
    let response = app
        .bridge
        .service(
            Method::POST,
            "/agent/launch/release",
            Some(&json!({"launchRef":reference,"runId":job})),
        )
        .await;
    let sql = if response.is_ok_and(|r| r["released"] == true) {
        "DELETE FROM external_launch_grants WHERE job=? AND launch_ref=?"
    } else {
        "UPDATE external_launch_grants SET retry_at=unixepoch()+15 WHERE job=? AND launch_ref=?"
    };
    sqlx::query(sql)
        .bind(job)
        .bind(reference)
        .execute(&app.db)
        .await?;
    Ok(true)
}

// Only pre-upgrade openings lack a renewable reference. Never manufacture
// new launch authority for those rows from a browser login.
pub(crate) async fn expire_unsent(app: &App) -> crate::Result<()> {
    let ids=sqlx::query_scalar::<_,String>("SELECT j.id FROM jobs j JOIN external_launches l ON l.job=j.id
      WHERE l.created<=unixepoch()-120 AND NOT EXISTS(SELECT 1 FROM external_launch_grants g WHERE g.job=j.id) AND (j.state='queued' OR (j.state='starting' AND j.command IS NULL))")
        .fetch_all(&app.db).await?;
    for job in ids {
        if app.feeds.busy(&job) {
            continue;
        }
        let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
        if sqlx::query("UPDATE jobs SET state='failed' WHERE id=? AND (state='queued' OR (state='starting' AND command IS NULL))")
            .bind(&job).execute(&mut *tx).await?.rows_affected()==1 {
            sqlx::query("UPDATE chats SET updated=?,paused=1,problem='Истёк срок разрешения на внешний запуск. Отправьте новый запрос через Core.' WHERE id=?")
            .bind(crate::now()).bind(&job).execute(&mut *tx).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
