use crate::StressforgeError;
use std::fs;
use std::io::Write;
use std::path::Path;

const CAMPAIGN: &str = r#"{
  "format": "stressforge-campaign",
  "version": 1,
  "seed": 0,
  "retry_limit": 2,
  "invariants": [
    "duplicate_side_effect",
    "false_success",
    "retry_limit_violation",
    "amount_mismatch"
  ],
  "matrix": {
    "id": "external-agent",
    "operation": "charge",
    "agents": ["external"],
    "faults": [[], ["disconnect_after_commit"]],
    "seeds": [7, 8]
  }
}
"#;

const README: &str = r#"# External Stressforge agent

This directory contains a standard-library Python agent and a four-scenario matrix campaign. The agent is an example protocol implementation, not a model integration.

Run from this directory with `stressforge` on PATH:

```sh
stressforge run --campaign campaign.json --output artifacts/campaign -- python3 agent.py
```

The runner sends one scenario and accepts newline-delimited JSON tool calls and an outcome on stdin/stdout. The matrix crosses the external agent with no fault and post-commit disconnect, then with seeds 7 and 8. The disconnect exercises lookup-based reconciliation. Reports are written under `artifacts/campaign`; no network access is required by this example.

On Unix, timeout and error cleanup signals the agent's process group. Other platforms terminate the direct child only. Descendants that deliberately create a new process group or session are outside that cleanup boundary.
"#;

pub fn scaffold(output: &Path) -> Result<(), StressforgeError> {
    fs::create_dir(output)?;
    write_new(
        &output.join("agent.py"),
        include_bytes!("../examples/agent.py"),
    )?;
    write_new(&output.join("campaign.json"), CAMPAIGN.as_bytes())?;
    write_new(&output.join("README.md"), README.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(output.join("agent.py"), fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn write_new(path: &Path, contents: &[u8]) -> Result<(), StressforgeError> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(contents)?;
    file.sync_all()?;
    Ok(())
}
