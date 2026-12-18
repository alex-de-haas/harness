//! Observations expose qualified identifiers, never the chat transcript,
//! account binding, native thread handle or the provider's raw snapshot.
use super::history::signed;
use super::*;
use sqlx::{SqliteConnection, sqlite::SqliteRow};
use tokio::time::{Duration, Instant};

#[cfg(test)]
mod tests;

pub(super) async fn dispatch(app: &App, caller: &Caller, op: &str, input: &Value) -> Result<Value> {
    let principal = caller.actor["principalId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(denied)?;
    let resource = match op {
        "sessions.query" => {
            if !same_provider(&caller.provider, &input["provider"]) {
                return Err(missing());
            }
            input.get("conversation").filter(|c| !c.is_null())
        }
        "sessions.get" => Some(&input["nativeSession"]),
        "runs.get" | "runs.notifications" | "runs.cancel" => Some(&input["run"]),
        _ => return Err(missing()),
    };
    let id = resource
        .map(|r| {
            if !same_provider(&caller.provider, &r["provider"]) {
                return Err(missing());
            }
            r["id"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(invalid)
        })
        .transpose()?;
    if caller.actor["resourceIds"] != json!(id.as_slice()) {
        return Err(denied());
    }
    if op == "sessions.query" {
        return sessions(app, caller, id, None, input).await;
    }
    let id = id.ok_or_else(invalid)?;
    match op {
        "sessions.get" => sessions(app, caller, None, Some(id), input).await,
        "runs.notifications" => notifications(app, caller, id, input).await,
        "runs.cancel" => {
            caller.revalidate(app).await?;
            cancel(app, caller, principal, id, input).await
        }
        "runs.get" => {
            let mut db = app.db.acquire().await?;
            observe(&mut db, caller, id).await
        }
        _ => Err(missing()),
    }
}

fn reference(caller: &Caller, id: &str) -> Value {
    json!({"provider":caller.provider, "id":id})
}

fn bounded(value: &Value, default: i64, min: i64, max: i64) -> Result<i64> {
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_i64()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(invalid)
}

fn rescan() -> Fault {
    Fault(
        StatusCode::GONE,
        "rescan_required",
        "Restart the native session query.",
    )
}

// The native ID becomes observable after a successful session handshake.
// Job rows without a command or snapshot can still be provisional, including
// the temporary ID waiting on a next-turn question reservation.
async fn sessions(
    app: &App,
    caller: &Caller,
    chat: Option<&str>,
    native: Option<&str>,
    input: &Value,
) -> Result<Value> {
    let limit = bounded(&input["limit"], 50, 1, 200)?;
    let cursor = input.get("cursor").filter(|v| !v.is_null());
    let offset = if let Some(cursor) = cursor {
        cursor
            .as_str()
            .and_then(|c| c.split_once('.'))
            .and_then(|(n, _)| n.parse::<i64>().ok())
            .filter(|n| *n > 0)
            .ok_or_else(rescan)?
    } else {
        0
    };
    let rows=sqlx::query(
        "WITH grouped AS (
         SELECT j.session_id,j.chat,MAX(h.revision) AS revision,MIN(j.seq) AS first_job,
         json_group_array(j.id) FILTER (WHERE j.state IN ('queued','starting','running','stopping')) AS active
         FROM jobs j JOIN chats c ON c.id=j.chat JOIN history_jobs h ON h.job=j.id
         WHERE c.owner=?1 AND j.session_id IS NOT NULL AND (?2 IS NULL OR j.chat=?2)
         AND (?3 IS NULL OR j.session_id=?3) AND (j.command IS NOT NULL OR j.snapshot IS NOT NULL
              OR EXISTS(SELECT 1 FROM external_continuations x WHERE x.job=j.id))
         GROUP BY j.session_id,j.chat)
         SELECT *,COUNT(*) OVER() AS total,MAX(first_job) OVER() AS newest
         FROM grouped ORDER BY session_id LIMIT ?4 OFFSET ?5"
    ).bind(&caller.user).bind(chat).bind(native).bind(limit).bind(offset).fetch_all(&app.db).await?;
    let total = rows.first().map_or(0, |r| r.get::<i64, _>("total"));
    let newest = rows.first().map_or(0, |r| r.get::<i64, _>("newest"));
    let page_cursor = |position: i64| {
        format!(
            "{position}.{}",
            signed(&json!([
                "sessions.query",
                caller.provider,
                caller.user,
                caller.actor["principalId"],
                chat,
                limit,
                total,
                newest,
                position
            ]))
        )
    };
    if let Some(cursor) = cursor
        && (rows.is_empty() || cursor != &page_cursor(offset))
    {
        return Err(rescan());
    }
    let mut list = Vec::with_capacity(rows.len());
    for row in rows {
        let active: Vec<String> =
            serde_json::from_str(row.get("active")).map_err(|_| unavailable())?;
        if active.len() > 200 {
            return Err(budget());
        }
        let runs: Vec<_> = active.iter().map(|id| reference(caller, id)).collect();
        let mut capabilities = vec!["session.read", "session.list", "run.cancel", "run.events"];
        if active.is_empty() && row.get::<&str, _>("session_id") == row.get::<&str, _>("chat") {
            let mut db = app.db.acquire().await?;
            if launch::continuation::available(
                &mut db,
                row.get("chat"),
                &caller.user,
                row.get("revision"),
            )
            .await
            {
                capabilities.push("session.continue");
            }
        }
        list.push(json!({
            "ref":reference(caller,row.get("session_id")),
            "revision":row.get::<i64,_>("revision").to_string(),
            "conversation":reference(caller,row.get("chat")),
            "activeRuns":runs,
            "capabilities":capabilities
        }));
    }
    if native.is_some() {
        return list.pop().ok_or_else(missing);
    }
    let end = offset + list.len() as i64;
    let next = (end < total).then(|| page_cursor(end));
    Ok(
        json!({"sessions":list,"availability":"available","nextCursor":next,"observedAt":crate::now()}),
    )
}

// Record successful checks even when the provider returns exactly the same
// snapshot. Throttle idle writes without bumping any transcript revision.
pub(crate) async fn record_observation(
    db: &mut SqliteConnection,
    id: &str,
    changed: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE history_jobs SET observed=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE job=? AND (? OR observed IS NULL OR unixepoch(observed)<=unixepoch()-10)",
    )
    .bind(id)
    .bind(changed)
    .execute(db)
    .await?;
    Ok(())
}

