//! Exercise the public Core-mediated request path with a real Harness worker.
//! The opening has no browser grant and must not create one for the user.
use super::*;
use std::sync::atomic::AtomicBool;
use tokio::task::JoinHandle;

mod continuation;
mod direct;

const TOKEN: &str = "hosty_provider.2.fixture";
pub(super) const START_TOKEN: &str = "hosty_provider.2.initial-request-only";
pub(super) const OPENING: &str = "8e3724aa-9832-4c7f-9dea-9f8c5756e237";
const LAUNCH: &str = "/api/agent-sessions/v1/sessions/start";

#[derive(Default)]
struct Grants {
    resources: Mutex<HashMap<String, Value>>,
    active: Mutex<std::collections::HashSet<String>>,
    other_user: AtomicBool,
    retains: AtomicUsize,
    renewals: AtomicUsize,
    releases: AtomicUsize,
    revoked: AtomicBool,
    unavailable_once: AtomicBool,
    defer_release: AtomicBool,
}

fn external_routes(grants: Arc<Grants>) -> Router {
    let caller = grants.clone();
    Router::new().route("/api/internal/apps/haas.harness/provider/introspect-v2",post(
        async move |headers:HeaderMap,Json(check):Json<Value>| {
            assert_eq!(headers["authorization"],"Bearer service");
            assert!(!headers.contains_key("x-hosty-user-token"));
            assert_eq!(check["key"],"default");
            assert_eq!(check["token"],if check["operation"]=="sessions.start"{START_TOKEN}else{TOKEN});
            assert_eq!(check["bodyHash"].as_str().unwrap().len(),64);
            let op=check["operation"].as_str().unwrap();
            assert_eq!(check["path"],format!("/{}",op.replace('.',"/")));
            let resources = match op {
                "profiles.list"|"launch.options"|"sessions.query"|"conversations.query"|"search"|"capabilities" =>json!([]),
                _=>json!([OPENING])
            };
            let resources = caller.resources.lock().await.get(check["bodyHash"].as_str().unwrap())
                .cloned().unwrap_or(resources);
            let user = if caller.other_user.load(Ordering::SeqCst) { "bob" } else { "alice" };
            Json(json!({"version":2,"hostRole":"host.admin","userId":user,"principalId":"principal",
                "kind":check["kind"],"key":"default","operation":op,"resourceIds":resources}))
        }
    )).route(
        "/api/internal/apps/haas.harness/agent/launch/{operation}",
        post(async move |Param(operation): Param<String>, headers: HeaderMap, Json(body): Json<Value>| {
            assert_eq!(headers["authorization"], "Bearer service");
            assert!(!headers.contains_key("x-hosty-user-token"));
            let run = body["runId"].as_str().unwrap();
            let reference = providers::fingerprint(&body["runId"]);
            if operation == "retain" {
                assert_eq!(body["token"], START_TOKEN);
                if run != OPENING {
                    for field in ["appId", "installationId", "key", "implementationId"] {
                        assert_eq!(body["executor"][field], provider_ref()[field]);
                    }
                }
                grants.active.lock().await.insert(reference.clone());
                grants.retains.fetch_add(1, Ordering::SeqCst);
                return Json(json!({"launchRef":reference})).into_response();
            }
            assert_eq!(body["launchRef"], reference);
            assert!(body.get("token").is_none());
            if operation == "release" {
                if grants.defer_release.swap(false, Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                grants.active.lock().await.remove(&reference);
                grants.releases.fetch_add(1, Ordering::SeqCst);
                return Json(json!({"released":true})).into_response();
            }
            assert_eq!(operation, "renew");
            grants.renewals.fetch_add(1, Ordering::SeqCst);
            if grants.unavailable_once.swap(false, Ordering::SeqCst) {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if grants.revoked.load(Ordering::SeqCst) || !grants.active.lock().await.contains(&reference) {
                return StatusCode::FORBIDDEN.into_response();
            }
            let expires = (time::OffsetDateTime::now_utc()+time::Duration::seconds(120))
                .format(&time::format_description::well_known::Rfc3339).unwrap();
            Json(json!({"token":TOKEN,"expiresAt":expires})).into_response()
        }),
    )
}

async fn external(f: &Fixture, path: &str, data: &Value, status: StatusCode) -> Value {
    let token = if path == LAUNCH { START_TOKEN } else { TOKEN };
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(data.to_string()))
        .unwrap();
    f.send(request, status).await
}

async fn prepare() -> (Fixture, Arc<Grants>, Value) {
    let grants = Arc::<Grants>::default();
    let f = Fixture::with_routes(external_routes(grants.clone())).await;
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let connection = &catalog["connections"][0]["id"];
    let mut approved = Value::Null;
    for (name, allowed, target) in [
        ("Private", false, connection.clone()),
        ("Offline", true, json!("stale")),
        ("Public", true, connection.clone()),
    ] {
        let p = json!({"name":name,"connectionId":target,"model":"model","effort":"high",
            "instructions":"Private instructions","mcpLaunch":allowed});
        let saved = f.post("/api/profiles", "owner", &p, StatusCode::OK).await;
        if name == "Public" {
            approved = saved["id"].clone();
        }
    }
    f.app.credentials.lock().await.clear();
    let provider = json!({"appId":APP_ID,"installationId":"fixture-harness","key":"default"});
    let request = json!({"provider":provider});
    let profiles = external(
        &f,
        "/api/agent-sessions/v1/profiles/list",
        &request,
        StatusCode::OK,
    )
    .await;
    let revision = &profiles["profiles"][0]["revision"];
    assert!(revision.as_i64().is_some_and(|r| r > 0));
    assert_eq!(
        profiles,
        json!({"profiles":[{"name":"Public","id":approved,"revision":revision}]})
    );
    let options = external(
        &f,
        "/api/agent-sessions/v1/launch/options",
        &request,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        options,
        json!({"profiles":profiles["profiles"],"connections":[]})
    );
    let start = json!({"provider":provider,"profileId":approved,"profileRevision":revision,
        "requestId":id(),"prompt":"Check the repository"});
    (f, grants, start)
}

async fn wait_run(f: &Fixture, receipt: &Value, expected: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let run = external(
                f,
                "/api/agent-sessions/v1/runs/get",
                &json!({"run":receipt["run"]}),
                StatusCode::OK,
            )
            .await;
            if run["state"] == expected {
                break run;
            }
            assert!(
                matches!(
                    run["state"].as_str(),
                    Some("queued" | "running" | "unknown")
                ),
                "{run}"
            );
            f.app.wake.notify_one();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("external run did not reach the expected state")
}

async fn wait_release(f: &Fixture, grants: &Grants) {
    wait_releases(f, grants, 1).await;
}

async fn wait_releases(f: &Fixture, grants: &Grants, expected: usize) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM external_launch_grants)")
            .fetch_one(&f.app.db)
            .await
            .unwrap()
        {
            f.app.wake.notify_one();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("unreleased launch reference");
    assert_eq!(grants.releases.load(Ordering::SeqCst), expected);
    assert!(grants.active.lock().await.is_empty());
    assert!(f.app.credentials.lock().await.is_empty());
}

