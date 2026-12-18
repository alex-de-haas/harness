//! Exercise the two distinct provider identities through both public APIs.
use super::*;

const SETTINGS: &str = "/api/settings/mcp-connections";
const OPTIONS: &str = "/api/agent-sessions/v1/launch/options";

fn harness() -> Value {
    json!({"appId":APP_ID,"installationId":"fixture-harness","key":"default"})
}

async fn options(f: &Fixture) -> Value {
    external(f, OPTIONS, &json!({"provider":harness()}), StatusCode::OK).await
}

pub(super) async fn toggle(f: &Fixture, body: Value, status: StatusCode) -> Value {
    toggle_as(f, "owner", &body, status).await
}

async fn toggle_as(f: &Fixture, actor: &str, body: &Value, status: StatusCode) -> Value {
    let req = Request::put(SETTINGS)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {actor}"))
        .header("X-Harness-Request", "1")
        .body(Body::from(body.to_string()))
        .unwrap();
    f.send(req, status).await
}

pub(super) async fn approve(f: &Fixture, connection: &Value) -> Value {
    let saved = toggle(
        f,
        json!({"connectionId":connection,"enabled":true}),
        StatusCode::OK,
    )
    .await;
    let revision = &saved["connections"][0]["bindingRevision"];
    let fingerprint = revision.as_str().unwrap();
    assert_eq!(fingerprint.len(), 64);
    assert!(
        fingerprint
            .bytes()
            .all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'))
    );
    assert_eq!(
        saved,
        json!({"connections":[{"connectionId":connection,"bindingRevision":revision}]})
    );
    assert_eq!(f.get(SETTINGS, "owner", StatusCode::OK).await, saved);
    revision.clone()
}

fn request(connection: &Value, revision: &Value) -> Value {
    json!({"provider":harness(),"requestId":id(),"prompt":"Review this change",
        "direct":{"provider":provider_ref(),"connectionId":connection,"bindingRevision":revision,
            "model":"reviewer","effort":"high"}})
}

pub(super) async fn setup() -> (Fixture, Arc<Grants>, Value) {
    let grants = Arc::<Grants>::default();
    let f = Fixture::with_routes(external_routes(grants.clone())).await;
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let connection = &catalog["connections"][0]["id"];
    let revision = approve(&f, connection).await;
    f.app.credentials.lock().await.clear();
    (f, grants, request(connection, &revision))
}

