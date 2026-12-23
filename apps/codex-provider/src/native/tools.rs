use super::*;

pub(super) fn recognized(kind: &str) -> bool {
    matches!(
        kind,
        "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "webSearch"
            | "collabAgentToolCall"
    )
}

// Measure the complete UTF-8 payload before retaining a diagnostic preview.
// Agent input and answers are not routed through this clipping function.
fn preview(text: &str) -> (String, Value) {
    let mut metrics = json!({
        "bytes":text.len(), "tokens":text.len().div_ceil(4), "tokenSource":"estimated",
        "sha256":format!("{:x}",Sha256::digest(text))
    });
    if text.len() <= 8192 {
        return (text.to_owned(), metrics);
    }
    let head = text.floor_char_boundary(6144);
    let tail = text.ceil_char_boundary(text.len() - 2048);
    metrics["headBytes"] = json!(head);
    (format!("{}{}", &text[..head], &text[tail..]), metrics)
}

fn name(item: &Value) -> String {
    let tool = item["tool"].as_str().unwrap_or("Tool");
    let name = match item["type"].as_str() {
        Some("commandExecution") => "Command".to_owned(),
        Some("fileChange") => "FileChange".to_owned(),
        Some("webSearch") => "WebSearch".to_owned(),
        Some("mcpToolCall") => format!(
            "mcp__{}__{}",
            item["server"].as_str().unwrap_or("App"),
            tool
        ),
        _ => tool.to_owned(),
    };
    name.chars().take(256).collect()
}

pub(super) fn start(item: &Value, id: &str) -> Value {
    let input = match item["type"].as_str() {
        Some("commandExecution") => json!({"command":item["command"]}),
        Some("fileChange") => json!({"changes":item["changes"]}),
        Some("webSearch") => json!({"query":item["query"]}),
        Some("collabAgentToolCall") => json!({"prompt":item["prompt"]}),
        _ => item["arguments"].clone(),
    };
    let (text, metrics) = preview(&input.to_string());
    let mut data =
        json!({"toolCallId":id, "name":name(item), "state":"running","inputMetrics":metrics});
    if metrics["headBytes"].is_number() {
        data["input"] = json!({"truncated":true});
        data["inputPreview"] = Value::String(text);
    } else {
        data["input"] = input;
    }
    event("tool.started", data)
}

fn output(item: &Value) -> String {
    if name(item).ends_with("environment_setup") {
        return "[Private setup result omitted]".to_owned();
    }
    let value = match item["type"].as_str() {
        Some("commandExecution") => &item["aggregatedOutput"],
        Some("fileChange") if item["error"].is_null() => &Value::Null,
        Some("webSearch") => &item["results"],
        Some("dynamicToolCall") => &item["contentItems"],
        Some("collabAgentToolCall") => &item["agentsStates"],
        _ if !item["error"].is_null() => &item["error"]["message"],
        _ => &item["result"]["content"],
    };
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|x| match x["type"].as_str() {
                Some("inputText" | "text") => x["text"].as_str().unwrap_or("").to_owned(),
                Some("inputImage" | "inputAudio" | "image" | "audio" | "resource") => {
                    "[Binary content omitted]".to_owned()
                }
                _ => x.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => value.to_string(),
    }
}

pub(super) fn end(item: &Value, id: &str) -> Value {
    let command = item["type"] == "commandExecution";
    let state = match item["status"].as_str() {
        Some("cancelled" | "canceled" | "interrupted") => "cancelled",
        Some("declined" | "failed") => "failed",
        _ if !item["error"].is_null()
            || item["success"] == false
            || command && item["exitCode"].as_i64().is_some_and(|code| code != 0) =>
        {
            "failed"
        }
        Some("completed") => "completed",
        _ if item["type"] == "webSearch" => "completed",
        _ => "unknown",
    };
    let changes =
        (item["type"] == "fileChange" && state == "completed" && item["truncated"] != true)
            .then(|| {
                item["changes"]
                    .as_array()
                    .and_then(|files| crate::file_changes::Changes::collect(files))
            })
            .flatten();
    let (text, metrics) = preview(&output(item));
    let clipped = metrics["headBytes"].is_number()
        || item["truncated"] == true
        || item["aggregatedOutputTruncated"] == true;
    let mut data = json!({"toolCallId":id,"name":name(item),"state":state,
        "output":text,"outputMetrics":metrics,"truncated":clipped});
    if item["aggregatedOutputTruncated"] == true || item["truncated"] == true {
        data["responseTruncated"] = json!(true);
    }
    if item["type"] == "fileChange" && item["error"].is_null() {
        // The diff is the input. The completion only reports its outcome.
        data = json!({"toolCallId":id,"name":"FileChange","state":state});
    }
    if let Some(summary) = changes {
        data["fileChanges"] = json!(summary);
    }
    if command {
        data["command"] = json!({"status":state});
        if let Some(code) = item["exitCode"].as_i64() {
            data["command"]["exitCode"] = json!(code);
        }
    }
    if let Some(ms) = item["durationMs"].as_u64() {
        data["durationMs"] = json!(ms);
        if command {
            data["command"]["durationMs"] = json!(ms);
        }
    }
    event("tool.completed", data)
}

#[test]
fn completed_file_counts_survive_clipping_and_rejected_patches_do_not_count() {
    let mut item = json!({"type":"fileChange","status":"completed","changes":[
        {"kind":{"type":"add"},"path":"src/a","diff":"abc\n".repeat(3000)},
        {"kind":{"type":"update"},"path":"src/b","diff":"@@ -1 +1 @@\n-a\n+b\n"}
    ]});
    let event = end(&item, "change");
    let data = &event["data"];
    assert!(data.get("output").is_none());
    assert!(
        start(&item, "change")["data"]["inputMetrics"]["bytes"]
            .as_u64()
            .unwrap()
            > 8192
    );
    assert_eq!(
        data["fileChanges"]["lines"],
        json!({"additions":3001,"deletions":1})
    );
    assert_eq!(data["fileChanges"]["files"][1]["lines"]["deletions"], 1);
    assert!(!data["fileChanges"].to_string().contains("abc"));
    item["status"] = json!("declined");
    assert!(end(&item, "change")["data"]["fileChanges"].is_null());
}

#[test]
fn utf8_metrics_cover_original_content() {
    let text = format!("🧪{}{}", "😃".repeat(2200), "!");
    let (part, metrics) = preview(&text);
    assert_eq!(metrics["bytes"], text.len());
    assert_eq!(metrics["headBytes"], 6144);
    assert!(part.len() <= 8192 && part.starts_with('🧪') && part.ends_with('!'));
    let call = start(
        &json!({"type":"dynamicToolCall","arguments":{"value":text}}),
        "call",
    );
    assert_eq!(call["data"]["input"], json!({"truncated":true}));
    assert!(call["data"]["inputPreview"].is_string());
}