async fn row(db: &mut SqliteConnection, caller: &Caller, id: &str) -> Result<SqliteRow> {
    sqlx::query(
        "SELECT j.chat,j.state,CASE WHEN j.state='succeeded' AND j.pending>0 THEN
         EXISTS(SELECT 1 FROM open_decisions d WHERE d.id=j.id) ELSE 0 END AS question_open,h.revision,coalesce(h.observed,h.updated) AS updated,
         CASE WHEN j.command IS NOT NULL OR j.snapshot IS NOT NULL
              OR EXISTS(SELECT 1 FROM external_continuations x WHERE x.job=j.id)
              THEN j.session_id END AS native,
         (j.snapshot IS NULL AND (j.command IS NULL OR (j.state='cancelled' AND j.stop_id IS NULL))) AS local,
         j.snapshot->>'state' AS observed,
         j.snapshot->>'phase' AS phase,j.snapshot->>'freshness' AS freshness,
         j.snapshot->>'stopConfirmed' IS 1 AS stopped,
         j.snapshot->>'writerScopeClosed' IS 1 AS closed,
         unixepoch(coalesce(h.observed,h.updated))<unixepoch()-90 AS stale
         FROM jobs j JOIN chats c ON c.id=j.chat JOIN history_jobs h ON h.job=j.id
         WHERE j.id=? AND c.owner=?
           AND NOT EXISTS (SELECT 1 FROM live_inputs WHERE job=j.id)
           AND NOT EXISTS (SELECT 1 FROM decision_replies WHERE job=j.id AND reserved=0)",
    )
    .bind(id)
    .bind(&caller.user)
    .fetch_optional(db)
    .await?
    .ok_or_else(missing)
}

fn project(caller: &Caller, id: &str, row: &SqliteRow) -> Value {
    let stored = row.get::<&str, _>("state");
    let observed = row.get::<Option<&str>, _>("observed");
    let terminal = matches!(stored, "succeeded" | "failed" | "cancelled");
    // A rejection before preparing a command or a local dequeue never opens
    // a native writer. Once a command could have reached the provider, only
    // a confirmed snapshot can establish native termination.
    let pre_admission = matches!(stored, "failed" | "cancelled") && row.get::<bool, _>("local");
    // A cached active snapshot must not indefinitely attest to live execution
    // after a restart or credential loss. The normal worker polls at most
    // 30s apart, so allow three silent intervals before reporting last_known.
    let stale = !terminal && stored != "queued" && row.get::<bool, _>("stale");
    let unknown = stale
        || observed == Some("unknown")
        || row.get::<Option<&str>, _>("phase") == Some("interrupted")
        || matches!(
            row.get::<Option<&str>, _>("freshness"),
            Some("last_known" | "unavailable")
        );
    let confirmed = pre_admission || (terminal && !unknown && row.get::<bool, _>("stopped"));
    let state = match stored {
        _ if unknown => "unknown",
        "starting" => "queued",
        "stopping" => "unknown",
        _ if waiting_for_input(stored, observed, row.get("question_open")) => "waiting_for_input",
        "running" if observed == Some("queued") => "queued",
        _ => stored,
    };
    let closed = confirmed && row.get::<bool, _>("closed");
    let native = row
        .get::<Option<&str>, _>("native")
        .map(|sid| reference(caller, sid));
    let revision = format!("{}{}", row.get::<i64, _>("revision"), u8::from(stale));
    json!({
        "ref":reference(caller,id),"revision":revision,"observedAt":row.get::<&str,_>("updated"),
        "state":state,"freshness":if unknown {"last_known"}else{"current"},
        "stopConfirmed":confirmed,"writerScopeClosed":closed,"nativeSession":native,
        "conversation":reference(caller,row.get("chat"))
    })
}

