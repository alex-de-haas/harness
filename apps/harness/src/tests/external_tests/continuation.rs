//! A new Core run may resume one existing native session. Exercise that
//! distinction at the wire boundary and in the recorded provider commands.
use super::*;
use crate::api::DEFAULT_INSTRUCTIONS_PRE_017 as PRE_017;

fn reference(session: &str) -> Value {
    json!({"provider":{"appId":APP_ID,"installationId":"fixture-harness","key":"default"},"id":session})
}

// Bind the exact request body to its Core resources, including retries.
async fn scope(grants: &Grants, input: &Value, ids: Value) {
    grants
        .resources
        .lock()
        .await
        .insert(providers::fingerprint(input), ids);
}

async fn session(f: &Fixture, grants: &Grants, native: &str) -> Value {
    let query = json!({"nativeSession":reference(native)});
    scope(grants, &query, json!([native])).await;
    external(
        f,
        "/api/agent-sessions/v1/sessions/get",
        &query,
        StatusCode::OK,
    )
    .await
}

async fn opened(profile: bool) -> (Fixture, Arc<Grants>, Value) {
    let (mut f, grants, start) = if profile {
        prepare().await
    } else {
        direct::setup().await
    };
    let receipt = external(&f, LAUNCH, &start, StatusCode::OK).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "succeeded").await;
    wait_release(&f, &grants).await;
    restart(&mut f, worker).await;
    (f, grants, start)
}

fn continuation(current: &Value) -> Value {
    json!({"provider":current["ref"]["provider"],"requestId":id(),"prompt":"Continue reviewing",
        "continuation":{"sessionId":current["ref"]["id"],"expectedRevision":current["revision"]}})
}

async fn submit(
    f: &Fixture,
    grants: &Grants,
    body: &Value,
    run: &str,
    status: StatusCode,
) -> Value {
    let native = &body["continuation"]["sessionId"];
    scope(grants, body, json!([run, native])).await;
    let response = external(f, LAUNCH, body, status).await;
    if status == StatusCode::OK {
        assert_eq!(
            response,
            json!({"conversation":reference(OPENING),"run":reference(run)})
        );
        scope(grants, &json!({"run":response["run"]}), json!([run])).await;
    }
    response
}

