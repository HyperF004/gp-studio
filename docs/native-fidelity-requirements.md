# 从“自研近似”走向原生级音色：缺口、接口、工具与资料完整清单

> 目的：把“还需要什么才能让 GP Studio 的 RSE 效果器逐型号贴近 Guitar Pro 8 / AMOverloud”的话说完整。本文区分已经拿到的东西、真正缺失的信息、可接受的替代交付形式，以及验收方法。  
> 当前对应发布版：dist/GPStudio/GPStudio.exe，SHA-256 375541CA38FDA96D2ED7A43E7F5A1ACE46FBE5126D4B0BF5AFE599E9A05C3940。

## 0. 已经拥有的资料（不需要重复提供）

- 本机 Guitar Pro 8，以及可读的 AMOverloud.dll、GPRSE.dll、AMAudio.dll 和真实 .gp7bank。
- 已从 AMOverloud.dll 恢复 73 份工厂 XML，位于 E:\re-guitarpro\analysis\resources\AMOverloud.dll：控件名、顺序、范围、枚举、工厂默认、factory presets，以及参考硬件/品牌描述。
- 67 个目录模型 + A13/M10/M14/M16/I00/I01 的 XML 描述；其中 67 个已进入 GP Studio 目录。
- 参数表提取资料：E:\re-guitarpro\out\rse\param_tables.json、amo-parammeta.txt、xml-models-summary.txt、dsp-review.md 等。
- Rust 工作区、release 构建链、Windows CUA、Ghidra 工程、Python numpy、ffmpeg。  
- 已有自己的 DSP：4× 过采样驱动/音箱、11 套箱体配置、原生 E30/E31 七段 dB 映射、E32 四旋钮、真实 LE-7 默认值、软限幅与混音保护。  

**XML 能告诉我们“旋钮叫什么、范围是多少”，但不能告诉“声音怎样产生”。下面第 1 节起是当前真正欠缺的。**

---

## 1. 最高优先级：一个可批量调用的原生声音 oracle

音色对齐最大的瓶颈不是再写几个 tanh，而是没有一种稳定、可重复、可批量执行的方法把“任意已知输入、已知旋钮组合下 AMOverloud 到底输出什么”取回来。靠 GUI 点每个旋钮无法做 67 个模型 × 多采样率 × 多参数网格 × 多力度扫描。

### 1.1 最理想的接口：AMOverloud 官方/已有的 C++ 或 C ABI

需要的不一定是开源；只要允许 GP Studio 在本地做参考渲染或能提供头文件/可调用封装。最小逻辑接口如下（名字可不同，能力等价即可）：

    // 所有接口均为离线确定式；同一输入/参数/块大小输出可复现。
    typedef struct AmFx AmFx;
    AmFx* am_fx_create(const char* model_id, double sample_rate, uint32_t max_block);
    void  am_fx_destroy(AmFx*);
    uint32_t am_fx_param_count(const AmFx*);
    void  am_fx_param_info(const AmFx*, uint32_t index,
                           char* name, uint32_t name_cap,
                           double* min, double* max, double* default_value);
    void  am_fx_prepare(AmFx*, double sample_rate, uint32_t max_block);
    void  am_fx_reset(AmFx*); // 清空所有滤波、延迟、LFO、包络、随机种子状态
    void  am_fx_set_param(AmFx*, uint32_t index, double value);
    // 处理器应允许 float32 planar stereo；若只有交织/单声道/double 也可。
    void  am_fx_process(AmFx*,
                        const float* in_left, const float* in_right,
                        float* out_left, float* out_right,
                        uint32_t frames);
    uint32_t am_fx_latency_samples(const AmFx*);
    uint64_t am_fx_tail_frames(const AmFx*); // 无输入后尾音何时低于 -120 dBFS
    void  am_fx_bypass(AmFx*, int bypassed);

