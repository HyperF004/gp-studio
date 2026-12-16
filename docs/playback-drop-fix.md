# 连续相同音丢音：根因与修复（2026-12-15）

## 现象

同一轨连续出现相同音高（同音反复、贴边连奏）时，后一个音偶尔甚至经常完全没有声音。`samples/言って.gpx` 的真实统计：Clean Guitar 139 处、Distortion Guitar 1309 处、Electric Bass 388 处、鼓 701 处同音高的上一个音结束时刻正好等于下一个音开始时刻（off 与 on 同刻）。

## 根因

1. **释放错杀新音**：旧调度在 UI 线程按 `Instant` 推进歌曲位置，每次重绘把事件按“从现在起若干秒”入队。音频线程只有在下一次回调才消费队列，UI 墙钟与回调块边界存在最多一个缓冲块的相位抖动。于是前音的 note-off 可能比后音的 note-on 晚几毫秒。
   - SoundFont 路径 RustySynth 的 `note_off(channel,key)` 会结束该 channel+key 的**全部**活动 voice，同样把新音一起释放。
2. **持续音重叠**：Let Ring / 连线 / 同音高重叠时 on2 本来就早于 off1，旧逻辑必然错杀新 voice。
3. **暂停恢复跳音**：旧 `pause()` 清空队列，但恢复时没有回退 `next_note / next_click` 游标；暂停前已经排进 100 ms 预读窗口却未发声的音在恢复时被永久跳过。

## 修复

### 1. 每次起音带唯一身份 `note_id`
- `MidiBatchEvent` 新增 `note_id`；`schedule_audio` 为每个音高事件分配单调递增 id，note-on 与它自己的 note-off 使用同一 id。
- 内置 SoundFont 音源在 `SoundFontSource` 维护 `(channel,key) -> 当前 note_id` 的所有权表：
  - 新起音先对旧 owner 发 note-off（完成抢断），再发新 note-on；
  - note-off 只有 id == 当前 owner 时才转发给 RustySynth，迟到/重复的旧 id 直接忽略；
  - CC120/CC123/clear 清理所有权表。
- 旧的无 id `.midi()` 便捷接口通过匿名 id FIFO 配对，保持测试和外部调用兼容。

### 2. 音频时钟驱动的样本级时间线（去掉墙钟抖动）
- `AudioState` 维护单调 `rendered_frames` 与 epoch 锚点 `epoch_frame`；`AudioEngine::transport_secs()` 返回自上次 `clear()` 以来真实渲染的音频时间。
- 播放位置改为 `pos = epoch_pos + transport_secs() * epoch_speed`；UI 只是观察者，不再用墙钟累加播放位置。所有事件用 `at_secs` 相对同一 epoch 锚点，引擎换算为绝对帧 `epoch_frame + round(at_secs*sr)`，跨 UI 帧、跨回调块严格样本对齐。
- 提前调度窗口从 100 ms 提升到 200 ms，抗 UI 卡顿；迟到事件钳制到当前 `rendered_frames`，保证控制消息（音色/音量）在同刻先于音符生效。
- `restart_audio_epoch()` 统一封装所有清空点：打开乐谱、换轨重载、播放、暂停、定位、变速、循环回绕、播完、切换音源设置；epoch 基准与 `AudioState::clear()` 同步重置。
- `play()` 恢复/从头开始时按当前位置重建 `next_note`、`next_click` 游标，修复暂停恢复丢音。

## 验证

新增回归测试：
- `audio::tests::soundfont_stale_release_of_repeated_pitch_never_kills_the_new_note`
- `audio::tests::soundfont_overlapping_repeated_notes_keep_the_latest_attack_alive`
- `audio::tests::soundfont_back_to_back_identical_notes_each_sound_in_full`
- `audio::tests::timeline_deadlines_are_sample_accurate_and_shared_across_batches`
- `audio::tests::rse_audio_path_masks_stale_release_of_repeated_pitch`
- `score::tests::real_score_repeated_pitches_touch_exactly_at_note_boundaries`

结果：
- `cargo test -p gp-studio --offline`：56 passed、2 ignored（离线校准 harness）、0 failed，0 warnings。
- `tests/smoke.rs`：2 passed。
- `cargo test --workspace --offline`：全 workspace 通过。
- release：`target/release/gp-studio.exe` 已部署到 `dist/GPStudio/GPStudio.exe`，SHA-256 `25EAEE4B44611264A6986B120DCA3EECFD98F5FE285442155E100CA80BE7DBC4`（构建时含主程序源码；之后的改动仅在 `#[cfg(test)]` 测试中）。


## 2026-12-16 跟进：Voice 轨掉音与吉他死音

