//! Each phase of a trial, from a new root to graded code and decided expectations.

use std::ffi::OsString;

use super::{Driver, Ran, Sandbox, Stopped, assessment};
use crate::client::{ClientRunner, execute};
use crate::expect::config::Snapshot;
use crate::expect::decide;
use crate::observe::path::PathIdentity;
use crate::result::SetupStep;
use crate::run::allocate::NewTrial;
use crate::run::client::Client;
use crate::run::{Configuration, Policy, RunError, Trial};

/// A trial ready to launch.
struct Launch<B> {
    backend: B,
    env: Vec<(OsString, OsString)>,
    /// The client's and Symposium's config as setup left it.
    snapshot: Snapshot,
    /// The project's stable names before the agent can alter the trial.
    project: PathIdentity,
}

impl Stopped {
    fn at(step: SetupStep) -> impl Fn(RunError) -> Self + Copy {
        move |error| Self { step, error }
    }
}

impl<S: Sandbox> Driver<'_, S> {
    /// Runs each phase in turn, until one stops the trial or its code is graded.
    pub(super) fn ran(&self, new: NewTrial<'_>, runner: &impl ClientRunner) -> Ran {
        let client = runner.client();
        let trial = match new.prepare() {
            Ok(trial) => trial,
            Err(failed) => {
                return Ran::Setup(Stopped {
                    step: SetupStep::Setup,
                    error: failed.into_error(),
                });
            }
        };
        let launch = match self.ready(&trial, client) {
            Ok(launch) => launch,
            Err(stopped) => return Ran::Setup(stopped),
        };
        let task = self.inputs.task();
        let execution = execute(
            runner,
            &launch.backend,
            &trial,
            launch.env,
            task.prompt(),
            &decide::installed_skills(&trial, client, task),
            self.provenance.deadlines.agent,
        );
        assessment::finish(
            self,
            trial,
            client,
            launch.project,
            launch.snapshot,
            execution,
        )
    }

    /// Writes the trial's policy, sets up Symposium for a Symposium trial, and runs the
    /// checks before launch.
    fn ready(&self, trial: &Trial, client: Client) -> Result<Launch<S::Backend<'_>>, Stopped> {
        let setup = Stopped::at(SetupStep::Setup);
        self.write_policy(trial).map_err(setup)?;
        let backend = self.sandbox.for_trial(trial).map_err(setup)?;
        let env = trial
            .environment(self.machine, self.api_key)
            .map_err(setup)?;
        if trial.configuration() == Configuration::Symposium {
            let deadline = self.provenance.deadlines.setup;
            trial
                .set_up_symposium(client, &backend, env.clone(), deadline)
                .map_err(setup)?;
        }
        let snapshot = Snapshot::take(&trial.home(), &trial.project(), client);
        trial
            .check_before_launch(client, &env)
            .map_err(Stopped::at(SetupStep::Prelaunch))?;
        let project = PathIdentity::before_launch(&trial.project());
        Ok(Launch {
            backend,
            env,
            snapshot,
            project,
        })
    }

    fn write_policy(&self, trial: &Trial) -> Result<(), RunError> {
        let policy = Policy::for_trial(trial, self.machine, self.api_host, self.api_key)?;
        trial.write_policy(&policy)
    }
}
