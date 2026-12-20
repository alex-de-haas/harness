use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, header},
    routing::{get as route, post},
};
use serde_json::json;
use std::{collections::HashMap, sync::Arc};
use tower::ServiceExt;

#[test]
fn permissions_and_device_challenge_are_validated() {
    let settings = Settings {
        name: "  Test  ".into(),
        agent: true,
        stt: true,
        tts: false,
        live: false,
        approval_mode: None,
    };
    assert_eq!(settings.validate("api").unwrap(), "Test");
    assert!(settings.validate("chatgpt").is_err());
    assert!(settings.validate("other").is_err());
    let live_only = Settings {
        stt: false,
        live: true,
        ..settings
    };
    assert!(live_only.validate("chatgpt").is_err());
    assert!(live_only.validate("api").is_ok());
    assert!(validate_key("bad\nkey").is_err());
    let mut device = json!({"userCode":"AB-CD","verificationUrl":"https://auth.openai.com/codex/device","access_token":"sensitive"});
    assert_eq!(
        login::challenge(&device)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        2
    );
    for url in [
        "http://auth.openai.com/",
        "https://auth.openai.com.evil.example/",
        "https://u@auth.openai.com/",
    ] {
        device["verificationUrl"] = json!(url);
        assert!(login::challenge(&device).is_err());
    }
}

#[test]
fn browser_token_takes_precedence_over_cookie() {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        "x=y; haas_codex_session=one".parse().unwrap(),
    );
    assert_eq!(browser::token(&headers).unwrap(), "one");
    headers.insert(header::AUTHORIZATION, "Bearer two".parse().unwrap());
    assert_eq!(browser::token(&headers).unwrap(), "two");
    headers.insert(header::AUTHORIZATION, "Invalid".parse().unwrap());
    assert!(browser::token(&headers).is_err());
}

type Vault = Arc<Mutex<HashMap<String, String>>>;

async fn core() -> (String, Vault) {
    let vault = Vault::default();
    let router = Router::new()
        .route(
            "/api/auth/apps/revalidate",
            post(async |Json(body): Json<Value>| {
                Json(json!({"active":true,"appId":crate::APP_ID,"userId":"1",
                "hostRole":if body["accessToken"] == "admin" {"host.admin"} else {"host.user"}}))
            }),
        )
        .route(
            "/api/internal/apps/haas.codex-provider/secrets",
            route(async |State(db): State<Vault>| {
                Json(json!({"keys":db.lock().await.keys().collect::<Vec<_>>()}))
            }),
        )
        .route(
            "/api/internal/apps/haas.codex-provider/secrets/{key}",
            route(async |State(db): State<Vault>, Path(key): Path<String>| {
                db.lock()
                    .await
                    .get(&key)
                    .map(|v| Json(json!({"value":v})))
                    .ok_or(StatusCode::NOT_FOUND)
            })
            .put(
                async |State(db): State<Vault>,
                       Path(key): Path<String>,
                       Json(value): Json<Value>| {
                    db.lock()
                        .await
                        .insert(key, value["value"].as_str().unwrap().into());
                    StatusCode::NO_CONTENT
                },
            )
            .delete(async |State(db): State<Vault>, Path(key): Path<String>| {
                db.lock().await.remove(&key);
                StatusCode::NO_CONTENT
            }),
        )
        .with_state(vault.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, vault)
}

