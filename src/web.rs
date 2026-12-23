//! Web server: the configuration page and its JSON API.

use crate::engine;
use crate::login::{self, Login};
use crate::model::*;
use crate::runner::{new_task, ts, Manager};
use crate::{i18n, schedule, tr};
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as AxPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::Local;
use serde::Deserialize;
use serde_json::json;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

const INDEX: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const LANG_JS: &str = include_str!("../assets/lang.js");
const LOGIN: &str = include_str!("../assets/login.html");
const LOGIN_JS: &str = include_str!("../assets/login.js");
const STYLE: &str = include_str!("../assets/style.css");
const ICON: &[u8] = include_bytes!("../assets/icon.png");
const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
/// Nothing on the page comes from anywhere else, and no text shown on it can run as a script.
const POLICY: &str = "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

type St = Arc<Manager>;

/// What every request is checked against (see `guard`).
#[derive(Clone)]
struct Guard {
    /// Login with HF_PASSWORD, if set.
    auth: Option<Arc<Login>>,
    /// Further host names the page may be opened under (HF_ALLOWED_HOSTS, comma separated),
    /// e.g. the name of a reverse proxy. Lower case, without port.
    allowed_hosts: Vec<String>,
    /// Reverse proxies whose X-Forwarded-For names the visitor (HF_TRUSTED_PROXIES).
    proxies: Vec<IpAddr>,
    m: St,
}

impl Guard {
    fn from_env(m: St) -> Guard {
        let auth = match (std::env::var("HF_PASSWORD"), std::env::var("HF_USER")) {
            (Ok(pass), user) if !pass.is_empty() => {
                Some(Arc::new(Login::new(user.ok().filter(|u| !u.is_empty()).unwrap_or_else(|| "admin".into()), pass)))
            },
            _ => None,
        };
        let allowed_hosts = std::env::var("HF_ALLOWED_HOSTS")
            .unwrap_or_default()
            .split(',')
            .map(host_name)
            .filter(|h| !h.is_empty())
            .collect();
        let proxies = std::env::var("HF_TRUSTED_PROXIES")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<IpAddr>().map(|ip| ip.to_canonical()).map_err(|_| eprintln!("{}", tr!("HF_TRUSTED_PROXIES: \"{p}\" is not an IP address", "HF_TRUSTED_PROXIES: „{p}“ ist keine IP-Adresse"))).ok())
            .collect();
        Guard { auth, allowed_hosts, proxies, m }
    }

    fn visitor(&self, peer: Option<&ConnectInfo<SocketAddr>>, headers: &HeaderMap) -> IpAddr {
        login::visitor(peer.map(|c| c.0.ip()).unwrap_or(IpAddr::from([0, 0, 0, 0])), headers, &self.proxies)
    }
}

/// A login is set (HF_PASSWORD not empty).
pub fn login_configured() -> bool {
    std::env::var("HF_PASSWORD").map(|p| !p.is_empty()).unwrap_or(false)
}

/// HF_INSECURE_NO_LOGIN=1: the network may reach the page without a login (only behind a
/// reverse proxy that does its own login).
pub fn insecure_no_login() -> bool {
    std::env::var("HF_INSECURE_NO_LOGIN").map(|v| !v.is_empty() && v != "0").unwrap_or(false)
}

/// The host name of a Host header value or an Origin ("http://name:port"): lower case,
/// without scheme, port or IPv6 brackets.
fn host_name(s: &str) -> String {
    let s = s.trim().to_ascii_lowercase();
    let s = s.split_once("://").map(|(_, a)| a.to_string()).unwrap_or(s);
    let s = s.split('/').next().unwrap_or("");
    if let Some(v6) = s.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("").to_string();
    }
    match s.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h.to_string(),
        _ => s.to_string(),
    }
}

