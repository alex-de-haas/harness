use super::*;
use bridge::StopReason;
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
    let mut workspace = !array(&job.input["resources"]).is_empty();
    let mut start = bridge::Startup::new(&run);
    let mut unsent = None;
    let mut stop = None;
    let result = async {
        let prepared = tokio::select! {
            result=bridge::prepare(&app,&job,&dir,&mut leases,&mut start)=>{
                result.inspect_err(|error| unsent = Some(start.failure(*error)))?
            },
            Some(input)=rx.recv()=>{
                controls::settle(&app,&mut snap,input,"applied").await?;
                return Ok("cancelled")
            }
        };
        let (config, turn, tools) = prepared;
        let (cmd, recv) = mpsc::channel(32);
        let (send, events) = mpsc::channel(128);
        start.stage("native.start");
        let mut task = tokio::spawn(native::run(config, turn, recv, send));
        let mut driver = Driver {
            app: &app,
            workspace: &mut workspace,
            leases,
            tools,
            cmd,
            stop: &mut stop,
            requests: HashMap::new(),
            workflow: HashMap::new(),
            calls: JoinSet::new(),
            inflight: HashMap::new(),
            measurements: HashMap::new(),
        };
        let result = driver.run(&job, &mut snap, &mut rx, events).await;
        driver.tools.stop_dispatch();
        if result.is_err() && driver.stop.is_none() {
            let _ = driver.cmd.try_send(native::Command::Cancel);
        }
        drop(driver);
        match tokio::time::timeout(Duration::from_secs(14), &mut task).await {
            Ok(Ok(Ok(()))) => (),
            Ok(Ok(Err(e))) => {
                // Only absence of the durable send fence proves the prompt
                // could not have reached the CLI. PID zero denotes in-process HTTP.
                let pid =
                    sqlx::query_scalar::<_, Option<i64>>("SELECT process_id FROM runs WHERE id=?")
                        .bind(&run)
                        .fetch_one(&app.db)
                        .await;
                return match pid {
                    Ok(None) => {
                        unsent = Some(start.failure(e));
                        Err(e)
                    }
                    Ok(Some(0)) => Err(e),
                    _ => Ok("unknown"),
                };
            }
            Ok(_) => return Ok("unknown"),
            Err(_) => {
                task.abort();
                let _ = task.await;
                return Ok("unknown");
            }
        }
        result
    }
    .await;
    let mut status = match result {
        Ok(status) => status,
        Err(p) => {
            let error = unsent.unwrap_or_else(|| json!({"code":p.1,"message":p.2}));
            snap["result"] = json!({"status":"failed","error":error});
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
        if workspace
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
    // A control can already have reserved a permit while committing its receipt.
    // Wait for those senders too, so a concurrent user stop takes precedence.
    while let Some(input) = rx.recv().await {
        let action = if input.op == "runs.cancel" {
            stop = Some(StopReason::Other);
            "applied"
        } else {
            "rejected"
        };
        let _ = controls::settle(&app, &mut snap, input, action).await;
    }
    if let Some(reason) = stop {
        reason.annotate(&mut snap, status);
    }
    if journal::finish(&app, &mut snap, status).await.is_err() {
        eprintln!("Failed to commit terminal provider snapshot for {run}");
    }
}
struct Driver<'a> {
    app: &'a App,
    workspace: &'a mut bool,
    leases: Vec<Value>,
    tools: Arc<bridge::Bridge>,
    cmd: mpsc::Sender<native::Command>,
    stop: &'a mut Option<StopReason>,
    requests: HashMap<String, Value>,
    workflow: HashMap<String, Value>,
    calls: JoinSet<(Value, String, bridge::ToolResponse)>,
    inflight: HashMap<String, controls::Input>,
    measurements: HashMap<String, Value>,
}
impl Driver<'_> {
    fn cancel(&mut self, reason: StopReason) -> Result<()> {
        self.tools.stop_dispatch();
        if self.stop.replace(reason).is_none() {
            self.cmd
                .try_send(native::Command::Cancel)
                .map_err(|_| CONFLICT)?;
        }
        Ok(())
    }

    async fn tool(&mut self, s: &mut Value, request: Value, allow: bool) -> Result<()> {
        let key = match request["params"]["callId"].as_str() {
            Some(raw) => format!("t_{}", digest(raw)),
            None => format!("t_{}", digest(request["id"].to_string())),
        };
        // Record intent before dispatch. A crash or loss of the HTTP reply
        // must never turn a possibly committed write into an ordinary error.
        if !*self.workspace && allow && self.tools.acquires(string(&request["params"]["tool"])?) {
            // Arm crash recovery before a Core call can acquire its first lease.
            let marked = sqlx::query("UPDATE runs SET workspace=1 WHERE id=? AND terminal=0")
                .bind(string(&s["ref"]["id"])?)
                .execute(&self.app.db)
                .await?;
            if marked.rows_affected() != 1 {
                return Err(CONFLICT);
            }
            *self.workspace = true;
        }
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
        if method == "item/permissions/requestApproval" {
            let result = self.tools.permissions(self.app, &self.leases, params).await;
            let (reply, _) = oneshot::channel();
            self.cmd
                .try_send(native::Command::Respond {
                    id: data["id"].clone(),
                    result,
                    reply,
                })
                .map_err(|_| CONFLICT)?;
            return Ok(());
        }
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
            "tool.completed" => {
                let mut data = data.clone();
                if let Some(id) = data["toolCallId"].as_str()
                    && let Some(measurement) = self
                        .measurements
                        .remove(id)
                        .or_else(|| self.measurements.remove(&format!("t_{}", digest(id))))
                {
                    data["transfer"] = measurement;
                }
                journal::append(self.app, s, kind, source, data).await?;
            }
            _ => journal::append(self.app, s, kind, source, data.clone()).await?,
        }
        Ok(None)
    }
    async fn run(
        &mut self,
        job: &Job,
        s: &mut Value,
        rx: &mut mpsc::Receiver<controls::Input>,
        mut events: mpsc::Receiver<Value>,
    ) -> Result<&'static str> {
        let run = string(&job.snapshot["ref"]["id"])?;
        let mut tick = tokio::time::interval(Duration::from_secs(25));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        let mut renew = JoinSet::new();
        let mut acks = JoinSet::new();
        let limit = Duration::from_millis(
            job.input["limits"]["maxDurationMs"]
                .as_u64()
                .unwrap_or(86_400_000)
                .min(86_400_000),
        );
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        let mut ended = None;
        loop {
            let stopping = self.stop.is_some();
            if let Some(status) = ended
                && acks.is_empty()
            {
                if !self.calls.is_empty() {
                    s["effects"]["certainty"] = json!("unknown");
                }
                return Ok(status);
            }
            if stopping || ended.is_some() {
                renew.abort_all();
            }
            tokio::select! {
                _=tick.tick(),if !stopping&&renew.is_empty()&&ended.is_none()=>{
                    let app=self.app.clone();
                    let admission=string(&job.auth["admissionRef"])?.to_owned();
                    let status=string(&s["state"])?.to_owned();
                    let leases=self.leases.clone();
                    let run=run.to_owned();
                    renew.spawn(async move{bridge::renew(&app,&run,&admission,&leases,&status).await});
                },
                Some(outcome)=renew.join_next(),if !stopping&&ended.is_none()=>{
                    let cause = match outcome {
                        Ok(Ok(())) => continue,
                        Ok(Err((stage, reason))) => {
                            eprintln!("heartbeat cancel run={run} stage={stage:?} reason={reason:?}");
                            reason.stop_reason(stage)
                        }
                        Err(_) => {
                            eprintln!("heartbeat cancel run={run} stage=Worker reason=TaskFailed");
                            StopReason::AuthorizationUnavailable
                        }
                    };
                    self.cancel(cause)?;
                },
                _=&mut deadline,if !stopping=>self.cancel(StopReason::Other)?,
                Some(call)=self.calls.join_next()=>{
                    let (id,key,response)=call.map_err(|_|CONFLICT)?;
                    if response.uncertain {
                        self.cancel(StopReason::Other)?;
                        s["liveInput"]=false.into();
                        s["phase"]=json!("cancelling");
                        journal::append(self.app,s,"run.updated",&journal::root(),json!({})).await?;
                        continue;
                    }
                    journal::effect(self.app,s,&key,false).await?;
                    if stopping{continue}
                    if self.measurements.len() < 1024 {
                        self.measurements.insert(key,response.metrics);
                    }
                    let mut result=response.result;
                    if crate::APP_ID!="haas.codex-provider" && !response.leases.is_empty(){
                        result["leasedRoots"]=json!(response.leases.iter().filter_map(|l|l["path"].as_str()).collect::<Vec<_>>());
                    }
                    for lease in response.leases {
                        if !self.leases.iter().any(|entry|entry["leaseId"]==lease["leaseId"] && entry["workspaceId"]==lease["workspaceId"]){
                            self.leases.push(lease);
                        }
                    }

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
                        self.cancel(StopReason::Other)?;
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
                    if ended.is_some() {self.tools.stop_dispatch();}
                }
            }
        }
    }
}
