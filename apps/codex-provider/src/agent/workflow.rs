//! Consumer-owned conversation actions. The native process can supply only
//! business arguments. Core resolves the executor and session from admission.
use super::*;

// Reviewed Agent v2 wire-definition digests (app SDK 0.63). These refer to
// the consumer's tool, including annotations, before adapting it for Codex.
const TOOLS: [(&str, &str, &str); 11] = [
    (
        "subagent_profiles",
        "Find profiles available to delegate a new child chat, including current revisions.",
        "6367434ccf002d1e52f8dfd1a4d8abf1fd6063f0f5c5b1e6af16edf502e45340",
    ),
    (
        "subagent_spawn",
        "Delegate a prompt to a child chat with a profile and revision from subagent_profiles.",
        "6429200f0139ce926409cba7991c4424c3a415e101f7c3932ae7cc39de537e0b",
    ),
    (
        "subagent_status",
        "Inspect a direct child chat or list all child statuses and results.",
        "6a89603a603b1be9fab80994a97ee3292894e03682d28cfe79b83d7914bdf4e7",
    ),
    (
        "subagent_wait",
        "Wait for any or all of these child chats. End this turn if the response indicates a pending wait.",
        "871a348fd2e3471cebb9bfa9cfe1f8d4ea34f11ba1b0b686d8659c9ecfd37bfe",
    ),
    (
        "profile_list",
        "Read current profile summaries and directory revision, or one profile by ID.",
        "690722b9821659294db453438f9ee3a2491602dd71ea86502dd61600b2790d3c",
    ),
    (
        "profile_options",
        "Find connections, or available models and reasoning settings on one connection.",
        "3bd83c2c870e6c4b95d2b96ab63b803ad1c4b6a131b63d5f58661541199f01a7",
    ),
    (
        "profile_create",
        "Save a named profile with the directory revision returned by profile_list.",
        "6826995ad0cd305d6edacf50ad3d6281cee6c014cf95e530cd33b9aaa0cbe066",
    ),
    (
        "profile_edit",
        "Update the selected profile fields using the latest directory revision.",
        "63f70f2efb3f05238970946daa8cecc4d5b4950eeea05d94af293a16abe987f5",
    ),
    (
        "skill_list",
        "Read installed skill IDs. Optionally list connections for private repositories.",
        "b3f0f241bb073a2bef0c162c6e566934b2cf525f3db7b8205b8b172b3c3e1c22",
    ),
    (
        "skill_discover",
        "Inspect a Git repository for available skills and their exact commit and paths.",
        "2090e821b3c2e603aa4d3e6750b154eb976308696678e1e4794a3c1352fe2eb5",
    ),
    (
        "skill_install",
        "Install the selected skill paths using the commit returned by skill_discover.",
        "512972e58af41fe3e33681e33eb185dbc90b92ce870b56472d88ef528c449609",
    ),
];

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn text(limit: usize) -> Value {
    json!({"type":"string","maxLength":limit})
}
fn optional(limit: usize) -> Value {
    json!({"oneOf":[text(limit),{"type":"null"}]})
}
fn profile(required: &[&str]) -> Value {
    object(
        json!({
            "name":text(100),"description":text(2000),"instructions":text(8000),
            "connectionId":optional(128),"model":optional(256),"reasoningEffort":optional(128),
            "skillIds":{"type":"array","maxItems":202,"items":text(64)}
        }),
        required,
    )
}
fn source() -> Value {
    object(
        json!({"repository":text(2048),"ref":text(256),"path":text(1024),"connectionId":optional(200)}),
        &["repository"],
    )
}

fn schema(name: &str) -> Option<Value> {
    let request = json!({"type":"string","format":"uuid","description":"Generate a new UUID. Reuse it only for recovery of this exact request."});
    let revision = json!({"type":"integer","minimum":0});
    let input = match name {
        "subagent_profiles" => object(json!({}), &[]),
        "subagent_spawn" => object(
            json!({
                "requestId":request,"profileId":text(200),"profileRevision":{"type":"integer","minimum":1},
                "prompt":text(32000),"title":text(200)
            }),
            &["requestId", "profileId", "profileRevision", "prompt"],
        ),
        "subagent_status" => object(
            json!({"childSessionId":{"type":"string","format":"uuid"}}),
            &[],
        ),
        "subagent_wait" => object(
            json!({
                "requestId":request,"mode":{"type":"string","enum":["any","all"]},
                "childSessionIds":{"type":"array","items":{"type":"string","format":"uuid"},"minItems":1,"maxItems":100}
            }),
            &["requestId", "mode", "childSessionIds"],
        ),
        "profile_list" => object(json!({"profileId":text(200)}), &[]),
        "profile_options" => object(json!({"connectionId":text(128)}), &[]),
        "profile_create" => object(
            json!({"expectedRevision":revision,"profile":profile(&["name"])}),
            &["expectedRevision", "profile"],
        ),
        "profile_edit" => object(
            json!({"profileId":text(200),"expectedRevision":revision,"changes":profile(&[])}),
            &["profileId", "expectedRevision", "changes"],
        ),
        "skill_list" => object(json!({"includeSourceConnections":{"type":"boolean"}}), &[]),
        "skill_discover" => object(json!({"source":source()}), &["source"]),
        "skill_install" => object(
            json!({"source":source(),"commit":text(64),"paths":{"type":"array","items":text(1024),"minItems":1,"maxItems":200}}),
            &["source", "commit", "paths"],
        ),
        _ => return None,
    };
    Some(object(json!({"input":input}), &["input"]))
}

