//! One bounded, lazy pass over complete texts at completion, outside the write transaction.
use super::*;
use sha2::{Digest, Sha256};

const BUDGET: usize = 32 * 1024;
const MAX_MESSAGE: usize = 16 * 1024;

#[derive(Default)]
pub(crate) struct Counts {
    input: Option<i64>,
    output: Option<i64>,
    parts: Vec<(String, i64)>,
}

pub(crate) async fn prepare(
    pool: &SqlitePool,
    job: &str,
    selection: &Value,
    snapshot: &Value,
) -> Result<Option<Counts>> {
    if !matches!(
        snapshot["state"].as_str(),
        Some("succeeded" | "cancelled" | "failed")
    ) || snapshot["stopConfirmed"] != true
        || recovery::uncertain(snapshot)
    {
        return Ok(None);
    }
    let Some(model) = selection["model"].as_str().filter(|m| {
        matches!(
            tiktoken_rs::tokenizer::get_tokenizer(m),
            Some(
                tiktoken_rs::tokenizer::Tokenizer::O200kBase
                    | tiktoken_rs::tokenizer::Tokenizer::Cl100kBase
            )
        )
    }) else {
        return Ok(None);
    };
    let usage = &snapshot["result"]["usage"];
    let missing = !["inputTokens", "outputTokens", "totalTokens"]
        .iter()
        .any(|k| usage[k].is_u64());
    let Some((prompt, tools)) = sqlx::query_as::<_, (Option<String>, bool)>(
        "SELECT CASE WHEN ? AND length(CAST(text AS BLOB))<=? THEN text END, COALESCE(p.tokenize,0)
         FROM jobs j JOIN chats c ON c.id=j.chat LEFT JOIN diagnostic_policy p ON p.owner=c.owner
         WHERE j.id=? AND NOT EXISTS(SELECT 1 FROM diagnostic_local WHERE job=j.id)",
    )
    .bind(missing)
    .bind(MAX_MESSAGE as i64)
    .bind(job)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let answer = snapshot["result"]["text"]
        .as_str()
        .filter(|s| {
            missing
                && !s.is_empty()
                && s.len() <= MAX_MESSAGE
                && snapshot["coverage"]["messages"] != "truncated"
        })
        .map(str::to_owned);
    let mut budget =
        BUDGET - prompt.as_ref().map_or(0, String::len) - answer.as_ref().map_or(0, String::len);
    let mut parts = HashMap::new();
    if tools {
        for tool in snapshot["tools"].as_array().into_iter().flatten() {
            if parts.len() >= 128 || budget == 0 {
                break;
            }
            for (k, key) in [("input", "inputMetrics"), ("output", "outputMetrics")] {
                let m = &tool[key];
                if m["bytes"]
                    .as_u64()
                    .is_none_or(|n| n > 8192 || n > budget as u64)
                    || m["tokenSource"] != "estimated"
                    || m["headBytes"].is_number()
                    || tool.get(k).is_none()
                    || k == "output" && tool["truncated"] == true
                    || k == "input" && tool["inputPreview"].is_string()
                {
                    continue;
                }
                let Some(digest) = m["sha256"]
                    .as_str()
                    .filter(|d| d.len() == 64 && !parts.contains_key(*d))
                else {
                    continue;
                };
                let text = if k == "input" {
                    tool[k].to_string()
                } else if let Some(t) = tool[k].as_str() {
                    t.to_owned()
                } else {
                    continue;
                };
                if text.is_empty()
                    || text.len() > budget
                    || text.len() > 8192
                    || m["bytes"] != text.len()
                    || format!("{:x}", Sha256::digest(&text)) != digest
                {
                    continue;
                }
                budget -= text.len();
                parts.insert(digest.to_owned(), text);
            }
        }
    }
    if prompt.is_none() && answer.is_none() && parts.is_empty() {
        return Ok(None);
    }
    let model = model.to_owned();
    Ok(tokio::task::spawn_blocking(move || {
        let bpe = tiktoken_rs::bpe_for_model(&model).ok()?;
        let count = |s: &str| i64::try_from(bpe.count_ordinary(s)).ok();
        Some(Counts {
            input: prompt.as_deref().and_then(count),
            output: answer.as_deref().and_then(count),
            parts: parts
                .into_iter()
                .filter_map(|(digest, text)| Some((digest, count(&text)?)))
                .collect(),
        })
    })
    .await
    .ok()
    .flatten())
}

impl Counts {
    pub(crate) async fn save(self, db: &mut SqliteConnection, job: &str) -> Result<()> {
        sqlx::query("INSERT OR IGNORE INTO diagnostic_local(job,input,output) VALUES(?,?,?)")
            .bind(job)
            .bind(self.input)
            .bind(self.output)
            .execute(&mut *db)
            .await?;
        for (digest, tokens) in self.parts {
            sqlx::query(
                "UPDATE diagnostic_parts SET token_source='tokenizer',tokens=?
                WHERE token_source='estimated' AND digest=? AND terminal
                AND call IN (SELECT seq FROM diagnostic_calls WHERE job=?)",
            )
            .bind(tokens)
            .bind(digest)
            .bind(job)
            .execute(&mut *db)
            .await?;
        }
        Ok(())
    }
}
