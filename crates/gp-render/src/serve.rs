//! A tiny local web UI: `gp serve`.
//!
//! Why a server and not a desktop window:
//!
//! * The renderer already speaks SVG, which is what a browser displays best.
//! * No GUI toolkit means no extra dependency, no platform branch, and the
//!   window is literally the same page you can also double-click from disk
//!   (`gp player`). One renderer, two entry points.
//! * It binds `127.0.0.1` only: nothing on the network can reach it, and the
//!   handler refuses any path that is not a score file under an allowed root.
//!
//! Routes:
//!
//! | route | meaning |
//! |---|---|
//! | `GET /` | index: every `*.gp` / `*.gpx` / `*.gpif` under the roots |
//! | `GET /p?f=<path>` | the player page for one score (built on demand) |
//! | `GET /raw?f=<path>` | the original bytes, for downloading |
//! | `GET /health` | `ok`, for scripts |
//!
//! Threads: one per connection, and player pages are cached by
//! `(path, mtime, len)` so a second visit is instant. There is no request
//! logging beyond one line per page build, because a practice session reloads
//! often and the noise would bury the interesting lines.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result};

use crate::PlayerTask;

/// How deep the index walks. Three levels covers `samples/`, `out/<case>/` and
/// `analysis/resources/<dll>/...` without turning into a full-disk scan.
const MAX_DEPTH: usize = 3;

/// Extensions the index will offer. `.gpif` is included because a bare GPIF is
/// a legal score input to the renderer.
const EXTENSIONS: &[&str] = &["gp", "gpx", "gpif"];

pub struct ServeOptions {
    pub roots: Vec<PathBuf>,
    pub port: u16,
    /// Open the browser once the listener is up.
    pub open: bool,
}

/// One score found by the index.
#[derive(Clone, Debug)]
pub struct Found {
    pub abs: PathBuf,
    /// Path as shown to the user: relative to the root that produced it.
    pub label: String,
    pub size: u64,
    pub mtime: Option<SystemTime>,
}

/// Walk the roots and collect score files, newest first.
pub fn scan(roots: &[PathBuf], max_depth: usize) -> Vec<Found> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in roots {
        walk(root, root, 0, max_depth, &mut out, &mut seen);
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.label.cmp(&b.label)));
    out
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<Found>,
    seen: &mut std::collections::HashSet<PathBuf>,
) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            walk(root, &path, depth + 1, max_depth, out, seen);
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canon) {
            continue;
        }
        let label = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| path.to_string_lossy().to_string())
            .replace('\\', "/");
        out.push(Found {
            abs: path,
            label,
            size: meta.len(),
            mtime: meta.modified().ok(),
        });
    }
}

/// `(path, length, mtime, track, voice)` — the selection belongs in the key,
/// otherwise switching track would serve the previous track's page from cache.
type Cache = Arc<Mutex<HashMap<(PathBuf, u64, u64, usize, usize), Arc<Vec<u8>>>>>;

/// Resolve a requested `f=` value against the roots, refusing escapes.
pub fn resolve(roots: &[PathBuf], want: &str) -> Option<PathBuf> {
    let decoded = percent_decode(want);
    if decoded.contains("..") {
        return None;
    }
    let candidate = PathBuf::from(decoded.replace('/', std::path::MAIN_SEPARATOR_STR));
    // Absolute requests are accepted only if they land inside a root.
    let tries: Vec<PathBuf> = if candidate.is_absolute() {
        vec![candidate]
    } else {
        roots.iter().map(|r| r.join(&candidate)).collect()
    };
    for path in tries {
        let Ok(canon) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canon.is_file() {
            continue;
        }
        if roots.iter().any(|r| {
            std::fs::canonicalize(r)
                .map(|root| canon.starts_with(&root))
                .unwrap_or(false)
        }) {
            return Some(canon);
        }
    }
    None
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Run the server. Blocks until the process is killed.
pub fn serve(opts: ServeOptions) -> Result<()> {
    anyhow::ensure!(!opts.roots.is_empty(), "no roots to serve");
    let listener = TcpListener::bind(("127.0.0.1", opts.port))
        .with_context(|| format!("binding 127.0.0.1:{}", opts.port))?;
    let port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{}/", port);
    eprintln!("gp serve: {url}");
    eprintln!(
        "  roots: {}",
        opts.roots
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    eprintln!("  Ctrl+C 退出（单进程，不写文件，不联网）");

    if opts.open {
        open_browser(&url);
    }

    let state = Arc::new(State {
        roots: opts.roots.clone(),
        cache: Arc::new(Mutex::new(HashMap::new())),
    });

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            // A browser dropping a keep-alive socket is normal; ignore.
            let _ = handle(stream, &state);
        });
    }
    Ok(())
}

