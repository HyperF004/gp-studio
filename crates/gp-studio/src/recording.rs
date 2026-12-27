//! Mono LINE-IN capture. A worker streams full blocks. Stop drains it and finalizes the tail.
//! The input callback sends fixed-size, preallocated blocks without waiting.
use crate::linein::LineInShared;
use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
};

const BLOCK: usize = 1024;
const HEADER: u32 = 58;
const MAX_FRAMES: u32 = (u32::MAX - HEADER) / 4;

pub(crate) struct Tap {
    sender: SyncSender<[f32; BLOCK]>,
    samples: [f32; BLOCK],
    frames: u32,
    pub fault: Option<&'static str>,
}

impl Tap {
    pub fn push(&mut self, sample: f32) {
        if self.fault.is_some() {
            return;
        }
        if self.frames == MAX_FRAMES {
            self.fault = Some("达到 WAV 文件大小上限");
            return;
        }
        self.samples[self.frames as usize % BLOCK] = sample;
        self.frames += 1;
        if self.frames as usize % BLOCK == 0 && self.sender.try_send(self.samples).is_err() {
            self.fault = Some("录音写入跟不上，已停止采集");
        }
    }
}

// IEEE float WAV has a WAVEFORMATEX extension and a fact chunk.
fn header(file: &mut File, rate: u32, frames: u32) -> io::Result<()> {
    let bytes = frames * 4;
    file.rewind()?;
    file.write_all(b"RIFF")?;
    file.write_all(&(HEADER - 8 + bytes).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&18u32.to_le_bytes())?;
    file.write_all(&3u16.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&rate.to_le_bytes())?;
    file.write_all(&(rate * 4).to_le_bytes())?;
    file.write_all(&4u16.to_le_bytes())?;
    file.write_all(&32u16.to_le_bytes())?;
    file.write_all(&0u16.to_le_bytes())?;
    file.write_all(b"fact")?;
    file.write_all(&4u32.to_le_bytes())?;
    file.write_all(&frames.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&bytes.to_le_bytes())?;
    Ok(())
}

struct Take {
    shared: Arc<Mutex<LineInShared>>,
    worker: JoinHandle<io::Result<(File, u32)>>,
    path: PathBuf,
    rate: u32,
}

#[derive(Default)]
pub struct Recorder {
    take: Option<Take>,
    pub seconds: u32,
    pub message: String,
    pub failed: bool,
}

impl Recorder {
    pub fn active(&self) -> bool {
        self.take.is_some()
    }

    pub fn start(&mut self, shared: Arc<Mutex<LineInShared>>, path: PathBuf) -> io::Result<()> {
        if self.active() {
            return Err(io::Error::other("正在录音"));
        }
        let rate = {
            let input = shared.lock().unwrap();
            if input.recording.is_some() || input.stream_error().is_some() {
                return Err(io::Error::other("当前输入不可录制"));
            }
            input.input_rate()
        };
        let mut file = File::create_new(&path)?;
        header(&mut file, rate, 0)?;
        let (sender, receiver) = mpsc::sync_channel::<[f32; BLOCK]>(128);
        let worker = thread::Builder::new()
            .name("line-in-wav".into())
            .spawn(move || {
                let mut frames = 0u32;
                let mut bytes = [0u8; BLOCK * 4];
                for block in receiver {
                    for (dst, x) in bytes.chunks_exact_mut(4).zip(block) {
                        dst.copy_from_slice(&x.to_le_bytes());
                    }
                    if let Err(err) = file.write_all(&bytes) {
                        let _ = header(&mut file, rate, frames);
                        return Err(err);
                    }
                    frames += BLOCK as u32;
                    // Keep long takes readable up to the last checkpoint on an unexpected exit.
                    if frames % (BLOCK as u32 * 128) == 0 {
                        header(&mut file, rate, frames)?;
                        file.seek(SeekFrom::End(0))?;
                    }
                }
                Ok((file, frames))
            })?;
        let mut input = shared.lock().unwrap();
        if input.input_rate() != rate || input.stream_error().is_some() || input.recording.is_some()
        {
            drop(input);
            drop(sender);
            let _ = worker.join();
            return Err(io::Error::other("输入状态已变化，请重新开始录音"));
        }
        input.recording = Some(Tap {
            sender,
            samples: [0.; BLOCK],
            frames: 0,
            fault: None,
        });
        drop(input);
        self.seconds = 0;
        self.message = path.display().to_string();
        self.failed = false;
        self.take = Some(Take {
            shared,
            worker,
            path,
            rate,
        });
        Ok(())
    }

    pub fn poll(&mut self) {
        let Some(take) = &self.take else { return };
        let stop = {
            let Ok(shared) = take.shared.try_lock() else {
                return;
            };
            if let Some(tap) = &shared.recording {
                self.seconds = tap.frames / take.rate;
                tap.fault.is_some() || take.worker.is_finished()
            } else {
                true
            }
        };
        if stop {
            self.stop();
        }
    }

