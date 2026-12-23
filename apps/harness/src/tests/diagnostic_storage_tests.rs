use super::*;

const SETTINGS: &str = "/api/settings/diagnostics";
const CLEAR: &str = "/api/settings/diagnostics/clear";

pub(super) fn provider_tools() -> Value {
    // The full middle does not travel over the public API. The two sides
    // have different lengths and sources. A repeat is identified by the
    // full input hash, even if the two visible excerpts are identical.
    let preview = format!("{}{}", "э".repeat(3072), "z".repeat(2048));
    let tool = json!({"id":"first","name":"read","state":"completed",
        "input":{"truncated":true},"inputPreview":preview,
        "inputMetrics":{"bytes":15010,"tokens":4210,"sha256":"a".repeat(64),"headBytes":6144,"tokenSource":"tokenizer"},
        "output":format!("{}{}","p".repeat(6142),"я".repeat(1024)),"truncated":true,
        "outputMetrics":{"bytes":93001,"tokens":8801,"sha256":"b".repeat(64),"headBytes":6142,"tokenSource":"reported"}});
    let mut second = tool.clone();
    second["id"] = json!("second");
    second["inputMetrics"]["sha256"] = json!("c".repeat(64));
    let mut third = tool.clone();
    third["id"] = json!("third");
    json!([tool, second, third])
}

#[tokio::test]
async fn provider_metrics_survive_real_worker_and_never_enter_chat() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::Diagnostics;
    let path = f.new_chat("hello").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.finished(&path, 1).await;
    let stored: String = sqlx::query_scalar("SELECT snapshot FROM jobs")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    for field in [
        "inputPreview",
        "inputMetrics",
        "outputMetrics",
        "яяяя",
        "pppp",
        "ээээ",
    ] {
        assert!(!stored.contains(field), "{field}");
    }
    let report = f
        .get(&format!("{path}/diagnostics"), "owner", StatusCode::OK)
        .await;
    let calls = &report["turns"][0]["calls"];
    let call = &calls[0];
    assert_eq!(call["input"], 15010);
    assert_eq!(call["inputTokens"], 4210);
    assert_eq!(call["inputSource"], "tokenizer");
    assert_eq!(call["output"], 93001);
    assert_eq!(call["outputStored"], 8190);
    assert_eq!(call["outputTokens"], 8801);
    assert_eq!(call["outputSource"], "reported");
    assert_eq!(call["state"], "completed");
    assert_eq!(call["inputTruncated"], true);
    assert_eq!(call["outputTruncated"], true);
    assert_eq!(call["signature"], calls[2]["signature"]);
    assert_ne!(call["signature"], calls[1]["signature"]);
    let url = format!("{path}/diagnostics/{}", call["id"]);
    let detail = f.get(&url, "owner", StatusCode::OK).await;
    assert_eq!(detail["inputHeadBytes"], 6144);
    assert_eq!(detail["outputHeadBytes"], 6142);
    assert_eq!(detail["arguments"], provider_tools()[0]["inputPreview"]);
    assert_eq!(detail["output"], provider_tools()[0]["output"]);
    f.shutdown(worker).await;
}

