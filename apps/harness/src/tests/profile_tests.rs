//! Run the signed workflow through the same HTTP router and SQLite database as UI edits.
use super::*;

const TOKEN: &str = "hosty_provider.2.chat";
const TARGET: &str = "harness:profiles";

struct Turn {
    f: Fixture,
    path: String,
    agent: Value,
    connection: Value,
    policy: Value,
}

impl Turn {
    async fn new() -> Self {
        let job = id();
        let session = id();
        let agent = json!({"runId":job,"sessionId":session,"provider":provider_ref()});
        let signed = agent.clone();
        let f = Fixture::with_routes(Router::new()
            .route("/api/internal/apps/haas.harness/mcp/sources", get(async || Json(json!({"sources":[]}))))
            .route("/api/internal/apps/haas.harness/provider/introspect-v2",post(
                async move |Json(check):Json<Value>| {
                    assert_eq!(check["token"],TOKEN);
                    let resources = if check["operation"] == "sessions.start" {json!([id()])} else {json!([])};
                    Json(json!({"version":2,"hostRole":"host.admin","userId":"alice","principalId":"principal",
                        "kind":"agent-sessions","key":"default","operation":check["operation"],"resourceIds":resources,
                        "agentExecution":signed,"callerAppId":APP_ID,"callerInstallation":"fixture-harness"}))
                }))).await;
        let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
        let identity = &catalog["targets"]
            .as_array()
            .expect("targets")
            .iter()
            .find(|t| t["id"] == TARGET)
            .expect("profile workflow")["identity"];
        let delegation =
            providers::fingerprint(&json!(["harness:delegation", APP_ID, "fixture-harness"]));
        let policy = json!({"default":"ask","targets":{
            (TARGET):{"enabled":true,"identity":identity,"rules":{}},
            "harness:delegation":{"enabled":true,"identity":delegation,"rules":{}}
        }});
        put(&f, "/api/mcp", &json!({"revision":"","policy":policy})).await;
        let options = f.get("/api/connections", "owner", StatusCode::OK).await;
        let connection = options["connections"][0]["id"].clone();
        let chat = id();
        let selection =
            json!({"connectionId":connection,"model":"model","effort":"low"}).to_string();
        sqlx::query("INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,'alice','Parent',?,'now')")
            .bind(&chat).bind(&selection).execute(&f.app.db).await.expect("parent chat");
        sqlx::query("INSERT INTO jobs(id,chat,text,selection,state,context,reason,session_id,binding,command)
            VALUES(?,?,'test',?,'running','none','',?,?,'{}')")
            .bind(&job).bind(&chat).bind(selection).bind(session).bind(json!({"provider":provider_ref()}).to_string())
            .execute(&f.app.db).await.expect("active operator job");
        let actor = auth::Actor {
            user: "alice".into(),
            token: "owner".into(),
        };
        let mut command = json!({});
        delegation::prepare(
            &f.app,
            &actor,
            &chat,
            &job,
            &json!({"capabilities":["workflow.profile-management","workflow.subagents"]}),
            &mut command,
        )
        .await
        .expect("admit conversation tools");
        assert!(context_text(&command, "profile-management").contains("profile_edit"));
        Self {
            f,
            path: format!("/api/agent-sessions/v1/sessions/{chat}/workflow"),
            agent,
            connection,
            policy,
        }
    }

    async fn call(&self, action: &str, input: Value, status: StatusCode) -> Value {
        self.f
            .post(
                &self.path,
                TOKEN,
                &json!({"action":action,"agent":self.agent,"input":input}),
                status,
            )
            .await
    }

    async fn list(&self) -> Value {
        self.call("profile-list", json!({}), StatusCode::OK).await
    }

    async fn save_profile(&self, user: &str, access: Value) -> Value {
        let mut profile = json!({
            "name":"Review", "description":"Original", "instructions":"Write tests",
            "connectionId":self.connection, "model":"model", "effort":"low"
        });
        profile["mcpLaunch"] = access["mcpLaunch"].clone();
        profile["mcpEdit"] = access["mcpEdit"].clone();
        self.f
            .post("/api/profiles", user, &profile, StatusCode::OK)
            .await["id"]
            .clone()
    }

    async fn edit(
        &self,
        id: &Value,
        revision: &Value,
        changes: Value,
        status: StatusCode,
    ) -> Value {
        self.call(
            "profile-edit",
            json!({"profileId":id,"expectedRevision":revision,"changes":changes}),
            status,
        )
        .await
    }
}

async fn put(f: &Fixture, path: &str, data: &Value) {
    put_status(f, path, data, StatusCode::OK).await;
}

async fn put_status(f: &Fixture, path: &str, data: &Value, status: StatusCode) {
    let request = Request::put(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer owner")
        .header("X-Harness-Request", "1")
        .body(Body::from(data.to_string()))
        .expect("UI request");
    f.send(request, status).await;
}

#[tokio::test]
async fn only_the_owner_ui_can_enable_a_created_profile_for_launch() {
    let turn = Turn::new().await;
    let before = turn.list().await;
    let skills = turn.call("skill-list", json!({}), StatusCode::OK).await;
    let skill = &skills["skills"][0]["id"];
    let draft = json!({"expectedRevision":before["directoryRevision"],"profile":{
        "name":" Developer ", "description":"Testing", "instructions":"Write tests",
        "model":"reviewer","reasoningEffort":"high","skillIds":[skill]
    }});
    let result = turn
        .call("profile-create", draft.clone(), StatusCode::OK)
        .await;
    let mut profile = result["profile"].clone();
    assert_eq!(
        profile,
        json!({"id":profile["id"], "name":"Developer","description":"Testing",
        "connectionId":turn.connection,"model":"reviewer","effort":"high","instructions":"Write tests",
        "skillIds":[skill],"mcpLaunch":false})
    );
    let private = turn.list().await;
    assert_eq!(private["profiles"], json!([]));
    assert_eq!(private["directoryRevision"], result["directoryRevision"]);
    turn.call("profile-create", draft, StatusCode::CONFLICT)
        .await;
    turn.call(
        "profile-list",
        json!({"profileId":profile["id"]}),
        StatusCode::NOT_FOUND,
    )
    .await;
    let f = &turn.f;
    let revision = delegation::revision(&profile.to_string());
    let mut listed = profile.clone();
    listed["revision"] = json!(revision);
    assert_eq!(
        f.get("/api/profiles", "owner", StatusCode::OK).await["profiles"],
        json!([listed])
    );
    assert_eq!(
        f.get("/api/profiles", "other", StatusCode::OK).await["profiles"],
        json!([])
    );
    let launch = json!({"profileId":profile["id"],"profileRevision":revision,"requestId":id(),"prompt":"Review"});
    turn.call("subagent-spawn", launch.clone(), StatusCode::CONFLICT)
        .await;
    let mut external = launch;
    external["provider"] =
        json!({"appId":APP_ID,"installationId":"fixture-harness","key":"default"});
    f.post(
        "/api/agent-sessions/v1/sessions/start",
        TOKEN,
        &external,
        StatusCode::FORBIDDEN,
    )
    .await;
    profile["mcpLaunch"] = json!(true);
    let path = format!(
        "/api/profiles/{}",
        profile["id"].as_str().expect("saved id")
    );
    f.post("/api/profiles", TOKEN, &profile, StatusCode::UNAUTHORIZED)
        .await;
    put(f, &path, &profile).await;
    let after = turn.list().await;
    assert_ne!(after["directoryRevision"], private["directoryRevision"]);
    assert_eq!(after["profiles"][0]["id"], profile["id"]);
    assert!(!after.to_string().contains("Write tests"));
    assert_eq!(
        turn.call("subagent-profiles", json!({}), StatusCode::OK)
            .await["profiles"][0]["profileId"],
        profile["id"]
    );
}

#[tokio::test]
async fn creation_rejects_consent_overrides_invalid_choices_and_revoked_access() {
    let mut turn = Turn::new().await;
    let revision = &turn.list().await["directoryRevision"];
    let request = json!({"expectedRevision":revision,"profile":{"name":"Review"}});
    for field in [
        "mcpLaunch",
        "mcpEdit",
        "mcp_launch",
        "owner",
        "id",
        "profileId",
    ] {
        let mut input = request.clone();
        input["profile"][field] = json!(true);
        turn.call("profile-create", input, StatusCode::BAD_REQUEST)
            .await;
    }
    let mut root = request.clone();
    root["mcpLaunch"] = json!(true);
    turn.call("profile-create", root, StatusCode::BAD_REQUEST)
        .await;
    for (field, value, status) in [
        ("model", json!("unknown"), StatusCode::CONFLICT),
        (
            "reasoningEffort",
            json!("unsupported"),
            StatusCode::CONFLICT,
        ),
        ("skillIds", json!(["b".repeat(64)]), StatusCode::CONFLICT),
        ("connectionId", json!("b".repeat(64)), StatusCode::FORBIDDEN),
        ("name", json!(" "), StatusCode::BAD_REQUEST),
    ] {
        let mut input = request.clone();
        input["profile"]["model"] = json!("model");
        input["profile"][field] = value;
        turn.call("profile-create", input, status).await;
    }
    assert_eq!(turn.list().await["directoryRevision"], *revision);
    let saved = turn
        .call("profile-create", request.clone(), StatusCode::OK)
        .await;
    assert_eq!(saved["profile"]["model"], "model");
    assert_eq!(saved["profile"]["effort"], "low");
    let policy = turn.f.get("/api/mcp", "owner", StatusCode::OK).await;
    turn.policy["targets"][TARGET]["enabled"] = json!(false);
    put(
        &turn.f,
        "/api/mcp",
        &json!({"revision":policy["revision"],"policy":turn.policy}),
    )
    .await;
    turn.call("profile-create", request, StatusCode::FORBIDDEN)
        .await;
    turn.call("profile-list", json!({}), StatusCode::FORBIDDEN)
        .await;
}

#[tokio::test]
async fn a_concurrent_create_consumes_the_revision_once_and_cannot_edit_the_winner() {
    let turn = Turn::new().await;
    let draft = json!({"expectedRevision":turn.list().await["directoryRevision"],"profile":{"name":"Reviewer"}});
    let body = json!({"action":"profile-create","agent":turn.agent,"input":draft}).to_string();
    let attempt = || {
        let req = Request::post(&turn.path)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.clone()))
            .expect("workflow request");
        turn.f.api.clone().oneshot(req)
    };
    let (a, b) = tokio::join!(attempt(), attempt());
    let mut statuses = [
        a.expect("first response").status(),
        b.expect("second response").status(),
    ];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let saved = turn.f.get("/api/profiles", "owner", StatusCode::OK).await;
    assert_eq!(
        saved["profiles"].as_array().expect("owner profiles").len(),
        1
    );
    let edit = json!({"expectedRevision":turn.list().await["directoryRevision"],
        "profileId":saved["profiles"][0]["id"],"changes":{"mcpLaunch":true}});
    turn.call("profile-edit", edit, StatusCode::BAD_REQUEST)
        .await;
    assert_eq!(
        turn.f.get("/api/profiles", "owner", StatusCode::OK).await,
        saved
    );
}

