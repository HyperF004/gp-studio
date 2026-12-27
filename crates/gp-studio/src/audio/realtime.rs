use super::*;
use std::sync::atomic::AtomicU32;
use std::time::Instant;

// Single-value controls are sampled once per audio block. UI writes must never
// take AudioState and force an otherwise healthy callback to output silence.
pub(super) struct Realtime {
    pub volume: AtomicU32,
    pub auto_mix: AtomicBool,
    pub amount: AtomicU32,
    pub stats: Stats,
}

impl Default for Realtime {
    fn default() -> Self {
        Self {
            volume: AtomicU32::new(1f32.to_bits()),
            auto_mix: AtomicBool::new(false),
            amount: AtomicU32::new(1f32.to_bits()),
            stats: Stats::default(),
        }
    }
}

#[derive(Default)]
pub(super) struct Stats {
    blocks: AtomicU64,
    last_us: AtomicU64,
    budget_us: AtomicU64,
    peak_us: AtomicU64,
    overruns: AtomicU64,
    state_misses: AtomicU64,
    pub lane_misses: AtomicU64,
    pub overflows: AtomicU64,
}

impl Stats {
    fn record(&self, elapsed_ns: u64, frames: usize, rate: u32) {
        if frames == 0 || rate == 0 { return; }
        let budget = frames as u64 * 1_000_000_000 / rate as u64;
        self.blocks.fetch_add(1, Ordering::Relaxed);
        self.last_us.store(elapsed_ns / 1000, Ordering::Relaxed);
        self.peak_us.fetch_max(elapsed_ns / 1000, Ordering::Relaxed);
        self.budget_us.store(budget / 1000, Ordering::Relaxed);
        if elapsed_ns > budget {
            self.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn reset(&self) {
        for counter in [&self.blocks, &self.peak_us, &self.overruns, &self.state_misses,
                        &self.lane_misses, &self.overflows] {
            counter.store(0, Ordering::Relaxed);
        }
    }
}

impl AudioEngine {
    pub fn performance_report(&self) -> String {
        let s = &self.rt.stats;
        let read = |v: &AtomicU64| v.load(Ordering::Relaxed);
        let ms = |v: &AtomicU64| read(v) as f64 / 1000.;
        format!("输出渲染 {:.2} / {:.2} ms    峰值 {:.2} ms\n回调 {} 次    超时 {} 次    全局锁静音 {} 块\n音轨锁冲突 {} 次    事件积压溢出 {} 次",
            ms(&s.last_us), ms(&s.budget_us), ms(&s.peak_us), read(&s.blocks),
            read(&s.overruns), read(&s.state_misses), read(&s.lane_misses), read(&s.overflows))
    }

    pub fn reset_performance(&self) { self.rt.stats.reset(); }
}

// Shared by CPAL and ASIO. Measures the renderer, excluding driver latency.
pub(super) fn render<T: SizedSample + FromSample<f32>>(
    state: &Mutex<AudioState>, rt: &Realtime, data: &mut [T], channels: usize, rate: u32,
) {
    let start = Instant::now();
    match state.try_lock() {
        Ok(mut audio) => audio.fill(data, channels),
        Err(_) => {
            rt.stats.state_misses.fetch_add(1, Ordering::Relaxed);
            for sample in data.iter_mut() { *sample = T::from_sample(0.0); }
        }
    }
    rt.stats.record(start.elapsed().as_nanos() as u64, data.len() / channels, rate);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_follow_device_blocks_and_reset() {
        let stats = Stats::default();
        stats.record(1_000_000, 48, 48_000);
        stats.record(2_000_001, 96, 48_000);
        stats.record(500_000, 441, 44_100);
        assert_eq!(stats.overruns.load(Ordering::Relaxed), 1);
        assert_eq!(stats.budget_us.load(Ordering::Relaxed), 10_000);
        assert_eq!(stats.peak_us.load(Ordering::Relaxed), 2000);
        stats.reset();
        assert_eq!(stats.overruns.load(Ordering::Relaxed), 0);
        assert_eq!(stats.peak_us.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn busy_state_is_counted_without_waiting() {
        let state = Mutex::new(AudioState::empty());
        let guard = state.lock().unwrap();
        let rt = guard.rt.clone();
        let mut out = [1f32; 256];
        render(&state, &rt, &mut out, 2, 48_000);
        assert_eq!(out, [0.; 256]);
        assert_eq!(rt.stats.state_misses.load(Ordering::Relaxed), 1);
        drop(guard);
        render(&state, &rt, &mut out, 2, 48_000);
        assert_eq!(rt.stats.blocks.load(Ordering::Relaxed), 2);
        assert_eq!(rt.stats.state_misses.load(Ordering::Relaxed), 1);
    }
}
