use super::*;

// v0.6 kept a single combined truncation flag and embedded both texts in
// diagnostic_calls. Copy in bounded pages, preserving call IDs and rollback
// safety. Never infer original size from an already clipped result.
pub async fn initialize(pool: &SqlitePool) -> std::result::Result<(), sqlx::Error> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let legacy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('diagnostic_calls') WHERE name='arguments')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if legacy {
        sqlx::query("ALTER TABLE diagnostic_calls RENAME TO diagnostic_legacy")
            .execute(&mut *tx)
            .await?;
    }
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(&mut *tx)
        .await?;
    if legacy {
        sqlx::raw_sql(
            "INSERT INTO diagnostic_calls
            (seq,job,tool,agent,name,state,duration,exit_code,signature,descriptor_tokens)
            SELECT seq,job,tool,agent,name,state,duration,exit_code,signature,descriptor_tokens
            FROM diagnostic_legacy;
            INSERT INTO diagnostic_runs(job,finished)
            SELECT id, CASE WHEN state IN ('succeeded','failed','cancelled')
                THEN COALESCE(unixepoch(snapshot->>'observedAt'),unixepoch()) END
            FROM jobs WHERE id IN (SELECT job FROM diagnostic_legacy);",
        )
        .execute(&mut *tx)
        .await?;
        let mut last = 0i64;
        loop {
            let batch = sqlx::query(
                "SELECT seq,arguments,output,truncated,summary,signature,state FROM diagnostic_legacy
                    WHERE seq>? ORDER BY seq LIMIT 64",
            )
            .bind(last)
            .fetch_all(&mut *tx)
            .await?;
            if batch.is_empty() {
                break;
            }
            for row in batch {
                last = row.get("seq");
                let partial: bool = row.get("truncated");
                if let Some(raw) = row.get::<Option<&str>, _>("arguments") {
                    let unknown = partial && row.get::<Option<&str>, _>("signature").is_none();
                    Part::legacy(raw, unknown, false)
                        .save(&mut tx, last, "input", true)
                        .await?;
                }
                if let Some(raw) = row.get::<Option<&str>, _>("output") {
                    Part::legacy(raw, partial, row.get("summary"))
                        .save(&mut tx, last, "output", terminal(row.get("state")))
                        .await?;
                }
            }
        }
        sqlx::query("DROP TABLE diagnostic_legacy")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}
