//! OCR Hot Folder: watches folders for scans and turns them into searchable documents.
//!
//! Usage: ocr-hotfolder [--data DIR] [--port N] [--bind ADDR] [--healthcheck]
//! Environment: HF_DATA_DIR, HF_PORT, HF_BIND (default 127.0.0.1), HF_USER / HF_PASSWORD
//! (login page, required when the page is reachable from the network), HF_ALLOWED_HOSTS,
//! HF_TRUSTED_PROXIES, HF_INSECURE_NO_LOGIN (see web.rs), HF_AUTO_RESUME, HF_STOP_TIMEOUT,
//! HF_MODELS_DIR, HF_VERAPDF.

mod cleanup;
mod dict;
mod engine;
mod export;
mod i18n;
mod journal;
mod jpeg;
mod layout;
mod load;
mod login;
mod migrate;
mod model;
mod naming;
mod ocr;
mod outfile;
mod pdfin;
mod pdfout;
mod perspective;
mod quality;
mod residue;
mod runner;
#[cfg(test)]
mod scan_tests;
mod schedule;
mod sources;
mod watch;
mod web;

use i18n::tr;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

struct Args {
    data: PathBuf,
    port: u16,
    bind: String,
    no_browser: bool,
    healthcheck: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        data: std::env::var("HF_DATA_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("data")),
        port: std::env::var("HF_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8080),
        // Only this computer by default; the container image sets HF_BIND=0.0.0.0.
        bind: std::env::var("HF_BIND").ok().filter(|b| !b.trim().is_empty()).unwrap_or_else(|| "127.0.0.1".into()),
        no_browser: std::env::var("HF_NO_BROWSER").map(|v| !v.is_empty() && v != "0").unwrap_or(false),
        healthcheck: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--data" => a.data = it.next().map(PathBuf::from).unwrap_or(a.data),
            "--port" => a.port = it.next().and_then(|p| p.parse().ok()).unwrap_or(a.port),
            "--bind" => a.bind = it.next().unwrap_or(a.bind),
            "--no-browser" => a.no_browser = true,
            "--healthcheck" => a.healthcheck = true,
            "-h" | "--help" => {
                println!("ocr-hotfolder [--data DIR] [--port N] [--bind ADDR] [--no-browser] [--healthcheck]");
                println!("ocr-hotfolder --ocr IMAGE [fast]");
                std::process::exit(0);
            }
            other => {
                eprintln!("{}", tr!("Unknown option: {other}", "Unbekannte Option: {other}"));
                std::process::exit(2);
            },
        }
    }
    a
}

