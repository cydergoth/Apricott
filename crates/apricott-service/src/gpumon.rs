//! Samples GPUs for GPU modules: NVIDIA cards through NVML (the driver's
//! libnvidia-ml.so.1, loaded at run time so nothing is needed to build or to
//! run without one), AMD cards from sysfs. NVIDIA cards come first in the
//! driver's order, then AMD ones.
//!
//! Sampling runs on a worker thread, only while the rack has a GPU module, at
//! the shortest interval any of them asks.

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use apricott_common::control::GpuConfig;
use apricott_common::data::GpuSample;
use apricott_common::module::AudioKind;

use crate::service_state::ServiceState;

#[derive(Default)]
pub struct GpuMon {
    worker: Option<(Sender<Vec<u32>>, Receiver<BTreeMap<u32, GpuSample>>)>,
    asked_at: Option<Instant>,
    waiting: bool,
}

impl GpuMon {
    pub fn tick(&mut self, state: &mut ServiceState) {
        let cards: Vec<GpuConfig> =
            state.modules.values().filter(|m| m.audio_kind == AudioKind::Gpu).map(|m| GpuConfig::parse(&m.device_name)).collect();
        if cards.is_empty() {
            state.gpus.clear();
            return;
        }
        let (tx, rx) = self.worker.get_or_insert_with(spawn_worker);
        while let Ok(s) = rx.try_recv() {
            state.gpus = s;
            self.waiting = false;
        }
        let every = Duration::from_secs(cards.iter().map(|c| c.every()).min().unwrap_or(1).into());
        if !self.waiting && self.asked_at.is_none_or(|t| t.elapsed() >= every) {
            let mut idx: Vec<u32> = cards.iter().map(|c| c.index).collect();
            idx.sort();
            idx.dedup();
            if tx.send(idx).is_ok() {
                self.waiting = true;
                self.asked_at = Some(Instant::now());
            } else {
                self.worker = None;
            }
        }
    }
}

fn spawn_worker() -> (Sender<Vec<u32>>, Receiver<BTreeMap<u32, GpuSample>>) {
    let (req_tx, req_rx) = channel::<Vec<u32>>();
    let (out_tx, out_rx) = channel();
    let r = std::thread::Builder::new().name("apricott-gpumon".into()).spawn(move || {
        let nvml = Nvml::load();
        match &nvml {
            Some(n) => log::info!("gpumon: NVML loaded, {} NVIDIA GPU(s)", n.count()),
            None => log::info!("gpumon: no NVML (no NVIDIA driver); AMD cards only"),
        }
        let amd = amd_cards(Path::new("/sys/class/drm"));
        while let Ok(idx) = req_rx.recv() {
            let nv = nvml.as_ref().map(|n| n.count()).unwrap_or(0);
            let out: BTreeMap<u32, GpuSample> = idx
                .into_iter()
                .map(|i| {
                    let s = if i < nv {
                        nvml.as_ref().map(|n| n.sample(i)).unwrap_or_default()
                    } else if let Some(dir) = amd.get((i - nv) as usize) {
                        amd_sample(dir)
                    } else {
                        GpuSample { error: Some(format!("NO GPU {}", i + 1)), ..Default::default() }
                    };
                    (i, s)
                })
                .collect();
            if out_tx.send(out).is_err() {
                break;
            }
        }
    });
    if let Err(e) = r {
        log::error!("gpumon: can't start the sampler: {e}");
    }
    (req_tx, out_rx)
}

// ---- NVIDIA: NVML ----

type Device = *mut c_void;
const NVML_SUCCESS: c_int = 0;
const TEMPERATURE_GPU: c_uint = 0;
const THRESHOLD_SLOWDOWN: c_uint = 1;
const CLOCK_GRAPHICS: c_uint = 0;
const CLOCK_MEM: c_uint = 2;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

