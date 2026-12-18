//! Retries end before native execution. Only repeat a single, replay-safe
//! preparation step, with its original generation, snapshot or lease IDs.
use super::*;
use std::time::Instant;

pub(crate) struct Startup<'a> {
    run: &'a str,
    began: Instant,
    stage: &'static str,
    attempts: u8,
    delays: std::array::IntoIter<u64, 2>,
}

impl<'a> Startup<'a> {
    pub fn new(run: &'a str) -> Self {
        Self {
            run,
            began: Instant::now(),
            stage: "admit",
            attempts: 1,
            delays: [250, 750].into_iter(),
        }
    }

    pub fn stage(&mut self, stage: &'static str) {
        self.stage = stage;
        self.began = Instant::now();
        self.attempts = 1;
    }

    // One shared budget per launch, independent of the number of resources.
    // Backoff is inside the cancellable prepare future.
    pub(super) async fn retry<T, F: Future<Output = Result<T>> + Send>(
        &mut self,
        mut operation: impl FnMut() -> F,
    ) -> Result<T> {
        loop {
            let error = match operation().await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            if !transient(error) {
                return Err(error);
            }
            let Some(delay) = self.delays.next() else {
                return Err(error);
            };
            self.log("retry", error);
            tokio::time::sleep(Duration::from_millis(delay)).await;
            self.attempts += 1;
        }
    }

    // The operation and body are fixed outside the retry loop. Never run
    // release, MCP tools, workflow actions or native input through this path.
    pub(super) async fn request(&mut self, app: &App, path: &str, body: &Value) -> Result<Value> {
        let timeout = Duration::from_secs(if path == "/agent/workspace" { 30 } else { 12 });
        self.retry(|| async {
            let response = app
                .internal_request(Method::POST, path)
                .timeout(timeout)
                .json(body)
                .send()
                .await
                .map_err(network)?;
            let status = response.status();
            if !status.is_success() {
                return Err(Problem(status, "core_rejected", "Core отклонил запрос."));
            }
            response.json().await.map_err(network)
        })
        .await
    }

    fn log(&self, action: &str, error: Problem) {
        eprintln!(
            "startup {action} run={} stage={} attempt={} elapsed_ms={} reason={} status={}",
            self.run,
            self.stage,
            self.attempts,
            self.began.elapsed().as_millis(),
            error.1,
            error.0.as_u16()
        );
    }

    pub fn failure(&self, error: Problem) -> Value {
        self.log("failed", error);
        let mut detail = json!({
            "code":error.1, "message":error.2, "delivery":"not_sent", "stage":self.stage,
            "attempts":self.attempts, "retryable":transient(error)
        });
        if matches!(error.1, "core_rejected" | "mcp_discovery_rejected") {
            detail["httpStatus"] = error.0.as_u16().into();
        }
        detail
    }
}

fn transient(error: Problem) -> bool {
    match error.1 {
        "startup_timeout" | "startup_transport" | "upstream_unavailable" => true,
        "core_rejected" | "mcp_discovery_rejected" => {
            matches!(error.0.as_u16(), 408 | 500 | 502 | 503 | 504)
        }
        _ => false,
    }
}

