# 音源接口（给开发者）

GP Studio 的播放链路现在是标准 MIDI 事件 + 立体声音频块。应用自带一个开源的
GeneralUser GS SoundFont 作为默认音源；除此之外不附带其他采样引擎。新的音源只需要
实现 [`gp-sound`](../crates/gp-sound/src/lib.rs) 中的 `SoundSource` trait，不需要改
乐谱解析、播放调度、混音器或 cpal 输出回调。

## 标准做法调研

业界没有一个所有平台通用的“音源 DLL 接口”，实际分成两层标准：

| 层面 | 代表标准 | 宿主与音源的约定 |
|---|---|---|
| 原生乐器插件 ABI | **CLAP**（CLever Audio Plugin） | 稳定的 C ABI，host 提供 `clap_host`，插件提供 `clap_plugin`；扩展接口描述 note ports、params、state 等。核心是 `process`：宿主给出音频缓冲和带块内采样偏移的输入事件列表。 |
| 原生乐器插件 ABI | **VST 3**（Steinberg） | 宿主使用 `IComponent` / `IAudioProcessor`，先 `setupProcessing`、`setActive`，再在每次 `process` 传入 `ProcessData`：音频缓冲、带 `sampleOffset` 的 `IEventList` 参数/音符事件、`ProcessContext` 走带信息。实现是平台特定的 C++ ABI，接入成本高于 CLAP。 |
| 原生乐器插件 ABI | **LV2** | 开放、模块化的 C ABI；端口带类型，MIDI 事件通常放在 Atom sequence 端口并带有块内帧时间戳。Linux 生态更常见。 |
| 音色库 / 采样格式 | **SF2（SoundFont 2）** | 开放文件格式；合成器加载其中的 preset/instrument/sample 层，再接收普通 MIDI 消息生成音频。它不是插件 ABI，适合作为内置或用户选择的音色库。 |
| 音色库 / 采样格式 | **SFZ / DLS** | SFZ 是文本映射，DLS 是另一种采样库格式；同样应放在插件 ABI 的下层，由具体音源加载。 |

参考：

- CLAP 官方仓库与规范入口：<https://github.com/free-audio/clap>
- VST 3 Developer Portal（processing / 参数与事件的 sampleOffset）：<https://steinbergmedia.github.io/vst3_dev_portal/pages/FAQ/Processing.html>
- FluidSynth 对 SoundFont 的说明及规范入口：<https://www.fluidsynth.org/wiki/SoundFont/>
- LV2 官方规范：<https://lv2plug.in/>

结论：GP Studio 不需要发明自己的专有音源格式。宿主侧预留一个与 CLAP / VST 3
核心模型同形的 Rust 边界：**prepare → process(块内事件 + 音频缓冲) → reset**；
以后可以分别编写 CLAP / VST 3 / SFZ 的桥接 crate，把第三方音源翻译成同一接口。
当前版本只内置 SF2 参考实现，不包含第三方插件宿主二进制。

## 接口位置

- [`crates/gp-sound/src/lib.rs`](../crates/gp-sound/src/lib.rs)：公开、无第三方依赖的
  接口 crate，可从这里开始阅读。
- [`crates/gp-studio/src/soundfont.rs`](../crates/gp-studio/src/soundfont.rs)：内置参考实现
  `SoundFontSource`（RustySynth + 内嵌 GeneralUser GS SF2）。
- [`crates/gp-studio/src/audio.rs`](../crates/gp-studio/src/audio.rs)：宿主侧。事件队列、
  主音量、LINE-IN 监听和最终输出仍由 `AudioEngine` 管理；音源以
  `Box<dyn gp_sound::SoundSource>` 持有。

## 模型

```rust
pub trait SoundSource: Send {
    fn descriptor(&self) -> SourceDescriptor;
    fn prepare(&mut self, config: PrepareConfig) -> Result<(), SoundSourceError>;
    fn reset(&mut self);
    fn process(
        &mut self,
        events: &[MidiEvent],
        output: &mut AudioBuffer<'_>,
        context: &ProcessContext,
    ) -> Result<(), SoundSourceError>;
    fn latency_frames(&self) -> u32 { 0 }
}
```

- `descriptor()`：稳定 id、显示名、厂商、版本，供未来音源选择界面和日志使用。
- `prepare()`：启动/换设备时协商采样率与最大块长；耗时分配应在音频回调之外完成。
- `process()`：每个音频块调用一次。`output.left/right` 是宿主预分配的立体声 f32
  缓冲，必须写满整块（静音就写 0）。事件按 `sample_offset` 升序排列，必须在同一块
  内按采样位置生效。
