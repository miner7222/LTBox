//! Local ABL analysis results: row issues, selected AVB public key, and CSV.

use std::path::{Path, PathBuf};

use ltbox_patch::abl::{
    AblAnalysis, AblVulnerabilities, EfispLoad, PatchState, RollbackProtection,
};
use ltbox_patch::key_map::KeyClass;

/// Known issues shown in the bootloader analysis result, in the displayed
/// case-insensitive alphabetical order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AblIssue {
    CmdlineInjection,
    Efisp,
    NoAvb,
}

impl AblIssue {
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::CmdlineInjection => "adv_abl_issue_cmdline",
            Self::Efisp => "adv_abl_issue_efisp",
            Self::NoAvb => "adv_abl_issue_no_avb",
        }
    }

    /// Full CVE list copied when the chip is clicked.
    pub(crate) fn cves(self) -> &'static str {
        match self {
            Self::CmdlineInjection => "CVE-2026-24087, CVE-2026-24089",
            Self::Efisp => "CVE-2026-24088",
            Self::NoAvb => "CVE-2026-24090",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AblAnalysisRow {
    pub(crate) path: PathBuf,
    pub(crate) result: Result<AblAnalysis, String>,
}

impl AblAnalysisRow {
    pub(crate) fn file_name(&self) -> String {
        path_file_name(&self.path)
    }

    pub(crate) fn issues(&self) -> Vec<AblIssue> {
        self.result.as_ref().map(row_issues).unwrap_or_default()
    }

    pub(crate) fn rollback_protection(&self) -> Option<RollbackProtection> {
        self.result
            .as_ref()
            .ok()
            .map(|analysis| analysis.rollback_protection)
    }

    /// `Model (codename)` when the ABL names either identity.
    pub(crate) fn device_label(&self) -> Option<String> {
        let analysis = self.result.as_ref().ok()?;
        match (analysis.device_model, analysis.device_codename) {
            (Some(model), Some(codename)) => Some(format!("{model} ({codename})")),
            (Some(model), None) => Some(model.to_string()),
            (None, Some(codename)) => Some(codename.to_string()),
            (None, None) => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AblAnalysisReport {
    pub(crate) rows: Vec<AblAnalysisRow>,
}

impl AblAnalysisReport {
    pub(crate) fn with_known_issues(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| !row.issues().is_empty())
            .count()
    }

    /// Stable English CSV used by the Export CSV action. Error rows keep the
    /// file and path columns and fill the rest with empty values plus `error`.
    pub(crate) fn csv(&self) -> String {
        const HEADER: &str = "file,path,model,codename,rollback_protection,size,sha256,efisp_load,no_avb,cmdline_injection,cmdline_gpu_preemption,cmdline_hw_fence,avb_key_name,avb_key_sha1,avb_key_bits,avb_key_references,all_valid_avb_key_sha1,error";
        let mut output = String::from(HEADER);
        output.push('\n');
        for row in &self.rows {
            let file = row.file_name();
            let path = row.path.display().to_string();
            let fields: Vec<String> = match &row.result {
                Ok(analysis) => {
                    let vulnerabilities = &analysis.vulnerabilities;
                    let selected = analysis.avb_key_sha1.as_deref().unwrap_or_default();
                    let bits = analysis
                        .avb_key_bits
                        .map(|value| value.to_string())
                        .unwrap_or_default();
                    let references = analysis
                        .avb_key_references
                        .map(|value| value.to_string())
                        .unwrap_or_default();
                    let all_keys = analysis
                        .avb_keys
                        .iter()
                        .map(|key| key.sha1.as_str())
                        .collect::<Vec<_>>()
                        .join(";");
                    vec![
                        file,
                        path,
                        analysis.device_model.unwrap_or_default().to_string(),
                        analysis.device_codename.unwrap_or_default().to_string(),
                        rollback_protection_value(analysis.rollback_protection).to_string(),
                        analysis.file_size.to_string(),
                        analysis.sha256.clone(),
                        efisp_load_value(analysis.efisp_load).to_string(),
                        patch_state_value(vulnerabilities.no_avb).to_string(),
                        cmdline_injection_value(vulnerabilities).to_string(),
                        patch_state_value(vulnerabilities.cmdline_gpu_preemption).to_string(),
                        patch_state_value(vulnerabilities.cmdline_hw_fence).to_string(),
                        key_class_value(analysis.avb_key_class).to_string(),
                        selected.to_string(),
                        bits,
                        references,
                        all_keys,
                        String::new(),
                    ]
                }
                Err(error) => {
                    // Blank every analysis column between path and error.
                    let mut fields = vec![file, path];
                    fields.resize(HEADER.split(',').count() - 1, String::new());
                    fields.push(error.clone());
                    fields
                }
            };
            let encoded: Vec<String> = fields.iter().map(|field| csv_field(field)).collect();
            output.push_str(&encoded.join(","));
            output.push('\n');
        }
        output
    }
}

pub(crate) fn path_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

fn row_issues(analysis: &AblAnalysis) -> Vec<AblIssue> {
    let mut issues = Vec::new();
    if analysis.vulnerabilities.cmdline_injection() {
        issues.push(AblIssue::CmdlineInjection);
    }
    if analysis.efisp_load == EfispLoad::Yes {
        issues.push(AblIssue::Efisp);
    }
    if analysis.vulnerabilities.no_avb == PatchState::Vulnerable {
        issues.push(AblIssue::NoAvb);
    }
    issues
}

fn cmdline_injection_value(vulnerabilities: &AblVulnerabilities) -> &'static str {
    if vulnerabilities.cmdline_injection() {
        "vulnerable"
    } else if vulnerabilities.cmdline_gpu_preemption == PatchState::Patched
        || vulnerabilities.cmdline_hw_fence == PatchState::Patched
    {
        "patched"
    } else {
        "not_present"
    }
}

fn rollback_protection_value(value: RollbackProtection) -> &'static str {
    match value {
        RollbackProtection::Yes => "yes",
        RollbackProtection::No => "no",
        RollbackProtection::Undetermined => "undetermined",
    }
}

fn efisp_load_value(value: EfispLoad) -> &'static str {
    match value {
        EfispLoad::Yes => "yes",
        EfispLoad::No => "no",
        EfispLoad::Undetermined => "undetermined",
    }
}

