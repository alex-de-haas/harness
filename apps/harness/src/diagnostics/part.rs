use super::*;
use sha2::{Digest, Sha256};

const HEAD: usize = 6 * 1024;
const TAIL: usize = 2 * 1024;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Measurement {
    bytes: i64,
    tokens: i64,
    token_source: String,
    sha256: String,
    head_bytes: Option<usize>,
}

impl Measurement {
    // Metrics are optional. A malformed provider sidecar must never stop
    // ingestion or turn a fragment into a purportedly complete payload.
    fn valid(&self, body: &str, input: bool) -> bool {
        const JS_MAX_SAFE: i64 = 9_007_199_254_740_991;
        (0..=JS_MAX_SAFE).contains(&self.bytes)
            && (0..=JS_MAX_SAFE).contains(&self.tokens)
            && matches!(
                self.token_source.as_str(),
                "reported" | "tokenizer" | "estimated"
            )
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && match self.head_bytes {
                Some(h) => {
                    self.bytes > (HEAD + TAIL) as i64
                        && body.is_char_boundary(h)
                        && (1..=HEAD).contains(&h)
                        && (1..=TAIL).contains(&(body.len() - h))
                }
                // JSON object keys and escaping may differ after decoding.
                None => {
                    self.bytes <= (HEAD + TAIL) as i64 && (input || self.bytes == body.len() as i64)
                }
            }
    }
}

pub(super) struct Part {
    text: String,
    metrics: Option<Measurement>,
    clipped: bool,
    summary: bool,
    head: Option<usize>,
}

impl Part {
    fn new(raw: &str, meta: &Value, input: bool, partial: bool, summary: bool) -> Self {
        let reported = serde_json::from_value::<Measurement>(meta.clone())
            .ok()
            .filter(|m| m.valid(raw, input) && (!partial || m.head_bytes.is_some()));
        let partial = partial
            || meta["headBytes"].is_number()
            || meta["bytes"].as_u64().is_some_and(|b| b > 8192);
        let metrics = reported.or_else(|| {
            (!partial && !summary).then(|| Measurement {
                bytes: raw.len() as i64,
                tokens: raw.len().div_ceil(4) as i64,
                token_source: "estimated".into(),
                sha256: format!("{:x}", Sha256::digest(raw)),
                head_bytes: None,
            })
        });
        let mut head = metrics.as_ref().and_then(|m| m.head_bytes);
        let text = if raw.len() > HEAD + TAIL {
            let start = raw.floor_char_boundary(HEAD);
            let end = raw.ceil_char_boundary(raw.len() - TAIL);
            head = Some(start);
            format!("{}{}", &raw[..start], &raw[end..])
        } else {
            raw.to_owned()
        };
        Self {
            text,
            metrics,
            clipped: partial || head.is_some(),
            summary,
            head,
        }
    }

    pub(super) fn input(tool: &Value) -> Option<Self> {
        if let Some(preview) = tool["inputPreview"].as_str() {
            return Some(Self::new(preview, &tool["inputMetrics"], true, true, false));
        }
        let value = tool.get("input")?;
        let sentinel = value["truncated"] == true
            && value.as_object()?.len() == 1
            && tool["inputMetrics"].is_null();
        Some(Self::new(
            &value.to_string(),
            &tool["inputMetrics"],
            true,
            sentinel,
            false,
        ))
    }

    pub(super) fn output(tool: &Value) -> Option<Self> {
        if let Some(text) = tool["output"].as_str() {
            Some(Self::new(
                text,
                &tool["outputMetrics"],
                false,
                tool["truncated"] == true,
                false,
            ))
        } else {
            tool["command"]["summary"]
                .as_str()
                .map(|text| Self::new(text, &Value::Null, false, false, true))
        }
    }

    pub(super) fn legacy(raw: &str, partial: bool, summary: bool) -> Self {
        let mut part = Self::new(raw, &Value::Null, false, partial, summary);
        // Keep all pre-upgrade evidence in the new storage. Saving the
        // retention setting or upgrading must not discard old excerpts.
        part.text = raw.into();
        part.clipped = partial;
        part.head = None;
        part
    }

    pub(super) fn signature(&self, provider: &Value, name: &str, input: &Value) -> Option<String> {
        let metrics = self.metrics.as_ref()?;
        // Preserve the pre-upgrade signature for complete JSON arguments.
        // Two large requests with the same visible head and tail can differ.
        let key = if self.clipped {
            json!([provider, name, "sha256", metrics.sha256])
        } else {
            json!([provider, name, input])
        };
        Some(providers::fingerprint(&key))
    }

    pub(super) fn limit(&mut self, bytes: usize) {
        if self.text.len() <= bytes {
            return;
        }
        let start = self.text.floor_char_boundary(bytes * 3 / 4);
        let end = self.text.ceil_char_boundary(self.text.len() - bytes / 4);
        self.text = format!("{}{}", &self.text[..start], &self.text[end..]);
        self.head = Some(start);
        self.clipped = true;
    }

    pub(super) async fn save(
        &self,
        db: &mut SqliteConnection,
        seq: i64,
        side: &str,
        terminal: bool,
    ) -> std::result::Result<(), sqlx::Error> {
        let m = self.metrics.as_ref();
        // A terminal result supersedes a streaming draft, even if the draft
        // fit in full and we keep only the ends of the result. Among results
        // of the same kind prefer known originals and better measurements.
        let saved=sqlx::query("INSERT INTO diagnostic_parts AS p
            (call,side,bytes,tokens,token_source,digest,stored,head_bytes,clipped,summary,terminal)
            VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(call,side) DO UPDATE SET
            bytes=excluded.bytes,tokens=excluded.tokens,token_source=excluded.token_source,
            digest=excluded.digest,stored=excluded.stored,head_bytes=excluded.head_bytes,
            clipped=excluded.clipped,summary=excluded.summary,terminal=excluded.terminal
            WHERE (NOT excluded.summary, excluded.terminal, excluded.bytes IS NOT NULL,
                   CASE excluded.token_source WHEN 'reported' THEN 2 WHEN 'tokenizer' THEN 1 ELSE 0 END,
                   COALESCE(excluded.bytes,0), excluded.stored)
                > (NOT p.summary, p.terminal, p.bytes IS NOT NULL,
                   CASE p.token_source WHEN 'reported' THEN 2 WHEN 'tokenizer' THEN 1 ELSE 0 END,
                   COALESCE(p.bytes,0), p.stored)")
            .bind(seq).bind(side).bind(m.map(|v|v.bytes)).bind(m.map(|v|v.tokens))
            .bind(m.map(|v|&v.token_source)).bind(m.map(|v|&v.sha256)).bind(self.text.len() as i64)
            .bind(self.head.map(|v|v as i64)).bind(self.clipped).bind(self.summary).bind(terminal)
            .execute(&mut *db).await?;
        if saved.rows_affected() > 0 {
            sqlx::query(
                "INSERT INTO diagnostic_fragments(call,side,body) VALUES(?,?,?)
                ON CONFLICT(call,side) DO UPDATE SET body=excluded.body",
            )
            .bind(seq)
            .bind(side)
            .bind(&self.text)
            .execute(db)
            .await?;
        }
        Ok(())
    }
}
