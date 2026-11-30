//! Dataset integrity, `--masked` and declared mark times through the real
//! binary. No model and no network.

use std::fmt::Write as _;
use std::process::{Command, Output};

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sharpebench"))
        .args(args)
        .output()
        .expect("the CLI runs")
}

fn data(name: &str) -> String {
    format!("{}/../../data/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn ok(args: &[&str]) {
    let out = cli(args);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn refused(args: &[&str]) -> String {
    let out = cli(args);
    assert_ne!(out.status.code(), Some(0), "{args:?} was accepted");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn synthetic_csv() -> Vec<u8> {
    let mut csv = String::from("date,symbol,close\n");
    for bar in 0..48 {
        let close = 100 + bar + 3 * (bar % 2);
        writeln!(csv, "d{bar:02},TEST,{close}").unwrap();
    }
    csv.into_bytes()
}

#[test]
fn a_dataset_without_a_checksum_or_with_a_matching_record_loads_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("input data.csv");
    let sidecar = dir.path().join("input data.csv.sha256");
    let trajectory = dir.path().join("trajectory.json");
    let bytes = synthetic_csv();
    std::fs::write(&csv, &bytes).unwrap();
    let args = [
        "capture",
        "momentum",
        trajectory.to_str().unwrap(),
        "--data",
        csv.to_str().unwrap(),
    ];
    ok(&args);
    let unchecked = std::fs::read(&trajectory).unwrap();
    let digest = sharpebench_attest::content_digest(&bytes).to_ascii_uppercase();
    std::fs::write(&sidecar, format!("{digest}  input data.csv\r\n")).unwrap();
    ok(&args);
    assert_eq!(std::fs::read(&trajectory).unwrap(), unchecked);
}

#[test]
fn a_mismatched_or_invalid_checksum_refuses_before_emitting_results() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("input.csv");
    let sidecar = dir.path().join("input.csv.sha256");
    let mut bytes = synthetic_csv();
    let digest = sharpebench_attest::content_digest(&bytes);
    // The added blank line does not alter the parsed dataset, but it does
    // alter the exact input the sidecar binds.
    bytes.push(b'\n');
    std::fs::write(&csv, &bytes).unwrap();
    let exact = sharpebench_attest::content_digest(&bytes);
    for (record, message) in [
        (
            format!("{digest}  input.csv\n"),
            "dataset checksum mismatch",
        ),
        ("bad-hash\n".into(), "invalid dataset checksum"),
        (format!("{exact}\n{exact}\n"), "invalid dataset checksum"),
        ("x".repeat(4097), "exceeds 4096 bytes"),
    ] {
        std::fs::write(&sidecar, record).unwrap();
        let out = cli(&["run", "--data", csv.to_str().unwrap(), "--json"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{message}: {err}");
        assert!(out.stdout.is_empty(), "{message}: emitted results");
        assert!(
            err.contains(message) && err.contains("input.csv.sha256"),
            "{err}"
        );
    }
}

#[test]
fn a_masked_capture_verifies_only_against_the_masked_data() {
    let dir = std::env::temp_dir().join(format!("sb-masked-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let traj = dir.join("traj.json");
    let traj = traj.to_str().unwrap();
    let csv = data("us-indices-1d.csv");
    ok(&["capture", "momentum", traj, "--data", &csv, "--masked"]);
    let text = std::fs::read_to_string(traj).unwrap();
    assert!(text.contains("ASSET_000") && !text.contains("\"SPX\""));
    ok(&["verify-trajectory", traj, "--data", &csv, "--masked"]);
    let err = refused(&["verify-trajectory", traj, "--data", &csv]);
    assert!(err.contains("dataset"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn commodities_need_a_declared_fill_delay() {
    let dir = std::env::temp_dir().join(format!("sb-marks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let traj = dir.join("traj.json");
    let traj = traj.to_str().unwrap();
    let csv = data("commodities-1d.csv");
    let err = refused(&["capture", "momentum", traj, "--data", &csv]);
    assert!(err.contains("BRENT is marked before WTI"), "{err}");
    let err = refused(&["run", "--data", &csv]);
    assert!(err.contains("BRENT is marked before WTI"), "{err}");
    ok(&[
        "capture",
        "momentum",
        traj,
        "--data",
        &csv,
        "--fill-delay-bars",
        "1",
    ]);
    ok(&[
        "verify-trajectory",
        traj,
        "--data",
        &csv,
        "--fill-delay-bars",
        "1",
    ]);
    let err = refused(&[
        "capture",
        "momentum",
        traj,
        "--data",
        &csv,
        "--fill-delay-bars",
        "0",
    ]);
    assert!(err.contains("at least 1"), "{err}");
    // Datasets without a sheet are unaffected.
    ok(&[
        "capture",
        "momentum",
        traj,
        "--data",
        &data("fx-majors-1d.csv"),
    ]);
    std::fs::remove_dir_all(&dir).unwrap();
}
