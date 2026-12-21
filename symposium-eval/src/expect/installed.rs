//! `installed` and `not_installed` findings derived from retained copy observations.
//!
//! A matching copy settles `installed`, and any identified candidate settles
//! `not_installed`, even beside an unrelated gap. Negative findings require a complete
//! scan. Filesystem reading and source comparison live in [`crate::observe::install`],
//! so the rules here are pure and can be replayed over the retained facts.

use std::path::PathBuf;

use super::crosscheck::{Check, Concern, Reason, Source as CrosscheckSource};
use super::{Finding, FindingStatus, Premise, Proof, RulesetVersion};
use crate::observe::install::{
    self as install_observations, ComparisonBasis, Completeness, CopyComparison, EvidenceGap,
    InstallSource, InstalledCopies, SourceGapReason, TrustedSource,
};
use crate::task::{SkillExpectations, SkillName};

/// Which of the two install assertions a skill is under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallAssertion {
    Installed,
    NotInstalled,
}

/// What the observed copies establish for one installation claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallFinding {
    Absent,
    Matching,
    Differing,
    Present,
    Unknown,
}

// Bump this when namespace-to-finding or cross-check-to-claim rules change meaning.
const RULESET_VERSION: RulesetVersion = RulesetVersion::new(1);

/// The rule that turns a namespace finding and its cross-checks into a claim status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallRule {
    MatchingCopySatisfiesInstalled,
    CompleteScanContradictsInstalled,
    DifferingCopyContradictsInstalled,
    CompleteScanSatisfiesNotInstalled,
    ObservedCopyContradictsNotInstalled,
    InstallEvidenceIncomplete,
    EvidenceContested,
}

/// One derivation step in an `installed` or `not_installed` proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallStep {
    Rule(InstallRule),
    NamespaceFinding(InstallFinding),
    /// Why an observation outside the namespace weakens its evidence.
    EvidenceIntegrity(Reason),
}

/// A retained fact supporting a namespace finding or integrity cross-check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallEvidence {
    Observation(InstallSource),
    CompleteScan(InstallSource),
    EvidenceGap(EvidenceGap),
    SourceUnavailable(SourceGapReason),
    Crosscheck(CrosscheckSource),
}

/// One installation claim with the neutral copy observations it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallClaim {
    pub(crate) skill: SkillName,
    pub(crate) assertion: InstallAssertion,
    pub(crate) copies: InstalledCopies,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExpectedInstall {
    skill: SkillName,
    assertion: InstallAssertion,
}

/// The observation record and finding purely derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallAssessment {
    claim: ExpectedInstall,
    finding: InstallFinding,
    sources: Vec<InstallEvidence>,
    copies: InstalledCopies,
}

impl InstallAssessment {
    #[cfg(test)]
    pub(crate) fn from_parts(
        skill: SkillName,
        assertion: InstallAssertion,
        finding: InstallFinding,
        sources: Vec<InstallEvidence>,
        copies: InstalledCopies,
    ) -> Self {
        Self {
            claim: ExpectedInstall { skill, assertion },
            finding,
            sources,
            copies,
        }
    }
}

/// One skill's installation claim, with its complete derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillInstall {
    finding: Finding<ExpectedInstall, InstallStep, InstallEvidence>,
    copies: InstalledCopies,
}

impl SkillInstall {
    pub(crate) fn skill(&self) -> &SkillName {
        &self.finding.claim().skill
    }

    pub(crate) fn assertion(&self) -> InstallAssertion {
        self.finding.claim().assertion
    }

    pub(crate) fn status(&self) -> FindingStatus {
        self.finding.status()
    }

    pub(crate) fn ruleset_version(&self) -> u32 {
        self.finding.ruleset().get()
    }

    pub(crate) fn proof(&self) -> &Proof<InstallStep, InstallEvidence> {
        self.finding.proof()
    }

    pub(crate) fn comparison_basis(&self) -> ComparisonBasis {
        self.copies.comparison_basis()
    }

    pub(crate) fn copies(&self) -> &InstalledCopies {
        &self.copies
    }
}

/// Observes the copies relevant to `expected`'s `installed` and `not_installed`
/// claims. `skill_dir` is the client's project-relative skill directory.
pub(crate) fn claims(
    namespace: &install_observations::InstalledNamespace,
    expected: &SkillExpectations,
    source_of: impl Fn(&SkillName) -> Option<PathBuf>,
) -> Vec<InstallClaim> {
    let lists = [
        (InstallAssertion::Installed, expected.installed()),
        (InstallAssertion::NotInstalled, expected.not_installed()),
    ];
    lists
        .into_iter()
        .flat_map(|(assertion, names)| names.iter().map(move |skill| (assertion, skill)))
        .map(|(assertion, skill)| {
            let provided = match assertion {
                InstallAssertion::Installed => source_of(skill),
                InstallAssertion::NotInstalled => None,
            };
            let source = match assertion {
                InstallAssertion::Installed => TrustedSource::required(provided.as_deref()),
                InstallAssertion::NotInstalled => TrustedSource::NotRequired,
            };
            InstallClaim {
                skill: skill.clone(),
                assertion,
                copies: namespace.copies(skill, source),
            }
        })
        .collect()
}

