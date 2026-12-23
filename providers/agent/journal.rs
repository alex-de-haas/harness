//! The event and the projection it advances are committed together.
use super::*;
#[path = "usage.rs"]
mod usage;
use axum::response::sse::{Event, KeepAlive, Sse};
use std::convert::Infallible;
pub fn number(v: &Value) -> i64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or_default()
}
pub fn block<'a>(list: &'a mut Value, key: &str, id: &Value) -> Result<&'a mut Value> {
    let list = list.as_array_mut().ok_or(INVALID)?;
    let index = list.iter().position(|v| v[key] == *id).unwrap_or_else(|| {
        list.push(json!({(key):id}));
        list.len() - 1
    });
    Ok(&mut list[index])
}
fn project(s: &mut Value, kind: &str, source: &Value, data: &Value) -> Result<()> {
    match kind {
        "message.started" | "message.delta" | "message.completed" => {
            let m = block(&mut s["messages"], "id", &data["messageId"])?;
            m["source"] = source.clone();
            m["role"] = json!("assistant");
            if !m["text"].is_string() {
                m["text"] = json!("")
            }
            if kind == "message.delta" {
                if let Value::String(t) = &mut m["text"] {
                    t.push_str(data["text"].as_str().unwrap_or(""));
                }
            } else if kind == "message.completed" && data["text"].is_string() {
                m["text"] = data["text"].clone()
            }
            m["state"] = json!(if kind == "message.completed" {
                "complete"
            } else {
                "streaming"
            });
        }
        "tool.started" | "tool.completed" | "tool.output" => {
            let t = block(&mut s["tools"], "id", &data["toolCallId"])?;
            t["source"] = source.clone();
            if let Some(fields) = data.as_object() {
                for (k, v) in fields {
                    if k != "toolCallId" {
                        t[k] = v.clone()
                    }
                }
            }
        }
        "agent.updated" => {
            *block(&mut s["agents"], "agentId", &data["agent"]["agentId"])? = data["agent"].clone()
        }
        "usage.updated" if source["agentId"] == "root" => usage::observe(s, data),
        "context.updated" => {
            s["latestContext"] = json!({"sequence":s["lastSequence"],"usage":data["usage"]})
        }
        "extension" if data["output"].is_object() => {
            *block(&mut s["outputs"], "id", &data["output"]["id"])? = data["output"].clone()
        }
        _ => (),
    }
    Ok(())
}
pub fn bump(s: &mut Value) {
    s["revision"] = json!((number(&s["revision"]) + 1).to_string());
    s["observedAt"] = json!(now());
}
fn bounded(s: &Value) -> Result<String> {
    let mut text = serde_json::to_string(s)?;
    if text.len() > 1_000_000 {
        let mut copy = s.clone();
        for tool in copy["tools"].as_array_mut().ok_or(INVALID)? {
            if let Some(t) = tool.as_object_mut() {
                for key in [
                    "input",
                    "inputPreview",
                    "output",
                    "inputMetrics",
                    "outputMetrics",
                ] {
                    t.remove(key);
                }
            }
        }
        copy["coverage"] = json!({"tools":"truncated","messages":"complete"});
        text = copy.to_string();
        if text.len() > 1_000_000 && copy.get("modelRequests").is_some() {
            copy["modelRequests"] = json!([]);
            copy["requestsTruncated"] = json!(true);
            text = copy.to_string();
            if text.len() <= 1_000_000 {
                return Ok(text);
            }
        }
        for name in ["tools", "agents", "messages"] {
            while text.len() > 1_000_000 && array(&copy[name]).len() > 1 {
                let v = copy[name].as_array_mut().ok_or(INVALID)?;
                v.drain(..v.len() / 2);
                copy["coverage"]["messages"] = json!("truncated");
                text = copy.to_string();
            }
        }
        if text.len() > 1_000_000 {
            copy["coverage"]["messages"] = json!("truncated");
            copy["result"].as_object_mut().map(|v| v.remove("text"));
            for m in copy["messages"].as_array_mut().ok_or(INVALID)? {
                if let Value::String(t) = &mut m["text"] {
                    t.truncate(t.floor_char_boundary(100_000.min(t.len())))
                }
            }
            text = copy.to_string();
        }
    }
    Ok(text)
}
pub async fn append(
    app: &App,
    s: &mut Value,
    kind: &str,
    source: &Value,
    data: Value,
) -> Result<()> {
    let mut tx = app.db.begin().await?;
    record(&mut tx, s, kind, source, data).await?;
    tx.commit().await?;
    app.active.changed.notify_waiters();
    Ok(())
}
pub async fn record(
    db: &mut SqliteConnection,
    s: &mut Value,
    kind: &str,
    source: &Value,
    data: Value,
) -> Result<()> {
    let n = number(&s["lastSequence"]) + 1;
    s["lastSequence"] = json!(n.to_string());
    s["cursor"] = s["lastSequence"].clone();
    bump(s);
    project(s, kind, source, &data)?;
    let snapshot = bounded(s)?;
    let data = match kind {
        "run.updated" => json!({"snapshot":serde_json::from_str::<Value>(&snapshot)?}),
        "decision.requested" => {
            json!({"decisionId":data["decision"]["id"],"decision":data["decision"]})
        }
        "extension" if data["output"].is_object() => {
            json!({"namespace":format!("{}.output",crate::APP_ID),"output":data["output"]})
        }
        _ => data,
    };
    let event = json!({"schemaVersion":"agent-event.1","runId":s["ref"]["id"],"generation":s["generation"],
        "sequence":s["lastSequence"],"revision":s["revision"],"occurredAt":s["observedAt"],"type":kind,"source":source,"data":data});
    let run = string(&s["ref"]["id"])?;
    sqlx::query("INSERT INTO events(run,seq,event) VALUES(?,?,?)")
        .bind(run)
        .bind(n)
        .bind(event.to_string())
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE runs SET snapshot=? WHERE id=?")
        .bind(snapshot)
        .bind(run)
        .execute(db)
        .await?;
    Ok(())
}
pub fn root() -> Value {
    json!({"agentId":"root"})
}
pub async fn effect(app: &App, s: &mut Value, key: &str, started: bool) -> Result<()> {
    let active = s["effects"]["unresolvedCallIds"]
        .as_array_mut()
        .ok_or(INVALID)?;
    if started {
        if active.iter().any(|k| k == key) || active.len() >= 1024 {
            return Err(CONFLICT);
        }
        active.push(json!(key));
    } else {
        active.retain(|v| v != key);
    }
    let unknown = !active.is_empty();
    s["effects"]["certainty"] = json!(if unknown { "unknown" } else { "known" });
    let data = json!({"namespace":format!("{}.effects",crate::APP_ID),"effects":s["effects"]});
    append(app, s, "extension", &root(), data).await
}
pub async fn finish(app: &App, s: &mut Value, state: &str) -> Result<()> {
    let unresolved = !array(&s["effects"]["unresolvedCallIds"]).is_empty();
    if unresolved {
        s["effects"]["certainty"] = json!("unknown");
        s["writerScopeClosed"] = false.into();
    }
    let state = if unresolved && state != "unknown" {
        s["result"] = json!({"status":"failed","error":{"code":"tool_outcome_unknown","retryable":false,"message":"Результат действия неизвестен. Проверьте изменения перед продолжением."}});
        "failed"
    } else {
        state
    };
    s["liveInput"] = false.into();
    s["state"] = json!(state);
    s["phase"] = json!(if state == "unknown" {
        "interrupted"
    } else {
        "terminal"
    });
    s["stopConfirmed"] = json!(state != "unknown");
    if state == "unknown" {
        s["writerScopeClosed"] = json!(false);
        s["effects"]["certainty"] = json!("unknown");
    }
    if state != "succeeded" {
        s["pending"] = json!([])
    } else {
        let pending = s["pending"].as_array_mut().ok_or(INVALID)?;
        pending.retain(|d| d["isBlocking"] == false);
        for d in pending {
            d["delivery"] = json!("next_turn");
        }
    }
    for m in s["messages"].as_array_mut().ok_or(INVALID)? {
        if m["state"] == "streaming" {
            m["state"] = json!("interrupted");
        }
    }
    for out in s["outputs"].as_array_mut().ok_or(INVALID)? {
        if out["state"] == "generating" {
            out["state"] = json!(if state == "cancelled" {
                "cancelled"
            } else {
                "failed"
            });
        }
    }
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if state == "succeeded" {
        let answer = array(&s["messages"])
            .iter()
            .rev()
            .find(|m| m["source"]["agentId"] == "root" && m["state"] == "complete");
        if let Some(m) = answer {
            s["result"] = json!({"status":state,"messageId":m["id"],"text":m["text"]});
        }
    }
    if let Some(mut usage) = s
        .as_object_mut()
        .and_then(|fields| fields.remove("modelUsage"))
    {
        if state != "succeeded"
            || (usage["scope"] == "thread"
                && array(&s["agents"])
                    .iter()
                    .any(|a| a["parentAgentId"] == "root"))
        {
            usage["partial"] = json!(true);
        }
        if !s["result"].is_object() {
            s["result"] = json!({"status":state});
        }
        s["result"]["usage"] = usage;
    }
    if state == "succeeded" && s["result"].is_object() {
        let result = s["result"].clone();
        record(
            &mut tx,
            s,
            "result.available",
            &root(),
            json!({"result":result}),
        )
        .await?;
    }
    let status = json!({"state":s["state"],"phase":s["phase"],"stopConfirmed":s["stopConfirmed"]});
    record(&mut tx, s, "run.updated", &root(), status).await?;
    let run = string(&s["ref"]["id"])?;
    sqlx::query("UPDATE runs SET terminal=? WHERE id=?")
        .bind(state != "unknown")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE sessions SET revision=revision+1 WHERE id=?")
        .bind(string(&s["sessionId"])?)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE controls SET receipt=json_set(receipt,'$.state','unknown') WHERE run=? AND json_extract(receipt,'$.state')='accepted'").bind(run).execute(&mut *tx).await?;
    tx.commit().await?;
    app.active.changed.notify_waiters();
    Ok(())
}
pub async fn recover(app: &App) -> Result<()> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT snapshot FROM runs WHERE terminal=0")
        .fetch_all(&app.db)
        .await?;
    for row in rows {
        // A restart is not evidence that the remote turn did or did not finish.
        let mut snapshot: Value = serde_json::from_str(&row)?;
        finish(app, &mut snapshot, "unknown").await?;
    }
    reap(app).await
}

