//! Optional native ASIO capture for LINE-IN.
//!
//! Windows' shared audio stack is convenient, but an ASIO driver talks to the
//! interface's own clock and gives us its native small buffer. This module is
//! loaded only when the user explicitly picks an "ASIO · ..." input: it reads
//! the Steinberg ASIO registry, instantiates the registered COM class through
//! its IASIO vtable, opens one input channel plus silent clock/output buffers,
//! and feeds captured frames into the same LineInShared ring as the cpal path.
//!
//! No SDK runtime is linked or redistributed. The small ABI declarations here
//! are the public ASIO 2 interface layout used by the installed 64-bit drivers.

use std::ffi::{c_char, c_void};
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::core::{GUID, IID_IUnknown};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, KEY_WOW64_64KEY, REG_SZ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WS_POPUP,
};

use crate::linein::LineInShared;

const ASE_OK: i32 = 0;
const ASIO_TIMESTAMP_ENGINE_VERSION: i32 = 2;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
const ERROR_NO_MORE_ITEMS: u32 = 259;

const ASIOST_INT16_LSB: i32 = 16;
const ASIOST_INT24_LSB: i32 = 17;
const ASIOST_INT32_LSB: i32 = 18;
const ASIOST_FLOAT32_LSB: i32 = 19;
const ASIOST_FLOAT64_LSB: i32 = 20;

const K_ASIO_SELECTOR_SUPPORTED: i32 = 1;
const K_ASIO_ENGINE_VERSION: i32 = 2;
const K_ASIO_RESET_REQUEST: i32 = 3;
const K_ASIO_RESYNC_REQUEST: i32 = 5;
const K_ASIO_LATENCIES_CHANGED: i32 = 6;
const K_ASIO_SUPPORTS_TIME_INFO: i32 = 7;

/// One installed ASIO driver, read from HKLM\\SOFTWARE\\ASIO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsioDevice {
    pub name: String,
    class_id: u128,
}

impl AsioDevice {
    pub fn display_name(&self) -> String {
        format!("ASIO · {}", self.name)
    }
}

