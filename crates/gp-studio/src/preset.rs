use crate::{preferences::{PedalSettings,TrackPedals}, cabinet::Settings, GpStudio};
use anyhow::{ensure, Context, Result};
use std::{fs, io::Read, path::{Path,PathBuf}};

const MAX_WAV: usize = 128 * 1024 * 1024;
const MAX_HEADER: usize = 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
struct Tone {
    #[serde(default)]
    geoff: bool,
    order: Vec<String>,
    slots: Vec<PedalSettings>,
    cabinet: Settings,
    gain_db: f32,
    release_ms: f32,
    wav_len: usize,
}

pub struct Import {
    name: String,
    tone: Tone,
    wav: Vec<u8>,
    target: usize,
    global: bool,
    error: Option<String>,
}

pub fn is_preset(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gpfx"))
}

fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    fs::File::open(path)?.take(limit as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "文件过大");
    Ok(data)
}

impl Tone {
    fn check(&self, wav: &[u8]) -> Result<()> {
        ensure!(self.order.len() == self.slots.len() && self.order.len() <= 128, "效果链长度无效");
        ensure!(self.slots.iter().all(|s| (1..=32).contains(&s.controls.len()) &&
            s.controls.iter().all(|v| (0.0..=1.0).contains(v))), "旋钮参数无效");
        let c = &self.cabinet;
        ensure!(c.path.is_none() && c.preset <= 2 && (20.0..=500.0).contains(&c.low)
            && (1500.0..=20000.0).contains(&c.high) && (0.0..=100.0).contains(&c.mix)
            && (-24.0..=12.0).contains(&c.db), "箱体参数无效");
        ensure!((-12.0..=12.0).contains(&self.gain_db) && (0.0..=400.0).contains(&self.release_ms), "音源参数无效");
        ensure!(self.wav_len == wav.len() && wav.len() <= MAX_WAV &&
            (wav.is_empty() || (wav.starts_with(b"RIFF") && wav.get(8..12)==Some(b"WAVE"))), "箱体 IR 数据不完整");
        Ok(())
    }

