# RSE 效果器引擎：从“会响的近似”到有增益分级的建模

## 这次为什么“很炸”

上一版虽然读到了真实 GPIF 效果链，但 DSP 只有一个通用 `tanh` 近似，且两级增益严重过量。对本机《言って.gpx》Lead 的真实预设 `E03 → A05 → E30` 逐级测量：

| 项目 | 改造前 | 现在 |
|---|---:|---:|
| 真实桥位 Strat 乐句 干声 peak / RMS | .263 / .0285 | .263 / .0285 |
| 同一乐句过完整预设链 peak / RMS | .930 / .4175 | .160 / .0373 |
| 波形波峰因数（crest） | 7.0 dB | 12.6 dB |
| 输入 220 Hz 持续音过完整链 RMS（干声 .113） | 压成近方波并削波 | .117，接近干声动态 |
| 固定 +0.1 振幅正弦输入下的 A05 偏置 | 约 −0.125，输出长期偏移 | 稳态 `|DC| < 0.002`（所有 Amp 预设测试） |

根因不是“再加一个总音量”就能解决，而是多处叠加：

- E03 最高预增益原为约 26×，输出又加约 +5.7 dB；轻微扫弦就冲进硬饱和。
- A05 输入约 18×，级间再乘约 7.8×；第二级不对称 `tanh` 产生的直流没有被隔掉，还送入后级。
- 非线性直接在 48 kHz 基带上硬削，产生大量折叠回可听频段的混叠谐波。
- 单个单元输出允许到 ±8、末级直接 `clamp(-1,1)`；多轨相加或用户推高旋钮时必然数字削顶。
- E30/E31 的原生含义没有恢复：它们是七段图示均衡，旧实现只做三段搁架近似并丢掉中间四段。

## 现在的声音设计

代码拆分为 `crates/gp-studio/src/rse_fx.rs`（GPIF 映射、链调度、回归测试）和 `crates/gp-studio/src/rse_fx_dsp.rs`（DSP 单元）。仍是 GP Studio 自己的建模，不加载或复刻 AMOverloud 私有算法，但信号流已经按真实吉他的增益分级重做。

### 失真 / 过载 / 法兹

- E03 Screamer（Ibanez Tube Screamer 参考）：收紧低频的过载支路 + 保留的低频干声支路；软不对称削波；Tone 1.3–7.2 kHz 二阶低通；独立输出隔直。
- E04 Jordan（Jordan Boss Tone 参考）：独立的 Attack/Tone/Level 映射，更宽的偏置与更毛糙的起音，不再复制 E03。
- E01/E05 Blues、E02 Transparent、E06–E10 Distortion、E11–E14 Fuzz：各自不同的预加重、输入增益曲线、削波对称性、Tone 范围、干湿混合与输出缩放。
- 所有非线性削波在 **4× 过采样**（48→192 kHz，流式 49-tap Blackman 窗 sinc 插值/抽取低通）中运行；滤波状态跨任意音频块保留。干声支路、Tone 与音量留在基频。
- 输出电平旋钮改为保守的 **0.5=0 dB，±6 dB**（原来 ±9/±12 dB 会继续把后级推爆）。
- 每一级出口用 C1 连续软限幅：0.82 以下逐位透明，上限 0.975。

### 音箱与箱体

