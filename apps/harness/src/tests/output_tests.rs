use super::*;
use sha2::{Digest, Sha256};

const KEY: &str = "87654321-1234-4abc-8123-0123456789ab";
const GIF: &[u8] =
    b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

fn digest() -> String {
    format!("{:x}", Sha256::digest(GIF))
}

pub(super) fn image(session: &str, run: &str, complete: bool) -> Json<Value> {
    let Json(mut data) = snapshot(session, run, if complete { "succeeded" } else { "running" });
    data["outputs"] = json!([{"id": KEY, "state":"generating","kind":"image"}]);
    if complete {
        data["result"] = json!({"status":"succeeded"});
        data["messages"] = json!([]);
        data["outputs"] = json!([{"id": KEY,"kind":"image","state":"ready",
            "name":"demo.gif","mimeType":"image/gif","sha256":digest(),"sizeBytes":GIF.len()}]);
    }
    Json(data)
}

pub(super) async fn download(
    State(log): State<SharedLog>,
    Param((run, key)): Param<(String, String)>,
) -> impl IntoResponse {
    let mut log = log.lock().await;
    assert_eq!(log.turns[0].0, run);
    assert_eq!(key, KEY);
    log.downloads += 1;
    ([(header::CONTENT_TYPE, "application/octet-stream")], GIF)
}

pub(super) async fn receipt(
    State(log): State<SharedLog>,
    Param((run, key)): Param<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let mut log = log.lock().await;
    assert_eq!(log.turns[0].0, run);
    assert_eq!(key, KEY);
    assert_eq!(body["sha256"], digest());
    log.receipts += 1;
    if log.receipts == 1 {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    Json(json!({"acknowledged":true})).into_response()
}

#[tokio::test]
async fn durable_image_retries_only_receipt_and_follows_chat_ownership_and_deletion() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::Output;
    let path = f.new_chat("Generate an image").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let messages = f.finished(&path, 1).await;
    assert_eq!(messages[1]["output"]["state"], "saving");
    assert!(messages[1]["output"].get("url").is_none());
    let run = messages[0]["id"].as_str().unwrap();
    let url = format!("{path}/outputs/{run}/{KEY}");
    f.get(&url, "owner", StatusCode::NOT_FOUND).await;
    assert!(matches!(outputs::step(&f.app).await, Ok(true)));
    // Reproduce a crash between the rename and the SQLite commit. There
    // must still be exactly one fetch, even if delivery is replayed.
    sqlx::query("UPDATE outputs SET state='saving'")
        .execute(&f.app.db)
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(matches!(outputs::step(&f.app).await, Ok(true)));
    }
    let saved = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(saved["messages"][1]["output"]["url"], url);
    assert_eq!(saved["messages"][1]["output"]["mimeType"], "image/gif");
    assert!(!saved.to_string().contains(&digest()));
    sqlx::query("UPDATE outputs SET retry_at=0 WHERE retry_at IS NOT NULL")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert!(matches!(outputs::step(&f.app).await, Ok(true)));
    assert!(matches!(outputs::step(&f.app).await, Ok(false)));
    {
        let log = f.log.lock().await;
        assert_eq!((log.turns.len(), log.downloads, log.receipts), (1, 1, 2));
    }
    f.get(&url, "other", StatusCode::NOT_FOUND).await;
    f.get(&url, "", StatusCode::UNAUTHORIZED).await;
    f.get(&url.replace(run, &id()), "owner", StatusCode::NOT_FOUND)
        .await;
    let request = Request::get(&url)
        .header(header::AUTHORIZATION, "Bearer owner")
        .body(Body::empty())
        .unwrap();
    let res = f.api.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()[header::CONTENT_TYPE],
        "application/octet-stream"
    );
    assert_eq!(to_bytes(res.into_body(), 1024).await.unwrap(), GIF);
    let storage: String = sqlx::query_scalar("SELECT storage_key FROM outputs")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let file = f.app.output_dir.join(storage);
    assert!(file.is_file());
    f.send(
        Request::delete(&path)
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::empty())
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    f.get(&url, "owner", StatusCode::NOT_FOUND).await;
    assert!(outputs::cleanup(&f.app).await.is_ok());
    assert!(!file.exists());
    f.shutdown(worker).await;
}

#[tokio::test]
async fn output_validation_replay_and_terminal_state() {
    let f = Fixture::new().await;
    f.new_chat("Test").await;
    let mut tx = f.app.db.begin().await.unwrap();
    let run: String = sqlx::query_scalar("SELECT id FROM jobs")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let data = json!({"outputs":[
        {"id":"../../bad","kind":"file","state":"generating"},
        {"id":KEY,"kind":"audio","state":"generating"},
        {"id":id(),"kind":"video","state":"ready","sizeBytes":33554433,"sha256":digest()},
        {"id":id(),"kind":"image","state":"ready","mimeType":"image/svg+xml","name":"../foo.svg","sizeBytes":100,"sha256":digest()}
    ]});
    for state in ["running", "cancelled", "running"] {
        assert!(outputs::observe(&mut tx, &run, &data, state).await.is_ok());
    }
    let rows = sqlx::query_as::<_, (String, String, String)>(
        "SELECT kind,state,name FROM outputs ORDER BY rowid",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].1, "cancelled");
    assert_eq!(rows[1].1, "failed");
    assert_eq!(rows[2].0, "file");
    assert!(!rows[2].2.contains('/'));
    tx.rollback().await.unwrap();
    f.app.db.close().await;
}
