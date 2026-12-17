use super::*;
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

// Match the app SDK's BCP 47 grammar and canonical casing. Only a validated
// language tag may be interpolated into the model instructions.
static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^([a-z]{2,3}(?:-[a-z]{3}){0,3}|[a-z]{4,8})",
        r"(-[a-z]{4})?(-(?:[a-z]{2}|[0-9]{3}))?",
        r"((?:-(?:[a-z0-9]{5,8}|[0-9][a-z0-9]{3}))*)",
        r"((?:-[0-9a-wy-z](?:-[a-z0-9]{2,8})+)*)",
        r"(-x(?:-[a-z0-9]{1,8})+)?$"
    ))
    .unwrap()
});

fn language(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    if value.len() > 63 {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let m = LANGUAGE.captures(&lower)?;
    let group = |i| m.get(i).map_or("", |v| v.as_str());
    let mut variants = HashSet::new();
    let mut extensions = HashSet::new();
    if group(4).split('-').skip(1).any(|s| !variants.insert(s))
        || group(5)
            .split('-')
            .filter(|s| s.len() == 1)
            .any(|s| !extensions.insert(s))
    {
        return None;
    }
    let mut script = group(2).to_owned();
    if !script.is_empty() {
        script[1..2].make_ascii_uppercase();
    }
    let region = group(3);
    let tag = [
        group(1),
        &script,
        &region.to_ascii_uppercase(),
        group(4),
        group(5),
        group(6),
    ]
    .concat();
    Some((tag, region.to_owned()))
}

pub(super) fn language_hint(value: &str) -> Result<String> {
    let (tag, region) = language(value).ok_or(BAD_INPUT)?;
    let base = tag.split('-').next().ok_or(BAD_INPUT)?;
    if !(2..=3).contains(&base.len()) {
        return Err(BAD_INPUT);
    }
    Ok(
        if base == "zh" && matches!(region.as_str(), "-cn" | "-tw" | "-hk") {
            format!("{base}{region}")
        } else {
            base.to_owned()
        },
    )
}

#[derive(Debug)]
pub(super) struct Passage {
    pub text: String,
    pub target: Option<String>,
}

pub(super) fn synthesis(bytes: &[u8]) -> Result<Passage> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| BAD_INPUT)?;
    let fields = value.as_object().ok_or(BAD_INPUT)?;
    if fields.keys().any(|k| k != "text" && k != "targetLanguage") {
        return Err(BAD_INPUT);
    }
    let text = value["text"]
        .as_str()
        .filter(|t| !t.trim().is_empty() && t.encode_utf16().count() <= MAX_TEXT)
        .ok_or(BAD_INPUT)?;
    let target = match fields.get("targetLanguage") {
        None => None,
        Some(tag) => Some(
            tag.as_str()
                .and_then(language)
                .ok_or(Problem(
                    StatusCode::BAD_REQUEST,
                    "speech_target_language_invalid",
                    "Provide a valid target language tag.",
                ))?
                .0,
        ),
    };
    Ok(Passage {
        text: text.into(),
        target,
    })
}

pub(super) fn recording(bytes: &[u8]) -> Result<()> {
    // RIFF chunk sizes exclude the padding byte. Reject truncated, duplicate
    // and out-of-order audio rather than sending ambiguous recordings.
    let len = |b: &[u8]| u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    if !(44..=MAX_WAV).contains(&bytes.len())
        || &bytes[..4] != b"RIFF"
        || len(bytes) != bytes.len() - 8
        || &bytes[8..12] != b"WAVE"
    {
        return Err(BAD_INPUT);
    }
    let mut format = false;
    let mut samples = false;
    let mut tail = &bytes[12..];
    while tail.len() >= 8 {
        let n = len(tail);
        if n > tail.len() - 8 {
            return Err(BAD_INPUT);
        }
        let payload = &tail[8..8 + n];
        match &tail[..4] {
            b"fmt " => {
                if format
                    || !payload.starts_with(
                        b"\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x02\x00\x10\x00",
                    )
                {
                    return Err(BAD_INPUT);
                }
                format = true;
            }
            b"data" => {
                if !format || samples || n == 0 || !n.is_multiple_of(2) || n > SECONDS * 32_000 {
                    return Err(BAD_INPUT);
                }
                samples = true;
            }
            _ => {}
        }
        tail = tail.get(8 + n + n % 2..).ok_or(BAD_INPUT)?;
    }
    if !samples || !tail.is_empty() {
        return Err(BAD_INPUT);
    }
    Ok(())
}