#[repr(C)]
struct AsioVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    init: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_driver_name: unsafe extern "system" fn(*mut c_void, *mut c_char),
    get_driver_version: unsafe extern "system" fn(*mut c_void) -> i32,
    get_error_message: unsafe extern "system" fn(*mut c_void, *mut c_char),
    start: unsafe extern "system" fn(*mut c_void) -> i32,
    stop: unsafe extern "system" fn(*mut c_void) -> i32,
    get_channels: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_latencies: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_buffer_size: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_sample_rate: unsafe extern "system" fn(*mut c_void, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_clock_sources: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32) -> i32,
    set_clock_source: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    get_sample_position: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
    get_channel_info: unsafe extern "system" fn(*mut c_void, *mut AsioChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(*mut c_void, *mut AsioBufferInfo, i32, i32, *mut AsioCallbacks) -> i32,
    dispose_buffers: unsafe extern "system" fn(*mut c_void) -> i32,
    control_panel: unsafe extern "system" fn(*mut c_void) -> i32,
    future: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
    output_ready: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[repr(C)]
struct AsioObject {
    vtbl: *const AsioVtbl,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AsioBufferInfo {
    is_input: i32,
    channel_num: i32,
    buffers: [*mut c_void; 2],
}

#[repr(C)]
struct AsioChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    channel_group: i32,
    sample_type: i32,
    name: [c_char; 32],
}

/// The callback only forwards its time pointer; the fields are owned by the
/// driver and are deliberately left opaque to us.
#[repr(C)]
struct AsioTime {
    _opaque: [u8; 0],
}

#[repr(C)]
struct AsioCallbacks {
    buffer_switch: unsafe extern "system" fn(i32, i32),
    sample_rate_did_change: unsafe extern "system" fn(f64),
    asio_message: unsafe extern "system" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    buffer_switch_time_info: unsafe extern "system" fn(*mut AsioTime, i32, i32) -> *mut AsioTime,
}

struct ComScope {
    owned: bool,
}

impl ComScope {
    fn enter() -> Result<Self, String> {
        // Native ASIO drivers are generally apartment-threaded in-proc COM
        // servers; this is also what the Steinberg host uses (CoInitialize).
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr == RPC_E_CHANGED_MODE {
            // The UI thread was already initialised with another apartment
            // model. COM is usable there; we simply must not balance it.
            return Ok(Self { owned: false });
        }
        if hr < 0 {
            return Err(format!("初始化 COM 失败（HRESULT 0x{:08X}）", hr as u32));
        }
        Ok(Self { owned: hr == 0 || hr == 1 })
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.owned {
            unsafe { CoUninitialize() };
        }
    }
}

/// Message-only host window. Some interface drivers use the HWND passed to
/// IASIO::init for notifications; giving them a private window avoids touching
/// the real application frame and remains valid for the whole capture lease.
struct HiddenWindow(*mut c_void);

impl HiddenWindow {
    fn new() -> Result<Self, String> {
        let class = widen("STATIC");
        let title = widen("GP Studio ASIO Host");
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if hwnd.is_null() {
            return Err("无法创建 ASIO 私有消息窗口".to_string());
        }
        Ok(Self(hwnd))
    }
}

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

struct RawDriver {
    ptr: *mut c_void,
    vtbl: *const AsioVtbl,
    _com: ComScope,
    window: HiddenWindow,
}

impl RawDriver {
    fn create(class_id: u128) -> Result<Self, String> {
        let com = ComScope::enter()?;
        let guid = GUID::from_u128(class_id);
        let mut ptr: *mut c_void = null_mut();
        // The Steinberg host asks for the registry CLSID as the interface id.
        // Some vendor wrappers only expose IASIO through IID_IUnknown, so keep
        // that as a fallback for registration edge cases.
        let mut hr = unsafe { CoCreateInstance(&guid, null_mut(), CLSCTX_INPROC_SERVER, &guid, &mut ptr) };
        if hr < 0 || ptr.is_null() {
            ptr = null_mut();
            hr = unsafe { CoCreateInstance(&guid, null_mut(), CLSCTX_INPROC_SERVER, &IID_IUnknown, &mut ptr) };
        }
        if hr < 0 || ptr.is_null() {
            return Err(format!("无法创建 ASIO 驱动对象（HRESULT 0x{:08X}）", hr as u32));
        }
        let vtbl = unsafe { (*(ptr as *const AsioObject)).vtbl };
        if vtbl.is_null() {
            return Err("ASIO 驱动返回了空接口表".to_string());
        }
        let window = HiddenWindow::new()?;
        Ok(Self { ptr, vtbl, _com: com, window })
    }

    unsafe fn table(&self) -> &AsioVtbl {
        &*self.vtbl
    }

    fn driver_name(&self) -> String {
        let mut buf = [0 as c_char; 96];
        unsafe { (self.table().get_driver_name)(self.ptr, buf.as_mut_ptr()) };
        c_buffer_to_string(&buf)
    }

    fn error_detail(&self) -> String {
        let mut buf = [0 as c_char; 256];
        unsafe { (self.table().get_error_message)(self.ptr, buf.as_mut_ptr()) };
        c_buffer_to_string(&buf)
    }

    fn fail(&self, stage: &str, code: i32) -> String {
        let detail = self.error_detail();
        let suffix = if detail.is_empty() { String::new() } else { format!("：{detail}") };
        format!("{stage}失败（{}，代码 {code}）{suffix}", asio_error_name(code))
    }
}

impl Drop for RawDriver {
    fn drop(&mut self) {
        unsafe { (self.table().release)(self.ptr) };
    }
}

fn asio_error_name(code: i32) -> &'static str {
    match code {
        -1000 => "ASE_NotPresent",
        -1001 => "ASE_HWMalfunction",
        -1002 => "ASE_InvalidParameter",
        -1003 => "ASE_InvalidMode",
        -1004 => "ASE_SPNotAdvancing",
        -1005 => "ASE_NoClock",
        -1006 => "ASE_NoMemory",
        _ => "ASIO 错误",
    }
}

fn c_buffer_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn widen(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_class_id(text: &str) -> Option<u128> {
    let digits: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if digits.len() != 32 {
        return None;
    }
    u128::from_str_radix(&digits, 16).ok()
}

unsafe fn registry_string(key: HKEY, value: &str) -> Option<String> {
    let name = widen(value);
    let mut kind = 0u32;
    let mut bytes = 0u32;
    let code = RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, null_mut(), &mut bytes);
    if code != 0 || kind != REG_SZ || bytes < 2 {
        return None;
    }
    let mut data = vec![0u16; (bytes as usize + 1) / 2];
    let mut len = bytes;
    let code = RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, data.as_mut_ptr() as *mut u8, &mut len);
    if code != 0 {
        return None;
    }
    let units = data.iter().position(|&v| v == 0).unwrap_or(data.len());
    Some(String::from_utf16_lossy(&data[..units]))
}

