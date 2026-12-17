use super::*;
use axum::{body::Body, http::Request};
use tower::ServiceExt;

#[test]
fn validate_token_destination() {
    assert_eq!(
        endpoint("http://[::1]:11434/", true).unwrap(),
        "http://[::1]:11434"
    );
    assert_eq!(
        endpoint("https://models.example", true).unwrap(),
        "https://models.example"
    );
    for url in [
        "https://user:pass@example.org",
        "http://example.org:11434",
        "https://example.org/?token=test",
        "file:///tmp",
        "https://x/foo",
    ] {
        assert!(endpoint(url, true).is_err());
    }
}

#[tokio::test]
async fn setup_only_once_and_only_admin_can_write() {
    let temp = tempfile::tempdir().unwrap();
    let app = crate::test_app(temp.path(), "http://127.0.0.1:1").await;
    let inventory = load(&app).await.unwrap();
    assert_eq!(inventory.connections.len(), usize::from(OLLAMA));
    if OLLAMA {
        let record = &inventory.connections[0];
        let saved = get(&app, "agent", &record.id).await.unwrap();
        assert_eq!(saved.auth, "none");
        assert!(saved.api_key.is_none());
        assert_eq!(saved.endpoint, "http://127.0.0.1:11434");
    }
    let request = Request::post("/api/connections")
        .header(REQUEST_HEADER, "1")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let res = crate::routes(app.clone()).oneshot(request).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    save(
        &app,
        &Inventory {
            version: 1,
            connections: vec![],
        },
    )
    .await
    .unwrap();
    init(&app).await.unwrap();
    assert!(list(&app, "agent").await.unwrap().is_empty());
}

#[tokio::test]
async fn only_explicitly_confirmed_full_access_and_stable_revision() {
    let temp = tempfile::tempdir().unwrap();
    let app = crate::test_app(temp.path(), "http://127.0.0.1:1").await;
    let id = Uuid::new_v4().to_string();
    let mut inv = load(&app).await.unwrap();
    if OLLAMA {
        inv.connections[0].id = id.clone();
    } else {
        inv.connections.push(Entry {
            id: id.clone(),
            revision: 1,
            auth: "claude-token".into(),
            endpoint: String::new(),
            name: "Test".into(),
            approval_mode: ApprovalMode::User,
        });
    }
    save(&app, &inv).await.unwrap();
    let edit = |confirm_full_access| {
        update(
            browser::Admin,
            State(app.clone()),
            Path(id.clone()),
            Json(Change {
                revision: "1".into(),
                name: "New".into(),
                approval_mode: ApprovalMode::FullAccess,
                confirm_full_access,
            }),
        )
    };
    assert!(edit(false).await.is_err());
    assert_eq!(edit(true).await.is_ok(), !OLLAMA);
    assert!(edit(true).await.is_err());
    let data = fs::read_to_string(app.data.join("connections.json"))
        .await
        .unwrap();
    assert!(!data.contains("apiKey"));
}