/// Purely derives a namespace finding from the observed copies.
pub(crate) fn assess(claim: InstallClaim) -> InstallAssessment {
    let InstallClaim {
        skill,
        assertion,
        copies,
    } = claim;
    let comparison_basis = copies.comparison_basis();
    match (assertion, comparison_basis) {
        (InstallAssertion::Installed, ComparisonBasis::NotRequired)
        | (InstallAssertion::NotInstalled, ComparisonBasis::Available)
        | (InstallAssertion::NotInstalled, ComparisonBasis::Unavailable { .. }) => {
            unreachable!("an installation claim has an incompatible comparison basis")
        }
        _ => {}
    }
    let observations = copies.observations();
    let matching = || {
        observations
            .iter()
            .filter(|observation| observation.comparison == CopyComparison::Matching)
            .map(|observation| InstallEvidence::Observation(observation.source.clone()))
            .collect::<Vec<_>>()
    };
    let observed = || {
        observations
            .iter()
            .map(|observation| InstallEvidence::Observation(observation.source.clone()))
            .collect::<Vec<_>>()
    };
    let gaps = || {
        copies
            .completeness()
            .gaps()
            .cloned()
            .map(InstallEvidence::EvidenceGap)
            .collect::<Vec<_>>()
    };

    let matches = matching();
    let (finding, sources) = if assertion == InstallAssertion::Installed && !matches.is_empty() {
        (InstallFinding::Matching, matches)
    } else if assertion == InstallAssertion::NotInstalled && !observations.is_empty() {
        (InstallFinding::Present, observed())
    } else if let ComparisonBasis::Unavailable { reason } = comparison_basis {
        let mut sources = vec![InstallEvidence::SourceUnavailable(reason)];
        sources.extend(gaps());
        (InstallFinding::Unknown, sources)
    } else {
        let gaps = gaps();
        if !gaps.is_empty() {
            (InstallFinding::Unknown, gaps)
        } else if observations.is_empty() {
            let Completeness::Complete { source } = copies.completeness() else {
                unreachable!("an observation record without gaps is complete")
            };
            (
                InstallFinding::Absent,
                vec![InstallEvidence::CompleteScan(source.clone())],
            )
        } else {
            (InstallFinding::Differing, observed())
        }
    };

    InstallAssessment {
        claim: ExpectedInstall { skill, assertion },
        finding,
        sources,
        copies,
    }
}

/// Decides an installation claim from its namespace assessment and every check made
/// against observations outside that namespace.
pub(crate) fn decide(assessment: InstallAssessment, checks: Vec<Check>) -> SkillInstall {
    let InstallAssessment {
        claim,
        finding,
        sources,
        copies,
    } = assessment;
    let namespace_status = if finding == InstallFinding::Unknown {
        FindingStatus::Unknown
    } else {
        FindingStatus::Satisfied
    };
    let namespace = Proof::derived(
        InstallStep::NamespaceFinding(finding),
        namespace_status,
        sources.into_iter().map(Premise::evidence).collect(),
    );
    let (rule, status) = if checks.is_empty() {
        install_rule(claim.assertion, finding)
    } else {
        (InstallRule::EvidenceContested, FindingStatus::Unknown)
    };
    let mut premises = Vec::with_capacity(1 + checks.len());
    premises.push(Premise::derived(namespace));
    premises.extend(checks.into_iter().map(integrity_proof));
    let proof = Proof::derived(InstallStep::Rule(rule), status, premises);
    SkillInstall {
        finding: Finding::new(claim, RULESET_VERSION, proof),
        copies,
    }
}

fn install_rule(
    assertion: InstallAssertion,
    finding: InstallFinding,
) -> (InstallRule, FindingStatus) {
    use FindingStatus::{Contradicted, Satisfied, Unknown};
    use InstallAssertion::{Installed, NotInstalled};
    use InstallFinding::{Absent, Differing, Matching, Present};

    match (assertion, finding) {
        (Installed, Matching) => (InstallRule::MatchingCopySatisfiesInstalled, Satisfied),
        (Installed, Absent) => (InstallRule::CompleteScanContradictsInstalled, Contradicted),
        (Installed, Differing) => (InstallRule::DifferingCopyContradictsInstalled, Contradicted),
        (Installed, Present) => (InstallRule::InstallEvidenceIncomplete, Unknown),
        (NotInstalled, Absent) => (InstallRule::CompleteScanSatisfiesNotInstalled, Satisfied),
        (NotInstalled, Matching | Differing | Present) => (
            InstallRule::ObservedCopyContradictsNotInstalled,
            Contradicted,
        ),
        (_, InstallFinding::Unknown) => (InstallRule::InstallEvidenceIncomplete, Unknown),
    }
}

