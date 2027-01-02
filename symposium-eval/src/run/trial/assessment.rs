//! Only a contained session that started can supply a submission.

use std::path::Path;

use super::{Driver, Ran, Sandbox};
use crate::client::{Execution, SessionEligibility};
use crate::expect::config::{ConfigChange, Snapshot};
use crate::expect::decide::{self, Outside, SymposiumTrial};
use crate::expect::{ownership, skill_use};
use crate::grade::{self, GradeError, GradeLimits, Grading, Submitted};
use crate::observe::install::InstalledNamespace;
use crate::observe::path::PathIdentity;
use crate::run::Trial;
use crate::run::client::Client;

/// Consume the workspace so the caller cannot inspect it after an uncertain stop.
pub(super) fn finish(
    driver: &Driver<'_, impl Sandbox>,
    trial: Trial,
    client: Client,
    project: PathIdentity,
    snapshot: Snapshot,
    execution: Execution,
) -> Ran {
    match execution.ended.eligibility() {
        SessionEligibility::Uncontained => Ran::Uncontained { execution },
        SessionEligibility::NotLaunched => Ran::Session {
            execution,
            changes: snapshot.changes(),
        },
        SessionEligibility::Assessable => AssessableTrial {
            trial,
            client,
            project,
            execution,
            changes: snapshot.changes(),
        }
        .assess(driver),
    }
}

struct AssessableTrial {
    trial: Trial,
    client: Client,
    project: PathIdentity,
    execution: Execution,
    changes: Vec<ConfigChange>,
}

impl AssessableTrial {
    fn assess(self, driver: &Driver<'_, impl Sandbox>) -> Ran {
        let trial = &self.trial;
        let client = self.client;
        let task = driver.inputs.task();
        let (observations, copies) = match SymposiumTrial::new(trial) {
            Some(symposium) => {
                let installs = InstalledNamespace::read(&trial.project(), client.skill_dir());
                let facts = decide::gather(symposium, task, &installs, |skill| {
                    task.skill_source(skill).map(Path::to_owned)
                });
                let copies = ownership::symposium_copies(
                    &trial.project(),
                    &installs,
                    task.provided_skills(),
                );
                (Some((symposium, facts)), copies)
            }
            None => (None, Vec::new()),
        };
        let grading = self.grade(driver, &copies);
        let Self {
            execution,
            changes,
            project,
            ..
        } = self;
        let expectations = observations.map(|(symposium, facts)| {
            let outside = Outside {
                hooks: &execution.hooks,
                activity: &execution.activity,
                changes: &changes,
            };
            decide::decide(
                symposium,
                client,
                &project,
                task.expected_hooks(),
                facts,
                outside,
                skill_use(task.expected_skills(), &execution.skill_loads),
            )
        });
        Ran::Graded {
            execution,
            grading,
            changes,
            expectations,
        }
    }

    /// Grades `trial`'s project, leaving out `copies`, Symposium's own skill copies.
    fn grade(&self, driver: &Driver<'_, impl Sandbox>, copies: &[String]) -> Grading {
        let trial = &self.trial;
        let prepared = trial
            .prepare_grading(driver.machine)
            .and_then(|dirs| Ok((dirs, driver.sandbox.for_grading(trial)?)));
        let (dirs, backend) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return Grading::Infrastructure {
                    error: GradeError::Sandbox(Box::new(error)),
                    partial: None,
                };
            }
        };
        let limits = GradeLimits {
            commands: driver.provenance.deadlines.grading,
            ..GradeLimits::default()
        };
        grade::grade(
            driver.inputs.evals(),
            driver.inputs.task(),
            Submitted::trial(&trial.project(), copies),
            &backend,
            &limits,
            &dirs,
        )
    }
}
