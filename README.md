# GP Studio

A native, local-first Guitar Pro score reader and multi-track practice player written in Rust.

GP Studio opens GP8 containers, lays out and rasterises every page, then plays
all tracks together through a sampled General MIDI SoundFont. The whole application
is one native desktop process: **no HTTP server, no port, no browser iframe, no
WebView, no WebAudio**.

![GP Studio](docs/screenshot.png)

## Features

- **Native desktop window** - eframe / egui, custom-drawn dark interface.
- **Open real GP files** - GP8 `.gp` (ZIP + GPIF), `.gpx` (BCFZ/BCFS + GPIF), bare `.gpif`; button, Ctrl+O or drag-and-drop.
- **Responsive score view** - continuous 50%–400% zoom; rows reflow by paper width and rhythm density, then rasterise at the physical display resolution for crisp HiDPI engraving. Switch between TAB and five-line notation; multi-staff piano tracks render as a grand staff with treble and bass clefs, shared barlines and a brace.
- **Guitar Pro-style track system** - every track is played at once with its own instrument, mute, solo, volume and pan. The score opens in single-track view: clicking a mixer card only switches the displayed part, while pressing **譜** is the sole way to add or remove tracks from the stacked multi-track score. Mixer and view settings persist between sessions.
- **Sampled instruments** - RustySynth + GeneralUser GS SoundFont with **62 grouped General MIDI instruments**: guitars, basses, keys and organ, strings and voices, brass and winds, synth and world. Every track has its own instrument dropdown; the score's declared GM program is used when known and drums are mapped to GM channel 10.
- **Pluggable sound source interface** - MIDI playback is decoupled from the instrument through the public [gp-sound](crates/gp-sound/src/lib.rs) crate: a real-time, sample-accurate event-and-audio-block contract modelled after CLAP / VST 3 host boundaries. The built-in GeneralUser GS SoundFont is the reference implementation; see [docs/sound-source-interface.md](docs/sound-source-interface.md) for the standard-format survey and a developer guide.
- **LINE-IN input** - the **LINE-IN 输入** sidebar section enumerates cpal input devices, captures the microphone/interface as mono, applies input gain, a dB noise gate and a 0.95 block limiter, shows input/output envelope meters, and can monitor into the speakers (off by default, with a Larsen feedback warning).
- **Tuplets** - real GP8 `<PrimaryTuplet num="3" den="2"/>` / `<SecondaryTuplet num="…" den="…"/>` ratios (plus the legacy `<Tuplet><Num>/<Den>` form) scale each beat by `den/num` for layout spacing, the transport clock and audio scheduling. A `3` (or the tuplet's own number) is drawn once per group, and rests, noteheads, stems and flags follow the written nominal value rather than the shortened performed length. Tuplet bars therefore sum to their real length and stay aligned across tracks, so hammer-on/pull-off runs inside triplets keep their proper triplet spacing.
- **Technique-aware playback** - tied notes merge into one sustaining note across beats, bars and repeats; Let Ring sustains until the next same-string note or bar end. Bend shapes are streamed as MIDI pitch-bend messages on isolated auxiliary channels (±12 semitone range, supporting ¼/½/full/1½ bends and release curves), so accompaniment notes on the primary channel are not detuned. Hammer-on/pull-off destinations use a softer legato attack, taps a softer attack, and palm-muted notes a damped, softer and shortened articulation. The toolbar’s automatic-strum switch brushes guitar chords low-to-high/high-to-low (alternating or fixed direction, 8–25 ms per string, with a gentle velocity taper), without rewriting the score. The MIDI engine allows up to 256 voices and receives events in one batch per frame so dense strumming does not drop notes.
- **Guitar Pro-style technique notation** - hammer-on/pull-off slurs with `H`/`P` above the arc, tapping `T`, ties with parenthesised destination frets, bend curves with `¼`/`½`/`full` labels and arrowheads, plus `P.M.` dashed palm-mute lines that span runs across barlines. Works on both TAB and standard notation.
- **Independent metronome** - GM wood-block clicks with accent, subdivisions and master volume; separate from the track mix.
- **Practice tools** - speed 0.5-2x, loop, follow-scroll, click the score to seek, keyboard Space / arrows / Home / End.
- **File library** - recent projects with title, format and bar count, persisted locally under `%LOCALAPPDATA%\GPStudio`.
- **Private by construction** - no network code in the app; no telemetry; no uploads.

## Run

Requirements: Windows 10/11 and a current stable Rust toolchain. The 32 MB
GeneralUser GS SoundFont is embedded into the executable, so the release binary is
self-contained (about 50 MB).

~~~powershell
cargo build --release
.\target\release\gp-studio.exe "D:\scores\song.gpx"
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
  gp-render/      note engraving, SVG, timeline, pitch extraction and shared bar clock
  gp-sound/       public SoundSource trait: MIDI events + stereo audio blocks, no GP-specific dependencies
  gp-studio/      native desktop application
    src/main.rs   eframe/egui window, file library, track mixer, transport, playhead
    src/score.rs  GPIF load, SVG pages, resvg rasterisation, GPX pitch fallback (Midi / tuning+fret / Tone+Octave) and drum element mapping
    src/audio.rs  SoundSource host: scheduled MIDI events, master gain, cpal output, LINE-IN mix
    src/soundfont.rs  built-in SoundFontSource adapter powered by RustySynth and GeneralUser GS
    src/linein.rs LINE-IN capture, envelope followers, noise gate, block limiter, ring buffer and monitor mix
assets/
  GeneralUser-GS.sf2          embedded GM/GS SoundFont (2.0.3)
  GeneralUser-GS-LICENSE.txt  upstream soundfont license
~~~

### Track system

Each GP track becomes one mixer strip and one MIDI channel. All tracks share a
single bar clock (the longest grid across staffs for each master bar), so switching
the viewed track or voice never changes the timeline. Repeats are unrolled identically
for every track. Mute/solo and instrument changes resynchronise at the current
playhead; volume and pan update the MIDI engine live.

### Why no port?

The first prototype used a Rust HTTP server plus a browser app window. That was a
scaffold, not the final architecture. The current app uses:

- **eframe/egui** for the window and all controls;
- **resvg + tiny-skia** to rasterise the Rust SVG pages straight to textures;
- **RustySynth + GeneralUser GS + cpal** for the multi-track sampled output;
- **rfd** for the native file picker.

There is no listener and no browser process: check with Task Manager or
`Get-NetTCPConnection -OwningProcess <pid>`.

## 插件系统

第三方分析插件以动态库形式加载：每个插件是一个目录，内含 `plugin.json` 与一个导出 C ABI 的 DLL，宿主在进程内调用并把结果渲染成报告；插件只能读取乐谱的只读投影，不能修改乐谱。
完整契约、目录约定、`plugin.json` 字段表，以及 Rust / C / C++ / Python 上手示例见 [docs/plugins.md](docs/plugins.md)。
示例插件（`examples/plugins/note-counter`、`examples/plugins/practice-plan`）由 `scripts/build_plugins.ps1` 构建并安装到仓库根 `plugins/`；`build.ps1` 打包时会把 `plugins/` 复制到 `dist/GPStudio/plugins`，本指南复制为 `plugins.md`。

## 音源接口与 LINE-IN

播放使用标准 MIDI 消息驱动音源；内置音源是开源 GeneralUser GS SoundFont。
第三方开发者可以实现 `gp-sound::SoundSource` 接入其他音源，契约、标准对照和示例见
[docs/sound-source-interface.md](docs/sound-source-interface.md)。

LINE-IN 输入做设备采集、增益、噪声门、限幅、电平表与监听（默认关闭）。

## Third-party audio

- **RustySynth 1.3.8** - pure-Rust SoundFont synthesizer by Sinshu, MIT license:
  https://github.com/sinshu/rustysynth
- **GeneralUser GS 2.0.3** - SoundFont by S. Christian Collins, free to use and
  redistribute in software projects under its author license:
  https://github.com/mrbumpy409/GeneralUser-GS
  The license text is included at `assets/GeneralUser-GS-LICENSE.txt`.

## Tests

~~~powershell
cargo test --workspace
~~~

The suite covers the engine crates, GP8/GPX smoke loading, embedded SoundFont
parsing and guitar preset presence, the queued MIDI-to-PCM render path,
delayed MIDI message ordering, and H/P/T/Let Ring parsing with direction
resolution.

## License

MIT. See `LICENSE`.