### 1. Voice 轨真正缺音：GPX 省略 C 音的 Tone 属性
- 吉他 Pro 的 GPX Voice 音高写成 `Tone + Octave`，但 C 类音会省略整个 `<Property name="Tone">`，只保留 `<Octave>` 与顶层 `<Accidental>`。旧解析要求 Tone、Octave 同时存在，导致这些音返回 `None` 并在生成音频事件时被静默跳过（界面仍能按小节线看到符头，听感就是随机丢音）。
- 真实样本 `samples/言って.gpx` 有 5 个这样的原始音符定义：C5（Octave 5 + Natural）、C6（Octave 6 + Natural）、C#5 连音的 origin/destination（Octave 5 + Sharp）、C#4（Octave 4 + Sharp）。它们随反复段落展开后影响 80 个演出事件，Voice 由 290 个可解析事件恢复为 370 个；C#5 两半合并为一个延音。
- 修复位于 `gp-render/src/model.rs::note_from`：Octave 存在而 Tone 缺失时默认音级 0（C），再按顶层 `<Accidental>` 调整（Natural=0、Sharp=1、Flat=-1 mod 12）；显式 Tone 已是半音音级，不再二次加变音。渲染和音频共用归一化后的模型，因此符头音高同时恢复正确。

### 2. 播放调度加固（防御性）
- 每次 epoch 开始后一次性把剩余整曲事件交给音频线程的绝对帧时钟；迟到的短音保留未来释音并发出剩余尾音，完全过期的 on/off 整对丢弃，绝不压成零长度。

### 3. 吉他死音 / 闷音不再静音
- `Muted`、死音（x 符头）不再 `continue` 跳过，而是生成短促阻尼拨弦事件，通过保留的 MIDI 通道 16（索引 15）使用 GM 28 Muted Guitar 发声，力度随音轨音量缩放。普通幽灵音仍保留真实音高与 0.32 轻力度。

## 2026-12-16 后续：小节省略（simile）与斜线记谱（Slashed）

### 1. 重复记号小节没有可播放音符
- Guitar Pro 的 `<SimileMark>` 用空 voices 表示“重复前一小节/前两小节”，并非休止。旧播放路径只读取本小节 voices，所以整小节静音。
- `gp-render::model::ScoreModel::performed_bar(mb, slot)` 现按参考语义递归解析：`Simple` 取前一小节；`FirstOfDouble`/`SecondOfDouble` 取前两小节，支持连续的 `%` 和两小节重复互相引用；带防循环上限。
- 音频事件生成统一使用解析后的源小节，保留原节奏、音高、连音与技法。真实谱例《Hana to Mizuame, Saishuu Densha》Guitar3 第 82、83 小节现分别重复第 81 小节的完整 riff。

### 2. 斜线节奏记谱 `<Slashed/>` 未按原谱显示
- GPIF 在 slash 记谱的 Beat 上写 `<Slashed/>`，但真实的弦号/品位/延音/和弦音仍保存在 `<Notes>` 中：斜线只是省略符头，不能丢掉这些可发声音符，也不能把它当成休止。
- `BeatModel.slashed` 现从 GPIF 读取。TAB/五线谱渲染为一条斜线槽加上原有的符干、符梁、附点，并保留隐藏的真实音高锚点供播放/时间线使用；有延音目标的斜线拍沿用参考查看器的规则显示普通音符。真实谱例《転がる岩、君に朝が降る》Guitar2 第 41 小节的 8 个斜线和弦仍产生 8 个完整和弦事件。
- 小节线重复符号也直接绘出 `%`（Simple）与双斜线（SecondOfDouble），不再把空小节画成整小节休止符。

## 2026-12-16 追加：自动扫弦与切分符梁

### 自动扫弦
- 工具栏新增“自动扫弦”开关，默认开启，仅作用于 GM 吉他音色（program 24–31）；鼓、键盘、贝斯、人声等轨道保持原样。
- 同一时刻的多音吉他和弦按音高排序：下扫从低音弦到高音弦，上扫反向；`交替` 模式按该轨道的和弦攻击序号 D-U-D-U 交替，暂停/定位后仍按全曲序号保持同一方向。
- 相邻弦默认错开 12 ms（可选 8/12/18/25 ms），随播放速度同比缩放；过短和弦的扫弦跨度封顶为音符时值的 45%，避免吞掉下一个节奏。首弦力度 1.0，后续弦线性递减至约 0.86；每个音的 Note On/Off 同时平移，保留完整时值、独立 note_id、推弯曲线同步偏移。死音不参与有音高的扫弦序列。
- 切换开关/方向/间隔会在当前位置重建 epoch 并重新排程；MIDI 文件本身无需也不包含所谓“自动扫弦指令”，由宿主生成错峰事件。

### 切分节奏的局部符梁
- `draw_beams` 改为逐层计算符梁：只有真正需要该层的连续音符才共享横梁。`十六分–八分–十六分`（16th–8th–16th）现为一条贯穿三音的 PRIMARY 符梁，第二层只给首尾十六分音符画朝向组内的短局部梁（stub），中间八分音符的符干只到第一层；不再把第二层横贯全组而误读为等长短音/三连音。
- 符干延长也按每个音符自己的符梁层数处理，包括混合时值组中的内部音符；新增结构断言覆盖局部梁数量、位置、长度及中间八分音符不延伸到第二层。
