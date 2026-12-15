# RSE 采样音色与 LINE-IN 输入

本分支把 Guitar Pro 8.1.1 逆向得到的两组能力做进 GP Studio：

1. **AMAudio 解码器语义的 RSE 采样播放**（`.gp7bank` RSE 音色库）
2. **LINE-IN 音频输入**（采集、增益、噪声门、限幅、电平表、监听）

两者都挂在原来的音频引擎上：默认仍是 RustySynth + 内嵌 GeneralUser GS
SoundFont；新功能默认不启用，打开开关或点击「启用输入」才生效。

---

## 1. RSE 采样音色（实验）

### 使用

侧栏新增可折叠分区 **「RSE 采样音色」**（位于 LINE-IN 与音轨 / MIXER 之间）：

- 打开带 `<RSE><Bank>`（或 `<BankChanges><BankChange bankId>`）引用的
  GP8 `.gp` / `.gpx` / `.gpif` 乐谱时，GP Studio 自动按轨读取音色库名与
  旧式 `<Pickup id>`，并在加载文档时**预先解码**该轨需要的采样。状态行会显示
  `RSE：N 个通道 · M 个采样已加载`。
- 勾选 **「RSE 真实采样（.gp7bank · 实验）」** 切换引擎；切回即恢复 SoundFont。
  切换时会像改动混音一样重新同步走带位置。
- 已映射的 MIDI 通道由 RSE 引擎独占发声；**鼓组（如 `Drumkit-Master` 这类多
  bank 套件）、没有 RSE 引用的轨道、找不到音色库的轨道，以及节拍器，仍由
  SoundFont 发声**，所以同一首谱可以混用两套音源。

### 音色库位置

默认读取：

```text
C:\ProgramData\Arobas Music\Soundbanks\com.arobas-music.soundbank.standard\banks\<Bank>.gp7bank
```

可用环境变量 `GP_SOUNDBANK_DIR` 指向别的 `banks` 目录。不需要 Guitar Pro
运行；本分支不随包分发商业音色库。

### 已实现的 AMAudio 语义（`crates/gp-rse`）

| 项 | 行为 |
|---|---|
| `.gp7bank` | `AMARCHIVE` 头 + `(u64 off, u32 size, NUL name)` 记录表；`Samples.xml` 解析为 BankInfo / Group / Sample / Wave |
| Ogg 解码 | lewton 纯 Rust Vorbis → f32 PCM；保留全部 Vorbis comments |
| `smpl` | base64 → fourcc+chunk；9 个 u32 头后跟 24 B/loop。**文件顺序最后一个 loop 生效**；`hasLoop = count != 0`；`loop_end` 无 loop 时回落 frameCount；`end` 排他，单位为解码帧 |
| `cue ` | 至少两条时 `cue_point(0)` = 首条 sampleOffset、`cue_point(1)` = 末条；否则 0；是可选起点，不是循环 |
| Looper | 初始游标 0：先放 `[0,end)`（含 attack），到 end 后回到 `loop_start`，之后只重复 `[loop_start,end)`；`disable_loop` 只放 pre-loop；`set_starting_cue` 夹到 `[0,loop_start]`；`reset` 回缓存起点 |
| SoundCorrection | 两槽 present+value：type0 为音高半音修正（`repitch*0.01`，从基准半音里减），type1 为线性增益倍数；`Wave@ratio` 只在 XML 明写时作为线性增益 |
| 变调 | Voice 基准半音夹 `[-24,+24]`，步进 `(sample_rate/output_rate) * 2^(effective/12)`；增益 `10^(gain_dB/20) × correction[1]` |
| MIDI 行为 | 音轨主通道与弯音辅助通道都映射到 RSE；Note On/Off、Pitch Bend（±12 半音，沿用 GP Studio 的弯音范围）、CC7 音量、CC10 左右平衡、CC120/123 全部释放；其余 CC（含混响/合唱）不作用于 RSE |

### 采样选择（本版启发式，不是 GPRSE 复刻）

- **分组**：优先 `sustain`；`pick` > `finger` > `key`；`down` > `up`；
  跳过 harmonic / mute / slap / pop 等技巧组（若音色库只有这些组则退回首个非空组）。
  → 例：Strat-Guitar 选 `pick / sustain / down`；Pre-Bass 选 `pick / sustain / down`；Vox-Pad 选 `key / sustain`。
- **采样**：优先 `option=none`；力度层按 `f → mf → ff → mp → fff → p …`
  的偏好取该组最接近 `f` 的可用层（**不按 MIDI 力度做曲线或跨层插值**——AMAudio 的
  `GP7SamplePlayer` 本身没有力度参数）；同层取录音音高最接近的采样，
  用半音变调补足差值。
- **Wave**：按乐谱旧式 `<Pickup id="0|1|2">` → neck / middle / bridge 选；
  找不到匹配则取 `none` 或第一条。新式 `<OverloudPosition>` 暂未换算。