#[tokio::test]
async fn repeated_continuations_resume_the_original_profile_or_direct_session_after_restart() {
    for profile in [true, false] {
        let (mut f, grants, _) = opened(profile).await;
        let checks = f.checks.load(Ordering::SeqCst);
        let mut current = session(&f, &grants, OPENING).await;
        assert!(current["revision"].is_string());
        assert!(
            current["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!("session.continue"))
        );
        for turn in 2..=3 {
            let run = id();
            let mut body = continuation(&current);
            body["prompt"] = json!(format!("Follow-up {turn}"));
            let receipt = submit(&f, &grants, &body, &run, StatusCode::OK).await;
            assert_eq!(external(&f, LAUNCH, &body, StatusCode::OK).await, receipt);
            let mut changed = body.clone();
            changed["prompt"] = json!("Different request");
            submit(&f, &grants, &changed, &run, StatusCode::CONFLICT).await;
            wait_run(&f, &receipt, "queued").await;
            let queued = session(&f, &grants, OPENING).await;
            assert_eq!(queued["activeRuns"], json!([receipt["run"]]));
            let busy = continuation(&queued);
            submit(&f, &grants, &busy, &id(), StatusCode::CONFLICT).await;
            reopen(&mut f).await;
            let worker = tokio::spawn(engine::serve(f.app.clone()));
            let result = wait_run(&f, &receipt, "succeeded").await;
            assert_eq!(result["conversation"], receipt["conversation"]);
            assert_eq!(result["nativeSession"], reference(OPENING));
            wait_releases(&f, &grants, turn).await;
            restart(&mut f, worker).await;
            let after = session(&f, &grants, OPENING).await;
            assert_eq!(after["activeRuns"], json!([]));
            assert_ne!(after["revision"], current["revision"]);
            // Replaying the original request is safe even once its observed
            // revision is stale. A fresh request using that revision is not.
            assert_eq!(external(&f, LAUNCH, &body, StatusCode::OK).await, receipt);
            submit(
                &f,
                &grants,
                &continuation(&current),
                &id(),
                StatusCode::CONFLICT,
            )
            .await;
            assert_eq!(grants.retains.load(Ordering::SeqCst), turn);
            current = after;
            let log = f.log.lock().await;
            assert_eq!(log.sessions, [OPENING]);
            assert_eq!(log.turns.len(), turn);
            let (native_run, command) = &log.turns[turn - 1];
            assert_eq!(native_run, &run);
            assert_eq!(command["continuation"], "resume");
            assert_eq!(command["expectedSessionRevision"], turn.to_string());
            assert_eq!(command["input"]["text"], body["prompt"]);
            assert_eq!(command["selection"], log.turns[0].1["selection"]);
            assert_eq!(command["context"], log.turns[0].1["context"]);
        }
        assert_eq!(f.checks.load(Ordering::SeqCst), checks);
        f.app.db.close().await;
    }
}

#[tokio::test]
async fn continuation_rejects_mixed_parameters_wrong_scope_other_owners_and_changed_selection() {
    let (f, grants, start) = opened(true).await;
    let current = session(&f, &grants, OPENING).await;
    let body = continuation(&current);
    for field in ["profileId", "profileRevision", "direct"] {
        let mut mixed = body.clone();
        mixed[field] = if field == "direct" {
            json!({})
        } else {
            start[field].clone()
        };
        submit(&f, &grants, &mixed, &id(), StatusCode::BAD_REQUEST).await;
    }
    for ids in [
        json!([id()]),
        json!([id(), id()]),
        json!([OPENING, OPENING]),
    ] {
        scope(&grants, &body, ids).await;
        external(&f, LAUNCH, &body, StatusCode::FORBIDDEN).await;
    }
    grants.other_user.store(true, Ordering::SeqCst);
    submit(&f, &grants, &body, &id(), StatusCode::NOT_FOUND).await;
    grants.other_user.store(false, Ordering::SeqCst);
    sqlx::query("UPDATE chats SET selection=json_set(selection,'$.model','reviewer') WHERE id=?")
        .bind(OPENING)
        .execute(&f.app.db)
        .await
        .unwrap();
    let changed = session(&f, &grants, OPENING).await;
    submit(
        &f,
        &grants,
        &continuation(&changed),
        &id(),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(grants.retains.load(Ordering::SeqCst), 1);
    f.app.db.close().await;
}

#[tokio::test]
async fn a_local_chat_cannot_be_adopted_as_an_external_session() {
    let grants = Arc::<Grants>::default();
    let mut f = Fixture::with_routes(external_routes(grants.clone())).await;
    let path = f.new_chat("Browser only").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.finished(&path, 1).await;
    restart(&mut f, worker).await;
    let native = f.log.lock().await.session["ref"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let current = session(&f, &grants, &native).await;
    submit(
        &f,
        &grants,
        &continuation(&current),
        &id(),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(grants.retains.load(Ordering::SeqCst), 0);
    f.app.db.close().await;
}

#[tokio::test]
async fn a_manual_turn_prevents_resuming_even_when_the_native_session_is_unchanged() {
    let (mut f, grants, _) = opened(false).await;
    let path = format!("/api/chats/{OPENING}");
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"requestId":id(),"text":"Continue manually"}),
        StatusCode::OK,
    )
    .await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.finished(&path, 2).await;
    restart(&mut f, worker).await;
    assert_eq!(f.log.lock().await.sessions, [OPENING]);
    let current = session(&f, &grants, OPENING).await;
    assert!(
        !current["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("session.continue"))
    );
    submit(
        &f,
        &grants,
        &continuation(&current),
        &id(),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(grants.retains.load(Ordering::SeqCst), 1);
    f.app.db.close().await;
}

async fn revoke(f: &Fixture, start: &Value) {
    if let Some(profile) = start["profileId"].as_str() {
        sqlx::query(
            "UPDATE profiles SET data=json_set(data,'$.mcpLaunch',json('false')) WHERE id=?",
        )
        .bind(profile)
        .execute(&f.app.db)
        .await
        .unwrap();
    } else {
        let direct = &start["direct"];
        direct::toggle(
            f,
            json!({"connectionId":direct["connectionId"],
            "bindingRevision":direct["bindingRevision"],"enabled":false}),
            StatusCode::OK,
        )
        .await;
        // The new consent must not revive an old native session.
        let fresh = direct::approve(f, &direct["connectionId"]).await;
        assert_ne!(fresh, direct["bindingRevision"]);
    }
}

#[tokio::test]
async fn consent_must_still_match_at_admission_and_after_waiting_in_the_queue() {
    for profile in [true, false] {
        for queued in [false, true] {
            let (mut f, grants, start) = opened(profile).await;
            let current = session(&f, &grants, OPENING).await;
            let body = continuation(&current);
            if queued {
                let receipt = submit(&f, &grants, &body, &id(), StatusCode::OK).await;
                wait_run(&f, &receipt, "queued").await;
                revoke(&f, &start).await;
                reopen(&mut f).await;
                let worker = tokio::spawn(engine::serve(f.app.clone()));
                wait_run(&f, &receipt, "failed").await;
                wait_releases(&f, &grants, 2).await;
                restart(&mut f, worker).await;
            } else {
                revoke(&f, &start).await;
                submit(&f, &grants, &body, &id(), StatusCode::CONFLICT).await;
                assert_eq!(grants.retains.load(Ordering::SeqCst), 1);
            }
            assert_eq!(f.log.lock().await.turns.len(), 1);
            f.app.db.close().await;
        }
    }
}

#[tokio::test]
async fn a_changed_native_configuration_never_falls_back_to_starting_a_new_session() {
    let (f, grants, _) = opened(false).await;
    let current = session(&f, &grants, OPENING).await;
    let receipt = submit(&f, &grants, &continuation(&current), &id(), StatusCode::OK).await;
    f.log.lock().await.session["configurationRevision"] = json!("2");
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "failed").await;
    wait_releases(&f, &grants, 2).await;
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions, [OPENING]);
        assert_eq!(log.turns.len(), 1);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn prepared_continuation_must_already_carry_the_current_general_block() {
    let (f, grants, _) = opened(false).await;
    set_opening_instructions(&f, PRE_017).await;
    let current = session(&f, &grants, OPENING).await;
    let run = id();
    submit(&f, &grants, &continuation(&current), &run, StatusCode::OK).await;
    for text in [PRE_017, api::DEFAULT_INSTRUCTIONS] {
        let command = json!({"continuation":"resume","context":[{"id":"general","text":text}]});
        sqlx::query("UPDATE jobs SET state='starting',command=? WHERE id=?")
            .bind(command.to_string())
            .bind(&run)
            .execute(&f.app.db)
            .await
            .unwrap();
        assert_eq!(
            delegation::check_assignment(&f.app.db, &run).await.is_ok(),
            text == api::DEFAULT_INSTRUCTIONS
        );
    }
    f.app.db.close().await;
}

// Model a pre-0.17 opening in the fixture, including its persisted general block.
async fn set_opening_instructions(f: &Fixture, instructions: &str) {
    let count = sqlx::query(
        "UPDATE jobs SET command=json_set(command,'$.context[0].text',?)
         WHERE id=? AND command->>'$.context[0].id'='general'",
    )
    .bind(instructions)
    .bind(OPENING)
    .execute(&f.app.db)
    .await
    .unwrap();
    assert_eq!(count.rows_affected(), 1);
}

#[tokio::test]
async fn implicit_default_upgrade_resumes_with_current_instructions() {
    let (f, grants, _) = opened(false).await;
    set_opening_instructions(&f, PRE_017).await;
    let current = session(&f, &grants, OPENING).await;
    assert!(
        current["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("session.continue"))
    );
    let receipt = submit(&f, &grants, &continuation(&current), &id(), StatusCode::OK).await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "succeeded").await;
    wait_releases(&f, &grants, 2).await;
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions, [OPENING]);
        let turn = &log.turns[1].1;
        assert_eq!(turn["continuation"], "resume");
        assert_eq!(context_text(turn, "general"), api::DEFAULT_INSTRUCTIONS);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn implicit_default_upgrade_rejects_unknown_openings_and_explicit_edits() {
    let (f, grants, _) = opened(false).await;
    set_opening_instructions(&f, &format!("{PRE_017} Extra")).await;
    let current = session(&f, &grants, OPENING).await;
    let body = continuation(&current);
    submit(&f, &grants, &body, &id(), StatusCode::CONFLICT).await;
    set_opening_instructions(&f, PRE_017).await;
    for text in ["", "Custom", api::DEFAULT_INSTRUCTIONS] {
        sqlx::query("INSERT OR REPLACE INTO settings(owner,instructions) SELECT owner,? FROM chats WHERE id=?")
            .bind(text)
            .bind(OPENING)
            .execute(&f.app.db)
            .await
            .unwrap();
        submit(
            &f,
            &grants,
            &continuation(&current),
            &id(),
            StatusCode::CONFLICT,
        )
        .await;
    }
    assert_eq!(grants.retains.load(Ordering::SeqCst), 1);
    f.app.db.close().await;
}

#[tokio::test]
async fn saving_instructions_while_a_legacy_turn_is_queued_revokes_it() {
    let (f, grants, _) = opened(true).await;
    set_opening_instructions(&f, PRE_017).await;
    let current = session(&f, &grants, OPENING).await;
    let receipt = submit(&f, &grants, &continuation(&current), &id(), StatusCode::OK).await;
    wait_run(&f, &receipt, "queued").await;
    sqlx::query(
        "INSERT INTO settings(owner,instructions) SELECT owner,'Custom' FROM chats WHERE id=?",
    )
    .bind(OPENING)
    .execute(&f.app.db)
    .await
    .unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    wait_run(&f, &receipt, "failed").await;
    wait_releases(&f, &grants, 2).await;
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.shutdown(worker).await;
}
