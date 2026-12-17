use super::*;

#[tokio::test]
async fn workspace_guidance_is_an_editable_per_user_default() {
    let f = Fixture::new().await;
    let defaults = json!({"maxRuns":4,"instructions":api::DEFAULT_INSTRUCTIONS});
    assert!(api::DEFAULT_INSTRUCTIONS.contains("prepare_workspace"));
    assert_eq!(
        f.get("/api/settings", "owner", StatusCode::OK).await,
        defaults
    );

    for text in ["Согласуй изменения", ""] {
        let changed = json!({"maxRuns":3,"instructions":text});
        let req = Request::put("/api/settings")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::from(changed.to_string()))
            .unwrap();
        f.send(req, StatusCode::OK).await;
        assert_eq!(
            f.get("/api/settings", "owner", StatusCode::OK).await,
            changed
        );
    }
    assert_eq!(
        f.get("/api/settings", "other", StatusCode::OK).await,
        defaults
    );
}

#[tokio::test]
async fn migration_seeds_only_the_old_empty_default_and_only_once() {
    let mut f = Fixture::new().await;
    let file = f._dir.path().join("test.sqlite3");
    sqlx::raw_sql(
        "INSERT INTO settings (owner,max_runs,instructions) VALUES ('alice',7,''),('bob',2,'Custom');
         PRAGMA user_version=0;",
    )
    .execute(&f.app.db)
    .await
    .unwrap();
    f.app.db.close().await;
    f.app.db = database(&file).await.unwrap();
    assert_eq!(
        api::user_settings(&f.app, "alice").await.unwrap(),
        (7, api::DEFAULT_INSTRUCTIONS.to_owned())
    );
    assert_eq!(
        api::user_settings(&f.app, "bob").await.unwrap(),
        (2, "Custom".to_owned())
    );
    sqlx::query("UPDATE settings SET instructions='' WHERE owner='alice'")
        .execute(&f.app.db)
        .await
        .unwrap();
    f.app.db.close().await;
    f.app.db = database(&file).await.unwrap();
    assert_eq!(
        api::user_settings(&f.app, "alice").await.unwrap(),
        (7, String::new())
    );
}
