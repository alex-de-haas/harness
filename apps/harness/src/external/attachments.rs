//! Return a bounded slice of an immutable file disclosed in one owned entry.
//! Core manages download handles. Paths and credentials never leave Harness.
use super::*;
use std::io::SeekFrom;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

#[derive(PartialEq)]
struct File {
    part: Value,
    digest: String,
    storage: Option<String>,
}

async fn resolve(app: &App, caller: &Caller, input: &Value) -> Result<File> {
    let entry = &input["entry"];
    let conversation = &entry["conversation"];
    let chat = conversation["id"].as_str().ok_or_else(invalid)?;
    let id = entry["id"].as_str().ok_or_else(invalid)?;
    let file = input["attachmentId"].as_str().ok_or_else(invalid)?;
    if caller.actor["resourceIds"] != json!([chat, id, file]) {
        return Err(denied());
    }
    if input["revision"] != "1" || !same_provider(&caller.provider, &conversation["provider"]) {
        return Err(missing());
    }
    let row=sqlx::query("SELECT f.name,f.mime,length(f.data) AS size,f.digest,NULL AS storage_key
        FROM message_files f JOIN jobs j ON j.id=f.job JOIN chats c ON c.id=j.chat
        WHERE c.owner=?1 AND f.owner=c.owner AND c.id=?2 AND j.id=?3 AND f.id=?4 AND j.state!='queued'
        UNION ALL SELECT o.name,o.mime,o.size,o.digest,o.storage_key
        FROM outputs o JOIN jobs j ON j.id=o.job JOIN chats c ON c.id=j.chat
        WHERE c.owner=?1 AND c.id=?2 AND (j.id||':output:'||o.id)=?3 AND o.id=?4
        AND o.state='ready' AND j.state!='queued'")
        .bind(&caller.user).bind(chat).bind(id).bind(file).fetch_one(&app.db).await?;
    let part = history::attachment(file, row.get("name"), row.get("mime"), row.get("size"));
    Ok(File {
        part,
        digest: row.get("digest"),
        storage: row.get("storage_key"),
    })
}

pub(super) async fn dispatch(
    app: &App,
    caller: &Caller,
    op: &str,
    input: &Value,
) -> Result<Response> {
    let file = resolve(app, caller, input).await?;
    let response = if op == "attachments.resolve" {
        let mut metadata = file.part.clone();
        metadata
            .as_object_mut()
            .ok_or_else(unavailable)?
            .remove("type");
        Json(metadata).into_response()
    } else {
        let offset = input["offset"].as_u64().ok_or_else(invalid)?;
        let length = input["length"].as_u64().ok_or_else(invalid)?;
        let size = file.part["sizeBytes"].as_u64().ok_or_else(unavailable)?;
        if length > LIMIT as u64
            || offset > size
            || length > size - offset
            || (length == 0 && size != 0)
        {
            return Err(Fault(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "invalid_range",
                "Invalid attachment byte range.",
            ));
        }
        let bytes = if let Some(key) = &file.storage {
            if !uuid::Uuid::try_parse(key).is_ok_and(|id| id.to_string() == *key) {
                return Err(unavailable());
            }
            let mut handle = tokio::fs::File::open(app.output_dir.join(key))
                .await
                .map_err(|_| missing())?;
            handle
                .seek(SeekFrom::Start(offset))
                .await
                .map_err(|_| unavailable())?;
            let mut data = vec![0; length as usize];
            handle
                .read_exact(&mut data)
                .await
                .map_err(|_| unavailable())?;
            data
        } else {
            sqlx::query_scalar::<_,Vec<u8>>("SELECT substr(data,?,?) FROM message_files WHERE id=? AND owner=? AND job=? AND digest=?")
                .bind(offset as i64+1).bind(length as i64)
                .bind(input["attachmentId"].as_str()).bind(&caller.user)
                .bind(input["entry"]["id"].as_str()).bind(&file.digest).fetch_one(&app.db).await?
        };
        if bytes.len() != length as usize {
            return Err(unavailable());
        }
        ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response()
    };
    caller.revalidate(app).await?;
    if resolve(app, caller, input).await? != file {
        return Err(missing());
    }
    Ok(response)
}
