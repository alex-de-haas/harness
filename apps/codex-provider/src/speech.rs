//! Speech v1 accepts only Core credentials for one named implementation.
//! Neither agent accounts nor the default UI selection confer voice access.
use crate::{App, Problem, Result, accounts};
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

mod catalog;
mod input;
mod live;
mod openai;
mod stream;
pub use catalog::{changed, run_catalog};

#[cfg(test)]
mod tests;

const LIVE: &str = "live";
const STT: &str = "speech-to-text";
const TTS: &str = "text-to-speech";
const SECONDS: usize = 600;
const MAX_WAV: usize = SECONDS * 32_000 + 44;
const MAX_TEXT: usize = 4_000;
const MAX_JSON: usize = MAX_TEXT * 6 + 512;

const BAD_INPUT: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "speech_input_invalid",
    "Invalid recording, language hint or synthesis request.",
);
const TIMEOUT: Problem = Problem(
    StatusCode::GATEWAY_TIMEOUT,
    "speech_timeout",
    "Speech processing timed out.",
);
const UNAVAILABLE: Problem = Problem(
    StatusCode::CONFLICT,
    "implementation_unavailable",
    "The selected speech implementation is no longer enabled.",
);

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/speech-to-text/v1/capabilities",
            get(|State(app): State<App>, headers: HeaderMap| async move {
                capabilities(&app, &headers, STT).await
            }),
        )
        .route(
            "/api/text-to-speech/v1/capabilities",
            get(|State(app): State<App>, headers: HeaderMap| async move {
                capabilities(&app, &headers, TTS).await
            }),
        )
        .route(
            "/api/live/v1/capabilities",
            get(|State(app): State<App>, headers: HeaderMap| async move {
                capabilities(&app, &headers, LIVE).await
            }),
        )
        .route("/api/live/v1/sessions", post(live::session))
        .route("/api/live/v1/answers", post(live::answer))
        .route("/api/live/v1/stream", get(stream::open))
        .route("/api/speech-to-text/v1/transcriptions", post(transcribe))
        .route("/api/text-to-speech/v1/speech", post(synthesize))
}

fn token(headers: &HeaderMap) -> Result<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next().and_then(|v| v.to_str().ok());
    if let Some((scheme, token)) = value.and_then(|v| v.split_once(' '))
        && scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && !token.contains(char::is_whitespace)
        && values.next().is_none()
    {
        return Ok(token);
    }
    Err(Problem(
        StatusCode::UNAUTHORIZED,
        "token_required",
        "A speech provider credential is required.",
    ))
}

async fn authorize(app: &App, token: &str, kind: &str) -> Result<String> {
    let grant = app
        .service(
            "/provider/introspect",
            &json!({"token":token, "kind":kind, "key":"default"}),
        )
        .await?;
    if grant["kind"] == kind
        && grant["key"] == "default"
        && let Some(id) = grant["implementationId"].as_str().filter(|v| !v.is_empty())
    {
        return Ok(id.into());
    }
    Err(Problem(
        StatusCode::FORBIDDEN,
        "implementation_required",
        "Select an exact speech implementation.",
    ))
}

async fn capabilities(app: &App, headers: &HeaderMap, kind: &str) -> Result<Response> {
    let id = authorize(app, token(headers)?, kind).await?;
    let account = accounts::list(app, kind)
        .await?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or(UNAVAILABLE)?;
    let ready = account.ready;
    let caps = if kind == LIVE {
        json!({"version":1,"ready":ready,"backend":"OpenAI","capabilities":["webrtc","pcm-stream","grounded-text"]})
    } else if kind == STT {
        json!({"version":1,"ready":ready,"backend":"OpenAI","mediaTypes":["audio/wav"],
            "maxBytes":MAX_WAV,"maxDurationSeconds":SECONDS})
    } else {
        json!({"version":1,"ready":ready,"backend":"OpenAI","mediaTypes":["audio/pcm"],
            "maxCharacters":MAX_TEXT,"supportsTranslation":true})
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(caps)).into_response())
}

async fn upload<T>(
    app: &App,
    request: Request,
    kind: &str,
    parse: impl FnOnce(Bytes) -> Result<T>,
) -> Result<(T, String)> {
    let (parts, body) = request.into_parts();
    let token = token(&parts.headers)?;
    let id = authorize(app, token, kind).await?;
    let (expected, limit) = if kind == STT {
        ("audio/wav", MAX_WAV)
    } else {
        (
            "application/json",
            if kind == LIVE { 256 * 1024 } else { MAX_JSON },
        )
    };
    if !parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case(expected))
    {
        return Err(Problem(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "speech_format_unsupported",
            "Unsupported speech input format.",
        ));
    }
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        Problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "speech_input_too_large",
            "The speech input exceeds the provider's limit.",
        )
    })?;
    let input = parse(bytes)?;
    // Permissions and the exact billing connection can change during upload.
    if authorize(app, token, kind).await? != id {
        return Err(UNAVAILABLE);
    }
    let account = accounts::get(app, kind, &id).await?;
    let key = account
        .api_key
        .filter(|s| !s.is_empty())
        .ok_or(UNAVAILABLE)?;
    Ok((input, key))
}

#[derive(Deserialize)]
struct Hint {
    language: Option<String>,
}

async fn transcribe(
    State(app): State<App>,
    Query(hint): Query<Hint>,
    request: Request,
) -> Result<Response> {
    let deadline = Instant::now() + Duration::from_secs(930);
    timeout_at(deadline, async {
        let language = hint
            .language
            .as_deref()
            .map(input::language_hint)
            .transpose()?;
        let (bytes, key) = upload(&app, request, STT, |bytes| {
            input::recording(&bytes)?;
            Ok(bytes)
        })
        .await?;
        let text =
            openai::transcribe(&app.http, openai::TRANSCRIPTIONS, &key, bytes, language).await?;
        Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"text":text})),
        )
            .into_response())
    })
    .await
    .map_err(|_| TIMEOUT)?
}

async fn synthesize(State(app): State<App>, request: Request) -> Result<Response> {
    let deadline = Instant::now() + Duration::from_secs(300);
    timeout_at(deadline, async {
        let (input, key) = upload(&app, request, TTS, |bytes| input::synthesis(&bytes)).await?;
        let stream = openai::synthesize(openai::REALTIME, &key, input, deadline).await?;
        Ok((
            [
                ("content-type", "audio/pcm;rate=24000"),
                ("cache-control", "no-store"),
                ("x-accel-buffering", "no"),
            ],
            Body::from_stream(stream),
        )
            .into_response())
    })
    .await
    .map_err(|_| TIMEOUT)?
}
