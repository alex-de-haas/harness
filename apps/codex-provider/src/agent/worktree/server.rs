//! A single-run, stateless Streamable HTTP MCP endpoint for the native CLI.
//! Only the backend owns the mapping from worktree numbers to host paths.
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::Ipv4Addr,
    sync::{Arc, Weak},
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
};

const SCRIPT_LIMIT: usize = 64 * 1024;
const DESCRIPTION: &str = "Run a Bash script in an isolated worktree mounted at /workspace. The working directory is /workspace. Use patch to edit files. python3 and node are available. Select a worktree by its 1-based number (default 1). Scripts are limited to 64 KiB of UTF-8.";

pub(in crate::agent) struct Call {
    pub received: tokio::time::Instant,
    pub script: String,
    pub worktree: usize,
    pub reply: oneshot::Sender<Result<String, String>>,
}

struct Service {
    slot: Arc<tokio::sync::Semaphore>,
    host: HeaderValue,
    auth: HeaderValue,
    sender: mpsc::Sender<Call>,
}

pub(super) async fn serve(listener: TcpListener, token: String, sender: mpsc::Sender<Call>) {
    let Ok(addr) = listener.local_addr() else {
        return;
    };
    if addr.ip() != Ipv4Addr::LOCALHOST || token.trim().is_empty() {
        return;
    }
    let Ok(mut auth) = HeaderValue::from_str(&format!("Bearer {token}")) else {
        return;
    };
    auth.set_sensitive(true);
    let service = Arc::new(Service {
        slot: Arc::new(tokio::sync::Semaphore::new(1)),
        host: HeaderValue::from_str(&addr.to_string()).expect("IPv4 loopback address"),
        auth,
        sender,
    });
    // Axum connections can outlive the listener. Cancelling serve must also
    // revoke keep-alive connections and requests still uploading their body.
    let router = Router::new()
        .route("/mcp", post(rpc))
        .layer(DefaultBodyLimit::max(6 * SCRIPT_LIMIT + 8192))
        .with_state(Arc::downgrade(&service));
    let _ = axum::serve(listener, router).await;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    jsonrpc: String,
    method: String,
    id: Option<Value>,
    params: Option<Params>,
}

// Deserialize calls directly so duplicate argument keys are rejected, too.
#[derive(Deserialize)]
#[serde(untagged)]
enum Params {
    Call(Invocation),
    Other(Value),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    name: String,
    arguments: Arguments,
    _meta: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    script: String,
    #[serde(default = "first")]
    worktree: usize,
}

fn first() -> usize {
    1
}

fn error(id: &Value, code: i32, message: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})).into_response()
}

fn tool() -> Value {
    json!({"name":"exec","description":DESCRIPTION,"inputSchema":{
        "type":"object","additionalProperties":false,"required":["script"],
        "properties":{
            "script":{"type":"string","minLength":1,"maxLength":SCRIPT_LIMIT},
            "worktree":{"type":"integer","minimum":1,"default":1}
        }
    }})
}