- 11 种独立的箱体/音色配置（Top30、American Clean、Tweed、British Vintage、British Stack、Rectifier、Modern、Aural、Classic/Light British/Light Bass）。A05 以真实预设重新校准为温暖而不糊的英式 crunch。
- 每个模型有独立输入 trim、驱动 dB 曲线、级间增益、不对称偏置、Bass/Mid/Treble 作用比例、输出 trim。
- 两级电子管式软饱和后做隔直、低/中/高音色塑形；箱体为高通 + 低频共振 + 低中频“盒音” + presence/bite 峰 + 双二阶低通滚降 + 高频搁板。它比旧版“单个 5 kHz Q=.707 低通”明显更暗、更厚，压住刺耳的 3–8 kHz 毛刺。
- A05 五槽已按恢复的原生 XML 顺序验证为 **Gain, Bass, Middle, Treble, Volume**；出厂默认改为 Gain .5、Bass .5、Middle .5、Treble .5、Volume .8。
- **通道箱体（后续补全）**：A04_ComboEddie、A06_StackBritishStack、A07_StackRecti、A09_StackOverloud、A14_LightBritishLight 的 Clean/Dist（A09 为 Clean/Lead、A14 为 Clean/Disto）以及 A08_StackModern 的 Clean/Crunch/Lead，已按原生 runtime schema 放在参数索引 0。工作台用离散下拉框，不再把它们当连续失真旋钮；GPIF 的 7/8 槽向量按真实顺序读入，修复了此前截断进五槽导致 Gain/Low/Mid/Presence/Volume 全部错位的问题。DSP 为每个工作点单独拟合输入增益、级间增益和输出增益，并支持临场旋钮；仍是自研 tanh 架构的测量拟合，不是原生拓扑复刻。实测与剩余误差见 `native-oracle/experiments/channel-switch/report.md`。

### 均衡与动态

- **E30 G-EQ（Boss GE-7 参考）**：100 / 200 / 400 / 800 / 1.6k / 3.2k / 6.4k Hz 七段 peaking + Level，各为原生 `(p−0.5)×30 dB`（−15…+15）。真实预设七段全平，Level .342857 → **−4.714 dB**。
- **E31 B-EQ（Boss GEB-7 参考）**：50 / 120 / 400 / 500 / 800 / 4.5k / 10k Hz 七段 + Level，同样 −15…+15 dB。样本中 800 Hz 的 .342857 现在确实是 −4.714 dB，不再被当作中频增益。
- **E32 Acoustic（Boss AC-2 风格）**：独立 Low / High / Body / Level 四控件，原生 Level 范围 −36…+12 dB，不再伪装成七段图示均衡。
- **M08 图示 EQ 的真实 schema 已纠正**：原生 13 槽是 `[Global range, Low cut, Input gain, 10 bands]`。Input gain 现在映射为输出微调，十个真实频段才进入 31 Hz–16 kHz 旋钮（此前输入增益被误当成 31 Hz，整列频段错位；在最终 release 的真机工作台截图里发现并修复）。M09 18 槽同样按 3 槽头 + 15 频段处理。滤波器曲线仍为自研近似；M06/E26/E27 压缩等其它型号的部分字段也仍简化。

### 调制、空间、音量

- Drive/Amp 之外，混响从四梳状升级到 Freeverb 式 8 梳状 + 4 全通/声道，扩散更密，反馈按 `(1−feedback)` 归一化，长衰减不再越加越响。
- Delay 反馈限幅并做内部余量；M12 提供左右交叉反馈。Flanger 反馈环路修正、Vibrato 延迟摆幅从几十毫秒降到约 ±3.2 ms；Chorus/Rotary 混合更克制。
- Phaser 改成六级全通、可选反馈并带软保护；Auto-Wah 改真包络跟随，机械 Wah 保留踏板扫频。
- Octaver 全波整流移到 4× 过采样并隔直，避免额外高频毛刺；Wham 采用保守混合。**E40 Volume 只衰减不再放大**：平方律，1.0=0 dB、0.5=−12 dB、0=静音。
- Compressor 改为立体声联动、平方律平滑检波、10 ms attack / 140 ms release、6 dB soft knee。

### 总线保护

- 所有 RSE 声道先汇入独立立体声 mix bus，再统一乘 master gain 并通过软限幅，然后才加到输出；不再每个声道各自削波后直接相加硬裁。
- `audio.rs` 在写入设备前还有 `output_guard`：−0.18 dBFS 以下逐位透明，极端峰值平滑趋近 −0.01 dBFS，不产生数字平顶。LINE-IN 的限幅器与 RSE 母线互不替代。

