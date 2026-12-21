//! Samples the machine for System modules: CPU, memory, load, temperatures
//! (hwmon), disk use and network rates, from /proc and /sys.
//!
//! Sampling runs on a worker thread (a sensor read can be slow) only while
//! the rack has a System module, at the shortest interval any of them asks.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use apricott_common::control::SystemConfig;
use apricott_common::data::{SystemSample, Temp};
use apricott_common::module::AudioKind;

use crate::service_state::ServiceState;

#[derive(Default)]
pub struct SysMon {
    worker: Option<(Sender<Vec<String>>, Receiver<SystemSample>)>,
    asked_at: Option<Instant>,
    waiting: bool,
}

impl SysMon {
    pub fn tick(&mut self, state: &mut ServiceState) {
        let cards: Vec<SystemConfig> =
            state.modules.values().filter(|m| m.audio_kind == AudioKind::System).map(|m| SystemConfig::parse(&m.device_name)).collect();
        if cards.is_empty() {
            state.system = None;
            return;
        }
        let (tx, rx) = self.worker.get_or_insert_with(spawn_worker);
        while let Ok(s) = rx.try_recv() {
            state.system = Some(s);
            self.waiting = false;
        }
        let every = Duration::from_secs(cards.iter().map(|c| c.every()).min().unwrap_or(1).into());
        if !self.waiting && self.asked_at.is_none_or(|t| t.elapsed() >= every) {
            let mut disks: Vec<String> = cards.iter().map(|c| c.disk_path().to_string()).collect();
            disks.sort();
            disks.dedup();
            if tx.send(disks).is_ok() {
                self.waiting = true;
                self.asked_at = Some(Instant::now());
            } else {
                // the worker died: start a new one next tick
                self.worker = None;
            }
        }
    }
}

fn spawn_worker() -> (Sender<Vec<String>>, Receiver<SystemSample>) {
    let (req_tx, req_rx) = channel::<Vec<String>>();
    let (out_tx, out_rx) = channel();
    let r = std::thread::Builder::new().name("apricott-sysmon".into()).spawn(move || {
        let mut prev: Option<Counters> = None;
        while let Ok(disks) = req_rx.recv() {
            // the first sample needs a moment to see CPU and network rates
            if prev.is_none() {
                prev = Some(Counters::read(Path::new("/")));
                std::thread::sleep(Duration::from_millis(250));
            }
            let (s, now) = sample(Path::new("/"), prev.as_ref(), &disks);
            prev = Some(now);
            if out_tx.send(s).is_err() {
                break;
            }
        }
    });
    if let Err(e) = r {
        log::error!("sysmon: can't start the sampler: {e}");
    }
    (req_tx, out_rx)
}

// Counters that need two readings: CPU jiffies and network bytes.
struct Counters {
    at: Instant,
    // (busy, total)
    cpu: Option<(u64, u64)>,
    // iface -> (rx, tx)
    net: HashMap<String, (u64, u64)>,
}

impl Counters {
    fn read(root: &Path) -> Self {
        Counters {
            at: Instant::now(),
            cpu: read(root, "proc/stat").as_deref().and_then(parse_cpu),
            net: read(root, "proc/net/dev").as_deref().map(parse_net).unwrap_or_default(),
        }
    }
}

fn read(root: &Path, rel: &str) -> Option<String> {
    std::fs::read_to_string(root.join(rel)).ok()
}

// The first "cpu" line of /proc/stat: (busy, total) jiffies.
fn parse_cpu(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let f: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if f.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest is inside user)
    let total: u64 = f.iter().take(8).sum();
    let idle = f[3] + f.get(4).copied().unwrap_or(0);
    Some((total - idle, total))
}

fn cpu_count(stat: &str) -> usize {
    stat.lines().filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit)).count()
}

// (used, total) memory and swap from /proc/meminfo, in bytes.
fn parse_mem(info: &str) -> (Option<(u64, u64)>, Option<(u64, u64)>) {
    let kb = |key: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .map(|k| k * 1024)
    };
    let mem = match (kb("MemTotal"), kb("MemAvailable")) {
        (Some(t), Some(a)) => Some((t.saturating_sub(a), t)),
        _ => None,
    };
    let swap = match (kb("SwapTotal"), kb("SwapFree")) {
        (Some(t), Some(f)) => Some((t.saturating_sub(f), t)),
        _ => None,
    };
    (mem, swap)
}

