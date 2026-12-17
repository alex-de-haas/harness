//! An external launch credential authorizes only its own opening run. It is
//! never written to SQLite or added to the user's normal session credentials.
use super::*;
use crate::auth::Actor;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub(crate) type Grants = Arc<Mutex<HashMap<String, (Actor, Instant)>>>;

pub(super) async fn schedule(app: &App, caller: &Caller, id: &str) -> Result<()> {
    let actor = Actor {
        user: caller.user.clone(),
        token: caller.token.clone(),
    };
    app.launches
        .lock()
        .await
        .insert(id.to_owned(), (actor, Instant::now()));
    app.wake.notify_one();
    Ok(())
}

// Core rechecks the signed expiry for every provider operation. Keep only a
// short-lived in-memory copy and drop it promptly when the opening turn ends.
pub(crate) async fn pending(app: &App) -> Vec<(String, Actor)> {
    let mut grants = app.launches.lock().await;
    grants.retain(|_, (_, issued)| issued.elapsed() < Duration::from_secs(120));
    grants
        .iter()
        .map(|(id, (actor, _))| (id.clone(), actor.clone()))
        .collect()
}

pub(crate) async fn expire(app: &App, id: &str, actor: &Actor) {
    let mut grants = app.launches.lock().await;
    if grants
        .get(id)
        .is_some_and(|(current, _)| current.token == actor.token)
    {
        grants.remove(id);
    }
}

// An opening that was never submitted must not hold a slot indefinitely
// after a restart. A persisted, uncertain PUT is observed separately.
pub(crate) async fn expire_unsent(app: &App) -> crate::Result<()> {
    let ids=sqlx::query_scalar::<_,String>("SELECT j.id FROM jobs j JOIN external_launches l ON l.job=j.id
      WHERE l.created<=unixepoch()-120 AND (j.state='queued' OR (j.state='starting' AND j.command IS NULL))")
        .fetch_all(&app.db).await?;
    for job in ids {
        if app.feeds.busy(&job) || app.launches.lock().await.contains_key(&job) {
            continue;
        }
        let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
        if sqlx::query("UPDATE jobs SET state='failed' WHERE id=? AND (state='queued' OR (state='starting' AND command IS NULL))")
            .bind(&job).execute(&mut *tx).await?.rows_affected()==1 {
            sqlx::query("UPDATE chats SET updated=?,paused=1,problem='Истёк срок разрешения на внешний запуск. Отправьте новый запрос через Core.' WHERE id=?")
            .bind(crate::now()).bind(&job).execute(&mut *tx).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
