use super::*;
use axum::{Router, routing::post};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

const READ: &str = "agent_session_launch_options";

fn definition(name: &str) -> Value {
    json!({"name":name,"inputSchema":{"type":"object"},
        "annotations":{"readOnlyHint":name == READ}})
}

fn rule(name: &str) -> Value {
    json!({"name":name,"mode":if name == "approve" {"ask"} else {"run"},
        "digest":digest(canonical(&definition(name)).unwrap())})
}

struct Fixture {
    url: String,
    issued: AtomicUsize,
    pause_refresh: std::sync::OnceLock<(tokio::sync::Notify, tokio::sync::Notify)>,
    approved: AtomicUsize,
    attempts: AtomicUsize,
    change: fn(&mut Value),
    reply: fn(&str, &Value) -> Response,
}

async fn issue(State(f): State<Arc<Fixture>>, Json(body): Json<Value>) -> Json<Value> {
    let n = f.issued.fetch_add(1, SeqCst) + 1;
    let mut grant = json!({"url":f.url,"token":format!("grant-{n}"),
        "expiresAt":"2099-01-01T00:00:00Z","toolRevision":"rules",
        "toolRules":[rule(READ),rule("write"),rule("approve")]});
    if body["target"]["kind"] == "core" {
        assert_eq!(
            body,
            json!({"admissionRef":"run","target":{"kind":"core"},
                "toolPolicyVersion":1,"tools":[READ,"write","approve"]})
        );
        grant["catalogRevision"] = json!("catalog");
        if n > 1 {
            if let Some((entered, proceed)) = f.pause_refresh.get() {
                entered.notify_one();
                proceed.notified().await;
            }
            grant["toolRevision"] = json!("new-rules");
            (f.change)(&mut grant);
        }
    }
    Json(grant)
}

async fn ask(State(f): State<Arc<Fixture>>, Json(body): Json<Value>) -> Json<Value> {
    let n = f.approved.fetch_add(1, SeqCst) + 1;
    assert_eq!(
        body,
        json!({"token":format!("grant-{n}"),"name":"approve","arguments":{"value":1}})
    );
    Json(json!({"token":format!("ticket-{n}")}))
}

async fn serve(
    State(f): State<Arc<Fixture>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let token = headers["authorization"].to_str().unwrap();
    let result = match body["method"].as_str().unwrap() {
        "initialize" => json!({"protocolVersion":VERSION}),
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => json!({"tools":[definition(READ),definition("write"),
            definition("approve"),definition("extra")]}),
        "tools/call" => {
            f.attempts.fetch_add(1, SeqCst);
            assert_eq!(body["params"]["arguments"], json!({"value":1}));
            return (f.reply)(token, &body);
        }
        _ => panic!(),
    };
    Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
}

async fn setup(
    core: bool,
    change: fn(&mut Value),
    reply: fn(&str, &Value) -> Response,
) -> (tempfile::TempDir, App, Mcp, Arc<Fixture>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let f = Arc::new(Fixture {
        url: format!("{origin}/mcp"),
        issued: AtomicUsize::new(0),
        pause_refresh: Default::default(),
        approved: AtomicUsize::new(0),
        attempts: AtomicUsize::new(0),
        change,
        reply,
    });
    let base = format!("/api/internal/apps/{}/agent/mcp", crate::APP_ID);
    let router = Router::new()
        .route(&format!("{base}/token"), post(issue))
        .route(&format!("{base}/ask"), post(ask))
        .route("/mcp", post(serve))
        .with_state(f.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let app = crate::test_app(dir.path(), &origin).await;
    let target = if core {
        json!({"kind":"core"})
    } else {
        json!({"kind":"app","appId":"test","installationId":"a","key":"default"})
    };
    let selection = json!({"targets":[{"target":target,"tools":[READ,"write","approve"]}]});
    let mcp = Mcp::load(&app, "run", &selection).await.unwrap();
    (dir, app, mcp, f)
}

async fn call(mcp: &Mcp, app: &App, name: &str) -> Result<Value> {
    let (alias, _) = mcp.tools.iter().find(|(_, t)| t.name == name).unwrap();
    mcp.call(app, alias, &json!({"value":1})).await
}

fn stale(_: &str, _: &Value) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"code":"mcp_access_denied"})),
    )
        .into_response()
}

fn rotate(token: &str, body: &Value) -> Response {
    if token.ends_with("-1") {
        return stale(token, body);
    }
    assert_eq!(
        token,
        if body["params"]["name"] == "approve" {
            "Bearer ticket-2"
        } else {
            "Bearer grant-2"
        }
    );
    Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"content":[]}})).into_response()
}

