//! Reserve a receipt before touching the native process. Lost replies must
//! never cause a second delivery, including across provider restarts.
use super::*;
pub struct Input {
    pub op: &'static str,
    pub body: Value,
    pub receipt: Value,
    pub done: oneshot::Sender<Result<Value>>,
}
pub async fn read(app: &App, a: &Auth, run: &str, request: &str) -> Result<Value> {
    let s:String=sqlx::query_scalar("SELECT c.receipt FROM controls c JOIN runs r ON r.id=c.run WHERE c.run=? AND c.id=? AND r.owner=?")
        .bind(run).bind(request).bind(&a.owner).fetch_optional(&app.db).await?.ok_or(MISSING)?;
    Ok(serde_json::from_str(&s)?)
}
pub async fn submit(
    app: &App,
    a: &Auth,
    run: &str,
    op: &'static str,
    body: Value,
) -> Result<Value> {
    let request = uuid(string(&body["requestId"])?)?;
    let hash = digest(format!("{op}:{}", a.hash));
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(old)=sqlx::query("SELECT c.digest,c.receipt FROM controls c JOIN runs r ON r.id=c.run WHERE c.run=? AND c.id=? AND r.owner=?")
        .bind(run).bind(request).bind(&a.owner).fetch_optional(&mut *tx).await?{
        if old.get::<&str,_>("digest")!=hash{return Err(Problem(StatusCode::UNPROCESSABLE_ENTITY,"idempotency_conflict","Изменены данные принятого запроса."))}
        return Ok(serde_json::from_str(old.get("receipt"))?)
    }
    let cancel = op == "runs.cancel";
    let mut s = match sessions::snapshot(&mut tx, a, run).await {
        Ok(s) => s,
        Err(p)
            if p.0 == StatusCode::NOT_FOUND && cancel && body["fenceIfNotAdmitted"].is_object() =>
        {
            let f = &body["fenceIfNotAdmitted"];
            if (!a.actor["originalStartDigest"].is_null()
                && a.actor["originalStartDigest"] != f["startDigest"])
                || a.actor["sessionId"] != f["sessionId"]
            {
                return Err(DENIED);
            }
            let sid = uuid(string(&f["sessionId"])?)?;
            let start = string(&f["startDigest"])?;
            if start.len() != 64 || !start.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(INVALID);
            }
            let session = sessions::read(&mut tx, a, sid).await?;
            let generation = id();
            let receipt = json!({"requestId":request,"run":a.reference(run),"generation":generation,"revision":"1","state":"applied"});
            // Return a terminal observation even if cancellation beats the
            // original start to the server. A late start replays this record.
            let snapshot = json!({"ref":a.reference(run),"generation":generation,"revision":"1","state":"cancelled",
                "phase":"terminal","sessionId":sid,"configurationRevision":session["configurationRevision"],
                "stopConfirmed":true,"writerScopeClosed":true,"freshness":"current","observedAt":now(),
                "effects":{"certainty":"known","unresolvedCallIds":[]},"lastSequence":"0","cursor":"0","pending":[],"messages":[],"outputs":[],"tools":[],"agents":[]});
            let inserted = sqlx::query(
                "INSERT INTO runs(id,owner,session,account,admission,digest,terminal,snapshot)
                VALUES(?,?,?,?,?,?,1,?) ON CONFLICT DO NOTHING",
            )
            .bind(run)
            .bind(&a.owner)
            .bind(sid)
            .bind(string(&session["configuration"]["connection"]["id"])?)
            .bind(string(&a.actor["admissionRef"])?)
            .bind(start)
            .bind(snapshot.to_string())
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() != 1 {
                return Err(CONFLICT);
            }
            sqlx::query("INSERT INTO controls(run,id,digest,receipt) VALUES(?,?,?,?)")
                .bind(run)
                .bind(request)
                .bind(hash)
                .bind(receipt.to_string())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(receipt);
        }
        Err(p) => return Err(p),
    };
    if (!cancel || body["expectedGeneration"].is_string())
        && body["expectedGeneration"] != s["generation"]
    {
        return Err(CONFLICT);
    }
    // Output may have advanced since the consumer read the snapshot. Binding
    // to the actual generation and decision revision still fences stale input.
    if !cancel
        && !(1..=journal::number(&s["revision"]))
            .contains(&journal::number(&body["expectedRevision"]))
    {
        return Err(CONFLICT);
    }
    let mut receipt = json!({"requestId":request,"run":s["ref"],"state":"accepted","generation":s["generation"],"revision":s["revision"]});
    let mut answer = None;
    let mut next = None;
    if op == "runs.control" {
        if body["command"] != "steer" {
            return Err(UNSUPPORTED);
        }
        string(&body["text"])?;
        if s["liveInput"] != true {
            return Err(CONFLICT);
        }
    } else if op == "runs.respond" {
        let d = decision(&s, &body)?;
        let (_, text) = resolve(d, &body["response"])?;
        if d["delivery"] == "next_turn" {
            if body["expectedRevision"] != s["revision"] {
                return Err(CONFLICT);
            }
            let target = id();
            receipt["state"] = json!("applied");
            receipt["continuation"] =
                json!({"state":"awaiting_authorization","run":a.reference(&target)});
            next = Some(target);
            answer = Some(text);
            remove(&mut s, &body);
            journal::record(
                &mut tx,
                &mut s,
                "decision.resolved",
                &journal::root(),
                json!({"decisionId":body["decisionId"]}),
            )
            .await?;
        }
    } else if s["stopConfirmed"] == true {
        receipt["state"] = json!("applied");
    }
    let sender = if receipt["state"] == "accepted" {
        Some(
            app.active
                .commands
                .lock()
                .await
                .get(run)
                .cloned()
                .ok_or(CONFLICT)?
                .try_reserve_owned()
                .map_err(|_| CONFLICT)?,
        )
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO controls(run,id,digest,receipt,continuation,answer) VALUES(?,?,?,?,?,?)",
    )
    .bind(run)
    .bind(request)
    .bind(hash)
    .bind(receipt.to_string())
    .bind(next)
    .bind(answer)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(sender) = sender else {
        return Ok(receipt);
    };
    let (done, recv) = oneshot::channel();
    sender.send(Input {
        op,
        body,
        receipt: receipt.clone(),
        done,
    });
    match tokio::time::timeout(Duration::from_secs(18), recv).await {
        Ok(Ok(reply)) => reply,
        _ => Ok(receipt),
    }
}
pub fn question(params: &Value, method: &str) -> Result<Value> {
    let q = method.starts_with("item/tool/requestUserInput");
    let mut d = json!({"id":id(),"revision":"1","delivery":"continue_run","kind":if q{"question"}else{"approval"},
        "isBlocking":!method.ends_with("Async"),"source":journal::root()});
    if q {
        let mut questions = vec![];
        for item in array(&params["questions"]) {
            if item["isSecret"] == true || questions.len() >= 8 {
                return Err(DENIED);
            }
            let mut options = vec![];
            for (i, opt) in array(&item["options"]).iter().enumerate() {
                options.push(json!({"id":format!("option-{i}"),"label":string(&opt["label"])?,"description":opt["description"]}));
            }
            questions.push(json!({"id":string(&item["id"])?,"text":string(&item["question"])?,"header":item["header"],
                "allowText":options.is_empty()||item["isOther"]!=false,"options":options}));
        }
        if questions.is_empty() {
            return Err(INVALID);
        }
        d["questions"] = questions.into();
    } else {
        d["title"] = json!(if method.contains("fileChange") {
            "Разрешить изменение файлов?"
        } else if params["networkApprovalContext"].is_object() {
            "Разрешить доступ к сети?"
        } else {
            "Разрешить выполнение команды?"
        });
        d["toolName"] = json!(method);
        let mut input = json!({});
        for field in [
            "kind",
            "command",
            "reason",
            "cwd",
            "grantRoot",
            "networkApprovalContext",
            "additionalPermissions",
        ] {
            if !params[field].is_null() {
                input[field] = params[field].clone();
            }
        }
        d["input"] = input;
    }
    Ok(d)
}
fn decision<'a>(s: &'a Value, body: &Value) -> Result<&'a Value> {
    array(&s["pending"])
        .iter()
        .find(|q| q["id"] == body["decisionId"] && q["revision"] == body["decisionRevision"])
        .ok_or(CONFLICT)
}
fn resolve(d: &Value, response: &Value) -> Result<(Value, String)> {
    if d["kind"] != response["kind"] {
        return Err(INVALID);
    }
    if d["kind"] == "approval" {
        let action = match string(&response["decision"])? {
            "allow" => "accept",
            "deny" => "decline",
            _ => return Err(INVALID),
        };
        return Ok((json!({"decision":action}), String::new()));
    }
    let mut answers = json!({});
    let mut text = String::from("Ответы на вопросы агента:\n");
    for q in array(&d["questions"]) {
        let key = string(&q["id"])?;
        let choice = string(&response["answers"][key])?;
        let label = match array(&q["options"]).iter().find(|o| o["id"] == choice) {
            Some(o) => string(&o["label"])?,
            None if q["allowText"] == true => choice,
            _ => return Err(INVALID),
        };
        answers[key] = json!({"answers":[label]});
        text.push_str(&format!("{}\n{}\n", string(&q["text"])?, label));
    }
    Ok((json!({"answers":answers}), text))
}
fn remove(s: &mut Value, b: &Value) {
    if let Some(p) = s["pending"].as_array_mut() {
        p.retain(|d| d["id"] != b["decisionId"])
    }
}
pub fn state(s: &mut Value) {
    let waiting = array(&s["pending"])
        .iter()
        .any(|d| d["isBlocking"] != false);
    s["state"] = json!(if waiting {
        "waiting_for_input"
    } else {
        "running"
    });
    s["phase"] = json!(if waiting { "waiting" } else { "executing" });
    s["liveInput"] = json!(crate::LIVE_INPUT && !waiting);
}
pub fn command(
    s: &Value,
    b: &Value,
    ids: &HashMap<String, Value>,
    reply: oneshot::Sender<Result<()>>,
) -> Result<native::Command> {
    if b["decisionId"].is_null() {
        if s["liveInput"] != true {
            return Err(CONFLICT);
        }
        return Ok(native::Command::Steer {
            text: string(&b["text"])?.into(),
            reply,
        });
    }
    let d = decision(s, b)?;
    let (result, text) = resolve(d, &b["response"])?;
    if d["isBlocking"] == false {
        Ok(native::Command::Steer { text, reply })
    } else {
        let id = ids.get(string(&d["id"])?).ok_or(CONFLICT)?.clone();
        Ok(native::Command::Respond { id, result, reply })
    }
}
pub async fn settle(app: &App, s: &mut Value, mut input: Input, status: &str) -> Result<()> {
    let mut tx = app.db.begin().await?;
    // Unknown delivery consumes this decision too. Keep the uncertain
    // receipt, but never offer the same answer again on the next turn.
    if matches!(status, "applied" | "unknown") && input.op == "runs.respond" {
        remove(s, &input.body);
        state(s);
        journal::record(
            &mut tx,
            s,
            "decision.resolved",
            &journal::root(),
            json!({"decisionId":input.body["decisionId"]}),
        )
        .await?;
    }
    input.receipt["state"] = json!(status);
    input.receipt["revision"] = s["revision"].clone();
    sqlx::query("UPDATE controls SET receipt=? WHERE run=? AND id=?")
        .bind(input.receipt.to_string())
        .bind(string(&s["ref"]["id"])?)
        .bind(string(&input.body["requestId"])?)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    app.active.changed.notify_waiters();
    let _ = input.done.send(Ok(input.receipt));
    Ok(())
}
