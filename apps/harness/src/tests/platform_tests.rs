use super::*;
use axum::extract::Query;
use base64::{Engine as _, engine::general_purpose::STANDARD};

fn core_skill() -> Value {
    json!({"id":"c".repeat(64),"name":"hosty-platform","sourceKind":"core",
        "coreVersion":"1.0.0","introductionPath":"references/introduction.md"})
}

pub(super) fn platform_routes() -> Router {
    Router::new()
        .route("/api/internal/apps/haas.harness/skills",get(async |headers:HeaderMap| {
            assert_eq!(headers["authorization"],"Bearer service");
            assert!(!headers.contains_key("x-hosty-user-token"));
            Json(json!({"skills":[{"id":"a".repeat(64),"name":"review"},core_skill()]}))
        }))
        .route("/api/internal/apps/haas.harness/skills/{id}/content",get(async |headers:HeaderMap, Param(id):Param<String>, Query(q):Query<HashMap<String,String>>| {
            assert_eq!(headers["authorization"],"Bearer service");
            assert!(!headers.contains_key("x-hosty-user-token"));
            assert_eq!(id,core_skill()["id"]);
            let text = match q["path"].as_str() {
                "references/introduction.md"=>"Core introduction",
                "SKILL.md"=>"Platform skill",
                _=>panic!("Unexpected path"),
            };
            Json(json!({"skill":core_skill(),"path":q["path"],"files":["SKILL.md","references/introduction.md"],"content":STANDARD.encode(text)}))
        }))
}

pub(super) fn context_text<'a>(turn: &'a Value, id: &str) -> &'a str {
    turn["context"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == id)
        .unwrap()["text"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn platform_is_pinned_without_a_profile_and_old_sessions_keep_their_history() {
    let f = Fixture::new().await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let path = f.new_chat("First").await;
    f.finished(&path, 1).await;
    {
        let mut log = f.log.lock().await;
        assert_eq!(
            log.session["configuration"]["skills"],
            json!([{"skillId":core_skill()["id"]}])
        );
        assert_eq!(
            log.session["configuration"]["instructions"],
            json!([{"id":"platform","text":"Core introduction"}])
        );
        assert_eq!(
            context_text(&log.turns[0].1, "general"),
            api::DEFAULT_INSTRUCTIONS
        );
        // Recreate a pre-upgrade native configuration on the same thread.
        log.session["configuration"]
            .as_object_mut()
            .unwrap()
            .remove("instructions");
        log.session["configuration"]
            .as_object_mut()
            .unwrap()
            .remove("skills");
    }
    sqlx::query("UPDATE chats SET binding=json_remove(binding,'$.platformSkillId')")
        .execute(&f.app.db)
        .await
        .unwrap();
    f.one_slot().await; // Clearing editable instructions must leave Core guidance intact.
    for (count, expected) in [
        (2, "Core introduction\n\nPlatform skill"),
        (3, "Core introduction"),
    ] {
        f.post(
            &format!("{path}/messages"),
            "owner",
            &json!({"requestId":id(),"text":"Continue"}),
            StatusCode::OK,
        )
        .await;
        f.finished(&path, count).await;
        let mut log = f.log.lock().await;
        assert_eq!(log.sessions.len(), 1);
        assert_eq!(log.turns[count - 1].1["continuation"], "resume");
        assert_eq!(
            log.turns[count - 1].1["context"],
            json!([{"id":"platform","text":expected}])
        );
        log.session["configuration"]["skills"] = json!([{"skillId":core_skill()["id"]}]);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn cannot_replace_the_required_skill_with_an_installed_namesake() {
    let mut f = Fixture::new().await;
    let fake = Router::new().route(
        "/api/internal/apps/haas.harness/skills",
        get(async || {
            let mut skill = core_skill();
            skill["sourceKind"] = json!("git");
            Json(json!({"skills":[skill]}))
        }),
    );
    f.app.bridge = bridge::Bridge::new(&serve_local(fake).await, "service").unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let path = f.new_chat("No platform").await;
    let result = f.wait_for(&path, |v| v["chat"]["status"] == "error").await;
    assert!(result.to_string().contains("hosty-platform"));
    assert!(f.log.lock().await.sessions.is_empty());
    f.shutdown(worker).await;
}