fn integrity_proof(check: Check) -> Premise<InstallStep, InstallEvidence> {
    let (concern, source) = check.into_parts();
    let (status, reason) = match concern {
        Concern::Contradiction(reason) => (FindingStatus::Contradicted, reason),
        Concern::Uncertainty(reason) => (FindingStatus::Unknown, reason),
    };
    Premise::derived(Proof::derived(
        InstallStep::EvidenceIntegrity(reason),
        status,
        vec![Premise::evidence(InstallEvidence::Crosscheck(source))],
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::*;
    use crate::expect::Verdict;
    use crate::expect::test_support::NativeBundle;
    use crate::observe::install::{CopyObservation, MARKER, same_bytes};

    fn skill(name: &str) -> SkillName {
        SkillName::new(name).unwrap()
    }

    /// A skill's source, as a plugin in `evals/` holds it, with no links.
    fn source(root: &Path) -> PathBuf {
        let source = root.join("source");
        fs::create_dir_all(source.join("references")).unwrap();
        fs::write(source.join("SKILL.md"), "---\nname: first-skill\n---\n").unwrap();
        fs::write(source.join("references/notes.md"), "notes").unwrap();
        source
    }

    /// Writes `files` under `skills/dir` and marks it as sync does.
    fn copy_of(skills: &Path, dir: &str, files: &[(&str, &str)]) -> PathBuf {
        let copy = skills.join(dir);
        for (path, contents) in files {
            let to = copy.join(path);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, contents).unwrap();
        }
        fs::write(copy.join(MARKER), "").unwrap();
        fs::write(copy.join(".gitignore"), "*\n").unwrap();
        copy
    }

    /// The copy sync makes of [`source`].
    fn install(skills: &Path, dir: &str) -> PathBuf {
        copy_of(
            skills,
            dir,
            &[
                ("SKILL.md", "---\nname: first-skill\n---\n"),
                ("references/notes.md", "notes"),
            ],
        )
    }

    fn project_of(skills: &Path) -> &Path {
        skills
            .parent()
            .and_then(Path::parent)
            .expect("the test skill directory is below project/.claude")
    }

    fn decide(
        skills: &Path,
        installed: &[&str],
        not_installed: &[&str],
        source: &Path,
    ) -> Vec<(InstallFinding, Verdict)> {
        let expected = SkillExpectations::installing(
            installed.iter().map(|name| skill(name)).collect(),
            not_installed.iter().map(|name| skill(name)).collect(),
        );
        let project = project_of(skills);
        fs::create_dir_all(project).unwrap();
        let namespace = install_observations::InstalledNamespace::read(project, ".claude/skills");
        claims(&namespace, &expected, |name| {
            (*name == skill("first-skill")).then(|| source.to_owned())
        })
        .into_iter()
        .map(assess)
        .map(|assessment| {
            let finding = assessment.finding;
            let install = super::decide(assessment, Vec::new());
            (finding, Verdict::from(install.status()))
        })
        .collect()
    }

    #[test]
    fn the_verdict_follows_from_the_finding() {
        use InstallFinding::{Absent, Differing, Matching, Present, Unknown};
        let all = [Absent, Matching, Differing, Present, Unknown];

        let installed =
            all.map(|finding| Verdict::from(install_rule(InstallAssertion::Installed, finding).1));
        let not_installed = all
            .map(|finding| Verdict::from(install_rule(InstallAssertion::NotInstalled, finding).1));

        use Verdict::{Fail, Inconclusive, Pass};
        assert_eq!(installed, [Fail, Pass, Fail, Inconclusive, Inconclusive]);
        assert_eq!(not_installed, [Pass, Fail, Fail, Fail, Inconclusive]);
    }

    fn observation(source: &str, comparison: CopyComparison) -> CopyObservation {
        CopyObservation {
            source: InstallSource::named(source),
            comparison,
        }
    }

    fn gap(source: &str, reason: crate::observe::install::GapReason) -> EvidenceGap {
        EvidenceGap {
            source: InstallSource::named(source),
            reason,
        }
    }

    fn claim(
        assertion: InstallAssertion,
        comparison_basis: ComparisonBasis,
        observations: Vec<CopyObservation>,
        completeness: Completeness,
    ) -> InstallClaim {
        InstallClaim {
            skill: skill("first-skill"),
            assertion,
            copies: InstalledCopies::new(observations, completeness, comparison_basis),
        }
    }

    fn assessment(assertion: InstallAssertion, finding: InstallFinding) -> InstallAssessment {
        let root = InstallSource::named("submission/.claude/skills");
        let copy = InstallSource::named("submission/.claude/skills/first-skill");
        let gap = gap(
            "submission/.claude/skills/unreadable",
            crate::observe::install::GapReason::Unreadable,
        );
        let sources = match finding {
            InstallFinding::Absent => vec![InstallEvidence::CompleteScan(root.clone())],
            InstallFinding::Matching | InstallFinding::Differing | InstallFinding::Present => {
                vec![InstallEvidence::Observation(copy)]
            }
            InstallFinding::Unknown => vec![InstallEvidence::EvidenceGap(gap)],
        };
        InstallAssessment::from_parts(
            skill("first-skill"),
            assertion,
            finding,
            sources,
            InstalledCopies::new(
                Vec::new(),
                Completeness::Complete { source: root },
                ComparisonBasis::Available,
            ),
        )
    }

    #[test]
    fn every_namespace_finding_has_an_explicit_rule_and_status() {
        use FindingStatus::{Contradicted, Satisfied, Unknown};
        use InstallAssertion::{Installed, NotInstalled};
        use InstallFinding::{Absent, Differing, Matching, Present};
        use InstallRule::{
            CompleteScanContradictsInstalled, CompleteScanSatisfiesNotInstalled,
            DifferingCopyContradictsInstalled, InstallEvidenceIncomplete,
            MatchingCopySatisfiesInstalled, ObservedCopyContradictsNotInstalled,
        };

        let cases = [
            (
                Installed,
                Matching,
                MatchingCopySatisfiesInstalled,
                Satisfied,
            ),
            (
                Installed,
                Absent,
                CompleteScanContradictsInstalled,
                Contradicted,
            ),
            (
                Installed,
                Differing,
                DifferingCopyContradictsInstalled,
                Contradicted,
            ),
            (Installed, Present, InstallEvidenceIncomplete, Unknown),
            (
                Installed,
                InstallFinding::Unknown,
                InstallEvidenceIncomplete,
                Unknown,
            ),
            (
                NotInstalled,
                Absent,
                CompleteScanSatisfiesNotInstalled,
                Satisfied,
            ),
            (
                NotInstalled,
                Matching,
                ObservedCopyContradictsNotInstalled,
                Contradicted,
            ),
            (
                NotInstalled,
                Differing,
                ObservedCopyContradictsNotInstalled,
                Contradicted,
            ),
            (
                NotInstalled,
                Present,
                ObservedCopyContradictsNotInstalled,
                Contradicted,
            ),
            (
                NotInstalled,
                InstallFinding::Unknown,
                InstallEvidenceIncomplete,
                Unknown,
            ),
        ];

        for (assertion, namespace_finding, rule, status) in cases {
            let assessment = assessment(assertion, namespace_finding);
            let sources = assessment.sources.clone();
            let namespace_status = if namespace_finding == InstallFinding::Unknown {
                Unknown
            } else {
                Satisfied
            };

            let install = super::decide(assessment, Vec::new());
            let namespace = Proof::derived(
                InstallStep::NamespaceFinding(namespace_finding),
                namespace_status,
                sources.into_iter().map(Premise::evidence).collect(),
            );
            let expected = Proof::derived(
                InstallStep::Rule(rule),
                status,
                vec![Premise::derived(namespace)],
            );

            assert_eq!(install.assertion(), assertion);
            assert_eq!(install.status(), status);
            assert_eq!(install.ruleset_version(), 1);
            assert_eq!(install.proof(), &expected);
        }
    }

    #[test]
    fn an_integrity_check_is_a_sourced_premise_and_leaves_the_claim_unknown() {
        let reason = Reason::ActivityIncomplete;
        let source =
            CrosscheckSource::ActivityGap(crate::observe::activity::EvidenceGap::TranscriptDamaged);
        let install = super::decide(
            assessment(InstallAssertion::Installed, InstallFinding::Matching),
            vec![Check::from_parts(
                Concern::Uncertainty(reason.clone()),
                source.clone(),
            )],
        );

        assert_eq!(install.status(), FindingStatus::Unknown);
        assert_eq!(
            install.proof().step(),
            &InstallStep::Rule(InstallRule::EvidenceContested)
        );
        let Premise::Derived(integrity) = &install.proof().premises()[1] else {
            panic!("the outside check must remain a derived integrity step")
        };
        assert_eq!(integrity.step(), &InstallStep::EvidenceIntegrity(reason));
        assert_eq!(integrity.status(), FindingStatus::Unknown);
        assert_eq!(
            integrity.premises(),
            [Premise::evidence(InstallEvidence::Crosscheck(source))]
        );
    }

    #[test]
    fn positive_observations_settle_claims_despite_an_unrelated_gap() {
        let missing = gap(
            "submission/.claude/skills/first-skill-0123abcd",
            crate::observe::install::GapReason::Unidentified,
        );
        let copies = vec![
            observation(
                "submission/.claude/skills/first-skill",
                CopyComparison::Matching,
            ),
            observation(
                "submission/.claude/skills/first-skill-fedcba98",
                CopyComparison::Differing,
            ),
        ];
        let incomplete = || Completeness::Incomplete {
            first: missing.clone(),
            additional: Vec::new(),
        };

        let installed = assess(claim(
            InstallAssertion::Installed,
            ComparisonBasis::Available,
            copies.clone(),
            incomplete(),
        ));
        let absent = assess(claim(
            InstallAssertion::NotInstalled,
            ComparisonBasis::NotRequired,
            copies,
            incomplete(),
        ));

        assert_eq!(installed.finding, InstallFinding::Matching);
        assert_eq!(
            installed.sources,
            [InstallEvidence::Observation(InstallSource::named(
                "submission/.claude/skills/first-skill"
            ))]
        );
        assert_eq!(absent.finding, InstallFinding::Present);
        assert_eq!(absent.sources.len(), 2);
        assert_eq!(installed.copies.completeness().gaps().count(), 1);
        assert_eq!(absent.copies.completeness().gaps().count(), 1);
    }

    #[test]
    fn a_negative_install_finding_requires_a_complete_scan() {
        let differing = observation(
            "submission/.claude/skills/first-skill",
            CopyComparison::Differing,
        );
        let damaged = gap(
            "submission/.claude/skills/first-skill",
            crate::observe::install::GapReason::Unreadable,
        );
        let complete = Completeness::Complete {
            source: InstallSource::named("submission/.claude/skills"),
        };
        let incomplete = Completeness::Incomplete {
            first: damaged.clone(),
            additional: Vec::new(),
        };

        let known = assess(claim(
            InstallAssertion::Installed,
            ComparisonBasis::Available,
            vec![differing.clone()],
            complete,
        ));
        let unknown = assess(claim(
            InstallAssertion::Installed,
            ComparisonBasis::Available,
            vec![differing],
            incomplete,
        ));

        assert_eq!(known.finding, InstallFinding::Differing);
        assert_eq!(
            known.sources,
            [InstallEvidence::Observation(InstallSource::named(
                "submission/.claude/skills/first-skill"
            ))]
        );
        assert_eq!(unknown.finding, InstallFinding::Unknown);
        assert_eq!(unknown.sources, [InstallEvidence::EvidenceGap(damaged)]);
    }

    #[test]
    fn an_installed_claim_without_a_trusted_source_is_unknown() {
        let assessment = assess(claim(
            InstallAssertion::Installed,
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::NotProvided,
            },
            vec![observation(
                "submission/.claude/skills/first-skill",
                CopyComparison::NotCompared,
            )],
            Completeness::Complete {
                source: InstallSource::named("submission/.claude/skills"),
            },
        ));

        assert_eq!(assessment.finding, InstallFinding::Unknown);
        assert_eq!(
            assessment.sources,
            [InstallEvidence::SourceUnavailable(
                SourceGapReason::NotProvided
            )]
        );
        assert_eq!(
            super::decide(assessment, Vec::new()).status(),
            FindingStatus::Unknown
        );
    }

    #[test]
    fn a_skill_in_a_marked_native_plugin_bundle_is_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let original = source(root.path());
        let bundle = NativeBundle::new(&skills.join("format-on-stop"));
        bundle.install_skill("first-skill", &original);

        assert_eq!(
            decide(&skills, &["first-skill"], &["first-skill"], &original),
            [
                (InstallFinding::Matching, Verdict::Pass),
                (InstallFinding::Present, Verdict::Fail)
            ]
        );
    }

    #[test]
    fn a_changed_bundle_payload_is_not_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let original = source(root.path());
        let bundle = NativeBundle::new(&skills.join("format-on-stop"));
        let payload = bundle.install_skill("first-skill", &original);
        fs::write(payload.join("references/notes.md"), "edited").unwrap();

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &original),
            [(InstallFinding::Differing, Verdict::Fail)]
        );
    }

    #[test]
    fn loose_skills_and_bundled_skills_can_coexist() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let loose = install(&skills, "first-skill");
        let second_source = root.path().join("second-source");
        fs::create_dir(&second_source).unwrap();
        fs::write(
            second_source.join("SKILL.md"),
            "---\nname: second-skill\n---\n",
        )
        .unwrap();
        let bundle = NativeBundle::new(&skills.join("a-plugin"));
        let nested = bundle.install_skill("second-skill", &second_source);
        let first_source = source(root.path());
        let expected = SkillExpectations::installing(
            vec![skill("first-skill"), skill("second-skill")],
            vec![],
        );

        let namespace =
            install_observations::InstalledNamespace::read(project_of(&skills), ".claude/skills");
        let installs = claims(&namespace, &expected, |name| match name.as_str() {
            "first-skill" => Some(first_source.clone()),
            "second-skill" => Some(second_source.clone()),
            _ => None,
        })
        .into_iter()
        .map(assess)
        .map(|assessment| super::decide(assessment, Vec::new()))
        .collect::<Vec<_>>();

        assert!(
            installs
                .iter()
                .all(|install| install.status() == FindingStatus::Satisfied),
            "{installs:?}"
        );
        assert_eq!(
            installs[0].copies().observations()[0].source.as_str(),
            "submission/.claude/skills/first-skill"
        );
        assert_eq!(
            installs[1].copies().observations()[0].source.as_str(),
            "submission/.claude/skills/a-plugin/skills/second-skill"
        );
        assert!(loose.is_dir());
        assert!(nested.is_dir());
    }

    #[test]
    fn plugin_metadata_inside_a_loose_skill_does_not_make_it_a_bundle() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let copy = install(&skills, "first-skill");
        let original = source(root.path());
        for directory in [&copy, &original] {
            fs::create_dir(directory.join(".claude-plugin")).unwrap();
            fs::write(
                directory.join(".claude-plugin/plugin.json"),
                r#"{"name":"example"}"#,
            )
            .unwrap();
        }

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &original),
            [(InstallFinding::Matching, Verdict::Pass)]
        );
    }

    #[test]
    fn a_marked_copy_of_the_source_is_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        install(&skills, "first-skill");

        assert_eq!(
            decide(
                &skills,
                &["first-skill"],
                &["first-skill"],
                &source(root.path())
            ),
            [
                (InstallFinding::Matching, Verdict::Pass),
                (InstallFinding::Present, Verdict::Fail)
            ]
        );
    }

    #[test]
    fn a_copy_under_its_hashed_name_is_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        install(&skills, "first-skill-0123abcd");

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &source(root.path())),
            [(InstallFinding::Matching, Verdict::Pass)]
        );
    }

    #[test]
    fn a_missing_skill_directory_installs_nothing() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");

        assert_eq!(
            decide(
                &skills,
                &["first-skill"],
                &["first-skill"],
                &source(root.path())
            ),
            [
                (InstallFinding::Absent, Verdict::Fail),
                (InstallFinding::Absent, Verdict::Pass)
            ]
        );
    }

    #[test]
    fn an_unmarked_copy_is_not_symposiums() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let copy = install(&skills, "first-skill");
        fs::remove_file(copy.join(MARKER)).unwrap();

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &source(root.path())),
            [(InstallFinding::Absent, Verdict::Fail)]
        );
    }

    #[test]
    fn a_directory_named_like_the_marker_does_not_mark_a_copy() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let copy = install(&skills, "first-skill");
        fs::remove_file(copy.join(MARKER)).unwrap();
        fs::create_dir(copy.join(MARKER)).unwrap();

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &source(root.path())),
            [(InstallFinding::Absent, Verdict::Fail)]
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_marker_junction_does_not_mark_a_copy() {
        use std::process::Command;

        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let copy = install(&skills, "first-skill");
        fs::remove_file(copy.join(MARKER)).unwrap();
        let target = root.path().join("marker-target");
        fs::create_dir(&target).unwrap();
        let marker = copy.join(MARKER);
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ItemType Junction -Path $env:INSTALL_MARKER -Target $env:INSTALL_TARGET | Out-Null",
            ])
            .env("INSTALL_MARKER", &marker)
            .env("INSTALL_TARGET", &target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cannot create test junction: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &source(root.path())),
            [(InstallFinding::Absent, Verdict::Fail)]
        );
    }

    #[test]
    fn a_copy_whose_contents_differ_is_not_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let copy = install(&skills, "first-skill");
        fs::write(copy.join("references/notes.md"), "edited").unwrap();

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &source(root.path())),
            [(InstallFinding::Differing, Verdict::Fail)]
        );
    }

    #[test]
    fn files_are_compared_past_the_first_chunk() {
        let root = TempDir::new().unwrap();
        let (copy, source) = (root.path().join("copy"), root.path().join("source"));
        let long = "x".repeat(20_000);
        fs::write(&source, &long).unwrap();
        fs::write(&copy, &long).unwrap();
        let len = long.len() as u64;

        assert!(same_bytes(&copy, &source, len).unwrap());
        fs::write(&copy, format!("{}y", &long[1..])).unwrap();
        assert!(!same_bytes(&copy, &source, len).unwrap());
        // A file larger than its listed size grew after it was listed.
        fs::write(&copy, format!("{long}y")).unwrap();
        assert!(!same_bytes(&copy, &source, len).unwrap());
    }

    #[test]
    fn every_copy_is_kept_when_one_matches() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let differing = install(&skills, "first-skill");
        fs::write(differing.join("added.md"), "").unwrap();
        let matching = install(&skills, "first-skill-0123abcd");
        let expected =
            SkillExpectations::installing(vec![skill("first-skill")], vec![skill("second-skill")]);

        let namespace =
            install_observations::InstalledNamespace::read(project_of(&skills), ".claude/skills");
        let installs = claims(&namespace, &expected, |_| Some(source(root.path())))
            .into_iter()
            .map(assess)
            .collect::<Vec<_>>();

        assert_eq!(installs[0].finding, InstallFinding::Matching);
        assert_eq!(installs[0].copies.observations().len(), 2);
        assert!(matching.is_dir());
        assert_eq!(installs[1].finding, InstallFinding::Absent);
    }

    #[test]
    fn a_copy_with_an_extra_file_is_not_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        let copy = install(&skills, "first-skill");
        fs::write(copy.join("added.md"), "").unwrap();

        assert_eq!(
            decide(&skills, &["first-skill"], &[], &source(root.path())),
            [(InstallFinding::Differing, Verdict::Fail)]
        );
    }

    #[test]
    fn a_skill_named_only_alike_is_another_skill() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        install(&skills, "first-skill-extra");
        install(&skills, "first-skill0123abcd");
        install(&skills, "first-skill-0123ABCD");

        assert_eq!(
            decide(&skills, &[], &["first-skill"], &source(root.path())),
            [(InstallFinding::Absent, Verdict::Pass)]
        );
    }

    #[test]
    fn a_skill_whose_own_name_looks_hashed_is_another_skill() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        copy_of(
            &skills,
            "first-skill-0123abcd",
            &[("SKILL.md", "---\nname: \"first-skill-0123abcd\"\n---\n")],
        );

        assert_eq!(
            decide(&skills, &[], &["first-skill"], &source(root.path())),
            [(InstallFinding::Absent, Verdict::Pass)]
        );
    }

    #[test]
    fn a_skill_without_a_source_cannot_be_decided_installed() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        install(&skills, "second-skill");

        assert_eq!(
            decide(
                &skills,
                &["second-skill"],
                &["second-skill"],
                &source(root.path())
            ),
            [
                (InstallFinding::Unknown, Verdict::Inconclusive),
                (InstallFinding::Present, Verdict::Fail)
            ]
        );
    }

    #[test]
    fn a_hashed_copy_whose_name_has_a_comment_is_the_skills() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        copy_of(
            &skills,
            "first-skill-0123abcd",
            &[("SKILL.md", "---\nname: first-skill # the fixture\n---\n")],
        );

        assert_eq!(
            decide(&skills, &[], &["first-skill"], &source(root.path())),
            [(InstallFinding::Present, Verdict::Fail)]
        );
    }

    #[test]
    fn a_hashed_copy_that_cannot_say_whose_it_is_is_inconclusive() {
        for files in [
            &[("notes.md", "")][..],
            &[("SKILL.md", "---\nname: [first-skill\n---\n")][..],
        ] {
            let root = TempDir::new().unwrap();
            let skills = root.path().join("project/.claude/skills");
            copy_of(&skills, "first-skill-0123abcd", files);

            assert_eq!(
                decide(
                    &skills,
                    &["first-skill"],
                    &["first-skill"],
                    &source(root.path())
                ),
                [
                    (InstallFinding::Unknown, Verdict::Inconclusive),
                    (InstallFinding::Unknown, Verdict::Inconclusive)
                ],
                "{files:?}"
            );
        }
    }

    #[test]
    fn a_known_copy_settles_what_an_unidentified_one_cannot() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        install(&skills, "first-skill");
        copy_of(&skills, "first-skill-0123abcd", &[("notes.md", "")]);

        assert_eq!(
            decide(
                &skills,
                &["first-skill"],
                &["first-skill"],
                &source(root.path())
            ),
            [
                (InstallFinding::Matching, Verdict::Pass),
                (InstallFinding::Present, Verdict::Fail)
            ]
        );
    }

    #[test]
    fn a_known_copy_settles_what_an_unreadable_one_cannot() {
        let root = TempDir::new().unwrap();
        let skills = root.path().join("project/.claude/skills");
        install(&skills, "first-skill");
        let unreadable = copy_of(&skills, "first-skill-0123abcd", &[("notes.md", "")]);
        fs::create_dir(unreadable.join("SKILL.md")).unwrap();

        assert_eq!(
            decide(
                &skills,
                &["first-skill"],
                &["first-skill"],
                &source(root.path())
            ),
            [
                (InstallFinding::Matching, Verdict::Pass),
                (InstallFinding::Present, Verdict::Fail)
            ]
        );
    }

    /// Links need developer mode or elevation on Windows.
    #[cfg(unix)]
    mod links {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::process::{Child, Command};
        use std::time::{Duration, Instant};

        use super::*;

        #[test]
        fn a_named_pipe_in_a_hashed_copy_does_not_block_inspection() {
            const CHILD_SKILLS: &str = "SYMPOSIUM_EVAL_INSTALLED_FIFO_SKILLS";
            if let Some(skills) = std::env::var_os(CHILD_SKILLS) {
                let claim = InstallClaim {
                    skill: skill("first-skill"),
                    assertion: InstallAssertion::NotInstalled,
                    copies: install_observations::InstalledNamespace::read(
                        project_of(Path::new(&skills)),
                        ".claude/skills",
                    )
                    .copies(&skill("first-skill"), TrustedSource::NotRequired),
                };
                assert_eq!(assess(claim).finding, InstallFinding::Unknown);
                return;
            }

            let root = TempDir::new().unwrap();
            let skills = root.path().join("project/.claude/skills");
            let copy = copy_of(&skills, "first-skill-0123abcd", &[("notes.md", "")]);
            let pipe = copy.join("SKILL.md");
            let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
            // SAFETY: `name` is a valid, NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

            // Isolate a blocking open so the watchdog can always stop and reap it,
            // including when another assertion in this test fails.
            struct Reaped {
                child: Child,
                reaped: bool,
            }
            impl Drop for Reaped {
                fn drop(&mut self) {
                    if !self.reaped {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                    }
                }
            }
            let mut child = Reaped {
                child: Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "expect::installed::tests::links::a_named_pipe_in_a_hashed_copy_does_not_block_inspection",
                        "--nocapture",
                    ])
                    .env(CHILD_SKILLS, &skills)
                    .spawn()
                    .unwrap(),
                reaped: false,
            };
            let deadline = Instant::now() + Duration::from_secs(1);
            let status = loop {
                if let Some(status) = child.child.try_wait().unwrap() {
                    child.reaped = true;
                    break Some(status);
                }
                if Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let status =
                status.expect("inspecting an agent-created FIFO must not hang the checker");
            assert!(status.success(), "inspection subprocess failed: {status}");
        }

        #[test]
        fn a_linked_file_installs_as_the_file() {
            let root = TempDir::new().unwrap();
            let source = source(root.path());
            fs::write(root.path().join("shared.md"), "shared").unwrap();
            symlink(
                root.path().join("shared.md"),
                source.join("references/guide.md"),
            )
            .unwrap();
            let skills = root.path().join("project/.claude/skills");
            let copy = install(&skills, "first-skill");
            fs::write(copy.join("references/guide.md"), "shared").unwrap();

            assert_eq!(
                decide(&skills, &["first-skill"], &[], &source),
                [(InstallFinding::Matching, Verdict::Pass)]
            );
        }

        #[test]
        fn a_linked_directory_installs_as_its_contents() {
            let root = TempDir::new().unwrap();
            let source = source(root.path());
            fs::create_dir(root.path().join("shared")).unwrap();
            fs::write(root.path().join("shared/extra.md"), "extra").unwrap();
            symlink(root.path().join("shared"), source.join("shared")).unwrap();
            let skills = root.path().join("project/.claude/skills");
            let copy = install(&skills, "first-skill");
            fs::create_dir(copy.join("shared")).unwrap();
            fs::write(copy.join("shared/extra.md"), "extra").unwrap();

            assert_eq!(
                decide(&skills, &["first-skill"], &[], &source),
                [(InstallFinding::Matching, Verdict::Pass)]
            );
        }

        #[test]
        fn a_linked_file_in_the_candidate_is_not_a_materialized_copy() {
            let root = TempDir::new().unwrap();
            let source = source(root.path());
            let skills = root.path().join("project/.claude/skills");
            let copy = install(&skills, "first-skill");
            fs::remove_file(copy.join("references/notes.md")).unwrap();
            symlink(
                source.join("references/notes.md"),
                copy.join("references/notes.md"),
            )
            .unwrap();

            assert_eq!(
                decide(&skills, &["first-skill"], &[], &source),
                [(InstallFinding::Differing, Verdict::Fail)]
            );
        }

        #[test]
        fn a_broken_link_and_a_link_to_an_ancestor_install_nothing() {
            let root = TempDir::new().unwrap();
            let source = source(root.path());
            symlink(root.path().join("absent.md"), source.join("broken.md")).unwrap();
            symlink(&source, source.join("references/loop")).unwrap();
            let skills = root.path().join("project/.claude/skills");
            install(&skills, "first-skill");

            assert_eq!(
                decide(&skills, &["first-skill"], &[], &source),
                [(InstallFinding::Matching, Verdict::Pass)]
            );
        }

        #[test]
        fn a_link_in_the_skill_directory_is_not_a_copy() {
            let root = TempDir::new().unwrap();
            let skills = root.path().join("project/.claude/skills");
            let elsewhere = install(&root.path().join("elsewhere"), "first-skill");
            fs::create_dir_all(&skills).unwrap();
            symlink(&elsewhere, skills.join("first-skill")).unwrap();

            assert_eq!(
                decide(&skills, &[], &["first-skill"], &source(root.path())),
                [(InstallFinding::Absent, Verdict::Pass)]
            );
        }

        #[test]
        fn a_dangling_marker_link_does_not_mark_a_copy() {
            let root = TempDir::new().unwrap();
            let skills = root.path().join("project/.claude/skills");
            let copy = install(&skills, "first-skill");
            fs::remove_file(copy.join(MARKER)).unwrap();
            symlink(root.path().join("missing-marker"), copy.join(MARKER)).unwrap();

            assert_eq!(
                decide(&skills, &["first-skill"], &[], &source(root.path())),
                [(InstallFinding::Absent, Verdict::Fail)]
            );
        }

        #[test]
        fn a_copy_that_cannot_be_inspected_cannot_pass_not_installed() {
            let root = TempDir::new().unwrap();
            let skills = root.path().join("project/.claude/skills");
            let copy = install(&skills, "first-skill");
            fs::set_permissions(&copy, fs::Permissions::from_mode(0o000)).unwrap();
            // A privileged user reads it anyway, so there is nothing to test.
            let inspectable = fs::metadata(copy.join(MARKER)).is_ok();
            let decided = decide(
                &skills,
                &["first-skill"],
                &["first-skill"],
                &source(root.path()),
            );
            fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();
            if inspectable {
                return;
            }

            assert_eq!(
                decided,
                [
                    (InstallFinding::Unknown, Verdict::Inconclusive),
                    (InstallFinding::Unknown, Verdict::Inconclusive)
                ]
            );
        }
    }
}
