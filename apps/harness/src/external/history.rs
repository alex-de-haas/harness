//! Owner-only, read-only Core history. Operations see one SQLite snapshot,
//! then validate access and source identity once more at delivery.
use super::*;
use futures_util::TryStreamExt;
pub(super) use page::signed;
use page::{Page, Position};
use sqlx::SqliteConnection;
use unicode_normalization::UnicodeNormalization;

mod page;
mod projection;
#[cfg(test)]
mod tests;

const KINDS: [&str; 5] = ["message", "tool_call", "tool_result", "run_state", "usage"];

pub(super) fn attachment(id: &str, name: &str, mime: &str, size: i64) -> Value {
    json!({"type":"attachment","attachmentId":id,"revision":"1","name":name,"mediaType":mime,"sizeBytes":size})
}

fn qualified<'a>(caller: &Caller, reference: &'a Value) -> Result<&'a str> {
    if !same_provider(&caller.provider, &reference["provider"]) {
        return Err(missing());
    }
    reference["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}

fn resources(caller: &Caller, ids: &[&str]) -> Result<()> {
    if caller.actor["resourceIds"] != json!(ids) {
        return Err(denied());
    }
    Ok(())
}

pub(super) async fn dispatch(app: &App, caller: &Caller, op: &str, input: &Value) -> Result<Value> {
    let mut db = app.db.begin().await?;
    let result = match op {
        "capabilities" => {
            resources(caller, &[])?;
            json!({"version":1,"entryKinds":KINDS,"extensions":[],"maxPageSize":200,
                "snapshotLifetimeSeconds":900,"changeRetentionSeconds":0})
        }
        "conversations.query" | "search" => {
            resources(caller, &[])?;
            if !same_provider(&caller.provider, &input["provider"]) {
                return Err(missing());
            }
            let page = Page::new(&mut db, caller, op, input).await?;
            if op == "search" {
                entries(&mut db, caller, input, None, page).await?
            } else {
                list(&mut db, caller, input, page).await?
            }
        }
        "conversations.get" | "entries.query" => {
            let chat = qualified(caller, &input["conversation"])?;
            resources(caller, &[chat])?;
            let sql = format!("{CHATS} AND c.id=?");
            let row = sqlx::query(&sql)
                .bind(&caller.user)
                .bind(chat)
                .fetch_one(&mut *db)
                .await?;
            if op == "conversations.get" {
                projection::conversation(caller, &row)?
            } else {
                let page = Page::new(&mut db, caller, op, input).await?;
                entries(&mut db, caller, input, Some(chat), page).await?
            }
        }
        "entries.get" => {
            let chat = qualified(caller, &input["entry"]["conversation"])?;
            let id = input["entry"]["id"].as_str().ok_or_else(invalid)?;
            resources(caller, &[chat, id])?;
            let sql = format!("{FIELDS} {JOBS} {VISIBLE} AND c.id=? AND j.id=?");
            let row = sqlx::query(&sql)
                .bind(&caller.user)
                .bind(chat)
                .bind(job_id(id))
                .fetch_one(&mut *db)
                .await?;
            let entry = projection::entries(caller, &row)?
                .into_iter()
                .find(|e| e["ref"]["id"] == id)
                .ok_or_else(missing)?;
            if !input["expectedRevision"].is_null()
                && entry["revision"] != input["expectedRevision"]
            {
                return Err(stale());
            }
            entry
        }
        _ => return Err(missing()),
    };
    db.commit().await?;
    Ok(result)
}

fn job_id(id: &str) -> &str {
    id.split_once(':').map_or(id, |p| p.0)
}

fn stale() -> Fault {
    Fault(
        StatusCode::CONFLICT,
        "revision_conflict",
        "Read the current history revision.",
    )
}

fn fold(text: &str) -> String {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .replace('ß', "ss")
        .replace('ς', "σ")
}

const CHATS:&str="SELECT c.id,c.title,h.revision,h.created,h.updated,
  (SELECT json_group_array(DISTINCT j.session_id) FROM jobs j
   WHERE j.chat=c.id AND j.session_id IS NOT NULL AND (j.command IS NOT NULL OR j.snapshot IS NOT NULL)) AS sessions
  FROM chats c JOIN history_chats h ON h.chat=c.id WHERE c.owner=?";

async fn list(
    db: &mut SqliteConnection,
    caller: &Caller,
    input: &Value,
    mut page: Page,
) -> Result<Value> {
    let title = if input["title"].is_null() {
        String::new()
    } else {
        fold(
            input["title"]
                .as_str()
                .filter(|s| s.encode_utf16().count() <= 512)
                .ok_or_else(invalid)?,
        )
    };
    let sql = format!(
        "{CHATS} AND h.revision<=? AND (?='' OR h.updated<? OR (h.updated=? AND c.id>?))
                      ORDER BY h.updated DESC,c.id"
    );
    let start = page.from();
    let mut rows = sqlx::query(&sql)
        .bind(&caller.user)
        .bind(page.watermark())
        .bind(start.time.clone())
        .bind(start.time.clone())
        .bind(start.time.clone())
        .bind(start.chat.clone())
        .fetch(db);
    while let Some(row) = rows.try_next().await? {
        if !title.is_empty() && !fold(row.get("title")).contains(&title) {
            continue;
        }
        let pos = Position {
            time: row.get("updated"),
            chat: row.get("id"),
            ..Default::default()
        };
        if !page.offer(projection::conversation(caller, &row)?, pos)? {
            break;
        }
    }
    page.finish("conversations")
}

// Only bound, publicly visible input and output metadata. Input BLOBs, tool
// arguments/results and storage paths never enter the response projection.
const FIELDS:&str="SELECT c.id AS chat,c.title,j.id,j.seq,j.text,j.state,CASE WHEN j.state='succeeded' AND j.pending>0 THEN
         EXISTS(SELECT 1 FROM open_decisions d WHERE d.id=j.id) ELSE 0 END AS question_open,j.snapshot,h.created,h.updated,h.revision,
    (SELECT json_group_array(json_array(f.id,f.name,f.mime,length(f.data)) ORDER BY f.position)
     FROM message_files f WHERE f.job=j.id AND f.owner=c.owner) AS inputs,
    (SELECT json_group_array(json_array(o.id,o.name,o.mime,o.size) ORDER BY o.rowid)
     FROM outputs o WHERE o.job=j.id AND o.state='ready') AS outputs,
    (SELECT json_group_array(json_array(l.source,l.anchor,json_object('role','user','id',r.id,'text',r.text,'failed',r.state='failed')) ORDER BY r.seq)
     FROM live_inputs l CROSS JOIN jobs r ON r.id=l.job WHERE l.source=j.id AND r.chat=c.id AND r.state<>'queued') AS applied";
const JOBS: &str = "FROM jobs j JOIN chats c ON c.id=j.chat JOIN history_jobs h ON h.job=j.id";
// Drive cross-chat searches from the time index so SQLite can stop when
// the requested page is full without sorting every stored snapshot first.
const SEARCH: &str = "FROM history_jobs h INDEXED BY history_search_time
    CROSS JOIN jobs j ON j.id=h.job CROSS JOIN chats c ON c.id=j.chat";
const VISIBLE: &str = "WHERE c.owner=? AND j.state<>'queued' AND NOT EXISTS (SELECT 1 FROM live_inputs WHERE job=j.id)";

fn kinds(input: &Value, search: bool) -> Result<Vec<&str>> {
    if input["kinds"].is_null() {
        return Ok(if search {
            vec!["message"]
        } else {
            KINDS.to_vec()
        });
    }
    input["kinds"]
        .as_array()
        .filter(|a| (1..=6).contains(&a.len()))
        .ok_or_else(invalid)?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|k| KINDS.contains(k) || *k == "extension")
                .ok_or_else(invalid)
        })
        .collect()
}