async fn observe(db: &mut SqliteConnection, caller: &Caller, id: &str) -> Result<Value> {
    Ok(project(caller, id, &row(db, caller, id).await?))
}

async fn notifications(app: &App, caller: &Caller, id: &str, input: &Value) -> Result<Value> {
    let wait = bounded(&input["waitSeconds"], 20, 0, 20)?;
    let deadline = Instant::now() + Duration::from_secs(wait as u64);
    let cursor = |revision: &str| {
        format!(
            "{revision}.{}",
            signed(&json!([
                "runs.notifications",
                caller.provider,
                caller.user,
                caller.actor["principalId"],
                id,
                revision
            ]))
        )
    };
    let after = input["cursor"].as_str().and_then(|s| {
        let (revision, _) = s.split_once('.')?;
        (s == cursor(revision)).then_some(revision)
    });
    let (mut run, version) = {
        let mut db = app.db.acquire().await?;
        let source = row(&mut db, caller, id).await?;
        (
            project(caller, id, &source),
            source.get::<i64, _>("revision"),
        )
    };
    if after.is_some() && after == run["revision"].as_str() && wait > 0 {
        // Release the database between polls. The cheap revision check never
        // reads a large transcript or causes another request to the provider.
        loop {
            tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_secs(1))).await;
            if Instant::now() >= deadline {
                break;
            }
            let revision: Option<i64> =
                sqlx::query_scalar("SELECT revision FROM history_jobs WHERE job=?")
                    .bind(id)
                    .fetch_optional(&app.db)
                    .await?;
            if revision != Some(version) {
                break;
            }
        }
        let mut db = app.db.acquire().await?;
        run = observe(&mut db, caller, id).await?;
    }
    let next = cursor(run["revision"].as_str().ok_or_else(unavailable)?);
    Ok(json!({"run":run,"cursor":next,"rescanRequired":after.is_none()}))
}

async fn cancel(
    app: &App,
    caller: &Caller,
    principal: &str,
    id: &str,
    input: &Value,
) -> Result<Value> {
    let request = input["requestId"]
        .as_str()
        .and_then(|s| uuid::Uuid::try_parse(s).ok())
        .ok_or_else(invalid)?
        .to_string();
    let expected = input["expectedRevision"]
        .as_str()
        .filter(|s| (1..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(invalid)?;
    let mut db = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let item = row(&mut db, caller, id).await?;
    let chat = item.get::<&str, _>("chat");
    let state = item.get::<&str, _>("state");
    let receipt = sqlx::query(
        "SELECT job,expected,rejected FROM external_cancel
          WHERE owner=? AND principal=? AND request=?",
    )
    .bind(&caller.user)
    .bind(principal)
    .bind(&request)
    .fetch_optional(&mut *db)
    .await?;
    let mut interrupt = false;
    let rejected = if let Some(receipt) = receipt {
        if receipt.get::<&str, _>("job") != id || receipt.get::<&str, _>("expected") != expected {
            return Err(Fault(
                StatusCode::CONFLICT,
                "request_conflict",
                "Cancellation UUID already used for different input.",
            ));
        }
        receipt.get::<bool, _>("rejected")
    } else {
        let rejected = project(caller, id, &item)["revision"] != expected;
        sqlx::query("INSERT INTO external_cancel(owner,principal,request,job,expected,rejected) VALUES (?,?,?,?,?,?)")
            .bind(&caller.user).bind(principal).bind(&request).bind(id).bind(expected).bind(rejected)
            .execute(&mut *db).await?;
        if !rejected {
            match state {
                "queued" => {
                    // There is no in-flight native admission for a queued job.
                    // Keep the receipt and run identity visible for retries.
                    sqlx::query("UPDATE jobs SET state='cancelled' WHERE id=?")
                        .bind(id)
                        .execute(&mut *db)
                        .await?;
                }
                "starting" | "running" => {
                    // The single worker owns cancellation and reconciliation.
                    // Never give an external credential to an agent provider.
                    sqlx::query("UPDATE chats SET paused=1 WHERE id=?")
                        .bind(chat)
                        .execute(&mut *db)
                        .await?;
                    sqlx::query("UPDATE jobs SET state='stopping',stop_id=?,retry_at=0 WHERE id=?")
                        .bind(crate::id())
                        .bind(id)
                        .execute(&mut *db)
                        .await?;
                    interrupt = true;
                }
                _ => {}
            }
        }
        rejected
    };
    if rejected {
        db.commit().await?;
        return Err(Fault(
            StatusCode::CONFLICT,
            "revision_conflict",
            "Read the current run before cancelling it.",
        ));
    }
    let run = observe(&mut db, caller, id).await?;
    db.commit().await?;
    if interrupt {
        app.feeds.interrupt(chat);
    }
    app.wake.notify_one();
    let outcome = if run["stopConfirmed"] == true {
        "completed"
    } else {
        "accepted"
    };
    Ok(json!({"requestId":request,"state":outcome,"run":run}))
}