可接受替代：只暴露每模型工厂函数；只含 process/setParameterSafe/reset 的 C++ 私有头；PDB/完整符号 + 可从调试器调用的示例脚本；受控的本地进程代理。已经知道 DLL 中有各模型类（getFactoryInterface 等）与工厂调用，但缺少可靠的对象布局、初始化流程、UI automation 到 DSP 的映射。**一个可调用的包装器胜过全部反汇编。**

### 1.2 如果没有 ABI：批处理“参考渲染桥”

提供一个本地命令/脚本/HTTP JSONL 服务，能一次提交一个 render job 并拿回原始输出即可。建议协议：

    {
      "job_id": "E03_sweep_overdrive_042",
      "mode": "single_model",              // single_model | full_chain | rse_track
      "model": "E03_OverdriveScreamer",
      "dsp_version": "8.x.y + DLL sha256",
      "sample_rate": 48000,
      "block_size": 256,
      "input": { "path": "inputs/sine_1k_m12dB.wav", "channels": 2 },
      "params": {
        "normalized": [0.42, 0.5, 0.8],
        "schema": "GPIF normalized 0..1 or native 0..10 — 必须注明"
      },
      "bypass": false,
      "reset_before": true,
      "warmup_frames": 0,
      "return": ["output_stereo_f32le", "latency", "tail", "peak", "rms"]
    }

返回：未经后级美化/归一化的原始 float32，以及 sample_rate、块长、是否双单声道、版本 SHA-256、测得延迟。若能直接给内部**过采样后浮点**更佳，但不是必需。

### 1.3 整条 RSE 渲染接口（除单块之外）

为了校准串联增益、母带、通道条和 Sound 切换，需要：

    render_rse(score_path, track_index, sound_index_or_name, bar_range,
               sample_rate, block_size, rse_mode, midi_only_drums?, output_stem)

- 可用吉他库：真实乐器/拾音器映射。
- 输出：目标轨 dry RSE stem、逐效果 wet stem、完整混音、每轨/总线峰值。
- 可指定固定 MIDI（C3 长音、拨弦乐句、和弦）与固定力度 1/32/64/100/127。
- 可固定/旁通某个效果块，用于逐级 A/B。
- 可导出当前所有主轨/发送/母带效果；当前产品还没有主轨效果链和 ChannelStrip。

### 1.4 如果以上都没有：可接受的参考音频包

用户可以从 GP8 导出 WAV，或我方可采集 WASAPI loopback。但需要可控刺激输入，而不是只给几首完整歌曲。最低限度见第 3 节。整曲成品只能做粗调，无法唯一识别单块参数。

---

## 2. 逐模型缺口，当前到底哪些是“共享近似”

