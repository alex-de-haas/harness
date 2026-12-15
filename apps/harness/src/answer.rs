//! A provider's result can refer to an existing assistant block, aggregate
//! several blocks, or be the only copy of the final response.
use super::{Value, recovery};

fn text(item: &Value) -> Option<&str> {
    item["text"].as_str().filter(|v| !v.is_empty())
}

fn messages(s: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    s["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| recovery::root(m) && m["role"] == "assistant" && text(m).is_some())
}

fn referenced(s: &Value, m: &Value) -> bool {
    s["result"]["messageId"]
        .as_str()
        .is_some_and(|id| m["id"] == id)
}

fn aggregate(s: &Value, result: &str) -> bool {
    messages(s)
        .filter_map(text)
        .collect::<Vec<_>>()
        .join("\n\n")
        == result
}

// Keep the original message ID when the provider completes a partial draft
// in the result. A replay may also have restored more than the clipped result.
pub fn message_text<'a>(s: &'a Value, m: &'a Value) -> Option<&'a str> {
    let draft = text(m)?;
    if m["role"] == "assistant"
        && recovery::root(m)
        && referenced(s, m)
        && let Some(result) = text(&s["result"])
        && result.len() > draft.len()
        && result.starts_with(draft)
        && !aggregate(s, result)
    {
        return Some(result);
    }
    Some(draft)
}

// Agent v2 may set messageId to the last block and text to the concatenation
// of all retained blocks. The latter can be clipped or missing a replayed prefix.
pub fn extra(s: &Value) -> Option<&str> {
    let result = text(&s["result"])?;
    if messages(s).any(|m| referenced(s, m))
        || messages(s).next_back().and_then(text) == Some(result)
        || aggregate(s, result)
    {
        return None;
    }
    Some(result)
}

pub fn target(s: &Value) -> Option<&Value> {
    messages(s)
        .find(|m| referenced(s, m))
        .or_else(|| messages(s).next_back())
}

pub fn last(s: &Value) -> Option<&str> {
    extra(s).or_else(|| message_text(s, target(s)?))
}

pub fn all(s: &Value) -> String {
    messages(s)
        .filter_map(|m| message_text(s, m))
        .chain(extra(s))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aggregate_is_not_a_message_or_a_last_answer() {
        let mut s = json!({"messages":[
            {"id":"a","role":"assistant","text":"Plan"},
            {"id":"sub","role":"assistant","text":"Private","source":{"agentId":"worker"}},
            {"id":"b","role":"assistant","text":"Done","source":{"agentId":"root"}},
            {"id":"c","role":"system","text":"Notice"}
        ]});
        for result in [
            json!({"messageId":"b","text":"Plan\n\nDone"}),
            json!({"messageId":"b","text":"Plan\n\nDo"}),
            json!({"text":"Plan\n\nDone"}),
            json!({"text":"Done"}),
            Value::Null,
        ] {
            s["result"] = result;
            assert_eq!(extra(&s), None);
            assert_eq!(crate::api::answer(&s), "Done");
            assert_eq!(all(&s), "Plan\n\nDone");
        }
    }

    #[test]
    fn result_can_complete_a_draft_or_provide_a_separate_final() {
        let mut s = json!({"messages":[{"id":"a","role":"assistant","text":"Draft"}],
            "result":{"messageId":"a","text":"Draft complete"}});
        assert_eq!(extra(&s), None);
        assert_eq!(last(&s), Some("Draft complete"));
        assert_eq!(all(&s), "Draft complete");
        s["result"] = json!({"messageId":"missing","text":"Final"});
        assert_eq!(extra(&s), Some("Final"));
        assert_eq!(last(&s), Some("Final"));
        assert_eq!(all(&s), "Draft\n\nFinal");
        s["messages"] = json!([]);
        assert_eq!(all(&s), "Final");
        assert_eq!(last(&s), Some("Final"));
    }
}
