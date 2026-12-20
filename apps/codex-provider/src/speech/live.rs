//! Live v1. The caller supplies conversation context, never a URL, model or vendor credential.
use super::*;

const INVALID: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "live_input_invalid",
    "Invalid Live request.",
);
const FAILED: Problem = Problem(
    StatusCode::BAD_GATEWAY,
    "live_upstream_failed",
    "The Live provider could not complete this request.",
);
const NO_EVIDENCE: Problem = Problem(
    StatusCode::UNPROCESSABLE_ENTITY,
    "insufficient_context",
    "No supported answer.",
);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Offer {
    sdp: String,
    instructions: String,
    search_instructions: Option<String>,
}

fn bounded(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.encode_utf16().count() <= max
}

fn valid_sdp(value: &str) -> bool {
    value.len() <= 56_000 && value.lines().next() == Some("v=0")
}

fn session_body(bytes: Bytes) -> Result<Value> {
    let offer: Offer = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if !valid_sdp(&offer.sdp) || !bounded(&offer.instructions, 4096) {
        return Err(INVALID);
    }
    let mut session = json!({"model":"gpt-live-1.2", "instructions":offer.instructions});
    if let Some(search) = offer.search_instructions {
        if !bounded(&search, 4096) {
            return Err(INVALID);
        }
        session["delegation"] = json!({"type":"responses","responses":{
            "model":"gpt-6-luna","instructions":search,
            "tools":[{"type":"web_search"}],"tool_choice":"auto"
        }});
    }
    Ok(json!({"session":session, "transport":{"type":"webrtc","sdp":offer.sdp}}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Question {
    instructions: String,
    input: String,
    source_labels: Vec<String>,
}

fn answer_body(bytes: Bytes) -> Result<(Value, Vec<String>)> {
    let q: Question = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if !bounded(&q.instructions, 4096)
        || !bounded(&q.input, 48_000)
        || !(1..=64).contains(&q.source_labels.len())
        || q.source_labels.iter().any(|label| !bounded(label, 64))
    {
        return Err(INVALID);
    }
    let body = json!({
        "model":"gpt-6-luna", "store":false, "reasoning":{"effort":"none"},
        "instructions":q.instructions, "input":q.input, "max_output_tokens":500,
        "text":{"format":{"type":"json_schema","name":"grounded_answer","strict":true,
            "schema":{"type":"object","properties":{
                "answer":{"type":"string"},
                "sources":{"type":"array","items":{"type":"string","enum":q.source_labels}}
            },"required":["answer","sources"],"additionalProperties":false}
        }}
    });
    Ok((body, q.source_labels))
}

async fn send(client: &reqwest::Client, url: &str, key: &str, body: Value) -> Result<Value> {
    let mut response = client
        .post(url)
        .bearer_auth(key)
        .json(&body)
        .send()
        .await
        .map_err(|_| FAILED)?;
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(Problem(
            StatusCode::TOO_MANY_REQUESTS,
            "live_rate_limited",
            "Live request limit reached.",
        ));
    }
    if !response.status().is_success() {
        return Err(FAILED);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err(FAILED);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| FAILED)
}

fn extract_answer(result: &Value, labels: &[String]) -> Result<Value> {
    if result["status"] != "completed" {
        return Err(FAILED);
    }
    for message in result["output"].as_array().ok_or(FAILED)? {
        if message["type"] != "message" {
            continue;
        }
        for part in message["content"].as_array().ok_or(FAILED)? {
            if part["type"] == "refusal" {
                return Err(NO_EVIDENCE);
            }
            if part["type"] != "output_text" {
                continue;
            }
            let parsed: Value =
                serde_json::from_str(part["text"].as_str().ok_or(FAILED)?).map_err(|_| FAILED)?;
            let text = parsed["answer"]
                .as_str()
                .filter(|s| bounded(s, 1000))
                .ok_or(NO_EVIDENCE)?;
            let sources = parsed["sources"].as_array().ok_or(FAILED)?;
            if sources.is_empty() || !sources.iter().all(|v| labels.iter().any(|s| v == s)) {
                return Err(NO_EVIDENCE);
            }
            return Ok(json!({"answer":text,"sources":sources}));
        }
    }
    Err(FAILED)
}

pub(super) async fn session(State(app): State<App>, request: Request) -> Result<Response> {
    tokio::time::timeout(Duration::from_secs(22), async {
        let (body, key) = upload(&app, request, LIVE, session_body).await?;
        let data = send(
            &app.http,
            "https://api.openai.com/v1/live/sessions",
            &key,
            body,
        )
        .await?;
        let sdp = data["transport"]["sdp"]
            .as_str()
            .filter(|s| valid_sdp(s))
            .ok_or(FAILED)?;
        Ok((
            StatusCode::CREATED,
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"sdp":sdp})),
        )
            .into_response())
    })
    .await
    .map_err(|_| TIMEOUT)?
}

pub(super) async fn answer(State(app): State<App>, request: Request) -> Result<Response> {
    tokio::time::timeout(Duration::from_secs(12), async {
        let ((body, labels), key) = upload(&app, request, LIVE, answer_body).await?;
        let result = send(&app.http, "https://api.openai.com/v1/responses", &key, body).await?;
        Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(extract_answer(&result, &labels)?),
        )
            .into_response())
    })
    .await
    .map_err(|_| TIMEOUT)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_search_requests_enable_web_delegation() {
        let mut offer = json!({"sdp":"v=0\r\nm=audio", "instructions":"Say hello"});
        let payload = || Bytes::from(offer.to_string());
        assert!(
            session_body(payload()).unwrap()["session"]
                .get("delegation")
                .is_none()
        );
        offer["searchInstructions"] = json!("Check sources");
        let body = session_body(Bytes::from(offer.to_string())).unwrap();
        assert_eq!(body["session"]["model"], "gpt-live-1.2");
        assert_eq!(
            body["session"]["delegation"]["responses"]["tools"][0]["type"],
            "web_search"
        );
        offer["url"] = json!("https://example.invalid");
        assert!(session_body(Bytes::from(offer.to_string())).is_err());
    }

    #[test]
    fn answers_require_evidence_and_never_return_vendor_metadata() {
        let request = json!({"instructions":"Use context","input":"data","sourceLabels":["A"]});
        let (body, labels) = answer_body(Bytes::from(request.to_string())).unwrap();
        assert_eq!(body["store"], false);
        assert!(body.get("tools").is_none());
        let reply = |label: &str| {
            json!({"status":"completed","output":[{"type":"message","content":[{
                "type":"output_text","text":json!({"answer":"Hi","sources":[label],"extra":"private"}).to_string()
            }]}]})
        };
        assert!(extract_answer(&reply("B"), &labels).is_err());
        assert_eq!(
            extract_answer(&reply("A"), &labels).unwrap(),
            json!({"answer":"Hi","sources":["A"]})
        );
    }
}