## 真实资料：恢复到了什么、还缺什么

独立审查恢复了 AMOverloud.dll 内 Qt 资源中的 **73 份工厂 XML**，位于 `E:\re-guitarpro\analysis\resources\AMOverloud.dll`；控件名、顺序、范围、参考硬件及全部 factory presets 可读。例如 E03=Tube Screamer `.5 .5 .8`、E04=Jordan Boss Tone、A05=JCM800 风格、E05 实际有五控件、E32 是四控件声学均衡。旧目录的“统一标签/默认值”并非原生值；本轮至少把主要预设模型改为原生默认/字段顺序。

**仍然缺失**：这些 XML 只是 UI 描述，不包含 DSP 系数、电路拓扑、滤波 Q、波形形成函数或箱体脉冲响应；AMOverloud 的原生代码是闭源的。要逐型号做到听感一致，还需要对每个模型做动态扫频/脉冲测量或授权算法资料。本轮完成的是用自己的建模显著修正失真性质、频响、动态与电平，并非声称 67 个模型都与 Overloud 逐项一致。

## 当前已知边界

- 仍然是自研近似。同家族里若干未逐一校准的型号共享 DSP 变体（例如部分 Distortion/Fuzz、部分 Amp/Modulation），不是 67 个独立复刻。
- 通道箱体只是把通道与顺序补齐并做了单点/增益扫描拟合：A07/A08 的 Clean 默认输出受现有软限幅折损约 3dB；A04 Dist 的 THD 约原生的一半；原生能输出超过 0dBFS，而 GP Studio 仍在 0.82 拐点软限幅。高 Gain、Presence 全程、配对箱体以及 A06/A14 的内置 Reverb 尚未达到原生级；`report-gp-integration.md` 的 E32 和其它驱动/箱体差距仍保留。
- E05/E07/E11 等多控件单块当前目录仍按三旋钮工作流简化；完整原生 schema 尚未覆盖每个模型。
- M01–M05 混响、M11/M12 延迟、若干调制模型的原生多参数字段未逐项绑定，仍按各自的简化控件集合建模。
- ChannelStrip(M16)、M14、I00/I01 与主效果链未纳入；曲中自动切换 Sound 尚未实现，每轨手动选一个预设用于整首。
- DSP 自动化、真正卷绕/磁带抖动、落针弹簧物理 IR、原生电子管偏置/电源 sag 并未完整模拟；当前建模重点是消除爆音、恢复动态与让常见 Rock/Pop 预设耐听。

## 验收与测试

`cargo test -p gp-studio --offline` 覆盖：

- 目录 67 个模型、分类、参数默认值与真实 GPIF id 映射；A05 五旋钮顺序、E31 七段位置。
- 4× 过采样器单位增益（误差 <1.5%）、任意块切分输出一致。
- 真实桥位 Strat 乐句 `E03→A05→E30`：输出 finite、peak ≤.85、RMS 增益在合理 1.15–4×、peak 不高于干声 1.2×、crest >9.5 dB；当前实测 wet .160/.0373、crest 12.6 dB。
- 全部驱动器在库默认/真实过载预设下，全部 Amp 在预设/全 1.0 极值下保持有限、受控；Amp 预设 DC <0.002。
- Drive/Amp/EQ/Compressor 的方向性与透明度；Freeverb 尾音衰减；Delay mix=0 干声逐位不变；Volume 1.0 exact；旁通分块一致。
- 安全限幅器透明区与上限；E30/E31 原生 dB 范围与目标频段；12 轨同音满力度叠加仍 ≤.9751。
- 整机回归：`cargo test --workspace --offline`（见交付报告）。

原始审查证据与冻结源码对照：`E:\re-guitarpro\out\dsp-review.md`；本轮恢复的控件摘要：`E:\re-guitarpro\out\rse\xml-models-summary.txt`。
