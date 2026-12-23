//! Read-only MCP surface. Only Core's MCP introspection can authorize a call.
use super::{
    App, Json, Problem, Response, Result, State, StatusCode, Value, auth, bad, json, statistics,
};
use crate::APP_ID;
use axum::{
    http::{HeaderMap, header},
    response::IntoResponse,
};
use std::time::Duration;

const TOOL: &str = "get_usage_statistics";

fn definition() -> Value {
    json!({
        "name": TOOL,
        "description": "Analyze your Harness token usage and tool activity. Supply either workspaceId (Harness or Core) or chatId (Harness conversation). Defaults to chats for a workspace, tools for a chat. Drill down by turn, then pass turnId or an inclusive fromTurnId/toTurnId pair within that chat. Group by model for each provider and selected model. Model totals include estimatedTokens and cached inputs. reportedTokens excludes estimates. Partial turns may lack totals. Truncations count diagnostic excerpts. Argument and result tokens measure tool data separately. Never add them to model usage. Null means unavailable. No message or tool payloads.",
        "annotations": {"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true},
        "inputSchema": {
            "type":"object", "additionalProperties":false,
            "properties":{
                "workspaceId":{"type":"string","description":"Harness workspace ID or its linked Core workspace ID"},
                "chatId":{"type":"string","description":"Harness chat ID"},
                "turnId":{"type":"string","description":"One turn in chatId"},
                "fromTurnId":{"type":"string","description":"First turn in chatId, inclusive"},
                "toTurnId":{"type":"string","description":"Last turn in chatId, inclusive"},
                "groupBy":{"type":"string","enum":["chat","turn","tool","model"]},
                "limit":{"type":"integer","minimum":1,"maximum":50,"default":10},
                "offset":{"type":"integer","minimum":0,"default":0}
            }
        }
    })
}

async fn authenticate(app: &App, headers: &HeaderMap, tool: Option<&str>) -> Result<String> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(auth::unauthorized)?;
    let mut body = json!({"token":token, "purpose":"mcp"});
    if let Some(name) = tool {
        body["tool"] = json!(name);
    }
    let unavailable = || {
        Problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "Не удалось проверить доступ через Core",
        )
    };
    let check = app
        .bridge
        .service(reqwest::Method::POST, "/token/introspect", Some(&body));
    let identity = tokio::time::timeout(Duration::from_secs(3), check)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    if identity["active"] == false {
        return Err(auth::unauthorized());
    }
    let user = identity["sub"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(unavailable)?;
    let scopes = identity["scopes"]
        .as_array()
        .filter(|a| a.iter().all(Value::is_string))
        .ok_or_else(unavailable)?;
    if identity["active"] != true {
        return Err(unavailable());
    }
    if !scopes.iter().any(|s| s == "mcp:read") {
        return Err(Problem(StatusCode::FORBIDDEN, "Требуется mcp:read"));
    }
    if identity["role"] != "host.admin" {
        return Err(auth::denied());
    }
    Ok(user.to_owned())
}

fn failure(message: &str) -> Value {
    json!({"isError":true, "content":[{"type":"text","text":message}]})
}

pub(crate) async fn handle(
    State(app): State<App>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Result<Response> {
    let method = request["method"].as_str().ok_or_else(bad)?;
    let params = &request["params"];
    let name = params["name"].as_str();
    let tool = if method == "tools/call" { name } else { None };
    let user = authenticate(&app, &headers, tool).await?;
    if request["jsonrpc"] != "2.0" {
        return Err(bad());
    }
    let Some(id) = request.get("id") else {
        return Ok(StatusCode::ACCEPTED.into_response());
    };
    if !(id.is_string() || id.is_number()) {
        return Err(bad());
    }
    let result = match method {
        "initialize" => json!({
            "protocolVersion":"2025-06-18", "capabilities":{"tools":{}},
            "serverInfo":{"name":APP_ID,"version":env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools":[definition()]}),
        "tools/call" if name == Some(TOOL) => {
            match statistics::report(&app.db, &user, &params["arguments"]).await {
                Ok(data) => json!({"content":[{"type":"text","text":data.to_string()}]}),
                Err(problem) => failure(problem.1),
            }
        }
        "tools/call" => failure("Unknown tool"),
        _ => {
            return Ok(Json(json!({"jsonrpc":"2.0","id":id,
            "error":{"code":-32601,"message":"Method not found"}}))
            .into_response());
        }
    };
    Ok(Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response())
}
