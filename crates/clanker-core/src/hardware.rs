//! Hardware profile: CPU, RAM, OS, GPUs, and a measured tokens/sec benchmark.
//!
//! The full profile is cached in `config/hardware.json`. Each launch computes a quick
//! fingerprint (GPU names, VRAM, driver versions, RAM) and re-profiles only when it changed.

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gpu_unlock::{self, GpuUnlockStatus};
use crate::paths::{read_json, write_json, ClankerPaths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub vendor: GpuVendor,
    pub vram_gb: f64,
    pub driver: String,
    /// GPU compute backends llama.cpp can use on this card: cuda, rocm, metal, vulkan, sycl.
    pub backends: Vec<String>,
    /// Integrated GPUs share system RAM and are not used for model offload.
    pub integrated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Benchmark {
    pub tokens_per_sec: f64,
    pub model_id: String,
    /// Size of the benchmarked model file, used to estimate speed of other models.
    pub model_size_gb: f64,
    pub measured_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub cpu: String,
    pub cores: usize,
    pub threads: usize,
    pub ram_gb: f64,
    pub os: String,
    pub gpus: Vec<Gpu>,
    pub fingerprint: String,
    pub profiled_at: DateTime<Utc>,
    #[serde(default)]
    pub benchmark: Option<Benchmark>,
    #[serde(default)]
    pub gpu_unlock: Vec<GpuUnlockStatus>,
}

impl HardwareProfile {
    /// The discrete GPU with the most VRAM, if any.
    pub fn best_gpu(&self) -> Option<&Gpu> {
        self.gpus
            .iter()
            .filter(|g| !g.integrated)
            .max_by(|a, b| a.vram_gb.total_cmp(&b.vram_gb))
    }

    /// VRAM usable for a model: the best discrete GPU's VRAM minus ~1 GB for the
    /// desktop and KV cache headroom.
    pub fn usable_vram_gb(&self) -> f64 {
        self.best_gpu()
            .map(|g| (g.vram_gb - 1.0).max(0.0))
            .unwrap_or(0.0)
    }

    pub fn is_cpu_only(&self) -> bool {
        self.best_gpu().is_none()
    }

    /// Short human summary such as "AMD Radeon RX 9070 XT 16 GB · 64 GB RAM".
    pub fn summary(&self) -> String {
        match self.best_gpu() {
            Some(g) => format!("{} {:.0} GB · {:.0} GB RAM", g.name, g.vram_gb, self.ram_gb),
            None => format!("CPU only ({}) · {:.0} GB RAM", self.cpu, self.ram_gb),
        }
    }
}

/// Fingerprint of the parts that change which model fits.
pub fn fingerprint(gpus: &[Gpu], ram_gb: f64) -> String {
    let mut parts: Vec<String> = gpus
        .iter()
        .map(|g| format!("{}|{:.1}|{}", g.name, g.vram_gb, g.driver))
        .collect();
    parts.sort();
    let mut h = Sha256::new();
    h.update(parts.join(";"));
    h.update(format!("ram={:.0}", ram_gb));
    hex::encode(&h.finalize()[..12])
}

/// Quick, cheap probe: GPUs and RAM only.
pub fn quick_fingerprint() -> String {
    let gpus = detect_gpus();
    fingerprint(&gpus, detect_ram_gb())
}

fn detect_ram_gb() -> f64 {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.total_memory() as f64 / 1024f64.powi(3)
}

/// Full profile without a benchmark.
pub fn detect() -> HardwareProfile {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let cpu = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown CPU".into());
    let threads = sys.cpus().len().max(1);
    let cores = sysinfo::System::physical_core_count().unwrap_or(threads);
    let ram_gb = sys.total_memory() as f64 / 1024f64.powi(3);
    let os = format!(
        "{} {}",
        sysinfo::System::name().unwrap_or_else(|| std::env::consts::OS.into()),
        sysinfo::System::os_version().unwrap_or_default()
    )
    .trim()
    .to_string();
    let gpus = detect_gpus();
    let gpu_unlock = gpu_unlock::status_for(&gpus, &gpu_unlock::SystemProbe::read());
    HardwareProfile {
        cpu,
        cores,
        threads,
        ram_gb,
        os,
        fingerprint: fingerprint(&gpus, ram_gb),
        gpus,
        profiled_at: Utc::now(),
        benchmark: None,
        gpu_unlock,
    }
}

/// Load the cached profile, re-detecting only if the fingerprint changed.
/// Returns the profile and whether it was (re)built, in which case the caller should
/// re-run the benchmark once a model is loaded. GPU unlock state is re-checked on every
/// launch because a laptop GPU can lose it after sleep.
pub fn load_or_detect(paths: &ClankerPaths) -> Result<(HardwareProfile, bool)> {
    let cached: Option<HardwareProfile> = read_json(&paths.hardware_json())?;
    let fp = quick_fingerprint();
    match cached {
        Some(mut p) if p.fingerprint == fp => {
            p.gpu_unlock = gpu_unlock::status_for(&p.gpus, &gpu_unlock::SystemProbe::read());
            write_json(&paths.hardware_json(), &p)?;
            Ok((p, false))
        }
        _ => {
            let p = detect();
            write_json(&paths.hardware_json(), &p)?;
            Ok((p, true))
        }
    }
}

pub fn save(paths: &ClankerPaths, p: &HardwareProfile) -> Result<()> {
    write_json(&paths.hardware_json(), p)
}

pub fn vendor_from_name(name: &str) -> GpuVendor {
    let n = name.to_ascii_lowercase();
    if n.contains("nvidia") || n.contains("geforce") || n.contains("rtx") || n.contains("quadro") {
        GpuVendor::Nvidia
    } else if n.contains("amd") || n.contains("radeon") {
        GpuVendor::Amd
    } else if n.contains("intel") || n.contains("arc ") {
        GpuVendor::Intel
    } else if n.contains("apple") {
        GpuVendor::Apple
    } else {
        GpuVendor::Other
    }
}

pub fn backends_for(vendor: GpuVendor, os: &str) -> Vec<String> {
    let v: &[&str] = match (vendor, os) {
        (GpuVendor::Nvidia, _) => &["cuda", "vulkan"],
        (GpuVendor::Amd, "linux") => &["rocm", "vulkan"],
        (GpuVendor::Amd, _) => &["vulkan", "rocm"],
        (GpuVendor::Intel, _) => &["vulkan", "sycl"],
        (GpuVendor::Apple, _) => &["metal"],
        (GpuVendor::Other, _) => &["vulkan"],
    };
    v.iter().map(|s| s.to_string()).collect()
}

/// Virtual display adapters (remote desktop, streaming) are not real GPUs.
fn is_virtual_adapter(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "virtual",
        "basic display",
        "basic render",
        "parsec",
        "remote",
        "mirror",
        "idd",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// Integrated GPUs (AMD "Radeon(TM) Graphics", Intel UHD/Iris) share system RAM.
pub fn is_integrated(name: &str, vendor: GpuVendor) -> bool {
    let n = name.to_ascii_lowercase();
    match vendor {
        GpuVendor::Amd => {
            let trimmed = n.replace("(tm)", "").replace("amd", "").trim().to_string();
            trimmed == "radeon graphics" || n.contains("vega") && n.contains("graphics")
        }
        GpuVendor::Intel => n.contains("uhd") || n.contains("iris") || n.contains("hd graphics"),
        GpuVendor::Apple => false,
        _ => false,
    }
}

fn make_gpu(name: String, vram_gb: f64, driver: String) -> Option<Gpu> {
    if name.trim().is_empty() || is_virtual_adapter(&name) {
        return None;
    }
    let vendor = vendor_from_name(&name);
    Some(Gpu {
        integrated: is_integrated(&name, vendor),
        backends: backends_for(vendor, std::env::consts::OS),
        name: name.trim().to_string(),
        vendor,
        vram_gb,
        driver,
    })
}

#[cfg(windows)]
fn detect_gpus() -> Vec<Gpu> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    const CLASS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut out = vec![];
    let Ok(class) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(CLASS) else {
        return out;
    };
    for sub in class.enum_keys().flatten() {
        if !sub.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(k) = class.open_subkey(&sub) else {
            continue;
        };
        let name: String = k.get_value("DriverDesc").unwrap_or_default();
        let driver: String = k.get_value("DriverVersion").unwrap_or_default();
        // qwMemorySize is a 64-bit value; the 32-bit MemorySize caps at 4 GB.
        let bytes: u64 = k
            .get_raw_value("HardwareInformation.qwMemorySize")
            .ok()
            .and_then(|v| {
                v.bytes
                    .get(..8)
                    .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            })
            .or_else(|| {
                k.get_raw_value("HardwareInformation.MemorySize")
                    .ok()
                    .and_then(|v| {
                        v.bytes
                            .get(..4)
                            .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as u64)
                    })
            })
            .unwrap_or(0);
        if let Some(g) = make_gpu(name, bytes as f64 / 1024f64.powi(3), driver) {
            if !out
                .iter()
                .any(|o: &Gpu| o.name == g.name && o.vram_gb == g.vram_gb)
            {
                out.push(g);
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn detect_gpus() -> Vec<Gpu> {
    let mut out = vec![];
    if let Ok(o) = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,driver_version",
            "--format=csv,noheader,nounits",
        ])
        .output()
    {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let f: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
            if f.len() == 3 {
                let mib: f64 = f[1].parse().unwrap_or(0.0);
                if let Some(g) = make_gpu(f[0].to_string(), mib / 1024.0, f[2].to_string()) {
                    out.push(g);
                }
            }
        }
    }
    // AMD/Intel via sysfs.
    if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !n.starts_with("card") || n.contains('-') {
                continue;
            }
            let dev = e.path().join("device");
            let vendor = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
            if vendor.trim() == "0x10de" {
                continue; // NVIDIA handled above
            }
            let vram = std::fs::read_to_string(dev.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            let name = match vendor.trim() {
                "0x1002" => "AMD Radeon GPU",
                "0x8086" => "Intel GPU",
                _ => continue,
            };
            let driver = std::fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_string()))
                .unwrap_or_default();
            if let Some(mut g) = make_gpu(name.into(), vram / 1024f64.powi(3), driver) {
                g.integrated = vram < 1.5 * 1024f64.powi(3);
                out.push(g);
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn detect_gpus() -> Vec<Gpu> {
    // Apple silicon: unified memory; Metal can use roughly two thirds of it.
    let ram = detect_ram_gb();
    if std::env::consts::ARCH == "aarch64" {
        make_gpu("Apple GPU".into(), ram * 0.66, "metal".into())
            .into_iter()
            .collect()
    } else {
        vec![]
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn detect_gpus() -> Vec<Gpu> {
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_and_integrated() {
        assert_eq!(
            vendor_from_name("NVIDIA GeForce RTX 3060"),
            GpuVendor::Nvidia
        );
        assert_eq!(vendor_from_name("AMD Radeon RX 9070 XT"), GpuVendor::Amd);
        assert!(is_integrated("AMD Radeon(TM) Graphics", GpuVendor::Amd));
        assert!(!is_integrated("AMD Radeon RX 9070 XT", GpuVendor::Amd));
        assert!(is_integrated("Intel(R) UHD Graphics 770", GpuVendor::Intel));
        assert!(is_virtual_adapter("Parsec Virtual Display Adapter"));
        assert!(is_virtual_adapter("Microsoft Basic Display Adapter"));
    }

    #[test]
    fn fingerprint_changes_with_hardware() {
        let g = |vram| Gpu {
            name: "NVIDIA GeForce RTX 3060".into(),
            vendor: GpuVendor::Nvidia,
            vram_gb: vram,
            driver: "560.1".into(),
            backends: vec![],
            integrated: false,
        };
        let a = fingerprint(&[g(12.0)], 32.0);
        assert_eq!(a, fingerprint(&[g(12.0)], 32.0));
        assert_ne!(a, fingerprint(&[g(8.0)], 32.0));
        assert_ne!(a, fingerprint(&[g(12.0)], 64.0));
    }

    #[test]
    fn detect_runs_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ClankerPaths::new(dir.path());
        paths.ensure().unwrap();
        let (p1, fresh1) = load_or_detect(&paths).unwrap();
        assert!(fresh1);
        assert!(p1.ram_gb > 0.5 && p1.threads >= 1);
        let (p2, fresh2) = load_or_detect(&paths).unwrap();
        assert!(!fresh2, "same machine, cache must be reused");
        assert_eq!(p1.fingerprint, p2.fingerprint);
    }
}