/// Enumerate 64-bit ASIO classes registered on this machine. This only reads
/// the registry and never opens, resets or otherwise touches a driver.
pub fn enumerate_devices() -> Vec<AsioDevice> {
    let mut found = Vec::new();
    unsafe {
        let subkey = widen("SOFTWARE\\ASIO");
        let mut root: HKEY = null_mut();
        let code = RegOpenKeyExW(
            windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut root,
        );
        if code != 0 {
            return found;
        }
        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let code = RegEnumKeyExW(
                root,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if code == ERROR_NO_MORE_ITEMS {
                break;
            }
            if code != 0 {
                break;
            }
            index += 1;
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let path = widen(&format!("SOFTWARE\\ASIO\\{name}"));
            let mut child: HKEY = null_mut();
            if RegOpenKeyExW(
                windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                0,
                KEY_READ | KEY_WOW64_64KEY,
                &mut child,
            ) == 0
            {
                let class_id = registry_string(child, "CLSID").as_deref().and_then(parse_class_id);
                RegCloseKey(child);
                if let Some(class_id) = class_id {
                    found.push(AsioDevice { name, class_id });
                }
            }
        }
        RegCloseKey(root);
    }
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    found.dedup_by(|a, b| a.class_id == b.class_id);
    found
}

fn sample_width(sample_type: i32) -> Option<usize> {
    match sample_type {
        0 | 16 => Some(2),
        1 | 17 => Some(3),
        2 | 3 | 8..=11 | 18 | 19 | 24..=27 => Some(4),
        4 | 20 => Some(8),
        _ => None,
    }
}

fn supported_input_type(sample_type: i32) -> bool {
    matches!(
        sample_type,
        ASIOST_INT16_LSB | ASIOST_INT24_LSB | ASIOST_INT32_LSB | ASIOST_FLOAT32_LSB | ASIOST_FLOAT64_LSB
    )
}

fn decode_asio_sample(bytes: &[u8], sample_type: i32) -> f32 {
    match sample_type {
        ASIOST_FLOAT32_LSB if bytes.len() >= 4 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        ASIOST_FLOAT64_LSB if bytes.len() >= 8 => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
        ASIOST_INT32_LSB if bytes.len() >= 4 => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0,
        ASIOST_INT16_LSB if bytes.len() >= 2 => i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32_768.0,
        ASIOST_INT24_LSB if bytes.len() >= 3 => {
            let raw = (bytes[0] as i32) | ((bytes[1] as i32) << 8) | ((bytes[2] as i32) << 16);
            let signed = if raw & 0x0080_0000 != 0 { raw | !0x00ff_ffff } else { raw };
            signed as f32 / 8_388_608.0
        }
        _ => 0.0,
    }
}

unsafe fn encode_asio_sample(dst: *mut u8, sample_type: i32, value: f32) -> bool {
    let value = if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 };
    match sample_type {
        ASIOST_FLOAT32_LSB => { dst.cast::<f32>().write_unaligned(value); true }
        ASIOST_FLOAT64_LSB => { dst.cast::<f64>().write_unaligned(value as f64); true }
        ASIOST_INT32_LSB => { dst.cast::<i32>().write_unaligned((value as f64 * 2_147_483_647.0) as i32); true }
        ASIOST_INT16_LSB => { dst.cast::<i16>().write_unaligned((value * 32_767.0) as i16); true }
        ASIOST_INT24_LSB => {
            let v = (value as f64 * 8_388_607.0) as i32;
            *dst = v as u8;
            *dst.add(1) = (v >> 8) as u8;
            *dst.add(2) = (v >> 16) as u8;
            true
        }
        _ => false,
    }
}

/// Pulls one stereo interleaved f32 block for the ASIO output seat. The
/// callback supplies real-time audio while the native driver owns playback.
pub type AsioRenderer = Arc<dyn Fn(&mut [f32]) + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub struct AsioRuntimeInfo {
    pub driver: String,
    pub hardware_inputs: i32,
    pub hardware_outputs: i32,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    /// Samples reported by ASIOGetLatencies, including the converter/FIFO
    /// delays known to the driver.
    pub input_latency_frames: i32,
    pub output_latency_frames: i32,
}

impl AsioRuntimeInfo {
    /// Approximate time for a captured sample to leave the interface and be
    /// delivered to the host callback. Includes one host buffer plus the
    /// driver-reported input latency.
    pub fn capture_latency_ms(&self) -> f32 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        (self.input_latency_frames.max(0) + self.buffer_frames as i32) as f32 * 1000.0 / self.sample_rate as f32
    }
}