- 只映射**持续演奏**；拨片上下行、掌闷/泛音/击勾弦等技巧专属采样、每弦独立采样
  与弦选择、GPRSE 的 `Musician` 自动化都未搬运。

### 与原生实现的差异（诚实清单）

- 重采样是带一帧 lookahead 的流式**线性插值**，没有原生 `SampleConverter` 的窗化/重叠与抗混叠；
- `Voice::release` 的 8 ms 淡出是 GP Studio 新增，避免停音 click（原生 Looper 无包络）；
- 原生 `smpl` 越界未做保护，这里安全短读/停止；
- 未实现 RSE 效果链（音箱/单块/EQ）、Reverb/Chorus 也没挂到 RSE 声部；
- 解码发生在 UI 配置线程，音频回调只做混音；预解码样本缓存在内存中，加载大音色库时打开乐谱会多花一点时间。

---

## 2. LINE-IN 输入

侧栏新增可折叠分区 **「LINE-IN 输入」**（插件区之后、音轨 / MIXER 之前）：

- **设备**：cpal 默认宿主输入设备枚举（默认项带标注）、刷新、启用/停止输入；真实启动
  失败或流错误以红字显示，不 panic。
- **监听（输出到扬声器）**：默认关闭；开启后在回调输出块里把输入干声混入左右声道。
  开启时显示红色 Larsen 回授警告。
- **输入增益 / 输出增益**：UI 为 dB 滑杆（-40…+24 dB，内部线性 `10^(dB/20)`）。
- **噪声门**：逐样本对数幅度判定 `20·log10(|x|) < 阈值` 则输出 0（-90…0 dBFS，默认 -60）。
- **限幅器**：默认开启，阈值 0.95；对当前输出回调块的立体声联合峰值整块缩放。
- **电平表**：输入/输出包络跟随器，标称 10 ms attack / 500 ms release，
  系数 `pow(0.01, 1/(rate·ms·0.001))`；输出表在监听关闭时也反映最终输出（含合成器）。

### 与原生 AMAudio 的差异

- AMAudio 是内嵌 PortAudio 的**单个全双工流**；这里沿用现有 cpal 输出流并另开
  cpal 输入流，两流时钟不完全同步，用 **0.75 秒覆盖式环形缓冲**吸收；输入采样率与
  输出不同时做流式线性重采样。
- 多通道输入取各通道平均混单声道（无通道选择路由）。
- 噪声门为无记忆逐样本判定（原生同样无平滑，可能 zipper）；
- 限幅器是**块内峰值**而非原生按历史窗口追踪峰值；
- 仅支持 F32/I16/U16/I32 输入格式；未接 ASIO 宿主、设备控制面板、效果/调音器、
  录音或参数持久化。
- 输出限幅仅在监听开启时作用于合成器+监听混合块；监听关闭时原音频路径位级不变。

---

## 3. 代码地图

```text
crates/gp-rse/                 纯 Rust AMAudio 语义核心（#![forbid(unsafe_code)]）
  src/bank.rs                  .gp7bank AMARCHIVE + Samples.xml
  src/ogg.rs                   lewton 解码 + smpl/cue 解析 + SampleData
  src/looper.rs                Looper 状态机（attack→loop、disable_loop、cue start）
  src/correction.rs            SoundCorrection 两槽
  src/voice.rs                 Voice 重采样、音高/增益修正、release 淡出
  tests/rse_core.rs            23 个合成 + 真实 Tele-Guitar 库测试
crates/gp-studio/src/
  rse_engine.rs                采样选择、预解码、按通道 MIDI 路由与混音
  linein.rs                    EnvelopeFollower / NoiseGate / Limiter / RingBuffer / cpal 输入流
  audio.rs                     AudioState::fill：RustySynth + RSE + LINE-IN 总线
  score.rs                     extract_rse_tracks：从 GPIF <RSE> 读 Bank / Pickup
  main.rs                      「LINE-IN 输入」「RSE 采样音色」两个可折叠侧栏分区
```

## 4. 验证

```powershell
cargo test --workspace --offline
```

- `gp-rse`：23 个集成测试 + 1 doc-test；真实 `Tele-Guitar.gp7bank` 解码
  210507 帧 @44100 Hz，`smpl` loop `156414..210507`，cue `1024 / 9041`。
- `gp-studio`：30 个单元测试（含 RSE 走 `fill` 渲染/释放、Strat-Guitar 加载、
  真实 `.gpx` 的 RSE 引用提取、LINE-IN 13 项 DSP 测试）+ 2 个 smoke 测试。
- 手工走查：打开 `言って。.gpx` → 侧栏显示 `RSE：6 个通道 · 73 个采样已加载` →
  勾选后状态「启用中」、提示「已切换到 RSE 采样」→ 播放走带到 2.8 s，输出电平表有读数；
  LINE-IN：默认输入设备真实启动，采集电平非零，监听开关显示 Larsen 警告，折叠正常。
