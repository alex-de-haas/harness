use super::*;

async fn setup() -> (tempfile::TempDir, App, Caller) {
    let dir = tempfile::tempdir().unwrap();
    let public = "http://127.0.0.1:1";
    let app = App {
        db: crate::database(&dir.path().join("harness.sqlite3"))
            .await
            .unwrap(),
        output_dir: dir.path().to_owned(),
        core: std::sync::Arc::new(
            hosty_app::Client::new(public, crate::APP_ID, "service").unwrap(),
        ),
        bridge: crate::bridge::Bridge::new(public, "service").unwrap(),
        views: Default::default(),
        public: public.to_owned(),
        credentials: Default::default(),
        launches: Default::default(),
        feeds: Default::default(),
        sidebar: Default::default(),
        wake: Default::default(),
    };
    sqlx::raw_sql(r#"INSERT INTO chats(id,owner,title,selection,updated) VALUES
         ('other','bob','Foreign','{}','now'),('a','alice','Проверка','{}','now'),('b','alice','Empty','{}','now');
         INSERT INTO jobs(id,chat,session_id,selection,text,state,reason,context,command) VALUES
         ('private','other','s1','{}','Word private','succeeded','','none','{}'),
         ('job','a','s2','{}','Word user','succeeded','','none','{"secret":true}'),
         ('queued','a',NULL,'{}','Word pending','queued','','none',NULL);
         INSERT INTO input_files(id,owner,job,name,mime,digest,data) VALUES ('doc','alice','job','info.txt','text/plain','hash',x'3132');
         INSERT INTO outputs(job,id,storage_key,kind,state,name,mime,size,digest) VALUES ('job','pic','hiddenpath','image','ready','result.png','image/png',24,'digest');
         UPDATE jobs SET snapshot='{"stopConfirmed":true,"messages":[{"role":"assistant","id":"a","text":"Word Straße"}],
           "tools":[{"id":"call","name":"read","state":"succeeded","durationMs":5,"input":"secret"}],
           "result":{"text":"Word Straße","usage":{"inputTokens":12,"outputTokens":5}}}' WHERE id='job';"#)
        .execute(&app.db).await.unwrap();
    let caller = Caller {
        user: "alice".to_owned(),
        actor: json!({"principalId":"principal","resourceIds":[]}),
        provider: json!({"appId":crate::APP_ID,"installationId":"harness","key":"default"}),
        token: String::new(),
        check: Value::Null,
    };
    (dir, app, caller)
}

#[tokio::test]
async fn migration_preserves_observation_times_and_stable_revisions() {
    let (_dir, app, _caller) = setup().await;
    sqlx::raw_sql(r#"UPDATE jobs SET snapshot='{"firstObservedAt":"2025-02-01T10:00:00Z","observedAt":"2025-02-01T10:02:00Z"}'
        WHERE id='job'; DELETE FROM history_jobs; DELETE FROM history_chats;"#).execute(&app.db).await.unwrap();
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(&app.db)
        .await
        .unwrap();
    let stamp = sqlx::query_as::<_, (String, String)>(
        "SELECT created,updated FROM history_jobs WHERE job='job'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(
        stamp,
        (
            "2025-02-01T10:00:00.000Z".into(),
            "2025-02-01T10:02:00.000Z".into()
        )
    );
    sqlx::query("UPDATE jobs SET text='revised' WHERE id='job'")
        .execute(&app.db)
        .await
        .unwrap();
    let revision = "SELECT revision FROM history_jobs WHERE job='job'";
    let changed: i64 = sqlx::query_scalar(revision)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(changed > 1);
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(revision)
            .fetch_one(&app.db)
            .await
            .unwrap(),
        changed
    );
}

#[tokio::test]
async fn ready_files_keep_their_chat_position_in_external_history() {
    let (_dir, app, mut caller) = setup().await;
    let order = json!({"tool:\"call\"":1,"output:pic":2,"message:\"a\"":3});
    sqlx::query("UPDATE jobs SET snapshot=json_set(snapshot,'$.timeline',json(?)) WHERE id='job'")
        .bind(order.to_string())
        .execute(&app.db)
        .await
        .unwrap();
    let input = json!({"conversation":{"provider":caller.provider,"id":"a"}});
    caller.actor["resourceIds"] = json!(["a"]);
    let page = dispatch(&app, &caller, "entries.query", &input)
        .await
        .unwrap();
    let entries = &page["entries"];
    assert_eq!(entries[2]["data"]["kind"], "tool_result");
    assert_eq!(entries[3]["ref"]["id"], "job:output:pic");
    assert_eq!(entries[4]["data"]["kind"], "message");
}

