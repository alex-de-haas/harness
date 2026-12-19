use super::*;
use axum::routing::{get, put};
use std::sync::atomic::{AtomicUsize, Ordering};

async fn server(routes: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    base
}

fn reference() -> Value {
    json!({"appId":"fixture.agent","installationId":"provider","key":"default"})
}

#[tokio::test]
async fn workflow_bound_to_owner_admission_and_original_turn() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir.path().join("db")).await.unwrap();
    let owner = Actor {
        user: "alice".into(),
        token: "grant".into(),
    };
    let sid = id();
    let parent = id();
    let area = id();
    let admitted_area = area.clone();
    let viewer = format!("/?chat={parent}");
    let job = id();
    let profile = id();
    let binding = json!({"provider":reference()});
    let agent = json!({"runId":job,"sessionId":sid,"provider":reference()});
    let response_agent = agent.clone();
    let dispatched = Arc::new(AtomicUsize::new(0));
    let calls = dispatched.clone();
    let provider=server(Router::new()
        .route("/capabilities",get(async || Json(json!({"version":2,"capabilities":["workflow.subagents"]}))))
        .route("/sessions/{sid}/runs/{job}",put(async move |headers:HeaderMap,Json(data):Json<Value>| {
            assert_eq!(headers["x-hosty-agent-admission"],"admission");
            assert!(data.get("workflow").is_none());
            calls.fetch_add(1,Ordering::Relaxed);
            Json(json!({"ref":{"id":response_agent["runId"],"provider":reference()},"sessionId":response_agent["sessionId"]}))
        }))).await;
    let signed = agent.clone();
    let core=server(Router::new()
      .route("/api/internal/apps/haas.harness/agent/authorize",post(async move |headers:HeaderMap,Json(data):Json<Value>|{
        assert_eq!(headers["x-hosty-user-token"],"grant");
        if data["operation"]=="runs.start" {
            let flow=&data["ceiling"]["workflow"];
            assert_eq!(flow["sessionId"],data["conversation"]["sessionId"]);
            assert_eq!(flow["sessionId"],admitted_area);
            assert_eq!(data["conversation"]["viewerPath"],viewer);
            assert_eq!(flow["tools"],json!(["subagent_profiles","subagent_spawn","subagent_status"]));
            assert_eq!(flow["policy"]["tools"]["subagent_spawn"]["mode"],"ask");
        }
        Json(json!({"provider":reference(),"baseUrl":provider,"token":"agent-token","expiresAt":"2099-01-01T00:00:00Z",
            "admissionRef":"admission","supportedWorkflowCapabilities":["workflow.subagents"]}))
      }))
      .route("/api/internal/apps/haas.harness/provider/introspect-v2",post(async move|headers:HeaderMap,Json(d):Json<Value>|{
        assert_eq!(headers["authorization"],"Bearer service");
        assert_eq!(d["operation"],"session.workflow");
        assert_eq!(d["bodyHash"].as_str().unwrap().len(),64);
        Json(json!({"agentExecution":signed,"kind":"agent-sessions","key":"default","operation":"session.workflow","hostRole":"host.admin",
            "version":2,"userId":"alice","principalId":"principal","resourceIds":[],
            "callerAppId":APP_ID,"callerInstallation":"fixture-harness"}))
      }))
      .route("/api/auth/apps/revalidate",post(async || Json(json!({"active":true,"userId":"alice","hostRole":"host.admin","appId":APP_ID}))))).await;
    let app = App {
        db: db.clone(),
        output_dir: dir.path().into(),
        core: Arc::new(hosty_app::Client::new(&core, APP_ID, "service").unwrap()),
        bridge: bridge::Bridge::new(&core, "service").unwrap(),
        views: Default::default(),
        public: core,
        credentials: Arc::new(Mutex::new(HashMap::from([(
            "alice".to_owned(),
            "grant".to_owned(),
        )]))),
        launches: Default::default(),
        feeds: Default::default(),
        sidebar: Default::default(),
        wake: Default::default(),
    };
    sqlx::query(
        "INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,'alice','Parent','{}','now')",
    )
    .bind(&parent)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO jobs(id,chat,text,selection,state,context,reason,session_id,binding,command) VALUES(?,?,'parent','{}','running','none','',?,?,'{}')")
        .bind(&job).bind(&parent).bind(&sid).bind(binding.to_string()).execute(&db).await.unwrap();
    sqlx::query("INSERT INTO areas(id,owner,title,updated) VALUES(?,'alice','Current area','now')")
        .bind(&area)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO area_chats(chat,area) VALUES(?,?)")
        .bind(&parent)
        .bind(&area)
        .execute(&db)
        .await
        .unwrap();
    let profile_data = json!({"mcpLaunch":true,"id":profile,"name":"Review","instructions":"private","model":"small","connectionId":"current"});
    for (id, owner, record) in [
        (profile.clone(), "alice", profile_data.clone()),
        (id(), "alice", json!({"mcpLaunch":false,"id":"manual"})),
        (id(), "bob", json!({"mcpLaunch":true,"id":"private"})),
    ] {
        sqlx::query("INSERT INTO profiles(id,owner,data) VALUES(?,?,?)")
            .bind(id)
            .bind(owner)
            .bind(record.to_string())
            .execute(&db)
            .await
            .unwrap();
    }
    let identity =
        providers::fingerprint(&json!(["harness:delegation", APP_ID, "fixture-harness"]));
    let policy = json!({"default":"ask","targets":{"harness:delegation":{"identity":identity,"enabled":true,"rules":{}}}});
    sqlx::query("INSERT INTO mcp_settings VALUES('alice','1',?)")
        .bind(policy.to_string())
        .execute(&db)
        .await
        .unwrap();
    let mut command = json!({"configurationRevision":"1"});
    let provider = app.core.agent(&owner.token, &reference()).unwrap();
    let capabilities = provider.capabilities().await.unwrap();
    prepare(&app, &owner, &parent, &job, &capabilities, &mut command)
        .await
        .ok()
        .unwrap();
    let reply = start_run(&app, &owner, &binding, &provider, &sid, &job, &command)
        .await
        .ok()
        .unwrap();
    assert_eq!(reply["ref"]["id"], job);
    assert_eq!(dispatched.load(Ordering::Relaxed), 1);
    let list = json!({"action":"subagent-profiles","agent":agent,"input":{}});
    let mut headers = HeaderMap::new();
    assert!(
        workflow(&app, &area, &headers, list.to_string().as_bytes())
            .await
            .is_err()
    );
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer hosty_provider.2.proof.signature"),
    );
    assert!(
        workflow(&app, &parent, &headers, list.to_string().as_bytes())
            .await
            .is_err()
    );
    let call =
        async |data: &Value| workflow(&app, &area, &headers, data.to_string().as_bytes()).await;
    let catalog = call(&list).await.ok().unwrap();
    assert_eq!(catalog["profiles"].as_array().unwrap().len(), 1);
    assert!(!catalog.to_string().contains("private"));
    let mut request = json!({"action":"subagent-spawn","agent":agent,"input":{"profileId":profile,
        "requestId":id(),"prompt":"Review this","profileRevision":0}});
    assert!(call(&request).await.is_err());
    request["input"]["profileRevision"] = catalog["profiles"][0]["profileRevision"].clone();
    let receipt = call(&request).await.ok().unwrap();
    assert_eq!(call(&request).await.ok().unwrap(), receipt);
    let child = receipt["childSessionId"].as_str().unwrap();
    let linked: (String, String) = sqlx::query_as(
        "SELECT parent,area FROM chat_links JOIN area_chats ON child=chat WHERE child=?",
    )
    .bind(child)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(linked, (parent.clone(), area.clone()));
    let assignment: String = sqlx::query_scalar("SELECT job FROM delegated_chats WHERE child=?")
        .bind(child)
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(check_assignment(&db, &assignment).await.is_ok());
    let mut status =
        json!({"action":"subagent-status","agent":agent,"input":{"childSessionId":child}});
    assert_eq!(
        call(&status).await.ok().unwrap()["children"][0]["state"],
        "queued"
    );
    let mut child_command = json!({});
    prepare(
        &app,
        &owner,
        child,
        &assignment,
        &capabilities,
        &mut child_command,
    )
    .await
    .ok()
    .unwrap();
    assert_eq!(child_command, json!({}));
    let mut second = request.clone();
    second["input"]["requestId"] = json!(id());
    let second_child = call(&second).await.ok().unwrap();
    let result_id = second_child["childSessionId"].as_str().unwrap();
    sqlx::query("UPDATE jobs SET state='succeeded',snapshot=? WHERE chat=?")
        .bind(json!({"result":{"text":"Review complete"}}).to_string())
        .bind(result_id)
        .execute(&db)
        .await
        .unwrap();
    let mut inspect = status.clone();
    inspect["input"]["childSessionId"] = json!(result_id);
    assert_eq!(
        call(&inspect).await.ok().unwrap()["children"][0]["result"],
        "Review complete"
    );
    let mut source: String = sqlx::query_scalar("SELECT job FROM delegated_chats WHERE child=?")
        .bind(result_id)
        .fetch_one(&db)
        .await
        .unwrap();
    for text in ["Continued review", "Final review"] {
        let next = id();
        sqlx::query(
            "INSERT INTO jobs(id,chat,text,selection,state,context,reason)
            VALUES(?,?,'reply','{}','queued','none','answer')",
        )
        .bind(&next)
        .bind(result_id)
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO decision_replies(job,source,decision,revision,generation,request,response)
            VALUES(?,?,'q','1','g',?,'{}')",
        )
        .bind(&next)
        .bind(&source)
        .bind(id())
        .execute(&db)
        .await
        .unwrap();
        let queued = call(&inspect).await.ok().unwrap();
        assert_eq!(queued["children"][0]["state"], "queued");
        assert!(queued["children"][0]["result"].is_null());
        sqlx::query("UPDATE jobs SET state='running',pending=1,snapshot=? WHERE id=?")
            .bind(json!({"generation":"g","pending":[{"id":"q","revision":"1","delivery":"continue_run"}]}).to_string())
            .bind(&next).execute(&db).await.unwrap();
        let running = call(&inspect).await.ok().unwrap();
        assert_eq!(running["children"][0]["state"], "running");
        assert_eq!(running["children"][0]["needsAttention"], true);
        sqlx::query("UPDATE jobs SET state='succeeded',pending=0,snapshot=? WHERE id=?")
            .bind(json!({"result":{"text":text}}).to_string())
            .bind(&next)
            .execute(&db)
            .await
            .unwrap();
        source = next;
    }
    sqlx::query(
        "INSERT INTO jobs(id,chat,text,selection,state,context,reason,snapshot)
        VALUES(?,?,'unrelated','{}','succeeded','none','',?)",
    )
    .bind(id())
    .bind(result_id)
    .bind(json!({"result":{"text":"Private message"}}).to_string())
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(
        call(&inspect).await.ok().unwrap()["children"][0]["result"],
        "Final review"
    );
    // A settings change before enqueue (e.g. while the user's grant was
    // revalidated) must take effect even if the earlier callback check passed.
    let mut args = request["input"].clone();
    args["parentJob"] = json!(job);
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
    assert!(validate(&mut tx, &parent, &args).await.is_ok());
    sqlx::query("DELETE FROM mcp_settings WHERE owner='alice'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(validate(&mut tx, &parent, &args).await.is_err());
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE profiles SET data='{}' WHERE id=?")
        .bind(&profile)
        .execute(&db)
        .await
        .unwrap();
    assert!(check_assignment(&db, &assignment).await.is_err());
    assert!(check_assignment(&db, &source).await.is_err());
    sqlx::query("DELETE FROM jobs WHERE id=?")
        .bind(&assignment)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO jobs(id,chat,text,selection,state,context,reason,snapshot) VALUES(?,?,'private','{}','succeeded','none','','{}')")
        .bind(id()).bind(child).execute(&db).await.unwrap();
    let cancelled = call(&status).await.ok().unwrap();
    assert_eq!(cancelled["children"][0]["state"], "cancelled");
    assert!(cancelled["children"][0]["result"].is_null());
    status["input"]["childSessionId"] = json!(parent);
    assert!(call(&status).await.is_err());
    let mut stale = list.clone();
    stale["agent"]["runId"] = json!(id());
    assert!(call(&stale).await.is_err());
    sqlx::query("UPDATE mcp_settings SET policy=json_set(policy,'$.targets.harness:delegation.enabled',json('false'))")
        .execute(&db).await.unwrap();
    assert!(call(&list).await.is_err());
    sqlx::query("UPDATE mcp_settings SET policy=?")
        .bind(policy.to_string())
        .execute(&db)
        .await
        .unwrap();
    assert!(call(&list).await.is_ok());
    sqlx::query("UPDATE jobs SET state='stopping' WHERE id=?")
        .bind(&job)
        .execute(&db)
        .await
        .unwrap();
    assert!(call(&list).await.is_err());
}
