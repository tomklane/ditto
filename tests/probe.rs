#[cfg(windows)]
#[test]
fn probe() {
    let s = include_str!("probe.ps1");
    let p = std::env::temp_dir().join("probe.ps1");
    std::fs::write(&p, s).unwrap();
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(p)
        .output()
        .unwrap();
    println!("{}", String::from_utf8_lossy(&o.stdout));
    println!("{}", String::from_utf8_lossy(&o.stderr));
}
