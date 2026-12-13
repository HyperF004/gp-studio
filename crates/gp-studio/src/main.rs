use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde_json::{json, Value};

const INDEX_HTML: &str = include_str!("../../../web/index.html");
const APP_CSS: &str = include_str!("../../../web/app.css");
const APP_JS: &str = include_str!("../../../web/app.js");
const NOTE_JS: &str = include_str!("../../../web/note-sound.js");
const ICON_SVG: &str = include_str!("../../../web/icon.svg");
const MAX_UPLOAD: usize = 64 * 1024 * 1024;
const MAX_HEADER: usize = 64 * 1024;

#[derive(Clone)]
struct Project {
    id: String,
    path: PathBuf,
    name: String,
    title: String,
    artist: String,
    format: &'static str,
    size: u64,
    tracks: Vec<String>,
    bars: usize,
    pages: usize,
    stops: usize,
    owned: bool,
}

impl Project {
    fn meta(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "title": self.title,
            "artist": self.artist,
            "format": self.format,
            "size": self.size,
            "tracks": self.tracks,
            "bars": self.bars,
            "pages": self.pages,
            "stops": self.stops,
        })
    }
}

struct App {
    projects: HashMap<String, Project>,
    cache: HashMap<String, Arc<String>>,
    temp_root: PathBuf,
}

type Shared = Arc<Mutex<App>>;
static COUNTER: AtomicU64 = AtomicU64::new(1);

fn main() -> Result<()> {
    let mut score: Option<PathBuf> = None;
    let mut wants_browser = true;
    let mut start_port: u16 = 7810;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                eprintln!("gp-studio [score.gp|score.gpx|score.gpif] [--port N] [--no-browser]");
                return Ok(());
            }
            "--no-browser" => wants_browser = false,
            "--port" => {
                i += 1;
                start_port = args.get(i).and_then(|s| s.parse().ok()).context("--port wants a number")?;
            }
            other if other.starts_with("--") => anyhow::bail!("unknown option {other}"),
            other => score = Some(PathBuf::from(other)),
        }
        i += 1;
    }

    let temp_root = std::env::temp_dir().join("gp-studio");
    std::fs::create_dir_all(&temp_root).context("creating temp directory")?;
    let mut app = App { projects: HashMap::new(), cache: HashMap::new(), temp_root };

    let mut selected: Option<String> = None;
    if let Some(path) = score {
        match add_path(&mut app, &path, false) {
            Ok(project) => {
                selected = Some(project.id.clone());
                app.projects.insert(project.id.clone(), project);
            }
            Err(e) => {
                eprintln!("gp-studio: cannot open {}: {e:#}", path.display());
                std::process::exit(2);
            }
        }
    }

    let (listener, port) = bind_port(start_port)?;
    let suffix = selected.as_ref().map(|id| format!("?project={id}")).unwrap_or_default();
    let url = format!("http://127.0.0.1:{port}/{suffix}");
    eprintln!("GP Studio: {url}");
    eprintln!("  本地服务只绑定 127.0.0.1；Ctrl+C 退出");
    if wants_browser {
        if let Err(e) = open_browser(&url) {
            eprintln!("  (cannot launch browser: {e}; open the URL above manually)");
        }
    }

    let state: Shared = Arc::new(Mutex::new(app));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(e) = handle_request(stream, &state) {
                        eprintln!("request error: {e:#}");
                    }
                });
            }
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
    Ok(())
}

fn bind_port(start: u16) -> Result<(TcpListener, u16)> {
    let mut last = None;
    for p in start..start.saturating_add(30) {
        match TcpListener::bind(("127.0.0.1", p)) {
            Ok(l) => {
                let port = l.local_addr()?.port();
                return Ok((l, port));
            }
            Err(e) => last = Some(e),
        }
    }
    Err(anyhow::anyhow!("cannot bind 127.0.0.1:{start}..: {last:?}"))
}

