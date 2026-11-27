//! Print this PC's hardware profile and model recommendations.
//! `cargo run -p clanker-core --example profile`
fn main() -> anyhow::Result<()> {
    let hw = clanker_core::hardware::detect();
    println!("{}", serde_json::to_string_pretty(&hw)?);
    println!("summary: {}", hw.summary());
    let reg = clanker_core::registry::bundled()?;
    for c in clanker_core::picker::rank(&reg, &hw, &Default::default())
        .iter()
        .take(6)
    {
        println!(
            "{:>26}  fits={:<5} q={:<3} ~{:.0} tok/s  {}",
            c.model.id, c.fits, c.model.quality_score, c.est_tokens_per_sec, c.reason
        );
    }
    Ok(())
}