struct CallbackCtx {
    shared: Arc<Mutex<LineInShared>>,
    infos: Vec<AsioBufferInfo>,
    input_count: usize,
    /// Native sample format of each captured input channel, in `infos` order.
    input_types: Vec<i32>,
    output_types: Vec<i32>,
    frames: usize,
    /// Present for the full-duplex application seat; `None` in the hardware
    /// probe/input-only mode keeps spare outputs at digital silence.
    renderer: Option<AsioRenderer>,
    /// Interleaved stereo f32 render buffer, allocated before the driver starts.
    scratch: Vec<f32>,
}

static ACTIVE_CALLBACK: AtomicPtr<CallbackCtx> = AtomicPtr::new(null_mut());

unsafe fn process_asio_buffer(double_buffer_index: i32) {
    let ptr = ACTIVE_CALLBACK.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    let ctx = &mut *ptr;
    let slot = double_buffer_index as usize;
    if slot >= 2 || ctx.frames == 0 {
        return;
    }
    // 1) Capture first: incoming samples enter the shared monitor/DSP ring.
    if ctx.input_count > 0 {
        if let Ok(mut guard) = ctx.shared.lock() {
            for frame in 0..ctx.frames {
                let mut selected = 0.0f32;
                for (channel, info) in ctx.infos[..ctx.input_count].iter().enumerate() {
                    let ty = ctx.input_types[channel];
                    let width = sample_width(ty).unwrap_or(0);
                    let base = info.buffers[slot] as *const u8;
                    if base.is_null() || width == 0 { continue; }
                    let sample = base.add(frame * width);
                    let bytes = std::slice::from_raw_parts(sample, width);
                    let value = decode_asio_sample(bytes, ty);
                    selected = crate::linein::stronger_input_sample(selected, value);
                }
                guard.process_input_mono(selected);
            }
        }
    }
    // 2) Output: when this is the application's playback seat, render the
    // complete score + effects + LINE-IN mix into native ASIO output buffers.
    // Hardware probes without a renderer keep those outputs at silence.
    let optional_renderer = ctx.renderer.clone();
    if let Some(renderer) = optional_renderer {
        ctx.scratch.fill(0.0);
        renderer(&mut ctx.scratch);
        let output_count = ctx.output_types.len();
        for (ch, info) in ctx.infos[ctx.input_count..].iter().enumerate() {
            let out = info.buffers[slot] as *mut u8;
            if out.is_null() { continue; }
            let ty = ctx.output_types[ch];
            let width = sample_width(ty).unwrap_or(0);
            for frame in 0..ctx.frames {
                let (l, r) = (ctx.scratch[frame * 2], ctx.scratch[frame * 2 + 1]);
                let value = if output_count == 1 { 0.5 * (l + r) } else { ctx.scratch[frame * 2 + ch.min(1)] };
                let _ = encode_asio_sample(out.add(frame * width), ty, value);
            }
        }
    } else {
        for (ch, info) in ctx.infos[ctx.input_count..].iter().enumerate() {
            let out = info.buffers[slot];
            if !out.is_null() {
                let width = sample_width(ctx.output_types[ch]).unwrap_or(0);
                ptr::write_bytes(out as *mut u8, 0, ctx.frames * width);
            }
        }
    }
}

unsafe extern "system" fn asio_buffer_switch(double_buffer_index: i32, _direct_process: i32) {
    process_asio_buffer(double_buffer_index);
}

unsafe extern "system" fn asio_buffer_switch_time_info(
    time: *mut AsioTime,
    double_buffer_index: i32,
    _direct_process: i32,
) -> *mut AsioTime {
    process_asio_buffer(double_buffer_index);
    time
}

unsafe extern "system" fn asio_sample_rate_did_change(_rate: f64) {
    let ptr = ACTIVE_CALLBACK.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    if let Ok(mut guard) = (*ptr).shared.lock() {
        guard.report_stream_error("ASIO 驱动报告采样率已变化；请停止后重新启用 LINE-IN。".to_string());
    }
}

unsafe extern "system" fn asio_message(
    selector: i32,
    value: i32,
    _message: *mut c_void,
    _opt: *mut f64,
) -> i32 {
    match selector {
        K_ASIO_SELECTOR_SUPPORTED => matches!(
            value,
            K_ASIO_SELECTOR_SUPPORTED
                | K_ASIO_ENGINE_VERSION
                | K_ASIO_RESET_REQUEST
                | K_ASIO_RESYNC_REQUEST
                | K_ASIO_LATENCIES_CHANGED
                | K_ASIO_SUPPORTS_TIME_INFO
        ) as i32,
        K_ASIO_ENGINE_VERSION => ASIO_TIMESTAMP_ENGINE_VERSION,
        K_ASIO_SUPPORTS_TIME_INFO => 1,
        // Acknowledge notifications; the UI polls the stream error state and
        // reopening the input re-reads rate and latencies.
        K_ASIO_RESET_REQUEST | K_ASIO_RESYNC_REQUEST | K_ASIO_LATENCIES_CHANGED => 1,
        _ => 0,
    }
}

