use super::*;

const STT: &str = "speech-to-text";
const TTS: &str = "text-to-speech";
const RECORDING_LIMIT: usize = 600 * 32_000 + 44;

async fn selected(app: &App, user: &str) -> Result<Value> {
    let v: Option<String> = sqlx::query_scalar("SELECT voice FROM input_settings WHERE owner=?")
        .bind(user)
        .fetch_optional(&app.db)
        .await?;
    read_json(v.as_deref().unwrap_or("{}"))
}

fn option(p: &Value, kind: &str) -> Option<Value> {
    if p["kind"] != kind || p["version"] != 1 {
        return None;
    }
    let reference = provider_ref(p).ok()?;
    let name = p["displayName"]
        .as_str()
        .unwrap_or(reference["appId"].as_str()?);
    let detail = p["implementationName"]
        .as_str()
        .or_else(|| p["key"].as_str().filter(|k| *k != "default"));
    let label = detail.map_or_else(|| name.to_owned(), |d| format!("{name} · {d}"));
    Some(
        json!({"id":fingerprint(&reference),"name":label,"available":p["available"] == true,"reference":reference}),
    )
}

async fn providers(app: &App, kind: &str) -> Result<Vec<Value>> {
    let v = app
        .bridge
        .service(Method::GET, &format!("/providers/{kind}?named=true"), None)
        .await?;
    Ok(v["providers"]
        .as_array()
        .ok_or_else(unavailable)?
        .iter()
        .filter_map(|p| option(p, kind))
        .collect())
}

pub(super) async fn options(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let choices = selected(&app, &a.user).await?;
    let mut result = json!({});
    // Permissions are optional and independent. A missing TTS grant must
    // not prevent the user from configuring dictation.
    for kind in [STT, TTS] {
        let roster = providers(&app, kind).await;
        let unavailable = roster.is_err();
        let mut options = roster.unwrap_or_default();
        for entry in &mut options {
            entry.as_object_mut().unwrap().remove("reference");
        }
        result[kind] =
            json!({"options":options,"unavailable":unavailable,"chosen":choices[kind]["id"]});
    }
    Ok(Json(result))
}

pub(super) async fn save(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    let mut choices = selected(&app, &a.user).await?;
    for kind in [STT, TTS] {
        let Some(id) = v.get(kind) else {
            continue;
        };
        if id.is_null() {
            choices[kind] = Value::Null;
        } else if choices[kind]["id"] != *id {
            choices[kind] = providers(&app, kind)
                .await?
                .into_iter()
                .find(|p| p["id"] == *id && p["available"] == true)
                .ok_or_else(|| conflict("Подключение недоступно. Обновите список."))?;
        }
    }
    sqlx::query("INSERT INTO input_settings(owner,voice) VALUES(?,?) ON CONFLICT(owner) DO UPDATE SET voice=excluded.voice")
        .bind(&a.user).bind(choices.to_string()).execute(&app.db).await?;
    ok()
}

pub(super) async fn recording_binding(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
) -> Reply {
    let prefs = selected(&app, &a.user).await?;
    let id = prefs[STT]["id"].as_str().ok_or_else(missing_choice)?;
    Ok(Json(json!({"binding":id})))
}

fn missing_choice() -> Problem {
    conflict("Выберите подключение в настройках голоса.")
}

async fn connect(
    app: &App,
    user: &str,
    kind: &str,
    binding: Option<&str>,
) -> Result<reqwest::RequestBuilder> {
    let prefs = selected(app, user).await?;
    let p = &prefs[kind]["reference"];
    let change = || conflict("Подключение изменилось. Проверьте настройки голоса.");
    if p.is_null() {
        return Err(missing_choice());
    }
    if binding.is_some_and(|id| id != fingerprint(p)) {
        return Err(change());
    }
    let issued = app
        .bridge
        .service(
            Method::POST,
            &format!("/providers/{kind}/token"),
            Some(&json!({"providerAppId":p["appId"],"key":p["key"],
            "installationId":p["installationId"],"implementationId":p["implementationId"]})),
        )
        .await?;
    let provider = &issued["provider"];
    if provider["kind"] != kind || provider["version"] != 1 || provider_ref(provider)? != *p {
        return Err(change());
    }
    let url = endpoint(
        field(provider, "url")?,
        if kind == STT {
            "/transcriptions"
        } else {
            "/speech"
        },
    )?;
    Ok(client(300)?.post(url).bearer_auth(field(&issued, "token")?))
}

#[derive(serde::Deserialize)]
pub(super) struct Capture {
    binding: String,
}

pub(super) fn valid_wav(data: &[u8]) -> bool {
    // The recorder emits uncompressed mono PCM16, 16 kHz, without metadata.
    (46..=RECORDING_LIMIT).contains(&data.len())
        && data.len().is_multiple_of(2)
        && &data[..4] == b"RIFF"
        && data[4..8] == ((data.len() - 8) as u32).to_le_bytes()
        && &data[8..36] == b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0"
        && &data[36..40] == b"data"
        && data[40..44] == ((data.len() - 44) as u32).to_le_bytes()
}

pub(super) async fn transcribe(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(capture): Query<Capture>,
    data: Bytes,
) -> Reply {
    if !valid_wav(&data) {
        return Err(Problem(
            StatusCode::BAD_REQUEST,
            "Запись пуста или повреждена.",
        ));
    }
    let response = connect(&app, &a.user, STT, Some(&capture.binding))
        .await?
        .header(header::CONTENT_TYPE, "audio/wav")
        .body(data)
        .send()
        .await
        .map_err(|_| unavailable())?;
    let reply = json_reply(response).await?;
    let text = reply["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| conflict("Речь не распознана. Попробуйте ещё раз."))?;
    Ok(Json(json!({"text":text})))
}

pub(super) async fn speech(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Json(v): Json<Value>,
) -> Result<Response> {
    let text = v["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 4000)
        .ok_or(Problem(
            StatusCode::BAD_REQUEST,
            "Для озвучивания доступно до 4000 символов.",
        ))?;
    let response = connect(&app, &a.user, TTS, None)
        .await?
        .header(header::ACCEPT, "audio/pcm")
        .json(&json!({"text":text}))
        .send()
        .await
        .map_err(|_| unavailable())?;
    if response.status().is_success()
        && !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| {
                s.replace(' ', "")
                    .eq_ignore_ascii_case("audio/pcm;rate=24000")
            })
    {
        return Err(unavailable());
    }
    let pcm = bounded(response, 600 * 48000).await?;
    if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
        return Err(unavailable());
    }
    Ok(([(header::CONTENT_TYPE, "audio/pcm;rate=24000")], pcm).into_response())
}