async fn rpc(State(service): State<Weak<Service>>, request: Request) -> Response {
    {
        let Some(active) = service.upgrade() else {
            return StatusCode::GONE.into_response();
        };
        let headers = request.headers();
        if headers.contains_key(header::ORIGIN)
            || !headers.get_all(header::HOST).iter().eq([&active.host])
            || request.uri().authority().is_some()
            || request.uri().query().is_some()
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        if !headers
            .get_all(header::AUTHORIZATION)
            .iter()
            .eq([&active.auth])
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    let body = match Json::<Envelope>::from_request(request, &()).await {
        Ok(Json(body)) if body.jsonrpc == "2.0" => body,
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => return e.status().into_response(),
        _ => return error(&Value::Null, -32600, "Invalid Request"),
    };
    if body.method == "notifications/initialized" && body.id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let Some(id) = body
        .id
        .filter(|id| id.is_string() || id.is_i64() || id.is_u64())
    else {
        return error(&Value::Null, -32600, "Invalid Request");
    };
    let invalid = || error(&id, -32602, "Invalid params");
    let result = match body.method.as_str() {
        "initialize" => {
            let Some(Params::Other(params)) = body.params else {
                return invalid();
            };
            let version = match params["protocolVersion"].as_str() {
                Some(v @ ("2025-03-26" | "2025-06-18" | "2025-11-25")) => v,
                Some(_) => "2025-11-25",
                None => return invalid(),
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},
                "serverInfo":{"name":"harness_worktree","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":[tool()]}),
        "tools/call" => {
            let Some(Params::Call(call)) = body.params else {
                return invalid();
            };
            let Arguments { script, worktree } = call.arguments;
            if call.name != "exec"
                || worktree == 0
                || script.len() > SCRIPT_LIMIT
                || script.trim().is_empty()
                || script.contains('\0')
            {
                return invalid();
            }
            let received = tokio::time::Instant::now();
            let (reply, result) = oneshot::channel();
            let _slot;
            {
                let Some(active) = service.upgrade() else {
                    return StatusCode::GONE.into_response();
                };
                // Do not queue edits behind a potentially 100s command.
                // A waiting client could time out before its edit starts.
                let Ok(slot) = active.slot.clone().try_acquire_owned() else {
                    return Json(json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,
                        "content":[{"type":"text","text":"Worktree busy. Run scripts sequentially. This command did not run."}]}})).into_response();
                };
                _slot = slot;
                if active
                    .sender
                    .try_send(Call {
                        received,
                        script,
                        worktree,
                        reply,
                    })
                    .is_err()
                {
                    return error(&id, -32603, "Worktree executor unavailable");
                }
            }
            let (text, failed) = match result.await {
                Ok(Ok(text)) => (text, false),
                Ok(Err(text)) => (text, true),
                Err(_) => ("Worktree execution interrupted".to_owned(), true),
            };
            json!({"content":[{"type":"text","text":text}],"isError":failed})
        }
        _ => return error(&id, -32601, "Method not found"),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Client {
        http: reqwest::Client,
        url: String,
        token: String,
        task: tokio::task::JoinHandle<()>,
    }

    impl Client {
        async fn start() -> (Self, mpsc::Receiver<Call>) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let token = uuid::Uuid::new_v4().to_string();
            let (sender, receiver) = mpsc::channel(1);
            let task = tokio::spawn(serve(listener, token.clone(), sender));
            let http = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            (
                Self {
                    http,
                    url,
                    token,
                    task,
                },
                receiver,
            )
        }

        fn post(&self) -> reqwest::RequestBuilder {
            self.http.post(&self.url).bearer_auth(&self.token)
        }

        async fn rpc(&self, method: &str, params: Value) -> Value {
            let reply: Value = self
                .post()
                .json(&json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(reply["id"], 7);
            reply
        }
    }

    #[tokio::test]
    async fn handshake_and_exec_route_only_to_the_live_backend() {
        let (client, mut calls) = Client::start().await;
        let init = client
            .rpc("initialize", json!({"protocolVersion":"2025-06-18"}))
            .await;
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        let ready = client
            .post()
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .send()
            .await
            .unwrap();
        assert_eq!(ready.status(), StatusCode::ACCEPTED);
        assert_eq!(client.rpc("ping", json!({})).await["result"], json!({}));
        let list = client.rpc("tools/list", json!({})).await;
        assert_eq!(list["result"]["tools"], json!([tool()]));
        assert!(!list.to_string().contains(&client.token));
        let backend = tokio::spawn(async move {
            let first = calls.recv().await.unwrap();
            assert_eq!(first.worktree, 1);
            assert_eq!(first.script, "echo test");
            first.reply.send(Ok("test".into())).unwrap();
            let second = calls.recv().await.unwrap();
            assert_eq!(second.worktree, 2);
            second.reply.send(Err("command failed".into())).unwrap();
            assert!(calls.recv().await.is_none());
        });
        for (args, text, failed) in [
            (json!({"script":"echo test"}), "test", false),
            (
                json!({"script":"false","worktree":2}),
                "command failed",
                true,
            ),
        ] {
            let params = json!({"name":"exec","arguments":args,"_meta":{}});
            let result = client.rpc("tools/call", params).await;
            assert_eq!(result["result"]["content"][0]["text"], text);
            assert_eq!(result["result"]["isError"], failed);
        }
        client.task.abort();
        tokio::time::timeout(Duration::from_secs(2), backend)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn rejects_foreign_requests_and_malformed_calls_before_dispatch() {
        let (client, mut calls) = Client::start().await;
        for request in [
            client.http.post(&client.url),
            client.http.post(&client.url).bearer_auth("wrong"),
            client.post().header(header::AUTHORIZATION, "Bearer other"),
            client.post().header(header::HOST, "other.test"),
            client.post().header(header::ORIGIN, "null"),
        ] {
            let response = request
                .json(&json!({"jsonrpc":"2.0","id":"a","method":"tools/list"}))
                .send()
                .await
                .unwrap();
            assert!(matches!(response.status().as_u16(), 401 | 403));
        }
        for args in [
            json!({}),
            json!({"script":"  "}),
            json!({"script":"a\0b"}),
            json!({"script":"я".repeat(SCRIPT_LIMIT/2 + 1)}),
            json!({"script":"ls","worktree":0}),
            json!({"script":"ls","worktree":null}),
            json!({"script":"ls","worktree":"1"}),
            json!({"script":"ls","cwd":"/"}),
        ] {
            let params = json!({"name":"exec","arguments":args});
            assert_eq!(
                client.rpc("tools/call", params).await["error"]["code"],
                -32602
            );
        }
        let other = json!({"name":"shell","arguments":{"script":"pwd"}});
        assert_eq!(
            client.rpc("tools/call", other).await["error"]["code"],
            -32602
        );
        assert_eq!(
            client.rpc("resources/list", json!({})).await["error"]["code"],
            -32601
        );
        assert!(calls.try_recv().is_err());
        client.task.abort();
    }
}