static ASIO_CALLBACKS: AsioCallbacks = AsioCallbacks {
    buffer_switch: asio_buffer_switch,
    sample_rate_did_change: asio_sample_rate_did_change,
    asio_message,
    buffer_switch_time_info: asio_buffer_switch_time_info,
};

/// An open ASIO capture session. Drop stops the driver, clears its buffers and
/// releases the COM object; LineInInput keeps this on the UI thread only.
pub struct AsioInput {
    driver: RawDriver,
    ctx: *mut CallbackCtx,
    buffers_created: bool,
    running: bool,
    pub info: AsioRuntimeInfo,
}

unsafe impl Send for AsioInput {}

impl AsioInput {
    pub fn open(
        device: &AsioDevice,
        desired_rate: u32,
        shared: Arc<Mutex<LineInShared>>,
        renderer: Option<AsioRenderer>,
    ) -> Result<Self, String> {
        let driver = RawDriver::create(device.class_id)?;
        let vtbl = unsafe { driver.table() };
        let ptr = driver.ptr;
        unsafe {
            // ASIO's Windows init expects an application HWND as `sysRef`.
            if (vtbl.init)(ptr, driver.window.0) == 0 {
                let detail = driver.error_detail();
                let suffix = if detail.is_empty() { String::new() } else { format!("：{detail}") };
                return Err(format!("ASIO 驱动「{}」初始化失败{suffix}", device.name));
            }
            let mut inputs = 0i32;
            let mut outputs = 0i32;
            let code = (vtbl.get_channels)(ptr, &mut inputs, &mut outputs);
            if code != ASE_OK {
                return Err(driver.fail("读取 ASIO 通道数", code));
            }
            if inputs <= 0 {
                return Err(format!("ASIO 驱动「{}」没有可用的录音通道", device.name));
            }

            let wanted_rate = desired_rate.max(1) as f64;
            let mut rate = wanted_rate;
            let can_wanted = (vtbl.can_sample_rate)(ptr, wanted_rate) == ASE_OK;
            let set_wanted = can_wanted && (vtbl.set_sample_rate)(ptr, wanted_rate) == ASE_OK;
            if !set_wanted {
                let mut current = 0.0f64;
                let got = (vtbl.get_sample_rate)(ptr, &mut current) == ASE_OK && current.is_finite() && current > 0.0;
                if !got {
                    return Err(format!(
                        "ASIO 驱动「{}」不支持 {:.0} Hz，且没有报告可用采样率",
                        device.name, wanted_rate
                    ));
                }
                rate = current;
            }
            let mut confirmed = 0.0f64;
            if (vtbl.get_sample_rate)(ptr, &mut confirmed) == ASE_OK && confirmed.is_finite() && confirmed > 0.0 {
                rate = confirmed;
            }
            if !(8_000.0..=384_000.0).contains(&rate) {
                return Err(format!("ASIO 驱动报告了无效采样率 {rate}"));
            }
            let rate_u32 = rate.round() as u32;
            let renders_audio = renderer.is_some();
            if renders_audio && rate_u32 != desired_rate.max(1) {
                return Err(format!(
                    "ASIO 驱动「{}」只能运行在 {rate_u32} Hz，无法与当前播放引擎的 {desired_rate} Hz 同步；请切换系统输出采样率后重试",
                    device.name
                ));
            }

            let (mut min_size, mut max_size, mut preferred, mut granularity) = (0i32, 0i32, 0i32, 0i32);
            let code = (vtbl.get_buffer_size)(ptr, &mut min_size, &mut max_size, &mut preferred, &mut granularity);
            if code != ASE_OK {
                return Err(driver.fail("读取 ASIO 缓冲大小", code));
            }
            let mut frames = if preferred > 0 { preferred } else if min_size > 0 { min_size } else { 512 };
            if preferred <= 0 && min_size <= 0 {
                frames = 256;
            }
            if min_size > 0 {
                frames = frames.max(min_size);
            }
            if max_size > 0 {
                frames = frames.min(max_size);
            }
            if frames <= 0 || frames > 65_536 {
                return Err(format!("ASIO 驱动返回了不可用的缓冲大小 {frames}"));
            }

            // Capture every analogue input up to a practical ceiling. Guitars
            // are often plugged into the second combo jack; requesting only
            // input channel zero made that perfectly valid setup sound like a
            // dead microphone. Each channel is decoded in its own native
            // format, then the strongest instantaneous channel feeds the mono
            // LINE-IN path (so one-channel use keeps full level and inputs
            // cannot cancel by phase).
            let requested_inputs = inputs.clamp(1, 8) as usize;
            let mut input_types = Vec::with_capacity(requested_inputs);
            let mut infos: Vec<AsioBufferInfo> = Vec::with_capacity(requested_inputs + 2);
            for channel in 0..requested_inputs {
                let mut channel_info = AsioChannelInfo {
                    channel: channel as i32,
                    is_input: 1,
                    is_active: 0,
                    channel_group: 0,
                    sample_type: 0,
                    name: [0; 32],
                };
                let code = (vtbl.get_channel_info)(ptr, &mut channel_info);
                if code != ASE_OK {
                    if channel == 0 {
                        return Err(driver.fail("读取 ASIO 输入通道信息", code));
                    }
                    continue;
                }
                // `isActive` is an output of createBuffers; before allocation
                // the driver may legitimately leave it at zero.
                if !supported_input_type(channel_info.sample_type) {
                    if channel == 0 {
                        return Err(format!(
                            "ASIO 输入通道格式 {} 尚未支持（支持 Float32/64、Int16/24/32 LSB）",
                            channel_info.sample_type
                        ));
                    }
                    continue;
                }
                input_types.push(channel_info.sample_type);
                infos.push(AsioBufferInfo { is_input: 1, channel_num: channel as i32, buffers: [null_mut(); 2] });
            }
            let input_count = input_types.len();
            if input_count == 0 {
                return Err(format!("ASIO 驱动「{}」没有可用格式的输入通道", device.name));
            }

            // Multi-channel input plus up to two outputs. The application
            // renders its score and monitor mix into those outputs while ASIO
            // is active; the hardware probe passes no renderer and leaves
            // spare outputs at silence.
            if renders_audio && outputs <= 0 {
                return Err(format!("ASIO 驱动「{}」没有播放输出通道，无法作为全双工播放/监听设备", device.name));
            }
            let output_count = if outputs > 0 { outputs.min(2) as usize } else { 0 };
            let mut output_types = Vec::with_capacity(output_count);
            for ch in 0..output_count {
                let mut out_info = AsioChannelInfo {
                    channel: ch as i32,
                    is_input: 0,
                    is_active: 0,
                    channel_group: 0,
                    sample_type: 0,
                    name: [0; 32],
                };
                let code = (vtbl.get_channel_info)(ptr, &mut out_info);
                if code != ASE_OK {
                    return Err(driver.fail("读取 ASIO 输出通道信息", code));
                }
                let width = sample_width(out_info.sample_type).ok_or_else(|| {
                    format!("ASIO 输出通道格式 {} 无法写入", out_info.sample_type)
                })?;
                if renders_audio && !supported_input_type(out_info.sample_type) {
                    return Err(format!("ASIO 输出通道格式 {} 尚未支持写入", out_info.sample_type));
                }
                output_types.push(out_info.sample_type);
                let _ = width;
                infos.push(AsioBufferInfo { is_input: 0, channel_num: ch as i32, buffers: [null_mut(); 2] });
            }

            if let Ok(mut guard) = shared.lock() {
                guard.prepare_input(rate_u32);
            } else {
                return Err("LINE-IN 共享状态锁不可用".to_string());
            }

            let code = (vtbl.create_buffers)(
                ptr,
                infos.as_mut_ptr(),
                infos.len() as i32,
                frames,
                &ASIO_CALLBACKS as *const AsioCallbacks as *mut AsioCallbacks,
            );
            if code != ASE_OK {
                return Err(driver.fail("创建 ASIO 缓冲", code));
            }
            for info in &infos {
                if info.buffers[0].is_null() || info.buffers[1].is_null() {
                    let _ = (vtbl.dispose_buffers)(ptr);
                    return Err("ASIO 驱动没有提供完整的双缓冲指针".to_string());
                }
            }

            let (mut input_latency, mut output_latency) = (0i32, 0i32);
            let latency_code = (vtbl.get_latencies)(ptr, &mut input_latency, &mut output_latency);
            if latency_code != ASE_OK {
                input_latency = 0;
                output_latency = 0;
            }
            // Callbacks deliver exactly the requested number of samples in
            // each half of the driver-owned double buffer.
            let ctx = Box::new(CallbackCtx {
                shared,
                infos,
                input_count,
                input_types,
                output_types,
                frames: frames as usize,
                renderer,
                scratch: vec![0.0f32; frames as usize * 2],
            });
            let ctx_ptr = Box::into_raw(ctx);
            ACTIVE_CALLBACK.store(ctx_ptr, Ordering::Release);
            let reported_name = driver.driver_name();
            let info = AsioRuntimeInfo {
                driver: if reported_name.is_empty() { device.name.clone() } else { reported_name },
                hardware_inputs: inputs,
                hardware_outputs: outputs,
                sample_rate: rate_u32,
                buffer_frames: frames.max(0) as u32,
                input_latency_frames: input_latency,
                output_latency_frames: output_latency,
            };
            let mut opened = Self { driver, ctx: ctx_ptr, buffers_created: true, running: false, info };
            let code = (opened.driver.table().start)(opened.driver.ptr);
            if code != ASE_OK {
                return Err(opened.driver.fail("启动 ASIO 流", code));
            }
            opened.running = true;
            Ok(opened)
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }
}

impl Drop for AsioInput {
    fn drop(&mut self) {
        unsafe {
            if self.running {
                let _ = (self.driver.table().stop)(self.driver.ptr);
                self.running = false;
            }
            if self.buffers_created {
                if !self.ctx.is_null() {
                    let _ = ACTIVE_CALLBACK.compare_exchange(self.ctx, null_mut(), Ordering::AcqRel, Ordering::Acquire);
                    if let Ok(mut guard) = (*self.ctx).shared.lock() {
                        guard.reset_input();
                    }
                    drop(Box::from_raw(self.ctx));
                    self.ctx = null_mut();
                }
                let _ = (self.driver.table().dispose_buffers)(self.driver.ptr);
                self.buffers_created = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_class_ids_are_parsed_as_com_guids() {
        assert_eq!(
            parse_class_id("{5FC1A528-B0CB-4ED9-AD02-50502054ED59}"),
            Some(0x5FC1_A528_B0CB_4ED9_AD02_50502054ED59)
        );
        assert_eq!(parse_class_id("{232685C6-6548-49D8-846D-4141A3EF7560}"), Some(0x232685c6654849d8846d4141a3ef7560));
        assert_eq!(parse_class_id("not-a-guid"), None);
        assert_eq!(parse_class_id("{5FC1A528-B0CB-4ED9-AD02-50502054ED5}"), None);
    }

    #[test]
    fn asio_abi_layout_matches_the_64_bit_sdk() {
        assert_eq!(std::mem::size_of::<AsioBufferInfo>(), 24);
        assert_eq!(std::mem::size_of::<AsioChannelInfo>(), 52);
        assert_eq!(std::mem::size_of::<AsioCallbacks>(), 32);
        assert_eq!(std::mem::size_of::<AsioVtbl>(), 24 * std::mem::size_of::<usize>());
        assert_eq!(std::mem::size_of::<AsioObject>(), std::mem::size_of::<usize>());
        assert_eq!(std::mem::align_of::<AsioChannelInfo>(), 4);
    }

    #[test]
    fn native_asio_sample_formats_decode_with_full_scale_normalisation() {
        assert_eq!(decode_asio_sample(&1.0f32.to_le_bytes(), ASIOST_FLOAT32_LSB), 1.0);
        assert_eq!(decode_asio_sample(&(-0.5f64).to_le_bytes(), ASIOST_FLOAT64_LSB), -0.5);
        assert_eq!(decode_asio_sample(&i32::MAX.to_le_bytes(), ASIOST_INT32_LSB), 1.0);
        assert_eq!(decode_asio_sample(&(-32_768i16).to_le_bytes(), ASIOST_INT16_LSB), -1.0);
        assert_eq!(decode_asio_sample(&[0x00, 0x00, 0x80], ASIOST_INT24_LSB), -1.0);
        assert_eq!(decode_asio_sample(&[0xff, 0xff, 0x7f], ASIOST_INT24_LSB), 1.0 - 1.0 / 8_388_608.0);
        assert_eq!(decode_asio_sample(&[0; 3], ASIOST_FLOAT32_LSB), 0.0, "short buffers are safe");
    }

    #[test]
    fn native_output_formats_round_trip_the_rendered_mix() {
        unsafe {
            let mut f32_bytes = [0u8; 8];
            assert!(encode_asio_sample(f32_bytes.as_mut_ptr(), ASIOST_FLOAT32_LSB, 0.25));
            assert!((decode_asio_sample(&f32_bytes, ASIOST_FLOAT32_LSB) - 0.25).abs() < 1e-6);
            assert!(encode_asio_sample(f32_bytes.as_mut_ptr(), ASIOST_FLOAT64_LSB, -0.5));
            assert!((decode_asio_sample(&f32_bytes, ASIOST_FLOAT64_LSB) + 0.5).abs() < 1e-6);
            assert!(encode_asio_sample(f32_bytes.as_mut_ptr(), ASIOST_INT32_LSB, 0.5));
            assert!((decode_asio_sample(&f32_bytes, ASIOST_INT32_LSB) - 0.5).abs() < 1e-5);
            assert!(encode_asio_sample(f32_bytes.as_mut_ptr(), ASIOST_INT16_LSB, -0.5));
            assert!((decode_asio_sample(&f32_bytes, ASIOST_INT16_LSB) + 0.5).abs() < 1e-4);
            let mut i24 = [0u8; 3];
            assert!(encode_asio_sample(i24.as_mut_ptr(), ASIOST_INT24_LSB, 0.25));
            assert!((decode_asio_sample(&i24, ASIOST_INT24_LSB) - 0.25).abs() < 1e-5);
            // Oversized mix peaks are clamped, never wrapped around in integer PCM.
            assert!(encode_asio_sample(f32_bytes.as_mut_ptr(), ASIOST_INT32_LSB, 2.5));
            assert!(decode_asio_sample(&f32_bytes, ASIOST_INT32_LSB) > 0.999);
            assert!(encode_asio_sample(f32_bytes.as_mut_ptr(), ASIOST_INT32_LSB, f32::NAN));
            assert_eq!(decode_asio_sample(&f32_bytes, ASIOST_INT32_LSB), 0.0);
            assert!(!encode_asio_sample(f32_bytes.as_mut_ptr(), 999, 0.0));
        }
    }

    #[test]
    fn sample_widths_cover_the_pcm_buffers_we_zero_or_decode() {
        for ty in [16, 17, 18, 19, 20, 24, 25, 26, 27] {
            assert!(sample_width(ty).is_some(), "known PCM type {ty}");
        }
        assert_eq!(sample_width(32), None, "DSD is not a PCM buffer we write");
        for ty in [16, 17, 18, 19, 20] {
            assert!(supported_input_type(ty));
        }
        assert!(!supported_input_type(0), "big-endian Int16 is not accepted as Float32");
        assert!(!supported_input_type(24), "unusual alignment is reported rather than mis-decoded");
    }

    #[test]
    #[ignore = "opens a real audio interface; run explicitly for hardware validation"]
    fn hardware_asio_probe_opens_captures_and_stops_cleanly() {
        let devices = enumerate_devices();
        eprintln!("registered ASIO classes: {devices:#?}");
        let wanted = std::env::var("GP_ASIO_PROBE").unwrap_or_else(|_| "Donner".to_string());
        let Some(device) = devices.iter().find(|d| d.name.to_lowercase().contains(&wanted.to_lowercase())) else {
            eprintln!("no matching ASIO device named {wanted}; probe skipped");
            return;
        };
        let shared = Arc::new(Mutex::new(LineInShared::new(48_000)));
        let opened = AsioInput::open(device, 48_000, Arc::clone(&shared), None).expect("open ASIO capture");
        eprintln!("opened ASIO: {:?}, latency ~ {:.2} ms", opened.info, opened.info.capture_latency_ms());
        assert!(opened.is_running());
        std::thread::sleep(std::time::Duration::from_millis(500));
        let guard = shared.lock().unwrap();
        eprintln!("captured input rate={} level={} error={:?}", guard.input_rate(), guard.input_level(), guard.stream_error());
        assert!(guard.stream_error().is_none(), "ASIO runtime error: {:?}", guard.stream_error());
        drop(guard);
        drop(opened);
        let after = shared.lock().unwrap();
        assert_eq!(after.input_level(), 0.0, "stopping clears capture state");
    }

    #[test]
    fn capture_latency_includes_one_native_buffer() {
        let info = AsioRuntimeInfo {
            driver: "fixture".into(),
            hardware_inputs: 2,
            hardware_outputs: 2,
            sample_rate: 48_000,
            buffer_frames: 128,
            input_latency_frames: 64,
            output_latency_frames: 64,
        };
        assert!((info.capture_latency_ms() - 4.0).abs() < 1e-4);
    }
}