// iface -> (rx bytes, tx bytes) from /proc/net/dev.
fn parse_net(dev: &str) -> HashMap<String, (u64, u64)> {
    dev.lines()
        .skip(2)
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            Some((name.trim().to_string(), (*f.first()?, *f.get(8)?)))
        })
        .collect()
}

// Each hwmon chip's hottest temperature (the CPU package's on a CPU chip).
fn read_temps(root: &Path) -> Vec<Temp> {
    let mut dirs: Vec<_> = std::fs::read_dir(root.join("sys/class/hwmon")).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    // hwmon10 after hwmon9
    dirs.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()).and_then(|n| n.trim_start_matches("hwmon").parse::<u32>().ok()).unwrap_or(u32::MAX));
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Some(name) = std::fs::read_to_string(dir.join("name")).ok().map(|n| n.trim().to_string()) else { continue };
        let milli = |f: String| std::fs::read_to_string(dir.join(f)).ok().and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v / 1000.0);
        let mut best: Option<(f32, Option<f32>, bool)> = None;
        for i in 1..=64 {
            let Some(c) = milli(format!("temp{i}_input")) else { continue };
            if !(-40.0..200.0).contains(&c) {
                continue;
            }
            let label = std::fs::read_to_string(dir.join(format!("temp{i}_label"))).unwrap_or_default();
            let package = ["Package", "Tctl", "Tdie"].iter().any(|p| label.trim().starts_with(p));
            let high = milli(format!("temp{i}_crit")).or_else(|| milli(format!("temp{i}_max")));
            // a package sensor wins; otherwise the hottest
            let better = match best {
                None => true,
                Some((bc, _, bp)) => package && !bp || package == bp && c > bc,
            };
            if better {
                best = Some((c, high, package));
            }
        }
        let Some((celsius, high, _)) = best else { continue };
        let n = seen.entry(name.clone()).or_insert(0);
        *n += 1;
        let chip = if *n == 1 { name } else { format!("{name}_{n}") };
        out.push(Temp { chip, celsius, high });
    }
    out
}

fn disk_use(path: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid C string and a statvfs to fill
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frag = st.f_frsize as u64;
    let total = st.f_blocks as u64 * frag;
    // used as df shows it: blocks not free; the share is of what users can have
    let used = (st.f_blocks as u64).saturating_sub(st.f_bfree as u64) * frag;
    let avail = st.f_bavail as u64 * frag;
    (total > 0).then_some((used, used + avail))
}

