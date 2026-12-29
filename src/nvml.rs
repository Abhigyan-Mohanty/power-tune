//! The few NVML calls this tool needs, loaded at run time so it still starts without the driver.
use crate::Res;
use libc::{c_char, c_int, c_uint, c_ulonglong, c_void};
use libloading::{Library, Symbol};
use std::ffi::CStr;

pub struct Gpu {
    lib: Option<Library>,
    dev: *mut c_void,
    pub err: String,
}
// NVML is thread-safe, and the device handle is only an opaque pointer passed back to it.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

#[derive(Default, Clone, Debug)]
pub struct Stats {
    pub temp: Option<u32>,
    pub target: Option<u32>,
    pub clock: Option<u32>,
    pub mclock: Option<u32>,
    pub util: Option<u32>,
    pub vram: Option<(u64, u64)>,
    pub why: Option<u64>,
}

impl Gpu {
    pub fn new() -> Gpu {
        let mut g = Gpu { lib: None, dev: std::ptr::null_mut(), err: String::new() };
        if let Err(e) = g.open() {
            g.err = format!("NVIDIA driver not available: {e}");
        }
        g
    }

    fn open(&mut self) -> Res<()> {
        unsafe {
            self.lib = Some(Library::new("libnvidia-ml.so.1").map_err(|e| e.to_string())?);
            let init = self.sym::<unsafe extern "C" fn() -> c_int>("nvmlInit_v2")?;
            self.check(init())?;
            let mut dev = std::ptr::null_mut();
            let by_index = self.sym::<unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int>("nvmlDeviceGetHandleByIndex_v2")?;
            self.check(by_index(0, &mut dev))?;
            self.dev = dev;
        }
        Ok(())
    }

    /// The caller must give the C function's real type.
    unsafe fn sym<T>(&self, name: &str) -> Res<Symbol<'_, T>> {
        unsafe { self.lib.as_ref().ok_or("NVML is not loaded")?.get(name.as_bytes()).map_err(|e| e.to_string()) }
    }

    fn check(&self, rc: c_int) -> Res<()> {
        if rc == 0 {
            return Ok(());
        }
        unsafe {
            let f = self.sym::<unsafe extern "C" fn(c_int) -> *const c_char>("nvmlErrorString")?;
            Err(CStr::from_ptr(f(rc)).to_string_lossy().into_owned())
        }
    }

    fn get<T: Default>(&self, name: &str) -> Option<T> {
        if !self.err.is_empty() {
            return None;
        }
        let mut v = T::default();
        let f = unsafe { self.sym::<unsafe extern "C" fn(*mut c_void, *mut T) -> c_int>(name).ok()? };
        (unsafe { f(self.dev, &mut v) } == 0).then_some(v)
    }

    fn get_kind(&self, name: &str, kind: c_uint) -> Option<u32> {
        if !self.err.is_empty() {
            return None;
        }
        let mut v: c_uint = 0;
        let f = unsafe { self.sym::<unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int>(name).ok()? };
        (unsafe { f(self.dev, kind, &mut v) } == 0).then_some(v)
    }

    pub fn stats(&self) -> Stats {
        if !self.err.is_empty() {
            return Stats::default();
        }
        Stats {
            temp: self.get_kind("nvmlDeviceGetTemperature", 0),
            target: self.get_kind("nvmlDeviceGetTemperatureThreshold", 7),
            clock: self.get_kind("nvmlDeviceGetClockInfo", 0),
            mclock: self.get_kind("nvmlDeviceGetClockInfo", 2),
            util: self.get::<[c_uint; 2]>("nvmlDeviceGetUtilizationRates").map(|u| u[0]),
            vram: self.get::<[c_ulonglong; 3]>("nvmlDeviceGetMemoryInfo").map(|m| (m[2] >> 20, m[0] >> 20)),
            why: self.get("nvmlDeviceGetCurrentClocksThrottleReasons"),
        }
    }

    pub fn offset(&self, key: &str) -> Option<i32> {
        self.get(if key == "core" { "nvmlDeviceGetGpcClkVfOffset" } else { "nvmlDeviceGetMemClkVfOffset" })
    }

    pub fn set_offset(&self, key: &str, mhz: i32) -> Res<()> {
        if !self.err.is_empty() {
            return Err(self.err.clone());
        }
        let name = if key == "core" { "nvmlDeviceSetGpcClkVfOffset" } else { "nvmlDeviceSetMemClkVfOffset" };
        let rc = unsafe { self.sym::<unsafe extern "C" fn(*mut c_void, c_int) -> c_int>(name)?(self.dev, mhz) };
        self.check(rc)?;
        match self.offset(key) {
            Some(v) if v == mhz => Ok(()),
            v => Err(format!("driver kept {} MHz", v.map_or("None".into(), |v| v.to_string()))),
        }
    }
}

pub fn throttle(why: Option<u64>) -> String {
    let Some(why) = why else { return "unknown".into() };
    let names = [(0x40, "HOT (hardware)"), (0x20, "temperature limit"), (0x80, "power brake"), (0x8, "hardware slowdown"), (0x4, "power cap")];
    let hit: Vec<_> = names.iter().filter(|(b, _)| why & b != 0).map(|(_, t)| *t).collect();
    if hit.is_empty() { "none".into() } else { hit.join(", ") }
}
