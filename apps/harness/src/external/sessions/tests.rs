use super::*;

async fn setup() -> (tempfile::TempDir, App, Caller) {
    let dir = tempfile::tempdir().unwrap();
    let public = "http://127.0.0.1:1";
    let app = App {
        db: crate::database(&dir.path().join("harness.sqlite3"))
            .await
            .unwrap(),
        output_dir: dir.path().to_owned(),
        core: std::sync::Arc::new(
            hosty_app::Client::new(public, crate::APP_ID, "service").unwrap(),
        ),
        bridge: crate::bridge::Bridge::new(public, "service").unwrap(),
        views: Default::default(),
        public: public.to_owned(),
        credentials: Default::default(),
        launches: Default::default(),
        feeds: Default::default(),
        sidebar: Default::default(),
        wake: Default::default(),
    };
    sqlx::raw_sql(r#"INSERT INTO chats(id,owner,title,selection,updated) VALUES
                   ('private','bob','private','{}','now'),('a','alice','a','{}','now'),('b','alice','b','{}','now');
                   INSERT INTO jobs(id,chat,session_id,selection,text,state,reason,context,command) VALUES
                   ('hidden','private','other','{}','private','running','','none','{}'),
                   ('prior','a','first','{}','private','succeeded','','none','{}'),
                   ('turn','a','second','{}','private','running','','none','{}'),
                   ('queued','a',NULL,'{}','private','queued','','none',NULL),
                   ('new','b','third','{}','private','running','','none','{}');
                   UPDATE jobs SET snapshot='{"state":"running","stopConfirmed":false,"writerScopeClosed":true}' WHERE id='turn';
                   UPDATE jobs SET snapshot='{"state":"succeeded","stopConfirmed":true,"writerScopeClosed":true}' WHERE id='prior';"#)
        .execute(&app.db).await.unwrap();
    let caller = Caller {
        user: "alice".to_owned(),
        actor: json!({"principalId":"principal","resourceIds":[]}),
        provider: json!({"appId":crate::APP_ID,"installationId":"harness","key":"default"}),
        token: String::new(),
        check: Value::Null,
    };
    (dir, app, caller)
}

#[tokio::test]
async fn scoped_session_pages_and_run_refs_hide_other_owners_and_live_controls() {
    let (_dir, app, mut caller) = setup().await;
    let mut query = json!({"provider":caller.provider,"limit":2});
    let page = dispatch(&app, &caller, "sessions.query", &query)
        .await
        .unwrap();
    assert_eq!(page["sessions"].as_array().unwrap().len(), 2);
    assert!(!page.to_string().contains("private"));
    assert_eq!(page["sessions"][0]["activeRuns"], json!([]));
    assert_eq!(
        page["sessions"][1]["activeRuns"],
        json!([reference(&caller, "turn")])
    );
    query["cursor"] = page["nextCursor"].clone();
    let next = dispatch(&app, &caller, "sessions.query", &query)
        .await
        .unwrap();
    assert_eq!(next["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(next["sessions"][0]["ref"]["id"], "third");
    assert!(next["nextCursor"].is_null());
    caller.actor["resourceIds"] = json!(["a"]);
    query["conversation"] = reference(&caller, "a");
    assert_eq!(
        dispatch(&app, &caller, "sessions.query", &query)
            .await
            .unwrap_err()
            .1,
        "rescan_required"
    );
    query["cursor"] = Value::Null;
    let filtered = dispatch(&app, &caller, "sessions.query", &query)
        .await
        .unwrap();
    assert_eq!(filtered["sessions"], page["sessions"]);
    assert!(filtered["nextCursor"].is_null());
    caller.actor["resourceIds"] = json!(["second"]);
    let session = dispatch(
        &app,
        &caller,
        "sessions.get",
        &json!({"nativeSession":reference(&caller,"second")}),
    )
    .await
    .unwrap();
    assert_eq!(session, page["sessions"][1]);
    caller.actor["resourceIds"] = json!(["other"]);
    assert_eq!(
        dispatch(
            &app,
            &caller,
            "sessions.get",
            &json!({"nativeSession":reference(&caller,"other")})
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::NOT_FOUND
    );
    let mut get = json!({"run":reference(&caller,"turn")});
    assert_eq!(
        dispatch(&app, &caller, "runs.get", &get)
            .await
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    caller.actor["resourceIds"] = json!(["turn"]);
    get["run"]["provider"]["installationId"] = json!("old");
    assert_eq!(
        dispatch(&app, &caller, "runs.get", &get)
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );
    let mut db = app.db.acquire().await.unwrap();
    assert_eq!(
        observe(&mut db, &caller, "hidden").await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    sqlx::query("INSERT INTO live_inputs VALUES('queued','turn','1','1','turn')")
        .execute(&mut *db)
        .await
        .unwrap();
    assert_eq!(
        observe(&mut db, &caller, "queued").await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    drop(db);
    app.db.close().await;
}

#[tokio::test]
async fn successful_idle_checks_keep_running_and_waiting_current_without_revising_history() {
    let (_dir, app, caller) = setup().await;
    for state in ["running", "waiting_for_input"] {
        sqlx::query("UPDATE jobs SET snapshot=json_set(snapshot,'$.state',?) WHERE id='turn'")
            .bind(state)
            .execute(&app.db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE history_jobs SET updated='2000-01-01T00:00:00Z',observed=NULL WHERE job='turn'",
        )
        .execute(&app.db)
        .await
        .unwrap();
        let history = "SELECT revision,updated FROM history_jobs WHERE job='turn'";
        let before: (i64, String) = sqlx::query_as(history).fetch_one(&app.db).await.unwrap();
        let mut db = app.db.acquire().await.unwrap();
        record_observation(&mut db, "turn", false).await.unwrap();
        let run = observe(&mut db, &caller, "turn").await.unwrap();
        assert_eq!(run["freshness"], "current");
        assert_eq!(run["state"], state);
        assert_ne!(run["observedAt"], before.1);
        assert_eq!(
            before,
            sqlx::query_as(history).fetch_one(&mut *db).await.unwrap()
        );
        sqlx::query("UPDATE history_jobs SET observed='2000-01-01T00:00:00Z' WHERE job='turn'")
            .execute(&mut *db)
            .await
            .unwrap();
        let stale = observe(&mut db, &caller, "turn").await.unwrap();
        assert_eq!(stale["freshness"], "last_known");
        assert_eq!(stale["state"], "unknown");
    }
}

#[tokio::test]
async fn parked_question_is_waiting_in_observations_and_history_until_cleared() {
    let (_dir, app, mut caller) = setup().await;
    caller.actor["resourceIds"] = json!(["a"]);
    let query = json!({"conversation":reference(&caller,"a"),"kinds":["run_state"]});
    let snapshot = json!({"state":"waiting_for_input","phase":"parked","generation":"one",
        "pending":[{"id":"q","revision":"v1","kind":"question","delivery":"next_turn"}],"stopConfirmed":true});
    sqlx::query("UPDATE chats SET session_id='first',binding='{}' WHERE id='a'")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET pending=1,snapshot=?,binding='{}' WHERE id='prior'")
        .bind(snapshot.to_string())
        .execute(&app.db)
        .await
        .unwrap();
    let mut revision = Value::Null;
    let mut history_revision = Value::Null;
    for (action, expected) in [
        ("open", "waiting_for_input"),
        ("answer", "succeeded"),
        ("withdraw", "waiting_for_input"),
        ("switch", "succeeded"),
        ("restore", "waiting_for_input"),
        ("dismiss", "succeeded"),
    ] {
        match action {
            "answer" => {
                sqlx::query("INSERT INTO decision_replies(job,source,decision,revision,generation,request,response)
                 VALUES('queued','prior','q','v1','one','request','{}')").execute(&app.db).await.unwrap();
            }
            "withdraw" => {
                sqlx::query("DELETE FROM decision_replies WHERE job='queued'")
                    .execute(&app.db)
                    .await
                    .unwrap();
            }
            "switch" | "restore" => {
                sqlx::query("UPDATE chats SET session_id=? WHERE id='a'")
                    .bind(if action == "switch" {
                        "second"
                    } else {
                        "first"
                    })
                    .execute(&app.db)
                    .await
                    .unwrap();
            }
            "dismiss" => {
                let actor = crate::auth::Actor {
                    user: caller.user.clone(),
                    token: String::new(),
                };
                crate::decisions::dismiss(
                    &app.db,
                    &actor,
                    "a",
                    &json!({"runId":"prior","generation":"one",
                    "decisionId":"q","decisionRevision":"v1"}),
                )
                .await
                .unwrap();
            }
            _ => {}
        }
        let run = observe(&mut app.db.acquire().await.unwrap(), &caller, "prior")
            .await
            .unwrap();
        assert_eq!(run["state"], expected, "{action}");
        assert_ne!(run["revision"], revision, "{action}");
        revision = run["revision"].clone();
        assert_eq!(run["stopConfirmed"], true);
        let page = crate::external::history::dispatch(&app, &caller, "entries.query", &query)
            .await
            .unwrap();
        let entry = page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["run"]["id"] == "prior")
            .unwrap();
        assert_eq!(entry["data"]["state"], expected, "{action}");
        assert_ne!(entry["revision"], history_revision, "{action}");
        history_revision = entry["revision"].clone();
    }
}

#[tokio::test]
async fn stop_is_fenced_to_one_run_and_idempotent_across_confirmation() {
    let (_dir, app, caller) = setup().await;
    let mut db = app.db.acquire().await.unwrap();
    let run = observe(&mut db, &caller, "turn").await.unwrap();
    assert_eq!(run["writerScopeClosed"], false);
    sqlx::query("UPDATE jobs SET snapshot=NULL WHERE id='prior'")
        .execute(&mut *db)
        .await
        .unwrap();
    assert_eq!(
        observe(&mut db, &caller, "prior").await.unwrap()["stopConfirmed"],
        false
    );
    let prompt = observe(&mut db, &caller, "queued").await.unwrap();
    assert!(prompt["nativeSession"].is_null());
    drop(db);
    let cancel_prompt = json!({"requestId":crate::id(),"expectedRevision":prompt["revision"]});
    let result = cancel(&app, &caller, "principal", "queued", &cancel_prompt)
        .await
        .unwrap();
    assert_eq!(result["state"], "completed");
    assert_eq!(result["run"]["state"], "cancelled");
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT paused FROM chats WHERE id='a'")
            .fetch_one(&app.db)
            .await
            .unwrap()
    );
    let mut body = json!({"requestId":crate::id(),"expectedRevision":"0"});
    assert_eq!(
        cancel(&app, &caller, "principal", "turn", &body)
            .await
            .unwrap_err()
            .1,
        "revision_conflict"
    );
    body["expectedRevision"] = run["revision"].clone();
    assert_eq!(
        cancel(&app, &caller, "principal", "turn", &body)
            .await
            .unwrap_err()
            .1,
        "request_conflict"
    );
    body["requestId"] = json!(crate::id());
    let pending = cancel(&app, &caller, "principal", "turn", &body)
        .await
        .unwrap();
    assert_eq!(pending["state"], "accepted");
    assert_eq!(pending["run"]["stopConfirmed"], false);
    assert_eq!(pending["run"]["writerScopeClosed"], false);
    let stop = sqlx::query_scalar::<_, String>("SELECT stop_id FROM jobs WHERE id='turn'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(
        cancel(&app, &caller, "principal", "turn", &body)
            .await
            .unwrap(),
        pending
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT stop_id FROM jobs WHERE id='turn'")
            .fetch_one(&app.db)
            .await
            .unwrap(),
        stop
    );
    sqlx::query("UPDATE jobs SET state='cancelled',snapshot=? WHERE id='turn'")
        .bind(
            json!({"state":"cancelled","stopConfirmed":true,"writerScopeClosed":true}).to_string(),
        )
        .execute(&app.db)
        .await
        .unwrap();
    let completed = cancel(&app, &caller, "principal", "turn", &body)
        .await
        .unwrap();
    assert_eq!(completed["state"], "completed");
    assert_eq!(completed["run"]["writerScopeClosed"], true);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM jobs WHERE id='new'")
            .fetch_one(&app.db)
            .await
            .unwrap(),
        "running"
    );
    app.db.close().await;
}

#[tokio::test]
async fn notifications_distinguish_stale_observations_and_rescan_other_runs() {
    let (_dir, app, caller) = setup().await;
    let first = notifications(&app, &caller, "turn", &json!({"waitSeconds":0}))
        .await
        .unwrap();
    assert_eq!(first["rescanRequired"], true);
    let body = json!({"cursor":first["cursor"],"waitSeconds":0});
    let other = notifications(&app, &caller, "prior", &body).await.unwrap();
    assert_eq!(other["rescanRequired"], true);
    sqlx::query("UPDATE history_jobs SET updated='2000-01-01T00:00:00Z' WHERE job='turn'")
        .execute(&app.db)
        .await
        .unwrap();
    let stale = notifications(&app, &caller, "turn", &body).await.unwrap();
    assert_ne!(stale["cursor"], first["cursor"]);
    assert_eq!(stale["rescanRequired"], false);
    assert_eq!(stale["run"]["freshness"], "last_known");
    assert_eq!(stale["run"]["state"], "unknown");
    assert_eq!(stale["run"]["stopConfirmed"], false);
    app.db.close().await;
}