#[tokio::test]
async fn browser_grants_require_a_current_connection_and_owner_authorization() {
    let f = Fixture::new().await;
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let connection = &catalog["connections"][0]["id"];
    let enable = json!({"connectionId":connection,"enabled":true});
    for (actor, status) in [
        ("member", StatusCode::FORBIDDEN),
        (TOKEN, StatusCode::UNAUTHORIZED),
    ] {
        toggle_as(&f, actor, &enable, status).await;
    }
    toggle(
        &f,
        json!({"connectionId":"0".repeat(64),"enabled":true}),
        StatusCode::CONFLICT,
    )
    .await;
    toggle(
        &f,
        json!({"connectionId":connection,"enabled":true,"bindingRevision":"a".repeat(64)}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        f.get(SETTINGS, "owner", StatusCode::OK).await,
        json!({"connections":[]})
    );
    let revision = approve(&f, connection).await;
    // Retrying enable cannot invalidate a queued launch. Only a revoke
    // followed by another grant may issue a new revision.
    toggle(
        &f,
        json!({"connectionId":connection,"enabled":false}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(approve(&f, connection).await, revision);
    f.app.db.close().await;
}

#[tokio::test]
async fn only_an_explicit_connection_grant_exposes_direct_models_for_its_owner() {
    // The enabled profile uses this connection. It does not expose it for
    // arbitrary model selection or authorize an independent direct start.
    let (f, grants, _) = prepare().await;
    f.get(SETTINGS, "", StatusCode::UNAUTHORIZED).await;
    f.get(SETTINGS, "member", StatusCode::FORBIDDEN).await;
    let empty = json!({"connections":[]});
    assert_eq!(f.get(SETTINGS, "owner", StatusCode::OK).await, empty);
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let local = &catalog["connections"][0];
    let connection = &local["id"];
    let forged = request(connection, &json!("a".repeat(64)));
    external(&f, LAUNCH, &forged, StatusCode::FORBIDDEN).await;
    let revision = approve(&f, connection).await;
    assert_eq!(f.get(SETTINGS, "other", StatusCode::OK).await, empty);
    let discovered = options(&f).await;
    assert_eq!(discovered["profiles"].as_array().unwrap().len(), 1);
    let rows = discovered["connections"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["provider"], provider_ref());
    assert_eq!(row["providerName"], "Loopback");
    assert_eq!(row["name"], "Local");
    assert_eq!(row["connectionId"], *connection);
    assert_eq!(row["bindingRevision"], revision);
    assert_eq!(row["models"], local["models"]);
    assert!(!discovered.to_string().contains("Private instructions"));
    assert_eq!(grants.retains.load(Ordering::SeqCst), 0);
    f.app.db.close().await;
}

#[tokio::test]
async fn direct_opening_survives_restart_and_a_replay_cannot_retarget_it() {
    let (mut f, grants, start) = setup().await;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    assert_eq!(receipt["run"], json!({"provider":harness(),"id":OPENING}));
    wait_run(&f, &receipt, "queued").await;
    reopen(&mut f).await;
    let checks = f.checks.load(Ordering::SeqCst);
    assert_eq!(external(&f, LAUNCH, &start, StatusCode::OK).await, receipt);
    let mut changed = start.clone();
    changed["direct"]["model"] = json!("model");
    external(&f, LAUNCH, &changed, StatusCode::CONFLICT).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "succeeded").await;
    wait_release(&f, &grants).await;
    assert_eq!(external(&f, LAUNCH, &start, StatusCode::OK).await, receipt);
    assert_eq!(grants.retains.load(Ordering::SeqCst), 1);
    assert_eq!(f.checks.load(Ordering::SeqCst), checks);
    let selection: String = sqlx::query_scalar("SELECT selection FROM jobs WHERE id=?")
        .bind(OPENING)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        read_json(&selection).unwrap(),
        json!({"profileId":null,
        "connectionId":start["direct"]["connectionId"],"model":"reviewer","effort":"high"})
    );
    {
        let log = f.log.lock().await;
        assert_eq!(log.session["ref"]["provider"], start["direct"]["provider"]);
        assert_eq!(log.turns.len(), 1);
        let (run, turn) = &log.turns[0];
        assert_eq!(run, OPENING);
        assert_eq!(
            turn["selection"],
            json!({"model":"reviewer","reasoningEffort":"high"})
        );
        assert_eq!(turn["input"]["text"], start["prompt"]);
        assert_eq!(context_text(turn, "general"), api::DEFAULT_INSTRUCTIONS);
        assert!(
            !turn["context"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["id"] == "profile")
        );
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn direct_start_validates_both_providers_model_and_consent_before_retaining() {
    let (f, grants, start) = setup().await;
    let mut wrong_host = start.clone();
    wrong_host["provider"] = provider_ref();
    external(&f, LAUNCH, &wrong_host, StatusCode::NOT_FOUND).await;
    let mut mixed = start.clone();
    mixed["profileId"] = json!(id());
    mixed["profileRevision"] = json!(1);
    external(&f, LAUNCH, &mixed, StatusCode::BAD_REQUEST).await;
    for (field, value, status) in [
        ("provider", harness(), StatusCode::CONFLICT),
        ("model", json!("unknown"), StatusCode::CONFLICT),
        ("effort", json!("low"), StatusCode::CONFLICT),
        (
            "bindingRevision",
            json!("b".repeat(64)),
            StatusCode::CONFLICT,
        ),
        (
            "bindingRevision",
            json!("A".repeat(64)),
            StatusCode::BAD_REQUEST,
        ),
        ("connectionId", json!("local"), StatusCode::BAD_REQUEST),
        ("instructions", json!("override"), StatusCode::BAD_REQUEST),
    ] {
        let mut bad = start.clone();
        bad["direct"][field] = value;
        external(&f, LAUNCH, &bad, status).await;
    }
    assert_eq!(grants.retains.load(Ordering::SeqCst), 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs")
            .fetch_one(&f.app.db)
            .await
            .unwrap(),
        0
    );
    assert!(f.log.lock().await.sessions.is_empty());
    f.app.db.close().await;
}

#[tokio::test]
async fn revoked_direct_start_is_fenced_after_a_lost_receipt_and_a_missing_run() {
    let (mut f, grants, start) = setup().await;
    f.log.lock().await.scenario = Scenario::LoseReplies;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT state='starting' AND command IS NOT NULL AND retry_at>0 FROM jobs WHERE id=?",
        )
        .bind(OPENING)
        .fetch_one(&f.app.db)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("lost receipt should leave the original start pending");
    worker.abort();
    let _ = worker.await;
    assert_eq!(grants.releases.load(Ordering::SeqCst), 0);
    toggle(
        &f,
        json!({"connectionId":start["direct"]["connectionId"],"enabled":false,
            "bindingRevision":start["direct"]["bindingRevision"]}),
        StatusCode::OK,
    )
    .await;
    reopen(&mut f).await;
    sqlx::query("UPDATE jobs SET retry_at=0 WHERE id=?")
        .bind(OPENING)
        .execute(&f.app.db)
        .await
        .unwrap();
    // A missing run does not exclude an in-flight PUT. Recover the exact
    // original command for the cancellation fence, never replay the start.
    f.log.lock().await.scenario = Scenario::MissingAdmission;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let run = wait_run(&f, &receipt, "cancelled").await;
    assert_eq!(run["stopConfirmed"], true);
    wait_release(&f, &grants).await;
    {
        let log = f.log.lock().await;
        assert_eq!(log.turns.len(), 1);
        assert_eq!(log.turns[0].0, OPENING);
        let stop: Value = serde_json::from_slice(&log.stops[0]).unwrap();
        assert_eq!(stop["fenceIfNotAdmitted"]["sessionId"], OPENING);
        assert_eq!(
            stop["fenceIfNotAdmitted"]["startDigest"],
            providers::fingerprint(&log.turns[0].1)
        );
        assert!(log.stop_polls >= 2);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn revocation_blocks_a_queued_direct_start_even_if_the_owner_regrants_access() {
    for regrant in [false, true] {
        let (mut f, grants, mut start) = setup().await;
        start["direct"].as_object_mut().unwrap().remove("effort");
        let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
        wait_run(&f, &receipt, "queued").await;
        let connection = &start["direct"]["connectionId"];
        let revision = &start["direct"]["bindingRevision"];
        let disable = json!({"connectionId":connection,"bindingRevision":revision,"enabled":false});
        assert_eq!(
            toggle(&f, disable.clone(), StatusCode::OK).await,
            json!({"connections":[]})
        );
        assert_eq!(options(&f).await["connections"], json!([]));
        if regrant {
            let fresh = approve(&f, connection).await;
            assert_ne!(fresh, *revision);
            toggle(&f, disable, StatusCode::CONFLICT).await;
            assert_eq!(
                options(&f).await["connections"][0]["bindingRevision"],
                fresh
            );
        }
        reopen(&mut f).await;
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        wait_run(&f, &receipt, "failed").await;
        wait_release(&f, &grants).await;
        assert!(f.log.lock().await.sessions.is_empty());
        f.shutdown(worker).await;
    }
}
