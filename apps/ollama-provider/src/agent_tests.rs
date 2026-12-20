use super::*;

#[tokio::test]
async fn run_uses_current_file_connection_and_rejects_stale_session() {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::test_app(dir.path(), "http://127.0.0.1:1").await;
    let auth = Auth {
        actor: json!({"admissionRef":"test"}),
        owner: "owner".into(),
        hash: digest([]),
    };
    let path = dir.path().join("connections.json");
    let mut inventory: Value =
        serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
    let connection = inventory["connections"][0]["id"].clone();
    let config = |revision: &str| json!({"configuration":{"connection":{"id":connection,"revision":revision}}});
    let input = json!({"configurationRevision":"1","expectedSessionRevision":"1",
        "continuation":"start","input":{"text":"List profiles"}});
    let stale = id();
    sessions::create(&app, &auth, &stale, config("1"))
        .await
        .unwrap();
    inventory["connections"][0]["revision"] = json!(2);
    tokio::fs::write(path, inventory.to_string()).await.unwrap();
    let error = sessions::start(&app, &auth, &stale, &id(), input.clone())
        .await
        .unwrap_err();
    assert_eq!(error.1, "revision_mismatch");

    let current = id();
    sessions::create(&app, &auth, &current, config("2"))
        .await
        .unwrap();
    let queued = sessions::start(&app, &auth, &current, &id(), input)
        .await
        .unwrap();
    assert_eq!(queued["state"], "queued");
}

#[tokio::test]
async fn verifies_provider_operation_owner_and_cleanup_scope() {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::test_app(dir.path(), "http://127.0.0.1:1").await;
    let actor = json!({"provider":{"appId":crate::APP_ID,"installationId":"installation","key":"default"},"operation":"runs.read","runId":"r","userId":"user","principalId":"principal","callerAppId":"haas.harness","callerInstallation":"source"});
    let checked = |actor| verify(&app, actor, "runs.read", &["runs", "r"], digest([]));
    let first = checked(actor.clone()).unwrap();
    for (field, val) in [
        ("runId", json!("other")),
        ("cleanupOnly", json!(true)),
        ("operation", json!("runs.cancel")),
    ] {
        let mut bad = actor.clone();
        bad[field] = val;
        assert!(checked(bad).is_err());
    }
    let mut old = actor.clone();
    old["provider"]["appId"] = json!("hosty.ollama-provider");
    assert!(checked(old).is_err());
    let mut other = actor;
    other["callerInstallation"] = json!("reinstalled");
    assert_ne!(checked(other).unwrap().owner, first.owner);
    assert!(operation("GET", &["runs", "id", "stop"]).is_err());
}
