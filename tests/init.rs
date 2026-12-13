use std::fs;
use std::process::Command;

#[test]
fn help_lists_scaffolding_comparison_flags_and_exit_codes() {
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let help = Command::new(binary).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("init"));
    assert!(help.contains(
        "Exit codes: 0 success; 1 operational or validation error; 2 CLI usage error; 3"
    ));
    let compare = Command::new(binary)
        .args(["compare", "--help"])
        .output()
        .unwrap();
    assert!(compare.status.success());
    let compare = String::from_utf8(compare.stdout).unwrap();
    for flag in ["--markdown", "--fail-on-removed", "--fail-on-changed"] {
        assert!(compare.contains(flag), "missing {flag}: {compare}");
    }
}

#[test]
fn init_scaffolds_a_deterministic_runnable_project_and_refuses_overwrites() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    stressforge::init::scaffold(&first).unwrap();
    stressforge::init::scaffold(&second).unwrap();
    for name in ["agent.py", "campaign.json", "README.md"] {
        assert_eq!(
            fs::read(first.join(name)).unwrap(),
            fs::read(second.join(name)).unwrap()
        );
    }
    let scenarios = stressforge::load_campaign(&first.join("campaign.json")).unwrap();
    assert_eq!(scenarios.len(), 4);
    assert!(scenarios
        .iter()
        .all(|scenario| scenario.agent == stressforge::AgentKind::External));

    let sentinel = first.join("agent.py");
    let before = fs::read(&sentinel).unwrap();
    assert!(stressforge::init::scaffold(&first).is_err());
    assert_eq!(fs::read(&sentinel).unwrap(), before);
    fs::write(first.join("sentinel"), b"preserve").unwrap();
    assert!(stressforge::init::scaffold(&first).is_err());
    assert_eq!(fs::read(first.join("sentinel")).unwrap(), b"preserve");

    if !Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .current_dir(&first)
        .args([
            "run",
            "--campaign",
            "campaign.json",
            "--output",
            "artifacts/campaign",
            "--",
        ])
        .arg("python3")
        .arg("agent.py")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report =
        stressforge::compare::read_campaign_report(&first.join("artifacts/campaign/report.json"))
            .unwrap();
    assert_eq!(report.scenarios, 4);
    assert_eq!(report.passed, 4);
}

#[cfg(unix)]
#[test]
fn init_refuses_a_symbolic_link_destination() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target");
    let output = directory.path().join("linked");
    fs::create_dir(&target).unwrap();
    symlink(&target, &output).unwrap();
    assert!(stressforge::init::scaffold(&output).is_err());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    assert!(output.is_symlink());
}