// Only the closed, bounded schema subset above is accepted. Do not rely on
// native model output satisfying the schema that was presented to it.
fn valid(spec: &Value, value: &Value) -> bool {
    if let Some(choices) = spec["oneOf"].as_array() {
        return choices.iter().any(|choice| valid(choice, value));
    }
    match spec["type"].as_str() {
        Some("object") => value.as_object().is_some_and(|fields| {
            array(&spec["required"])
                .iter()
                .all(|key| key.as_str().is_some_and(|k| fields.contains_key(k)))
                && fields.iter().all(|(k, v)| {
                    spec["properties"]
                        .get(k)
                        .is_some_and(|child| valid(child, v))
                })
        }),
        Some("string") => value.as_str().is_some_and(|s| {
            (spec["format"] != "uuid" || uuid(s).is_ok())
                && spec["maxLength"]
                    .as_u64()
                    .is_none_or(|n| s.encode_utf16().count() <= n as usize)
                && spec["enum"]
                    .as_array()
                    .is_none_or(|choices| choices.contains(value))
        }),
        Some("array") => value.as_array().is_some_and(|items| {
            items.len() >= spec["minItems"].as_u64().unwrap_or(0) as usize
                && items.len() <= spec["maxItems"].as_u64().unwrap_or(0) as usize
                && items.iter().all(|item| valid(&spec["items"], item))
        }),
        Some("integer") => value.as_u64().is_some_and(|n| {
            n >= spec["minimum"].as_u64().unwrap_or(0) && n <= 9_007_199_254_740_991
        }),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        _ => false,
    }
}

pub(super) fn definitions(workflow: &Value) -> Vec<Value> {
    let selected = array(&workflow["tools"]);
    TOOLS.iter().filter_map(|&(name,description,_)| {
        let mode = workflow["policy"]["tools"][name]["mode"].as_str()
            .or_else(|| workflow["policy"]["default"].as_str());
        if !selected.iter().any(|tool| tool == name) || mode == Some("disabled") { return None; }
        Some(json!({"type":"function","name":name,"description":description,"inputSchema":schema(name)?}))
    }).collect()
}

pub(super) fn needs_approval(workflow: &Value, name: &str) -> bool {
    let rule = &workflow["policy"]["tools"][name];
    rule["mode"] != "run"
        || !TOOLS
            .iter()
            .any(|&(n, _, hash)| n == name && rule["definition"] == hash)
}

pub(super) async fn call(app: &App, admission: &str, name: &str, args: &Value) -> Result<Value> {
    let layout = schema(name).ok_or(DENIED)?;
    if !valid(&layout, args) {
        return Err(INVALID);
    }
    let body =
        json!({"admissionRef":admission,"action":name.replace('_',"-"),"input":args["input"]});
    if body.to_string().len() > 1 << 20 {
        return Err(INVALID);
    }
    let result = app.service("/agent/workflow", &body).await?;
    if result.to_string().len() > 1 << 20 {
        return Err(INVALID);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_and_check_run_rules() {
        let mut flow = json!({"tools":["subagent_profiles","subagent_spawn","profile_create","skill_install","task_get"],
        "policy":{"default":"ask","tools":{
            "subagent_profiles":{"mode":"run","definition":TOOLS[0].2},
            "subagent_spawn":{"mode":"run","definition":"obsolete"},
            "skill_install":{"mode":"disabled"}
        }}});
        let names: Vec<_> = definitions(&flow)
            .iter()
            .map(|tool| tool["name"].clone())
            .collect();
        assert_eq!(
            names,
            ["subagent_profiles", "subagent_spawn", "profile_create"]
        );
        assert!(!needs_approval(&flow, "subagent_profiles"));
        assert!(needs_approval(&flow, "subagent_spawn"));
        assert!(needs_approval(&flow, "profile_create"));
        flow["tools"] = Value::Null;
        assert!(definitions(&flow).is_empty());
    }
    #[test]
    fn business_input_cannot_replace_the_admission_or_choose_a_different_parent() {
        let mut args = json!({"input":{"requestId":id(),"profileId":"reviewer","profileRevision":2,"prompt":"Review"}});
        let spawn = schema("subagent_spawn").unwrap();
        assert!(valid(&spawn, &args));
        args["source"] = json!({"key":"other"});
        assert!(!valid(&spawn, &args));
        args.as_object_mut().unwrap().remove("source");
        args["input"]["parentSessionId"] = json!(id());
        assert!(!valid(&spawn, &args));
        assert!(!valid(
            &schema("profile_create").unwrap(),
            &json!({"input":{"expectedRevision":0,"profile":{"name":"x","grant":"admin"}}})
        ));
        assert!(!valid(
            &schema("skill_install").unwrap(),
            &json!({"input":{"commit":"xyz","source":{"repository":"git"},"paths":[]}})
        ));
    }
}
