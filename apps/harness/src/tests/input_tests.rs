use super::*;
use crate::auth::Actor;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

async fn put_settings(f: &Fixture, path: &str, body: Value, status: StatusCode) {
    f.send(
        Request::put(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::from(body.to_string()))
            .unwrap(),
        status,
    )
    .await;
}

#[tokio::test]
async fn shortcuts_are_private_and_reject_duplicate_aliases() {
    let f = Fixture::new().await;
    let path = "/api/inputs/prompts";
    let p = json!({"name":"review","text":"Review this PR"});
    let data = json!({"prompts":[p]});
    put_settings(&f, path, data.clone(), StatusCode::OK).await;
    put_settings(&f, path, json!({"prompts":[p,p]}), StatusCode::BAD_REQUEST).await;
    assert_eq!(f.get(path, "owner", StatusCode::OK).await, data);
    assert_eq!(
        f.get(path, "other", StatusCode::OK).await["prompts"],
        json!([])
    );
}

#[tokio::test]
async fn inputs_bound_once_and_uploaded_under_actor_authority() {
    let mut f = Fixture::new().await;
    let provider = serve_local(Router::new().route("/attachments/{file}/chunks/{index}",
        put(async |Param((file,idx)): Param<(String,usize)>, headers: HeaderMap, Json(v): Json<Value>| {
            assert_eq!(headers[header::AUTHORIZATION],"Bearer operation");
            assert!(!headers.contains_key("x-hosty-user-token"));
            let count = v["count"].as_u64().unwrap() as usize;
            assert_eq!(count,5);
            let bytes = STANDARD.decode(v["data"].as_str().unwrap()).unwrap();
            assert_eq!(bytes.len(), if idx == 4 {1} else {512*1024});
            let reference = json!({"id":file,"name":"shot.png","owner":provider_ref(),"mediaType":"image/png",
                "sizeBytes":v["sizeBytes"],"digest":v["digest"]});
            Json(json!({"attachment":(idx+1==count).then_some(reference)}))
        }))).await;
    f.app.bridge =
        bridge::Bridge::new(&serve_local(core_routes(provider)).await, "service").unwrap();
    let bytes = vec![44u8; 2 * 1024 * 1024 + 1];
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let uploaded = f
        .send(
            Request::post("/api/inputs/files?name=shot.png")
                .header(header::AUTHORIZATION, "Bearer owner")
                .header("X-Harness-Request", "1")
                .header(header::CONTENT_TYPE, "image/png")
                .body(Body::from(bytes))
                .unwrap(),
            StatusCode::OK,
        )
        .await;
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let input = json!({"requestId":id(),"connectionId":catalog["connections"][0]["id"],"model":"model",
        "effort":"high","text":"Review","appIds":["shell"],"fileIds":[uploaded["id"]]});
    f.post("/api/chats", "other", &input, StatusCode::CONFLICT)
        .await;
    let sent = f.post("/api/chats", "owner", &input, StatusCode::OK).await;
    assert_eq!(
        f.post("/api/chats", "owner", &input, StatusCode::OK).await,
        sent
    );
    let mut duplicate = input.clone();
    duplicate["requestId"] = id().into();
    f.post("/api/chats", "owner", &duplicate, StatusCode::CONFLICT)
        .await;
    let job: String = sqlx::query_scalar("SELECT id FROM jobs")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET state='starting' WHERE id=?")
        .bind(&job)
        .execute(&f.app.db)
        .await
        .unwrap();
    let chat = sent["id"].as_str().unwrap();
    let history = f
        .get(&format!("/api/chats/{chat}"), "owner", StatusCode::OK)
        .await;
    assert_eq!(history["messages"][0]["files"][0], uploaded);
    let path = format!(
        "/api/chats/{chat}/inputs/{job}/{}",
        uploaded["id"].as_str().unwrap()
    );
    f.get(&path, "other", StatusCode::NOT_FOUND).await;
    let response = f
        .api
        .clone()
        .oneshot(
            Request::get(&path)
                .header(header::AUTHORIZATION, "Bearer owner")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment"
    );
    let received = to_bytes(response.into_body(), 3 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(&received)), digest);
    let actor = Actor {
        user: "alice".into(),
        token: "owner".into(),
    };
    let mut command = json!({"input":{"text":"Review"},"context":[{"id":"prior","text":"keep"}]});
    assert!(
        inputs::prepare(&f.app, &actor, &job, &provider_ref(), &mut command)
            .await
            .is_ok()
    );
    assert_eq!(command["input"]["attachments"][0]["digest"], digest);
    assert_eq!(command["context"][0]["id"], "prior");
    assert!(
        command["context"][1]["text"]
            .as_str()
            .unwrap()
            .contains("shell")
    );
    sqlx::query("DELETE FROM chats")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM input_files")
            .fetch_one(&f.app.db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn voice_is_opt_in_and_bound_to_the_selected_implementation() {
    let mut f = Fixture::new().await;
    let speech = serve_local(
        Router::new()
            .route(
                "/transcriptions",
                post(async |headers: HeaderMap, data: Bytes| {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer speech-operation");
                    assert_eq!(headers[header::CONTENT_TYPE], "audio/wav");
                    assert!(!headers.contains_key("x-hosty-user-token"));
                    assert_eq!(data.len(), 46);
                    Json(json!({"text":"пример"}))
                }),
            )
            .route(
                "/speech",
                post(async |headers: HeaderMap, Json(v): Json<Value>| {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer speech-operation");
                    assert_eq!(v, json!({"text":"hello"}));
                    (
                        [(header::CONTENT_TYPE, "audio/pcm;rate=24000")],
                        vec![2u8, 3],
                    )
                }),
            ),
    )
    .await;
    let options = json!({"appId":"fixture.voice","installationId":"inst","version":1,"key":"default",
        "displayName":"Voice","available":true,"implementationId":"speech","implementationName":"Personal","url":speech});
    let token_ref = options.clone();
    let service = serve_local(
        Router::new()
            .route(
                "/api/internal/apps/haas.harness/providers/{kind}",
                get(async move |Param(kind): Param<String>| {
                    let mut item = options.clone();
                    item["kind"] = kind.into();
                    Json(json!({"providers":[item]}))
                }),
            )
            .route(
                "/api/internal/apps/haas.harness/providers/{kind}/token",
                post(
                    async move |Param(kind): Param<String>, Json(v): Json<Value>| {
                        assert_eq!(v["implementationId"], "speech");
                        assert_eq!(v["installationId"], "inst");
                        let mut item = token_ref.clone();
                        item["kind"] = kind.into();
                        Json(json!({"provider":item,"token":"speech-operation"}))
                    },
                ),
            ),
    )
    .await;
    f.app.bridge = bridge::Bridge::new(&service, "service").unwrap();
    f.api = router(f.app.clone(), f._dir.path().join("dist"));
    f.get("/api/inputs/transcribe", "owner", StatusCode::CONFLICT)
        .await;
    let voice = f.get("/api/inputs/voice", "owner", StatusCode::OK).await;
    assert!(!voice.to_string().contains("http://"));
    let stt = &voice["speech-to-text"]["options"][0]["id"];
    put_settings(
        &f,
        "/api/inputs/voice",
        json!({"speech-to-text":stt,
        "text-to-speech":voice["text-to-speech"]["options"][0]["id"]}),
        StatusCode::OK,
    )
    .await;
    f.get("/api/inputs/transcribe", "other", StatusCode::CONFLICT)
        .await;
    let capture = f
        .get("/api/inputs/transcribe", "owner", StatusCode::OK)
        .await;
    assert_eq!(capture["binding"], *stt);
    let wav = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x02\0\0\0\x01\x01".to_vec();
    let path = format!("/api/inputs/transcribe?binding={}", stt.as_str().unwrap());
    let request = |path: &str| {
        Request::post(path)
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .header(header::CONTENT_TYPE, "audio/wav")
            .body(Body::from(wav.clone()))
            .unwrap()
    };
    f.send(
        request("/api/inputs/transcribe?binding=other"),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        f.send(request(&path), StatusCode::OK).await["text"],
        "пример"
    );
    let r = f
        .api
        .clone()
        .oneshot(
            Request::post("/api/inputs/speech")
                .header(header::AUTHORIZATION, "Bearer owner")
                .header("X-Harness-Request", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"text":"hello"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(&to_bytes(r.into_body(), 4096).await.unwrap()[..], &[2u8, 3]);
}