#[tokio::test]
async fn core_can_start_an_approved_profile_and_read_its_answer_without_a_browser() {
    let (f, grants, start) = prepare().await;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    let reference = json!({"provider":start["provider"],"id":OPENING});
    assert_eq!(receipt, json!({"conversation":reference,"run":reference}));
    assert_eq!(external(&f, LAUNCH, &start, StatusCode::OK).await, receipt);
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let status = wait_run(&f, &receipt, "succeeded").await;
    assert_eq!(status["ref"], reference);
    assert_eq!(status["conversation"], reference);
    assert_eq!(status["nativeSession"], reference);
    let session = external(
        &f,
        "/api/agent-sessions/v1/sessions/get",
        &json!({"nativeSession":status["nativeSession"]}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(session["conversation"], reference);
    assert_eq!(session["activeRuns"], json!([]));
    let history = external(
        &f,
        "/api/history/v1/entries/query",
        &json!({"conversation":receipt["conversation"],"kinds":["message"],"limit":10}),
        StatusCode::OK,
    )
    .await;
    let entries = history["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{history}");
    assert_eq!(entries[0]["data"]["parts"][0]["text"], start["prompt"]);
    assert_eq!(
        entries[1]["data"]["parts"][0]["text"],
        format!("Answer to {OPENING}")
    );
    assert_eq!(entries[1]["run"], reference);
    assert!(!history.to_string().contains("Private instructions"));
    assert!(f.app.credentials.lock().await.is_empty());
    assert_eq!(f.log.lock().await.turns.len(), 1);
    wait_release(&f, &grants).await;
    // A replay after completion also returns the original receipt, even
    // though its temporary execution authority has already been retired.
    assert_eq!(external(&f, LAUNCH, &start, StatusCode::OK).await, receipt);
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM external_launch_grants)")
            .fetch_one(&f.app.db)
            .await
            .unwrap()
    );
    f.shutdown(worker).await;
}

