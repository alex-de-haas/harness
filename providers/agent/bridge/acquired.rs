//! A Core MCP result is a hint, never permission to mount a host path.
//! Only activity on the same admission can confirm a dynamically acquired lease.
use super::*;
use std::collections::HashSet;

fn guid(value: &Value) -> Result<&str> {
    let raw = string(value)?;
    Uuid::parse_str(raw).map_err(|_| INVALID)?;
    Ok(raw)
}

fn candidate(tree: &Value, lease: &str) -> Result<Value> {
    if tree["state"] != "active" || !array(&tree["leases"]).iter().any(|entry| entry == lease) {
        return Err(DENIED);
    }
    let tree_id = string(&tree["id"])?;
    let path = string(&tree["path"])?;
    Ok(json!({"workspaceId":tree_id,"leaseId":lease,"path":path}))
}

fn candidates(name: &str, args: &Value, answer: &Value) -> Result<Vec<Value>> {
    if !matches!(name, "prepare_workspace" | "acquire_workspace_lease") {
        return Err(DENIED);
    }
    // ExternalWorkspaceMcpTools returns CoreJson.Text(...), including
    // {error: ...} for an explicit rejection without an MCP error flag.
    let [item] = array(&answer["content"]) else {
        return Err(INVALID);
    };
    if item["type"] != "text" || answer.get("isError").is_some_and(|v| !v.is_boolean()) {
        return Err(INVALID);
    }
    let text = string(&item["text"])?;
    if answer["isError"] == true {
        if serde_json::from_str::<Value>(text)
            .is_ok_and(|v| v.get("id").is_some() || v.get("preparation").is_some())
        {
            return Err(CONFLICT);
        }
        return Ok(vec![]);
    }
    let result: Value = serde_json::from_str(text)?;
    if result.get("error").is_some() {
        string(&result["error"])?;
        return if result.as_object().is_some_and(|obj| obj.len() == 1) {
            Ok(vec![])
        } else {
            Err(CONFLICT)
        };
    }
    let requested = guid(&args["leaseId"])?;
    let request = guid(&args["requestId"])?;
    let Some(batch) = result.get("preparation") else {
        if name == "acquire_workspace_lease" && result["id"] != args["workspaceId"] {
            return Err(DENIED);
        }
        return Ok(vec![candidate(&result, requested)?]);
    };
    if name != "prepare_workspace" {
        return Err(CONFLICT);
    }
    let workspace_id = string(&result["workspaceId"])?;
    let trees = batch["worktrees"].as_array().ok_or(INVALID)?;
    let leases = batch["leases"].as_array().ok_or(INVALID)?;
    let failures = batch["failures"].as_array().ok_or(INVALID)?;
    if trees.len() != leases.len()
        || batch["complete"] != failures.is_empty()
        || failures.iter().any(|f| string(&f["code"]).is_err())
    {
        return Err(CONFLICT);
    }
    // The primary may have failed. Other repositories have their own
    // request and lease UUIDs. Match by worktreeId, never by array order.
    let mut by_tree = HashMap::new();
    let mut used = HashSet::new();
    let mut requests = HashSet::new();
    for entry in leases {
        let tree = string(&entry["worktreeId"])?;
        let lease = guid(&entry["leaseId"])?;
        let req = guid(&entry["requestId"])?;
        if (lease == requested) != (req == request)
            || !used.insert(lease)
            || !requests.insert(req)
            || by_tree.insert(tree, lease).is_some()
        {
            return Err(CONFLICT);
        }
    }
    if failures.is_empty() && !used.contains(requested) {
        return Err(CONFLICT);
    }
    let mut results = Vec::new();
    for tree in trees {
        if tree["workspaceId"] != workspace_id {
            return Err(DENIED);
        }
        let lease = by_tree.remove(string(&tree["id"])?).ok_or(CONFLICT)?;
        results.push(candidate(tree, lease)?);
    }
    if trees.is_empty() {
        if result.get("id").is_some() {
            return Err(CONFLICT);
        }
    } else if !trees
        .iter()
        .any(|tree| tree["id"] == result["id"] && tree["path"] == result["path"])
    {
        return Err(CONFLICT);
    }
    Ok(results)
}

