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
- **Full score view** - every page and system; TAB and five-line notation; zoom from fit-width to 200%.
- **Guitar Pro-style track system** - every track is played at once with its own instrument, mute, solo, volume and pan; click a track name to switch the score page while the mix keeps playing.
- **Sampled instruments** - RustySynth + GeneralUser GS SoundFont with **62 grouped General MIDI instruments**: guitars, basses, keys and organ, strings and voices, brass and winds, synth and world. Every track has its own instrument dropdown; the score's declared GM program is used when known and drums are mapped to GM channel 10.
- **RSE sample engine (experimental)** - optional real Guitar Pro `.gp7bank` RSE samples decoded by the new pure-Rust `gp-rse` crate with AMAudio semantics: last-`smpl`-loop selection, attack-then-loop Looper, `cue ` start offsets, two-slot SoundCorrection (pitch/gain), ±24-semitone pitch-shifted sample playback and ±12-semitone pitch bend. Tracks are mapped from their GPIF `<RSE><Bank>` and pickup references; drums and unmapped tracks keep using GeneralUser GS. Toggle it in the **RSE 采样音色** sidebar section. See [docs/rse-linein.md](docs/rse-linein.md).
- **RSE effects library (gain-staged own DSP models)** - supports both GPIF generations: modern `.gp` `<Track><Sounds><Sound><RSE><SoundbankPatch>…<EffectChain>` presets (Clean/Overdrive/…, all selectable) and old `.gpx` `<Track><RSE><BankChanges>/<EffectChains>`. 67 real RSE/AMOverloud model ids are selectable as a catalogue (14 A-series amps/rotary, 40 E01–E40 pedals, 13 M-series rack models), grouped into overdrive/distortion/fuzz, amps, tone/graphic EQ, compressor/dynamics, reverbs, delay, chorus, flanger, phaser, vibrato/tremolo, rotary, wah, octaver and volume families. Open **效果器链（N 块）…** in the RSE section: choose the track and its GP8 **RSE 预设**, add any library model, bypass/reorder/delete blocks, tweak normalised controls live. Editing switches to RSE automatically when a bank is mapped, because SoundFont voices are not processed (RSE sample channels only: voices → chain → volume/pan, persistent per-channel DSP state, reverb/delay tails). DSP is our own analogue-inspired modelling, not Overloud. Drives and amps now use 4× oversampled nonlinear stages, calibrated gain staging, tighter per-voicing cabinets, isolated DC and a soft-limited stereo mix bus; E30/E31 use the recovered seven-band GE-7/GEB-7 frequencies and ±15 dB curves, E32 is the four-knob acoustic voicing. Factory XML supplied real control names/ranges/defaults; proprietary DSP coefficients remain unrecovered, so models are not one-to-one replicas. Channel strip, master chain, per-note sound automation and M14/M16/I00/I01 internals are excluded. See [docs/rse-effects.md](docs/rse-effects.md).
- **LINE-IN input** - the **LINE-IN 输入** sidebar section enumerates cpal input devices, captures the microphone/interface as mono, applies input gain, a dB noise gate and a 0.95 block limiter, shows input/output envelope meters, and can monitor into the speakers (off by default, with a Larsen feedback warning). See [docs/rse-linein.md](docs/rse-linein.md).
- **Tuplets** - real GP8 `<PrimaryTuplet num="3" den="2"/>` / `<SecondaryTuplet num="…" den="…"/>` ratios (plus the legacy `<Tuplet><Num>/<Den>` form) scale each beat by `den/num` for layout spacing, the transport clock and audio scheduling. A `3` (or the tuplet's own number) is drawn once per group, and rests, noteheads, stems and flags follow the written nominal value rather than the shortened performed length. Tuplet bars therefore sum to their real length and stay aligned across tracks, so hammer-on/pull-off runs inside triplets keep their proper triplet spacing.
- **Technique-aware playback** - tied notes merge into one sustaining note across beats, bars and repeats; Let Ring sustains until the next same-string note or bar end. Bend shapes are streamed as MIDI pitch-bend messages on isolated auxiliary channels (±12 semitone range, supporting ¼/½/full/1½ bends and release curves), so accompaniment notes on the primary channel are not detuned. Hammer-on/pull-off destinations use a softer legato attack, taps a softer attack, and palm-muted notes a damped, softer and shortened articulation. The MIDI engine allows up to 256 voices and receives events in one batch per frame so dense strumming does not drop notes.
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
  gp-rse/         AMAudio-compatible .gp7bank reader, Ogg Vorbis decoder, Looper, SoundCorrection and sample Voice (pure Rust)
  gp-studio/      native desktop application
    src/main.rs   eframe/egui window, file library, track mixer, transport, playhead
    src/score.rs  GPIF load, SVG pages, resvg rasterisation, GPX pitch fallback (Midi / tuning+fret / Tone+Octave) and drum element mapping
    src/audio.rs  RustySynth SoundFont engine, RSE voice mixing, cpal output, delayed MIDI event queue
    src/rse_engine.rs  RSE bank/pickup mapping, pre-decoded samples, per-channel RSE voicing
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

## RSE 采样音色与 LINE-IN

两个新能力都默认关闭、各自占一个可折叠侧栏分区：RSE 采样音色把 Guitar Pro 的
`.gp7bank` 真实采样按 AMAudio 语义播放（smpl 循环、cue 起点、SoundCorrection、
变调与增益）；LINE-IN 输入做设备采集、增益、噪声门、限幅、电平表与监听。
实现范围、采样选择启发式、与原生实现的差异见 [docs/rse-linein.md](docs/rse-linein.md)。
RSE 默认从 `C:\ProgramData\Arobas Music\Soundbanks\com.arobas-music.soundbank.standard\banks`
读取音色库，可用环境变量 `GP_SOUNDBANK_DIR` 覆盖。

## Third-party audio

- **RustySynth 1.3.8** - pure-Rust SoundFont synthesizer by Sinshu, MIT license:
  https://github.com/sinshu/rustysynth
- **GeneralUser GS 2.0.3** - SoundFont by S. Christian Collins, free to use and
  redistribute in software projects under its author license:
  https://github.com/mrbumpy409/GeneralUser-GS
  The license text is included at `assets/GeneralUser-GS-LICENSE.txt`.
- **lewton 0.10**, **ogg 0.8**, **base64 0.23** - pure-Rust audio/metadata crates used by `gp-rse` to decode Vorbis samples and decode the base64 `smpl`/`cue ` comments (MIT / Apache-2.0).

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
