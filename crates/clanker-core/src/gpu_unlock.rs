//! Tracks (never installs) zagitta/gpu-unlock, a Linux kernel module that lifts NVIDIA's
//! half-rate cap on FP16/BF16/TF32 tensor math.
//!
//! The app only reads state: whether the `gpu_unlock` module is loaded, whether
//! `gpu_unlock.targets=` is on the kernel command line, and what the kernel log says.
//! Installing it needs root and a bootloader edit, so the app links to the repo's guide.
//! Windows has only a third-party port the author warns about, so the app never
//! recommends it there. For llama.cpp with quantized GGUF models the gain is small
//! (0 to 15% prefill, none for generation), so the panel is informational.

use serde::{Deserialize, Serialize};

use crate::hardware::{Gpu, GpuVendor};

pub const GUIDE_URL: &str = "https://github.com/zagitta/gpu-unlock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    /// RTX 30 (Ampere): stable, many user reports.
    Stable,
    /// RTX 20 (Turing) and RTX 40 (Ada): at your own risk.
    Experimental,
    /// RTX 50 (Blackwell): option hidden.
    NotSupported,
    /// Not an NVIDIA RTX GPU, or not on Linux.
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlockState {
    Applied,
    NotApplied,
    AppliedButReset,
    /// Could not tell (not Linux, or logs unreadable).
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuUnlockStatus {
    pub gpu: String,
    pub series: String,
    pub support: Support,
    pub laptop: bool,
    pub state: UnlockState,
    /// Whether the UI should show the option at all.
    pub show_option: bool,
    pub advice: String,
    pub guide_url: String,
}

/// Raw system facts the status is computed from. Read once per launch.
#[derive(Debug, Clone, Default)]
pub struct SystemProbe {
    pub os: String,
    /// Contents of `/proc/modules`.
    pub modules: String,
    /// Contents of `/proc/cmdline`.
    pub cmdline: String,
    /// `journalctl -k -b` lines mentioning gpu_unlock (or dmesg fallback).
    pub kernel_log: String,
    /// Chassis looks like a laptop.
    pub laptop: bool,
}

impl SystemProbe {
    pub fn read() -> Self {
        let os = std::env::consts::OS.to_string();
        if os != "linux" {
            return Self {
                os,
                laptop: detect_laptop(),
                ..Default::default()
            };
        }
        let rd = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let log = std::process::Command::new("journalctl")
            .args(["-k", "-b", "--no-pager", "-g", "gpu_unlock"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::process::Command::new("dmesg")
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            })
            .unwrap_or_default();
        Self {
            os,
            modules: rd("/proc/modules"),
            cmdline: rd("/proc/cmdline"),
            kernel_log: log
                .lines()
                .filter(|l| l.contains("gpu_unlock"))
                .collect::<Vec<_>>()
                .join("\n"),
            laptop: detect_laptop(),
        }
    }
}

fn detect_laptop() -> bool {
    #[cfg(target_os = "linux")]
    {
        // SMBIOS chassis types 8,9,10,14,31,32 are portables.
        let t = std::fs::read_to_string("/sys/class/dmi/id/chassis_type").unwrap_or_default();
        matches!(t.trim(), "8" | "9" | "10" | "14" | "31" | "32")
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Classify an NVIDIA GPU name into (series label, support level).
pub fn classify(name: &str) -> (String, Support) {
    let n = name.to_ascii_uppercase();
    let Some(idx) = n.find("RTX") else {
        return ("other".into(), Support::NotApplicable);
    };
    let digits: String = n[idx + 3..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() < 4 {
        // Workstation names such as "RTX A4000" or "RTX 6000 Ada" are out of scope.
        return ("other".into(), Support::NotApplicable);
    }
    match &digits[..2] {
        "20" => ("RTX 20 (Turing)".into(), Support::Experimental),
        "30" => ("RTX 30 (Ampere)".into(), Support::Stable),
        "40" => ("RTX 40 (Ada)".into(), Support::Experimental),
        "50" => ("RTX 50 (Blackwell)".into(), Support::NotSupported),
        _ => ("other".into(), Support::NotApplicable),
    }
}

/// Read the unlock state from the probe (Linux only).
pub fn read_state(p: &SystemProbe) -> UnlockState {
    if p.os != "linux" {
        return UnlockState::Unknown;
    }
    let loaded = p
        .modules
        .lines()
        .any(|l| l.split_whitespace().next() == Some("gpu_unlock"));
    let on_cmdline = p
        .cmdline
        .split_whitespace()
        .any(|a| a.starts_with("gpu_unlock.targets="));
    if !loaded && !on_cmdline {
        return UnlockState::NotApplied;
    }
    // Walk the log in order: the last relevant event wins.
    let mut state = UnlockState::NotApplied;
    for line in p.kernel_log.lines() {
        let l = line.to_ascii_lowercase();
        if !l.contains("gpu_unlock") {
            continue;
        }
        let bad = [
            "reset",
            "powered down",
            "power off",
            "skipp",
            "refus",
            "fail",
            "error",
        ]
        .iter()
        .any(|k| l.contains(k));
        if l.contains("unlocked") && !bad {
            state = UnlockState::Applied;
        } else if bad && state == UnlockState::Applied {
            state = UnlockState::AppliedButReset;
        }
    }
    state
}

pub fn status_for(gpus: &[Gpu], probe: &SystemProbe) -> Vec<GpuUnlockStatus> {
    let state = read_state(probe);
    gpus.iter()
        .filter(|g| g.vendor == GpuVendor::Nvidia)
        .map(|g| {
            let (series, mut support) = classify(&g.name);
            let laptop = probe.laptop || g.name.to_ascii_lowercase().contains("laptop");
            if probe.os != "linux" && support != Support::NotApplicable {
                support = if probe.os == "windows" { Support::NotApplicable } else { support };
            }
            let (show_option, advice) = match (probe.os.as_str(), support) {
                ("linux", Support::Stable) => (true, "Safe to apply. Follow the guide; the app never installs it for you.".to_string()),
                ("linux", Support::Experimental) => (true, "Experimental on this series: at your own risk.".to_string()),
                ("linux", Support::NotSupported) => (false, "Not supported on RTX 50.".to_string()),
                ("windows", _) => (false, "Linux only. The Windows port is third-party and not recommended.".to_string()),
                _ => (false, "Not applicable to this GPU.".to_string()),
            };
            let advice = if laptop && show_option {
                format!("{advice} Laptop: the unlock resets if the GPU powers down; re-checked after wake.")
            } else {
                advice
            };
            GpuUnlockStatus {
                gpu: g.name.clone(),
                series,
                support,
                laptop,
                state: if probe.os == "linux" { state } else { UnlockState::Unknown },
                show_option,
                advice: format!("{advice} Expected gain for llama.cpp GGUF: 0-15% prefill, none for generation."),
                guide_url: GUIDE_URL.into(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{Gpu, GpuVendor};

    fn nv(name: &str) -> Gpu {
        Gpu {
            name: name.into(),
            vendor: GpuVendor::Nvidia,
            vram_gb: 12.0,
            driver: "x".into(),
            backends: vec![],
            integrated: false,
        }
    }

    #[test]
    fn series_table_matches_design() {
        assert_eq!(classify("NVIDIA GeForce RTX 3060").1, Support::Stable);
        assert_eq!(
            classify("NVIDIA GeForce RTX 2080 Ti").1,
            Support::Experimental
        );
        assert_eq!(classify("NVIDIA GeForce RTX 4090").1, Support::Experimental);
        assert_eq!(classify("NVIDIA GeForce RTX 5090").1, Support::NotSupported);
        assert_eq!(classify("NVIDIA RTX A4000").1, Support::NotApplicable);
        assert_eq!(classify("AMD Radeon RX 9070 XT").1, Support::NotApplicable);
    }

    #[test]
    fn linux_states() {
        let mut p = SystemProbe {
            os: "linux".into(),
            ..Default::default()
        };
        assert_eq!(read_state(&p), UnlockState::NotApplied);
        p.modules = "gpu_unlock 16384 0 - Live 0x0\nnvidia 1 0".into();
        p.cmdline = "quiet gpu_unlock.targets=all".into();
        p.kernel_log = "[1.0] gpu_unlock: 0000:21:00.0 unlocked".into();
        assert_eq!(read_state(&p), UnlockState::Applied);
        p.kernel_log
            .push_str("\n[99.0] gpu_unlock: 0000:21:00.0 powered down, reset");
        assert_eq!(read_state(&p), UnlockState::AppliedButReset);
        p.kernel_log
            .push_str("\n[120.0] gpu_unlock: 0000:21:00.0 unlocked");
        assert_eq!(read_state(&p), UnlockState::Applied);
    }

    #[test]
    fn behaviour_per_platform() {
        let linux = SystemProbe {
            os: "linux".into(),
            ..Default::default()
        };
        let s = status_for(&[nv("NVIDIA GeForce RTX 3060")], &linux);
        assert!(s[0].show_option && s[0].advice.starts_with("Safe to apply"));
        let s = status_for(&[nv("NVIDIA GeForce RTX 5080")], &linux);
        assert!(!s[0].show_option, "RTX 50 hides the option");
        let laptop = SystemProbe {
            laptop: true,
            ..linux.clone()
        };
        let s = status_for(&[nv("NVIDIA GeForce RTX 4070 Laptop GPU")], &laptop);
        assert!(s[0].laptop && s[0].advice.contains("resets"));
        let win = SystemProbe {
            os: "windows".into(),
            ..Default::default()
        };
        let s = status_for(&[nv("NVIDIA GeForce RTX 3060")], &win);
        assert!(!s[0].show_option && s[0].state == UnlockState::Unknown);
    }
}
