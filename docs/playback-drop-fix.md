# 连续相同音丢音：根因与修复（2026-12-15）

## 现象

同一轨连续出现相同音高（同音反复、贴边连奏）时，后一个音偶尔甚至经常完全没有声音。`samples/言って.gpx` 的真实统计：Clean Guitar 139 处、Distortion Guitar 1309 处、Electric Bass 388 处、鼓 701 处同音高的上一个音结束时刻正好等于下一个音开始时刻（off 与 on 同刻）。

## 根因

1. **释放错杀新音**：旧调度在 UI 线程按 `Instant` 推进歌曲位置，每次重绘把事件按“从现在起若干秒”入队。音频线程只有在下一次回调才消费队列，UI 墙钟与回调块边界存在最多一个缓冲块的相位抖动。于是前音的 note-off 可能比后音的 note-on 晚几毫秒。
   - RSE 引擎 `RseEngine::note_off` 从后往前找同音高 voice，直接 release **最新** 的那个——正好是刚开始的新音；旧 `Voice` 保留 8 ms 后淡出，新音消失。
   - SoundFont 路径 RustySynth 的 `note_off(channel,key)` 会结束该 channel+key 的**全部**活动 voice，同样把新音一起释放。
2. **持续音重叠**：Let Ring / 连线 / 同音高重叠时 on2 本来就早于 off1，旧逻辑必然错杀新 voice。
3. **暂停恢复跳音**：旧 `pause()` 清空队列，但恢复时没有回退 `next_note / next_click` 游标；暂停前已经排进 100 ms 预读窗口却未发声的音在恢复时被永久跳过。

## 修复

### 1. 每次起音带唯一身份 `note_id`
- `MidiBatchEvent` 新增 `note_id`；`schedule_audio` 为每个音高事件分配单调递增 id，note-on 与它自己的 note-off 使用同一 id。
- `RseEngine::midi_with_id`：voice 带 id；note-off 只释放 id 匹配且 channel/pitch 相同的 voice。旧音的迟到 note-off 找不到已替换的语音，不会影响新音。
- RSE `note_on` 同 channel+同 pitch 再次起音时先把仍在响的旧 voice 进入 release（重新拨弦替代旧振动），不叠加过响，也不依赖旧 off 的顺序。
- SoundFont 路径在 `AudioState` 维护 `sf_notes: (channel,key) -> 当前 note_id` 的所有权表：
  - 新起音先对旧 owner 发 note-off（完成抢断），再发新 note-on；
  - note-off 只有 id == 当前 owner 时才转发给 RustySynth，迟到/重复的旧 id 直接忽略；
  - CC120/CC123/clear 清理所有权表。
- 旧的无 id `.midi()` 便捷接口通过匿名 id FIFO 配对，保持测试和外部调用兼容。

### 2. 音频时钟驱动的样本级时间线（去掉墙钟抖动）
- `AudioState` 维护单调 `rendered_frames` 与 epoch 锚点 `epoch_frame`；`AudioEngine::transport_secs()` 返回自上次 `clear()` 以来真实渲染的音频时间。
- 播放位置改为 `pos = epoch_pos + transport_secs() * epoch_speed`；UI 只是观察者，不再用墙钟累加播放位置。所有事件用 `at_secs` 相对同一 epoch 锚点，引擎换算为绝对帧 `epoch_frame + round(at_secs*sr)`，跨 UI 帧、跨回调块严格样本对齐。
- 提前调度窗口从 100 ms 提升到 200 ms，抗 UI 卡顿；迟到事件钳制到当前 `rendered_frames`，保证控制消息（音色/音量）在同刻先于音符生效。
- `restart_audio_epoch()` 统一封装所有清空点：打开乐谱、换轨重载、播放、暂停、定位、变速、循环回绕、播完、切换 RSE/音源预设；epoch 基准与 `AudioState::clear()` 同步重置。
- `play()` 恢复/从头开始时按当前位置重建 `next_note`、`next_click` 游标，修复暂停恢复丢音。

## 验证

新增回归测试：
- `audio::tests::soundfont_stale_release_of_repeated_pitch_never_kills_the_new_note`
- `audio::tests::soundfont_overlapping_repeated_notes_keep_the_latest_attack_alive`
- `audio::tests::soundfont_back_to_back_identical_notes_each_sound_in_full`
- `audio::tests::timeline_deadlines_are_sample_accurate_and_shared_across_batches`
- `audio::tests::real_score_consecutive_identical_e5_notes_each_have_audible_energy`：真实《言って》Clean Guitar 连续三个 E5（3.0 / 3.1667 / 3.3333 s）每格都渲染出独立攻击，RMS 均为 `0.013404`。
- `audio::tests::rse_audio_path_masks_stale_release_of_repeated_pitch`
- `rse_engine::tests::stale_release_of_a_repeated_pitch_keeps_the_new_attack_sounding`
- `rse_engine::tests::touching_repeated_notes_each_get_an_audible_life`
- `score::tests::real_score_repeated_pitches_touch_exactly_at_note_boundaries`

结果：
- `cargo test -p gp-studio --offline`：56 passed、2 ignored（离线校准 harness）、0 failed，0 warnings。
- `tests/smoke.rs`：2 passed。
- `cargo test --workspace --offline`：全 workspace 通过。
- release：`target/release/gp-studio.exe` 已部署到 `dist/GPStudio/GPStudio.exe`，SHA-256 `25EAEE4B44611264A6986B120DCA3EECFD98F5FE285442155E100CA80BE7DBC4`（构建时含主程序源码；之后的改动仅在 `#[cfg(test)]` 测试中）。
