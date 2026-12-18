use super::*;

fn actor(resource: &str) -> Value {
    json!({"operation":"sessions.start", "principalId":"client", "resourceIds":[resource]})
}

fn approved_profile() -> Value {
    json!({
        "id":crate::id(),"name":"Developer","connectionId":"approved","mcpLaunch":true,
        "instructions":"Do not disclose","model":"small","effort":"high"
    })
}

fn request(profile: &Value) -> Value {
    json!({"requestId":crate::id(),"profileId":profile["id"],
        "profileRevision":delegation::revision(&profile.to_string()),"prompt":"Check\nthe code"})
}

async fn save(db: &sqlx::SqlitePool, profile: &Value) {
    sqlx::query("INSERT INTO profiles(id,owner,data) VALUES(?,'owner',?) ON CONFLICT(id) DO UPDATE SET data=excluded.data")
        .bind(profile["id"].as_str().unwrap()).bind(profile.to_string()).execute(db).await.unwrap();
}

#[test]
fn start_request_must_reference_a_saved_profile_and_one_authorized_opening() {
    let identity = actor(&crate::id());
    let mut body = request(&approved_profile());
    assert!(Opening::parse("owner", &identity, &body).is_ok());
    for (field, invalid) in [
        (
            "direct",
            json!({"connectionId":"approved","bindingRevision":"a".repeat(64)}),
        ),
        ("profileRevision", json!(0)),
        ("profileRevision", json!(9_007_199_254_740_992_i64)),
        ("profileId", json!("invalid")),
        ("requestId", Value::Null),
        ("prompt", json!("  ")),
        ("prompt", json!("✅".repeat(32769))),
        ("prompt", json!("🌐".repeat(16385))),
    ] {
        let mut bad = body.clone();
        bad[field] = invalid;
        assert!(Opening::parse("owner", &identity, &bad).is_err());
    }
    body["prompt"] = json!("🌐".repeat(16384));
    assert!(Opening::parse("owner", &identity, &body).is_ok());
    for (field, invalid) in [
        ("operation", json!("profiles.list")),
        ("principalId", json!("")),
        ("resourceIds", json!([])),
        ("resourceIds", json!([crate::id(), crate::id()])),
        ("resourceIds", json!(["invalid"])),
    ] {
        let mut bad = identity.clone();
        bad[field] = invalid;
        assert!(Opening::parse("owner", &bad, &body).is_err());
    }
}

#[tokio::test]
async fn start_checks_owner_consent_and_revision_and_rechecks_when_launch_is_deferred() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::database(&dir.path().join("test.sqlite"))
        .await
        .unwrap();
    let job = crate::id();
    let identity = actor(&job);
    let mut profile = approved_profile();
    profile["mcpLaunch"] = json!(false);
    save(&db, &profile).await;
    let private = request(&profile);
    let hidden = Opening::parse("owner", &identity, &private).unwrap();
    assert!(
        hidden
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_err()
    );
    profile["mcpLaunch"] = json!(true);
    save(&db, &profile).await;
    assert!(
        hidden
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_err()
    );
    let body = request(&profile);
    let other = Opening::parse("someone", &identity, &body).unwrap();
    assert!(
        other
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_err()
    );
    let opening = Opening::parse("owner", &identity, &body).unwrap();
    opening
        .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
        .await
        .unwrap();
    delegation::check_assignment(&db, &job).await.unwrap();
    profile["mcpLaunch"] = json!(false);
    save(&db, &profile).await;
    assert!(delegation::check_assignment(&db, &job).await.is_err());
    db.close().await;
}

fn direct_request() -> Value {
    json!({"requestId":crate::id(),"prompt":"Review",
        "direct":{
            "provider":{"appId":"fixture.agent","installationId":"installation","key":"default"},
            "connectionId":"a".repeat(64),"bindingRevision":"b".repeat(64),
            "model":"small"
        }
    })
}

#[test]
fn direct_selection_is_closed_and_part_of_the_receipt() {
    let identity = actor(&crate::id());
    let body = direct_request();
    let opening = Opening::parse("owner", &identity, &body).unwrap();
    let mut explicit = body.clone();
    explicit["direct"]["effort"] = Value::Null;
    let same = Opening::parse("owner", &identity, &explicit).unwrap();
    assert_eq!(opening.fingerprint, same.fingerprint);
    for (field, value) in [
        ("effort", json!("high")),
        ("model", json!("other")),
        ("connectionId", json!("f".repeat(64))),
        ("bindingRevision", json!("e".repeat(64))),
    ] {
        let mut changed = body.clone();
        changed["direct"][field] = value;
        let other = Opening::parse("owner", &identity, &changed).unwrap();
        assert_ne!(opening.fingerprint, other.fingerprint);
    }
    let mut named = body.clone();
    named["direct"]["provider"]["implementationId"] = json!("another");
    let other = Opening::parse("owner", &identity, &named).unwrap();
    assert_ne!(opening.fingerprint, other.fingerprint);
    for (field, value) in [
        (
            "provider",
            json!(["fixture.agent", "installation", "default", null]),
        ),
        (
            "provider",
            json!({"appId":"fixture.agent","installationId":"installation","key":"default","extra":true}),
        ),
        ("provider", json!({"appId":"fixture.agent","key":"default"})),
        ("effort", json!(42)),
        ("model", json!(" ")),
        ("connectionId", json!("A".repeat(64))),
        ("bindingRevision", json!("a".repeat(63))),
        ("instructions", json!("override")),
        ("mcp", json!({})),
    ] {
        let mut changed = body.clone();
        changed["direct"][field] = value;
        assert!(Opening::parse("owner", &identity, &changed).is_err());
    }
    for field in ["profileId", "profileRevision", "configuration"] {
        let mut changed = body.clone();
        changed[field] = json!("unexpected");
        assert!(Opening::parse("owner", &identity, &changed).is_err());
    }
}