fn main() {
    load::lower_priority();
    // Until the settings are read: the language of the system.
    i18n::set(i18n::preferred(&["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.is_empty()).unwrap_or_default()));
    run();
}

#[tokio::main]
async fn run() {
    // Quick test of the recognition: ocr-hotfolder --ocr <image> [fast]
    let raw: Vec<String> = std::env::args().collect();
    if raw.len() >= 3 && raw[1] == "--ocr" {
        limit_threads(0);
        let img = image::open(&raw[2]).expect("image").to_rgb8();
        let m = ocr::models().expect("models");
        let t = std::time::Instant::now();
        println!("Orientation: {:?}  noise: {:.1}", m.orientation(&img), ocr::noise_level(&img));
        let p = ocr::OcrParams { thorough: raw.get(3).map(|s| s != "fast").unwrap_or(true), ..Default::default() };
        let page = m.recognize_page(&img, &p).expect("OCR");
        println!("{}", page.plain_text());
        println!("({} lines, certainty {:.2}, {:?})", page.lines.len(), page.mean_confidence(), t.elapsed());
        return;
    }
    let args = parse_args();
    // Container health check: exit 0 when the service answers on its port.
    if args.healthcheck {
        std::process::exit(if is_our_service(args.port).await { 0 } else { 1 });
    }

    // Already running on this port? Then just show it instead of failing.
    if is_our_service(args.port).await {
        let url = format!("http://127.0.0.1:{}/", args.port);
        println!("{}", tr!("OCR Hot Folder is already running: {url}", "OCR Hot Folder läuft bereits: {url}"));
        if !args.no_browser {
            open_browser(&url);
        }
        return;
    }
    let mut listener = None;
    for p in args.port..args.port.saturating_add(20) {
        // Host names ("localhost") are resolved; an address that cannot be used is an error,
        // never a silent fallback to all network interfaces.
        match tokio::net::TcpListener::bind((args.bind.trim(), p)).await {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => eprintln!("{}", tr!("Port {p} is in use, trying the next one.", "Port {p} ist belegt, der nächste wird versucht.")),
            Err(e) => {
                eprintln!("{}", tr!("The address {}:{p} cannot be used: {e}", "Die Adresse {}:{p} kann nicht verwendet werden: {e}"; args.bind));
                std::process::exit(1);
            }
        }
    }
    let Some(listener) = listener else {
        eprintln!("{}", tr!("No free port found from {} on.", "Ab Port {} ist keiner frei."; args.port));
        std::process::exit(1);
    };
    let local: SocketAddr = match listener.local_addr() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let port = local.port();
    // Reachable from the network: only with a login (or when explicitly allowed without one,
    // e.g. behind a reverse proxy that does its own login).
    let network = !local.ip().is_loopback();
    if network && !web::login_configured() && !web::insecure_no_login() {
        eprintln!("{}", tr!(
            "Not started: the page could be opened from the network at {local}, but no password is set.\n\
             Anybody there could then have files on this computer read and written.\n\n\
             Please do one of these:\n\
             - set a password with the environment variable HF_PASSWORD\n\
             - use it on this computer only: HF_BIND=127.0.0.1 or --bind 127.0.0.1\n\
             - behind a reverse proxy with a login of its own: HF_INSECURE_NO_LOGIN=1",
            "Nicht gestartet: Die Seite wäre unter {local} aus dem Netzwerk erreichbar, aber es ist kein Passwort gesetzt.\n\
             Jeder dort könnte dann Dateien auf diesem Rechner lesen und schreiben lassen.\n\n\
             Bitte eins davon tun:\n\
             - ein Passwort mit der Umgebungsvariablen HF_PASSWORD setzen\n\
             - nur auf diesem Rechner nutzen: HF_BIND=127.0.0.1 oder --bind 127.0.0.1\n\
             - hinter einem Reverse-Proxy mit eigener Anmeldung: HF_INSECURE_NO_LOGIN=1"
        ));
        std::process::exit(2);
    }
    let manager = match runner::Manager::load(args.data.clone()) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{}", tr!("Not started, so that no settings get lost: {e}", "Nicht gestartet, damit keine Einstellungen verloren gehen: {e}"));
            std::process::exit(1);
        }
    };
    limit_threads(manager.settings().cores);
    // After a crash in the middle of a document nothing goes on by itself.
    if let Some(why) = manager.paused() {
        println!("{why}");
    } else if let Err(e) = manager.resume_uploads() {
        eprintln!("{e}");
        std::process::exit(1);
    }
    // Load the recognition models in the background so the first file is quick.
    std::thread::spawn(|| {
        if let Err(e) = ocr::models() {
            eprintln!("{}", i18n::error(e));
        }
    });
    {
        let m = manager.clone();
        tokio::task::spawn_blocking(move || {
            let n = m.sweep_leftovers();
            if n > 0 {
                println!("{}", tr!("Incomplete files of earlier runs removed: {n}", "Unvollständige Dateien früherer Läufe entfernt: {n}"));
            }
        });
    }
    spawn_scheduler(manager.clone());
    spawn_shutdown(manager.clone());
    let url = if local.ip().is_unspecified() || local.ip().is_loopback() { format!("http://127.0.0.1:{port}/") } else { format!("http://{local}/") };
    let data = manager.data_dir.display();
    println!("{}", tr!(
        "OCR Hot Folder {} is running.\n  Page: {url}\n  Data: {data}",
        "OCR Hot Folder {} läuft.\n  Seite: {url}\n  Daten: {data}";
        env!("CARGO_PKG_VERSION")
    ));
    if !network {
        println!("{}", tr!(
            "  Only on this computer. For the network: --bind 0.0.0.0 and HF_PASSWORD",
            "  Nur auf diesem Rechner. Fürs Netzwerk: --bind 0.0.0.0 und HF_PASSWORD"
        ));
    }
    if !args.no_browser {
        open_browser(&url);
    }
    let app = web::router(manager);
    // Serving goes on while running documents are finished; `spawn_shutdown` ends the process.
    let _ = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
}

/// Thread pools read these variables when they are first used; set ones are kept.
fn limit_threads(setting: usize) {
    for name in ["RTEN_NUM_THREADS", "RAYON_NUM_THREADS"] {
        if std::env::var_os(name).is_none() {
            std::env::set_var(name, load::threads(setting).to_string());
        }
    }
}

/// How long running documents may take to finish when the service is stopped (seconds,
/// HF_STOP_TIMEOUT). The default fits Docker's 10 seconds before it kills the container.
fn stop_timeout() -> Duration {
    Duration::from_secs(std::env::var("HF_STOP_TIMEOUT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8))
}

/// On Ctrl+C, SIGTERM or closing the window: start nothing new, let running documents finish
/// (their originals are handled and the state saved as usual), then exit. A second signal
/// exits at once.
fn spawn_shutdown(m: std::sync::Arc<runner::Manager>) {
    tokio::spawn(async move {
        let window_closed = shutdown_signal().await;
        // Windows ends the process about five seconds after the window was closed.
        let grace = if window_closed { stop_timeout().min(Duration::from_secs(4)) } else { stop_timeout() };
        println!("{}", tr!("Shutting down, documents in progress are finished first ({} s at most).", "Wird beendet, laufende Dokumente werden noch fertiggestellt (höchstens {} s)."; grace.as_secs()));
        let code = tokio::select! {
            done = m.shutdown(grace) => {
                if !done {
                    println!("{}", tr!("Not everything was finished in time. Interrupted documents are held back.", "Nicht alles wurde rechtzeitig fertig. Unterbrochene Dokumente sind zurückgestellt."));
                }
                0
            }
            _ = shutdown_signal() => {
                m.save();
                130
            }
        };
        std::process::exit(code);
    });
}

/// Whether this program already answers on the port.
async fn is_our_service(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let probe = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        s.write_all(b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await.ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.ok()?;
        Some(String::from_utf8_lossy(&buf).contains("ocr-hotfolder ok"))
    };
    tokio::time::timeout(Duration::from_secs(2), probe).await.ok().flatten().unwrap_or(false)
}

/// Open the web page in the default browser on a desktop (not in a container).
fn open_browser(url: &str) {
    let r = if cfg!(windows) {
        std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        std::process::Command::new("xdg-open").arg(url).spawn()
    } else {
        return;
    };
    if r.is_err() {
        println!("{}", tr!("Please open in the browser: {url}", "Bitte im Browser öffnen: {url}"));
    }
}

fn spawn_scheduler(m: std::sync::Arc<runner::Manager>) {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_secs(1));
        for second in 1u64.. {
            iv.tick().await;
            m.tick();
            if second % (24 * 3600) == 0 {
                let m = m.clone();
                tokio::task::spawn_blocking(move || m.sweep_jobs(false));
            }
        }
    });
}

/// Waits for Ctrl+C, SIGTERM or (Windows) the console window being closed; true for the latter.
async fn shutdown_signal() -> bool {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(windows)]
    let close = async {
        match tokio::signal::windows::ctrl_close() {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(windows))]
    let close = std::future::pending::<()>();
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => false, _ = term => false, _ = close => true }
}