/// Requests that change something must come from this page itself, not from another web
/// site the browser happens to show (cross-site request forgery). Browsers send `Origin`
/// (or at least `Sec-Fetch-Site`) with such requests; tools like curl send neither.
/// `api`: other sites may not even ask. Looking into a folder can already do harm: on
/// Windows, `\\server\share` logs in to that server with the name of the user.
fn same_origin_ok(method: &Method, headers: &HeaderMap, allowed: &[String], api: bool) -> bool {
    let site = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok());
    let foreign = matches!(site, Some("cross-site") | Some("same-site"));
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return !(api && foreign);
    }
    let hdr = |n: header::HeaderName| headers.get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
    if let Some(origin) = hdr(header::ORIGIN) {
        if origin.trim() == "null" {
            return false;
        }
        let o = host_name(&origin);
        let host = hdr(header::HOST).map(|h| host_name(&h)).unwrap_or_default();
        return (!host.is_empty() && o == host) || allowed.contains(&o);
    }
    !foreign
}

/// Without a login only addresses and "localhost" are accepted as host: a foreign web site
/// cannot point one of its own names at this computer and read the page (DNS rebinding).
fn host_ok_without_login(headers: &HeaderMap, allowed: &[String]) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else { return true };
    let h = host_name(host);
    h == "localhost" || h.parse::<std::net::IpAddr>().is_ok() || allowed.contains(&h)
}

pub fn router(m: St) -> Router {
    let g = Guard::from_env(m.clone());
    let door = Router::new()
        .route("/login", get(login_page))
        .route("/login.js", get(|| async { asset(SCRIPT, LOGIN_JS) }))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", STYLE) }))
        .route("/icon.png", get(|| async { ([(header::CONTENT_TYPE, "image/png")], ICON) }))
        .route("/api/login", post(log_in))
        .route("/api/logout", post(log_out))
        .with_state(g.clone());
    let api = Router::new()
        .route("/", get(index))
        .route("/app.js", get(|| async { asset(SCRIPT, APP_JS) }))
        .route("/lang.js", get(|| async { asset(SCRIPT, LANG_JS) }))
        .route("/healthz", get(|| async { "ocr-hotfolder ok" }))
        .route("/api/state", get(state))
        .route("/api/tasks", post(create_task))
        .route("/api/tasks/import", post(import_task))
        .route("/api/tasks/{id}", put(update_task).delete(delete_task))
        .route("/api/tasks/{id}/copy", post(copy_task))
        .route("/api/tasks/{id}/run", post(run_task))
        .route("/api/tasks/{id}/stop", post(stop_task))
        .route("/api/tasks/{id}/on", post(switch_on))
        .route("/api/tasks/{id}/off", post(switch_off))
        .route("/api/tasks/{id}/export", get(export_task))
        .route("/api/tasks/{id}/logs", get(list_logs))
        .route("/api/tasks/{id}/logs/{name}", get(get_log))
        .route("/api/check", post(check))
        .route("/api/sample", post(sample))
        .route("/api/held/release", post(release))
        .route("/api/resume", post(resume))
        .route("/api/history", get(history))
        .route("/api/settings", put(put_settings))
        .route("/api/language", put(put_language))
        .route("/api/system", get(system))
        .route("/api/folders", get(browse).post(make_folder))
        .route("/api/process", post(process_file))
        .route("/api/jobs", get(list_jobs))
        .route("/api/jobs/{id}/files/{idx}", get(job_file))
        // Tasks with long lists of corrections; files have limits of their own.
        .layer(DefaultBodyLimit::max(8 << 20))
        .with_state(m);
    api.merge(door).layer(middleware::from_fn_with_state(g, guard))
}

