const DATABASE:&str="provider.sqlite";
fn additional_routes()->Router<App> {Router::new()}
fn start_services(_: &App) {}
fn native_config(app:&App,a:&accounts::Account,cwd:PathBuf)->native::Config{
    native::Config {executable:app.executable.clone(),endpoint:a.endpoint.clone(),auth:a.auth.clone(),cwd,home:a.home.clone(),api_key:a.api_key.clone()}
}
include!("../agent/service.rs");
