use std::{ffi::{c_char, c_void, CString}, path::PathBuf, ptr::NonNull};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub preset: usize,
    pub path: Option<PathBuf>,
    pub low: f32,
    pub high: f32,
    pub mix: f32,
    pub invert: bool,
    pub db: f32,
    pub eq: [f32; 7],
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true, preset: 0, path: None, low: 80., high: 8500., mix: 100., invert: false, db: 0., eq: [0.; 7] }
    }
}

extern "C" {
    fn cab_create(rate: i32, preset: i32, path: *const c_char) -> *mut c_void;
    fn cab_free(ir: *mut c_void);
    fn cab_reset(ir: *mut c_void);
    fn cab_tail(ir: *mut c_void) -> f64;
    fn cab_process(ir: *mut c_void, l: *mut f32, r: *mut f32, n: i32, low: f32, high: f32, mix: f32, invert: i32);
}

pub struct Cabinet {
    handle: NonNull<c_void>,
    pub settings: Settings,
}

// The lane exclusively owns the C++ instance. All access goes through its mutex.
unsafe impl Send for Cabinet {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_and_reset() {
        for rate in [44100, 48000, 96000] {
            for preset in 0..3 {
                let mut cab = Cabinet::new(rate, Settings { preset, ..Default::default() }).unwrap();
                let mut left = vec![0.; 4097];
                let mut right = left.clone();
                left[0] = 1.;
                cab.process(&mut left, &mut right);
                assert!(right.iter().all(|&v| v == 0.));
                let gain = |hz: f32| {
                    let mut re = 0.;
                    let mut im = 0.;
                    for (i, x) in left.iter().enumerate() {
                        let (s, c) = (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin_cos();
                        re += x * c;
                        im += x * s;
                    }
                    f32::hypot(re, im)
                };
                assert!(gain(2000.) > gain(310.) && gain(2000.) > gain(10000.));
                cab.process(&mut left, &mut right);
                cab.reset();
                left.fill(0.);
                cab.process(&mut left, &mut right);
                assert!(left.iter().all(|&v| v == 0.));
                cab.settings.enabled = false;
                left[1] = 0.25;
                cab.process(&mut left, &mut right);
                assert_eq!(left[1], 0.25);
            }
        }
    }

    #[test]
    fn builtin_presets_retain_presence_and_air() {
        for preset in 0..3 {
            let mut cab = Cabinet::new(48000, Settings {
                preset, low: 20., high: 20000., mix: 100., ..Default::default()
            }).unwrap();
            let mut left = vec![0.; 4096];
            let mut right = left.clone();
            left[0] = 1.;
            cab.process(&mut left, &mut right);
            let gain = |hz: f32| -> f64 {
                let (mut re, mut im) = (0., 0.);
                for (i, &x) in left.iter().enumerate() {
                    let a = 2. * std::f32::consts::PI * hz * i as f32 / 48000.;
                    re += x * a.cos();
                    im += x * a.sin();
                }
                f64::from(re).hypot(f64::from(im))
            };
            let db = |hz: f32| 20.0 * (gain(hz) / gain(1000.)).log10();
            let presence = db(6000.);
            let air = db(10000.);
            assert!(presence > -8.0, "preset {preset} loses its 6 kHz bite: {presence:.1} dB");
            assert!(air > -20.0, "preset {preset} loses too much 10 kHz air: {air:.1} dB");
        }
    }

    #[test]
    fn load_wav_and_resample() {
        let path = std::env::temp_dir().join(format!("箱体-{}.wav", std::process::id()));
        let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(44100u32.to_le_bytes());
        wav.extend(88200u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0data\x04\0\0\0\0\x40\0\0");
        std::fs::write(&path, wav).unwrap();
        let settings = Settings { path: Some(path.clone()), low: 20., high: 20000., ..Default::default() };
        let mut cab = Cabinet::new(48000, settings.clone()).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(Cabinet::new(48000, settings).is_err());
        let mut left = [0.; 256];
        let mut right = left;
        left[0] = 1.;
        cab.process(&mut left, &mut right);
        assert!((left[0] - 0.5).abs() < 1e-5);
    }
}
impl Drop for Cabinet {
    fn drop(&mut self) { unsafe { cab_free(self.handle.as_ptr()) } }
}

impl Cabinet {
    pub fn new(rate: u32, settings: Settings) -> Result<Self, String> {
        let path = settings.path.as_ref().map(|p| CString::new(p.to_string_lossy().as_bytes()))
            .transpose().map_err(|_| "IR 文件路径无效")?;
        let handle = unsafe { cab_create(rate as i32, settings.preset as i32,
            path.as_ref().map_or(std::ptr::null(), |s| s.as_ptr())) };
        let handle = NonNull::new(handle).ok_or("无法加载箱体，请检查 WAV 文件及其声道格式")?;
        Ok(Self { handle, settings })
    }

    pub fn reset(&mut self) { unsafe { cab_reset(self.handle.as_ptr()) } }
    pub fn tail(&self) -> f32 {
        if self.settings.enabled { unsafe { cab_tail(self.handle.as_ptr()) as f32 } } else { 0. }
    }
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let s = &self.settings;
        if !s.enabled { return; }
        assert_eq!(left.len(), right.len());
        unsafe {
            cab_process(self.handle.as_ptr(), left.as_mut_ptr(), right.as_mut_ptr(), left.len() as i32,
                s.low, s.high, s.mix / 100., s.invert as i32);
        }
        let gain = 10f32.powf(s.db.clamp(-24., 12.) / 20.);
        for x in left.iter_mut().chain(right) { *x *= gain; }
    }
}
