use super::*;

#[test]
fn delegation_is_opt_in_and_materializes_inherited_ask_on_every_tool() {
    let target = WORKFLOWS[0].catalog("test");
    let mut policy = Policy::default();
    assert!(workflow_selection(&policy, "test", None).is_none());
    policy.targets.insert(
        WORKFLOW.into(),
        Access {
            enabled: true,
            identity: target["identity"].as_str().unwrap().into(),
            rules: BTreeMap::new(),
        },
    );
    assert!(workflow_selection(&policy, "other", None).is_none());
    let selection = workflow_selection(&policy, "test", None).unwrap();
    for tool in &DELEGATION {
        assert_eq!(selection["policy"]["tools"][tool.0], json!({"mode":"ask"}));
    }
    let access = policy.targets.get_mut(WORKFLOW).unwrap();
    access.rules.insert(
        "subagent_profiles".into(),
        Rule {
            mode: Mode::Run,
            definition: "0".repeat(64),
        },
    );
    access.rules.insert(
        "subagent_spawn".into(),
        Rule {
            mode: Mode::Disabled,
            definition: "0".repeat(64),
        },
    );
    policy.default = Mode::Run;
    let update = workflow_selection(&policy, "test", None).unwrap();
    assert_eq!(
        update["tools"],
        json!(["subagent_profiles", "subagent_status"])
    );
    let rules = &update["policy"]["tools"];
    assert!(rules["subagent_spawn"].is_null());
    assert_eq!(rules["subagent_profiles"], json!({"mode":"ask"}));
    assert_eq!(
        rules["subagent_status"],
        json!({"mode":"run","definition":DELEGATION[2].2})
    );
}

#[test]
fn profile_workflow_requires_its_own_opt_in_and_matching_capabilities() {
    let mut policy = Policy {
        default: Mode::Run,
        ..Policy::default()
    };
    for group in WORKFLOWS {
        policy.targets.insert(
            group.id.into(),
            Access {
                enabled: true,
                identity: group.identity("test"),
                rules: BTreeMap::new(),
            },
        );
    }
    let profiles = json!({"capabilities":["workflow.profile-management"]});
    let only = workflow_selection(&policy, "test", Some(&profiles)).expect("profile tools enabled");
    assert_eq!(
        only["tools"],
        json!([
            "profile_list",
            "profile_options",
            "skill_list",
            "profile_create",
            "profile_edit"
        ])
    );
    assert_eq!(only["policy"]["tools"]["profile_create"]["mode"], "ask");
    assert_eq!(only["policy"]["tools"]["profile_edit"]["mode"], "ask");
    assert!(workflow_supported(&only, &profiles["capabilities"]));
    let mixed = workflow_selection(&policy, "test", None).expect("mixed selection");
    assert!(!workflow_supported(&mixed, &profiles["capabilities"]));
    assert!(workflow_supported(
        &mixed,
        &json!(["workflow.profile-management", "workflow.subagents"])
    ));
    let legacy = json!({"capabilities":["workflow.subagents"]});
    let old = workflow_selection(&policy, "test", Some(&legacy)).expect("delegation still works");
    assert!(old["policy"]["tools"]["profile_create"].is_null());
    assert!(old["policy"]["tools"]["profile_edit"].is_null());
    assert!(workflow_selection(&policy, "other", None).is_none());
}

fn target() -> Source {
    Source {
        target_id: "notes".into(),
        installation_id: Some("v1".into()),
        display_name: "Notes".into(),
        key: "default".into(),
        ready: true,
        enabled: true,
        enabled_tools: vec!["read".into(), "write".into()],
        revision: "review-a".into(),
    }
}

#[test]
fn current_grants_capabilities_and_installation_bound_rules_drive_dispatch() {
    let caps = json!({"capabilities":["mcp.apps"]});
    let (entries, revisions) = selection(plan(&[target()]), &caps);
    assert_eq!(
        entries,
        vec![json!({
            "target":{"kind":"app","appId":"notes","installationId":"v1","key":"default"},
            "tools":["read","write"]
        })]
    );
    assert_eq!(revisions, vec!["review-a"]);
    assert!(
        selection(plan(&[target()]), &json!({"capabilities":["mcp.core"]}))
            .0
            .is_empty()
    );
    assert!(
        plan(&[
            Source {
                ready: false,
                ..target()
            },
            Source {
                enabled: false,
                ..target()
            },
            Source {
                enabled_tools: vec![],
                ..target()
            }
        ])
        .entries
        .is_empty()
    );
}

#[test]
fn limits_do_not_leak_extra_tools_or_overwrite_interfaces_on_the_same_app() {
    let mut sources = vec![
        Source {
            key: "first".into(),
            ..target()
        },
        target(),
    ];
    for n in 0..MAX_TARGETS {
        sources.push(Source {
            target_id: format!("app-{n:02}"),
            ..target()
        });
    }
    let limited = plan(&sources);
    assert_eq!(limited.entries.len(), MAX_TARGETS);
    assert_eq!(limited.skipped.len(), 2);
    assert_eq!(limited.entries[0].0["target"]["key"], "first");
    assert_eq!(limited.entries[1].0["target"]["key"], "default");
    let big = Source {
        target_id: "big".into(),
        enabled_tools: (0..800).map(|i| format!("tool_{i:0100}")).collect(),
        ..target()
    };
    let result = plan(&[big, target()]);
    assert_eq!(result.skipped.len(), 1);
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.entries[0].0["target"]["appId"], "notes");
}

#[test]
fn only_canonical_status_and_the_core_supplied_digest_reach_the_editor() {
    let tool = json!({"name":"get_app","digest":"a".repeat(64),"mode":"disabled","isNew":true,
    "definition":{"name":"get_app","description":"Описание","_meta":{"io.hosty/core-tool":{
        "feature":{"title":"Apps"},"authority":{"appPermission":"unrelated.api"}
    }}}});
    let view = parse_catalog(&json!({"tools":[tool]})).ok().unwrap();
    assert_eq!(
        view[0],
        json!({"name":"get_app","definition":"a".repeat(64),"group":"Apps",
        "mode":"disabled","isNew":true,"description":"Описание"})
    );
    assert!(parse_catalog(&json!({"tools":[tool,tool]})).is_err());
    let mut malformed = tool.clone();
    malformed["name"] = json!("renamed");
    assert!(parse_catalog(&json!({"tools":[malformed]})).is_err());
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
        policy: Policy::default(),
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