#[tokio::test]
async fn read_projects_only_public_fields_and_invalidates_changed_revisions() {
    let (_dir, app, mut caller) = setup().await;
    let input = json!({"conversation":{"provider":caller.provider,"id":"a"}});
    caller.actor["resourceIds"] = json!(["a"]);
    let page = dispatch(&app, &caller, "entries.query", &input)
        .await
        .unwrap();
    current(&app, &caller, "entries.query", &page)
        .await
        .unwrap();
    let wire = page.to_string();
    for denied in ["secret", "private", "hiddenpath", "Word pending"] {
        assert!(!wire.contains(denied))
    }
    assert_eq!(wire.matches("Word Straße").count(), 1);
    let entries = page["entries"].as_array().unwrap();
    assert_eq!(
        entries[0]["data"]["parts"][1],
        attachment("doc", "info.txt", "text/plain", 2)
    );
    assert_eq!(entries[1]["ref"]["id"], "job:output:pic");
    assert_eq!(
        entries[1]["data"]["parts"][0],
        attachment("pic", "result.png", "image/png", 24)
    );
    assert_eq!(entries[2]["data"]["disclosure"], "redacted");
    assert_eq!(entries[3]["data"]["outcome"], "completed");
    assert_eq!(entries[5]["data"]["inputTokens"], 12);
    let get = json!({"entry":entries[0]["ref"],"expectedRevision":entries[0]["revision"]});
    caller.actor["resourceIds"] = json!(["a", "job"]);
    assert_eq!(
        dispatch(&app, &caller, "entries.get", &get).await.unwrap(),
        entries[0]
    );
    sqlx::query("UPDATE jobs SET text='revised' WHERE id='job'")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        dispatch(&app, &caller, "entries.get", &get)
            .await
            .unwrap_err()
            .1,
        "revision_conflict"
    );
    assert!(
        current(&app, &caller, "entries.query", &page)
            .await
            .is_err()
    );
    caller.user = "bob".into();
    assert_eq!(
        dispatch(&app, &caller, "entries.get", &get)
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn search_and_enumeration_cursors_bind_the_caller_filters_and_snapshot() {
    let (_dir, app, mut caller) = setup().await;
    for (op, key) in [
        ("search", "hits"),
        ("conversations.query", "conversations"),
        ("entries.query", "entries"),
    ] {
        let mut input = json!({"limit":1});
        if op == "entries.query" {
            input["conversation"] = json!({"provider":caller.provider,"id":"a"});
            input["kinds"] = json!(["message"]);
            caller.actor["resourceIds"] = json!(["a"]);
        } else {
            input["provider"] = caller.provider.clone();
            if op == "search" {
                input["q"] = json!("ＷＯＲＤ")
            }
        }
        let first = dispatch(&app, &caller, op, &input).await.unwrap();
        current(&app, &caller, op, &first).await.unwrap();
        assert_eq!(first[key].as_array().unwrap().len(), 1);
        assert!(first["nextCursor"].is_string());
        input["cursor"] = first["nextCursor"].clone();
        let second = dispatch(&app, &caller, op, &input).await.unwrap();
        assert_eq!(second["snapshotId"], first["snapshotId"]);
        assert_ne!(second[key], first[key]);
        assert_eq!(second[key].as_array().unwrap().len(), 1);
        assert!(!second.to_string().contains("private"));
        caller.actor["principalId"] = json!("other");
        assert_eq!(
            dispatch(&app, &caller, op, &input).await.unwrap_err().1,
            "cursor_expired"
        );
        caller.actor["principalId"] = json!("principal");
        input["limit"] = json!(2);
        assert_eq!(
            dispatch(&app, &caller, op, &input).await.unwrap_err().1,
            "cursor_expired"
        );
    }
}