fn network(error: reqwest::Error) -> Problem {
    if error.is_timeout() {
        Problem(
            StatusCode::GATEWAY_TIMEOUT,
            "startup_timeout",
            "Core не ответил вовремя.",
        )
    } else if error.is_connect() || error.is_request() || error.is_body() {
        Problem(
            StatusCode::BAD_GATEWAY,
            "startup_transport",
            "Не удалось связаться с Core.",
        )
    } else {
        Problem(
            StatusCode::BAD_GATEWAY,
            "invalid_response",
            "Не удалось прочитать ответ Core.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn only_retry_the_failed_operation_and_keep_original_lease_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::test_app(tmp.path(), &origin).await;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let path = "/agent/workspace";
        let api = Router::new().route(
            "/api/internal/apps/{app}/agent/workspace",
            post(move |Json(body): Json<Value>| {
                let mut log = log.lock().unwrap();
                log.push(body);
                let status = match log.len() {
                    1 | 3 | 5 => StatusCode::SERVICE_UNAVAILABLE,
                    2 | 4 => StatusCode::OK,
                    _ => panic!("unexpected retry"),
                };
                async move { (status, Json(json!({"ok":true}))) }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let mut start = Startup::new("run");
        for (stage, op) in [
            ("workspace.resolve", "resolve"),
            ("workspace.lease", "lease"),
        ] {
            start.stage(stage);
            let body = json!({"operation":op,"input":{"leaseId":id(),"requestId":id()}});
            assert_eq!(start.request(&app, path, &body).await.unwrap()["ok"], true);
        }
        start.stage("workspace.resolve");
        let err = start
            .request(&app, path, &json!({"operation":"resolve"}))
            .await
            .unwrap_err();
        let detail = start.failure(err);
        assert_eq!(detail["attempts"], 1);
        assert_eq!(detail["httpStatus"], 503);
        assert_eq!(detail["retryable"], true);
        assert_eq!(detail["delivery"], "not_sent");
        server.abort();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 5);
        assert_eq!(calls[0], calls[1]);
        assert_eq!(calls[2], calls[3]);
        assert_ne!(calls[0], calls[2]);
    }

    #[tokio::test]
    async fn discovery_retries_service_failure_but_not_refusal_or_invalid_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::test_app(tmp.path(), &origin).await;
        let grant = json!({"url":format!("{origin}/mcp"), "token":"key",
            "expiresAt":"2099-01-01T00:00:00Z","catalogRevision":"catalog","toolRevision":"rules",
            "toolRules":[{"name":"read","mode":"run","digest":"a".repeat(64)}]});
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = requests.clone();
        let api = Router::new()
            .route(
                "/api/internal/apps/{app}/agent/mcp/token",
                post(move || async move { Json(grant) }),
            )
            .route(
                "/mcp",
                post(move |Json(body): Json<Value>| {
                    let calls = calls.clone();
                    async move {
                        let result = match body["method"].as_str().unwrap() {
                            "initialize" => json!({}),
                            "notifications/initialized" => {
                                return StatusCode::ACCEPTED.into_response();
                            }
                            "tools/list" => match calls.fetch_add(1, Ordering::SeqCst) {
                                0 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                                1 => json!({"tools":[]}),
                                2 => return StatusCode::FORBIDDEN.into_response(),
                                3 => json!({"tools":false}),
                                _ => panic!("unexpected discovery attempt"),
                            },
                            _ => panic!("unexpected tool execution"),
                        };
                        Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
                            .into_response()
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let selection = json!({"targets":[{"target":{"kind":"core"}}]});
        let mut start = Startup::new("run");
        start.stage("mcp");
        let load = || mcp::Mcp::load(&app, "run", &selection);
        start.retry(load).await.unwrap();
        assert_eq!(start.attempts, 2);
        for code in ["mcp_discovery_rejected", "mcp_unavailable"] {
            let mut start = Startup::new("run");
            start.stage("mcp");
            let err = start.retry(load).await.err().unwrap();
            assert_eq!(err.1, code);
            assert_eq!(start.attempts, 1);
            assert_eq!(start.failure(err)["retryable"], false);
        }
        assert_eq!(requests.load(Ordering::SeqCst), 4);
        server.abort();
    }

    #[tokio::test]
    async fn timeouts_are_bounded_and_denial_ends_retries() {
        for code in [401, 403, 409, 422, 501] {
            let mut start = Startup::new("run");
            let status = StatusCode::from_u16(code).unwrap();
            let err = start
                .retry::<(), _>(|| async { Err(Problem(status, "core_rejected", "denied")) })
                .await
                .unwrap_err();
            assert_eq!(start.attempts, 1);
            assert_eq!(start.failure(err)["retryable"], false);
        }
        let mut start = Startup::new("run");
        let err = start
            .retry::<(), _>(|| async {
                Err(Problem(
                    StatusCode::GATEWAY_TIMEOUT,
                    "startup_timeout",
                    "timeout",
                ))
            })
            .await
            .unwrap_err();
        assert_eq!(start.failure(err)["attempts"], 3);
    }
}