// Check for exit only. Never signal or terminate an unrelated process when
// a PID has been recycled or access is denied.
#[cfg(unix)]
fn gone(pid: u32) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 {
        return false;
    }
    // A previous provider may have died before dropping its scope. The
    // session leader can exit before the last member of the same group.
    // SAFETY: signal zero checks existence and sends no signal.
    [pid as i32, -(pid as i32)]
        .into_iter()
        .all(|target| unsafe {
            libc::kill(target, 0) == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        })
}
#[cfg(windows)]
fn gone(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    if pid == 0 {
        return false;
    }
    // SAFETY: query-only handle, closed exactly once, exit code is local.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_INVALID_PARAMETER;
        }
        let mut status = 0;
        let exited = GetExitCodeProcess(handle, &mut status) != 0 && status != 259;
        CloseHandle(handle);
        exited
    }
}
pub async fn reap(app: &App) -> Result<()> {
    let rows=sqlx::query("SELECT snapshot,process_id,workspace,admission FROM runs WHERE terminal=0 AND json_extract(snapshot,'$.phase')='interrupted'").fetch_all(&app.db).await?;
    for row in rows {
        if row
            .get::<Option<u32>, _>("process_id")
            .is_some_and(|pid| pid != 0 && !gone(pid))
        {
            continue;
        }
        let mut s: Value = serde_json::from_str(row.get("snapshot"))?;
        let run = uuid(string(&s["ref"]["id"])?)?;
        if row.get::<bool, _>("workspace")
            && bridge::release(app, row.get("admission"), &s["generation"], false)
                .await
                .is_err()
        {
            continue;
        }
        let _ = tokio::fs::remove_dir_all(app.data.join(format!("turn-{run}"))).await;
        // The local worker has now demonstrably exited. Keep the delivery
        // outcome explicitly unknown even when releasing its execution slot.
        s["deliveryOutcome"] = json!("unknown");
        // Recovery already finalized the partial counters. Feed them back to
        // finish before either interruption error replaces the previous result.
        if s["modelUsage"].is_null() && s["result"]["usage"].is_object() {
            s["modelUsage"] = s["result"]["usage"].take();
        }
        s["result"] = json!({"status":"failed","error":{"code":"provider_interrupted","retryable":false,"message":"Провайдер завершился без подтверждения результата. Проверьте изменения перед повторной отправкой."}});
        finish(app, &mut s, "failed").await?;
    }
    Ok(())
}
pub async fn stream(app: App, s: Value, after: Option<&String>, auth: Value) -> Result<Response> {
    let position = after.map_or(Ok(0), |s| s.parse::<i64>().map_err(|_| INVALID))?;
    if position < 0 || position > number(&s["lastSequence"]) {
        return Err(INVALID);
    }
    let run = string(&s["ref"]["id"])?.to_owned();
    let state = (app, run, position, std::time::Instant::now(), auth);
    let stream = futures_util::stream::unfold(
        state,
        |(app, run, mut pos, mut checked, auth)| async move {
            loop {
                if checked.elapsed() > Duration::from_secs(30) {
                    app.service("/agent/introspect", &auth).await.ok()?;
                    checked = std::time::Instant::now();
                }
                let row=sqlx::query("SELECT terminal,event FROM runs LEFT JOIN events ON run=runs.id AND seq=? WHERE runs.id=? AND discarded=0")
                .bind(pos+1).bind(&run).fetch_optional(&app.db).await.ok()??;
                if let Some(text) = row.get::<Option<String>, _>("event") {
                    pos += 1;
                    return Some((
                        Ok::<_, Infallible>(
                            Event::default()
                                .event("agent")
                                .id(pos.to_string())
                                .data(text),
                        ),
                        (app, run, pos, checked, auth),
                    ));
                }
                if row.get::<bool, _>("terminal") {
                    return None;
                }
                let _ =
                    tokio::time::timeout(Duration::from_millis(250), app.active.changed.notified())
                        .await;
            }
        },
    );
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}