// the NVML calls used, looked up in the driver's library
struct Nvml {
    _lib: *mut c_void,
    count: unsafe extern "C" fn(*mut c_uint) -> c_int,
    handle: unsafe extern "C" fn(c_uint, *mut Device) -> c_int,
    name: Option<unsafe extern "C" fn(Device, *mut c_char, c_uint) -> c_int>,
    util: Option<unsafe extern "C" fn(Device, *mut Utilization) -> c_int>,
    temp: Option<unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int>,
    threshold: Option<unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int>,
    memory: Option<unsafe extern "C" fn(Device, *mut Memory) -> c_int>,
    power: Option<unsafe extern "C" fn(Device, *mut c_uint) -> c_int>,
    power_limit: Option<unsafe extern "C" fn(Device, *mut c_uint) -> c_int>,
    fan: Option<unsafe extern "C" fn(Device, *mut c_uint) -> c_int>,
    clock: Option<unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int>,
    encoder: Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> c_int>,
    decoder: Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> c_int>,
}

// SAFETY: the NVML library is thread-safe; the struct only moves to the worker thread.
unsafe impl Send for Nvml {}

impl Nvml {
    fn load() -> Option<Self> {
        // SAFETY: dlopen / dlsym with valid C strings; each symbol is cast to the
        // signature NVML documents for it, and only called while the library stays loaded.
        unsafe {
            let lib = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if lib.is_null() {
                return None;
            }
            let sym = |name: &CStr| {
                let p = libc::dlsym(lib, name.as_ptr());
                (!p.is_null()).then_some(p)
            };
            macro_rules! f {
                ($name:literal) => {
                    sym($name).map(|p| std::mem::transmute(p))
                };
            }
            let init: Option<unsafe extern "C" fn() -> c_int> = f!(c"nvmlInit_v2");
            let count: Option<unsafe extern "C" fn(*mut c_uint) -> c_int> = f!(c"nvmlDeviceGetCount_v2");
            let handle: Option<unsafe extern "C" fn(c_uint, *mut Device) -> c_int> = f!(c"nvmlDeviceGetHandleByIndex_v2");
            let (Some(init), Some(count), Some(handle)) = (init, count, handle) else {
                libc::dlclose(lib);
                return None;
            };
            let r = init();
            if r != NVML_SUCCESS {
                log::warn!("gpumon: nvmlInit failed ({r})");
                libc::dlclose(lib);
                return None;
            }
            Some(Nvml {
                _lib: lib,
                count,
                handle,
                name: f!(c"nvmlDeviceGetName"),
                util: f!(c"nvmlDeviceGetUtilizationRates"),
                temp: f!(c"nvmlDeviceGetTemperature"),
                threshold: f!(c"nvmlDeviceGetTemperatureThreshold"),
                memory: f!(c"nvmlDeviceGetMemoryInfo"),
                power: f!(c"nvmlDeviceGetPowerUsage"),
                power_limit: f!(c"nvmlDeviceGetEnforcedPowerLimit"),
                fan: f!(c"nvmlDeviceGetFanSpeed"),
                clock: f!(c"nvmlDeviceGetClockInfo"),
                encoder: f!(c"nvmlDeviceGetEncoderUtilization"),
                decoder: f!(c"nvmlDeviceGetDecoderUtilization"),
            })
        }
    }

    fn count(&self) -> u32 {
        let mut n: c_uint = 0;
        // SAFETY: a valid out pointer
        if unsafe { (self.count)(&mut n) } == NVML_SUCCESS { n } else { 0 }
    }

