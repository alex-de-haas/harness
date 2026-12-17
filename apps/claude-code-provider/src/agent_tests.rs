use super::*;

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
    old["provider"]["appId"] = json!("hosty.claude-code-provider");
    assert!(checked(old).is_err());
    let mut other = actor;
    other["callerInstallation"] = json!("reinstalled");
    assert_ne!(checked(other).unwrap().owner, first.owner);
    assert!(operation("GET", &["runs", "id", "stop"]).is_err());
}