| 分组 | 模型 | 当前 GP Studio 实现 | 真正缺少 |
|---|---|---|---|
| Drive | E01/E05 | 共用 Blues 体 | 各自增益律、低中高音色、B、JFET/二极管曲线、品牌参考电路、并行干声、内部噪声/门限 |
| Drive | E02 | Transparent 体 | 原生 Preamp 的清洁提升量、频响、削波阈值、低频/高频交互 |
| Drive | E03 | Screamer 体，频率/增益为自研校准 | 真实 Tube Screamer 电路级或等价行为：反馈削波、干湿混合比、tone 时间常数、过采样位置与 q |
| Drive | E04 | 独立 Jordan 体，仍自研 | Boss Tone 的 ragged/fuzz 波形、Attack 参数、噪声门/偏置、频响 |
| Drive | E06–E10 | 共用 Distortion 体 | Rat/Grunge/Disto+/Classic/Metal 五种不同削波、滤波、EQ、补偿；例如 E07 是四旋钮、E05 是五旋钮 |
| Drive | E11–E14 | 共用 Fuzz 体 | Machine/Fast/Pi/Bender 的晶体管偏置、非对称、gating、频带、Sustain/Treble/Bass 等 |
| Amp | A04/A05 | 共用 BritishVintage 且同一参数 | A04 是 Channel/Gain/Low/Mid/High/Presence/Volume；A05 是独立 JCM800 风格电路，应分开 |
| Amp | A09/A11 | 共用 Aural | A09 Stack Overloud 与 A11 Aural 的增强器、四段参量 EQ 完全不同 |
| Amp | A01/A02/A03/A06–A08/A10/A14/A15 | 按 CabKind 参数化，并非真实电路 | 真实前级拓扑、通道枚举、前/后级 EQ、Presence、主音量、前级/Power amp 饱和、负反馈、扬声器负载、声道/立体声 |
| Amp 控件 schema | A01 8、A02 7、A04 7、A06 8、A07 7–8、A08 7–8、A09 7、A10 8、A11 12、A12 13、A14 8、A15 6 | 统一压成 Gain/Bass/Mid/Treble/Volume 五槽 | 每个型号真实字段、枚举项（通道、Ultra Lo/Hi、Frequency 档）、Presence/Master/Reverb/Aural 参数 |
| EQ | E30/E31 | 七段峰值滤波 Q=1.35，dB/频率正确 | GE-7/GEB-7 实际 Q/带宽、串联叠加、最大增益时 headroom/削波、检波、噪声、Level 位置衰减 |
| EQ | E32 Acoustic | 3 个自研滤波器 + Level | 真实 Low/High/Body 典型曲线与 Q/中心、内部补偿、Level 曲线 |
| Graphic EQ | M08/M09 | 已修正槽头，标准倍频程 peaking Q≈1.4 | 真实 bands、Operation Mode、Range、HPF On、Global range/Low cut/Input gain 的实际作用 |
| Comp/Dyn | M06/M07/M15/E26/E27 | 一套 RMS soft-knee 压缩体，部分参数简化/截断 | 真实 VCA/光学/场效应管检波、ratio/attack/release 律、soft knee、sidechain、并行、自动 make-up；M15 还包括 gate/expander/limiter |
| Reverb | M01–M05，E25 Spring | 同一套 Freeverb-like，仅按参数缩放 | Hall/Room/Plate 不同早期反射、扩散、调制、频散、弹簧色散；每模型每参数网格湿/干增益和尾音 |
| Delay | M11 Tape / M12 Digital | 同一反馈延迟，仅 ping-pong 开关 | 真实 Pattern/Multi-tap、磁带 wow/flutter/饱和、滤波反馈、Stereo width、sync、原生 30 ms–2.7 s 参数字段 |
| Mod | M13/E15–E19 | 同一 chorus/flanger 体 | 各硬件不同 LFO 波形/延迟线/反馈/多声部、BBD 噪声/带限、Jet 的反相与扫频范围 |
| Phaser/Vibrato/Trem | E20–E24 | 通用六级全通/单 LFO 体，E24 仅轻微 bias 区别 | 真实级数/频点/共振、光电与偏压 tremolo 的波形/占空比、Vibrato 的延迟摆幅和混合 |
| Rotary | A12 | 通用调制器，未绑定真实 13 参数 | 高低转子分频、加速/减速惯量、Room、Tube Gain、Lo/Hi Balance |
| Wah | E33–E39 | 包络 Wah 或机械 Wah，同一滤波器 | AutoWah 的 filter/speed/depth/sensitivity/release/mode/polarity；GWah/BWah/Jimi/Baby/Horse/Vintage 各自 Q/范围/人声共振峰 |
| Pitch | E28 Octaver / E29 Wham | 单声道过零分频 + 整流，Wham 简化 | 复音/单音音高跟踪、延迟与 formant、真实 Pitch/Range/双声部、Glide/Wham 行为 |
| Volume | E40 | 平方律衰减 | 原生 Volume/Min Volume 实际 taper、dB 范围、输入阻抗/头room；目前未验证完全一致 |
| 未纳入 | A13、M10、M14、M16、I00、I01 | 无或仅占位 | A13 Light American、M10 未知资源、M14 Digital Flanger、M16 ChannelStrip 全 16 参数、I00/I01 内部件 |
| 全链/自动化 | 全部 | 每轨手选一个 Sound 用于整首，只做静态链 | Sound/参数自动化、每音符 Sound 切换、通道条、主轨效果、串联/并联发送、MIDI 控制映射 |