struct State {
    roots: Vec<PathBuf>,
    cache: Cache,
}

fn handle(mut stream: TcpStream, state: &State) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    // Drain headers; we only need the request line.
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        return write_response(&mut stream, 405, "text/plain; charset=utf-8", b"method not allowed");
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    let f = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("f="))
        .map(percent_decode);
    // Optional track / voice selection: `/p?f=score.gp&t=1&v=0`. Absent means
    // track 0 voice 0, which is what every link in the index sends.
    let track = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("t="))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let voice = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("v="))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);

    match path {
        "/health" => write_response(&mut stream, 200, "text/plain; charset=utf-8", b"ok"),
        "/" => {
            let found = scan(&state.roots, MAX_DEPTH);
            let html = index_html(&found);
            write_response(&mut stream, 200, "text/html; charset=utf-8", html.as_bytes())
        }
        "/p" => {
            let Some(f) = f else {
                return write_response(&mut stream, 400, "text/plain; charset=utf-8", b"missing f=");
            };
            let Some(file) = resolve(&state.roots, &f) else {
                return write_response(
                    &mut stream,
                    404,
                    "text/plain; charset=utf-8",
                    b"not found (or outside the served roots)",
                );
            };
            let body = player_page(state, &file, track, voice)?;
            write_response(&mut stream, 200, "text/html; charset=utf-8", &body)
        }
        "/raw" => {
            let Some(f) = f else {
                return write_response(&mut stream, 400, "text/plain; charset=utf-8", b"missing f=");
            };
            let Some(file) = resolve(&state.roots, &f) else {
                return write_response(&mut stream, 404, "text/plain; charset=utf-8", b"not found");
            };
            let mut buf = Vec::new();
            std::fs::File::open(&file)?.read_to_end(&mut buf)?;
            write_response(&mut stream, 200, "application/octet-stream", &buf)
        }
        _ => write_response(&mut stream, 404, "text/plain; charset=utf-8", b"no such route"),
    }
}

/// Build (or reuse) the player page for one file.
fn player_page(state: &State, file: &Path, track: usize, voice: usize) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(file)?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // The selection is part of the key: two tracks of one score are two pages.
    let key = (file.to_path_buf(), len, mtime, track, voice);
    if let Some(hit) = state.cache.lock().unwrap().get(&key) {
        return Ok(hit.as_ref().clone());
    }

    let started = std::time::Instant::now();
    let mut opts = crate::RenderOptions::default();
    // The served page must look like `gp player` does, including the wider body:
    // a server that quietly reverted to the calibrated 1.0 stretch would look
    // cramped again and nobody would know why.
    opts.stretch = crate::PLAYER_DEFAULT_STRETCH;
    opts.track = track;
    opts.voice = voice;
    let task = PlayerTask {
        input: file.to_path_buf(),
        // The output path is unused on this route: the bytes go to the socket.
        output: PathBuf::new(),
        opts,
    };
    let (html, n_pages, n_stops) = crate::render_player_html(&task)?;
    let bytes = html.into_bytes();

    let mut cache = state.cache.lock().unwrap();
    // Keep the cache small: a practice session touches a handful of scores, and
    // a page is a few hundred KB.
    if cache.len() > 8 {
        cache.clear();
    }
    cache.insert(key, Arc::new(bytes.clone()));
    drop(cache);

    eprintln!(
        "  built {} in {:.2}s ({} pages, {} beats, {} B)",
        file.display(),
        started.elapsed().as_secs_f64(),
        n_pages,
        n_stops,
        bytes.len()
    );
    Ok(bytes)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn human_size(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.1} KB", f / K)
    } else {
        format!("{:.1} MB", f / K / K)
    }
}

