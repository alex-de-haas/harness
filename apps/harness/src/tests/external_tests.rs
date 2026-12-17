//! Exercise the public Core-mediated request path with a real Harness worker.
//! The opening has no browser grant and must not create one for the user.
use super::*;

const TOKEN: &str = "hosty_provider.2.fixture";
const OPENING: &str = "8e3724aa-9832-4c7f-9dea-9f8c5756e237";

pub(super) fn external_routes() -> Router {
    Router::new().route("/api/internal/apps/haas.harness/provider/introspect-v2",post(
        async |headers:HeaderMap,Json(check):Json<Value>| {
            assert_eq!(headers["authorization"],"Bearer service");
            assert!(!headers.contains_key("x-hosty-user-token"));
            assert_eq!(check["key"],"default");
            assert_eq!(check["token"],TOKEN);
            assert_eq!(check["bodyHash"].as_str().unwrap().len(),64);
            let op=check["operation"].as_str().unwrap();
            assert_eq!(check["path"],format!("/{}",op.replace('.',"/")));
            let resources = match op {
                "profiles.list"|"launch.options"|"sessions.query"|"conversations.query"|"search"|"capabilities" =>json!([]),
                _=>json!([OPENING])
            };
            Json(json!({"version":2,"hostRole":"host.admin","userId":"alice","principalId":"principal",
                "kind":check["kind"],"key":"default","operation":op,"resourceIds":resources}))
        }
    ))
}

async fn external(f: &Fixture, path: &str, data: &Value, status: StatusCode) -> Value {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(data.to_string()))
        .unwrap();
    f.send(request, status).await
}

#[tokio::test]
async fn core_can_start_an_approved_profile_and_read_its_answer_without_a_browser() {
    let f = Fixture::with_routes(external_routes()).await;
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
    let worker = tokio::spawn(engine::serve(f.app.clone()));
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
    let launch = "/api/agent-sessions/v1/sessions/start";
    let receipt = external(&f, launch, &start, StatusCode::OK).await;
    let reference = json!({"provider":provider,"id":OPENING});
    assert_eq!(receipt, json!({"conversation":reference,"run":reference}));
    assert_eq!(external(&f, launch, &start, StatusCode::OK).await, receipt);
    let status = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let run = external(
                &f,
                "/api/agent-sessions/v1/runs/get",
                &json!({"run":receipt["run"]}),
                StatusCode::OK,
            )
            .await;
            if run["state"] == "succeeded" {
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
    .unwrap();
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
    f.shutdown(worker).await;
}