#[tokio::test]
async fn edits_preserve_omitted_fields_and_require_new_launch_consent() {
    let turn = Turn::new().await;
    let id = turn
        .save_profile("owner", json!({"mcpEdit":true,"mcpLaunch":true}))
        .await;
    let before = turn.list().await;
    assert_eq!(before["profiles"][0]["editable"], true);
    assert!(!before.to_string().contains("Write tests"));
    let select = json!({"profileId":id});
    let detail = turn
        .call("profile-list", select.clone(), StatusCode::OK)
        .await;
    assert_eq!(detail["profile"]["instructions"], "Write tests");
    assert_eq!(detail["profile"]["reasoningEffort"], "low");
    assert!(detail["profile"]["connectionId"].is_null());
    let skill = &turn.call("skill-list", json!({}), StatusCode::OK).await["skills"][0]["id"];
    let patch = json!({"name":" Reviewer ", "instructions":"Review tests", "skillIds":[skill]});
    let edited = turn
        .edit(&id, &detail["directoryRevision"], patch, StatusCode::OK)
        .await;
    assert_ne!(edited["directoryRevision"], before["directoryRevision"]);
    assert_ne!(edited["profile"]["revision"], detail["profile"]["revision"]);
    assert_eq!(
        edited,
        turn.call("profile-list", select, StatusCode::OK).await
    );
    assert_eq!(
        turn.call("subagent-profiles", json!({}), StatusCode::OK)
            .await["profiles"],
        json!([])
    );
    let saved = turn.f.get("/api/profiles", "owner", StatusCode::OK).await;
    assert_eq!(
        saved["profiles"],
        json!([{
            "id":id, "name":"Reviewer", "description":"Original", "instructions":"Review tests",
            "connectionId":turn.connection, "model":"model", "effort":"low", "skillIds":[skill],
            "mcpEdit":true, "mcpLaunch":false, "revision":edited["profile"]["revision"]
        }])
    );
    turn.edit(
        &id,
        &before["directoryRevision"],
        json!({"name":"Stale"}),
        StatusCode::CONFLICT,
    )
    .await;
    let patch =
        json!({"description":"", "model":"reviewer", "reasoningEffort":null, "skillIds":[]});
    let cleared = turn
        .edit(&id, &edited["directoryRevision"], patch, StatusCode::OK)
        .await;
    assert_eq!(cleared["profile"]["name"], "Reviewer");
    assert_eq!(cleared["profile"]["description"], "");
    assert_eq!(cleared["profile"]["model"], "reviewer");
    assert_eq!(cleared["profile"]["reasoningEffort"], Value::Null);
    assert_eq!(cleared["profile"]["skillIds"], json!([]));
}