注：未列入上表的 aluminum 配置仍不是原厂复刻，只是自研参数化模型。当前代码位置：crates/gp-studio/src/rse_fx_dsp.rs、rse_fx.rs、rse_catalog.rs；E30/E31 曲线由单元测试固定。

---

## 3. 校准时需要的资料与测量协议

要得到可验证的模型，不仅仅需要“输出听起来像”，需要能识别线性频响、非线性传递、记忆效应和增益。以下每一项都可以由第 1 节 oracle 生成；若没有 oracle，则需要人工/自动化的 GP8 导出或高质量 loopback。

### 3.1 每个模型的完整参数 schema

每个模型提供一个 JSON/TOML/头文件均可，字段至少：

    {
      "id": "A05_StackBritishVintage",
      "xml_resource": "A05.Stack.British-Vintage.xml",
      "xml_sha256": "...",
      "dsp_binary_sha256": "...",
      "original": {"brand": "...", "reference": "..."},
      "params": [
        {"index": 0, "name": "Gain", "kind": "continuous", "min": 0, "max": 10,
         "default": 5, "unit": "knob", "gpif_normalized": true,
         "taper": "linear|log|custom", "physical_formula": "dB = ...; gain = ..."},
        {"index": 1, "name": "Channel", "kind": "enum", "values": ["Clean", "Lead"]}
      ],
      "internal_sample_rate": "48k | 4x | unknown",
      "oversampling": "...",
      "latency_samples_at_48k": 0,
      "tail_seconds": 0.0,
      "stereo_behavior": "mono | dual-mono | stereo | stereo-in",
      "gain_staging": {"input_trim_db": ..., "output_trim_db": ...},
      "random_or_time_dependent": false
    }

**缺失重点**：原生 XML 的 0…10 显示范围与 GPIF 保存值之间的精确关系，哪些是开关枚举，哪些参数改变模型拓扑/控件数量（例如 A04 Channel 改参数个数），以及每个原始参数对实际音频的物理作用。仅默认值/名称已从 XML 得到，不能重复交付。

### 3.2 刺激信号（用于扫出每模型/每模式响应）

建议提供原始 float32 或 24/32-bit PCM，不经任何软件音量、等响、空间音效、Nahimic 处理；记录 RT/设备格式。优先 48 kHz 与 44.1 kHz，其次 96 kHz；mono 或 discrete stereo。

| 类型 | 规格 | 用途 |
|---|---|---|
| 单音阶梯正弦 | 20, 55, 82.4, 110, 164.8, 220, 330, 440, 660, 880, 1320, 1760, 2640, 3520, 5280, 7040 Hz；每音 2–5 s，-60/-48/-36/-24/-18/-12/-6/-3 dBFS | 线性/幅度相关增益、谐波、压缩阈值、混叠 |
| Farina 指数扫频 | 20 Hz→20 kHz，5–10 s，振幅至少 -30/-18/-6 dBFS，前后加 silence/fade | 线性 IR、频响/相位、失真分离 |
| 1-sample/短脉冲 | 1 sample at -40/-20/-6/0 dBFS，其余至少 2 s 零，循环 5 次 | 延迟、混响 IR、旁通延迟与尾音 |
| 双音/多音 | 例如 440+660 Hz、997+1499 Hz，各 -20/-12/-6 dBFS | 互调、削波、压缩互调 |
| 突发/阶跃 | 1k 正弦 5/10/50/200 ms burst，前后静音 | compressor attack/release、gate、limiter、门限 |
| 增益阶跃 | 1k 正弦先 -40 dBFS 再 -6 dBFS，持续数秒 | 静态增益曲线、包络、自动补偿 |
| 实际干声 | 同一干声 WAV 喂 native 与 GP Studio；包含弱拨、强拨、和弦、长延音、弯音、泛音 | 感知校准、总谐波/波峰/响度、回归 |
| 参数扫描 | 每个参数其余固定，单参数 0, .05, ..., 1（21点；关键点可101点）；全平/默认/极端各一组 | 建立参数→响应/增益/截止/反馈曲线 |