    fn encode(&self, wav: &[u8]) -> Result<Vec<u8>> {
        self.check(wav)?;
        let json = serde_json::to_vec(self)?;
        ensure!(json.len() <= MAX_HEADER, "预设参数过多");
        let mut bytes = b"GPFX01".to_vec();
        bytes.extend((json.len() as u32).to_le_bytes());
        bytes.extend(json);
        bytes.extend(wav);
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<(Self,&[u8])> {
        ensure!(bytes.starts_with(b"GPFX01") && bytes.len() >= 10, "不支持的预设格式或版本");
        let n = u32::from_le_bytes(bytes[6..10].try_into()?) as usize;
        ensure!(n <= MAX_HEADER && bytes.len() >= 10+n, "预设数据不完整");
        let (header,wav) = bytes[10..].split_at(n);
        let tone: Tone = serde_json::from_slice(header)?;
        tone.check(wav)?;
        Ok((tone,wav))
    }
}

fn cache_ir(wav: &[u8]) -> Result<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let dir = crate::preferences::preferences_file().context("无法定位配置目录")?
        .parent().unwrap().join("IR");
    fs::create_dir_all(&dir)?;
    let mut hash = DefaultHasher::new();
    wav.hash(&mut hash);
    let path = dir.join(format!("{:016x}.wav",hash.finish()));
    if path.exists() {
        ensure!(read_limited(&path, MAX_WAV)? == wav,"IR 缓存文件不匹配");
    } else {
        use std::io::Write;
        fs::File::create_new(&path)?.write_all(wav)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Tone {
        Tone {
            geoff: true,
            order: vec!["Drive".into(), "Drive".into()],
            slots: vec![
                PedalSettings { enabled:true, controls: vec![0.2,0.4] },
                PedalSettings { enabled:false, controls: vec![0.8,0.7] },
            ],
            cabinet: Settings { preset: 2, invert:true, ..Default::default() },
            gain_db: 3.5, release_ms: 80., wav_len:0,
        }
    }

    #[test]
    fn portable_preset_preserves_duplicate_slots_and_ir() {
        let mut tone = sample();
        let wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x04\0\0\0\0\x40\0\0";
        tone.wav_len = wav.len();
        let bytes = tone.encode(wav).unwrap();
        let (decoded, ir) = Tone::decode(&bytes).unwrap();
        assert_eq!(decoded.slots, tone.slots);
        assert!(decoded.geoff);
        assert_eq!(decoded.order, tone.order);
        assert_eq!(decoded.cabinet, tone.cabinet);
        assert_eq!(decoded.gain_db, tone.gain_db);
        assert_eq!(decoded.release_ms, tone.release_ms);
        assert_eq!(ir, wav);
        assert!(Tone::decode(&bytes[..bytes.len()-1]).is_err());
    }

    #[test]
    fn reject_invalid_state() {
        let mut tone = sample();
        let mut bytes = tone.encode(&[]).unwrap();
        assert!(Tone::decode(&bytes).is_ok());
        bytes[5] = b'2';
        assert!(Tone::decode(&bytes).is_err());
        tone.cabinet.path = Some("untrusted.wav".into());
        assert!(tone.encode(&[]).is_err());
        tone.cabinet.path = None;
        tone.slots[0].controls[0] = 1.1;
        assert!(tone.encode(&[]).is_err());
        assert!(is_preset(Path::new("音色.GPFX")));
    }
}

impl GpStudio {
    pub fn preset_window(&mut self, ctx: &egui::Context) {
        let Some(mut import) = self.preset_import.take() else { return };
        let mut open = true;
        let mut apply = false;
        let mut pick = false;
        let mut cancel = false;
        let tone = &import.tone;
        let mut targets: Vec<_> = self.mix.iter().enumerate()
            .filter(|(i, _)| self.audio.lane_exists(*i))
            .map(|(i,t)| (i,format!("{:02}  {}", i+1,t.name))).collect();
        if self.audio.lane_exists(crate::audio::LIVE_BOARD) {
            targets.push((crate::audio::LIVE_BOARD, "LINE-IN 自定义".into()));
        }
        if !targets.iter().any(|(i,_)| *i == import.target) {
            import.target = targets.first().map_or(0,|t| t.0);
        }
        egui::Window::new("导入音色预设").open(&mut open).collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER,[0.,0.]).show(ctx,|ui| {
            ui.set_width(410.);
            ui.heading(&import.name);
            ui.label(if tone.geoff { "Geoff's Guitar DI" } else { "SONFORM Facet" });
            ui.label(format!("{} 个单块 · 箱体{}", tone.order.len(),
                if !tone.cabinet.enabled { "旁通" } else if import.wav.is_empty() { "开启" } else { "自定义 IR" }));
            egui::ScrollArea::vertical().max_height(100.).show(ui,|ui| {
                ui.label(tone.order.join("  →  "));
            });
            ui.separator();
            if !targets.is_empty() {
                egui::ComboBox::from_label("应用目标").selected_text(targets.iter()
                    .find(|t| t.0==import.target).unwrap().1.clone()).show_ui(ui,|ui| {
                    for (i,name) in &targets { ui.selectable_value(&mut import.target,*i,name); }
                });
            } else { ui.label("当前没有可用的电吉他轨"); }
            if import.target != crate::audio::LIVE_BOARD {
                ui.checkbox(&mut import.global,format!("应用全局增益 {:+.1} dB 和释放时间 {:.0} ms",tone.gain_db,tone.release_ms));
                if !self.prefs.app.facet_enabled { ui.label("应用时将启用 Facet 拟真音源"); }
            }
            if let Some(err) = &import.error { ui.colored_label(egui::Color32::LIGHT_RED,err); }
            ui.horizontal(|ui|{
                apply = ui.add_enabled(!targets.is_empty() && self.opening.is_none(),egui::Button::new("应用预设")).clicked();
                pick = ui.button("选择乐谱").clicked();
                cancel = ui.button("取消").clicked();
            });
        });
        if !open || cancel { return; }
        if pick {
            if let Some(path) = rfd::FileDialog::new().add_filter("Guitar Pro", &["gp","gpx","gpif"]).pick_file() {
                self.open_path(ctx, &path);
                import.error = None;
            }
        }
        if apply {
            let lane = import.target;
            let result = (|| -> Result<()> {
                let mut board = TrackPedals {
                    geoff: lane != crate::audio::LIVE_BOARD && tone.geoff,
                    cabinet: tone.cabinet.clone(), order:tone.order.clone(),
                    slots:tone.slots.clone(), ..Default::default()
                };
                if !import.wav.is_empty() { board.cabinet.path = Some(cache_ir(&import.wav)?); }
                self.audio.install_preset(lane,&board).map_err(anyhow::Error::msg)
            })();
            match result {
                Ok(()) => {
                    if lane != crate::audio::LIVE_BOARD {
                        self.prefs.app.facet_enabled=true;
                        self.audio.set_facet_enabled(true);
                    }
                    if lane != crate::audio::LIVE_BOARD && import.global {
                        self.prefs.app.facet_gain_db=tone.gain_db;
                        self.prefs.app.facet_release_ms=tone.release_ms;
                        self.audio.set_facet_params(crate::db_to_linear(tone.gain_db),tone.release_ms);
                    }
                    self.capture_pedal_settings(lane);
                    if lane != crate::audio::LIVE_BOARD { self.shell.reset_mix=true; }
                    self.prefs_dirty_at=Some(std::time::Instant::now());
                    self.fx_track=Some(lane);
                    self.fx_selected_slot=None;
                    self.fx_error=None;
                    return;
                }
                Err(e) => import.error=Some(format!("{e:#}")),
            }
        }
        self.preset_import=Some(import);
    }

    pub fn export_preset(&self, lane: usize, path: &Path) -> Result<()> {
        let mut cabinet = self.audio.cabinet_settings(lane).context("电吉他音轨不可用")?;
        let wav = match cabinet.path.take() {
            Some(p) => {
                let data = read_limited(&p, MAX_WAV).context("无法读取原始箱体 IR")?;
                ensure!(!data.is_empty(),"箱体 IR 为空");
                data
            }
            None => Vec::new(),
        };
        let tone = Tone {
            geoff:self.audio.uses_geoff(lane),
            order: self.audio.pedal_chain_stems(lane),
            slots: self.audio.pedal_slots(lane),
            cabinet, gain_db:self.prefs.app.facet_gain_db,
            release_ms:self.prefs.app.facet_release_ms, wav_len:wav.len(),
        };
        let bytes = tone.encode(&wav)?;
        ensure!(is_preset(path), "请选择 .gpfx 文件名");
        fs::write(path, bytes)?;
        Ok(())
    }

    pub fn open_preset(&mut self, path: &Path, target: usize) {
        let result = read_limited(path, MAX_HEADER+MAX_WAV+10).and_then(|data| {
            let (tone,wav) = Tone::decode(&data)?;
            Ok(Import { tone, wav:wav.to_vec(), name:path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                target, global:false, error:None })
        });
        match result {
            Ok(import) => {
                self.preset_import = Some(import);
                self.fx_track = None;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("打开预设失败：{e:#}")),
        }
    }
}
