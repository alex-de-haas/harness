//! Optional Agent v2 connection quota. Do not expose the raw account payload.
use super::*;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::{Duration, timeout};

fn bucket(key: &str, data: &Value, rows: &mut Vec<Value>) {
    let name: String = data["limitName"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(key)
        .chars()
        .take(120)
        .collect();
    for part in ["primary", "secondary"] {
        let window = &data[part];
        let Some(used) = window["usedPercent"].as_u64() else {
            continue;
        };
        let suffix = match window["windowDurationMins"].as_u64().filter(|n| *n > 0) {
            Some(m) if m % 1440 == 0 => format!("{} дн.", m / 1440),
            Some(m) if m % 60 == 0 => format!("{} ч", m / 60),
            Some(m) => format!("{m} мин"),
            None if part == "primary" => "основной".into(),
            None => "дополнительный".into(),
        };
        let reset = window["resetsAt"]
            .as_i64()
            .filter(|n| *n >= 0)
            .and_then(|secs| OffsetDateTime::from_unix_timestamp(secs).ok())
            .and_then(|time| time.format(&Rfc3339).ok());
        rows.push(
            json!({"label":format!("{name} · {suffix}"),"remaining":100_u64.saturating_sub(used),
            "unit":"percent","resetsAt":reset}),
        );
    }
    let credits = &data["credits"];
    if credits["unlimited"] != true
        && let Some(n) = credits["balance"]
            .as_str()
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.)
    {
        rows.push(json!({"label":format!("{name} · кредиты"),"remaining":n,"unit":"credits"}));
    }
}

fn summary(result: &Value) -> Value {
    let mut rows = vec![];
    if let Some(buckets) = result["rateLimitsByLimitId"]
        .as_object()
        .filter(|m| !m.is_empty())
    {
        for (key, data) in buckets.iter().take(100) {
            bucket(key, data, &mut rows);
        }
    } else {
        bucket("Codex", &result["rateLimits"], &mut rows);
    }
    let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    let state = if rows.is_empty() {
        "unavailable"
    } else {
        "available"
    };
    json!({"available":!rows.is_empty(),"observedAt":now,
        "data":{"state":state,"observedAt":now,"rows":rows}})
}

pub async fn usage(config: Config) -> Value {
    if config.api_key.is_some() {
        // ChatGPT subscription snapshots have no meaning for API key billing.
        return summary(&Value::Null);
    }
    let result = timeout(Duration::from_secs(7), async {
        let mut rpc = Rpc::start(&config).await?;
        let limits = rpc.call("account/rateLimits/read", json!({})).await;
        let _ = rpc.close().await;
        limits
    })
    .await;
    match result {
        Ok(Ok(response)) => summary(&response),
        _ => summary(&Value::Null),
    }
}

#[test]
fn usage_keeps_zero_and_omits_private_account_metadata() {
    let snapshot = summary(
        &json!({"accountId":"private","rateLimits":{"primary":{"usedPercent":1}},
        "rateLimitsByLimitId":{"codex":{"primary":{"windowDurationMins":300,"usedPercent":100,"resetsAt":1700000000},
            "secondary":{"usedPercent":4},"credits":{"balance":"3.5","unlimited":false}}}}),
    );
    let rows = &snapshot["data"]["rows"];
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(rows[0]["remaining"], 0);
    assert_eq!(rows[0]["resetsAt"], "2023-11-14T22:13:20Z");
    assert_eq!(rows[1]["remaining"], 96);
    assert_eq!(rows[2]["remaining"], 3.5);
    assert!(!snapshot.to_string().contains("private"));
    assert_eq!(summary(&json!({}))["available"], false);
}