/// Every request: same-origin check for changes, then the login (or, without a login,
/// the host check). Only the health check, the login page, its style and the icon are always open.
async fn guard(State(g): State<Guard>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/healthz" {
        return next.run(req).await;
    }
    let refuse = |why: String| failed(StatusCode::FORBIDDEN, why);
    if !same_origin_ok(req.method(), req.headers(), &g.allowed_hosts, path.starts_with("/api/")) {
        return refuse(tr!("Refused: the request does not come from this page.", "Abgelehnt: Die Anfrage kommt nicht von dieser Seite."));
    }
    let wants_page = path == "/"
        || req.method() == Method::GET && req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("text/html"));
    // Basic is for scripts only: a browser that remembers it would never see the login page
    // and could not log out.
    let allowed = g.auth.as_ref().is_none_or(|a| {
        a.has_session(req.headers())
            || path.starts_with("/api/") && !wants_page && a.script_allowed(g.visitor(req.extensions().get(), req.headers()), req.headers())
    });
    let open = matches!(path, "/login" | "/login.js" | "/api/login" | "/style.css" | "/icon.png");
    let mut res = match &g.auth {
        Some(_) if !open && !allowed => {
            // A page opened by hand leads to the login, a request of the page gets an answer.
            // No WWW-Authenticate: browsers would show their own password window.
            if wants_page {
                Redirect::to("/login").into_response()
            } else {
                failed(StatusCode::UNAUTHORIZED, tr!("Please log in.", "Bitte anmelden."))
            }
        }
        None if !host_ok_without_login(req.headers(), &g.allowed_hosts) => {
            refuse(tr!(
                "Refused: unknown host name. Without a password the page can only be opened through localhost or an IP address (further names: HF_ALLOWED_HOSTS).",
                "Abgelehnt: unbekannter Rechnername. Ohne Passwort ist die Seite nur über localhost oder eine IP-Adresse erreichbar (weitere Namen: HF_ALLOWED_HOSTS)."
            ))
        }
        _ => next.run(req).await,
    };
    let h = res.headers_mut();
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    // Always the page of the running version, and nothing of it stays in the browser's
    // cache after logging out.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// The browser reaches a proxy in front of this service through https.
fn https(headers: &HeaderMap) -> bool {
    headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case("https"))
}

async fn login_page(State(g): State<Guard>, headers: HeaderMap) -> Response {
    if g.auth.as_ref().is_none_or(|a| a.has_session(&headers)) {
        return Redirect::to("/").into_response();
    }
    if !accept_language(&headers).is_empty() {
        g.m.first_language(accept_language(&headers));
    }
    let mut html = LOGIN.replace("{{lang}}", i18n::code());
    for (key, text) in [
        ("{{title}}", tr!("Log in", "Anmelden")),
        ("{{password}}", tr!("Password", "Passwort")),
        ("{{unreachable}}", tr!("The service cannot be reached.", "Der Dienst ist nicht erreichbar.")),
    ] {
        html = html.replace(key, &text);
    }
    ([(header::CONTENT_TYPE, HTML)], html).into_response()
}

#[derive(Deserialize)]
struct Password {
    password: String,
}

async fn log_in(State(g): State<Guard>, headers: HeaderMap, info: Option<Extension<ConnectInfo<SocketAddr>>>, Json(p): Json<Password>) -> Response {
    let Some(a) = &g.auth else { return StatusCode::NO_CONTENT.into_response() };
    match a.log_in(g.visitor(info.as_deref(), &headers), &p.password) {
        Ok(Some(token)) => (StatusCode::NO_CONTENT, [(header::SET_COOKIE, login::cookie(&token, https(&headers)))]).into_response(),
        Ok(None) => failed(StatusCode::UNAUTHORIZED, tr!("The password is wrong.", "Das Passwort ist falsch.")),
        Err(secs) => failed(
            StatusCode::TOO_MANY_REQUESTS,
            tr!("Too many wrong passwords. Please try again in {secs} seconds.", "Zu viele falsche Passwörter. Bitte in {secs} Sekunden noch einmal versuchen."),
        ),
    }
}

async fn log_out(State(g): State<Guard>, headers: HeaderMap) -> Response {
    if let Some(a) = &g.auth {
        a.log_out(&headers);
    }
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, login::cookie("", https(&headers)))]).into_response()
}

/// What the person has to correct, and in which field.
fn refused(problems: Vec<Problem>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "problems": problems }))).into_response()
}