fn open_browser(url: &str) -> Result<()> {
    #[cfg(windows)]
    {
        // Prefer a Chromium app window: no tabs, no address bar. This is the
        // closest we get to a desktop shell without shipping a WebView runtime.
        for exe in [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        ] {
            if Path::new(exe).is_file() {
                if std::process::Command::new(exe)
                    .arg(format!("--app={url}"))
                    .arg("--window-size=1500,980")
                    .arg("--no-first-run")
                    .spawn()
                    .is_ok()
                {
                    return Ok(());
                }
            }
        }
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .context("launching browser")?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
    }
    Ok(())
}

fn new_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("p{now:x}{n:x}")
}

fn safe_name(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "score.gp".to_string());
    let mut out = String::new();
    for c in base.chars().take(120) {
        if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    if out.trim().is_empty() { "score.gp".to_string() } else { out }
}

fn extension_of(name: &str) -> String {
    Path::new(name).extension().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn detect_format(data: &[u8], ext: &str) -> Result<&'static str> {
    if data.windows(20).any(|w| w == b"FICHIER GUITAR PRO") {
        anyhow::bail!("旧版 Guitar Pro 二进制格式（.gp3/.gp4/.gp5）目前不在 GP Studio 的读取范围内；请用 GP8 另存为 .gp 或 .gpx");
    }
    if data.starts_with(b"PK\x03\x04") && ext == "gp" {
        return Ok("GP8 .gp");
    }
    if ext == "gpx" {
        return Ok("GPX");
    }
    if ext == "gpif" || data.starts_with(b"<?xml") || data.starts_with(b"<GPIF") {
        return Ok("GPIF");
    }
    if ext == "gp" {
        anyhow::bail!("不是有效的 GP8 .gp 容器（应为 ZIP 包）");
    }
    anyhow::bail!("不支持的文件类型 .{ext}；请选择 .gp / .gpx / .gpif")
}

fn song_meta(data: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(xml) = gp_gpif::extract_score_xml(data) else { return (None, None); };
    let Ok(root) = gp_gpif::xml::parse(&xml) else { return (None, None); };
    let Some(score) = root.child("Score") else { return (None, None); };
    let text = |name: &str| {
        score.child(name).and_then(|c| {
            let t = c.text.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        })
    };
    (text("Title"), text("Artist"))
}

fn add_path(app: &mut App, path: &Path, owned: bool) -> Result<Project> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if data.len() > MAX_UPLOAD {
        anyhow::bail!("文件过大（{} MB，上限 64 MB）", data.len() / 1024 / 1024);
    }
    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "score.gp".into());
    let format = detect_format(&data, &extension_of(&name))?;
    let song = song_meta(&data);
    let (layout, _model) = gp_render::model::load(path).context("解析乐谱失败")?;
    let tracks: Vec<String> = layout.tracks.iter().enumerate().map(|(i, t)| {
        t.name.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("轨道 {}", i + 1))
    }).collect();
    if tracks.is_empty() {
        anyhow::bail!("文件里没有可显示的轨道");
    }
    let (html, pages, stops) = render_player(path, &name, 0, 0, Staff::Auto)?;
    let project = Project {
        id: new_id(),
        path: path.to_path_buf(),
        name: name.clone(),
        title: song.0.unwrap_or_else(|| Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(name.clone())),
        artist: song.1.unwrap_or_default(),
        format,
        size: data.len() as u64,
        tracks,
        bars: layout.master_bars.len(),
        pages,
        stops,
        owned,
    };
    app.cache.insert(cache_key(&project.id, 0, 0, Staff::Auto), Arc::new(html));
    Ok(project)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Staff { Auto, Tab, Notation }

impl Staff {
    fn parse(s: &str) -> Staff {
        match s { "tab" => Staff::Tab, "notation" => Staff::Notation, _ => Staff::Auto }
    }
    fn key(self) -> &'static str {
        match self { Staff::Auto => "auto", Staff::Tab => "tab", Staff::Notation => "notation" }
    }
    fn choice(self) -> gp_render::StaffChoice {
        match self {
            Staff::Auto => gp_render::StaffChoice::Auto,
            Staff::Tab => gp_render::StaffChoice::Tab,
            Staff::Notation => gp_render::StaffChoice::Notation,
        }
    }
}

