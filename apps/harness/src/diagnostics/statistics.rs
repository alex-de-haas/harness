//! Bound the breakdown after aggregation, independently of the browser's page size.
use super::{Problem, Result, SqliteConnection, SqlitePool, Value, bad, json};
use serde::Deserialize;
use sqlx::{Row, sqlite::SqliteRow};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Query {
    workspace_id: Option<String>,
    chat_id: Option<String>,
    turn_id: Option<String>,
    from_turn_id: Option<String>,
    to_turn_id: Option<String>,
    group_by: Option<Group>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Group {
    Chat,
    Turn,
    Tool,
    Model,
}

impl Group {
    fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Turn => "turn",
            Self::Tool => "tool",
            Self::Model => "model",
        }
    }
}

async fn turn(db: &mut SqliteConnection, chat: &str, id: &str) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT seq FROM diagnostic_turns WHERE chat=? AND id=?")
            .bind(chat)
            .bind(id)
            .fetch_one(db)
            .await?,
    )
}

impl Query {
    async fn bounds(&self, db: &mut SqliteConnection) -> Result<(i64, i64)> {
        let chat = self.chat_id.as_deref();
        match (chat, &self.turn_id, &self.from_turn_id, &self.to_turn_id) {
            (_, None, None, None) => Ok((0, i64::MAX)),
            (Some(chat), Some(id), None, None) => {
                let seq = turn(db, chat, id).await?;
                Ok((seq, seq))
            }
            (Some(chat), None, Some(start), Some(end)) => {
                let start = turn(db, chat, start).await?;
                let end = turn(db, chat, end).await?;
                if start > end {
                    return Err(bad());
                }
                Ok((start, end))
            }
            _ => Err(bad()),
        }
    }
}

fn metrics(row: Option<&SqliteRow>) -> Result<Value> {
    let value = |key: &str| -> Result<Option<i64>> {
        Ok(row
            .map(|r| r.try_get::<Option<i64>, _>(key))
            .transpose()?
            .flatten())
    };
    let count = |key: &str| -> Result<i64> { Ok(value(key)?.unwrap_or(0)) };
    let mut result = json!({
        "calls":count("calls")?, "errors":count("errors")?,
        "truncations":count("truncations")?, "repeats":count("repeats")?,
        "argumentBytes":value("input_bytes")?, "resultBytes":value("output_bytes")?,
        "argumentTokens":value("args")?, "resultTokens":value("result")?,
        "estimatedCalls":count("estimated_calls")?, "unknownSizeCalls":count("unknown_calls")?
    });
    let group = row
        .map(|r| r.try_get::<&str, _>("bucket"))
        .transpose()?
        .unwrap_or("total");
    if group != "tool" {
        result["turns"] = json!(count("turns")?);
        result["partialTurns"] = json!(count("partial")?);
        result["model"] = json!({
            "inputTokens": value("input")?, "outputTokens": value("output")?,
            "totalTokens": value("tokens")?, "reportedTokens":value("reported_tokens")?,
            "partialTurns":count("partial_usage")?, "tokenizedTurns":count("tokenized")?,
            "reasoningOutputTokens":value("reasoning")?, "turnsWithReasoningData":count("reasoning_turns")?,
            "cacheWriteInputTokens":value("written")?, "turnsWithWriteData":count("write_turns")?,
            "estimatedTurns": count("estimates")?, "estimatedTokens": count("estimated_tokens")?,
            "cachedInputTokens": value("cached")?, "turnsWithCacheData": count("cache_turns")?
        });
    }
    if let Some(row) = row {
        match group {
            "model" => {
                let key: Value = serde_json::from_str(row.try_get("key")?).map_err(|_| bad())?;
                result["provider"] = json!(key[0].as_str());
                result["modelName"] = json!(key[1].as_str());
            }
            "chat" => result["chatId"] = json!(row.try_get::<&str, _>("key")?),
            "turn" => {
                result["turnId"] = json!(row.try_get::<&str, _>("key")?);
                result["chatId"] = json!(row.try_get::<&str, _>("parent")?);
            }
            "tool" => {
                result["tool"] = json!(
                    row.try_get::<&str, _>("key")?
                        .chars()
                        .take(256)
                        .collect::<String>()
                )
            }
            _ => {}
        }
    }
    Ok(result)
}

pub(super) async fn report(pool: &SqlitePool, user: &str, args: &Value) -> Result<Value> {
    let query = Query::deserialize(args).map_err(|_| bad())?;
    let limit = query.limit.unwrap_or(10);
    let offset = query.offset.unwrap_or(0);
    if !(1..=50).contains(&limit)
        || args.as_object().is_none_or(|fields| {
            fields.values().any(|v| {
                v.is_null()
                    || v.as_str()
                        .is_some_and(|s| s.trim().is_empty() || s.len() > 128)
            })
        })
    {
        return Err(bad());
    }

    let mut tx = pool.begin().await?;
    let (area, default_group) = match (&query.chat_id, &query.workspace_id) {
        (Some(chat), None) => {
            sqlx::query("SELECT 1 FROM chats WHERE owner=? AND id=?")
                .bind(user)
                .bind(chat)
                .fetch_one(&mut *tx)
                .await?;
            (None, Group::Tool)
        }
        (None, Some(id)) => {
            let area: String =
                sqlx::query_scalar("SELECT id FROM areas WHERE owner=?1 AND (id=?2 OR core_id=?2)")
                    .bind(user)
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
            (Some(area), Group::Chat)
        }
        _ => {
            return Err(Problem(
                super::StatusCode::BAD_REQUEST,
                "Укажите только chatId или workspaceId",
            ));
        }
    };
    let (start, end) = query.bounds(&mut tx).await?;
    let group = query.group_by.unwrap_or(default_group);
    let rows = sqlx::query(concat!(
        include_str!("usage.sql"),
        include_str!("breakdown.sql")
    ))
    .bind(user)
    .bind(&query.chat_id)
    .bind(area)
    .bind(start)
    .bind(end)
    .bind(group.name())
    .bind(limit + 1)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let totals = metrics(rows.first())?;
    let rows = rows.get(1..).unwrap_or_default();
    let items = rows
        .iter()
        .take(limit as usize)
        .map(|row| metrics(Some(row)))
        .collect::<Result<Vec<_>>>()?;
    let next = (rows.len() > items.len()).then(|| u64::from(offset) + u64::from(limit));
    Ok(json!({"totals":totals,"groupBy":group.name(),"items":items,"nextOffset":next}))
}
