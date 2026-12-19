//! A feed is a wake-up hint, never a durable checkpoint. Only advance() can
//! confirm a transition, following a fresh grant check and provider read.
use super::*;
use std::sync::Mutex as Registry;
use tokio::{sync::watch, time::Instant};

const IDLE: Duration = Duration::from_secs(30);
const PROGRESS: Duration = Duration::from_secs(8);
const FALLBACK: Duration = Duration::from_secs(3);
const RETRY_STREAM: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Checkpoint {
    provider: Value,
    position: Value,
    generation: Value,
    state: Value,
    outputs: Value,
}

impl Checkpoint {
    pub fn new(state: &str, binding: &Value, snapshot: &Value) -> Option<Self> {
        if state != "running"
            || uncertain(snapshot)
            || !matches!(
                snapshot["state"].as_str(),
                Some("queued" | "running" | "waiting_for_input")
            )
            || !snapshot["generation"].is_string()
            || snapshot["cursor"].as_str()?.is_empty()
            || snapshot["lastSequence"].as_str()?.parse::<u64>().is_err()
        {
            return None;
        }
        Some(Self {
            provider: binding["provider"].clone(),
            position: json!({"cursor": snapshot["cursor"], "lastSequence": snapshot["lastSequence"]}),
            generation: snapshot["generation"].clone(),
            state: snapshot["state"].clone(),
            outputs: snapshot["outputs"].clone(),
        })
    }

    fn urgent(&self, event: &Value) -> bool {
        let kind = event["type"].as_str().unwrap_or_default();
        let next = &event["data"]["snapshot"];
        timeline::output_event(event).is_some()
            || kind.starts_with("decision.")
            || matches!(kind, "control.updated" | "result.available")
            || (kind == "run.updated"
                && (next["state"] != self.state
                    || next["outputs"] != self.outputs
                    || next["stopConfirmed"] == true
                    || uncertain(next)))
    }
}

// walk bounds the entire prefix by both bytes and frame count. A late viewer
// must see every visible delta after *its* saved cursor, including those sent
// before it connected. Slow tabs never hold up the scheduler.
pub(super) type Preview = watch::Receiver<Vec<Arc<Value>>>;

struct Entry {
    token: String,
    interrupt: Arc<Notify>,
    feed: Option<(String, Checkpoint, Preview)>,
}

#[derive(Default)]
pub struct Feeds {
    active: Registry<HashMap<String, Entry>>,
    retry: Registry<HashMap<String, (Instant, Option<u64>)>>,
}

pub struct Lease {
    feeds: Arc<Feeds>,
    chat: String,
    interrupt: Arc<Notify>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.feeds.active.lock().unwrap().remove(&self.chat);
    }
}

impl Feeds {
    pub fn busy(&self, chat: &str) -> bool {
        self.active.lock().unwrap().contains_key(chat)
    }

    // The single scheduler owns all reservations, including error paths.
    pub fn reserve(self: &Arc<Self>, chat: &str, actor: Option<&Actor>) -> Lease {
        let interrupt = Arc::new(Notify::new());
        self.active.lock().unwrap().insert(
            chat.into(),
            Entry {
                token: actor.map(|a| a.token.clone()).unwrap_or_default(),
                interrupt: interrupt.clone(),
                feed: None,
            },
        );
        Lease {
            feeds: self.clone(),
            chat: chat.into(),
            interrupt,
        }
    }

    pub fn interrupt(&self, chat: &str) {
        if let Some(entry) = self.active.lock().unwrap().get(chat) {
            entry.interrupt.notify_one();
        }
    }

    pub fn logout(&self, token: &str) {
        for entry in self
            .active
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.token == token)
        {
            entry.interrupt.notify_one();
        }
    }

    pub(super) fn preview(
        &self,
        chat: &str,
        job: &str,
        token: &str,
        snapshot: &Value,
    ) -> Option<Preview> {
        let active = self.active.lock().unwrap();
        let entry = active.get(chat)?;
        let (id, point, rx) = entry.feed.as_ref()?;
        (id == job
            && entry.token == token
            && point.generation == snapshot["generation"]
            && point.position["cursor"] == snapshot["cursor"]
            && point.position["lastSequence"] == snapshot["lastSequence"])
            .then(|| rx.clone())
    }

    pub(super) fn cooling(&self, job: &str, position: &Value) -> bool {
        let sequence = position["lastSequence"]
            .as_str()
            .and_then(|n| n.parse::<u64>().ok());
        self.retry
            .lock()
            .unwrap()
            .get(job)
            .is_some_and(|(until, through)| {
                *until > Instant::now() && (through.is_none() || sequence < *through)
            })
    }
}