#[tokio::test]
async fn direct_grant_is_checked_at_commit_and_cannot_be_restored_by_a_new_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.sqlite");
    let db = crate::database(&file).await.unwrap();
    let job = crate::id();
    let identity = actor(&job);
    let body = direct_request();
    let opening = Opening::parse("owner", &identity, &body).unwrap();
    let retain = || std::future::ready(Ok("c".repeat(64)));
    sqlx::query(
        "INSERT INTO external_connection_access(owner,connection_id,revision) VALUES('other',?,?)",
    )
    .bind("a".repeat(64))
    .bind("b".repeat(64))
    .execute(&db)
    .await
    .unwrap();
    assert!(matches!(
        opening.enqueue(&db, retain()).await,
        Err(Fault(StatusCode::FORBIDDEN, _, _))
    ));
    sqlx::query(
        "INSERT INTO external_connection_access(owner,connection_id,revision) VALUES('owner',?,?)",
    )
    .bind("a".repeat(64))
    .bind("f".repeat(64))
    .execute(&db)
    .await
    .unwrap();
    assert!(matches!(
        opening.enqueue(&db, retain()).await,
        Err(Fault(StatusCode::CONFLICT, _, _))
    ));
    sqlx::query("UPDATE external_connection_access SET revision=? WHERE owner='owner'")
        .bind("b".repeat(64))
        .execute(&db)
        .await
        .unwrap();
    opening.enqueue(&db, retain()).await.unwrap();
    db.close().await;
    let db = crate::database(&file).await.unwrap();
    delegation::check_assignment(&db, &job).await.unwrap();
    sqlx::query("DELETE FROM external_connection_access WHERE owner='owner'")
        .execute(&db)
        .await
        .unwrap();
    assert!(delegation::check_assignment(&db, &job).await.is_err());
    sqlx::query(
        "INSERT INTO external_connection_access(owner,connection_id,revision) VALUES('owner',?,?)",
    )
    .bind("a".repeat(64))
    .bind("d".repeat(64))
    .execute(&db)
    .await
    .unwrap();
    assert!(delegation::check_assignment(&db, &job).await.is_err());
    // Retrying the identical request returns only its old receipt.
    opening
        .enqueue(&db, std::future::ready(Err(denied())))
        .await
        .unwrap();
    assert!(delegation::check_assignment(&db, &job).await.is_err());
    db.close().await;
}

#[tokio::test]
async fn simultaneous_retries_admit_once_and_a_replay_cannot_recreate_a_deleted_chat() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.sqlite");
    let db = crate::database(&file).await.unwrap();
    let job = crate::id();
    let identity = actor(&job);
    let profile = approved_profile();
    save(&db, &profile).await;
    let body = request(&profile);
    let opening = Opening::parse("owner", &identity, &body).unwrap();
    let (a, b) = tokio::join!(
        opening.enqueue(&db, std::future::ready(Ok("a".repeat(64)))),
        opening.enqueue(&db, std::future::ready(Ok("a".repeat(64))))
    );
    assert!(a.is_ok() && b.is_ok());
    db.close().await;
    let db = crate::database(&file).await.unwrap();
    assert!(
        opening
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_ok()
    );
    let mut changed = body.clone();
    changed["prompt"] = json!("Changed prompt");
    assert!(
        Opening::parse("owner", &identity, &changed)
            .unwrap()
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_err()
    );
    let mut other = identity.clone();
    other["principalId"] = json!("other");
    assert!(
        Opening::parse("owner", &other, &body)
            .unwrap()
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_err()
    );
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT id,chat,selection,text FROM jobs",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let (run, chat, selection, text) = &rows[0];
    assert_eq!(run, &job);
    assert_eq!(chat, &job);
    assert_eq!(text, &body["prompt"]);
    assert_eq!(
        crate::read_json(selection).unwrap(),
        json!({"profileId":profile["id"],"connectionId":"approved","model":"small","effort":"high"})
    );
    sqlx::query("DELETE FROM chats WHERE id=?")
        .bind(&job)
        .execute(&db)
        .await
        .unwrap();
    assert!(
        opening
            .enqueue(&db, std::future::ready(Ok("a".repeat(64))))
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM chats")
            .fetch_one(&db)
            .await
            .unwrap(),
        0
    );
    db.close().await;
}
