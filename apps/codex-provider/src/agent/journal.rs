//! The event and the projection it advances are committed together.
use super::*;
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
        .bind(bounded(s)?)
        .bind(run)
        .execute(db)
        .await?;
    Ok(())
}
pub fn root() -> Value {
    json!({"agentId":"root"})
}
pub async fn finish(app: &App, s: &mut Value, state: &str) -> Result<()> {
    s["liveInput"] = false.into();
    s["state"] = json!(state);
    s["phase"] = json!(if state == "unknown" {
        "interrupted"
    } else {
        "terminal"
    });
    s["stopConfirmed"] = json!(state != "unknown");
    if state == "unknown" {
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
            let result = json!({"status":state,"messageId":m["id"],"text":m["text"]});
            s["result"] = result.clone();
            record(
                &mut tx,
                s,
                "result.available",
                &root(),
                json!({"result":result}),
            )
            .await?;
        }
    }
    let status = json!({"state":s["state"],"phase":s["phase"],"stopConfirmed":s["stopConfirmed"]});
    record(&mut tx, s, "run.updated", &root(), status).await?;
    let run = string(&s["ref"]["id"])?;
    sqlx::query("UPDATE runs SET terminal=1 WHERE id=?")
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
                        Ok::<_, Infallible>(Event::default().id(pos.to_string()).data(text)),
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