fn failed(status: StatusCode, text: String) -> Response {
    (status, Json(json!({ "problems": [Problem::from(text)] }))).into_response()
}

fn bad(text: String) -> Response {
    failed(StatusCode::BAD_REQUEST, text)
}

/// `{}` or the error.
fn done(r: Result<(), String>) -> Response {
    r.map_or_else(bad, |()| Json(json!({})).into_response())
}

fn accept_language(headers: &HeaderMap) -> &str {
    headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()).unwrap_or("")
}

fn asset(kind: &'static str, content: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind)], content).into_response()
}

/// Everything the page asks for again and again.
fn state_of(m: &Manager) -> serde_json::Value {
    json!({
        "tasks": m.list(),
        "held": m.held(),
        "notices": m.notices(),
        "warnings": m.warnings(),
        "paused": m.paused(),
        "now": ts(),
    })
}

async fn index(State(m): State<St>, headers: HeaderMap) -> Response {
    m.first_language(accept_language(&headers));
    let initial = json!({
        "state": state_of(&m),
        "settings": m.settings().masked(),
        "newTask": new_task(&m.data_dir),
        "languages": engine::LANGUAGES,
        "placeholders": crate::naming::TOKENS,
        "login": login_configured(),
        "version": env!("CARGO_PKG_VERSION"),
        "maxUpload": MAX_UPLOAD,
        "maxSample": MAX_SAMPLE,
    });
    let html = INDEX.replace("{{lang}}", i18n::code()).replace("{{initial}}", &initial.to_string().replace('<', "\\u003c"));
    ([(header::CONTENT_TYPE, HTML)], html).into_response()
}

async fn state(State(m): State<St>) -> Response {
    Json(state_of(&m)).into_response()
}

// ---------------------------------------------------------------- tasks

async fn create_task(State(m): State<St>, Json(mut t): Json<Task>) -> Response {
    t.id.clear();
    t.clear_masks();
    t.outputs.iter_mut().for_each(|o| o.uid.clear());
    m.upsert(t).map_or_else(refused, |t| Json(t.masked()).into_response())
}

async fn update_task(State(m): State<St>, AxPath(id): AxPath<String>, Json(mut t): Json<Task>) -> Response {
    t.id = id;
    m.upsert(t).map_or_else(refused, |t| Json(t.masked()).into_response())
}

async fn import_task(State(m): State<St>, Json(v): Json<serde_json::Value>) -> Response {
    m.import(v).map_or_else(bad, |(t, note)| Json(json!({ "task": t.masked(), "note": note })).into_response())
}

async fn delete_task(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    done(m.delete(&id))
}

async fn copy_task(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    m.copy(&id).map_or_else(bad, |t| Json(t.masked()).into_response())
}

async fn run_task(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    m.run_now(&id).map_or_else(refused, |()| Json(json!({})).into_response())
}

async fn stop_task(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    m.stop(&id).map_or_else(refused, |off| Json(json!({ "switchedOff": off })).into_response())
}

async fn switch_on(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    m.set_enabled(&id, true).map_or_else(refused, |()| Json(json!({})).into_response())
}

async fn switch_off(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    m.set_enabled(&id, false).map_or_else(refused, |()| Json(json!({})).into_response())
}

