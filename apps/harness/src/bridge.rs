//! Core endpoints not yet exposed by the Rust SDK. There is deliberately no
//! browser-facing proxy. Each caller selects a route and a credential scheme.
use super::*;
use reqwest::{Client, Method, RequestBuilder};

#[derive(Clone)]
pub struct Bridge {
    origin: String,
    service: Arc<str>,
    pub(crate) http: Client,
    stream: Client,
}

fn unavailable() -> Problem {
    Problem(StatusCode::BAD_GATEWAY, "Не удалось получить ответ от Core")
}

impl Bridge {
    pub fn from_env() -> std::result::Result<Self, Box<dyn std::error::Error>> {
        Ok(Self::new(
            &env::var("HOSTY_CORE_ORIGIN")?,
            &env::var("HOSTY_APP_SERVICE_TOKEN")?,
        )?)
    }
    pub fn new(origin: &str, service: &str) -> std::result::Result<Self, reqwest::Error> {
        Ok(Self {
            origin: origin.trim().trim_end_matches('/').into(),
            service: service.trim().into(),
            stream: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .connect_timeout(Duration::from_secs(8))
                .read_timeout(Duration::from_secs(45))
                .build()?,
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(90))
                .build()?,
        })
    }

    fn internal(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(
                method,
                format!("{}/api/internal/apps/{APP_ID}{path}", self.origin),
            )
            .bearer_auth(&self.service)
    }

    pub async fn service(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
        decode(self.internal(method, path), body).await
    }

    pub async fn call(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        decode(
            self.internal(method, path)
                .header("X-Hosty-User-Token", token),
            body,
        )
        .await
    }

    // Core performs the builds before replying to apply. Keep the ordinary
    // request deadline for inventory, review and status calls.
    pub async fn apply_activation(&self, token: &str, core: &str, body: &Value) -> Result<()> {
        let path = format!("/workspace-inspection/{core}/activation/apply");
        decode(
            self.internal(Method::POST, &path)
                .header("X-Hosty-User-Token", token)
                .timeout(Duration::from_secs(60 * 60)),
            Some(body),
        )
        .await?;
        Ok(())
    }

    pub async fn identity(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let req = self
            .http
            .request(method, format!("{}{path}", self.origin))
            .bearer_auth(&self.service)
            .header("X-Hosty-App-Identity", token);
        decode(req, body).await
    }

    pub async fn catalog(&self, token: &str, path: &str, key: &str) -> Result<Value> {
        decode(
            self.internal(Method::GET, path)
                .header("X-Hosty-App-Identity", token)
                .query(&[("key", key)]),
            None,
        )
        .await
    }

    // Only the explicit consent challenge can start an approval request.
    // Never initiate one for a missing app grant or a forbidden worktree.
    pub async fn install_environment(&self, token: &str, command: &Value) -> Result<Value> {
        let response = self
            .internal(Method::POST, "/core-environments")
            .header("X-Hosty-User-Token", token)
            .json(command)
            .send()
            .await
            .map_err(|_| unavailable())?;
        if response.status() == StatusCode::FORBIDDEN {
            let error: Value =
                serde_json::from_slice(&bounded(response, 8192).await?).unwrap_or_default();
            if error["code"] != "environment_consent_required" {
                return Err(Problem(
                    StatusCode::FORBIDDEN,
                    "Проверьте доступ Harness к окружениям и репозиториям",
                ));
            }
            let review = self
                .call(
                    token,
                    Method::POST,
                    "/core-environments/consent",
                    Some(command),
                )
                .await?;
            let url = review["approvalUrl"]
                .as_str()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                .ok_or_else(unavailable)?;
            return Ok(json!({"approvalUrl":url,"digest":providers::fingerprint(command)}));
        }
        serde_json::from_slice(&checked(response).await?).map_err(|_| unavailable())
    }

    pub async fn wait_for_pulls(&self, token: &str) -> Result<bool> {
        let scope = json!({"allInstalled":true});
        let sub = self
            .identity(
                token,
                Method::POST,
                "/api/pull-requests/subscriptions",
                Some(&scope),
            )
            .await?;
        let id = sub["id"]
            .as_str()
            .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(unavailable)?;
        let mut res = self
            .http
            .get(format!(
                "{}/api/pull-requests/events?subscriptionId={id}",
                self.origin
            ))
            .bearer_auth(&self.service)
            .header("X-Hosty-App-Identity", token)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .map_err(|_| unavailable())?;
        if !res.status().is_success() {
            return Err(unavailable());
        }
        let mut line = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| unavailable())? {
            for byte in chunk {
                if byte == b'\n' {
                    if let Some(event) = line.strip_prefix(b"event:") {
                        match event.trim_ascii() {
                            b"pull-requests.changed" => return Ok(true),
                            b"stream.revoked" => return Err(auth::denied()),
                            _ => {}
                        }
                    }
                    line.clear();
                } else if line.len() < 128 {
                    line.push(byte)
                }
            }
        }
        Err(unavailable())
    }

    pub async fn summaries(&self, token: &str, ids: &[String]) -> Result<reqwest::Response> {
        let response = self
            .stream
            .post(format!(
                "{}/api/internal/apps/{APP_ID}/workspace-inspection/summaries",
                self.origin
            ))
            .bearer_auth(&self.service)
            .header("X-Hosty-User-Token", token)
            .header(header::ACCEPT, "text/event-stream")
            .json(&json!({"workspaceIds":ids}))
            .send()
            .await
            .map_err(|_| unavailable())?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(missing());
        }
        if !response.status().is_success()
            || !response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"))
        {
            return Err(unavailable());
        }
        Ok(response)
    }
}