#[tokio::test]
async fn stale_core_access_refreshes_once_and_cannot_grant_or_restore_another_tool() {
    let (_dir, app, mcp, f) = setup(
        true,
        |g| g["toolRules"] = json!([rule(READ), rule("extra")]),
        rotate,
    )
    .await;
    let (a, b) = tokio::join!(call(&mcp, &app, READ), call(&mcp, &app, READ));
    a.unwrap();
    b.unwrap();
    assert_eq!(f.issued.load(SeqCst), 2);
    assert!(!mcp.tools.values().any(|t| t.name == "extra"));
    let attempts = f.attempts.load(SeqCst);
    assert_eq!(call(&mcp, &app, "write").await.unwrap_err().1, DENIED.1);
    assert_eq!(f.attempts.load(SeqCst), attempts);
}

#[tokio::test]
async fn cancellation_during_refresh_prevents_a_second_approval_or_write() {
    for name in ["write", "approve"] {
        let (_dir, app, mcp, f) = setup(true, |_| {}, rotate).await;
        let (entered, proceed) = f.pause_refresh.get_or_init(Default::default);
        let cancel = async {
            entered.notified().await;
            mcp.stop();
            proceed.notify_one();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(call(&mcp, &app, name), cancel)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().1, CONFLICT.1);
        assert_eq!(f.attempts.load(SeqCst), 1);
        assert_eq!(f.approved.load(SeqCst), usize::from(name == "approve"));
    }
}

#[tokio::test]
async fn fresh_approval_is_required_and_only_access_expiry_can_retry() {
    let (_dir, app, mcp, f) = setup(true, |_| {}, rotate).await;
    call(&mcp, &app, "approve").await.unwrap();
    assert_eq!(f.approved.load(SeqCst), 2);
    assert_eq!(f.attempts.load(SeqCst), 2);

    let (_dir, app, mcp, f) = setup(true, |_| {}, stale).await;
    let result = call(&mcp, &app, "write").await;
    assert!(!bridge::Bridge::response(result, false).uncertain);
    assert_eq!(f.attempts.load(SeqCst), 2);
    assert_eq!(f.issued.load(SeqCst), 2);

    let (_dir, app, mcp, f) = setup(
        true,
        |_| {},
        |_, _| {
            (
                StatusCode::FORBIDDEN,
                Json(json!({"code":"mcp_tool_denied"})),
            )
                .into_response()
        },
    )
    .await;
    assert_eq!(call(&mcp, &app, "write").await.unwrap_err().1, DENIED.1);
    assert_eq!(f.attempts.load(SeqCst), 1);
}

#[tokio::test]
async fn refresh_rejects_changed_tool_mode_definition_target_and_catalog() {
    let changes: [fn(&mut Value); 5] = [
        |g| g["toolRules"] = json!([]),
        |g| g["toolRules"][0]["mode"] = json!("ask"),
        |g| g["toolRules"][0]["digest"] = json!(digest("changed")),
        |g| g["url"] = json!("http://127.0.0.1/changed"),
        |g| g["catalogRevision"] = json!("changed"),
    ];
    for change in changes {
        let (_dir, app, mcp, f) = setup(true, change, rotate).await;
        assert_eq!(call(&mcp, &app, READ).await.unwrap_err().1, DENIED.1);
        assert_eq!(f.attempts.load(SeqCst), 1);
        assert_eq!(f.approved.load(SeqCst), 0);
    }
}

#[tokio::test]
async fn only_trusted_core_reads_can_fail_without_uncertain_effects() {
    for core in [false, true] {
        let (_dir, app, mcp, f) =
            setup(core, |_| {}, |_, _| StatusCode::BAD_GATEWAY.into_response()).await;
        for name in [READ, "write"] {
            let response = bridge::Bridge::response(call(&mcp, &app, name).await, false);
            assert_eq!(response.uncertain, !(core && name == READ));
            assert_eq!(response.result["success"], false);
        }
        assert_eq!(f.attempts.load(SeqCst), 2);
    }
    let (_dir, app, mcp, f) = setup(false, |_| {}, stale).await;
    assert_eq!(call(&mcp, &app, READ).await.unwrap_err().1, UNKNOWN.1);
    assert_eq!(f.attempts.load(SeqCst), 1);
}

#[test]
fn only_correlated_protocol_refusals_are_definitive() {
    let mut error = json!({"jsonrpc":"2.0","id":"a","error":{"code":-32602,"message":"private"}});
    let rejected = checked(error.clone(), "a", "secret").unwrap_err();
    assert_eq!(rejected.1, "mcp_request_rejected");
    assert!(!rejected.2.contains("private"));
    assert_eq!(
        checked(error.clone(), "b", "secret").unwrap_err().1,
        UNAVAILABLE.1
    );
    error["error"]["code"] = json!(-32603);
    assert_eq!(checked(error, "a", "secret").unwrap_err().1, UNAVAILABLE.1);
}