每个文件配元数据：sample_rate、bit depth、通道布局、峰值/RMS/dBFS、是否做过 DC removal、是否归一化、对应模型、参数、版本/哈希、暖机时长、记录延迟、input reference。**不归一化原始捕获**，或者同时提供未归一化与补偿增益。

### 3.3 箱体/扬声器/麦克风 IR（最有价值的实物资料）

若无法从 native 直接抓 IR，真实测量也可极大改善箱体：

- 每个箱体型号/每个通道/每个可选麦克风位置：至少 A01–A15（含 A13）各一套；原生若有 Cab Model/Source Mic/Dest Mic 组合，请给对应表。
- 格式：单声道去卷积脉冲 WAV，float32 或 int24，48 kHz，长度建议 250 ms–1 s；若含麦克风/房间早期反射，保留到自然衰减 −90 dB；标注 IR 对齐点/峰前预延迟。
- 提供原始未截断响应、激发的扫频 WAV、采样链增益、声卡校准、使用的功率放大器/负载/麦克风/距离/角度/室。若做过最小相位变换或平滑请注明，不要静默归一化。
- 若只能给现成商业/开源 IR，给原始许可/来源与准确产品名；我们据 provenance 决定可用范围，不把某套品牌名硬贴到不匹配的原生 CabKind。
- 固化到算法需要：每 IR 的采样率、长度、峰值索引、增益补偿、卷积是否分块/FFT、左右声道是否相关；若使用最小相位版，同时给原始线性相位版用于验证。
- 除 IR 外，需要功率响应：输入从 -40 到 0 dBFS 扫频测每个甚至不同振幅的箱体输出，以识别扬声器本身非线性/高频衰减变化；IR 只能描述小信号线性部分。

### 3.4 非线性器件资料

对每个 Drive/Amp 最有用的任一种：

1. 官方电路原理图/器件型号/电压增益级/反馈网络/tonestack 值；或
2. 可调用 oracle 后由我自动做黑盒系统辨识；或
3. 手工测量包：不同稳态/缓慢斜坡输入电压下每级 DC 传递函数、输出峰/谷/偏置、削波段数、对称性、过零死区、输入输出阻抗；不同幅度和频率的 THD/各次谐波表、互调产物、DC 输出、噪声底与 gate 阈值。

需要的数据量：每个非线性模型至少覆盖驱动/增益与音色主要旋钮的行为；需要知道内部是否过采样、最高增益时底噪约多少、是否随输入频率/幅度改变频响、释放/热漂移是否明显。

### 3.5 时间域模型的专属资料

- **Compressor/Gate/Limiter**：静态 I/O 曲线 (dB in→dB out，逐 dB 步进)、knee 形状、不同频率的检测灵敏度、ratio=各档实际增益、attack/release 曲线（输入阶跃或突发后逐毫秒增益）、lookahead 延迟、输出补偿、立体声联动/是否独立 L/R、gate 的 hysteresis/hold、expander 的斜率；M15 的 Expander Threshold/Ratio。
- **Reverb**：每个模型在多组 size/decay/tone/mix 下的立体声 IR、早期反射 taps（时间/幅度/声道）、RT60 分频段、扩散/密度增长、调制深度与频率、输入前级饱和、wet/dry 的确切 dB 关系。对一个动态/非线性混响，单一房间测量不够，要工厂预设网格。E25 spring 还要色散响应/敲铁声/双弹簧相位。
- **Delay**：每模式的重复 tap 时间、反馈滤波、饱和、立体声交叉、实际可调范围、sync 分拍映射、wow/flutter LFO 参数；M12 Digital 是否压缩/扩散；M11 Tape 偏置/频率响应。
- **Chorus/Flanger/Phaser/Rotary/Vibrato/Tremolo**：LFO 波形、速率范围、BBD 级数与延迟中心/深度、反馈正负、立体声相位、level/mix pan 规则、每个工厂预设可作验证集。A12 的加速/减速模型、低/高转子分频。  
- **Auto-Wah / Wah**：包络 attack/release 时间、sensitivity 极值、频带范围、Q 曲线、共振自激边界、mode/polarity 的极性差异；各 Wah 型号的扫频范围与峰形状。
- **Octaver/Wham**：延迟量、跟踪窗/复音能力、上下八度混合与滤波、原声混合、有否输出 make-up、弯音/表情响应。

