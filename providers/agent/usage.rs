//! Each adapter emits a replacement run subtotal and optionally one identified request.
//! Replay replaces totals. A request index is local to this run and increases monotonically.
use super::*;

const MAX_REQUESTS: usize = 512;

pub(super) fn observe(snapshot: &mut Value, data: &Value) {
    if let Some(index) = data["request"]["index"].as_u64() {
        // The journal can drop request rows to fit a bounded snapshot.
        // Keep the replay cursor independent of the retained array.
        let previous = snapshot["lastUsageIndex"].as_u64().unwrap_or_default();
        if index <= previous {
            return;
        }
        snapshot["lastUsageIndex"] = json!(index);
        if let Some(fields) = snapshot.as_object_mut() {
            let rows = fields.entry("modelRequests").or_insert_with(|| json!([]));
            if let Some(rows) = rows.as_array_mut()
                && rows.len() < MAX_REQUESTS
            {
                rows.push(data["request"].clone());
            } else {
                snapshot["requestsTruncated"] = json!(true);
            }
        }
    }
    if data["requestsIncomplete"] == true {
        snapshot["requestsTruncated"] = json!(true);
    }
    if data["usage"].is_object() {
        snapshot["modelUsage"] = data["usage"].clone();
    }
}

#[test]
fn replay_and_child_usage_do_not_inflate_totals() {
    let mut snapshot = json!({});
    for (agent, index, input) in [
        ("root", 1, 5),
        ("root", 2, 12),
        ("root", 2, 12),
        ("root", 1, 5),
        ("child", 3, 20),
    ] {
        super::project(
            &mut snapshot,
            "usage.updated",
            &json!({"agentId":agent}),
            &json!({"usage":{"inputTokens":input,"requestCount":index},"request":{"index":index}}),
        )
        .unwrap();
    }
    assert_eq!(snapshot["modelUsage"]["inputTokens"], 12);
    assert_eq!(snapshot["modelRequests"].as_array().unwrap().len(), 2);
}

#[test]
fn replay_after_request_limit_cannot_replace_newer_totals() {
    let mut snapshot = json!({});
    for index in (1..=MAX_REQUESTS + 2).chain([MAX_REQUESTS + 1]) {
        observe(
            &mut snapshot,
            &json!({"usage":{"totalTokens":index},"request":{"index":index}}),
        );
    }
    assert_eq!(
        snapshot["modelRequests"].as_array().unwrap().len(),
        MAX_REQUESTS
    );
    assert_eq!(snapshot["requestsTruncated"], true);
    assert_eq!(snapshot["modelUsage"]["totalTokens"], MAX_REQUESTS + 2);
}
