use super::*;

fn target() -> Value {
    json!({"id":"notes","installationId":"v1","offered":true,"deniedTools":["revoked"],
        "interfaces":[{"key":"default","readiness":"ready","url":"https://notes.invalid"}]})
}

fn policy() -> Policy {
    let digest = "a".repeat(64);
    serde_json::from_value(json!({"default":"ask","targets":{"notes":{
        "enabled":true,"identity":identity(&target()),"rules":{
            "read":{"mode":"run","definition":digest},
            "revoked":{"mode":"run","definition":digest},
            "remove":{"mode":"disabled","definition":digest},
            "edit":{"mode":"ask","definition":digest}
        }
    }}}))
    .unwrap()
}

#[test]
fn current_grants_capabilities_and_installation_bound_rules_drive_dispatch() {
    let caps = json!({"capabilities":["mcp.apps"]});
    let agents = json!({"targets":[target()]});
    let config = policy();
    let entries = selection(&agents, &caps, &config);
    assert_eq!(
        entries,
        vec![json!({
            "target":{"kind":"app","appId":"notes","installationId":"v1","key":"default"},
            "policy":{"default":"ask","tools":{
                "read":{"mode":"run","definition":"a".repeat(64)},
                "remove":{"mode":"disabled"},"edit":{"mode":"ask"}
            }}
        })]
    );
    assert!(selection(&agents, &caps, &Policy::default()).is_empty());
    assert!(selection(&agents, &json!({"capabilities":["mcp.core"]}), &config).is_empty());
    for (field, value) in [
        ("offered", json!(false)),
        ("installationId", json!("v2")),
        ("interfaces", json!([])),
    ] {
        let mut changed = agents.clone();
        changed["targets"][0][field] = value;
        assert!(selection(&changed, &caps, &config).is_empty());
    }
}

#[test]
fn effective_core_permissions_match_tool_metadata() {
    let mut group = json!({"tools":[{"permission":"core.logs"},{"permission":"apps.read"},{"permission":null}]});
    apply_permissions(&mut group, &json!({"granted":["apps.read"]}));
    assert!(group["tools"][0]["blocked"].is_string());
    assert!(group["tools"][1]["blocked"].is_null());
    assert!(group["tools"][2]["blocked"].is_string());
}

#[test]
fn tool_digest_preserves_wire_order_and_normalizes_escaped_characters() {
    let catalog = r#"{"tools":[{"name": "read", "description": "Gr\u00fc\u00dfe \"42\"", "inputSchema": {"type":"object"}}]}"#;
    let expected =
        r#"{"name":"read","description":"Grüße \"42\"","inputSchema":{"type":"object"}}"#;
    let parsed = parse_catalog(catalog).ok().unwrap();
    assert_eq!(
        parsed[0]["definition"],
        format!("{:x}", Sha256::digest(expected.as_bytes()))
    );
    assert!(parse_catalog(r#"{"tools":[{"name":"a"},{"name":"a"}]}"#).is_err());
}

#[tokio::test]
async fn saving_settings_checks_revision_and_owner() {
    let db = SqlitePool::connect("sqlite::memory:").await.unwrap();
    sqlx::raw_sql(include_str!("../../tools.sql"))
        .execute(&db)
        .await
        .unwrap();
    let edit = |revision| Edit {
        revision,
        policy: policy(),
    };
    let revision = write(&db, "owner", edit(String::new())).await.ok().unwrap();
    assert!(write(&db, "owner", edit(String::new())).await.is_err());
    assert!(write(&db, "other", edit(revision.clone())).await.is_err());
    let latest = write(&db, "owner", edit(revision.clone()))
        .await
        .ok()
        .unwrap();
    assert_ne!(latest, revision);
    assert!(write(&db, "owner", edit(revision)).await.is_err());
}
