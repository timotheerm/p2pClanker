//! Per-task election: the strongest online PC coordinates, the next few work.
//!
//! `score = model quality × tokens/sec × uptime factor`. Ties go to the lowest node ID
//! so every node computes the same order.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contender {
    /// Node ID (hex). The local PC is included too.
    pub node_id: String,
    pub display_name: String,
    pub is_self: bool,
    pub quality: f64,
    pub tokens_per_sec: f64,
    pub uptime_secs: u64,
    pub allow_abliterated: bool,
    pub abliterated_ready: bool,
}

/// Nodes that just came online are less likely to stay for the whole task.
/// Ramps from 0.5 to 1.0 over the first 30 minutes.
pub fn uptime_factor(uptime_secs: u64) -> f64 {
    0.5 + 0.5 * (uptime_secs as f64 / 1800.0).min(1.0)
}

pub fn score(c: &Contender) -> f64 {
    c.quality.max(0.0) * c.tokens_per_sec.max(0.0) * uptime_factor(c.uptime_secs)
}

/// All contenders, best first, deterministic.
pub fn order(mut cs: Vec<Contender>) -> Vec<Contender> {
    cs.sort_by(|a, b| {
        score(b)
            .total_cmp(&score(a))
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    cs
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Election {
    pub coordinator: Contender,
    pub workers: Vec<Contender>,
    /// Remaining contenders, best first, used as fall-backs.
    pub reserves: Vec<Contender>,
}

/// Elect a coordinator and up to `max_workers` workers.
pub fn elect(cs: Vec<Contender>, max_workers: usize) -> Option<Election> {
    let mut it = order(cs).into_iter();
    let coordinator = it.next()?;
    let rest: Vec<Contender> = it.collect();
    let n = max_workers.min(rest.len());
    Some(Election {
        coordinator,
        workers: rest[..n].to_vec(),
        reserves: rest[n..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, q: f64, tps: f64, up: u64) -> Contender {
        Contender {
            node_id: id.into(),
            display_name: id.into(),
            is_self: false,
            quality: q,
            tokens_per_sec: tps,
            uptime_secs: up,
            allow_abliterated: false,
            abliterated_ready: false,
        }
    }

    #[test]
    fn strongest_coordinates_and_ties_are_deterministic() {
        let e = elect(
            vec![
                c("bb", 66.0, 40.0, 3600),
                c("aa", 74.0, 40.0, 3600),
                c("cc", 30.0, 50.0, 3600),
            ],
            5,
        )
        .unwrap();
        assert_eq!(e.coordinator.node_id, "aa");
        assert_eq!(
            e.workers
                .iter()
                .map(|w| w.node_id.as_str())
                .collect::<Vec<_>>(),
            vec!["bb", "cc"]
        );

        let tie = elect(
            vec![c("zz", 50.0, 10.0, 3600), c("aa", 50.0, 10.0, 3600)],
            1,
        )
        .unwrap();
        assert_eq!(tie.coordinator.node_id, "aa");
        let tie2 = elect(
            vec![c("aa", 50.0, 10.0, 3600), c("zz", 50.0, 10.0, 3600)],
            1,
        )
        .unwrap();
        assert_eq!(tie, tie2, "order of input does not matter");
    }

    #[test]
    fn uptime_matters_and_workers_are_capped() {
        assert_eq!(uptime_factor(0), 0.5);
        assert_eq!(uptime_factor(10_000), 1.0);
        let e = elect(vec![c("new", 70.0, 50.0, 0), c("old", 60.0, 50.0, 3600)], 0).unwrap();
        assert_eq!(e.coordinator.node_id, "old");
        assert!(e.workers.is_empty());
        assert_eq!(e.reserves.len(), 1);
        assert!(elect(vec![], 3).is_none());
    }
}