fn words(input: &Value) -> Result<Vec<String>> {
    let q = input["q"]
        .as_str()
        .filter(|q| q.encode_utf16().count() <= 512)
        .ok_or_else(invalid)?;
    let terms: Vec<_> = fold(q).split_whitespace().map(str::to_owned).collect();
    if !(1..=16).contains(&terms.len()) {
        return Err(invalid());
    }
    Ok(terms)
}

fn hit(item: &Value, terms: &[String], title: &str) -> Option<Value> {
    let text = item["data"]["parts"]
        .as_array()?
        .iter()
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let normalized = fold(&text);
    if !terms.iter().all(|term| normalized.contains(term)) {
        return None;
    }
    let excerpt: String = text.chars().take(250).collect();
    Some(
        json!({"entry":item["ref"],"revision":item["revision"],"updatedAt":item["updatedAt"],
             "observedAt":crate::now(),"excerpt":excerpt,"conversationTitle":title}),
    )
}

async fn entries(
    db: &mut SqliteConnection,
    caller: &Caller,
    input: &Value,
    chat: Option<&str>,
    mut page: Page,
) -> Result<Value> {
    let search = chat.is_none();
    let allowed = kinds(input, search)?;
    let start = page.from();
    let mut terms = vec![];
    // All entries in a run share one publication time and begin with its
    // UUID. Thus run order + local entry ID is Core's global search order.
    let sql;
    let query = if let Some(chat) = chat {
        sql = format!(
            "{FIELDS} {JOBS} {VISIBLE} AND h.revision<=? AND c.id=? AND j.seq>=? ORDER BY j.seq"
        );
        sqlx::query(&sql)
            .bind(&caller.user)
            .bind(page.watermark())
            .bind(chat)
            .bind(start.seq)
    } else {
        terms = words(input)?;
        let ids = if input["conversations"].is_null() {
            None
        } else {
            let refs = input["conversations"]
                .as_array()
                .filter(|a| a.len() <= 100)
                .ok_or_else(invalid)?;
            let ids = refs
                .iter()
                .map(|c| qualified(caller, c))
                .collect::<Result<Vec<_>>>()?;
            Some(json!(ids).to_string())
        };
        sql=format!("{FIELDS} {SEARCH} {VISIBLE} AND h.revision<=? AND (? IS NULL OR c.id IN (SELECT value FROM json_each(?)))
            AND (?='' OR h.updated<? OR (h.updated=? AND (c.id,j.id)>=(?,?))) ORDER BY h.updated DESC,c.id,j.id");
        sqlx::query(&sql)
            .bind(&caller.user)
            .bind(page.watermark())
            .bind(ids.clone())
            .bind(ids)
            .bind(start.time.clone())
            .bind(start.time.clone())
            .bind(start.time.clone())
            .bind(start.chat.clone())
            .bind(start.job.clone())
    };
    let mut rows = query.fetch(db);
    'jobs: while let Some(row) = rows.try_next().await? {
        let mut items = projection::entries(caller, &row)?;
        if search {
            items.sort_by(|a, b| a["ref"]["id"].as_str().cmp(&b["ref"]["id"].as_str()))
        }
        let seq = row.get::<i64, _>("seq");
        let offset = if page.from().seq == seq {
            page.from().offset
        } else {
            0
        };
        for (index, item) in items.into_iter().enumerate().skip(offset) {
            if !allowed.iter().any(|k| item["data"]["kind"] == *k) {
                continue;
            }
            let value = if search {
                let Some(hit) = hit(&item, &terms, row.get("title")) else {
                    continue;
                };
                hit
            } else {
                item
            };
            let pos = Position {
                seq,
                offset: index + 1,
                chat: row.get("chat"),
                time: row.get("updated"),
                job: row.get("id"),
            };
            if !page.offer(value, pos)? {
                break 'jobs;
            }
        }
    }
    page.finish(if search { "hits" } else { "entries" })
}