pub(super) async fn confirm(
    app: &App,
    admission: &str,
    name: &str,
    args: &Value,
    answer: &Value,
) -> Result<Vec<Value>> {
    let mut leases = candidates(name, args, answer)?;
    if leases.is_empty() {
        return Ok(leases);
    }
    let data = directory(&app.data).await?;
    for lease in &mut leases {
        let input = activity_input(lease, "running");
        let receipt = workspace(app, admission, "activity", input).await?;
        // Never even stat the path supplied by tools/call. A lease is for
        // one Core worktree and its path must still match that projection.
        if receipt["path"] != lease["path"] {
            return Err(CONFLICT);
        }
        let root = worktree(&data, &receipt).await?;
        lease["path"] = json!(root.to_str().ok_or(DENIED)?);
        confirm_lease(&data, lease, &receipt).await?;
    }
    Ok(leases)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;

    const PREPARE: &str = "prepare_workspace";
    const ACQUIRE: &str = "acquire_workspace_lease";

    fn args() -> Value {
        json!({"workspaceId":"first","requestId":id(),"leaseId":id()})
    }
    fn tree(id: &str, lease: &Value) -> Value {
        json!({"id":id,"workspaceId":"area","path":format!("/work/{id}"),
            "state":"active","leases":[crate::agent::id(),lease]})
    }
    fn answer(body: &Value) -> Value {
        json!({"content":[{"type":"text","text":body.to_string()}]})
    }

    #[test]
    fn refuses_ambiguous_results_and_selects_only_the_requested_lease() {
        let args = args();
        let tree = tree("first", &args["leaseId"]);
        for name in [PREPARE, ACQUIRE] {
            let leases = candidates(name, &args, &answer(&tree)).unwrap();
            assert_eq!(leases.len(), 1);
            assert_eq!(leases[0]["workspaceId"], "first");
            assert_eq!(leases[0]["leaseId"], args["leaseId"]);
            let denied = answer(&json!({"error":"Access denied"}));
            assert!(candidates(name, &args, &denied).unwrap().is_empty());
            for bad in [
                json!({"content":[]}),
                json!({"content":[{"type":"text","text":"{"}]}),
                answer(&json!({"id":"first","path":"/work/first"})),
                answer(&json!({"error":"partial", "id":"first"})),
            ] {
                assert!(candidates(name, &args, &bad).is_err());
            }
        }
        let mut other = args.clone();
        other["workspaceId"] = json!("area");
        assert!(candidates(ACQUIRE, &other, &answer(&tree)).is_err());
        other["leaseId"] = json!(id());
        assert!(candidates(PREPARE, &other, &answer(&tree)).is_err());
    }

    #[test]
    fn binds_named_sources_by_tree_even_when_the_primary_failed() {
        let args = args();
        let secondary = json!(id());
        let mut result = tree("first", &args["leaseId"]);
        result["preparation"] = json!({
        "complete":true,"failures":[],
        "worktrees":[result,tree("second",&secondary)],
        "leases":[
            {"worktreeId":"second","leaseId":secondary,"requestId":id()},
            {"worktreeId":"first","leaseId":args["leaseId"],"requestId":args["requestId"]}
        ]});
        let leases = candidates(PREPARE, &args, &answer(&result)).unwrap();
        assert_eq!(leases[0]["leaseId"], args["leaseId"]);
        assert_eq!(leases[1]["leaseId"], secondary);
        assert!(candidates(ACQUIRE, &args, &answer(&result)).is_err());
        for (key, value) in [
            ("worktreeId", json!("first")),
            ("requestId", args["requestId"].clone()),
            ("leaseId", json!(id())),
        ] {
            let mut bad = result.clone();
            bad["preparation"]["leases"][0][key] = value;
            assert!(candidates(PREPARE, &args, &answer(&bad)).is_err());
        }
        let mut partial = tree("second", &secondary);
        partial["preparation"] = json!({
            "complete":false,"failures":[{"code":"source_unavailable"}],
            "worktrees":[partial],"leases":[result["preparation"]["leases"][0]]});
        let leases = candidates(PREPARE, &args, &answer(&partial)).unwrap();
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0]["leaseId"], secondary);
        partial["preparation"]["leases"] = json!([]);
        assert!(candidates(PREPARE, &args, &answer(&partial)).is_err());
    }

    #[tokio::test]
    async fn only_core_activity_can_confirm_a_path_in_this_admission() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let root = tmp.path().join("checkout");
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&root).unwrap();
        let args = args();
        let mut source = tree("first", &args["leaseId"]);
        source["path"] = json!(root);
        let receipt = json!({"id":"first","path":root,"leaseId":args["leaseId"],
            "state":"running","stopRequested":false});
        let api = Router::new().route(
            &format!("/api/internal/apps/{}/agent/workspace", crate::APP_ID),
            post(move |Json(body): Json<Value>| {
                let mut receipt = receipt.clone();
                async move {
                    let input = &body["input"];
                    assert_eq!(body["operation"], "activity");
                    assert_eq!(input["workspaceId"], "first");
                    assert_eq!(input["leaseId"], receipt["leaseId"]);
                    assert_eq!(input["status"], "running");
                    match body["admissionRef"].as_str().unwrap() {
                        "accepted" => (),
                        "stop" => receipt["stopRequested"] = json!(true),
                        "released" => receipt["state"] = json!("released"),
                        "wrong" => receipt["leaseId"] = json!(id()),
                        _ => panic!("incorrect admission"),
                    }
                    Json(receipt)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let app = crate::test_app(&data, &origin).await;
        let response = answer(&source);
        let leases = confirm(&app, "accepted", PREPARE, &args, &response)
            .await
            .unwrap();
        assert_eq!(leases[0]["path"], json!(directory(&root).await.unwrap()));
        for invalid in ["stop", "released", "wrong"] {
            assert!(
                confirm(&app, invalid, ACQUIRE, &args, &response)
                    .await
                    .is_err()
            );
        }
        source["path"] = json!(data);
        assert!(
            confirm(&app, "accepted", PREPARE, &args, &answer(&source))
                .await
                .is_err()
        );
        task.abort();
    }
}
