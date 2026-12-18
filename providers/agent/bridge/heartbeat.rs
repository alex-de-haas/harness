//! Only periodic authority and activity checks can be retried. Keep this policy
//! away from lease acquisition, permission decisions, tools and release.
use super::{
    App, Duration, Method, StatusCode, Value, activity_input, confirm_lease, directory, json,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Renew,
    Activity,
}

// Diagnostics must never include Core response bodies, admission references,
// URLs, local paths or the underlying reqwest error.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Transport,
    Http(u16),
    InvalidResponse,
    StopRequested,
    LeaseReleased,
    InvalidLease,
    InvalidDirectory,
}

impl Failure {
    fn network(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_connect() || error.is_request() || error.is_body() {
            Self::Transport
        } else {
            Self::InvalidResponse
        }
    }

    fn transient(&self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::Transport | Self::Http(408 | 500 | 502 | 503 | 504)
        )
    }
}

async fn probe(app: &App, stage: Stage, body: &Value, timeout: Duration) -> Result<Value, Failure> {
    let path = match stage {
        Stage::Renew => "/agent/renew",
        Stage::Activity => "/agent/workspace",
    };
    let response = app
        .internal_request(Method::POST, path)
        .timeout(timeout)
        .json(body)
        .send()
        .await
        .map_err(Failure::network)?;
    if response.status() != StatusCode::OK {
        return Err(Failure::Http(response.status().as_u16()));
    }
    let bytes = response.bytes().await.map_err(Failure::network)?;
    serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)
}

// Share the retry budget across all leases. Two short retries add at most
// 11 seconds to a cycle, even if a run has many worktrees.
struct Heartbeat<'a> {
    app: &'a App,
    run: &'a str,
    delays: std::array::IntoIter<u64, 2>,
}

impl Heartbeat<'_> {
    async fn check(&mut self, stage: Stage, body: Value) -> Result<Value, (Stage, Failure)> {
        let mut timeout = Duration::from_secs(12);
        loop {
            let failure = match probe(self.app, stage, &body, timeout).await {
                Ok(value) => return Ok(value),
                Err(failure) => failure,
            };
            if failure.transient()
                && let Some(ms) = self.delays.next()
            {
                eprintln!(
                    "heartbeat retry run={} stage={stage:?} reason={failure:?} delay_ms={ms}",
                    self.run
                );
                tokio::time::sleep(Duration::from_millis(ms)).await;
                timeout = Duration::from_secs(5);
            } else {
                return Err((stage, failure));
            }
        }
    }
}

