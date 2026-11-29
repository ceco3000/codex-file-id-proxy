use std::process::Command;

#[test]
#[ignore = "driven by scripts/resource-regression.sh"]
fn peak_rss_stays_under_budget() {
    let output = Command::new("bash")
        .arg("scripts/resource-regression.sh")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.success(),
        "resource regression failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let peak_mib: f64 = stdout
        .lines()
        .find_map(|line| line.strip_prefix("peak_rss_mib="))
        .expect("missing peak_rss_mib")
        .parse()
        .unwrap();
    assert!(
        peak_mib <= 256.0,
        "peak RSS exceeded budget: {peak_mib} MiB"
    );
    assert!(stdout.lines().any(|line| line == "images=8"));
    assert!(
        stdout
            .lines()
            .any(|line| line == "image_bytes_per_image=4194304")
    );
    assert!(stdout.lines().any(|line| line == "upstream_base64=0"));
    assert!(stdout.lines().any(|line| line == "upstream_file_ids=8"));
}