async fn insert(f: &Fixture, job: &str, owner: &str, state: &str, tools: &Value) {
    sqlx::query(
        "INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,?,'test','{}','now')",
    )
    .bind(job)
    .bind(owner)
    .execute(&f.app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO jobs(id,chat,selection,text,context,state,reason,snapshot)
        VALUES(?,?,'{}','hello','none',?,'','{}')",
    )
    .bind(job)
    .bind(job)
    .bind(state)
    .execute(&f.app.db)
    .await
    .unwrap();
    let mut tx = f.app.db.begin().await.unwrap();
    diagnostics::observe(&mut tx, job, tools).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn workspace_prefers_reported_usage_and_accepts_shorter_provider_fragments() {
    let f = Fixture::new().await;
    let input = json!({"file":"main.rs"});
    let snap = json!({"tools":[{"id":"a","name":"read","state":"completed",
        "input":input,"output":"началоконец","truncated":true,
        "outputMetrics":{"bytes":40113,"tokens":12521,"tokenSource":"tokenizer",
                         "sha256":"d".repeat(64),"headBytes":12}}]});
    insert(&f, "job", "alice", "succeeded", &snap).await;
    sqlx::raw_sql(
        "INSERT INTO areas(id,owner,title,updated) VALUES('w','alice','Area','now');
        INSERT INTO area_chats(area,chat) VALUES('w','job');",
    )
    .execute(&f.app.db)
    .await
    .unwrap();
    let path = "/api/workspaces/w/diagnostics";
    let call = &f
        .get("/api/chats/job/diagnostics", "owner", StatusCode::OK)
        .await["turns"][0]["calls"][0];
    assert_eq!(
        call["signature"],
        providers::fingerprint(&json!([null, "read", input]))
    );
    assert_eq!(call["outputTokens"], 12521);
    let detail = f
        .get("/api/chats/job/diagnostics/1", "owner", StatusCode::OK)
        .await;
    assert_eq!(detail["outputHeadBytes"], 12);
    let first = f.get(path, "owner", StatusCode::OK).await;
    assert_eq!(
        first["chats"][0]["tokens"], 2,
        "tool measurements must never enter fallback model usage"
    );
    assert_eq!(first["chats"][0]["estimated"], true);
    sqlx::query("UPDATE jobs SET snapshot=? WHERE id='job'")
        .bind(json!({"result":{"usage":{"inputTokens":16000,"outputTokens":501}}}).to_string())
        .execute(&f.app.db)
        .await
        .unwrap();
    let updated = f.get(path, "owner", StatusCode::OK).await;
    assert_eq!(updated["chats"][0]["tokens"], 16501);
    assert_eq!(updated["chats"][0]["estimated"], false);
}

#[tokio::test]
async fn terminal_results_replace_streaming_drafts_even_when_clipped() {
    let f = Fixture::new().await;
    let draft = json!({"tools":[
        {"id":"a","name":"read","state":"running","output":"short"},
        {"id":"b","name":"read","state":"running","output":"line"}
    ]});
    insert(&f, "job", "alice", "running", &draft).await;
    let completed = json!({"tools":[
        {"id":"a","name":"read","state":"completed","output":"startend","truncated":true,
         "outputMetrics":{"bytes":9206,"tokens":4700,"tokenSource":"reported","headBytes":5,
                          "sha256":"a".repeat(64)}},
        {"id":"b","name":"read","state":"failed","output":format!("{}error","x".repeat(9000))}
    ]});
    let mut tx = f.app.db.begin().await.unwrap();
    diagnostics::observe(&mut tx, "job", &completed)
        .await
        .unwrap();
    diagnostics::observe(&mut tx, "job", &draft).await.unwrap();
    tx.commit().await.unwrap();
    let route = "/api/chats/job/diagnostics";
    let calls = &f.get(route, "owner", StatusCode::OK).await["turns"][0]["calls"];
    assert_eq!(calls[0]["state"], "completed");
    assert_eq!(calls[0]["output"], 9206);
    assert_eq!(calls[0]["outputTokens"], 4700);
    assert_eq!(calls[0]["outputSource"], "reported");
    let detail = f.get(&format!("{route}/1"), "owner", StatusCode::OK).await;
    assert_eq!(detail["output"], "startend");
    assert_eq!(detail["outputHeadBytes"], 5);
    assert_eq!(calls[1]["state"], "failed");
    assert_eq!(calls[1]["output"], 9005);
    assert_eq!(calls[1]["outputStored"], 8192);
    assert_eq!(calls[1]["outputTokens"], 2252);
    let detail = f.get(&format!("{route}/2"), "owner", StatusCode::OK).await;
    assert!(detail["output"].as_str().unwrap().ends_with("error"));
}

#[tokio::test]
async fn utf8_fallback_does_not_replace_complete_evidence_with_clipped_snapshots() {
    let f = Fixture::new().await;
    let head = "x".repeat(6143);
    let tail = "y".repeat(2047);
    let result = format!("{head}🙂secret🙂{tail}");
    let snapshot = json!({"tools":[
        {"id":"a","name":"command","state":"failed","output":result},
        {"id":"b","name":"command","state":"completed","output":"🙂".repeat(2048)},
        {"id":"c","name":"command","state":"completed","output":"old","truncated":true},
        {"id":"d","name":"command","state":"completed","output":""}
    ]});
    insert(&f, "job", "alice", "succeeded", &snapshot).await;
    let mut tx = f.app.db.begin().await.unwrap();
    diagnostics::observe(
        &mut tx,
        "job",
        &json!({"tools":[
            {"id":"a","name":"command","state":"failed","output":"old","truncated":true},
            {"id":"b","name":"command","state":"completed","command":{"summary":"info"}}
        ]}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let report = f
        .get("/api/chats/job/diagnostics", "owner", StatusCode::OK)
        .await;
    let calls = &report["turns"][0]["calls"];
    assert_eq!(calls[0]["output"], result.len());
    assert_eq!(calls[0]["outputTokens"], result.len().div_ceil(4));
    assert_eq!(calls[0]["outputStored"], 8190);
    assert_eq!(calls[1]["output"], 8192);
    assert_eq!(calls[1]["truncated"], false);
    assert_eq!(calls[1]["summary"], false);
    assert_eq!(calls[2]["outputStored"], 3);
    assert!(calls[2]["output"].is_null() && calls[2]["outputTokens"].is_null());
    assert_eq!(calls[3]["outputTokens"], 0);
    let call = f
        .get("/api/chats/job/diagnostics/1", "owner", StatusCode::OK)
        .await;
    assert_eq!(call["outputHeadBytes"], 6143);
    assert_eq!(call["output"], format!("{head}{tail}"));
}

async fn save_days(f: &Fixture, n: i64, expected: StatusCode) -> Value {
    let req = Request::put(SETTINGS)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer owner")
        .header("X-Harness-Request", "1")
        .body(Body::from(json!({"days":n}).to_string()))
        .unwrap();
    f.send(req, expected).await
}

#[tokio::test]
async fn retention_is_manual_owner_scoped_and_not_repopulated() {
    let f = Fixture::new().await;
    let snap = json!({"tools":[{"id":"tool","name":"read","state":"completed","input":{},"output":"данные"}]});
    insert(&f, "old", "alice", "succeeded", &snap).await;
    insert(&f, "active", "alice", "running", &snap).await;
    insert(&f, "other", "bob", "failed", &snap).await;
    sqlx::query("UPDATE diagnostic_runs SET finished=unixepoch('now','-10 days')")
        .execute(&f.app.db)
        .await
        .unwrap();
    insert(&f, "recent", "alice", "cancelled", &snap).await;
    let stats = f.get(SETTINGS, "owner", StatusCode::OK).await;
    assert_eq!(stats["calls"], 3);
    assert_eq!(stats["eligibleCalls"], 0);
    assert_eq!(stats["days"], 30);
    for days in [-1, 0, 3651] {
        save_days(&f, days, StatusCode::BAD_REQUEST).await;
    }
    let stats = save_days(&f, 8, StatusCode::OK).await;
    assert_eq!(
        stats,
        json!({"days":8,"automatic":false,"limitKiB":8,"tokenizeTools":false,"calls":3,"eligibleCalls":1,"bytes":42,"eligibleBytes":14})
    );
    assert_eq!(f.get(SETTINGS, "other", StatusCode::OK).await["days"], 30);
    f.post(CLEAR, "owner", &json!({"days":8}), StatusCode::BAD_REQUEST)
        .await;
    f.post(
        CLEAR,
        "owner",
        &json!({"days":3,"confirm":true}),
        StatusCode::CONFLICT,
    )
    .await;
    let detail = "/api/chats/old/diagnostics/1";
    assert_eq!(
        f.get(detail, "owner", StatusCode::OK).await["output"],
        "данные"
    );
    let report = "/api/chats/old/diagnostics";
    let mut before = f.get(report, "owner", StatusCode::OK).await;
    let after = f
        .post(
            CLEAR,
            "owner",
            &json!({"days":8,"confirm":true}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(after["bytes"], 28);
    assert_eq!(after["eligibleCalls"], 0);
    let mut tx = f.app.db.begin().await.unwrap();
    diagnostics::observe(&mut tx, "old", &snap).await.unwrap();
    tx.commit().await.unwrap();
    diagnostics::initialize(&f.app.db).await.unwrap();
    let cleared = f.get(detail, "owner", StatusCode::OK).await;
    assert!(cleared["arguments"].is_null() && cleared["output"].is_null());
    before["turns"][0]["calls"][0]["cleared"] = json!(true);
    assert_eq!(before, f.get(report, "owner", StatusCode::OK).await);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM diagnostic_fragments")
            .fetch_one(&f.app.db)
            .await
            .unwrap(),
        6
    );
    assert_eq!(
        f.get("/api/chats/other/diagnostics/3", "other", StatusCode::OK)
            .await["output"],
        "данные"
    );
    sqlx::query("UPDATE jobs SET state='succeeded' WHERE id='active'")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        f.get(SETTINGS, "owner", StatusCode::OK).await["eligibleCalls"],
        0
    );
}

#[tokio::test]
async fn upgrades_legacy_diagnostics_once_without_inventing_sizes() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../schema.sql"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO chats(id,owner,title,selection,updated) VALUES('chat','alice','title','{}','now');
        INSERT INTO jobs(id,chat,selection,text,context,state,reason,snapshot) VALUES(
            'job','chat','{}','hello','none','succeeded','','{\"observedAt\":\"2025-11-20T01:03:00Z\"}');
        CREATE TABLE diagnostic_calls(seq INTEGER PRIMARY KEY AUTOINCREMENT,job TEXT,tool TEXT,
            agent TEXT,name TEXT,state TEXT,duration INTEGER,exit_code INTEGER,signature TEXT,
            arguments TEXT,output TEXT,truncated INTEGER,summary INTEGER,descriptor_tokens INTEGER);
        INSERT INTO diagnostic_calls VALUES(42,'job','tool','root','read','completed',40,0,'signature','{}','legacy',1,0,3);")
        .execute(&db).await.unwrap();
    for _ in 0..2 {
        diagnostics::initialize(&db).await.unwrap();
    }
    let row:(Option<i64>,Option<i64>,i64,String)=sqlx::query_as("SELECT bytes,tokens,stored,body
        FROM diagnostic_parts JOIN diagnostic_fragments USING(call,side) WHERE call=42 AND side='output'")
        .fetch_one(&db).await.unwrap();
    assert_eq!(row, (None, None, 6, "legacy".into()));
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT bytes FROM diagnostic_inventory WHERE finished=unixepoch('2025-11-20T01:03:00Z')")
        .fetch_one(&db).await.unwrap(),8);
    sqlx::query("DELETE FROM chats").execute(&db).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diagnostic_fragments")
            .fetch_one(&db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn opt_in_sweep_keeps_counts_and_refuses_replayed_text() {
    let f = Fixture::new().await;
    let req = Request::put(SETTINGS)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer owner")
        .header("X-Harness-Request", "1")
        .body(Body::from(
            json!({"days":1,"automatic":true,"limitKiB":1}).to_string(),
        ))
        .unwrap();
    let saved = f.send(req, StatusCode::OK).await;
    assert_eq!(saved["automatic"], true);
    let snap = json!({"tools":[{"id":"tool","name":"read","state":"completed","output":"🚀".repeat(2000)}]});
    insert(&f, "old", "alice", "succeeded", &snap).await;
    insert(&f, "other", "bob", "succeeded", &snap).await;
    sqlx::query("UPDATE diagnostic_runs SET finished=unixepoch()-172800")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        f.get(SETTINGS, "owner", StatusCode::OK).await["bytes"],
        1024
    );
    diagnostics::sweep(&f.app.db).await.unwrap();
    diagnostics::observe(&mut f.app.db.acquire().await.unwrap(), "old", &snap)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diagnostic_fragments")
            .fetch_one(&f.app.db)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT SUM(bytes) FROM diagnostic_parts")
            .fetch_one(&f.app.db)
            .await
            .unwrap(),
        16000
    );
}

#[tokio::test]
async fn tokenizer_only_measures_complete_new_payloads_once() {
    let f = Fixture::new().await;
    let selection = json!({"model":"gpt-5"});
    let snap = json!({"state":"succeeded","stopConfirmed":true,"result":{"text":"hello"},"tools":provider_tools()});
    insert(&f, "job", "alice", "succeeded", &snap).await;
    let start = std::time::Instant::now();
    let result = diagnostics::tokenize::prepare(&f.app.db, "job", &selection, &snap)
        .await
        .unwrap()
        .unwrap();
    eprintln!("cold fallback {:?}", start.elapsed());
    let mut db = f.app.db.acquire().await.unwrap();
    result.save(&mut db, "job").await.unwrap();
    let counts: (i64, i64) = sqlx::query_as("SELECT input,output FROM diagnostic_local")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    assert_eq!(counts, (1, 1));
    drop(db);
    assert!(
        diagnostics::tokenize::prepare(&f.app.db, "job", &selection, &snap)
            .await
            .unwrap()
            .is_none()
    );
    insert(&f, "next", "alice", "succeeded", &snap).await;
    let mut reported = snap.clone();
    reported["result"]["usage"] = json!({"inputTokens":3,"outputTokens":2});
    assert!(
        diagnostics::tokenize::prepare(&f.app.db, "next", &selection, &reported)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        diagnostics::tokenize::prepare(&f.app.db, "next", &json!({"model":"unknown"}), &snap)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn tool_tokenization_is_optional_and_has_a_per_run_budget() {
    use sha2::{Digest, Sha256};
    let f = Fixture::new().await;
    let selection = json!({"model":"gpt-5"});
    let tools: Vec<_> = (0..7)
        .map(|id| {
            let text = format!("{id}{}", " hello".repeat(1300));
            json!({"id":id.to_string(),"name":"read","state":"completed","output":text,
            "outputMetrics":{"sha256":format!("{:x}",Sha256::digest(&text)),"bytes":text.len(),
                "tokens":text.len().div_ceil(4),"tokenSource":"estimated"}})
        })
        .collect();
    let snap = json!({"state":"succeeded","stopConfirmed":true,
        "result":{"usage":{"inputTokens":7,"outputTokens":2}},"tools":tools});
    insert(&f, "job", "alice", "succeeded", &snap).await;
    assert!(
        diagnostics::tokenize::prepare(&f.app.db, "job", &selection, &snap)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("INSERT INTO diagnostic_policy(owner,tokenize) VALUES ('alice',1)")
        .execute(&f.app.db)
        .await
        .unwrap();
    let counts = diagnostics::tokenize::prepare(&f.app.db, "job", &selection, &snap)
        .await
        .unwrap()
        .unwrap();
    counts
        .save(&mut f.app.db.acquire().await.unwrap(), "job")
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM diagnostic_parts WHERE token_source='tokenizer'"
        )
        .fetch_one(&f.app.db)
        .await
        .unwrap(),
        4
    );
}
