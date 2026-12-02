#![forbid(unsafe_code)]

//! Writes the power ladder's size and power table as JSON on stdout.
//!
//! `power-ladder [seeds]` measures seeds `0..seeds` (default 300). The
//! committed table is `docs/studies/power-ladder/size-power.json`.

fn main() {
    let seeds: u64 = std::env::args()
        .nth(1)
        .map(|a| a.parse().expect("seeds is a count"))
        .unwrap_or(300);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let table = sharpebench_joint_gate::power_ladder::size_power(0..seeds, threads);
    println!(
        "{}",
        serde_json::to_string_pretty(&table).expect("the table serializes")
    );
}
