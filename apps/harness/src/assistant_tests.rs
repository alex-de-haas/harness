use super::*;

fn caller() -> Caller {
    Caller {
        owner: "owner".into(),
        caller: "shell".into(),
        installation: "first".into(),
    }
}

fn message(ms: i64) -> Value {
    let request = Uuid::from_u128(((ms as u128) << 80) | (7 << 76) | (2 << 62));
    json!({"requestId":request,"prompt":"  Test\n","appIds":["b.app","a.app","b.app"]})
}

#[test]
fn normalizes_apps_only_and_checks_the_uuidv7_window() {
    let ms = clock();
    let mut body = message(ms);
    let request = Draft::parse(body.clone()).unwrap();
    assert_eq!(request.prompt, "  Test\n");
    assert_eq!(request.apps, ["a.app", "b.app"]);
    body["appIds"] = json!(["a.app", "b.app"]);
    assert_eq!(Draft::parse(body).unwrap().hash, request.hash);
    assert!(request.check_age(ms - 300_000).is_ok());
    assert!(request.check_age(ms + DAY).is_ok());
    assert_eq!(
        request.check_age(ms - 300_001).unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request.check_age(ms + DAY + 1).unwrap_err().0,
        StatusCode::GONE
    );
    for (field, invalid) in [
        ("requestId", json!(id())),
        ("appIds", json!(["bad/name"])),
        ("appIds", json!(vec!["a"; 17])),
        ("prompt", json!("я".repeat(24 * 1024 + 1))),
    ] {
        let mut input = message(ms);
        input[field] = invalid;
        assert!(Draft::parse(input).is_err(), "{field}");
    }
}

#[tokio::test]
async fn concurrent_finalizers_publish_one_draft_and_deletion_cannot_recreate_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::database(&dir.path().join("test.db")).await.unwrap();
    let actor = caller();
    let ms = clock();
    let draft = Draft::parse(message(ms)).unwrap();
    let (_, key) = draft.reserve(&db, &actor, ms).await.unwrap();
    let (a, b) = tokio::join!(
        apply(&db, &actor, &key, Action::Finalize),
        apply(&db, &actor, &key, Action::Finalize)
    );
    let result = a.unwrap().0;
    assert_eq!(result, b.unwrap().0);
    assert_eq!(result["result"]["disposition"], "draft");
    assert_eq!(
        apply(&db, &actor, &key, Action::Cancel)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let saved: (String, String) = sqlx::query_as("SELECT prompt,app_ids FROM assistant_drafts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(saved, (draft.prompt.clone(), json!(draft.apps).to_string()));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs")
            .fetch_one(&db)
            .await
            .unwrap(),
        0
    );

    sqlx::query("DELETE FROM chats WHERE id=?")
        .bind(&key)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(
        apply(&db, &actor, &key, Action::Finalize)
            .await
            .unwrap_err()
            .0,
        StatusCode::GONE
    );
    assert_eq!(
        draft.existing(&db, &actor).await.unwrap().as_deref(),
        Some(key.as_str())
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assistant_drafts")
            .fetch_one(&db)
            .await
            .unwrap(),
        0
    );
    let row = owned(&db, &actor, &key).await.unwrap();
    assert!(row.get::<Option<String>, _>("prompt").is_none());
    assert!(row.get::<Option<String>, _>("app_ids").is_none());
    db.close().await;
}

#[tokio::test]
async fn expired_reservations_release_payload_before_replay_records_are_swept() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::database(&dir.path().join("test.db")).await.unwrap();
    let actor = caller();
    let ms = clock() - DAY - 1;
    let draft = Draft::parse(message(ms)).unwrap();
    let (_, key) = draft.reserve(&db, &actor, ms).await.unwrap();
    assert_eq!(
        apply(&db, &actor, &key, Action::Finalize)
            .await
            .unwrap_err()
            .0,
        StatusCode::GONE
    );
    let row = owned(&db, &actor, &key).await.unwrap();
    assert_eq!(row.get::<&str, _>("state"), "expired");
    assert!(row.get::<Option<String>, _>("prompt").is_none());
    assert!(sweep(&db).await.is_ok());
    assert!(draft.existing(&db, &actor).await.unwrap().is_some());
    sqlx::query("UPDATE assistant_handoffs SET created_ms=?")
        .bind(ms - REPLAY)
        .execute(&db)
        .await
        .unwrap();
    assert!(sweep(&db).await.is_ok());
    assert!(draft.existing(&db, &actor).await.unwrap().is_none());
    db.close().await;
}