---

## 4. 工具与运行环境：已经有的、仍需要的

### 4.1 已具备（不需要重新提供）

- Rust/Cargo 离线工作区、Windows 构建工具（w64devkit）、release 构建和实际 GP Studio 源码。
- Windows CUA/系统鼠标键盘，可读 GP8 窗口状态；Ghidra 项目与 PE 解析脚本；可读取 DLL 的静态资源和导出。
- Python numpy、ffmpeg、PowerShell 7；机器可打开桌面与音频设备。

### 4.2 最想要的工具/访问形式

1. **可重复的高效 oracle**：上一节的 API/批处理桥。它是把逆向从“猜测”变成“可测量工程”的关键。
2. **调试符号/PDB/私有头/源代码访问**（任一）：AMOverloud.dll、GPRSE.dll、AMAudio.dll 对应版本的 .pdb、class layout、参数 setter/getter、DSP 入口函数符号；若有官方 SDK 文档、插件开发者协议更佳。DLL 自身是 stripped/C++ 虚表复杂，Ghidra 可以做静态分析，但不等于得到每型号完整数值。
3. **原始未保护的参考输出/离线导出 CLI**：能指定 RSE on/off、MIDI-only、单轨 solo、效果 bypass、单块隔离、sample rate、输出位深、是否含 dither/master limiter。GUI 导出若只能整曲，手工整理成本高且难对齐。
4. **确定性音频采集链**：优先直接读 reference render 的 float buffer，其次 WASAPI loopback/虚拟声卡回环。需确保关闭 OS 音效、Nahimic、Steam 空间音频、排他模式设置一致；记录默认设备采样率/缓冲。若提供采集脚本，请同时给原始样本时钟与 loopback 延迟标定（发一个已知 click 测往返）。当前机器音频栈可通过 cpal/ffmpeg 访问，但没有原生参数 oracle；加一个可靠 loopback recorder 能提高黑盒采集效率。
5. **分析/实现工具**（不是必需，但加速）：Python scipy/soundfile/librosa/matplotlib；Rust realfft/rustfft、rubato 或高质量卷积 crate、hound、ebur128 等。当前 Cargo 离线，若增加这些依赖需要 vendored 包/联网镜像；否则我方可手写 FFT/卷积/扫频反卷积。
6. **验证硬件/软件**（仅做实物 IR 时）：DI 盒、load box/reactive load、测量麦克风、声卡校准、REW/ARTA 等。若使用 native oracle 则不需要实际音箱。
7. **性能工具**：ETW/WPR/Tracy/VTune 或 cargo-flamegraph 采样器，用于 4× OS + 每轨卷积在 8/12 轨并发下是否实时、音频回调是否分配/锁住。GUI 调试已有，性能剖析器仍未系统使用。

---