#[tokio::test]
async fn revoked_outputs_settle_without_a_browser_and_release_the_grant() {
    for downloaded in [false, true] {
        let (mut f, grants, start) = prepare().await;
        f.log.lock().await.scenario = Scenario::Output;
        let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        wait_run(&f, &receipt, "succeeded").await;
        if downloaded {
            assert!(outputs::step(&f.app).await.unwrap());
        }
        // Another transfer was already backing off when the grant was revoked.
        sqlx::query("INSERT INTO outputs(job,id,storage_key,kind,state,name,mime,size,digest,retry_at)
            SELECT job,'deferred','partial',kind,'saving',name,mime,size,digest,unixepoch()+300 FROM outputs")
            .execute(&f.app.db).await.unwrap();
        restart(&mut f, worker).await;
        grants.revoked.store(true, Ordering::SeqCst);
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        assert!(outputs::step(&f.app).await.unwrap()); // Core denies renewal
        restart(&mut f, worker).await;
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        assert!(outputs::step(&f.app).await.unwrap()); // durable revocation, no renewal
        wait_release(&f, &grants).await;

        let rows = sqlx::query_as::<_, (String, bool, bool)>(
            "SELECT state,retry_at IS NULL,storage_key IN (SELECT storage_key FROM output_cleanup)
             FROM outputs ORDER BY rowid",
        )
        .fetch_all(&f.app.db)
        .await
        .unwrap();
        let state = if downloaded { "ready" } else { "failed" };
        assert_eq!(
            rows,
            vec![
                (state.into(), true, !downloaded),
                ("failed".into(), true, true)
            ]
        );
        {
            let log = f.log.lock().await;
            assert_eq!(log.downloads, usize::from(downloaded));
            assert_eq!(log.receipts, 0);
        }
        f.shutdown(worker).await;
    }
}

// Reopen the real SQLite file and discard all per-process credentials and
// observation state. The Core service and the provider keep running.
async fn restart(f: &mut Fixture, worker: JoinHandle<()>) {
    worker.abort();
    let _ = worker.await;
    reopen(f).await;
}

async fn reopen(f: &mut Fixture) {
    f.app.db.close().await;
    let file = f._dir.path().join("test.sqlite3");
    let bytes = tokio::fs::read(&file).await.unwrap();
    for token in [START_TOKEN, TOKEN] {
        assert!(!bytes.windows(token.len()).any(|w| w == token.as_bytes()));
    }
    f.app = App {
        db: database(&file).await.unwrap(),
        credentials: Default::default(),
        launches: Default::default(),
        feeds: Default::default(),
        wake: Default::default(),
        ..f.app.clone()
    };
    f.api = router(f.app.clone(), f._dir.path().join("dist"));
}

async fn cancel(f: &Fixture, run: &Value) -> Value {
    external(
        f,
        "/api/agent-sessions/v1/runs/cancel",
        &json!({"run":run["ref"], "expectedRevision":run["revision"], "requestId":id()}),
        StatusCode::OK,
    )
    .await
}

#[tokio::test]
async fn queued_start_survives_expiry_and_restart_then_cancels_the_same_running_turn() {
    let (mut f, grants, start) = prepare().await;
    f.one_slot().await;
    f.app.credentials.lock().await.clear();
    let checks = f.checks.load(Ordering::SeqCst);
    sqlx::raw_sql("INSERT INTO chats(id,owner,title,selection,updated) VALUES('busy','alice','busy','{}','now');
        INSERT INTO jobs(id,chat,selection,text,context,state,reason) VALUES ('busy','busy','{}','busy','none','running','');")
        .execute(&f.app.db).await.unwrap();
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    sqlx::query("UPDATE external_launches SET created=unixepoch()-3600")
        .execute(&f.app.db)
        .await
        .unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT state='queued' AND retry_at>0 FROM jobs WHERE id=?",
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
    .expect("opening should wait for a free slot");
    assert!(f.log.lock().await.sessions.is_empty());
    assert_eq!(grants.renewals.load(Ordering::SeqCst), 0);
    restart(&mut f, worker).await;
    sqlx::query("UPDATE jobs SET state='succeeded' WHERE id='busy'")
        .execute(&f.app.db)
        .await
        .unwrap();
    f.log.lock().await.scenario = Scenario::KeepRunning;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "running").await;
    restart(&mut f, worker).await;
    let renewals = grants.renewals.load(Ordering::SeqCst);
    assert!(renewals > 0);
    // Record a stop with the worker offline. Its first acknowledgement
    // will be lost, so retries must reuse the persisted cancellation.
    let run = wait_run(&f, &receipt, "running").await;
    assert_eq!(cancel(&f, &run).await["state"], "accepted");
    f.log.lock().await.scenario = Scenario::LoseReplies;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let stopped = wait_run(&f, &receipt, "cancelled").await;
    assert_eq!(stopped["stopConfirmed"], true);
    assert!(grants.renewals.load(Ordering::SeqCst) > renewals);
    wait_release(&f, &grants).await;
    assert_eq!(f.checks.load(Ordering::SeqCst), checks);
    {
        let log = f.log.lock().await;
        assert_eq!(log.turns.len(), 1);
        assert_eq!(log.turns[0].0, OPENING);
        assert!(!log.stops.is_empty());
        assert!(log.stops.iter().all(|body| body == &log.stops[0]));
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn long_run_recovers_from_a_transient_renewal_failure_without_resubmitting() {
    let (f, grants, start) = prepare().await;
    f.log.lock().await.scenario = Scenario::KeepRunning;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "running").await;
    // Simulate expiry of the in-memory operation credential. Core is briefly
    // unreachable and the provider continues independently in the meantime.
    let prior = grants.renewals.load(Ordering::SeqCst);
    grants.unavailable_once.store(true, Ordering::SeqCst);
    f.app.launches.lock().await.get_mut(OPENING).unwrap().1 = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(10), async {
        while grants.unavailable_once.load(Ordering::SeqCst) {
            f.app.wake.notify_one();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("expected a fresh observation grant");
    f.log.lock().await.scenario = Scenario::Complete;
    let run = wait_run(&f, &receipt, "succeeded").await;
    assert_eq!(run["stopConfirmed"], true);
    assert!(grants.renewals.load(Ordering::SeqCst) >= prior + 2);
    assert_eq!(f.log.lock().await.turns.len(), 1);
    wait_release(&f, &grants).await;
    f.shutdown(worker).await;
}

#[tokio::test]
async fn cancelled_queue_entry_releases_without_starting_or_renewing() {
    let (f, grants, start) = prepare().await;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    let queued = wait_run(&f, &receipt, "queued").await;
    assert_eq!(cancel(&f, &queued).await["state"], "completed");
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_release(&f, &grants).await;
    assert_eq!(grants.renewals.load(Ordering::SeqCst), 0);
    assert!(f.log.lock().await.sessions.is_empty());
    f.shutdown(worker).await;
}

#[tokio::test]
async fn deleted_chat_retries_retirement_after_a_core_outage_and_restart() {
    let (mut f, grants, start) = prepare().await;
    external(&f, LAUNCH, &start, StatusCode::OK).await;
    sqlx::query("DELETE FROM chats WHERE id=?")
        .bind(OPENING)
        .execute(&f.app.db)
        .await
        .unwrap();
    grants.defer_release.store(true, Ordering::SeqCst);
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT retry_at>0 FROM external_launch_grants WHERE job=?",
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
    .expect("failed release must be queued for retry");
    restart(&mut f, worker).await;
    sqlx::query("UPDATE external_launch_grants SET retry_at=0")
        .execute(&f.app.db)
        .await
        .unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_release(&f, &grants).await;
    assert_eq!(grants.renewals.load(Ordering::SeqCst), 0);
    assert!(f.log.lock().await.sessions.is_empty());
    f.shutdown(worker).await;
}

#[tokio::test]
async fn revoked_queued_launch_is_never_delivered() {
    let (f, grants, start) = prepare().await;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    grants.revoked.store(true, Ordering::SeqCst);
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "failed").await;
    wait_release(&f, &grants).await;
    assert!(f.log.lock().await.sessions.is_empty());
    f.shutdown(worker).await;
}

#[tokio::test]
async fn scoped_transfer_retains_access_until_the_output_receipt_succeeds() {
    let (mut f, grants, start) = prepare().await;
    f.log.lock().await.scenario = Scenario::Output;
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "succeeded").await;
    restart(&mut f, worker).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    assert!(outputs::step(&f.app).await.unwrap()); // download
    assert!(outputs::step(&f.app).await.unwrap()); // first receipt fails
    assert_eq!(grants.releases.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE outputs SET retry_at=0 WHERE retry_at IS NOT NULL")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert!(outputs::step(&f.app).await.unwrap());
    wait_release(&f, &grants).await;
    {
        let log = f.log.lock().await;
        assert_eq!((log.turns.len(), log.downloads, log.receipts), (1, 1, 2));
    }
    f.shutdown(worker).await;
}