fn sample(root: &Path, prev: Option<&Counters>, disks: &[String]) -> (SystemSample, Counters) {
    let now = Counters::read(root);
    let stat = read(root, "proc/stat").unwrap_or_default();
    let cpu = match (prev.and_then(|p| p.cpu), now.cpu) {
        (Some((b0, t0)), Some((b1, t1))) if t1 > t0 => Some(((b1.saturating_sub(b0)) as f32 / (t1 - t0) as f32).clamp(0.0, 1.0)),
        _ => None,
    };
    let (mem, swap) = read(root, "proc/meminfo").as_deref().map(parse_mem).unwrap_or((None, None));
    let load = read(root, "proc/loadavg").and_then(|l| l.split_whitespace().next()?.parse().ok());
    let uptime_s = read(root, "proc/uptime").and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok()).map(|s| s as u64);
    let mut net = Vec::new();
    if let Some(p) = prev {
        let dt = now.at.duration_since(p.at).as_secs_f64();
        if dt > 0.0 {
            for (name, (rx, tx)) in &now.net {
                let Some((prx, ptx)) = p.net.get(name) else { continue };
                // a physical interface has a device behind it (not lo, bridges, veth...)
                let phys = root.join("sys/class/net").join(name).join("device").exists();
                net.push((name.clone(), rx.saturating_sub(*prx) as f64 / dt, tx.saturating_sub(*ptx) as f64 / dt, phys));
            }
            net.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }
    let s = SystemSample {
        cpu,
        cpus: cpu_count(&stat),
        mem,
        swap,
        load,
        uptime_s,
        temps: read_temps(root),
        net,
        disks: disks.iter().map(|d| (d.clone(), disk_use(d))).collect(),
    };
    (s, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_files() {
        let a = "cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 2 3 4\ncpu1 1 2 3 4\nintr 5\n";
        let b = "cpu  200 0 200 800 100 0 0 0 0 0\n";
        let (b0, t0) = parse_cpu(a).unwrap();
        let (b1, t1) = parse_cpu(b).unwrap();
        assert_eq!(((b1 - b0) as f32 / (t1 - t0) as f32), 2.0 / 3.0);
        assert_eq!(cpu_count(a), 2);
        let (mem, swap) = parse_mem("MemTotal:       32000000 kB\nMemFree: 1 kB\nMemAvailable:   24000000 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n");
        assert_eq!(mem, Some((8_000_000 * 1024, 32_000_000 * 1024)));
        assert_eq!(swap, Some((0, 0)));
        let dev = "Inter-|   Receive  |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  eno2: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n";
        let n = parse_net(dev);
        assert_eq!(n["eno2"], (1000, 2000));
        assert_eq!(n["lo"], (500, 500));
    }

    #[test]
    fn reads_hwmon_chips() {
        let root = std::env::temp_dir().join(format!("apricott-sysmon-{}", std::process::id()));
        let mk = |n: &str, name: &str, temps: &[(u32, i32, &str, Option<i32>)]| {
            let d = root.join("sys/class/hwmon").join(n);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("name"), format!("{name}\n")).unwrap();
            for (i, milli, label, crit) in temps {
                std::fs::write(d.join(format!("temp{i}_input")), milli.to_string()).unwrap();
                if !label.is_empty() {
                    std::fs::write(d.join(format!("temp{i}_label")), label).unwrap();
                }
                if let Some(c) = crit {
                    std::fs::write(d.join(format!("temp{i}_crit")), c.to_string()).unwrap();
                }
            }
        };
        mk("hwmon0", "acpitz", &[(1, 27800, "", None)]);
        mk("hwmon1", "nvme", &[(1, 41850, "Composite", Some(84850)), (2, 45000, "Sensor 1", None)]);
        mk("hwmon2", "nvme", &[(1, 39000, "Composite", Some(84850))]);
        // the package sensor, not the hotter core
        mk("hwmon10", "coretemp", &[(1, 55000, "Package id 0", Some(100000)), (2, 61000, "Core 0", Some(100000))]);
        mk("hwmon3", "broken", &[(1, 999999, "", None)]);
        let t = read_temps(&root);
        let _ = std::fs::remove_dir_all(&root);
        let names: Vec<&str> = t.iter().map(|t| t.chip.as_str()).collect();
        assert_eq!(names, ["acpitz", "nvme", "nvme_2", "coretemp"]);
        assert_eq!(t[1].celsius, 45.0, "the hottest sensor");
        assert_eq!(t[1].high, None, "the hottest sensor's own limit");
        assert_eq!((t[3].celsius, t[3].high), (55.0, Some(100.0)));
    }

    #[test]
    fn samples_this_machine() {
        let prev = Counters::read(Path::new("/"));
        std::thread::sleep(Duration::from_millis(100));
        let (s, _) = sample(Path::new("/"), Some(&prev), &["/".to_string()]);
        assert!(s.cpu.is_some_and(|c| (0.0..=1.0).contains(&c)));
        assert!(s.cpus > 0);
        assert!(s.mem.is_some_and(|(u, t)| u <= t && t > 0));
        assert!(s.uptime_s.is_some());
        assert!(s.disks[0].1.is_some_and(|(u, t)| u <= t));
        assert!(s.net.iter().any(|n| n.0 == "lo" && !n.3), "lo is not physical");
    }

    /// cargo test -p apricott-service print_sample -- --ignored --nocapture
    #[test]
    #[ignore]
    fn print_sample() {
        let prev = Counters::read(Path::new("/"));
        std::thread::sleep(Duration::from_millis(500));
        let (s, _) = sample(Path::new("/"), Some(&prev), &["/".to_string()]);
        for p in apricott_common::data::system_props(&s, &SystemConfig::default()) {
            println!("{:<22} {:<20} {:<12} {:?}", p.id, p.label, p.value, p.level);
        }
    }
}
