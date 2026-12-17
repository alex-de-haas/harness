use super::*;
use futures_util::stream::{FuturesUnordered, StreamExt};
use sessions::Job;
use std::sync::Arc;
use tokio::task::JoinSet;

pub async fn launch(app: App, job: Job, mut rx: mpsc::Receiver<controls::Input>) {
    let mut snap = job.snapshot.clone();
    let run = snap["ref"]["id"].as_str().unwrap_or_default().to_owned();
    let admission = job.auth["admissionRef"].as_str().unwrap_or_default();
    let account = &job.session["configuration"]["connection"]["id"];
    let dir = app.data.join(format!("turn-{run}"));
    let mut leases = vec![];
    let result = async {
        let prepared = tokio::select! {
            result=bridge::prepare(&app,&job,&dir,&mut leases)=>result?,
            Some(input)=rx.recv()=>{
                controls::settle(&app,&mut snap,input,"applied").await?;
                return Ok("cancelled")
            }
        };
        let (config, mut turn, tools, paths) = prepared;
        let workspace = worktree::Scope::open(&dir, paths, &mut turn).await?;
        let (cmd, recv) = mpsc::channel(32);
        let (send, events) = mpsc::channel(128);
        let mut task = tokio::spawn(native::run(config, turn, recv, send));
        let mut driver = Driver {
            app: &app,
            workspace,
            tools,
            cmd,
            requests: HashMap::new(),
            workflow: HashMap::new(),
            calls: JoinSet::new(),
            inflight: HashMap::new(),
        };
        let result = driver.run(&job, &leases, &mut snap, &mut rx, events).await;
        if result.is_err() {
            let _ = driver.cmd.try_send(native::Command::Cancel);
        }
        drop(driver);
        let cleanup = worktree::cleanup(&snap).await;
        match tokio::time::timeout(Duration::from_secs(14), &mut task).await {
            Ok(Ok(Ok(()))) => (),
            Ok(Ok(Err(e))) => {
                // Only absence of the durable send fence proves the prompt
                // could not have reached Codex. The start reply can be lost.
                let before_send =
                    sqlx::query_scalar::<_, bool>("SELECT process_id IS NULL FROM runs WHERE id=?")
                        .bind(&run)
                        .fetch_one(&app.db)
                        .await;
                return if matches!(before_send, Ok(true)) {
                    Err(e)
                } else {
                    Ok("unknown")
                };
            }
            Ok(_) => return Ok("unknown"),
            Err(_) => {
                task.abort();
                let _ = task.await;
                return Ok("unknown");
            }
        }
        if cleanup.is_err() {
            return Ok("unknown");
        }
        result
    }
    .await;
    let mut status = match result {
        Ok(status) => status,
        Err(p) => {
            snap["result"] = json!({"status":"failed","error":{"code":p.1,"message":p.2}});
            "failed"
        }
    };
    if let Some(key) = account.as_str()
        && accounts::sync_auth(&app, key).await.is_err()
    {
        eprintln!("Could not synchronize account credentials");
    }
    if status != "unknown" {
        let closed = snap["effects"]["certainty"] == "known";
        if !array(&job.input["resources"]).is_empty()
            && bridge::release(&app, admission, &snap["generation"], closed)
                .await
                .is_err()
        {
            status = "unknown";
        } else {
            snap["writerScopeClosed"] = closed.into();
        }
    }
    if status != "unknown" && dir.parent() == Some(app.data.as_path()) && uuid(&run).is_ok() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    app.active.commands.lock().await.remove(&run);
    rx.close();
    while let Ok(input) = rx.try_recv() {
        let action = if input.op == "runs.cancel" {
            "applied"
        } else {
            "rejected"
        };
        let _ = controls::settle(&app, &mut snap, input, action).await;
    }
    if journal::finish(&app, &mut snap, status).await.is_err() {
        eprintln!("Failed to commit terminal provider snapshot for {run}");
    }
}
struct Driver<'a> {
    app: &'a App,
    workspace: worktree::Scope,
    tools: Arc<bridge::Bridge>,
    cmd: mpsc::Sender<native::Command>,
    requests: HashMap<String, Value>,
    workflow: HashMap<String, Value>,
    calls: JoinSet<(Value, String, bridge::ToolResponse)>,
    inflight: HashMap<String, controls::Input>,
}
impl Driver<'_> {
    async fn tool(&mut self, s: &mut Value, request: Value, allow: bool) -> Result<()> {
        let key = match request["params"]["callId"].as_str() {
            Some(raw) => format!("t_{}", digest(raw)),
            None => format!("t_{}", digest(request["id"].to_string())),
        };
        // Record intent before dispatch. A crash or loss of the HTTP reply
        // must never turn a possibly committed write into an ordinary error.
        journal::effect(self.app, s, &key, true).await?;
        let bridge = self.tools.clone();
        let app = self.app.clone();
        self.calls.spawn(async move {
            let result = bridge.dispatch(&app, &request["params"], allow).await;
            (request["id"].clone(), key, result)
        });
        Ok(())
    }
    async fn request(&mut self, s: &mut Value, data: Value) -> Result<()> {
        let method = string(&data["method"])?;
        let params = &data["params"];
        let mut d = if method == "item/tool/call" {
            let name = string(&params["tool"])?;
            if !self.tools.approval(name) {
                self.tool(s, data, true).await?;
                return Ok(());
            }
            json!({"id":id(),"revision":"1","kind":"approval","delivery":"continue_run","isBlocking":true,
                "toolName":name,"title":format!("Разрешить {name}?"),"input":params["arguments"]})
        } else {
            controls::question(params, method)?
        };
        if d.to_string().len() > 131072 {
            return Err(INVALID);
        }
        d["source"] = journal::root();
        let key = string(&d["id"])?.to_owned();
        self.requests.insert(key.clone(), data["id"].clone());
        if method == "item/tool/call" {
            self.workflow.insert(key, data);
        }
        s["pending"].as_array_mut().ok_or(INVALID)?.push(d.clone());
        controls::state(s);
        journal::append(
            self.app,
            s,
            "decision.requested",
            &journal::root(),
            json!({"decision":d}),
        )
        .await
    }
    async fn event(&mut self, s: &mut Value, event: Value) -> Result<Option<&'static str>> {
        let data = &event["data"];
        let kind = string(&event["type"])?;
        let root = journal::root();
        let source = if event["source"]["agentId"].is_string() {
            &event["source"]
        } else {
            &root
        };
        match kind {
            "session.bound" => {
                let thread = string(&data["threadId"])?;
                let updated = sqlx::query(
                    "UPDATE sessions SET thread=? WHERE id=? AND (thread IS NULL OR thread=?)",
                )
                .bind(thread)
                .bind(string(&s["sessionId"])?)
                .bind(thread)
                .execute(&self.app.db)
                .await?;
                if updated.rows_affected() != 1 {
                    return Err(CONFLICT);
                }
                journal::append(
                    self.app,
                    s,
                    kind,
                    source,
                    json!({"sessionId":s["sessionId"]}),
                )
                .await?;
            }
            "turn.started" => {
                controls::state(s);
                journal::append(
                    self.app,
                    s,
                    "run.updated",
                    source,
                    json!({"state":"running","phase":"executing"}),
                )
                .await?;
            }
            "request" => self.request(s, data.clone()).await?,
            "request.resolved" => {
                if let Some(key) = self
                    .requests
                    .iter()
                    .find(|(_, v)| **v == data["id"])
                    .map(|(key, _)| key.clone())
                {
                    self.requests.remove(&key);
                    self.workflow.remove(&key);
                    if let Some(pending) = s["pending"].as_array_mut()
                        && pending.iter().any(|d| d["id"] == key)
                    {
                        pending.retain(|d| d["id"] != key);
                        controls::state(s);
                        journal::append(
                            self.app,
                            s,
                            "decision.resolved",
                            &root,
                            json!({"decisionId":key}),
                        )
                        .await?;
                    }
                }
            }
            "turn.completed" => {
                return Ok(Some(match string(&data["status"])? {
                    "succeeded" => "succeeded",
                    "cancelled" => "cancelled",
                    _ => "failed",
                }));
            }
            "output" => {
                let mut out = data["output"].clone();
                if out["state"] == "ready"
                    && delivery::store_output(self.app, string(&s["ref"]["id"])?, data)
                        .await
                        .is_err()
                {
                    out["state"] = json!("failed");
                }
                journal::append(self.app, s, "extension", source, json!({"output":out})).await?;
            }
            _ => journal::append(self.app, s, kind, source, data.clone()).await?,
        }
        Ok(None)
    }
    async fn run(
        &mut self,
        job: &Job,
        leases: &[Value],
        s: &mut Value,
        rx: &mut mpsc::Receiver<controls::Input>,
        mut events: mpsc::Receiver<Value>,
    ) -> Result<&'static str> {
        let mut tick = tokio::time::interval(Duration::from_secs(25));
        tick.tick().await;
        let mut renew = JoinSet::new();
        let mut local = FuturesUnordered::new();
        let mut checking = FuturesUnordered::new();
        let admission = string(&job.auth["admissionRef"])?;
        let mut acks = JoinSet::new();
        let limit = Duration::from_millis(
            job.input["limits"]["maxDurationMs"]
                .as_u64()
                .unwrap_or(86_400_000)
                .min(86_400_000),
        );
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        let mut stopping = false;
        let mut worktree_denied = false;
        let mut ended = None;
        loop {
            if stopping && !local.is_empty() {
                local.clear();
                worktree::cleanup(s).await?;
            }
            if let Some(status) = ended
                && acks.is_empty()
            {
                if !self.calls.is_empty() {
                    s["effects"]["certainty"] = json!("unknown");
                }
                if worktree_denied {
                    return Err(Problem(
                        StatusCode::CONFLICT,
                        "worktree_unavailable",
                        "Не удалось подтвердить доступ к рабочей копии в Core. Команда не запускалась.",
                    ));
                }
                return Ok(status);
            }
            tokio::select! {
                Some(call)=self.workspace.requests.recv(), if !stopping && ended.is_none() && local.is_empty() && checking.is_empty()=>{
                    if call.reply.is_closed() { continue; }
                    if s["phase"]!="executing" {
                        let _ = call.reply.send(Err("Turn is not executing. No command ran.".into()));
                        continue;
                    }
                    let Some(paths)=self.workspace.select(call.worktree) else {
                        let _ = call.reply.send(Err("Unknown worktree number".into()));
                        continue;
                    };
                    let app=self.app;
                    checking.push(async move {
                        let deadline=call.received+Duration::from_secs(10);
                        let checked=tokio::time::timeout_at(deadline,bridge::check_activity(app,admission,leases,"running")).await;
                        (checked,paths,call)
                    });
                },
                Some((checked,paths,call))=checking.next(), if !stopping && ended.is_none() && !checking.is_empty()=>{
                    if !matches!(checked,Ok(Ok(()))) {
                        // Keep consuming native events until the interrupt is
                        // acknowledged. Closing the channel here would turn
                        // a rejected command into an unknown delivery.
                        stopping=true;
                        worktree_denied=true;
                        s["liveInput"]=false.into();
                        s["phase"]=json!("cancelling");
                        journal::append(self.app,s,"run.updated",&journal::root(),json!({"phase":"cancelling"})).await?;
                        self.cmd.try_send(native::Command::Cancel).map_err(|_|CONFLICT)?;
                        let _=call.reply.send(Err("Cannot verify current worktree access. No command ran.".into()));
                        continue;
                    }
                    if call.reply.is_closed() { continue; }
                    if s["phase"]!="executing" || call.received.elapsed()>Duration::from_secs(10) {
                        let _=call.reply.send(Err("No longer ready. No command ran.".into()));
                        continue;
                    }
                    let key = format!("w_{}",id());
                    journal::effect(self.app,s,&key,true).await?;
                    local.push(worktree::execute(paths,key,call));
                },
                Some(done)=local.next(), if !local.is_empty()=>{
                    let (key,call,response)=done?;
                    call.reply.send(response).map_err(|_|CONFLICT)?;
                    journal::effect(self.app,s,&key,false).await?;
                },
                _=tick.tick(),if !stopping&&renew.is_empty()&&ended.is_none()=>{
                    let app=self.app.clone();
                    let admission=string(&job.auth["admissionRef"])?.to_owned();
                    let status=string(&s["state"])?.to_owned();
                    let leases=leases.to_vec();
                    renew.spawn(async move{bridge::renew(&app,&admission,&leases,&status).await});
                },
                Some(outcome)=renew.join_next()=>{
                    if !matches!(outcome,Ok(Ok(()))){stopping=true;self.cmd.try_send(native::Command::Cancel).map_err(|_|CONFLICT)?;}
                },
                _=&mut deadline,if !stopping=>{stopping=true;self.cmd.try_send(native::Command::Cancel).map_err(|_|CONFLICT)?;},
                Some(call)=self.calls.join_next()=>{
                    let (id,key,response)=call.map_err(|_|CONFLICT)?;
                    if response.uncertain {
                        stopping=true;
                        s["liveInput"]=false.into();
                        s["phase"]=json!("cancelling");
                        journal::append(self.app,s,"run.updated",&journal::root(),json!({})).await?;
                        self.cmd.try_send(native::Command::Cancel).map_err(|_|CONFLICT)?;
                        continue;
                    }
                    journal::effect(self.app,s,&key,false).await?;
                    if stopping{continue}
                    let result=response.result;
                    let (reply,_)=oneshot::channel();
                    self.cmd.try_send(native::Command::Respond{id,result,reply}).map_err(|_|CONFLICT)?;
                },
                Some(ack)=acks.join_next()=>{
                    let (key,status):(String,&str)=ack.map_err(|_|CONFLICT)?;
                    let input=self.inflight.remove(&key).ok_or(CONFLICT)?;
                    if status!="rejected" && input.op=="runs.respond" {self.requests.remove(&key);}
                    controls::settle(self.app,s,input,status).await?;
                },
                Some(input)=rx.recv(),if ended.is_none()=>{
                    let key=input.body["decisionId"].as_str().or(input.body["requestId"].as_str()).ok_or(INVALID)?.to_owned();
                    if input.op=="runs.cancel"{
                        if !stopping{self.cmd.try_send(native::Command::Cancel).map_err(|_|CONFLICT)?;}
                        stopping=true;
                        s["liveInput"]=false.into();
                        s["phase"]=json!("cancelling");
                        journal::append(self.app,s,"run.updated",&journal::root(),json!({"phase":"cancelling"})).await?;
                        controls::settle(self.app,s,input,"applied").await?;
                    }else if stopping||self.inflight.contains_key(&key)||input.op=="runs.respond"&&!array(&s["pending"]).iter().any(|d|d["id"]==key){
                        controls::settle(self.app,s,input,"rejected").await?;
                    }else if let Some(request)=self.workflow.remove(&key){
                        self.requests.remove(&key);
                        self.tool(s,request,input.body["response"]["decision"]=="allow").await?;
                        controls::settle(self.app,s,input,"applied").await?;
                    }else{
                        let (reply,receiver)=oneshot::channel();
                        let accepted=controls::command(s,&input.body,&self.requests,reply).is_ok_and(|cmd|self.cmd.try_send(cmd).is_ok());
                        if !accepted{controls::settle(self.app,s,input,"rejected").await?;continue;}
                        self.inflight.insert(key.clone(),input);
                        acks.spawn(async move{
                            let status=match receiver.await{
                                Ok(Ok(()))=>"applied",Ok(Err(e)) if e.0==StatusCode::CONFLICT=>"rejected",_=>"unknown"
                            };(key,status)
                        });
                    }
                },
                event=events.recv(),if ended.is_none()=>{
                    let Some(event)=event else{return Ok("unknown")};
                    if stopping && event["type"]=="request"{continue}
                    ended=self.event(s,event).await?;
                }
            }
        }
    }
}