#[tokio::test]
async fn stale_settings_cannot_overwrite_an_agent_edit_or_restore_launch() {
    let turn = Turn::new().await;
    let id = turn
        .save_profile("owner", json!({"mcpEdit":true,"mcpLaunch":true}))
        .await;
    let path = format!("/api/profiles/{}", id.as_str().expect("profile id"));
    let mut draft =
        turn.f.get("/api/profiles", "owner", StatusCode::OK).await["profiles"][0].take();
    draft["expectedRevision"] = draft["revision"].take();
    draft["name"] = json!("Renamed");
    let edit = turn
        .edit(
            &id,
            &turn.list().await["directoryRevision"],
            json!({"instructions":"New"}),
            StatusCode::OK,
        )
        .await;
    put_status(&turn.f, &path, &draft, StatusCode::CONFLICT).await;
    let mut latest =
        turn.f.get("/api/profiles", "owner", StatusCode::OK).await["profiles"][0].take();
    assert_eq!(latest["instructions"], "New");
    assert_eq!(latest["mcpLaunch"], false);
    assert_eq!(latest["revision"], edit["profile"]["revision"]);
    latest["expectedRevision"] = latest["revision"].take();
    latest["name"] = json!("Renamed");
    put(&turn.f, &path, &latest).await;
    assert_eq!(turn.list().await["profiles"][0]["name"], "Renamed");
}

