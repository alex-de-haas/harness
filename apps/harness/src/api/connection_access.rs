use super::*;

pub(super) async fn list(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT connection_id,revision FROM external_connection_access WHERE owner=? ORDER BY connection_id"
    )
    .bind(actor.user)
    .fetch_all(&app.db)
    .await?;
    let connections: Vec<_> = rows
        .into_iter()
        .map(|(id, revision)| json!({"connectionId":id,"bindingRevision":revision}))
        .collect();
    Ok(Json(json!({"connections":connections})))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Grant {
    connection_id: String,
    enabled: bool,
    binding_revision: Option<String>,
}

pub(super) async fn update(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(input): Json<Grant>,
) -> Reply {
    let id = input.connection_id;
    if id.len() != 64 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(bad());
    }
    if input.enabled {
        if input.binding_revision.is_some() {
            return Err(bad());
        }
        // Accept only a live, launchable binding from this user's authenticated catalog.
        let catalog = providers::catalog(&app, actor.clone()).await?.0;
        if !catalog["connections"]
            .as_array()
            .is_some_and(|items| items.iter().any(|c| c["id"] == id && c["ready"] == true))
        {
            return Err(conflict(
                "Подключение изменилось или недоступно. Обновите список.",
            ));
        }
        let revision = providers::fingerprint(&json!([actor.user, id, crate::id()]));
        sqlx::query("INSERT INTO external_connection_access(owner,connection_id,revision) VALUES(?,?,?) ON CONFLICT(owner,connection_id) DO NOTHING")
            .bind(&actor.user).bind(id).bind(revision).execute(&app.db).await?;
    } else {
        // Revocation must also work while the native provider is offline or uninstalled.
        let revision = input.binding_revision.ok_or_else(bad)?;
        if sqlx::query("DELETE FROM external_connection_access WHERE owner=? AND connection_id=? AND revision=?")
            .bind(&actor.user).bind(id).bind(revision).execute(&app.db).await?.rows_affected() != 1
        {
            return Err(conflict("Доступ к подключению изменился. Обновите список."));
        }
    }
    list(State(app), Extension(actor)).await
}