    pub fn stop(&mut self) {
        let Some(take) = self.take.take() else { return };
        let path = take.path.display().to_string();
        let rate = take.rate;
        match take.finish() {
            Ok(n) => {
                self.seconds = n / rate;
                self.message = format!("已保存 · {:.1} 秒 · {path}", n as f64 / rate as f64);
                self.failed = false;
            }
            Err(e) => {
                self.message = format!("录音未完整保存 · {e} · {path}");
                self.failed = true;
            }
        }
    }
}

impl Take {
    fn finish(self) -> io::Result<u32> {
        // Detach under the input lock, then drain the queue outside it.
        let tap = self
            .shared
            .lock()
            .unwrap()
            .recording
            .take()
            .ok_or_else(|| io::Error::other("录音已中断"))?;
        drop(tap.sender);
        let (mut file, mut frames) = self
            .worker
            .join()
            .map_err(|_| io::Error::other("写入线程异常"))??;
        let tail = tap.frames as usize % BLOCK;
        let mut bytes = [0u8; BLOCK * 4];
        for (dst, sample) in bytes.chunks_exact_mut(4).zip(&tap.samples[..tail]) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }
        let result = file.write_all(&bytes[..tail * 4]);
        if result.is_ok() {
            frames += tail as u32;
        }
        header(&mut file, self.rate, frames)?;
        result?;
        file.sync_all()?;
        if let Some(reason) = tap.fault {
            return Err(io::Error::other(reason));
        }
        if frames == 0 {
            return Err(io::Error::other("未收到输入信号"));
        }
        Ok(frames)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tag: &str) -> (Arc<Mutex<LineInShared>>, PathBuf, Recorder) {
        let mut input = LineInShared::new(48000);
        input.prepare_input(44100);
        input.set_monitor(false);
        input.set_input_gain(2.0);
        input.set_gate(true, -12.0);
        let path = std::env::temp_dir().join(format!(
            "gp-rec-{tag}-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shared = Arc::new(Mutex::new(input));
        let mut recorder = Recorder::default();
        recorder.start(shared.clone(), path.clone()).unwrap();
        (shared, path, recorder)
    }

    fn read(path: &PathBuf, count: usize) -> Vec<f32> {
        let wav = std::fs::read(path).unwrap();
        let u32_at = |i| u32::from_le_bytes(wav[i..i + 4].try_into().unwrap());
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(u32_at(4) as usize, wav.len() - 8);
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(16), 18);
        assert_eq!(&wav[20..24], &[3, 0, 1, 0]);
        assert_eq!(u32_at(24), 44100);
        assert_eq!(&wav[38..42], b"fact");
        assert_eq!(u32_at(46) as usize, count);
        assert_eq!(&wav[50..54], b"data");
        assert_eq!(u32_at(54) as usize, count * 4);
        assert_eq!(wav.len(), 58 + count * 4);
        wav[58..]
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn native_clock_pre_gate_and_partial_block_are_exact() {
        let (shared, path, mut rec) = setup("tail");
        let mut input = shared.lock().unwrap();
        for i in 0..44117 {
            input.process_input_mono(if i % 2 == 0 { 0.001 } else { -0.75 });
        }
        drop(input);
        rec.poll();
        assert_eq!(rec.seconds, 1);
        rec.stop();
        assert!(!rec.failed, "{}", rec.message);
        let data = read(&path, 44117);
        for (i, x) in data.iter().enumerate() {
            assert_eq!(*x, if i % 2 == 0 { 0.002 } else { -1.5 });
        }
        assert_eq!(
            rec.start(shared, path.clone()).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(read(&path, 44117), data);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn device_reset_salvages_audio_before_rate_change() {
        let (shared, path, mut rec) = setup("device");
        let mut input = shared.lock().unwrap();
        input.process_input_mono(0.125);
        input.prepare_input(96000);
        input.process_input_mono(0.25);
        drop(input);
        rec.poll();
        assert!(rec.failed && !rec.active());
        assert_eq!(read(&path, 1), [0.25]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dropping_the_recorder_finishes_a_complete_block() {
        let (shared, path, rec) = setup("exit");
        for _ in 0..BLOCK {
            shared.lock().unwrap().process_input_mono(0.25);
        }
        drop(rec);
        assert_eq!(read(&path, BLOCK), vec![0.5; BLOCK]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn header_checkpoint_does_not_overwrite_audio() {
        let (shared, path, mut rec) = setup("checkpoint");
        for _ in 0..130 {
            let mut input = shared.lock().unwrap();
            for _ in 0..BLOCK {
                input.process_input_mono(0.125);
            }
            drop(input);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        rec.stop();
        assert!(!rec.failed, "{}", rec.message);
        assert_eq!(read(&path, 130 * BLOCK), vec![0.25; 130 * BLOCK]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn stalled_writer_stops_capture_instead_of_skipping_frames() {
        let (sender, rx) = mpsc::sync_channel(1);
        let mut tap = Tap {
            sender,
            samples: [0.; BLOCK],
            frames: 0,
            fault: None,
        };
        for _ in 0..3 * BLOCK {
            tap.push(0.125);
        }
        assert!(tap.fault.is_some());
        assert_eq!(tap.frames as usize, 2 * BLOCK);
        assert_eq!(rx.try_recv().unwrap(), [0.125; BLOCK]);
    }
}
