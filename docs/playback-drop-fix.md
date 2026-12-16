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
