//! The credential trials reach the model with: an API key or a subscription token from
//! the runner's environment, which `srt` masks so no trial can read it.

use std::ffi::OsString;

use anyhow::Context;

use thiserror::Error;

use crate::run::ApiKey;

/// The variables Claude Code reads a credential from. Exactly one must be set, so the
/// runner never guesses which the developer meant.
const CLAUDE_CREDENTIALS: [&str; 2] = ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"];

#[derive(Debug, Error, PartialEq, Eq)]
pub(crate) enum CredentialError {
    #[error("set {} or {} for Claude Code", CLAUDE_CREDENTIALS[0], CLAUDE_CREDENTIALS[1])]
    Missing,
    #[error("both {} and {} are set; unset one", CLAUDE_CREDENTIALS[0], CLAUDE_CREDENTIALS[1])]
    Ambiguous,
}

/// The one credential `var` holds for Claude Code. An empty variable counts as unset.
pub(crate) fn claude(var: impl Fn(&str) -> Option<OsString>) -> Result<ApiKey, CredentialError> {
    let mut set = CLAUDE_CREDENTIALS.into_iter().filter_map(|name| {
        var(name)
            .filter(|value| !value.is_empty())
            .map(|value| (name, value))
    });
    match (set.next(), set.next()) {
        (Some((name, value)), None) => Ok(ApiKey::new(name, value)),
        (None, _) => Err(CredentialError::Missing),
        (Some(_), Some(_)) => Err(CredentialError::Ambiguous),
    }
}

pub(crate) fn preflight(
    key: &ApiKey,
    var: &impl Fn(&str) -> Option<OsString>,
) -> anyhow::Result<()> {
    let name = key.name();
    let node = super::host::require(&var("PATH").context("PATH is not set")?, "node")?;
    let url = format!("https://{}/v1/models", super::CLAUDE_API_HOST);
    #[cfg(test)]
    let url = var("SYMPOSIUM_EVAL_TEST_API_URL")
        .map_or(url.clone(), |url| url.to_string_lossy().into_owned());
    // The eval runner already requires Node. Pass the credential through the environment
    // so it does not appear in the process list.
    let output = std::process::Command::new(node)
        .args([
            "-e",
            r"const [name, url] = process.argv.slice(1), value = process.env[name];
const headers = {'anthropic-version': '2023-06-01'};
if (name === 'ANTHROPIC_API_KEY') headers['x-api-key'] = value;
else Object.assign(headers, {authorization: 'Bearer ' + value, 'anthropic-beta': 'oauth-2025-04-20'});
fetch(url, {headers, redirect: 'error', signal: AbortSignal.timeout(15000)})
  .then(r => process.stdout.write(String(r.status)))
  .catch(() => process.exit(1));",
        ])
        .args([name, url.as_str()])
        .env(name, key.value())
        .output()
        .context("cannot run node to check the credential")?;
    let status = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        anyhow::bail!("could not verify {name}: cannot reach the Anthropic API");
    }
    match status.as_ref() {
        "200" => Ok(()),
        "401" => anyhow::bail!("{name} is invalid or expired; set a valid credential"),
        _ => anyhow::bail!("could not verify {name}: the API returned HTTP {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credential_from(vars: &[(&str, &str)]) -> Result<ApiKey, CredentialError> {
        claude(|name| {
            vars.iter()
                .find(|(set, _)| *set == name)
                .map(|(_, value)| OsString::from(value))
        })
    }

    #[test]
    fn exactly_one_nonempty_credential_is_used() {
        for name in CLAUDE_CREDENTIALS {
            let credential = credential_from(&[(name, "secret")]).unwrap();

            assert_eq!(credential.name(), name);
        }
    }

    #[test]
    fn an_absent_or_empty_credential_is_missing() {
        for vars in [&[][..], &[("ANTHROPIC_API_KEY", "")][..]] {
            let error = credential_from(vars).unwrap_err();

            assert_eq!(error, CredentialError::Missing, "{vars:?}");
        }
    }

    #[test]
    fn two_credentials_are_ambiguous() {
        let error = credential_from(&[
            ("ANTHROPIC_API_KEY", "key"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "token"),
        ])
        .unwrap_err();

        assert_eq!(error, CredentialError::Ambiguous);
    }
}