async fn decode(req: RequestBuilder, body: Option<&Value>) -> Result<Value> {
    let bytes = receive(if let Some(body) = body {
        req.json(body)
    } else {
        req
    })
    .await?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|_| unavailable())
}

async fn receive(req: RequestBuilder) -> Result<Vec<u8>> {
    checked(req.send().await.map_err(|_| unavailable())?).await
}
async fn checked(res: reqwest::Response) -> Result<Vec<u8>> {
    let status = res.status();
    if !status.is_success() {
        return Err(match status {
            StatusCode::UNAUTHORIZED => auth::unauthorized(),
            StatusCode::FORBIDDEN => Problem(
                status,
                "Core отклонил доступ. Проверьте разрешения Harness и подключения.",
            ),
            StatusCode::NOT_FOUND => missing(),
            StatusCode::CONFLICT => {
                let body = bounded(res, 64 * 1024).await?;
                let error: Value = serde_json::from_slice(&body).unwrap_or_default();
                conflict(match error["code"].as_str() {
                    Some(
                        "activation_review_changed"
                        | "activation_source_changed"
                        | "dev_review_stale",
                    ) => {
                        "После проверки изменились исходники или настройки. Закройте окно и заново выберите компоненты."
                    }
                    Some("activation_core_changed") => {
                        "Core перезапустился. Обновите сведения об области и заново проверьте компоненты."
                    }
                    Some("activation_core_source_busy") => {
                        "Ядро занято. Дождитесь завершения работы агентов и операций Git или снимите галочку Hosty Core."
                    }
                    Some("dev_review_required") => {
                        "Для запуска нужны дополнительные разрешения. Выберите рабочую область на карточке приложения в Hosty и проверьте запрос доступа."
                    }
                    Some("dev_backup_external_link") => {
                        "В данных приложения есть ссылка на другой каталог или файл. Проверьте состав резервной копии в Hosty."
                    }
                    Some("activation_recovery_required") => {
                        "Core не смог завершить переключение. Проверьте состояние операции в Hosty и доступ к файлам приложения. Код activation_recovery_required."
                    }
                    Some("local_command_setup_failed") => {
                        "Не удалось подготовить локальный запуск. Проверьте инструменты сборки на хосте и журнал приложения."
                    }
                    Some("activation_setup_failed" | "docker_dev_build_failed") => {
                        "Не удалось собрать или подготовить контейнер. Проверьте журнал сборки в Hosty."
                    }
                    Some("workspace_progress_incomplete") => {
                        "Сначала завершите план рабочей области."
                    }
                    Some("workspace_pr_unverified") => {
                        "Проверьте доступ к PR и убедитесь, что все они влиты."
                    }
                    Some("workspace_dirty") => {
                        "В рабочей области остались изменения или конфликты."
                    }
                    Some("workspace_unmerged") => "В целевую ветку попали ещё не все коммиты.",
                    Some("workspace_environment_stop_failed" | "workspace_environment_busy") => {
                        "Проверьте тестовые окружения и остановите их активных потребителей."
                    }
                    Some("workspace_in_use") => {
                        "Остановите активные сеансы и верните приложения и Core из рабочей области."
                    }
                    Some("environment_workspace_closed") => {
                        "Сначала откройте рабочую область заново."
                    }
                    _ => {
                        "Состояние изменилось или ресурс занят. Обновите данные и повторите попытку."
                    }
                })
            }
            StatusCode::TOO_MANY_REQUESTS => {
                Problem(status, "Core ограничил частоту запросов. Повторите позже.")
            }
            StatusCode::PAYLOAD_TOO_LARGE => Problem(status, "Превышен допустимый размер данных"),
            s if s.is_client_error() => {
                Problem(s, "Core отклонил запрос. Проверьте параметры операции.")
            }
            _ => unavailable(),
        });
    }
    bounded(res, 16 * 1024 * 1024).await
}
pub(crate) async fn bounded(mut res: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > limit {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