#[tokio::test]
async fn edit_permission_is_owner_only_and_independent_of_launch() {
    let turn = Turn::new().await;
    let other = turn.save_profile("other", json!({"mcpEdit":true})).await;
    let private = turn.save_profile("owner", json!({})).await;
    let launch = turn.save_profile("owner", json!({"mcpLaunch":true})).await;
    let editable = turn.save_profile("owner", json!({"mcpEdit":true})).await;
    let before = turn.list().await;
    let revision = &before["directoryRevision"];
    assert_eq!(before["profiles"].as_array().expect("summaries").len(), 2);
    let summary = turn
        .call("profile-list", json!({"profileId":launch}), StatusCode::OK)
        .await;
    assert_eq!(summary["profile"]["editable"], false);
    assert!(!summary.to_string().contains("Write tests"));
    for id in [&other, &private, &launch] {
        turn.edit(
            id,
            revision,
            json!({"name":"Denied"}),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    let mut profile =
        turn.f.get("/api/profiles", "owner", StatusCode::OK).await["profiles"][2].take();
    profile["mcpEdit"] = json!(false);
    put(
        &turn.f,
        &format!("/api/profiles/{}", editable.as_str().expect("profile id")),
        &profile,
    )
    .await;
    turn.edit(
        &editable,
        revision,
        json!({"name":"Stale"}),
        StatusCode::CONFLICT,
    )
    .await;
    turn.edit(
        &editable,
        &turn.list().await["directoryRevision"],
        json!({"name":"Denied"}),
        StatusCode::NOT_FOUND,
    )
    .await;
}

#[tokio::test]
async fn invalid_edits_and_revoked_tool_cannot_mutate_the_directory() {
    let mut turn = Turn::new().await;
    let id = turn.save_profile("owner", json!({"mcpEdit":true})).await;
    let before = turn.list().await;
    let revision = &before["directoryRevision"];
    for changes in [
        json!({}),
        json!({"mcpLaunch":true}),
        json!({"mcpEdit":false}),
        json!({"owner":"bob"}),
        json!({"id":"different"}),
        json!({"effort":"high"}),
        json!({"instructions":null}),
        json!({"name":" "}),
        json!({"name":"x".repeat(101)}),
        json!({"instructions":"x".repeat(8001)}),
    ] {
        turn.edit(&id, revision, changes, StatusCode::BAD_REQUEST)
            .await;
    }
    for changes in [
        json!({"skillIds":["b".repeat(64)]}),
        json!({"model":"missing"}),
        json!({"reasoningEffort":"unsupported"}),
    ] {
        turn.edit(&id, revision, changes, StatusCode::CONFLICT)
            .await;
    }
    turn.edit(
        &id,
        revision,
        json!({"connectionId":"unknown","model":"model"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let policy = turn.f.get("/api/mcp", "owner", StatusCode::OK).await;
    turn.policy["targets"][TARGET]["rules"]["profile_edit"] =
        json!({"mode":"disabled","definition":"0".repeat(64)});
    put(
        &turn.f,
        "/api/mcp",
        &json!({"revision":policy["revision"],"policy":turn.policy}),
    )
    .await;
    turn.edit(
        &id,
        revision,
        json!({"name":"Denied"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(turn.list().await, before);
}

#[tokio::test]
async fn profile_options_require_a_direct_grant_even_when_creation_is_enabled() {
    let turn = Turn::new().await;
    let input = json!({"connectionId":turn.connection});
    assert_eq!(
        turn.call("profile-options", json!({}), StatusCode::OK)
            .await["connections"],
        json!([])
    );
    turn.call("profile-options", input.clone(), StatusCode::NOT_FOUND)
        .await;
    put(
        &turn.f,
        "/api/settings/mcp-connections",
        &json!({"connectionId":turn.connection,"enabled":true}),
    )
    .await;
    let choices = turn
        .call("profile-options", json!({}), StatusCode::OK)
        .await;
    assert_eq!(choices["connections"][0]["id"], turn.connection);
    let details = turn.call("profile-options", input, StatusCode::OK).await;
    assert_eq!(details["models"][0]["efforts"], json!(["low", "high"]));
}