    fn sample(&self, index: u32) -> GpuSample {
        let mut dev: Device = std::ptr::null_mut();
        // SAFETY: a valid out pointer; the handle is only used for calls below
        if unsafe { (self.handle)(index, &mut dev) } != NVML_SUCCESS {
            return GpuSample { error: Some(format!("NO GPU {}", index + 1)), ..Default::default() };
        }
        // one u32 out-value call, None when missing or failing
        let one = |f: Option<unsafe extern "C" fn(Device, *mut c_uint) -> c_int>| {
            let mut v: c_uint = 0;
            // SAFETY: a valid device and out pointer
            f.filter(|f| unsafe { f(dev, &mut v) } == NVML_SUCCESS).map(|_| v)
        };
        let arg = |f: Option<unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int>, a: c_uint| {
            let mut v: c_uint = 0;
            // SAFETY: as above
            f.filter(|f| unsafe { f(dev, a, &mut v) } == NVML_SUCCESS).map(|_| v)
        };
        let pair = |f: Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> c_int>| {
            let (mut v, mut period): (c_uint, c_uint) = (0, 0);
            // SAFETY: as above
            f.filter(|f| unsafe { f(dev, &mut v, &mut period) } == NVML_SUCCESS).map(|_| v as f32 / 100.0)
        };
        let name = self.name.and_then(|f| {
            let mut buf = [0 as c_char; 96];
            // SAFETY: the buffer and its length
            (unsafe { f(dev, buf.as_mut_ptr(), buf.len() as c_uint) } == NVML_SUCCESS)
                .then(|| unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
        });
        let util = self.util.and_then(|f| {
            let mut u = Utilization::default();
            // SAFETY: a valid device and struct
            (unsafe { f(dev, &mut u) } == NVML_SUCCESS).then_some(u)
        });
        let vram = self.memory.and_then(|f| {
            let mut m = Memory::default();
            // SAFETY: a valid device and struct
            (unsafe { f(dev, &mut m) } == NVML_SUCCESS && m.total > 0).then_some((m.used, m.total))
        });
        GpuSample {
            name,
            util: util.as_ref().map(|u| u.gpu as f32 / 100.0),
            mem_util: util.as_ref().map(|u| u.memory as f32 / 100.0),
            encoder: pair(self.encoder),
            decoder: pair(self.decoder),
            celsius: arg(self.temp, TEMPERATURE_GPU).map(|c| c as f32),
            slowdown: arg(self.threshold, THRESHOLD_SLOWDOWN).map(|c| c as f32),
            vram,
            watts: one(self.power).map(|mw| mw as f32 / 1000.0),
            watts_limit: one(self.power_limit).map(|mw| mw as f32 / 1000.0),
            fan: one(self.fan).map(|f| f as f32 / 100.0),
            clock_mhz: arg(self.clock, CLOCK_GRAPHICS),
            mem_clock_mhz: arg(self.clock, CLOCK_MEM),
            error: None,
        }
    }
}

// ---- AMD: sysfs ----

// AMD cards' device dirs, in card order.
fn amd_cards(drm: &Path) -> Vec<PathBuf> {
    let mut cards: Vec<(u32, PathBuf)> = std::fs::read_dir(drm)
        .map(|d| {
            d.flatten()
                .filter_map(|e| {
                    let n: u32 = e.file_name().to_str()?.strip_prefix("card")?.parse().ok()?;
                    let dev = e.path().join("device");
                    let vendor = std::fs::read_to_string(dev.join("vendor")).ok()?;
                    (vendor.trim() == "0x1002").then_some((n, dev))
                })
                .collect()
        })
        .unwrap_or_default();
    cards.sort();
    cards.into_iter().map(|(_, d)| d).collect()
}

fn num(p: &Path) -> Option<f64> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

fn amd_sample(dev: &Path) -> GpuSample {
    let hwmon = std::fs::read_dir(dev.join("hwmon")).ok().and_then(|mut d| d.next()?.ok()).map(|e| e.path());
    let h = |f: &str| hwmon.as_ref().and_then(|d| num(&d.join(f)));
    let vram = match (num(&dev.join("mem_info_vram_used")), num(&dev.join("mem_info_vram_total"))) {
        (Some(u), Some(t)) if t > 0.0 => Some((u as u64, t as u64)),
        _ => None,
    };
    // the hottest of edge / junction / memory is what limits it; junction is temp2
    let celsius = h("temp2_input").or_else(|| h("temp1_input")).map(|m| (m / 1000.0) as f32);
    let slowdown = h("temp2_crit").or_else(|| h("temp1_crit")).map(|m| (m / 1000.0) as f32);
    let fan = match (h("pwm1"), h("pwm1_max")) {
        (Some(p), max) => Some((p / max.unwrap_or(255.0)).clamp(0.0, 1.0) as f32),
        _ => None,
    };
    GpuSample {
        name: Some(format!("AMD GPU ({})", dev.canonicalize().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default())),
        util: num(&dev.join("gpu_busy_percent")).map(|p| (p / 100.0) as f32),
        mem_util: num(&dev.join("mem_busy_percent")).map(|p| (p / 100.0) as f32),
        celsius,
        slowdown,
        vram,
        watts: h("power1_average").or_else(|| h("power1_input")).map(|uw| (uw / 1e6) as f32),
        watts_limit: h("power1_cap").map(|uw| (uw / 1e6) as f32),
        fan,
        clock_mhz: h("freq1_input").map(|hz| (hz / 1e6) as u32),
        mem_clock_mhz: h("freq2_input").map(|hz| (hz / 1e6) as u32),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_amd_card_from_sysfs() {
        let root = std::env::temp_dir().join(format!("apricott-gpumon-{}", std::process::id()));
        let dev = root.join("devices/0000:03:00.0");
        let hw = dev.join("hwmon/hwmon5");
        std::fs::create_dir_all(&hw).unwrap();
        let w = |p: &Path, v: &str| std::fs::write(p, v).unwrap();
        w(&dev.join("vendor"), "0x1002\n");
        w(&dev.join("gpu_busy_percent"), "37\n");
        w(&dev.join("mem_info_vram_used"), "2147483648\n");
        w(&dev.join("mem_info_vram_total"), "8589934592\n");
        w(&hw.join("temp1_input"), "50000\n");
        w(&hw.join("temp2_input"), "61000\n");
        w(&hw.join("temp2_crit"), "110000\n");
        w(&hw.join("power1_average"), "45000000\n");
        w(&hw.join("power1_cap"), "200000000\n");
        w(&hw.join("pwm1"), "51\n");
        w(&hw.join("freq1_input"), "2100000000\n");
        let drm = root.join("drm");
        std::fs::create_dir_all(drm.join("card0")).unwrap();
        std::fs::create_dir_all(drm.join("card1")).unwrap();
        std::os::unix::fs::symlink(&dev, drm.join("card1/device")).unwrap();
        std::fs::create_dir_all(drm.join("card0/device")).unwrap();
        w(&drm.join("card0/device/vendor"), "0x10de\n");
        let cards = amd_cards(&drm);
        assert_eq!(cards.len(), 1, "the NVIDIA card is left to NVML");
        let s = amd_sample(&cards[0]);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(s.util, Some(0.37));
        assert_eq!(s.vram, Some((2 << 30, 8 << 30)));
        assert_eq!((s.celsius, s.slowdown), (Some(61.0), Some(110.0)), "junction");
        assert_eq!((s.watts, s.watts_limit), (Some(45.0), Some(200.0)));
        assert_eq!(s.fan, Some(0.2));
        assert_eq!(s.clock_mhz, Some(2100));
        assert!(s.name.unwrap().contains("0000:03:00.0"));
    }

    // runs on machines with an NVIDIA driver; elsewhere it only checks loading fails cleanly
    #[test]
    fn nvml_if_present() {
        let Some(n) = Nvml::load() else { return };
        if n.count() == 0 {
            return;
        }
        let s = n.sample(0);
        assert!(s.name.is_some());
        assert!(s.util.is_some_and(|u| (0.0..=1.0).contains(&u)));
        assert!(s.vram.is_some_and(|(u, t)| u <= t));
        assert!(s.celsius.is_some_and(|c| (0.0..120.0).contains(&c)));
        assert_eq!(n.sample(99).error.as_deref(), Some("NO GPU 100"));
    }

    /// cargo test -p apricott-service print_gpu -- --ignored --nocapture
    #[test]
    #[ignore]
    fn print_gpu() {
        let n = Nvml::load().expect("NVML");
        let s = n.sample(0);
        println!("{s:?}");
        for p in apricott_common::data::gpu_props(&s) {
            println!("{:<12} {:<12} {:<26} {:?}", p.id, p.label, p.value, p.level);
        }
    }
}
