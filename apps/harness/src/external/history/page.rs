//! Signed seek positions bind one user, principal, installation, filter and
//! high-water mark. No transcript excerpts or access grants go in a cursor.
use super::*;
use crate::providers::fingerprint;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Position {
    pub time: String,
    pub chat: String,
    pub job: String,
    pub seq: i64,
    pub offset: usize,
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    watermark: i64,
    expires: i64,
    position: Position,
}

pub(super) struct Page {
    cursor: Cursor,
    snapshot: String,
    limit: usize,
    items: Vec<Value>,
    bytes: usize,
    more: bool,
    last: Position,
}

fn expired() -> Fault {
    Fault(
        StatusCode::GONE,
        "cursor_expired",
        "Restart the history query.",
    )
}

pub(in crate::external) fn signed(value: &Value) -> String {
    // Each process has its own cursor lifetime. A restart invalidates old cursors.
    static KEY: OnceLock<String> = OnceLock::new();
    let key = KEY.get_or_init(crate::id);
    fingerprint(&json!([key, value]))
}

impl Page {
    pub async fn new(
        db: &mut sqlx::SqliteConnection,
        caller: &Caller,
        op: &str,
        input: &Value,
    ) -> Result<Self> {
        let limit = if input["limit"].is_null() {
            50
        } else {
            input["limit"]
                .as_u64()
                .filter(|n| (1..=200).contains(n))
                .ok_or_else(invalid)? as usize
        };
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let mut query = input.clone();
        let raw = query
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("cursor")
            .unwrap_or(Value::Null);
        let (cursor, proof) = if raw.is_null() {
            let watermark = sqlx::query_scalar("SELECT revision FROM history_clock")
                .fetch_one(db)
                .await?;
            (
                Cursor {
                    watermark,
                    expires: now + 900,
                    position: Position::default(),
                },
                None,
            )
        } else {
            let (wire, proof) = raw
                .as_str()
                .filter(|s| s.len() <= 16_384)
                .and_then(|s| s.split_once('.'))
                .ok_or_else(expired)?;
            let bytes = URL_SAFE_NO_PAD.decode(wire).map_err(|_| expired())?;
            let cursor = serde_json::from_slice::<Cursor>(&bytes).map_err(|_| expired())?;
            if cursor.expires <= now {
                return Err(expired());
            }
            (cursor, Some(proof))
        };
        let snapshot = signed(&json!([
            caller.user,
            caller.actor["principalId"],
            caller.provider,
            op,
            query,
            cursor.expires,
            cursor.watermark
        ]));
        if let Some(proof) = proof
            && signed(&json!([snapshot, cursor.position])) != proof
        {
            return Err(expired());
        }
        Ok(Self {
            cursor,
            snapshot,
            limit,
            items: vec![],
            bytes: 0,
            more: false,
            last: Position::default(),
        })
    }

    pub fn from(&self) -> &Position {
        &self.cursor.position
    }
    pub fn watermark(&self) -> i64 {
        self.cursor.watermark
    }

    pub fn offer(&mut self, value: Value, position: Position) -> Result<bool> {
        let bytes = serde_json::to_vec(&value).map_err(|_| unavailable())?.len() + 1;
        if bytes > 256 * 1024 {
            return Err(budget());
        }
        if self.items.len() >= self.limit || self.bytes + bytes > 1000 * 1024 {
            self.more = true;
            return Ok(false);
        }
        self.items.push(value);
        self.bytes += bytes;
        self.last = position;
        Ok(true)
    }

    pub fn finish(mut self, key: &str) -> Result<Value> {
        let next = if self.more {
            self.cursor.position = self.last;
            let proof = signed(&json!([self.snapshot, self.cursor.position]));
            let encoded = URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&self.cursor).map_err(|_| unavailable())?);
            Some(format!("{encoded}.{proof}"))
        } else {
            None
        };
        // Rows modified after the watermark are skipped even when still visible.
        // Never reconstruct deleted or edited data from an old cursor.
        Ok(
            json!({(key):self.items,"nextCursor":next,"snapshotId":self.snapshot,
            "highWater":self.cursor.watermark.to_string(),"coverage":{"state":"partial","reasons":[
                "Public transcript only. Tool payloads, native state and rows changed since the first page are omitted."
            ]}}),
        )
    }
}