pub async fn renew(
    app: &App,
    run: &str,
    admission: &str,
    leases: &[Value],
    status: &str,
) -> Result<(), (Stage, Failure)> {
    let mut heartbeat = Heartbeat {
        app,
        run,
        delays: [250, 750].into_iter(),
    };
    let grant = heartbeat
        .check(Stage::Renew, json!({"admissionRef":admission}))
        .await?;
    if grant["admissionRef"] != admission
        || grant["runId"] != run
        || grant["operation"] != "runs.start"
        || grant["cleanupOnly"] == true
    {
        return Err((Stage::Renew, Failure::InvalidResponse));
    }
    if leases.is_empty() {
        return Ok(());
    }
    let data = directory(&app.data)
        .await
        .map_err(|_| (Stage::Activity, Failure::InvalidDirectory))?;
    for lease in leases {
        // Reuse the exact request ID and sequence if the first response was
        // lost. Never supersede a newer activity report with the retry.
        let input = activity_input(lease, status);
        let receipt = heartbeat
            .check(
                Stage::Activity,
                json!({"admissionRef":admission,"operation":"activity","input":input}),
            )
            .await?;
        if receipt["stopRequested"] == true || receipt["state"] == "stopping" {
            return Err((Stage::Activity, Failure::StopRequested));
        }
        if receipt["state"] == "released" {
            return Err((Stage::Activity, Failure::LeaseReleased));
        }
        if !receipt["state"].is_string() || !receipt["stopRequested"].is_boolean() {
            return Err((Stage::Activity, Failure::InvalidResponse));
        }
        confirm_lease(&data, lease, &receipt)
            .await
            .map_err(|_| (Stage::Activity, Failure::InvalidLease))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::OriginalUri, routing::post};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    // Record the actual HTTP bodies, including sequence numbers assigned by the bridge.
    async fn exercise(
        reply: impl Fn(usize, &mut Value) -> StatusCode + Send + Sync + 'static,
    ) -> (Result<(), (Stage, Failure)>, Vec<Value>) {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let checkout = tmp.path().join("tree");
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&checkout).unwrap();
        let root = directory(&checkout).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::test_app(&data, &origin).await;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let reply = Arc::new(reply);
        let leases = [json!({"workspaceId":"tree","leaseId":"active","path":root})];
        let api = Router::new().route(
            "/api/internal/apps/{app}/agent/{op}",
            post(
                move |OriginalUri(uri): OriginalUri, Json(body): Json<Value>| {
                    let mut log = log.lock().unwrap();
                    let mut value = if uri.path().ends_with("/renew") {
                        json!({"operation":"runs.start","admissionRef":"private","runId":"run"})
                    } else {
                        json!({"id":"tree","leaseId":"active","path":root,
                        "state":"running","stopRequested":false})
                    };
                    let status = reply(log.len(), &mut value);
                    log.push(body);
                    async move { (status, Json(value)) }
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let result = renew(&app, "run", "private", &leases, "running").await;
        server.abort();
        let sent = requests.lock().unwrap().clone();
        (result, sent)
    }

    #[tokio::test]
    async fn temporary_outages_retry_only_the_failed_request_with_its_original_identity() {
        let (result, sent) = exercise(|index, _| match index {
            0 => StatusCode::SERVICE_UNAVAILABLE,
            2 => StatusCode::GATEWAY_TIMEOUT,
            _ => StatusCode::OK,
        })
        .await;
        result.unwrap();
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0], sent[1]);
        assert_eq!(sent[2], sent[3]);
        assert_eq!(sent[2]["operation"], "activity");
        assert!(sent[2]["input"]["requestId"].is_string());
        assert!(sent[2]["input"]["sequence"].is_number());
    }

    #[tokio::test]
    async fn retry_limit_is_shared_across_the_whole_cycle() {
        let (result, sent) = exercise(|index, _| match index {
            1 => StatusCode::OK,
            _ => StatusCode::BAD_GATEWAY,
        })
        .await;
        assert_eq!(result, Err((Stage::Activity, Failure::Http(502))));
        assert_eq!(sent.len(), 4);
    }

    #[tokio::test]
    async fn rejection_invalid_grant_and_conflict_do_not_retry() {
        for code in [401, 403, 409, 422, 501] {
            let (result, sent) = exercise(move |_, _| StatusCode::from_u16(code).unwrap()).await;
            assert_eq!(result, Err((Stage::Renew, Failure::Http(code))));
            assert_eq!(sent.len(), 1);
        }
        let (result, sent) = exercise(|_, grant| {
            grant["runId"] = json!("wrong");
            StatusCode::OK
        })
        .await;
        assert_eq!(result, Err((Stage::Renew, Failure::InvalidResponse)));
        assert_eq!(sent.len(), 1);
    }

    #[tokio::test]
    async fn revocation_after_a_transient_error_stops_before_the_retry_budget_is_spent() {
        let (result, sent) = exercise(|index, _| match index {
            0 => StatusCode::OK,
            1 => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::FORBIDDEN,
        })
        .await;
        assert_eq!(result, Err((Stage::Activity, Failure::Http(403))));
        assert_eq!(sent.len(), 3);
    }

    #[tokio::test]
    async fn stop_or_changed_lease_ends_the_cycle_immediately() {
        for (key, value, reason) in [
            ("stopRequested", json!(true), Failure::StopRequested),
            ("state", json!("released"), Failure::LeaseReleased),
            ("leaseId", json!("other"), Failure::InvalidLease),
            ("stopRequested", Value::Null, Failure::InvalidResponse),
            ("state", Value::Null, Failure::InvalidResponse),
        ] {
            let (result, sent) = exercise(move |index, receipt| {
                if index == 1 {
                    receipt[key] = value.clone();
                }
                StatusCode::OK
            })
            .await;
            assert_eq!(result, Err((Stage::Activity, reason)));
            assert_eq!(sent.len(), 2);
        }
    }

    #[tokio::test]
    async fn local_timeout_is_transient_and_does_not_expose_the_request() {
        let tmp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::test_app(tmp.path(), &origin).await;
        let body = json!({"admissionRef":"private"});
        let error = probe(&app, Stage::Renew, &body, Duration::from_millis(100))
            .await
            .unwrap_err();
        assert_eq!(error, Failure::Timeout);
        assert!(error.transient());
    }
}
