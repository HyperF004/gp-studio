# GP Studio

A native, local-first Guitar Pro score reader and practice player written in Rust.

GP Studio opens GP8 containers, lays out and rasterises every page, then plays a
follow-along playhead with synthesized note audio and a metronome. The whole
application is one native desktop process: **no HTTP server, no port, no browser
iframe, no WebView, no WebAudio**.

![GP Studio](docs/screenshot.png)

## Features

- **Native desktop window** - eframe / egui opens a real application window with custom-drawn controls.
- **Open real GP files** - GP8 `.gp` (ZIP + GPIF), `.gpx` (BCFZ/BCFS + GPIF), bare `.gpif`; button, Ctrl+O or drag-and-drop.
- **Full score view** - every page and system; TAB and five-line notation; zoom from fit-width to 200%.
- **Track / voice / staff selection** - pick a track, voice 1-2, and automatic, TAB or notation display.
- **Synthesized note playback** - cpal pushes a compact WebAudio-free pluck (triangle + saw, decay envelope) to the default output device. The 声音 switch and volume slider are in the transport bar.
- **Independent metronome** - synthesized click with accent, subdivisions and volume; separate from notes.
- **Practice tools** - speed 0.5-2x, loop, follow-scroll, click the score to seek, keyboard Space / arrows / Home / End.
- **File library** - recent projects with title, format and bar count, persisted locally under `%LOCALAPPDATA%\GPStudio`.
- **Private by construction** - no network code in the app; no telemetry; no uploads.

## Run

Requirements: Windows 10/11 and a current stable Rust toolchain.

~~~powershell
cargo build --release
.\target\release\gp-studio.exe "D:\scores\song.gp"
~~~

Double-click the executable to start with an empty library, or pass a score to
open it immediately. `gp-studio.exe --help` prints usage.

> GNU toolchain note: on Windows the `x86_64-pc-windows-gnu` target needs the
> MinGW `dlltool.exe` and `as.exe` on `PATH` for the `windows-*` dependencies.
> MSVC is the default and needs no extra setup beyond Rust + MSVC build tools.

## Format support

| Format | Read | Render | Play | Notes |
|---|---|---|---|---|
| GP8 `.gp` | yes | yes | yes | ZIP container with GPIF XML |
| `.gpx` | yes | yes | yes | BCFZ compressed BCFS container |
| bare `.gpif` | yes | yes | yes | XML score document |
| GP3/GP4/GP5 binary | partial | no | no | first-party header/partial decoders only; no full score model yet |

Legacy binary files are rejected with a clear message. GP Studio does not use
PyGuitarPro or any third-party GP parser.

## Architecture

~~~text
crates/
  gp-container/   .gp ZIP and .gpx BCFZ/BCFS container readers
  gp-gpif/        GPIF XML model and score metadata
  gp-layout/      horizontal/vertical page layout
  gp-render/      note engraving, SVG, timeline and pitch extraction
  gp-studio/      native desktop application
    src/main.rs   eframe/egui window, file library, transport, playhead
    src/score.rs  GPIF load, SVG pages, resvg rasterisation, page textures
    src/audio.rs  cpal output, additive pluck voices, click synth, mixer
~~~

### Why no port?

The first prototype used a Rust HTTP server plus a browser app window. That was a
scaffold, not the final architecture. The current app uses:

- **eframe/egui** for the window and all controls;
- **resvg + tiny-skia** to rasterise the existing Rust SVG pages straight to textures;
- **cpal** for PCM output;
- **rfd** for the native file picker.

There is no listener and no browser process: check with Task Manager or
`Get-NetTCPConnection -OwningProcess <pid>`.

## Tests

~~~powershell
cargo test --workspace
~~~

The suite covers the engine crates, GP8/GPX smoke loading, the native mixer,
note duration/release and queue clearing.

## License

MIT. See `LICENSE`.