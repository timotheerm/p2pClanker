//! Picks the best model a PC can run.
//!
//! Filter to models where `min_vram_gb` fits usable VRAM (or, CPU-only, where the file
//! fits in RAM with 4 GB spare) and `min_ram_gb` fits RAM, then rank by `quality_score`
//! with estimated tokens/sec as the tie-breaker. A pinned model always wins if it exists.

use serde::{Deserialize, Serialize};

use crate::hardware::HardwareProfile;
use crate::registry::{ModelEntry, ModelRole, Registry, Variant};

/// RAM kept free for the OS and app when running on CPU.
pub const CPU_RAM_SPARE_GB: f64 = 4.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub model: ModelEntry,
    pub fits: bool,
    pub reason: String,
    pub on_gpu: bool,
    pub est_tokens_per_sec: f64,
}

#[derive(Debug, Clone, Default)]
pub struct PickOptions {
    pub role: Option<ModelRole>,
    pub allow_abliterated: bool,
    /// Only abliterated models (for tasks that ask for one).
    pub require_abliterated: bool,
    pub pinned: Option<String>,
}

/// Estimate tokens/sec for `m`. Generation speed is roughly memory bandwidth divided by
/// model size, so scale the measured benchmark by size; without one, use rough
/// per-device constants (GB/s of effective bandwidth).
pub fn estimate_tps(hw: &HardwareProfile, m: &ModelEntry, on_gpu: bool) -> f64 {
    let size = m.size_gb().max(0.1);
    if let Some(b) = &hw.benchmark {
        return b.tokens_per_sec * (b.model_size_gb.max(0.1) / size);
    }
    let bandwidth = if on_gpu { 300.0 } else { 40.0 };
    bandwidth / size
}

pub fn evaluate(hw: &HardwareProfile, m: &ModelEntry) -> Candidate {
    let vram = hw.usable_vram_gb();
    let on_gpu = vram > 0.0 && m.min_vram_gb <= vram;
    // "16 GB" machines report ~15.7 GiB; be lenient only when the GPU holds the weights.
    let ram_ok = m.min_ram_gb <= hw.ram_gb + if on_gpu { 0.5 } else { 0.0 };
    let cpu_ok = m.size_gb() + CPU_RAM_SPARE_GB <= hw.ram_gb;
    let (fits, reason) = if !ram_ok {
        (
            false,
            format!(
                "needs {} GB RAM, this PC has {:.0} GB",
                m.min_ram_gb, hw.ram_gb
            ),
        )
    } else if on_gpu {
        (true, format!("fits in {:.0} GB VRAM", vram))
    } else if hw.is_cpu_only() && cpu_ok {
        (
            true,
            format!(
                "runs on CPU, {:.1} GB file in {:.0} GB RAM",
                m.size_gb(),
                hw.ram_gb
            ),
        )
    } else if hw.is_cpu_only() {
        (
            false,
            format!(
                "{:.1} GB file + {CPU_RAM_SPARE_GB} GB spare exceeds RAM",
                m.size_gb()
            ),
        )
    } else {
        (
            false,
            format!("needs {} GB VRAM, {:.0} GB usable", m.min_vram_gb, vram),
        )
    };
    Candidate {
        est_tokens_per_sec: estimate_tps(hw, m, on_gpu),
        model: m.clone(),
        fits,
        reason,
        on_gpu,
    }
}

/// Every eligible model for the options, best first (non-fitting ones last).
pub fn rank(reg: &Registry, hw: &HardwareProfile, opts: &PickOptions) -> Vec<Candidate> {
    let mut c: Vec<Candidate> = reg
        .models
        .iter()
        .filter(|m| opts.role.map(|r| m.roles.contains(&r)).unwrap_or(true))
        .filter(|m| match m.variant {
            Variant::Abliterated => opts.allow_abliterated,
            Variant::Standard => !opts.require_abliterated,
        })
        .map(|m| evaluate(hw, m))
        .collect();
    c.sort_by(|a, b| {
        b.fits
            .cmp(&a.fits)
            .then(b.model.quality_score.total_cmp(&a.model.quality_score))
            .then(b.est_tokens_per_sec.total_cmp(&a.est_tokens_per_sec))
            .then(a.model.id.cmp(&b.model.id))
    });
    c
}

/// The model to use: the pinned one if present in the registry, else the best fit.
pub fn pick(reg: &Registry, hw: &HardwareProfile, opts: &PickOptions) -> Option<Candidate> {
    if let Some(p) = &opts.pinned {
        if let Some(m) = reg.get(p) {
            if m.variant == Variant::Standard || opts.allow_abliterated {
                return Some(evaluate(hw, m));
            }
        }
    }
    rank(reg, hw, opts).into_iter().find(|c| c.fits)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hardware::{Gpu, GpuVendor, HardwareProfile};
    use chrono::Utc;

    pub fn machine(ram_gb: f64, gpu: Option<(&str, f64)>) -> HardwareProfile {
        let gpus = gpu
            .map(|(n, v)| Gpu {
                name: n.into(),
                vendor: GpuVendor::Nvidia,
                vram_gb: v,
                driver: "1".into(),
                backends: vec!["cuda".into()],
                integrated: false,
            })
            .into_iter()
            .collect::<Vec<_>>();
        HardwareProfile {
            cpu: "test".into(),
            cores: 8,
            threads: 16,
            ram_gb,
            os: "test".into(),
            fingerprint: "x".into(),
            gpus,
            profiled_at: Utc::now(),
            benchmark: None,
            gpu_unlock: vec![],
        }
    }

    fn reg() -> Registry {
        crate::registry::bundled().unwrap()
    }

    #[test]
    fn rtx_3060_12gb_gets_a_14b() {
        let hw = machine(32.0, Some(("NVIDIA GeForce RTX 3060", 12.0)));
        let c = pick(
            &reg(),
            &hw,
            &PickOptions {
                role: Some(ModelRole::Coordinator),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.model.id, "qwen-14b");
        assert!(c.on_gpu);
    }

    #[test]
    fn cpu_only_laptop_gets_a_small_model() {
        // A "16 GB" laptop reports about 15.7 GiB.
        let hw = machine(15.7, None);
        let c = pick(
            &reg(),
            &hw,
            &PickOptions {
                role: Some(ModelRole::Coordinator),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.model.id, "qwen-7b");
        assert!(!c.on_gpu);
        let tiny = machine(7.8, None);
        let c = pick(&reg(), &tiny, &PickOptions::default()).unwrap();
        assert!(
            c.model.size_gb() + CPU_RAM_SPARE_GB <= 7.8,
            "{}",
            c.model.id
        );
    }

    #[test]
    fn big_gpu_gets_the_32b_and_abliterated_is_opt_in() {
        let hw = machine(64.0, Some(("NVIDIA GeForce RTX 4090", 24.0)));
        let all = rank(&reg(), &hw, &PickOptions::default());
        assert!(all.iter().all(|c| c.model.variant == Variant::Standard));
        assert_eq!(all[0].model.id, "qwen-32b");
        let abl = rank(
            &reg(),
            &hw,
            &PickOptions {
                allow_abliterated: true,
                require_abliterated: true,
                ..Default::default()
            },
        );
        assert!(!abl.is_empty() && abl.iter().all(|c| c.model.variant == Variant::Abliterated));
    }

    #[test]
    fn pin_overrides() {
        let hw = machine(64.0, Some(("NVIDIA GeForce RTX 4090", 24.0)));
        let c = pick(
            &reg(),
            &hw,
            &PickOptions {
                pinned: Some("qwen-1.5b".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.model.id, "qwen-1.5b");
    }
}
