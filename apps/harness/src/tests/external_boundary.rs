//! Authorization, attachment and restart boundaries for external consumers.
use super::*;
use sha2::{Digest, Sha256};

const BEARER: &str = "hosty_provider.2.exact";
fn provider() -> Value {
    json!({"appId":APP_ID,"installationId":"fixture-harness","key":"default"})
}
fn access(resources: Value) -> Router {
    let count = Arc::new(AtomicUsize::new(0));
    Router::new().route("/api/internal/apps/haas.harness/provider/introspect-v2",post(
        async move |Json(body):Json<Value>|{
            assert_eq!(body["kind"],"conversation-history");
            assert_eq!(body["path"],format!("/{}",body["operation"].as_str().unwrap().replace('.',"/")));
            let token=body["token"].as_str().unwrap();
            let op=body["operation"].as_str().unwrap();
            if op=="capabilities" {
                assert_eq!(body["method"],"GET");
                assert_eq!(body["bodyHash"],format!("{:x}",Sha256::digest([])));
            }
            if token.ends_with(".revoked") && count.fetch_add(1,Ordering::SeqCst)>0 {
                return StatusCode::UNAUTHORIZED.into_response()
            }
            Json(json!({"version":2,"hostRole":if token.ends_with(".member"){"host.user"}else{"host.admin"},
                "userId":if token.ends_with(".other"){"bob"}else{"alice"},"principalId":"principal",
                "kind":body["kind"],"key":"default","operation":op,"resourceIds":resources})).into_response()
        }
    ))
}
#[tokio::test]
async fn history_uses_only_exact_mediated_credentials_and_checks_for_revocation_before_delivery() {
    let f = Fixture::with_routes(access(json!([]))).await;
    let url = "/api/history/v1/capabilities";
    for token in ["owner", "hosty_provider.1.unsupported", ""] {
        f.get(url, token, StatusCode::UNAUTHORIZED).await;
    }
    let cookie = Request::get(url)
        .header(header::AUTHORIZATION, format!("Bearer {BEARER}"))
        .header(header::COOKIE, "harness_session=owner")
        .body(Body::empty())
        .unwrap();
    f.send(cookie, StatusCode::UNAUTHORIZED).await;
    f.get(url, "hosty_provider.2.member", StatusCode::FORBIDDEN)
        .await;
    f.get(url, "hosty_provider.2.revoked", StatusCode::UNAUTHORIZED)
        .await;
    f.get(url, BEARER, StatusCode::OK).await;
    f.get(
        &format!("{url}?override=true"),
        BEARER,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(f.app.credentials.lock().await.is_empty());
}

#[tokio::test]
async fn attachment_ranges_are_bound_to_entry_owner_installation_and_current_revision() {
    for output in [false, true] {
        let chat = id();
        let job = id();
        let file = id();
        let entry = if output {
            format!("{job}:output:{file}")
        } else {
            job.clone()
        };
        let f = Fixture::with_routes(access(json!([chat, entry, file]))).await;
        sqlx::query(
            "INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,'alice','test','{}',?)",
        )
        .bind(&chat)
        .bind(now())
        .execute(&f.app.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO jobs(id,chat,selection,text,context,state,reason) VALUES(?,?,'{}','hello','none','succeeded','')")
        .bind(&job).bind(&chat).execute(&f.app.db).await.unwrap();
        if output {
            let storage = id();
            tokio::fs::write(f.app.output_dir.join(&storage), b"abcdef")
                .await
                .unwrap();
            sqlx::query("INSERT INTO outputs(job,id,storage_key,kind,state,name,mime,size,digest) VALUES(?,?,?,'file','ready','letter.txt','text/plain',6,'checksum')")
            .bind(&job).bind(&file).bind(storage).execute(&f.app.db).await.unwrap();
        } else {
            sqlx::query("INSERT INTO input_files(id,owner,job,name,mime,digest,data) VALUES(?,'alice',?,'letter.txt','text/plain','checksum',?)")
            .bind(&file).bind(&job).bind(b"abcdef".as_slice()).execute(&f.app.db).await.unwrap();
        }
        let mut input = json!({"entry":{"conversation":{"provider":provider(),"id":chat},"id":entry},
        "attachmentId":file,"revision":"1"});
        let resolve = "/api/history/v1/attachments/resolve";
        let content = "/api/history/v1/attachments/content";
        assert_eq!(
            f.post(resolve, BEARER, &input, StatusCode::OK).await,
            json!({"attachmentId":file,"revision":"1","name":"letter.txt","mediaType":"text/plain","sizeBytes":6})
        );
        f.post(
            resolve,
            "hosty_provider.2.other",
            &input,
            StatusCode::NOT_FOUND,
        )
        .await;
        input["entry"]["conversation"]["provider"]["installationId"] = json!("retired");
        f.post(resolve, BEARER, &input, StatusCode::NOT_FOUND).await;
        input["entry"]["conversation"]["provider"] = provider();
        input["revision"] = json!("2");
        f.post(resolve, BEARER, &input, StatusCode::NOT_FOUND).await;
        input["revision"] = json!("1");
        input["offset"] = json!(2);
        input["length"] = json!(5);
        f.post(content, BEARER, &input, StatusCode::RANGE_NOT_SATISFIABLE)
            .await;
        input["length"] = json!(3);
        let response = f
            .api
            .clone()
            .oneshot(
                Request::post(content)
                    .header(header::AUTHORIZATION, format!("Bearer {BEARER}"))
                    .body(Body::from(input.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            &to_bytes(response.into_body(), 1024).await.unwrap()[..],
            b"cde"
        );
        sqlx::query("DELETE FROM chats WHERE id=?")
            .bind(&chat)
            .execute(&f.app.db)
            .await
            .unwrap();
        f.post(content, BEARER, &input, StatusCode::NOT_FOUND).await;
    }
}

#[tokio::test]
async fn a_browser_login_cannot_reauthorize_a_legacy_launch_without_a_core_reference() {
    let f = Fixture::new().await;
    let path = f.new_chat("external").await;
    let chat = path.split('/').next_back().unwrap();
    let job: String = sqlx::query_scalar("SELECT id FROM jobs WHERE chat=?")
        .bind(chat)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET id=? WHERE id=?")
        .bind(chat)
        .bind(job)
        .execute(&f.app.db)
        .await
        .unwrap();
    // Simulate an opening from before retained Core grants. The database
    // contains a receipt but no recoverable authority for this launch.
    sqlx::query("INSERT INTO external_launches(job,owner,fingerprint,profile,revision,created) VALUES(?,'alice','fp','profile',1,unixepoch()-130)")
        .bind(chat).execute(&f.app.db).await.unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let result = f.wait_for(&path, |v| v["chat"]["status"] == "error").await;
    assert!(result.to_string().contains("Истёк срок разрешения"));
    assert!(f.log.lock().await.sessions.is_empty());
    f.shutdown(worker).await;
}