fn patch_state_value(value: PatchState) -> &'static str {
    match value {
        PatchState::Vulnerable => "vulnerable",
        PatchState::Patched => "patched",
        PatchState::NotPresent => "not_present",
    }
}

fn key_class_value(value: KeyClass) -> &'static str {
    match value {
        KeyClass::Testkey => "testkey",
        KeyClass::Lenovo => "lenovo",
        KeyClass::Unknown => "unknown",
    }
}

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltbox_patch::abl::AblAvbKey;

    fn analysis(
        efisp_load: EfispLoad,
        no_avb: PatchState,
        gpu_preemption: PatchState,
        hw_fence: PatchState,
    ) -> AblAnalysis {
        AblAnalysis {
            file_size: 123,
            sha256: "abc123".into(),
            device_model: Some("TB323FU"),
            device_codename: Some("baldur"),
            efisp_load,
            rollback_protection: RollbackProtection::Yes,
            avb_key_sha1: Some("2597c218aae470a130f61162feaae70afd97f011".into()),
            avb_key_bits: Some(4096),
            avb_key_references: Some(2),
            avb_key_class: KeyClass::Testkey,
            avb_keys: vec![
                AblAvbKey {
                    sha1: "2597c218aae470a130f61162feaae70afd97f011".into(),
                    bits: 4096,
                    references: 2,
                    raw_offset: 10,
                },
                AblAvbKey {
                    sha1: "cdbb77177f731920bbe0a0f94f84d9038ae0617d".into(),
                    bits: 2048,
                    references: 1,
                    raw_offset: 20,
                },
            ],
            vulnerabilities: AblVulnerabilities {
                no_avb,
                cmdline_gpu_preemption: gpu_preemption,
                cmdline_hw_fence: hw_fence,
            },
        }
    }

    #[test]
    fn issues_follow_case_insensitive_alphabetical_order() {
        let all = analysis(
            EfispLoad::Yes,
            PatchState::Vulnerable,
            PatchState::Vulnerable,
            PatchState::Patched,
        );
        assert_eq!(
            row_issues(&all),
            vec![AblIssue::CmdlineInjection, AblIssue::Efisp, AblIssue::NoAvb]
        );
        assert_eq!(
            row_issues(&analysis(
                EfispLoad::No,
                PatchState::Patched,
                PatchState::Patched,
                PatchState::NotPresent
            )),
            Vec::new()
        );
    }

    #[test]
    fn cve_mapping_matches_each_issue() {
        assert_eq!(AblIssue::Efisp.cves(), "CVE-2026-24088");
        assert_eq!(AblIssue::NoAvb.cves(), "CVE-2026-24090");
        assert_eq!(
            AblIssue::CmdlineInjection.cves(),
            "CVE-2026-24087, CVE-2026-24089"
        );
    }

    #[test]
    fn csv_exports_analysis_and_error_rows_with_escaping() {
        let path = PathBuf::from("firmware,test").join("abl.elf");
        let report = AblAnalysisReport {
            rows: vec![
                AblAnalysisRow {
                    path: path.clone(),
                    result: Ok(analysis(
                        EfispLoad::Yes,
                        PatchState::Vulnerable,
                        PatchState::Vulnerable,
                        PatchState::Patched,
                    )),
                },
                AblAnalysisRow {
                    path: PathBuf::from("bad\"file.elf"),
                    result: Err("not an ABL image".into()),
                },
            ],
        };
        assert_eq!(report.with_known_issues(), 1);
        let csv = report.csv();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("file,path,model,codename,rollback_protection,size,sha256"));
        let expected = format!(
            r#"abl.elf,"{}",TB323FU,baldur,yes,123,abc123,yes,vulnerable,vulnerable,vulnerable,patched,testkey,2597c218aae470a130f61162feaae70afd97f011,4096,2,2597c218aae470a130f61162feaae70afd97f011;cdbb77177f731920bbe0a0f94f84d9038ae0617d,"#,
            path.display()
        );
        assert!(lines[1].starts_with(&expected), "{}", lines[1]);
        assert_eq!(
            lines[2],
            r#""bad""file.elf","bad""file.elf",,,,,,,,,,,,,,,,not an ABL image"#
        );
    }
}
