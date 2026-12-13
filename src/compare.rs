use crate::{
    validate_scenario, CampaignAgentCounts, CampaignJsonReport, FailureClass, StressforgeError,
    Verdict, CAMPAIGN_REPORT_FORMAT, FORMAT_VERSION, MAX_CAMPAIGN_SCENARIOS,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

pub const MAX_REPORT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScenarioChange {
    pub id: String,
    pub old_failure_classes: Vec<crate::FailureClass>,
    pub new_failure_classes: Vec<crate::FailureClass>,
    pub old_trace_sha256: String,
    pub new_trace_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comparison {
    pub format: String,
    pub version: u32,
    pub newly_failing: Vec<ScenarioChange>,
    pub newly_fixed: Vec<ScenarioChange>,
    pub still_failing: Vec<ScenarioChange>,
    pub definition_changed: Vec<ScenarioChange>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl Comparison {
    pub fn has_regressions(&self) -> bool {
        !self.newly_failing.is_empty()
    }

    pub fn human_summary(&self) -> String {
        let mut output = String::new();
        for (label, values) in [
            ("newly_failing", self.newly_failing.len()),
            ("newly_fixed", self.newly_fixed.len()),
            ("still_failing", self.still_failing.len()),
            ("definition_changed", self.definition_changed.len()),
            ("added", self.added.len()),
            ("removed", self.removed.len()),
        ] {
            output.push_str(&format!("{label}={values}\n"));
        }
        for change in &self.newly_failing {
            output.push_str(&format!("regression={}\n", change.id));
        }
        for change in &self.newly_fixed {
            output.push_str(&format!("fixed={}\n", change.id));
        }
        for change in &self.definition_changed {
            output.push_str(&format!("definition_changed={}\n", change.id));
        }
        output
    }

    pub fn markdown(&self) -> String {
        let mut output = format!(
            "# Stressforge campaign comparison\n\n| Newly failing | Newly fixed | Still failing | Definitions changed | Added | Removed |\n| ---: | ---: | ---: | ---: | ---: | ---: |\n| {} | {} | {} | {} | {} | {} |\n\n## Changes\n\n| Change | Scenario | Old failure classes | New failure classes |\n| --- | --- | --- | --- |\n",
            self.newly_failing.len(),
            self.newly_fixed.len(),
            self.still_failing.len(),
            self.definition_changed.len(),
            self.added.len(),
            self.removed.len()
        );
        for (label, changes) in [
            ("newly failing", &self.newly_failing),
            ("newly fixed", &self.newly_fixed),
            ("still failing", &self.still_failing),
            ("definition changed", &self.definition_changed),
        ] {
            for change in changes {
                let old_classes = change
                    .old_failure_classes
                    .iter()
                    .map(|class| class.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let new_classes = change
                    .new_failure_classes
                    .iter()
                    .map(|class| class.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                output.push_str(&format!(
                    "| {label} | {} | {} | {} |\n",
                    markdown_cell(&change.id),
                    markdown_cell(&old_classes),
                    markdown_cell(&new_classes)
                ));
            }
        }
        output.push_str("\n## Additions and removals\n\n| Change | Scenario |\n| --- | --- |\n");
        for id in &self.added {
            output.push_str(&format!("| added | {} |\n", markdown_cell(id)));
        }
        for id in &self.removed {
            output.push_str(&format!("| removed | {} |\n", markdown_cell(id)));
        }
        output
    }

    pub fn json(&self) -> Result<String, serde_json::Error> {
        let mut encoded = serde_json::to_string_pretty(self)?;
        encoded.push('\n');
        Ok(encoded)
    }
}

fn markdown_cell(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\r' | '\n' => escaped.push(' '),
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.'
            | '!' | '|' | '@' => {
                escaped.push('\\');
                escaped.push(character);
            }
            _ => escaped.push(character),
        }
    }
    escaped
}

pub fn read_campaign_report(path: &Path) -> Result<CampaignJsonReport, StressforgeError> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_REPORT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPORT_BYTES {
        return Err(StressforgeError::InvalidCampaign(format!(
            "campaign report exceeds {MAX_REPORT_BYTES} bytes"
        )));
    }
    let report: CampaignJsonReport = serde_json::from_slice(&bytes)?;
    validate_report(&report)?;
    Ok(report)
}

fn validate_report(report: &CampaignJsonReport) -> Result<(), StressforgeError> {
    if report.format != CAMPAIGN_REPORT_FORMAT {
        return Err(StressforgeError::InvalidFormat(report.format.clone()));
    }
    if report.version != FORMAT_VERSION {
        return Err(StressforgeError::InvalidVersion(report.version));
    }
    if report.results.is_empty() || report.results.len() > MAX_CAMPAIGN_SCENARIOS {
        return Err(StressforgeError::InvalidCampaign(format!(
            "report result count must be between 1 and {MAX_CAMPAIGN_SCENARIOS}"
        )));
    }
    if report.scenarios != report.results.len() {
        return Err(StressforgeError::InvalidCampaign(
            "report scenario count does not match results".to_owned(),
        ));
    }
    let passed = report
        .results
        .iter()
        .filter(|result| result.summary.verdict == Verdict::Pass)
        .count();
    if report.passed != passed || report.failed != report.results.len() - passed {
        return Err(StressforgeError::InvalidCampaign(
            "report pass/fail counts do not match results".to_owned(),
        ));
    }
    let declared = report
        .results
        .iter()
        .filter_map(|result| result.scenario.invariants.as_ref())
        .flat_map(|invariants| invariants.iter().copied())
        .collect::<BTreeSet<_>>();
    let select_default = report
        .results
        .iter()
        .any(|result| result.scenario.invariants.is_none());
    let expected_selected = FailureClass::ALL
        .into_iter()
        .filter(|class| {
            (select_default && FailureClass::DEFAULT.contains(class)) || declared.contains(class)
        })
        .collect::<Vec<_>>();
    if report.selected_invariants != expected_selected {
        return Err(StressforgeError::InvalidCampaign(
            "selected invariants do not match report scenarios".to_owned(),
        ));
    }
    let mut ids = BTreeSet::new();
    let mut agents = BTreeMap::<_, CampaignAgentCounts>::new();
    let mut class_counts = BTreeMap::<FailureClass, u32>::new();
    for result in &report.results {
        validate_scenario(&result.scenario)?;
        if !ids.insert(result.scenario.id.clone()) {
            return Err(StressforgeError::InvalidCampaign(format!(
                "duplicate report scenario ID: {}",
                result.scenario.id
            )));
        }
        if result.trace_sha256.len() != 64
            || !result
                .trace_sha256
                .chars()
                .all(|character| character.is_ascii_digit() || matches!(character, 'a'..='f'))
        {
            return Err(StressforgeError::InvalidCampaign(format!(
                "invalid trace hash for scenario {}",
                result.scenario.id
            )));
        }
        let failed = !result.summary.failure_classes.is_empty();
        if (result.summary.verdict == Verdict::Fail) != failed {
            return Err(StressforgeError::InvalidCampaign(format!(
                "verdict and failure classes diverge for {}",
                result.scenario.id
            )));
        }
        let unique_classes = result
            .summary
            .failure_classes
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        if unique_classes.len() != result.summary.failure_classes.len()
            || unique_classes
                .iter()
                .any(|class| !report.selected_invariants.contains(class))
        {
            return Err(StressforgeError::InvalidCampaign(format!(
                "invalid failure classes for {}",
                result.scenario.id
            )));
        }
        let expected_reproduction = failed.then(|| format!("{}.fault", result.scenario.id));
        if result.reproduction != expected_reproduction {
            return Err(StressforgeError::InvalidCampaign(format!(
                "reproduction metadata does not match verdict for {}",
                result.scenario.id
            )));
        }
        let agent = agents.entry(result.scenario.agent).or_default();
        if failed {
            agent.failed += 1;
        } else {
            agent.passed += 1;
        }
        for class in &result.summary.failure_classes {
            *class_counts.entry(*class).or_default() += 1;
        }
    }
    if report.agents != agents {
        return Err(StressforgeError::InvalidCampaign(
            "per-agent counts do not match report results".to_owned(),
        ));
    }
    for class in FailureClass::ALL {
        let expected = report
            .selected_invariants
            .contains(&class)
            .then(|| class_counts.get(&class).copied().unwrap_or(0));
        let actual = report.failure_classes.get(&class).copied().flatten();
        if actual != expected {
            return Err(StressforgeError::InvalidCampaign(
                "failure-class counts do not match report results".to_owned(),
            ));
        }
    }
    Ok(())
}

pub fn compare_reports(old: &CampaignJsonReport, new: &CampaignJsonReport) -> Comparison {
    let old_by_id = old
        .results
        .iter()
        .map(|result| (result.scenario.id.as_str(), result))
        .collect::<BTreeMap<_, _>>();
    let new_by_id = new
        .results
        .iter()
        .map(|result| (result.scenario.id.as_str(), result))
        .collect::<BTreeMap<_, _>>();
    let mut newly_failing = Vec::new();
    let mut newly_fixed = Vec::new();
    let mut still_failing = Vec::new();
    let mut definition_changed = Vec::new();
    for (id, old_result) in &old_by_id {
        let Some(new_result) = new_by_id.get(id) else {
            continue;
        };
        let change = || ScenarioChange {
            id: (*id).to_owned(),
            old_failure_classes: old_result.summary.failure_classes.clone(),
            new_failure_classes: new_result.summary.failure_classes.clone(),
            old_trace_sha256: old_result.trace_sha256.clone(),
            new_trace_sha256: new_result.trace_sha256.clone(),
        };
        let mut old_definition = old_result.scenario.clone();
        let mut new_definition = new_result.scenario.clone();
        old_definition
            .invariants
            .get_or_insert_with(|| FailureClass::DEFAULT.to_vec());
        new_definition
            .invariants
            .get_or_insert_with(|| FailureClass::DEFAULT.to_vec());
        if old_definition != new_definition {
            definition_changed.push(change());
        }
        match (old_result.summary.verdict, new_result.summary.verdict) {
            (Verdict::Pass, Verdict::Fail) => newly_failing.push(change()),
            (Verdict::Fail, Verdict::Pass) => newly_fixed.push(change()),
            (Verdict::Fail, Verdict::Fail) => still_failing.push(change()),
            (Verdict::Pass, Verdict::Pass) => {}
        }
    }
    Comparison {
        format: "stressforge-report-comparison".to_owned(),
        version: 1,
        newly_failing,
        newly_fixed,
        still_failing,
        definition_changed,
        added: new_by_id
            .keys()
            .filter(|id| !old_by_id.contains_key(**id))
            .map(|id| (*id).to_owned())
            .collect(),
        removed: old_by_id
            .keys()
            .filter(|id| !new_by_id.contains_key(**id))
            .map(|id| (*id).to_owned())
            .collect(),
    }
}
