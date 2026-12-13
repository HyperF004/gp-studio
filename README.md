# GP Studio

A local-first Guitar Pro score reader and practice player.

GP Studio opens GP8 containers, renders every page as SVG, and plays a silent
playhead with an optional WebAudio metronome. The score engine is the first-party
Rust GPIF reader/renderer from this project — no Guitar Pro DLL, no Python, no
cloud service.

![GP Studio](docs/screenshot.png)

## Features

- **Open real GP files** — GP8 <code>.gp</code> (ZIP + GPIF), <code>.gpx</code> (BCFZ/BCFS + GPIF), bare <code>.gpif</code>; drag and drop or Ctrl+O.
- **Full score view** — every page, every system, bars, TAB and five-line notation.
- **Track / voice / staff selection** — pick a track, voice 1–2, and automatic, TAB or notation display.
- **Follow-along player** — playhead, beat highlight, seek by clicking the score, keyboard shortcuts.
- **Synthesized note playback** — every note gets a short WebAudio pluck (triangle + saw body, low-pass decay), with a 声音 switch and shared volume slider. No samples and no Guitar Pro RSE.
- **Practice tools** — speed 0.5–2×, loop, follow-scroll, page zoom, independent metronome with subdivisions.
- **File library** — the local server keeps opened projects for the session; the sidebar restores live projects after a page refresh.
- **Private by construction** — the server binds 127.0.0.1 only; no telemetry, no network calls, no uploads.
- **App window** — launches Edge/Chrome in app mode for a standalone window; falls back to the default browser.

## Run

Requirements: a current stable Rust toolchain. Build once:

~~~powershell
cargo build --release
~~~

Then either double-click <code>target\release\gp-studio.exe</code>, or pass a file:

~~~powershell
.\target\release\gp-studio.exe "D:\scores\song.gp"
~~~

GP Studio starts a local server on 127.0.0.1 (port 7810, next free port if busy)
and opens a Chromium app window (Edge or Chrome; no tabs, no address bar).
If neither is installed it falls back to the default browser. Useful flags:

~~~text
--port N        start at a specific port
--no-browser    do not launch a browser
--help          show usage
~~~

The UI is also served at <http://127.0.0.1:7810/> while the process runs.

## Format support

| Format | Read | Render | Play | Notes |
|---|---|---|---|---|
| GP8 <code>.gp</code> | yes | yes | yes | ZIP container with GPIF XML |
| <code>.gpx</code> | yes | yes | yes | BCFZ compressed BCFS container |
| bare <code>.gpif</code> | yes | yes | yes | XML score document |
| GP3/GP4/GP5 binary | partial | no | no | first-party header/partial decoders only; no full score model yet |

Legacy binary files are rejected with a clear message. GP Studio does **not**
use PyGuitarPro or any third-party GP parser.

## Architecture

~~~text
crates/
  gp-container/   .gp ZIP and .gpx BCFZ/BCFS container readers
  gp-gpif/        GPIF XML model, properties and writer helpers
  gp-layout/      horizontal/vertical page layout
  gp-render/      note engraving, SVG, timeline, single-file player
  gp-cli/         developer CLI (gp inspect / render / player / serve)
  gp-studio/      local HTTP server + project library + embedded web UI
web/              dependency-free HTML/CSS/JS application shell
~~~

The browser uploads a score to the local server. The server validates it with
the Rust reader, renders the selected track/voice/staff to SVG, and returns a
self-contained player page inside an iframe. The application shell owns the
file library, metadata and view selectors.

### HTTP API

| Route | Purpose |
|---|---|
| <code>GET /api/projects</code> | projects currently held by the server |
| <code>POST /api/open?name=FILE</code> | upload a score, return metadata |
| <code>GET /view/ID?track=T&voice=V&staff=S</code> | generated player HTML |
| <code>GET /raw/ID</code> | download the original file |
| <code>DELETE /api/project/ID</code> | remove project and temporary files |

## Tests

~~~powershell
cargo test --workspace
~~~

The app smoke test opens the bundled synthetic <code>Empty.gp</code> and
<code>Empty.gpx</code> fixtures through the real reader and builds the player.

## License

MIT. See <code>LICENSE</code>.