fn cache_key(id: &str, track: usize, voice: usize, staff: Staff) -> String {
    format!("{}|{}|{}|{}", id, track, voice, staff.key())
}

fn render_player(path: &Path, name: &str, track: usize, voice: usize, staff: Staff) -> Result<(String, usize, usize)> {
    let mut opts = gp_render::RenderOptions::default();
    opts.stretch = gp_render::PLAYER_DEFAULT_STRETCH;
    opts.track = track;
    opts.voice = voice;
    opts.staff = staff.choice();
    let task = gp_render::PlayerTask { input: path.to_path_buf(), output: PathBuf::new(), opts };
    let (html, pages, stops) = gp_render::render_player_html(&task)?;
    let escaped_path = escape_html(&path.display().to_string());
    let escaped_label = escape_html(name);
    let mut html = html.replace(&escaped_path, &escaped_label);
    if !html.contains("/note-sound.js") {
        html = html.replace("</body>", "<script src=\"/note-sound.js\"></script>\n</body>");
    }
    Ok((html, pages, stops))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

struct Request { method: String, path: String, query: String, body: Vec<u8> }

fn read_request(stream: &mut TcpStream) -> Result<Option<Request>> {
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") { break pos; }
        if buf.len() > MAX_HEADER { anyhow::bail!("request header too large"); }
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(e.into()),
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().context("missing request line")?;
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if length > MAX_UPLOAD { anyhow::bail!("upload too large"); }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk)?;
        if n == 0 { break; }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Ok(Some(Request { method, path, query, body }))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn query_value(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode(k) == key { return Some(percent_decode(v)); }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v); i += 3; continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn send(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8], extra: &[(&str, &str)]) -> Result<()> {
    let reason = match status {
        200 => "OK", 400 => "Bad Request", 404 => "Not Found", 405 => "Method Not Allowed",
        413 => "Payload Too Large", 415 => "Unsupported Media Type", 500 => "Internal Server Error", _ => "Error",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n", body.len());
    for (k, v) in extra { head.push_str(&format!("{k}: {v}\r\n")); }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn send_json(stream: &mut TcpStream, status: u16, value: &Value) -> Result<()> {
    send(stream, status, "application/json; charset=utf-8", value.to_string().as_bytes(), &[])
}

fn handle_request(mut stream: TcpStream, state: &Shared) -> Result<()> {
    let Some(req) = read_request(&mut stream)? else { return Ok(()); };
    let method = req.method.as_str();
    let path = req.path.as_str();

    if method == "GET" && (path == "/" || path == "/index.html") {
        return send(&mut stream, 200, "text/html; charset=utf-8", INDEX_HTML.as_bytes(), &[]);
    }
    if method == "GET" && path == "/app.css" {
        return send(&mut stream, 200, "text/css; charset=utf-8", APP_CSS.as_bytes(), &[]);
    }
    if method == "GET" && path == "/app.js" {
        return send(&mut stream, 200, "text/javascript; charset=utf-8", APP_JS.as_bytes(), &[]);
    }
    if method == "GET" && path == "/note-sound.js" {
        return send(&mut stream, 200, "text/javascript; charset=utf-8", NOTE_JS.as_bytes(), &[]);
    }
    if method == "GET" && (path == "/icon.svg" || path == "/favicon.ico") {
        return send(&mut stream, 200, "image/svg+xml", ICON_SVG.as_bytes(), &[]);
    }
    if method == "GET" && path == "/health" {
        return send(&mut stream, 200, "text/plain; charset=utf-8", b"ok", &[]);
    }

    if method == "GET" && path == "/api/projects" {
        let app = state.lock().unwrap();
        let mut list: Vec<Value> = app.projects.values().map(Project::meta).collect();
        list.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
        return send_json(&mut stream, 200, &json!({ "projects": list }));
    }

    if method == "POST" && path == "/api/open" {
        let name = query_value(&req.query, "name").unwrap_or_else(|| "score.gp".into());
        let safe = safe_name(&name);
        let ext = extension_of(&safe);
        if !matches!(ext.as_str(), "gp" | "gpx" | "gpif") {
            return send_json(&mut stream, 415, &json!({ "error": format!("不支持 .{ext}；请选择 .gp / .gpx / .gpif") }));
        }
        let id = new_id();
        let dir = state.lock().unwrap().temp_root.join(&id);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(&safe);
        std::fs::write(&path, &req.body)?;
        let mut app = state.lock().unwrap();
        match add_path(&mut app, &path, true) {
            Ok(project) => {
                let meta = project.meta();
                app.projects.insert(project.id.clone(), project);
                send_json(&mut stream, 200, &json!({ "project": meta }))
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                send_json(&mut stream, 400, &json!({ "error": format!("{e:#}") }))
            }
        }
    } else if method == "DELETE" && path.starts_with("/api/project/") {
        let id = path.trim_start_matches("/api/project/").to_string();
        let mut app = state.lock().unwrap();
        match app.projects.remove(&id) {
            Some(project) => {
                app.cache.retain(|k, _| !k.starts_with(&format!("{id}|")));
                if project.owned {
                    if let Some(dir) = project.path.parent() { let _ = std::fs::remove_dir_all(dir); }
                }
                send_json(&mut stream, 200, &json!({ "ok": true }))
            }
            None => send_json(&mut stream, 404, &json!({ "error": "项目不存在" })),
        }
    } else if method == "GET" && path.starts_with("/api/project/") {
        let id = path.trim_start_matches("/api/project/");
        let app = state.lock().unwrap();
        match app.projects.get(id) {
            Some(p) => send_json(&mut stream, 200, &json!({ "project": p.meta() })),
            None => send_json(&mut stream, 404, &json!({ "error": "项目不存在" })),
        }
    } else if method == "GET" && path.starts_with("/raw/") {
        let id = path.trim_start_matches("/raw/");
        let app = state.lock().unwrap();
        match app.projects.get(id) {
            Some(p) => {
                let data = std::fs::read(&p.path)?;
                send(&mut stream, 200, "application/octet-stream", &data, &[("Content-Disposition", "attachment")])
            }
            None => send_json(&mut stream, 404, &json!({ "error": "项目不存在" })),
        }
    } else if method == "GET" && path.starts_with("/view/") {
        let id = path.trim_start_matches("/view/").split('/').next().unwrap_or("").to_string();
        let track = query_value(&req.query, "track").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        let voice = query_value(&req.query, "voice").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        let staff = Staff::parse(&query_value(&req.query, "staff").unwrap_or_else(|| "auto".into()));
        let (path_in, name, key) = {
            let app = state.lock().unwrap();
            let Some(p) = app.projects.get(&id) else {
                return send_json(&mut stream, 404, &json!({ "error": "项目不存在" }));
            };
            if track >= p.tracks.len() || voice > 3 {
                return send_json(&mut stream, 400, &json!({ "error": "轨道或声部超出范围" }));
            }
            (p.path.clone(), p.name.clone(), cache_key(&id, track, voice, staff))
        };
        let cached = { state.lock().unwrap().cache.get(&key).cloned() };
        let html = match cached {
            Some(h) => h,
            None => {
                let (html, _pages, _stops) = render_player(&path_in, &name, track, voice, staff)
                    .with_context(|| format!("渲染轨道 {} 声部 {}", track + 1, voice + 1))?;
                let html = Arc::new(html);
                state.lock().unwrap().cache.insert(key, Arc::clone(&html));
                html
            }
        };
        send(&mut stream, 200, "text/html; charset=utf-8", html.as_bytes(), &[("X-Frame-Options", "SAMEORIGIN")])
    } else {
        send_json(&mut stream, 404, &json!({ "error": "not found" }))
    }
}