/// The task as a file. Passwords never leave the server.
async fn export_task(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    let Some(t) = m.get(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let body = serde_json::to_string_pretty(&t.without_secrets()).unwrap_or_default();
    ([(header::CONTENT_TYPE, "application/json".to_string()), attachment(&format!("{}.task.json", t.name))], body).into_response()
}

/// Offer something for download under this name.
fn attachment(name: &str) -> (header::HeaderName, String) {
    let ascii: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_ ()".contains(c) { c } else { '_' }).collect();
    let encoded: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b".-_".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"))
}

async fn list_logs(State(m): State<St>, AxPath(id): AxPath<String>) -> Response {
    Json(m.logs(&id)).into_response()
}

async fn get_log(State(m): State<St>, AxPath((id, name)): AxPath<(String, String)>) -> Response {
    match m.log_text(&id, &name) {
        Some(t) => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], t).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What is wrong with a task as it is in the editor, and when it would start next.
async fn check(State(m): State<St>, Json(t): Json<Task>) -> Response {
    let first = schedule::next_start(&t.start, Local::now());
    let next: Vec<String> = std::iter::successors(first, |d| schedule::next_start(&t.start, *d)).take(3).map(|d| d.format("%Y-%m-%d %H:%M").to_string()).collect();
    Json(json!({ "next": next, "problems": m.validate(&t) })).into_response()
}

// ---------------------------------------------------------------- settings

async fn put_settings(State(m): State<St>, Json(mut s): Json<Settings>) -> Response {
    let old = m.settings();
    let address = s.webhook.trim();
    let problem = |text: String| refused(vec![Problem::at("webhook", text)]);
    if address == mask_url(&old.webhook) {
        // It came back as shown (path masked): keep the stored one.
        s.webhook = old.webhook;
    } else if address.contains('\u{2022}') {
        return problem(tr!(
            "The address still contains hidden parts. Please enter it completely or leave it unchanged.",
            "Die Adresse enthält noch ausgeblendete Teile. Bitte ganz neu eingeben oder unverändert lassen."
        ));
    } else if !address.is_empty() && !["http://", "https://"].iter().any(|p| address.starts_with(p)) {
        return problem(tr!("Only addresses that begin with http:// or https:// are possible.", "Möglich sind nur Adressen, die mit http:// oder https:// beginnen."));
    }
    match m.set_settings(s) {
        Ok(()) => Json(m.settings().masked()).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct Language {
    language: String,
}

async fn put_language(State(m): State<St>, Json(l): Json<Language>) -> Response {
    done(m.set_settings(Settings { language: l.language, ..m.settings() }))
}

/// Which models are there, and how busy the computer is.
async fn system() -> Response {
    static SYSTEM: std::sync::LazyLock<std::sync::Mutex<sysinfo::System>> = std::sync::LazyLock::new(Default::default);
    let cpu = {
        let mut sys = SYSTEM.lock().unwrap();
        sys.refresh_cpu_usage();
        sys.global_cpu_usage()
    };
    let memory = crate::load::memory();
    Json(json!({
        "models": crate::ocr::status(),
        "threads": crate::load::threads(0),
        "cpu": cpu,
        "memory": memory.map(|m| m.total),
        "free": memory.map(|m| m.free),
    }))
    .into_response()
}

// ---------------------------------------------------------------- folders

#[derive(Deserialize)]
struct Folder {
    #[serde(default)]
    path: String,
}

/// The folders inside a folder, for choosing one.
async fn browse(Query(q): Query<Folder>) -> Response {
    let start = if q.path.trim().is_empty() { if cfg!(windows) { "C:\\" } else { "/" }.to_string() } else { q.path.trim().to_string() };
    let look = move || {
        let p = std::path::PathBuf::from(&start);
        let entries = std::fs::read_dir(&p).map_err(|e| {
            let p = p.display();
            tr!("The folder {p} cannot be opened: {e}", "Der Ordner {p} kann nicht geöffnet werden: {e}")
        })?;
        let mut folders: Vec<String> = entries
            .filter_map(|e| e.ok())
            // Links to folders count as folders.
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with(['.', '$', '@']))
            .collect();
        folders.sort_by_key(|d| d.to_lowercase());
        let sep = std::path::MAIN_SEPARATOR.to_string();
        Ok::<_, String>(json!({ "path": p.display().to_string(), "parent": p.parent().map(|x| x.display().to_string()), "folders": folders, "separator": sep }))
    };
    match tokio::task::spawn_blocking(look).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e.to_string()),
    }
}

/// Make one new folder in an existing one.
async fn make_folder(Json(q): Json<Folder>) -> Response {
    let path = q.path.trim().to_string();
    done(crate::outfile::create_folders(std::path::Path::new(&path)).map_err(|e| tr!("The folder {path} cannot be created: {e}", "Der Ordner {path} kann nicht angelegt werden: {e}")))
}