## 5. 推荐的交付目录（可直接打包给我）

    native-oracle/
      VERSION.txt                    # GP8/AMOverloud/GPRSE 版本、DLL SHA-256、OS、声卡
      api/                           # 头文件、导入库、示例调用、或 JSONL bridge 脚本
      schemas/
        A05_StackBritishVintage.json
        E03_OverdriveScreamer.json
        ...全部模型
      inputs/
        tones/*.wav                  # 或 float32 raw + json metadata
        guitar_di/*.wav
      references/
        single-model/E03/...
        full-chain/yanitte_lead/...
      irs/
        A05/...
        reverbs/M04/...
      measured/
        dynamics.csv, harmonics.csv, parameter_sweeps.npz 等
      README.md                      # 如何运行、哪些值已归一化、许可/来源

最简可用子集：VERSION.txt + oracle API/bridge + 任何数量的参考 WAV + E03/A05/E30 的 schema。其余模型可按优先级迭代。GP Studio 集成接口已经存在：在 rse_fx_dsp.rs 中增加一个模型实现体，通过 FxSpec model id 分发；更好的数据会直接替换对应 DriveKind/AmpVoicing/CabKind，而不是改 UI。若要嵌入外部原生运行动态库，另需明确可随 GP Studio 分发的最小 DLL/资源清单与运行依赖。

---

## 6. 验收指标（拿到资料后如何判断真的更接近）

不是“听起来还行”，而是对每个模型建立可复现差分：

1. **线性/干净设置**：与 native 同输入对齐后，20 Hz–16 kHz 频响误差目标 ≤±0.5 dB（至少 ±1 dB 起步），THD 在 native 低于 −60 dB 的设置下同量级；无自激、无 DC。
2. **过载/失真设置**：同电平扫频，输出 RMS/峰值/crest 接近（先 ±1 dB，再收敛 ±0.3 dB）；各次谐波相对基波误差目标 ≤2 dB，偶次/奇次比例与互调产物同趋势；ADC 混叠/非谐波能量不高于 native 加 3 dB，且随输入提高不突然恶化。
3. **旋钮 tapering**：单参数 21 点曲线与 native 的增益/截止/反馈半程走势一致；默认、最小、最大、中点各验证，避免“方向对了数值错”。
4. **动态**：静态曲线、threshold/knee/ratio/attack/release 时间常数误差先 10–20%，目标 5% 内；门限开启/关闭无咔声。
5. **时间域**：延迟时间误差 sample/ms 级；脉冲响应相关度/能量包络/RT60 匹配；混响尾音在切声后自然衰减到 −90 dB；调制 rate/depth/立体声相位正确。
6. **全链增益**：真实《言って》Lead 这类 \`E03→A05→E30\` 的 dry vs wet：RMS/峰值/crest/每级增益与 native stem 对比；12 轨并发不削波；输出不超过软 ceiling；48 kHz 与 44.1 kHz 都成立。
7. **稳定性/性能**：分块 1/17/64/257/1024 samples 输出一致；NaN/Inf/极端 params 不崩；音频回调不分配；实时 CPU 在目标机器有余量；可重复 reset 位级/近似一致。

---

## 7. 建议的优先级与最小行动

**P0（今天提供就能显著提速）**
1. oracle 接口（C ABI/JSONL bridge/PDB/私有头任一）；
2. E03、A05、E30、E31、E04、A10、A01 的完整参数语义与参考输出；
3. 72小时内可生成的第一批扫频/阶跃/参数扫描原始 WAV（48 kHz，未归一化）。

**P1（把“像”推进到“可辨识”）**
- 全部 67 个模型 schema 与工厂默认/枚举；驱动器各型号独立行为；
- 箱体 IR 包与麦克风/声道布局；
- 混响/延迟/调制/压缩的模型专属测量；
- A13、M10、M14、M16、I00、I01 与主轨/自动化资料。

**P2（产品完整性）**
- 原厂 factory preset 的音频对照与命名；
- Sound 自动化、ChannelStrip、主效果链、MIDI 控制/RSE 演奏法；
- 性能剖析、实时卷积与多线程、端到端 offline-vs-live 差分测试；
- 原厂参数/品牌声明的归属与可分发资产清单。

**一句话**：现在最缺的不是一个“更好的万能失真公式”，而是 **可批量调用的原生 oracle、逐型号的参数/拓扑说明、以及用于识别非线性/箱体/时间效应的测量包**。有这三类中的任意一类，我就能把当前“自研风格近似”逐级收敛为可验证的原生级还原；如果只有整曲 WAV，能做感性校准但无法唯一反推出每个型号的内部行为。