impl Lease {
    pub async fn wait(
        &self,
        app: &App,
        actor: &Actor,
        job: &str,
        point: Checkpoint,
        scoped: bool,
    ) -> Result<()> {
        if !scoped && app.credentials.lock().await.get(&actor.user) != Some(&actor.token) {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = self.interrupt.notified() => Ok(()),
            result = self.observe(app, actor, job, point, scoped) => result,
        }
    }

    fn cool(&self, job: &str, through: Option<u64>) {
        let mut retry = self.feeds.retry.lock().unwrap();
        retry.retain(|_, (until, _)| *until > Instant::now());
        retry.insert(job.to_owned(), (Instant::now() + RETRY_STREAM, through));
    }

    async fn observe(
        &self,
        app: &App,
        actor: &Actor,
        job: &str,
        initial: Checkpoint,
        scoped: bool,
    ) -> Result<()> {
        if self.feeds.cooling(job, &initial.position) {
            tokio::time::sleep(FALLBACK).await;
            return Ok(());
        }
        let Ok(agent) = app.core.agent(&actor.token, &initial.provider) else {
            tokio::time::sleep(FALLBACK).await;
            return Ok(());
        };
        // One bounded, validated prefix supplies both late viewers and
        // recovery. Poll the same walk across authoritative snapshot reads.
        let (tx, mut rx) = watch::channel(Vec::new());
        let feed = replay::walk(
            &agent,
            job,
            &initial.position,
            &initial.generation,
            None,
            |event| {
                tx.send_modify(|events| events.push(Arc::new(event)));
                std::future::ready(true)
            },
        );
        tokio::pin!(feed);
        let mut point = initial.clone();
        let mut seen = 0;
        loop {
            self.feeds
                .active
                .lock()
                .unwrap()
                .get_mut(&self.chat)
                .unwrap()
                .feed = Some((job.to_owned(), point.clone(), rx.clone()));
            let mut deadline = Instant::now() + IDLE;
            let mut urgent = None;
            let mut ended = false;
            let saved = replay::number(&point.position["lastSequence"]);
            loop {
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(deadline) => break,
                    _ = rx.changed() => {
                        let events = rx.borrow_and_update();
                        for event in &events[seen..] {
                            let sequence = replay::number(&event["sequence"]);
                            if sequence > saved {
                                deadline = deadline.min(Instant::now() + PROGRESS);
                                if point.urgent(event) {
                                    urgent = sequence;
                                }
                            }
                        }
                        seen = events.len();
                        if urgent.is_some() {
                            break;
                        }
                    }
                    _ = &mut feed => {
                        // Final frames and EOF can arrive together. Reconcile
                        // the validated prefix before dropping the feed.
                        ended = true;
                        break;
                    }
                }
            }
            let buffered = rx.borrow().clone();
            let Some(next) = engine::refresh(
                app,
                actor,
                &self.chat,
                job,
                scoped,
                &point.provider,
                &buffered,
            )
            .await?
            else {
                return Ok(());
            };
            if next.generation != point.generation || next.provider != point.provider {
                return Ok(());
            }
            if ended || urgent > replay::number(&next.position["lastSequence"]) {
                // A gap or unexpected EOF needs a cooldown. A stale
                // snapshot can recover as soon as it covers the event.
                self.cool(job, if ended { None } else { urgent });
                self.feeds
                    .active
                    .lock()
                    .unwrap()
                    .get_mut(&self.chat)
                    .unwrap()
                    .feed = None;
                tokio::time::sleep(FALLBACK).await;
                return Ok(());
            }
            point = next;
        }
    }
}