// ---------------------------------------------------------------- single files

#[derive(Deserialize)]
struct Upload {
    #[serde(default)]
    name: String,
    task: Option<String>,
    /// "1": save the results in the output folders of the task.
    keep: Option<String>,
}

/// Largest file accepted from the page (which checks the same limits).
const MAX_UPLOAD: u64 = 1 << 30;
/// Largest file for trying out settings, which is held in memory.
const MAX_SAMPLE: usize = 64 << 20;

fn too_large(limit: u64) -> String {
    let mb = limit >> 20;
    tr!("The file is too large, the limit is {mb} MB.", "Die Datei ist zu groß, möglich sind höchstens {mb} MB.")
}

/// Process one file at once. The body is the file itself, written to disk as it arrives.
async fn process_file(State(m): State<St>, Query(q): Query<Upload>, headers: HeaderMap, body: Body) -> Response {
    // Announced as too large: refused before anything is read.
    let announced = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    if announced.is_some_and(|n| n > MAX_UPLOAD) {
        return failed(StatusCode::PAYLOAD_TOO_LARGE, too_large(MAX_UPLOAD));
    }
    let up = match m.prepare_single(q.task.as_deref(), &q.name) {
        Ok(u) => u,
        Err(e) => return bad(e),
    };
    if let Err((status, e)) = receive_upload(body, &up.path).await {
        return failed(status, e);
    }
    m.start_single(up, q.keep.as_deref() == Some("1")).map_or_else(bad, |j| Json(j).into_response())
}

async fn receive_upload(body: Body, path: &std::path::Path) -> Result<(), (StatusCode, String)> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let failed = |e: String| (StatusCode::BAD_REQUEST, tr!("The file could not be received: {e}", "Die Datei konnte nicht empfangen werden: {e}"));
    let mut file = tokio::fs::File::create(path).await.map_err(|e| failed(e.to_string()))?;
    let mut stream = body.into_data_stream();
    let mut size = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| failed(e.to_string()))?;
        size += chunk.len() as u64;
        if size > MAX_UPLOAD {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, too_large(MAX_UPLOAD)));
        }
        file.write_all(&chunk).await.map_err(|e| failed(e.to_string()))?;
    }
    file.flush().await.map_err(|e| failed(e.to_string()))
}

async fn list_jobs(State(m): State<St>) -> Response {
    Json(m.jobs()).into_response()
}

async fn job_file(State(m): State<St>, AxPath((id, idx)): AxPath<(String, usize)>) -> Response {
    let Some((name, path)) = m.job_output(&id, idx) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(file) = tokio::fs::File::open(&path).await else { return StatusCode::NOT_FOUND.into_response() };
    // Sent in pieces as it is read, not loaded whole.
    let data = Body::from_stream(futures_util::stream::unfold(Some(file), |f| async move {
        use tokio::io::AsyncReadExt;
        let mut f = f?;
        let mut buf = vec![0u8; 64 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)), Some(f)))
            }
            Err(e) => Some((Err(e), None)),
        }
    }));
    let kind = match crate::sources::ext_of(&path).as_str() {
        "pdf" => "application/pdf",
        "txt" => "text/plain; charset=utf-8",
        "html" => HTML,
        _ => "application/octet-stream",
    };
    ([(header::CONTENT_TYPE, kind.to_string()), attachment(&name)], data).into_response()
}

