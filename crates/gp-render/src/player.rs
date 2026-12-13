//! The player: one self-contained `.html` with the score, the clock and a
//! playhead.
//!
//! Design constraints, in order:
//!
//! 1. **No server, no dependencies.** The output is a single file that opens by
//!    double-click from any folder. Everything (SVG, timeline JSON, CSS, JS) is
//!    inlined, and nothing is fetched over the network.
//! 2. **The SVG is the source of truth for geometry.** The playhead is placed
//!    from the same mm numbers the renderer emitted, so it cannot drift from
//!    the glyphs.
//! 3. **The clock lives in JavaScript, not in Rust.** Rust only ships the table
//!    of stops. Speed changes, seeking and looping are then free, and pausing
//!    does not block anything.
//! 4. **Silent.** No audio is generated or loaded. This is a follow-along view:
//!    the playhead tells you *when* to play, and the highlighted beat tells you
//!    *what*. That is the request, and it is also the only thing we can do
//!    without RSE samples.

use anyhow::Result;

use crate::timeline::Timeline;

/// Everything the HTML needs about one page.
pub struct PageSvg {
    pub index: usize,
    pub svg: String,
}

/// Render the standalone player.
///
/// `pages` must be in page order; the timeline was built over the same slice.
pub fn to_html(
    title: &str,
    source: &str,
    timeline: &Timeline,
    pages: &[PageSvg],
    staff: &str,
    tag: &str,
    extras: &str,
) -> Result<String> {
    let tempo_json = tempo_to_json(timeline);
    let notes_html = timeline
        .notes
        .iter()
        .map(|n| format!("<li>{}</li>", escape_html(n)))
        .collect::<Vec<_>>()
        .join("");

    let mut page_html = String::new();
    for page in pages {
        // The SVG is inlined, not linked: a `<img src="data:...">` would make the
        // playhead a separate layer that cannot share the page's coordinate
        // system without a second transform. One inline `<svg>` keeps the mm
        // numbers identical to what the renderer checked against GP8.
        page_html.push_str(&format!(
            "<div class=\"sheet\" data-page=\"{}\">{}</div>\n",
            page.index, page.svg
        ));
    }

    let html = format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
  :root {{
    --bg: #16181d; --fg: #e8e6e3; --dim: #8a8f98;
    --accent: #ff5252; --beat: #ffd166; --panel: #1e2128;
  }}
  * {{ box-sizing: border-box; }}
  html, body {{ margin: 0; height: 100%; }}
  body {{
    background: var(--bg); color: var(--fg);
    font: 13px/1.5 -apple-system, "Segoe UI", "Microsoft YaHei", sans-serif;
    display: flex; flex-direction: column;
  }}
  header {{
    display: flex; align-items: center; gap: 12px;
    padding: 8px 14px; background: var(--panel);
    border-bottom: 1px solid #2b2f38; flex: 0 0 auto;
  }}
  header h1 {{ font-size: 13px; font-weight: 600; margin: 0; }}
  header .sub {{ color: var(--dim); font-size: 12px; }}
  .spacer {{ flex: 1; }}
  button {{
    background: #2a2f3a; color: var(--fg); border: 1px solid #3a404d;
    border-radius: 6px; padding: 5px 11px; font: inherit; cursor: pointer;
  }}
  button:hover {{ background: #333947; }}
  button:active {{ transform: translateY(1px); }}
  button.primary {{ background: #d94a4a; border-color: #e05a5a; }}
  button.primary:hover {{ background: #e45555; }}
  select, input[type=range] {{ font: inherit; }}
  select {{
    background: #2a2f3a; color: var(--fg); border: 1px solid #3a404d;
    border-radius: 6px; padding: 4px 7px;
  }}
  #stage {{
    flex: 1; overflow: auto; padding: 16px;
    display: flex; flex-direction: column; align-items: center; gap: 16px;
  }}
  /* The wrapper is `.sheet`, NOT `.page`: the renderer already emits a
     `<rect class="page">` as the paper background *inside* every SVG, and a
     `.page` selector would match both — which is exactly how this broke once
     (querySelector("svg") on the rect returned null). */
  .sheet {{
    background: #fff; border-radius: 3px; box-shadow: 0 3px 14px #0006;
    line-height: 0;
  }}
  .sheet svg {{ display: block; }}
  /* Playhead: a red line whose height is set per-stop from the staff extent.
     Positioned in the SVG's own px space, which is mm x PX_PER_MM. */
  .playhead {{
    stroke: var(--accent); stroke-width: 1.4; stroke-linecap: round;
    opacity: 0.9; pointer-events: none;
  }}
  .playhead-cap {{
    fill: var(--accent); pointer-events: none;
  }}
  .cur-beat {{
    fill: var(--beat); opacity: 0.22; pointer-events: none;
  }}
  footer {{
    flex: 0 0 auto; background: var(--panel); border-top: 1px solid #2b2f38;
    padding: 6px 14px; display: flex; align-items: center; gap: 12px;
    font-size: 12px;
  }}
  footer .clock {{ font-variant-numeric: tabular-nums; color: var(--dim); min-width: 108px; }}
  footer .where {{ font-variant-numeric: tabular-nums; }}
  #notes {{ margin: 0; padding: 4px 14px 8px 30px; color: var(--dim); font-size: 11.5px; }}
  #notes li {{ margin: 1px 0; }}
  .hidden {{ display: none; }}
</style>
</head>
<body>
<header>
  <h1>{title_esc}</h1>
  <span class="sub">{source_esc} · {staff_esc} · {tag_esc} · {n_pages} 页 · {n_stops} 拍 · {bpm} BPM{extras_esc}</span>
  <span class="spacer"></span>
  <button id="play" class="primary">▶ 播放</button>
  <button id="back">⏮ 开头</button>
  <label>速度
    <select id="speed">
      <option value="0.5">0.5×</option>
      <option value="0.75">0.75×</option>
      <option value="1" selected>1×</option>
      <option value="1.25">1.25×</option>
      <option value="1.5">1.5×</option>
      <option value="2">2×</option>
    </select>
  </label>
  <label><input type="checkbox" id="loop"> 循环</label>
  <label><input type="checkbox" id="follow" checked> 跟随</label>
  <label title="用 WebAudio 现场合成，不加载任何音频文件">
    <input type="checkbox" id="metro"> 节拍器
  </label>
  <input type="range" id="vol" min="0" max="100" value="55" style="width:70px" title="节拍器音量">
  <select id="timbre" title="节拍器音色">
    <option value="click" selected>咔哒</option>
    <option value="wood">木鱼</option>
    <option value="beep">蜂鸣</option>
  </select>
  <select id="subdiv" title="每拍细分">
    <option value="1" selected>每拍</option>
    <option value="2">八分</option>
    <option value="3">三连</option>
    <option value="4">十六分</option>
  </select>
  <label>缩放
    <select id="zoom">
      <option value="fit">适应宽度</option>
      <option value="0.5">50%</option>
      <option value="0.75">75%</option>
      <option value="1">100%</option>
      <option value="1.25">125%</option>
      <option value="1.5">150%</option>
      <option value="2">200%</option>
    </select>
  </label>
</header>

<div id="stage">
{page_html}</div>

<footer>
  <span class="clock"><span id="t-now">0:00.0</span> / <span id="t-total">0:00.0</span></span>
  <input type="range" id="seek" min="0" max="1000" value="0" style="flex:1">
  <span class="where" id="where">—</span>
  <span class="where" id="ticks" title="已排入音频队列的节拍器咔哒数">节拍 0</span>
</footer>
<ul id="notes">{notes_html}</ul>

<script>
"use strict";
// ---------------------------------------------------------------------------
// Data shipped from Rust. `stops` is the clock: every entry is one beat of
// voice 0 with its start time (seconds), duration, page/system and mm geometry.
// ---------------------------------------------------------------------------
const STOPS = {stops_json};
// The metronome grid, one row per bar: [start seconds, bar seconds, beats].
// Deliberately NOT derived from STOPS — a metronome keeps time, it does not
// follow the notes.
const BARS = {bars_json};
const TEMPO = {tempo_json};
const BPM_BASE = {bpm_base};
const TOTAL = {total_sec};
const PX_PER_MM = {px_per_mm};

const stage   = document.getElementById("stage");
const pages   = [...stage.querySelectorAll(".sheet")];
const btns    = {{ play: document.getElementById("play"), back: document.getElementById("back") }};
const speedEl = document.getElementById("speed");
const loopEl  = document.getElementById("loop");
const followEl= document.getElementById("follow");
const seekEl  = document.getElementById("seek");
const tNow    = document.getElementById("t-now");
const tTotal  = document.getElementById("t-total");
const whereEl = document.getElementById("where");
const ticksEl = document.getElementById("ticks");
const metroEl = document.getElementById("metro");
const timbreEl = document.getElementById("timbre");
const subdivEl = document.getElementById("subdiv");
const volEl   = document.getElementById("vol");
const zoomEl  = document.getElementById("zoom");

// One overlay per page, appended into the page's own <svg> so the coordinate
// system is shared with the glyphs (no transform bookkeeping, no drift).
const overlays = pages.map(p => {{
  const svg = p.querySelector("svg");
  const g = document.createElementNS("http://www.w3.org/2000/svg", "g");
  g.setAttribute("class", "playhead-layer");
  const rect = document.createElementNS("http://www.w3.org/2000/svg", "rect");
  rect.setAttribute("class", "cur-beat");
  const line = document.createElementNS("http://www.w3.org/2000/svg", "line");
  line.setAttribute("class", "playhead");
  const cap = document.createElementNS("http://www.w3.org/2000/svg", "circle");
  cap.setAttribute("class", "playhead-cap");
  cap.setAttribute("r", "3.2");
  g.appendChild(rect); g.appendChild(line); g.appendChild(cap);
  svg.appendChild(g);
  return {{ svg, g, rect, line, cap }};
}});

// ---------------------------------------------------------------------------
// Clock
// ---------------------------------------------------------------------------
let playing = false;
let speed = 1;
let t = 0;              // transport position, seconds
let lastFrame = 0;
let rafId = 0;

// ---------------------------------------------------------------------------
// Metronome
//
// ## Timing: the standard lookahead scheduler
//
// From Chris Wilson's "A tale of two clocks" (web.dev/articles/audio-scheduling):
// the main thread's timers jitter by tens of milliseconds while the audio
// hardware clock is sample-accurate, so the two must be *cooperating* — a coarse
// timer decides "what to play next", and every note is placed at an exact
// `AudioContext.currentTime` with `start(t)`/AudioParam automation. His reference
// numbers are a 100 ms lookahead on a 25 ms tick; we schedule 150 ms ahead from
// the animation loop, which is the same idea with more slack for layout jank.
//
// The consequence that matters here: the *visual* playhead must also follow the
// audio clock. When audio is running, `t` is derived from `actx.currentTime`
// rather than accumulated frame deltas, so the red line and the click cannot
// drift apart over a long practice session.
//
// ## Sound: what a metronome actually sounds like
//
// Not a sustained beep. Two independent references agree on the shape:
//
//   * "Choose a soft woodblock or short tick. Avoid piercing beeps. Separate
//     downbeat sound (beat 1) from other beats." — a metronome buying guide's
//     quick-answer list (bamazingmusic.com).
//   * A production UI-sound spec for a "detent click": filtered white noise,
//     very short attack and ring, exponential decay implemented as
//     `setTargetAtTime` with `tau = ring / 6.908` (the time to fall 60 dB) —
//     screenrove.com. We moved the filter from band-pass to high-pass and added
//     a 20 ms sine body: the old 2.7 kHz band-pass sounded muffled under a
//     guitar, which is exactly what a practice click must not do.
//   * `@audio/synth-rhythm` (a click-track reference generator) uses **1000 Hz
//     for regular beats and 1500 Hz for the downbeat, at full amplitude on the
//     accent and 0.7x elsewhere** — decaying tone **bursts**, not tones.
//
// So a click is a *transient*: a few milliseconds, bright, with the downbeat
// being a different sound and not merely a louder one. The 2026-12-05 version
// was a 45 ms square wave at 1760/1320 Hz — a piercing buzz that smeared into
// the next 16th. This one is a high-passed noise attack plus a very short sine
// body, and pausing cancels queued nodes instead of leaving them to fire into a
// suspended clock.
// ---------------------------------------------------------------------------
const LOOKAHEAD = 0.15;   // seconds of audio queued ahead of the playhead
let actx = null;
let resumePending = false;
let metroLevel = 0.55;
let schedNext = 0;        // index of the next stop to queue
let ticks = 0;            // clicks queued since the page loaded
let noiseBuf = null;      // shared 1 s white-noise buffer, built on first use
let timbre = "click";     // click | wood | beep
let subdiv = 1;           // clicks per written beat: 1 | 2 | 3 | 4
const liveNodes = new Set(); // scheduled sources we can stop on pause

function ensureAudio() {{
  if (!actx) {{
    const Ctor = window.AudioContext || window.webkitAudioContext;
    if (!Ctor) return null;
    actx = new Ctor();
    // A context can be suspended by the OS (device change, tab throttling).
    // Re-arm the scheduler when it comes back, otherwise the transport keeps
    // moving and the click track silently loses every beat.
    actx.addEventListener("statechange", () => {{
      if (!playing || !metroEl.checked) return;
      if (actx.state === "running") {{
        ticksEl.style.color = "";
        ticksEl.textContent = "节拍 " + ticks;
        resetScheduler();
      }}
    }});
  }}
  if (actx.state !== "running" && !resumePending) {{
    resumePending = true;
    actx.resume().then(() => {{
      resumePending = false;
      if (playing && metroEl.checked) resetScheduler();
    }}).catch(() => {{ resumePending = false; }});
  }}
  return actx;
}}

function track(node) {{
  liveNodes.add(node);
  if (node.addEventListener) node.addEventListener("ended", () => liveNodes.delete(node));
}}

function stopScheduled() {{
  for (const node of liveNodes) {{ try {{ node.stop(); }} catch (e) {{}} }}
  liveNodes.clear();
}}

function noise(ctx) {{
  if (!noiseBuf) {{
    const n = Math.floor(ctx.sampleRate * 0.25);
    noiseBuf = ctx.createBuffer(1, n, ctx.sampleRate);
    const d = noiseBuf.getChannelData(0);
    for (let i = 0; i < n; i++) d[i] = Math.random() * 2 - 1;
  }}
  return noiseBuf;
}}

// Every click, scheduled or simulated. `#selftest` reads this instead of the
// speaker, so the metronome can be checked without hearing it.
const clickLog = [];
let audioOn = true;

function queueClick(at, kind) {{
  clickLog.push({{ at, kind }});
  ticks++;
  if (ticksEl) ticksEl.textContent = "节拍 " + ticks;
  if (audioOn && actx) audioClick(at, kind);
}}

/// Exponential decay to -60 dB in `ring` seconds, the way a mixing engineer
/// would set it: `setTargetAtTime` with `tau = ring / 6.908`.
function decay(gainParam, t0, peak, attack, ring) {{
  gainParam.setValueAtTime(0, t0);
  gainParam.linearRampToValueAtTime(peak, t0 + attack);
  gainParam.setTargetAtTime(0, t0 + attack, Math.max(ring, 0.001) / 6.908);
}}

/// One click. `kind` is `"accent"` (bar downbeat), `"beat"`, or `"sub"`
/// (a subdivision). Each timbre is a different *sound*, not a different volume.
function audioClick(at, kind) {{
  const ctx = actx;
  // Never schedule into a suspended/interrupted clock: those nodes either get
  // dropped or fire in a clump when the context resumes.
  if (!ctx || ctx.state !== "running") return;
  const t0 = Math.max(at, ctx.currentTime + 0.002);
  const accent = kind === "accent";
  const sub = kind === "sub";

  // Per-timbre constants. Regular = 1.0, accent brighter + louder, subdivision
  // quieter and duller so the pulse stays the loudest thing you hear.
  let peak = metroLevel * (accent ? 0.5 : sub ? 0.12 : 0.28);

  if (timbre === "click") {{
    // Crisp practice click: high-passed noise for the attack plus a very short
    // sine body, so it cuts through a guitar without the dull thud of the old
    // 2.7 kHz band-pass.
    const src = ctx.createBufferSource();
    src.buffer = noise(ctx);
    const hp = ctx.createBiquadFilter();
    hp.type = "highpass";
    hp.frequency.value = accent ? 5200 : sub ? 3200 : 4200;
    hp.Q.value = 0.7;
    const gain = ctx.createGain();
    decay(gain.gain, t0, peak, 0.0008, accent ? 0.020 : sub ? 0.008 : 0.013);
    src.connect(hp).connect(gain).connect(ctx.destination);
    track(src);
    src.start(t0);
    src.stop(t0 + 0.04);
    const body = ctx.createOscillator();
    const bg = ctx.createGain();
    body.type = "triangle";
    body.frequency.setValueAtTime(accent ? 2600 : sub ? 1500 : 1900, t0);
    body.frequency.exponentialRampToValueAtTime(accent ? 1900 : sub ? 1200 : 1500, t0 + 0.012);
    decay(bg.gain, t0, peak * (accent ? 0.35 : sub ? 0.12 : 0.22), 0.0006, 0.010);
    body.connect(bg).connect(ctx.destination);
    track(body);
    body.start(t0);
    body.stop(t0 + 0.03);
    return;
  }}

  if (timbre === "wood") {{
    // Two inharmonic sines with a fast downward glide: a woodblock knock.
    const base = accent ? 880 : sub ? 560 : 700;
    for (const [ratio, level] of [[1, 1], [1.5, 0.45]]) {{
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = "sine";
      osc.frequency.setValueAtTime(base * ratio * 1.18, t0);
      osc.frequency.exponentialRampToValueAtTime(base * ratio, t0 + 0.018);
      decay(gain.gain, t0, peak * level, 0.0015, accent ? 0.045 : 0.030);
      osc.connect(gain).connect(ctx.destination);
      track(osc);
      osc.start(t0);
      osc.stop(t0 + 0.12);
    }}
    return;
  }}

  // "beep": the @audio/synth-rhythm reference — a decaying sine burst at
  // 1000 Hz, 1500 Hz on the downbeat.
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  osc.type = "sine";
  osc.frequency.setValueAtTime(accent ? 1500 : sub ? 900 : 1000, t0);
  decay(gain.gain, t0, peak, 0.001, accent ? 0.040 : sub ? 0.018 : 0.030);
  osc.connect(gain).connect(ctx.destination);
  track(osc);
  osc.start(t0);
  osc.stop(t0 + 0.08);
}}

// Queue every click that belongs to `[t, t + LOOKAHEAD*speed]`.
function scheduleMetronome() {{
  if (!metroEl.checked || !playing) return;
  // Muted (selftest) runs must not need an AudioContext: the point is to check
  // the horizon arithmetic, which does not touch audio at all.
  if (audioOn) {{
    const ctx = ensureAudio();
    // If the context is still suspended, do not advance `schedNext`: the click
    // would be thrown away and every following beat would be one short.
    if (!ctx || ctx.state !== "running") return;
  }}
  const horizon = t + LOOKAHEAD * speed;
  while (schedNext < GRID.length && GRID[schedNext].t <= horizon) {{
    const beat = GRID[schedNext];
    const lead = (beat.t - t) / speed;        // wall seconds from now
    if (lead >= -0.02) {{
      const at = actx ? actx.currentTime + Math.max(lead, 0) : beat.t;
      queueClick(at, beat.kind);
    }}
    schedNext++;
  }}
}}

// The bar grid expanded to click positions. Rebuilt when the subdivision
// changes; a pure function of BARS + subdiv, so nothing is stored twice.
let GRID = [];
function buildGrid() {{
  const out = [];
  for (const [start, seconds, beats] of BARS) {{
    if (!(seconds > 0)) continue;
    const n = beats * subdiv;
    for (let i = 0; i < n; i++) {{
      const kind = i === 0 ? "accent" : (i % subdiv === 0 ? "beat" : "sub");
      out.push({{ t: start + seconds * i / n, kind }});
    }}
  }}
  GRID = out;
}}

// `schedNext` indexes GRID (clicks), not STOPS (score events). They have
// different lengths and different timestamps: using indexAt() here made a seek
// jump the click cursor far ahead, so the metronome went silent until much
// later (or forever). Find the first click at/after the new transport time.
function resetScheduler() {{
  let lo = 0, hi = GRID.length;
  while (lo < hi) {{
    const mid = (lo + hi) >> 1;
    if (GRID[mid].t < t - 1e-6) lo = mid + 1; else hi = mid;
  }}
  schedNext = lo;
}}


function fmt(sec) {{
  if (!isFinite(sec)) sec = 0;
  const m = Math.floor(sec / 60);
  const s = sec - m * 60;
  return m + ":" + (s < 10 ? "0" : "") + s.toFixed(1);
}}

// Index of the stop that is current at time `x`. Binary search, then walk to the
// last stop sharing that timestamp (a chord can be split across several stops).
function indexAt(x) {{
  if (!STOPS.length) return -1;
  let lo = 0, hi = STOPS.length - 1, ans = 0;
  while (lo <= hi) {{
    const mid = (lo + hi) >> 1;
    if (STOPS[mid].t <= x + 1e-9) {{ ans = mid; lo = mid + 1; }} else {{ hi = mid - 1; }}
  }}
  return ans;
}}

function paint() {{
  tTotal.textContent = fmt(TOTAL);
  const i = indexAt(t);
  if (i < 0) return;
  const s = STOPS[i];
  tNow.textContent = fmt(t);
  whereEl.textContent = "小节 " + (s.mb + 1) + " · 第 " + (s.beat + 1) + " 拍 · " +
    (s.rest ? "休止" : "发声") + " · " + bpmAt(s.mb).toFixed(0) + " BPM" +
    (s.pass > 1 ? " · 第 " + s.pass + " 遍" : "");

  // Hide the overlay on every page but this stop's.
  overlays.forEach((o, idx) => o.g.style.display = (idx === s.page) ? "" : "none");
  const o = overlays[s.page];
  if (!o) return;

  const slotX = s.x * PX_PER_MM;
  const x2 = s.xEnd * PX_PER_MM;
  // TAB numbers are centred in their slot, so the playhead sits at the slot
  // midpoint; the highlight still spans the whole slot.
  const x = s.center ? (slotX + x2) * 0.5 : slotX;
  const y1 = s.yTop * PX_PER_MM;
  const y2 = s.yBot * PX_PER_MM;
  const pad = 5;

  o.line.setAttribute("x1", x); o.line.setAttribute("x2", x);
  o.line.setAttribute("y1", y1 - pad); o.line.setAttribute("y2", y2 + pad);
  o.cap.setAttribute("cx", x); o.cap.setAttribute("cy", y1 - pad);

  // The highlighted slot: the beat's own width, so you can see the span you are
  // inside. Clamped to a hairline when the slot is degenerate (grace notes).
  const w = Math.max(x2 - slotX, 0.8);
  o.rect.setAttribute("x", slotX);
  o.rect.setAttribute("y", y1 - pad);
  o.rect.setAttribute("width", w);
  o.rect.setAttribute("height", (y2 - y1) + 2 * pad);

  if (followEl.checked) scrollToStop(s, o);
}}

// Keep the current system visible without fighting the user's own scrolling.
let lastScrolledSystem = null;
function scrollToStop(s, o) {{
  const key = s.page + ":" + s.system;
  if (key === lastScrolledSystem) return;
  lastScrolledSystem = key;
  const pageEl = pages[s.page];
  if (!pageEl) return;
  const svg = o.svg;
  const vb = svg.viewBox.baseVal;
  const scale = svg.getBoundingClientRect().width / (vb.width || 1);
  const targetY = (s.yTop * PX_PER_MM) * scale;
  const box = pageEl.getBoundingClientRect();
  const stageBox = stage.getBoundingClientRect();
  const top = box.top - stageBox.top + stage.scrollTop + targetY - stageBox.height * 0.35;
  stage.scrollTo({{ top: Math.max(0, top), behavior: "smooth" }});
}}

function bpmAt(mb) {{
  let bpm = BPM_BASE;
  for (const [bar, v] of TEMPO) {{ if (bar <= mb) bpm = v; else break; }}
  return bpm;
}}

function stopAtOrAfter(x) {{
  const i = indexAt(x);
  return Math.max(0, Math.min(STOPS.length - 1, i));
}}

function seekTo(x) {{
  t = Math.max(0, Math.min(TOTAL, x));
  lastScrolledSystem = null;
  resetScheduler();
  paint();
  seekEl.value = TOTAL > 0 ? Math.round((t / TOTAL) * 1000) : 0;
}}

function tick(now) {{
  if (!playing) return;
  if (!lastFrame) lastFrame = now;
  const dt = (now - lastFrame) / 1000;
  lastFrame = now;
  t += dt * speed;
  if (t >= TOTAL) {{
    if (loopEl.checked) {{
      t = 0; lastScrolledSystem = null; resetScheduler();
    }} else {{
      t = TOTAL; paint(); pause(); return;
    }}
  }}
  paint();
  scheduleMetronome();
  seekEl.value = TOTAL > 0 ? Math.round((t / TOTAL) * 1000) : 0;
  rafId = requestAnimationFrame(tick);
}}

function play() {{
  if (playing) return;
  if (t >= TOTAL - 1e-6) {{ t = 0; lastScrolledSystem = null; }}
  playing = true; lastFrame = 0;
  btns.play.textContent = "⏸ 暂停";
  if (metroEl.checked) {{
    ensureAudio();
    // A context that never reaches "running" is the one metronome failure a
    // silent page cannot show: say so instead of pretending to click.
    if (!actx || actx.state !== "running") {{
      ticksEl.textContent = "节拍器待启动：点一下页面任意处";
      ticksEl.style.color = "#ffd166";
    }} else {{
      ticksEl.style.color = "";
    }}
    resetScheduler();
  }}
  rafId = requestAnimationFrame(tick);
}}

// Browsers refuse to start audio without a gesture. If the page was opened with
// `#play` there is none yet, so the first click anywhere unlocks it and the
// scheduler catches up on the next frame.
document.addEventListener("pointerdown", () => {{
  if (!metroEl.checked) return;
  ensureAudio();
  if (actx && actx.state === "running") {{
    ticksEl.style.color = "";
    resetScheduler();
  }}
}}, {{ once: false }});

function pause() {{
  playing = false;
  stopScheduled();
  if (rafId) cancelAnimationFrame(rafId);
  rafId = 0; lastFrame = 0;
  btns.play.textContent = "▶ 播放";
}}

// ---------------------------------------------------------------------------
// Zoom and remembered settings
// ---------------------------------------------------------------------------
// Paper width, read back from the SVG the renderer emitted (it carries
// `width="210mm"`), so a stretched page needs no second source of truth.
const PAGE_W_MM = (function () {{
  const svg = pages.length ? pages[0].querySelector("svg") : null;
  const w = svg ? parseFloat(svg.getAttribute("width")) : NaN;
  return isFinite(w) && w > 0 ? w : 210;
}})();
const PX_PER_MM_CSS = 96 / 25.4;

// Fit the page into the stage, or scale to an explicit factor.
//
// Scaling sets the SVG's CSS width in mm. The `viewBox` keeps the drawing
// intact, so the overlays (which live inside the SVG) scale with it and nothing
// needs re-measuring. `100%` = one screen millimetre per paper millimetre at the
// browser's CSS 96 dpi, i.e. exactly the size the `gp render` SVG prints at.
function applyZoom() {{
  const mode = zoomEl.value;
  let factor;
  if (mode === "fit") {{
    const avail = Math.max(240, stage.clientWidth - 40);
    factor = avail / (PAGE_W_MM * PX_PER_MM_CSS);
    factor = Math.max(0.2, Math.min(1.6, factor));
  }} else {{
    factor = parseFloat(mode);
  }}
  document.documentElement.style.setProperty("--zoom", String(factor));
  for (const p of pages) {{
    const svg = p.querySelector("svg");
    svg.style.width = (PAGE_W_MM * factor) + "mm";
  }}
}}

function save(key, value) {{
  try {{ localStorage.setItem("gp-player:" + key, value); }} catch (e) {{ /* file:// may refuse */ }}
}}
function load(key) {{
  try {{ return localStorage.getItem("gp-player:" + key); }} catch (e) {{ return null; }}
}}

// ---------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------
btns.play.addEventListener("click", () => playing ? pause() : play());
btns.back.addEventListener("click", () => {{ pause(); seekTo(0); }});
speedEl.addEventListener("change", () => {{
  speed = parseFloat(speedEl.value);
  // Already-queued clicks are <= LOOKAHEAD away and cannot be moved; re-arm so
  // the rest follow the new rate instead of the old one.
  resetScheduler();
}});
metroEl.addEventListener("change", () => {{
  save("metro", metroEl.checked ? "1" : "0");
  if (metroEl.checked) {{ ensureAudio(); resetScheduler(); }}
}});
volEl.addEventListener("input", () => {{
  metroLevel = parseInt(volEl.value, 10) / 100;
  save("vol", volEl.value);
}});
zoomEl.addEventListener("change", () => {{ applyZoom(); save("zoom", zoomEl.value); }});
timbreEl.addEventListener("change", () => {{ timbre = timbreEl.value; save("timbre", timbre); }});
subdivEl.addEventListener("change", () => {{
  subdiv = parseInt(subdivEl.value, 10) || 1;
  buildGrid();
  resetScheduler();
  save("subdiv", String(subdiv));
}});
window.addEventListener("resize", () => {{ if (zoomEl.value === "fit") applyZoom(); }});
seekEl.addEventListener("input", () => {{
  const was = playing; pause();
  seekTo((parseInt(seekEl.value, 10) / 1000) * TOTAL);
  if (was) play();
}});

// Click a page to seek to the nearest beat on that page's staff.
pages.forEach((p, pi) => {{
  p.addEventListener("click", ev => {{
    const svg = p.querySelector("svg");
    const r = svg.getBoundingClientRect();
    const vb = svg.viewBox.baseVal;
    const sx = (ev.clientX - r.left) / r.width * vb.width;
    const sy = (ev.clientY - r.top) / r.height * vb.height;
    const mmX = sx / PX_PER_MM, mmY = sy / PX_PER_MM;
    // Nearest stop on this page, weighted so a click above/below a system still
    // lands on that system rather than a beat with a nicer x.
    let best = null, bestD = Infinity;
    for (const s of STOPS) {{
      if (s.page !== pi) continue;
      const dx = s.x - mmX;
      const dy = Math.abs((s.yTop + s.yBot) / 2 - mmY);
      const d = dx * dx + dy * dy * 4;
      if (d < bestD) {{ bestD = d; best = s; }}
    }}
    if (best) {{ const was = playing; pause(); seekTo(best.t); if (was) play(); }}
  }});
}});

document.addEventListener("keydown", ev => {{
  // Space toggles, arrows step by one beat, Home goes back. Ignore the keys
  // while a control has focus so the select still works normally.
  const tag = (ev.target.tagName || "").toLowerCase();
  if (tag === "select" || tag === "input") return;
  if (ev.code === "Space") {{ ev.preventDefault(); playing ? pause() : play(); }}
  else if (ev.code === "ArrowRight") {{ ev.preventDefault(); pause(); const i = stopAtOrAfter(t + 1e-6); seekTo(STOPS[Math.min(STOPS.length-1, i+1)].t); }}
  else if (ev.code === "ArrowLeft") {{ ev.preventDefault(); pause(); const i = stopAtOrAfter(t - 1e-6); seekTo(STOPS[Math.max(0, i-1)].t); }}
  else if (ev.code === "Home") {{ ev.preventDefault(); pause(); seekTo(0); }}
  else if (ev.code === "End") {{ ev.preventDefault(); pause(); seekTo(TOTAL); }}
}});

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------
if (!STOPS.length) {{
  whereEl.textContent = "这份谱没有可播放的拍";
}} else {{
  // `#play` starts immediately and `#t=12.5` seeks — handy for demos, for
  // linking to a hard bar, and for automated screenshots.
  const hash = location.hash || "";
  const at = /(?:^#|&)t=([0-9.]+)/.exec(hash);

  // Remembered prefs; `#metro` turns the click on for a link.
  const m = load("metro");
  metroEl.checked = m === "1" || /(?:^#|&)metro(?:&|$)/.test(hash);
  const v = load("vol");
  if (v !== null) {{ volEl.value = v; metroLevel = parseInt(v, 10) / 100; }}
  const z = load("zoom");
  if (z !== null) zoomEl.value = z;
  const tb = load("timbre");
  if (tb) {{ timbre = tb; timbreEl.value = tb; }}
  const sd = load("subdiv");
  if (sd) {{ subdiv = parseInt(sd, 10) || 1; subdivEl.value = sd; }}
  // `#subdiv=4` / `#timbre=wood` override for links and for the selftest, which
  // needs to prove that subdivisions land evenly too.
  const hm = /(?:^#|&)subdiv=([1-4])/.exec(hash);
  if (hm) {{ subdiv = parseInt(hm[1], 10); subdivEl.value = hm[1]; }}
  const ht = /(?:^#|&)timbre=(click|wood|beep)/.exec(hash);
  if (ht) {{ timbre = ht[1]; timbreEl.value = ht[1]; }}
  buildGrid();
  applyZoom();

  seekTo(at ? parseFloat(at[1]) : 0);
  if (/(?:^#|&)play(?:&|$)/.test(hash)) play();

  // `#selftest` runs the real scheduler over the real stops with the speaker
  // muted, then reports. It exists because a metronome that is silently broken
  // (suspended context, blocked autoplay, off-by-one on the horizon) sounds
  // exactly like a metronome that works, to anyone reading a screenshot.
  if (/(?:^#|&)selftest(?:&|$)/.test(hash)) {{
    audioOn = false;
    clickLog.length = 0;
    ticks = 0;
    const savedT = t, savedPlaying = playing, savedMetro = metroEl.checked;
    metroEl.checked = true;
    playing = true; t = 0; schedNext = 0;
    // Walk the transport in 20 ms slices to the end; this is the same code path
    // `tick()` uses, minus the frame clock.
    for (let x = 0; x <= TOTAL + 0.2; x += 0.02) {{
      t = x;
      scheduleMetronome();
    }}
    const clicks = clickLog.slice();
    const accents = clicks.filter(c => c.kind === "accent").length;
    const monotone = clicks.every((c, i) => i === 0 || c.at >= clicks[i - 1].at - 1e-6);
    // What a correct metronome must satisfy: one accent per bar, `beats`
    // clicks per bar, and — the point of the whole thing — a *constant* rate
    // inside each bar, independent of where the notes are.
    let expected = 0, expectedAccents = 0;
    for (const [, secs, beats] of BARS) {{
      if (!(secs > 0)) continue;
      expectedAccents++;
      expected += beats * subdiv;
    }}
    // The rate must be *constant inside a bar* — that is what distinguishes a
    // metronome from a click track that follows the notes. Measured on GRID,
    // which is also what the audio path consumes.
    let steady = true;
    {{
      let i = 0;
      for (const [, secs, beats] of BARS) {{
        const n = beats * subdiv;
        if (!(secs > 0)) continue;
        const step = secs / n;
        for (let k = 1; k < n; k++) {{
          const gap = GRID[i + k].t - GRID[i + k - 1].t;
          if (Math.abs(gap - step) > 1e-6) steady = false;
        }}
        i += n;
      }}
    }}
    const ok = clicks.length === expected && accents === expectedAccents && monotone && steady;
    playing = savedPlaying; t = savedT; metroEl.checked = savedMetro;
    whereEl.textContent = (ok ? "SELFTEST OK" : "SELFTEST FAIL") +
      " clicks=" + clicks.length + "/" + expected +
      " accents=" + accents + "/" + expectedAccents +
      " beats/bar=" + (BARS.length ? BARS[0][2] : 0) +
      " monotone=" + monotone;
    ticksEl.textContent = "节拍 " + clicks.length;
  }}
}}
</script>
</body>
</html>
"##,
        title = escape_html(title),
        title_esc = escape_html(title),
        source_esc = escape_html(source),
        staff_esc = escape_html(staff),
        tag_esc = escape_html(tag),
        extras_esc = if extras.is_empty() {
            String::new()
        } else {
            format!(" · {}", escape_html(extras))
        },
        n_pages = pages.len(),
        n_stops = timeline.stops.len(),
        bpm = timeline.bpm_base,
        notes_html = notes_html,
        page_html = page_html,
        stops_json = stops_to_json(timeline),
        bars_json = bars_to_json(timeline),
        tempo_json = tempo_json,
        bpm_base = timeline.bpm_base,
        total_sec = timeline.total_sec,
        px_per_mm = crate::layout::PX_PER_MM,
    );
    Ok(html)
}

fn stops_to_json(timeline: &Timeline) -> String {
    let rows = timeline
        .stops
        .iter()
        .map(|s| {
            format!(
                "{{\"t\":{:.6},\"d\":{:.6},\"mb\":{},\"beat\":{},\"page\":{},\"sys\":{},\
\"x\":{:.4},\"xEnd\":{:.4},\"center\":{},\"yTop\":{:.4},\"yBot\":{:.4},\"rest\":{},\"pass\":{},\"p\":[{}]}}",
                s.t_sec,
                s.dur_sec,
                s.mb,
                s.beat,
                s.page,
                s.system,
                s.x_mm,
                s.x_end_mm,
                s.center,
                s.y_top_mm,
                s.y_bottom_mm,
                s.rest,
                s.pass,
                s.pitches.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",")
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("[{}]", rows)
}


/// `[[startSec, barSec, beats], ...]` — the metronome grid, per bar.
fn bars_to_json(timeline: &Timeline) -> String {
    let rows = timeline
        .bars
        .iter()
        .filter(|b| b.seconds > 0.0)
        .map(|b| format!("[{:.6},{:.6},{}]", b.start_sec, b.seconds, b.beats))
        .collect::<Vec<_>>()
        .join(",");
    format!("[{}]", rows)
}

fn tempo_to_json(timeline: &Timeline) -> String {
    let rows = timeline
        .tempo
        .iter()
        .map(|(bar, bpm)| format!("[{},{}]", bar, bpm))
        .collect::<Vec<_>>()
        .join(",");
    if rows.is_empty() {
        "[]".to_string()
    } else {
        format!("[{}]", rows)
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