- `reset()`：停止/重新定位/清空时释放所有发声状态，不改变音色选择。
- `latency_frames()`：音源延迟，默认 0；播放头需要提前量时使用。

### 与标准概念的对应

| `gp-sound` | CLAP | VST 3 |
|---|---|---|
| `SourceDescriptor` | plugin descriptor | class registration |
| `PrepareConfig / prepare` | `activate(sample_rate, min_frames, max_frames)` | `setupProcessing` + `setActive` |
| `MidiEvent.sample_offset` | 事件 header 的 `time` | `Event.sampleOffset` |
| `MidiMessage::NoteOn/Off { note_id }` | `clap_event_note.note_id` | `NoteOnEvent.noteId` / `NoteOffEvent.noteId` |
| `ProcessContext` | `clap_event_transport` | `ProcessContext` |
| `process(events, output)` | `clap_plugin.process` | `IAudioProcessor::process` |
| `reset` | `clap_plugin.reset` | `setProcessing(false/true)` 或处理器 reset |
| `latency_frames` | latency extension | `IAudioProcessor::getLatencySamples` |

## 实现自己的音源

```rust
use gp_sound::{
    AudioBuffer, MidiEvent, MidiMessage, PrepareConfig, ProcessContext,
    SoundSource, SoundSourceError, SourceDescriptor,
};

struct MyInstrument { /* 音色、声部、采样等私有状态 */ }

impl SoundSource for MyInstrument {
    fn descriptor(&self) -> SourceDescriptor {
        SourceDescriptor {
            id: "com.example.my-instrument",
            name: "My Instrument",
            vendor: "Example",
            version: "1.0",
        }
    }

    fn prepare(&mut self, config: PrepareConfig) -> Result<(), SoundSourceError> {
        // 在这里按 config.sample_rate / max_block_frames 分配声部和缓冲。
        Ok(())
    }

    fn reset(&mut self) {
        // 清空所有正在发声的音符。
    }

    fn process(
        &mut self,
        events: &[MidiEvent],
        output: &mut AudioBuffer<'_>,
        _context: &ProcessContext,
    ) -> Result<(), SoundSourceError> {
        let frames = output.frames();
        // 按 event.sample_offset 在块内切分处理，再把渲染结果写入
        // output.left[..frames] / output.right[..frames]。
        let _ = (events, frames);
        Ok(())
    }
}
```

然后把实现替换进 `AudioState::new` 的音源构造处即可：

```rust
let mut source: Box<dyn gp_sound::SoundSource> = Box::new(MyInstrument { /* ... */ });
source.prepare(gp_sound::PrepareConfig { sample_rate, max_block_frames: 16_384 })?;
```

调试时可在音源实现的 `process` 中记录收到的 `MidiMessage`；主仓库已测试：

- `SoundFontSource` 可渲染普通 MIDI 音符和鼓组；
- 同一音高连续触发时，靠 `note_id` 配对释放，旧音符的迟到 note-off 不会掐断新音符；
- 松开匹配的 `note_id` 后音符正常衰减；
- `sample_offset` 与宿主 epoch 对齐，播放定位不会因 UI 帧率抖动。

## 实时线程约束与后续方向

- `process` / `reset` 内不要分配内存、加锁、等待 I/O 或写文件；重活放在
  `prepare`。音频线程出现 `SoundSourceError` 时，宿主会让当前块静音并保留首个错误。
- 通道号 0–15；鼓组约定为 MIDI 通道 10（从 1 起算），对应这里 channel = 9。
- 宿主把通道 16（索引 15）保留给吉他/贝斯的死音、闷音（x 符头／幽灵音）：该通道切换为 GM 28（Muted Guitar），以短促、较轻的 NoteOn/NoteOff 触发，并携带独立 `note_id`。音源实现按普通 MIDI 处理即可，不要在该通道上假设是原音轨的预设。
- 音高弯曲是 14-bit，中心 8192；程序改变、控制改变、触后都已通过枚举预留。
- 第三方原生插件接入建议按格式拆成独立 crate（如 `gp-clap`），负责加载动态库、
  枚举端口、翻译事件和生命周期；`gp-sound` 不绑定任何具体 ABI 或平台动态库。
- SFZ / SF2 或其他 SoundFont 文件可由新的 `SoundSource` 实现加载；宿主不关心其
  内部采样组织。