/// Try out settings on the first page of a file. The body is the task as JSON on one line,
/// followed by the unmodified file.
async fn sample(State(m): State<St>, Query(q): Query<Upload>, body: Body) -> Response {
    let up = match m.prepare_single(None, &q.name) {
        Ok(up) => up,
        Err(e) => return bad(e),
    };
    let Ok(data) = axum::body::to_bytes(body, MAX_SAMPLE + (1 << 20)).await else {
        return failed(StatusCode::PAYLOAD_TOO_LARGE, too_large(MAX_SAMPLE as u64));
    };
    let line = data.iter().position(|&b| b == b'\n').unwrap_or(0);
    let task: Task = match serde_json::from_slice(&data[..line]) {
        Ok(t) => t,
        Err(e) => return bad(e.to_string()),
    };
    if let Err(e) = tokio::fs::write(&up.path, &data[line + 1..]).await {
        return bad(e.to_string());
    }
    drop(data);
    let slot = m.doc_slot().await;
    let work = move || {
        // The file is removed again when `up` is dropped.
        let (_slot, up) = (slot, up);
        engine::sample(&task, &up.path)
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e.to_string()),
    }
}

// ---------------------------------------------------------------- history

#[derive(Deserialize, Default)]
#[serde(default)]
struct HistoryQuery {
    q: String,
    errors: bool,
    offset: i64,
}

async fn history(State(m): State<St>, Query(query): Query<HistoryQuery>) -> Response {
    m.journal.dashboard(&query.q, query.errors, query.offset).map_or_else(|e| bad(e.to_string()), |v| Json(v).into_response())
}

#[derive(Deserialize)]
struct Release {
    id: String,
    key: String,
    /// Save it even if it is read with little certainty.
    #[serde(default)]
    accept: bool,
}

async fn release(State(m): State<St>, Json(r): Json<Release>) -> Response {
    done(m.release(&r.id, &r.key, r.accept))
}

async fn resume(State(m): State<St>) -> Response {
    done(m.resume())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(header::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        m
    }

    #[test]
    fn host_names() {
        assert_eq!(host_name("localhost:8080"), "localhost");
        assert_eq!(host_name("http://Example.COM:8080"), "example.com");
        assert_eq!(host_name("https://ocr.example.com"), "ocr.example.com");
        assert_eq!(host_name("[::1]:8080"), "::1");
        assert_eq!(host_name("192.168.1.5"), "192.168.1.5");
    }

    #[test]
    fn changes_only_from_this_page() {
        let none: Vec<String> = vec![];
        let post = |h: &[(&str, &str)], allowed: &[String]| same_origin_ok(&Method::POST, &headers(h), allowed, true);
        assert!(post(&[("host", "localhost:8080"), ("origin", "http://localhost:8080")], &none));
        assert!(!post(&[("host", "localhost:8080"), ("origin", "https://evil.example")], &none));
        assert!(!post(&[("host", "localhost:8080"), ("origin", "null")], &none));
        assert!(!post(&[("host", "localhost:8080"), ("sec-fetch-site", "cross-site")], &none));
        assert!(post(&[("host", "localhost:8080"), ("sec-fetch-site", "same-origin")], &none));
        assert!(post(&[("host", "localhost:8080")], &none), "tools like curl send no Origin");
        let look = |site: &str, api| same_origin_ok(&Method::GET, &headers(&[("host", "localhost:8080"), ("sec-fetch-site", site)]), &none, api);
        assert!(look("cross-site", false), "a link to the page");
        assert!(look("same-origin", true) && look("none", true) && !look("cross-site", true) && !look("same-site", true));
        // A reverse proxy that passes its own Host: allowed by name.
        let proxy = vec!["ocr.example.com".to_string()];
        assert!(post(&[("host", "10.0.0.5:8080"), ("origin", "https://ocr.example.com")], &proxy));
    }

    #[test]
    fn without_login_only_local_names_and_addresses() {
        let none: Vec<String> = vec![];
        for ok in ["localhost:8080", "127.0.0.1:8080", "192.168.1.5:8080", "[::1]:8080"] {
            assert!(host_ok_without_login(&headers(&[("host", ok)]), &none), "{ok}");
        }
        assert!(!host_ok_without_login(&headers(&[("host", "evil.example:8080")]), &none));
        assert!(host_ok_without_login(&headers(&[("host", "scanner-pc:8080")]), &["scanner-pc".to_string()]));
    }
}