// Core authorization can take a network round trip. Check the exact source
// revisions again afterwards. Never deliver deleted or reassigned content.
pub(super) async fn current(app: &App, caller: &Caller, op: &str, value: &Value) -> Result<()> {
    let list = match op {
        "capabilities" => return Ok(()),
        "conversations.get" | "entries.get" => std::slice::from_ref(value),
        "conversations.query" => value["conversations"].as_array().ok_or_else(unavailable)?,
        "entries.query" => value["entries"].as_array().ok_or_else(unavailable)?,
        "search" => value["hits"].as_array().ok_or_else(unavailable)?,
        _ => return Err(missing()),
    };
    let refs = list
        .iter()
        .map(|item| {
            if op.starts_with("conversations.") {
                json!([item["ref"]["id"], null, item["revision"]])
            } else {
                let r = if op == "search" {
                    &item["entry"]
                } else {
                    &item["ref"]
                };
                json!([
                    r["conversation"]["id"],
                    job_id(r["id"].as_str().unwrap_or_default()),
                    item["revision"]
                ])
            }
        })
        .collect::<Vec<_>>();
    if refs.is_empty() {
        return Ok(());
    }
    let found:i64=sqlx::query_scalar("SELECT COUNT(*) FROM json_each(?) v
        JOIN chats c ON c.id=(v.value->>0) JOIN history_chats h ON h.chat=c.id
        LEFT JOIN jobs j ON j.chat=c.id AND j.id=(v.value->>1) LEFT JOIN history_jobs r ON r.job=j.id
        WHERE c.owner=? AND CAST((CASE WHEN v.value->>1 IS NULL THEN h.revision ELSE r.revision END) AS TEXT)=(v.value->>2)")
        .bind(json!(refs).to_string()).bind(&caller.user).fetch_one(&app.db).await?;
    if found != refs.len() as i64 {
        return Err(stale());
    }
    Ok(())
}