fn index_html(found: &[Found]) -> String {
    let rows = found
        .iter()
        .map(|f| {
            let q = percent_encode(&f.label);
            format!(
                "<tr data-name=\"{name}\"><td><a href=\"/p?f={q}\">{label}</a></td>\
<td class=\"num\">{size}</td>\
<td><a class=\"mini\" href=\"/raw?f={q}\">下载</a></td></tr>",
                name = html_escape(&f.label.to_ascii_lowercase()),
                q = q,
                label = html_escape(&f.label),
                size = human_size(f.size),
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>gp-rs · 选一份谱</title>
<style>
  :root {{ --bg:#16181d; --fg:#e8e6e3; --dim:#8a8f98; --panel:#1e2128; --line:#2b2f38; }}
  * {{ box-sizing: border-box; }}
  body {{ margin:0; background:var(--bg); color:var(--fg);
    font:13px/1.6 -apple-system,"Segoe UI","Microsoft YaHei",sans-serif; }}
  header {{ padding:16px 22px 10px; border-bottom:1px solid var(--line); background:var(--panel); }}
  h1 {{ font-size:15px; margin:0 0 3px; font-weight:600; }}
  .sub {{ color:var(--dim); font-size:12px; }}
  .bar {{ padding:10px 22px; display:flex; gap:10px; align-items:center; }}
  input[type=search] {{ flex:1; max-width:420px; background:#2a2f3a; color:var(--fg);
    border:1px solid #3a404d; border-radius:6px; padding:6px 10px; font:inherit; }}
  input[type=search]:focus {{ outline:1px solid #4a5468; }}
  #count {{ color:var(--dim); font-size:12px; }}
  table {{ width:100%; border-collapse:collapse; }}
  th, td {{ text-align:left; padding:5px 22px; border-bottom:1px solid #20242c; }}
  th {{ color:var(--dim); font-weight:500; font-size:11.5px;
    position:sticky; top:0; background:var(--bg); }}
  td.num {{ color:var(--dim); font-variant-numeric:tabular-nums; width:110px; }}
  a {{ color:#79b8ff; text-decoration:none; }}
  a:hover {{ text-decoration:underline; }}
  a.mini {{ color:var(--dim); font-size:11.5px; }}
  tr:hover {{ background:#1b1f26; }}
</style></head><body>
<header>
  <h1>gp-rs · 选一份谱</h1>
  <div class="sub">{n} 份 · 点击即开播放器（走针 + 当前拍高亮，静音）· 全部离线，不出本机</div>
</header>
<div class="bar">
  <input type="search" id="q" placeholder="过滤：文件名 / 目录…" autofocus>
  <span id="count"></span>
</div>
<table><thead><tr><th>文件</th><th>大小</th><th></th></tr></thead>
<tbody id="rows">
{rows}
</tbody></table>
<script>
const q = document.getElementById("q");
const rows = [...document.querySelectorAll("#rows tr")];
const count = document.getElementById("count");
function apply() {{
  const v = q.value.trim().toLowerCase();
  let n = 0;
  for (const r of rows) {{
    const hit = !v || r.dataset.name.includes(v);
    r.style.display = hit ? "" : "none";
    if (hit) n++;
  }}
  count.textContent = n + " / " + rows.length;
}}
q.addEventListener("input", apply);
apply();
</script>
</body></html>
"##,
        n = found.len(),
        rows = rows
    )
}
