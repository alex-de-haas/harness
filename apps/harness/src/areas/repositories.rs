use super::*;
use axum::extract::Query;

pub(super) fn slug(target: &Value) -> Result<&str> {
    let value = api::field(target, "repository", 256)?;
    let (owner, name) = value.split_once('/').ok_or_else(bad)?;
    let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    if owner.is_empty()
        || !owner.bytes().all(valid)
        || matches!(name, "" | "." | "..")
        || name.to_ascii_lowercase().ends_with(".git")
        || !name.bytes().all(|b| valid(b) || b == b'.')
    {
        return Err(bad());
    }
    Ok(value)
}

pub(super) async fn connections(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let source = app
        .bridge
        .call(
            &a.token,
            Method::GET,
            "/workspace-repositories/connections",
            None,
        )
        .await;
    let data = match source {
        Err(Problem(StatusCode::NOT_FOUND, _)) => {
            return Ok(Json(json!({"unavailable":"version"})));
        }
        Err(Problem(StatusCode::FORBIDDEN, _)) => {
            return Ok(Json(json!({"unavailable":"permission"})));
        }
        result => result?,
    };
    let accounts: Vec<_> = data["connections"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|c| json!({"id":c["id"],"label":c["label"],"accountName":c["accountName"]}))
        .collect();
    Ok(Json(
        json!({"connections":accounts,"canList":data["canList"] == true}),
    ))
}

#[derive(serde::Deserialize)]
pub(super) struct Page {
    connection: String,
    page: u32,
}

pub(super) async fn list(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(query): Query<Page>,
) -> Reply {
    if query.connection.is_empty()
        || query.connection.len() > 256
        || !(1..=1_000_000).contains(&query.page)
    {
        return Err(bad());
    }
    let input = json!({"connectionId":query.connection, "page":query.page, "limit":50});
    let data = app
        .bridge
        .call(
            &a.token,
            Method::POST,
            "/workspace-repositories/query",
            Some(&input),
        )
        .await?;
    let rows: Vec<_> = data["repositories"].as_array().ok_or_else(bad)?
        .iter()
        .map(|r| json!({"fullName":r["fullName"], "visibility":r["visibility"], "defaultBranch":r["defaultBranch"]}))
        .collect();
    Ok(Json(
        json!({"repositories":rows, "nextPage":data["nextPage"]}),
    ))
}