async fn call(
    app: &App,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/connections{path}"))
        .header("content-type", "application/json")
        .header("x-codex-request", "1")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = routes()
        .with_state(app.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("sk-private"));
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn api_role_changes_revoke_access_and_never_switch_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let (origin, vault) = core().await;
    let app = crate::test_app(dir.path(), &origin).await;
    let settings = json!({"name":"A","agent":false,"stt":true,"tts":false});
    let body = json!({"auth":"api","apiKey":"sk-private","settings":settings});
    assert_eq!(
        call(&app, "POST", "", "member", body.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, response) = call(&app, "POST", "", "admin", body).await;
    assert_eq!(status, StatusCode::OK);
    let id = response["id"].as_str().unwrap();
    let path = format!("/{id}");
    assert!(list(&app, "agent").await.unwrap().is_empty());
    assert_eq!(list(&app, "speech-to-text").await.unwrap().len(), 1);
    assert_eq!(
        get(&app, "speech-to-text", id)
            .await
            .unwrap()
            .api_key
            .as_deref(),
        Some("sk-private")
    );
    assert!(get(&app, "text-to-speech", id).await.is_err());
    let next = json!({"revision":"1","settings":{"name":"B","agent":true,"stt":false,"tts":false}});
    assert_eq!(
        call(&app, "PUT", &path, "admin", next.clone()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "PUT", &path, "admin", next).await.0,
        StatusCode::CONFLICT
    );
    assert!(get(&app, "speech-to-text", id).await.is_err());
    let account = get(&app, "agent", id).await.unwrap();
    assert_eq!(account.revision, "1");
    assert_eq!(account.name, "B");
    assert_eq!(account.approval_mode, ApprovalMode::User);
    assert!(!account.home.join("auth.json").exists());
    let (status, view) = call(&app, "GET", "", "admin", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["connections"][0]["id"], id);
    assert_eq!(view["connections"][0]["revision"], "2");
    assert_eq!(view["connections"][0]["approvalMode"], "user");
    assert_eq!(
        view["approvalModes"],
        json!(["user", "auto_review", "full_access"])
    );
    let backup = tokio::fs::read_to_string(app.data.join("connections.json"))
        .await
        .unwrap();
    assert!(!backup.contains("sk-private"));
    // Simulate process loss after replacing the settings file but before
    // SQLite acknowledged the corresponding registration transaction.
    sqlx::query("UPDATE accounts SET status='pending'")
        .execute(&app.db)
        .await
        .unwrap();
    init(&app).await.unwrap();
    assert_eq!(get(&app, "agent", id).await.unwrap().revision, "1");
    sqlx::query(
        "INSERT INTO sessions(id,owner,digest,configuration,skills) VALUES('s','o','d','{}','[]')",
    )
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO runs(id,owner,session,account,admission,digest,snapshot) VALUES('r','o','s',?,'grant','d','{}')").bind(id).execute(&app.db).await.unwrap();
    let update = json!({"revision":"2","settings":{"name":"B","agent":true,"stt":false,"tts":false,"approvalMode":"full_access"}});
    assert_eq!(
        call(&app, "PUT", &path, "admin", update).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        get(&app, "agent", id).await.unwrap().approval_mode,
        ApprovalMode::User
    );
    let delete = json!({"revision":"2"});
    assert_eq!(
        call(&app, "DELETE", &path, "admin", delete.clone()).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(vault.lock().await.len(), 1);
    sqlx::query("UPDATE runs SET terminal=1")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        call(&app, "DELETE", &path, "admin", delete).await.0,
        StatusCode::OK
    );
    assert!(vault.lock().await.is_empty());
    assert!(list(&app, "agent").await.unwrap().is_empty());
}

#[test]
fn approval_settings_accept_only_documented_strings() {
    let mut settings = json!({"name":"A","agent":true,"stt":false,"tts":false});
    for bad in [
        json!("allow"),
        json!("FullAccess"),
        json!(true),
        json!({"full_access":null}),
        Value::Null,
    ] {
        settings["approvalMode"] = bad;
        assert!(serde_json::from_value::<Settings>(settings.clone()).is_err());
    }
}

#[tokio::test]
async fn admin_edits_apply_on_next_run_and_survive_restore() {
    let dir = tempfile::tempdir().unwrap();
    let (origin, _vault) = core().await;
    let app = crate::test_app(dir.path(), &origin).await;
    let settings =
        json!({"name":"A","agent":true,"stt":false,"tts":false,"approvalMode":"auto_review"});
    let body = json!({"auth":"api","apiKey":"sk-private","settings":settings});
    let (status, response) = call(&app, "POST", "", "admin", body).await;
    assert_eq!(status, StatusCode::OK);
    let id = response["id"].as_str().unwrap();
    let path = format!("/{id}");
    let mut edit = json!({"revision":"1","settings":settings});
    edit["settings"]["approvalMode"] = json!("full_access");
    assert_eq!(
        call(&app, "PUT", &path, "member", edit.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&app, "agent", id).await.unwrap().approval_mode,
        ApprovalMode::AutoReview
    );
    assert_eq!(
        call(&app, "PUT", &path, "admin", edit.clone()).await.0,
        StatusCode::OK
    );
    edit["settings"]["approvalMode"] = json!("user");
    assert_eq!(
        call(&app, "PUT", &path, "admin", edit).await.0,
        StatusCode::CONFLICT
    );
    let legacy =
        json!({"revision":"2","settings":{"name":"B","agent":true,"stt":false,"tts":false}});
    assert_eq!(
        call(&app, "PUT", &path, "admin", legacy).await.0,
        StatusCode::OK
    );
    init(&app).await.unwrap();
    let account = get(&app, "agent", id).await.unwrap();
    assert_eq!(account.approval_mode, ApprovalMode::FullAccess);
    assert_eq!(account.revision, "1");
    let (_, info) = call(&app, "GET", "", "admin", Value::Null).await;
    assert_eq!(info["connections"][0]["revision"], "3");
    assert_eq!(info["connections"][0]["approvalMode"], "full_access");
}

#[tokio::test]
async fn preexisting_database_and_legacy_settings_restore_require_user_approval() {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::test_app(dir.path(), "http://127.0.0.1:1").await;
    // Recreate the pre-migration table in an isolated test database.
    sqlx::query("DROP TABLE accounts")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query(SCHEMA).execute(&app.db).await.unwrap();
    let id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO accounts(id,name,revision,auth,agent,stt,tts,status) VALUES(?,'Test',1,'api',1,0,0,'ready')")
        .bind(&id).execute(&app.db).await.unwrap();
    let file = app.data.join("connections.json");
    tokio::fs::remove_file(&file).await.unwrap();
    init(&app).await.unwrap();
    let mut stored: Value = serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
    let settings = stored["connections"][0]["settings"]
        .as_object_mut()
        .unwrap();
    assert_eq!(settings.remove("approvalMode"), Some(json!("user")));
    tokio::fs::write(&file, stored.to_string()).await.unwrap();
    sqlx::query("UPDATE accounts SET approval_mode='full_access'")
        .execute(&app.db)
        .await
        .unwrap();
    init(&app).await.unwrap();
    let mode: String = sqlx::query_scalar("SELECT approval_mode FROM accounts WHERE id=?")
        .bind(&id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(mode, "user");
}

#[tokio::test]
async fn revoked_core_secret_cannot_be_restored_from_codex_home() {
    let dir = tempfile::tempdir().unwrap();
    let (origin, vault) = core().await;
    let app = crate::test_app(dir.path(), &origin).await;
    let id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO accounts(id,name,revision,auth,agent,stt,tts,status) VALUES(?,'Test',1,'chatgpt',1,0,0,'pending')")
        .bind(&id)
        .execute(&app.db)
        .await
        .unwrap();
    let oauth = |day: u8| {
        json!({"tokens":{"access_token":"access","refresh_token":"refresh"},"last_refresh":format!("2026-03-0{day}T08:30:00Z")}).to_string()
    };
    commit(&app, &id, &oauth(1)).await.unwrap();
    let account = get(&app, "agent", &id).await.unwrap();
    let file = account.home.join("auth.json");
    assert_eq!(tokio::fs::read_to_string(&file).await.unwrap(), oauth(1));
    tokio::fs::write(&file, oauth(2)).await.unwrap();
    sync_auth(&app, &id).await.unwrap();
    assert_eq!(credentials::read(&app, &id).await.unwrap(), oauth(2));
    vault.lock().await.clear();
    assert!(get(&app, "agent", &id).await.is_err());
    assert!(!list(&app, "agent").await.unwrap()[0].ready);
    assert!(sync_auth(&app, &id).await.is_err());
    assert!(vault.lock().await.is_empty());
}
