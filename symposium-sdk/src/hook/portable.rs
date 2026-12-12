//! Process boundary for hooks invoked directly by an agent.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::{Decision, HookAgent, HookEvent, HookHandler, Input, Output, is_empty_output};
use crate::hook_schema::{HookResponse, agent_event};

const HELP: &str = "Portable Symposium hook\n\nUsage: <hook> [--agent <agent> [--event <event>]]\n\nAgents: guess (default), claude, codex, kiro, copilot, antigravity, symposium\nEvents: pre-tool-use, post-tool-use, user-prompt-submit, session-start, stop\n\nReads one JSON event from stdin. Without --agent, reads Symposium's own format,\nor an input naming its event as Claude Code, Codex, then Kiro (Codex first when\nit carries a turn_id). The selected adapter also determines the output protocol.\nUse --event with --agent when the input omits the event name. Native event names\nare also accepted.\n";

/// Run a portable hook directly under an agent, using the existing [`HookHandler`].
///
/// Reads process arguments and one JSON event from stdin. `--agent=claude`,
/// `codex`, `kiro`, `copilot`, or `antigravity` selects a native adapter;
/// `--agent=symposium` accepts the canonical format used by [`super::run`].
/// Without `--agent` (or with `--agent=guess`), canonical input is read as
/// such, and an input naming its event (`hook_event_name`) is tried as Claude
/// Code, Codex, then Kiro, or Codex first when it carries a `turn_id`.
/// `--event=pre-tool-use` (and the other [`HookEvent`] names) supplies the
/// event for an `--agent` whose input omits it; a conflicting input name is an
/// error. Both `--flag=value` and `--flag value` are supported.
///
/// Fallback only decodes input: the handler runs at most once, and a handler
/// error never retries another adapter. Diagnostics go to stderr. Empty
/// responses produce no stdout; native responses use the selected agent's
/// protocol, including Kiro's plain text and exit status 2 for denied tools.
/// A native agent always gets its adapter's answer, the neutral one when the
/// handler returns nothing, as Symposium's dispatcher sends it. A rewritten tool
/// input the agent cannot apply (Codex, Kiro) is dropped with a diagnostic on
/// stderr. Errors exit 1, except when Copilot runs the hook (`--agent copilot`,
/// or `COPILOT_CLI` set), since Copilot denies a tool call on any non-zero exit:
/// there they exit 0.
///
/// Like [`super::run`], this synchronous process entry point owns its Tokio
/// runtime and should be called from `fn main() -> ExitCode`.
pub fn hook_main(handler: impl HookHandler) -> ExitCode {
    ExitCode::from(run_on_stdio(
        handler,
        std::env::args_os().skip(1),
        std::env::var_os("COPILOT_CLI").is_some(),
        &mut std::io::stdin(),
    ))
}

/// The standard handles stay unlocked while the handler runs, so the handler
/// can write to them from other threads.
fn run_on_stdio(
    handler: impl HookHandler,
    args: impl IntoIterator<Item = OsString>,
    under_copilot: bool,
    stdin: &mut impl Read,
) -> u8 {
    run_with(
        handler,
        args,
        under_copilot,
        stdin,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

fn run_with(
    handler: impl HookHandler,
    args: impl IntoIterator<Item = OsString>,
    under_copilot: bool,
    stdin: &mut impl Read,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> u8 {
    let args: Vec<OsString> = args.into_iter().collect();
    let fail_open = under_copilot || selects_copilot(&args);
    let options = match Options::parse(args) {
        Ok(options) => options,
        Err(error) => return fail(fail_open, &error, stderr),
    };
    if options.help {
        return match stdout.write_all(HELP.as_bytes()) {
            Ok(()) => 0,
            Err(error) => fail(fail_open, &error.into(), stderr),
        };
    }
    let response = match answer(&handler, &options, stdin) {
        Ok(response) => response,
        Err(error) => return fail(fail_open, &error, stderr),
    };
    let written = stdout
        .write_all(&response.stdout)
        .and_then(|()| stderr.write_all(&response.stderr));
    match written {
        Ok(()) => response.exit_code,
        Err(error) => fail(fail_open, &error.into(), stderr),
    }
}

fn selects_copilot(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == "--agent=copilot")
        || args
            .windows(2)
            .any(|pair| pair[0] == "--agent" && pair[1] == "copilot")
}

fn answer(
    handler: &impl HookHandler,
    options: &Options,
    stdin: &mut impl Read,
) -> Result<HookResponse> {
    let mut payload = String::new();
    stdin
        .read_to_string(&mut payload)
        .context("reading hook input")?;
    let decoded = decode(options, &payload)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting hook runtime")?;
    runtime.block_on(dispatch(handler, decoded))
}

/// Copilot denies a tool call on any non-zero exit, so a hook it runs exits 0
/// on failure and lets the call proceed, as exit 1 does on the other agents.
fn fail(fail_open: bool, error: &anyhow::Error, stderr: &mut impl Write) -> u8 {
    let _ = writeln!(stderr, "symposium-hook: {error:#}");
    if fail_open { 0 } else { 1 }
}

#[derive(Clone, Copy, Debug, Default)]
enum Protocol {
    #[default]
    Guess,
    Symposium,
    Native(HookAgent),
}

#[derive(Debug, Default)]
struct Options {
    protocol: Protocol,
    event: Option<HookEvent>,
    help: bool,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut options = Self::default();
        let mut seen_agent = false;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let arg = arg
                .into_string()
                .map_err(|_| anyhow::anyhow!("hook arguments must be UTF-8"))?;
            if arg == "--help" || arg == "-h" {
                options.help = true;
                continue;
            }
            let (flag, inline_value) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
            ensure!(
                matches!(flag, "--agent" | "--event"),
                "unknown hook argument {flag:?}"
            );
            let value = match inline_value {
                Some(value) => value.to_owned(),
                None => args
                    .next()
                    .context(format!("missing value for {flag}"))?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("hook arguments must be UTF-8"))?,
            };
            match flag {
                "--agent" => {
                    ensure!(!seen_agent, "--agent may only be supplied once");
                    seen_agent = true;
                    options.protocol = match value.as_str() {
                        "guess" => Protocol::Guess,
                        "symposium" => Protocol::Symposium,
                        _ => {
                            let agent: HookAgent =
                                serde_json::from_value(Value::String(value.clone()))
                                    .with_context(|| format!("unknown hook agent {value:?}"))?;
                            ensure!(
                                !matches!(agent, HookAgent::Goose | HookAgent::OpenCode),
                                "{} has no hook adapter",
                                agent.as_str()
                            );
                            Protocol::Native(agent)
                        }
                    };
                }
                "--event" => {
                    ensure!(options.event.is_none(), "--event may only be supplied once");
                    options.event = Some(parse_event_hint(&value)?);
                }
                _ => unreachable!(),
            }
        }
        ensure!(
            options.event.is_none() || !matches!(options.protocol, Protocol::Guess),
            "--event needs --agent: without it, the input must name its own event"
        );
        Ok(options)
    }
}

fn parse_event_hint(name: &str) -> Result<HookEvent> {
    match name {
        "pre-tool-use" | "PreToolUse" | "preToolUse" => Ok(HookEvent::PreToolUse),
        "post-tool-use" | "PostToolUse" | "postToolUse" => Ok(HookEvent::PostToolUse),
        "user-prompt-submit"
        | "UserPromptSubmit"
        | "userPromptSubmit"
        | "userPromptSubmitted"
        | "PreInvocation" => Ok(HookEvent::UserPromptSubmit),
        "session-start" | "SessionStart" | "sessionStart" | "agentSpawn" => {
            Ok(HookEvent::SessionStart)
        }
        "stop" | "Stop" => Ok(HookEvent::Stop),
        _ => bail!("unsupported hook event {name:?}"),
    }
}

fn native_event_name(agent: HookAgent, event: HookEvent) -> &'static str {
    match (agent, event) {
        (HookAgent::Kiro | HookAgent::Copilot, HookEvent::PreToolUse) => "preToolUse",
        (HookAgent::Kiro | HookAgent::Copilot, HookEvent::PostToolUse) => "postToolUse",
        (HookAgent::Kiro, HookEvent::UserPromptSubmit) => "userPromptSubmit",
        (HookAgent::Copilot, HookEvent::UserPromptSubmit) => "userPromptSubmitted",
        (HookAgent::Kiro, HookEvent::SessionStart) => "agentSpawn",
        (HookAgent::Copilot, HookEvent::SessionStart) => "sessionStart",
        (HookAgent::Antigravity, HookEvent::UserPromptSubmit) => "PreInvocation",
        (_, HookEvent::PreToolUse) => "PreToolUse",
        (_, HookEvent::PostToolUse) => "PostToolUse",
        (_, HookEvent::UserPromptSubmit) => "UserPromptSubmit",
        (_, HookEvent::SessionStart) => "SessionStart",
        (_, HookEvent::Stop) => "Stop",
    }
}

struct Decoded {
    agent: Option<HookAgent>,
    input: Input,
    should_dispatch: bool,
}

fn decode(options: &Options, payload: &str) -> Result<Decoded> {
    let value: Value = serde_json::from_str(payload).context("parsing hook input JSON")?;
    ensure!(value.is_object(), "hook input must be a JSON object");
    match options.protocol {
        Protocol::Symposium => {
            let input: Input = serde_json::from_value(value).context("decoding Symposium event")?;
            ensure!(
                options.event.is_none_or(|hint| hint == input.event()),
                "--event conflicts with the input event"
            );
            Ok(canonical(input))
        }
        Protocol::Native(agent) => decode_native(agent, options.event, &value)
            .with_context(|| format!("decoding {} hook input", agent.as_str())),
        Protocol::Guess => {
            if is_canonical(&value) {
                let input: Input =
                    serde_json::from_value(value).context("decoding Symposium event")?;
                return Ok(canonical(input));
            }
            ensure!(
                value.get("hook_event_name").is_some(),
                "the input names no event; supply --agent and --event"
            );
            // Claude Code and Codex inputs share a shape, but Codex cannot take
            // Claude's answer to a rewrite; only Codex sends a `turn_id`.
            let order = if value.get("turn_id").is_some() {
                [HookAgent::Codex, HookAgent::Claude, HookAgent::Kiro]
            } else {
                [HookAgent::Claude, HookAgent::Codex, HookAgent::Kiro]
            };
            let mut failures = Vec::new();
            for agent in order {
                match decode_native(agent, None, &value) {
                    Ok(decoded) => return Ok(decoded),
                    Err(error) => failures.push(format!("{}: {error:#}", agent.as_str())),
                }
            }
            bail!(
                "no hook adapter accepted the input; supply --agent and, if needed, --event ({})",
                failures.join("; ")
            )
        }
    }
}

/// Canonical input is an object whose only key is its event's tag, a shape no
/// agent's own input has.
fn is_canonical(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == 1
            && object
                .keys()
                .all(|key| serde_json::from_value::<HookEvent>(key.as_str().into()).is_ok())
    })
}

fn canonical(input: Input) -> Decoded {
    Decoded {
        agent: None,
        input,
        should_dispatch: true,
    }
}

fn decode_native(agent: HookAgent, hint: Option<HookEvent>, value: &Value) -> Result<Decoded> {
    let event = match value.get("hook_event_name") {
        Some(name) => {
            let name = name.as_str().context("hook_event_name must be a string")?;
            let event = parse_event_hint(name)?;
            ensure!(
                native_event_name(agent, event) == name,
                "unrecognized {} event {name:?}",
                agent.as_str()
            );
            ensure!(
                hint.is_none_or(|hint| hint == event),
                "--event conflicts with hook_event_name"
            );
            event
        }
        None => hint.context("input has no hook_event_name; supply --event")?,
    };
    let adapter = agent_event(agent, event)
        .with_context(|| format!("{} does not support {event:?}", agent.as_str()))?;
    let mut value = value.clone();
    // Some agents omit the discriminator, but their typed parser still needs it.
    value["hook_event_name"] = native_event_name(agent, event).into();
    if matches!(
        agent,
        HookAgent::Claude | HookAgent::Codex | HookAgent::Kiro
    ) {
        if matches!(event, HookEvent::PreToolUse | HookEvent::PostToolUse) {
            ensure!(
                value.get("tool_input").is_some(),
                "tool event is missing tool_input"
            );
        }
        if event == HookEvent::UserPromptSubmit && agent != HookAgent::Kiro {
            ensure!(
                value.get("prompt").is_some_and(Value::is_string),
                "prompt event requires a string prompt"
            );
        }
    }
    let input = adapter.parse_input(&serde_json::to_string(&value)?)?;
    Ok(Decoded {
        agent: Some(agent),
        should_dispatch: input.should_dispatch(),
        input: input.to_symposium(),
    })
}

async fn dispatch(handler: &impl HookHandler, decoded: Decoded) -> Result<HookResponse> {
    let event = decoded.input.event();
    if !decoded.should_dispatch {
        return encode(decoded.agent, event, &Output::empty_for(event));
    }
    let output = handler
        .handle_event(&decoded.input)
        .await
        .context("running hook handler")?;
    let output_event = match &output {
        Output::PreToolUse(_) => HookEvent::PreToolUse,
        Output::PostToolUse(_) => HookEvent::PostToolUse,
        Output::UserPromptSubmit(_) => HookEvent::UserPromptSubmit,
        Output::SessionStart(_) => HookEvent::SessionStart,
        Output::Stop(_) => HookEvent::Stop,
    };
    ensure!(
        event == output_event,
        "handler returned {output_event:?} output for {event:?}"
    );
    encode(decoded.agent, event, &output)
}

fn encode(agent: Option<HookAgent>, event: HookEvent, output: &Output) -> Result<HookResponse> {
    let Some(agent) = agent else {
        if is_empty_output(output) {
            return Ok(HookResponse::default());
        }
        return Ok(HookResponse::success(serde_json::to_vec(output)?));
    };
    let adapter = agent_event(agent, event).context("selected hook adapter is unavailable")?;
    let answer = adapter.translate_output(output);
    let mut response = adapter.respond(&answer.to_hook_output());
    if rewrite_dropped(output, &answer.to_symposium()) {
        response.stderr.extend_from_slice(
            format!(
                "symposium-hook: {} cannot apply a rewritten tool input; the call runs unchanged\n",
                agent.as_str()
            )
            .as_bytes(),
        );
    }
    Ok(response)
}

fn rewrite_dropped(requested: &Output, answered: &Output) -> bool {
    let (Output::PreToolUse(requested), Output::PreToolUse(answered)) = (requested, answered)
    else {
        return false;
    };
    requested.decision == Decision::Allow
        && requested.updated_input.is_some()
        && answered.updated_input.is_none()
}

#[cfg(test)]
mod replay;

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::json;

    use super::*;
    use crate::hook::{PreToolUseOutput, SessionStartOutput};

    fn options(args: &[&str]) -> Options {
        Options::parse(args.iter().map(OsString::from)).unwrap()
    }

    #[test]
    fn a_turn_id_selects_codex_and_its_absence_claude() {
        let mut payload = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": "pwd"},
            "turn_id": "turn-1",
            "extra": true,
        });
        let decoded = decode(&Options::default(), &payload.to_string()).unwrap();
        assert_eq!(decoded.agent, Some(HookAgent::Codex));
        payload.as_object_mut().unwrap().remove("turn_id");
        let decoded = decode(&Options::default(), &payload.to_string()).unwrap();
        assert_eq!(decoded.agent, Some(HookAgent::Claude));
    }

    #[test]
    fn kiro_event_names_survive_fallback() {
        for (name, event) in [
            ("agentSpawn", HookEvent::SessionStart),
            ("userPromptSubmit", HookEvent::UserPromptSubmit),
        ] {
            let decoded = decode(
                &Options::default(),
                &json!({"hook_event_name": name}).to_string(),
            )
            .unwrap();
            assert_eq!(decoded.agent, Some(HookAgent::Kiro));
            assert_eq!(decoded.input.event(), event);
        }
    }

    struct FailingHook(Cell<usize>);

    impl HookHandler for FailingHook {
        async fn handle_event(&self, _: &Input) -> Result<Output> {
            self.0.set(self.0.get() + 1);
            bail!("handler failed after a side effect")
        }
    }

    #[tokio::test]
    async fn handler_failure_does_not_retry_overlapping_adapters() {
        let hook = FailingHook(Cell::new(0));
        let decoded = decode(&Options::default(), r#"{"hook_event_name":"SessionStart"}"#).unwrap();
        assert!(dispatch(&hook, decoded).await.is_err());
        assert_eq!(hook.0.get(), 1);
    }

    #[tokio::test]
    async fn antigravity_later_invocations_do_not_dispatch() {
        let hook = FailingHook(Cell::new(0));
        let decoded = decode(
            &options(&["--agent=antigravity", "--event=PreInvocation"]),
            r#"{"invocationNum":1}"#,
        )
        .unwrap();
        let response = dispatch(&hook, decoded).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&response.stdout).unwrap(),
            json!({"injectSteps": []})
        );
        assert_eq!(response.exit_code, 0);
        assert_eq!(hook.0.get(), 0);
    }

    struct WrongEvent;

    impl HookHandler for WrongEvent {
        async fn handle_event(&self, _: &Input) -> Result<Output> {
            Ok(Output::SessionStart(SessionStartOutput::context(
                "wrong event",
            )))
        }
    }

    #[tokio::test]
    async fn wrong_output_event_is_an_error_instead_of_an_adapter_panic() {
        let decoded = decode(&Options::default(), r#"{"hook_event_name":"Stop"}"#).unwrap();
        assert!(dispatch(&WrongEvent, decoded).await.is_err());
    }

    #[test]
    fn denial_without_context_is_not_an_empty_output() {
        let output = Output::PreToolUse(PreToolUseOutput::new(Decision::Deny, None, None));
        assert!(!is_empty_output(&output));
        let response = encode(None, HookEvent::PreToolUse, &output).unwrap();
        let canonical: Output = serde_json::from_slice(&response.stdout).unwrap();
        let Output::PreToolUse(canonical) = canonical else {
            panic!("wrong output event")
        };
        assert_eq!(canonical.decision, Decision::Deny);
        let response = encode(Some(HookAgent::Kiro), HookEvent::PreToolUse, &output).unwrap();
        assert_eq!(response.exit_code, 2);
        assert!(!response.stderr.is_empty());
    }

    #[test]
    fn denial_wins_over_unsupported_replacement() {
        let output = Output::PreToolUse(PreToolUseOutput::new(
            Decision::Deny,
            Some("Do not run this tool".into()),
            Some(json!({"command": "pwd"})),
        ));
        let kiro = encode(Some(HookAgent::Kiro), HookEvent::PreToolUse, &output).unwrap();
        assert_eq!(kiro.exit_code, 2);
        assert!(kiro.stdout.is_empty());
        assert_eq!(kiro.stderr, b"Do not run this tool");
        let copilot = encode(Some(HookAgent::Copilot), HookEvent::PreToolUse, &output).unwrap();
        assert_eq!(copilot.exit_code, 0);
        let json: Value = serde_json::from_slice(&copilot.stdout).unwrap();
        assert_eq!(json["permissionDecision"], "deny");
        assert_eq!(json["permissionDecisionReason"], "Do not run this tool");
    }

    #[test]
    fn canonical_input_needs_no_flags() {
        let payload = r#"{"SessionStart":{"session_id":null,"cwd":null}}"#;
        let decoded = decode(&Options::default(), payload).unwrap();
        assert_eq!(decoded.agent, None);
        assert_eq!(decoded.input.event(), HookEvent::SessionStart);
        assert!(decode(&options(&["--agent=symposium"]), payload).is_ok());
        assert!(decode(&options(&["--agent=symposium", "--event=stop"]), payload).is_err());
        assert!(decode(&options(&["--agent=claude"]), payload).is_err());
    }

    #[test]
    fn a_canonical_tag_with_a_bad_payload_is_an_error_not_a_native_input() {
        let payload = r#"{"PreToolUse":{"tool_input":{"command":"pwd"}}}"#;
        let error = decode(&Options::default(), payload).err().unwrap();
        assert!(
            format!("{error:#}").contains("Symposium event"),
            "{error:#}"
        );
    }

    #[test]
    fn an_event_hint_needs_an_agent() {
        for args in [
            vec!["--event=session-start"],
            vec!["--agent=guess", "--event=pre-tool-use"],
        ] {
            assert!(Options::parse(args.iter().map(OsString::from)).is_err());
        }
    }

    #[test]
    fn guessing_never_reads_an_input_that_names_no_event() {
        for payload in [
            json!({"timestamp": 1, "cwd": "/workspace", "source": "new", "initialPrompt": "hi"}),
            json!({"timestamp": 1, "cwd": "/workspace", "prompt": "hi"}),
            json!({"conversationId": "c", "workspacePaths": ["/workspace"]}),
        ] {
            let error = decode(&Options::default(), &payload.to_string())
                .err()
                .unwrap();
            assert!(format!("{error:#}").contains("names no event"), "{error:#}");
        }
    }

    #[test]
    fn an_empty_answer_is_the_agent_s_neutral_one() {
        for (agent, event, expected) in [
            (HookAgent::Claude, HookEvent::Stop, "{}"),
            (HookAgent::Codex, HookEvent::PreToolUse, "{}"),
            (HookAgent::Copilot, HookEvent::PreToolUse, "{}"),
            (
                HookAgent::Antigravity,
                HookEvent::PreToolUse,
                r#"{"decision":"allow"}"#,
            ),
            (HookAgent::Kiro, HookEvent::PreToolUse, ""),
        ] {
            let response = encode(Some(agent), event, &Output::empty_for(event)).unwrap();
            assert_eq!(
                String::from_utf8(response.stdout).unwrap(),
                expected,
                "{agent:?}"
            );
            assert_eq!(response.exit_code, 0, "{agent:?}");
        }
        let canonical = encode(None, HookEvent::Stop, &Output::empty_for(HookEvent::Stop)).unwrap();
        assert!(canonical.stdout.is_empty());
    }

    #[test]
    fn a_rewrite_the_agent_cannot_apply_is_dropped_with_a_diagnostic() {
        let output = Output::PreToolUse(PreToolUseOutput::with_updated_input(
            json!({"command": "cargo test --locked"}),
        ));
        for agent in [HookAgent::Codex, HookAgent::Kiro] {
            let response = encode(Some(agent), HookEvent::PreToolUse, &output).unwrap();
            assert_eq!(response.exit_code, 0, "{agent:?}");
            assert!(
                !String::from_utf8_lossy(&response.stdout).contains("cargo test --locked"),
                "{agent:?}"
            );
            let diagnostic = String::from_utf8(response.stderr).unwrap();
            assert!(diagnostic.contains(agent.as_str()), "{diagnostic}");
            assert!(diagnostic.contains("rewritten tool input"), "{diagnostic}");
        }
        for agent in [
            HookAgent::Claude,
            HookAgent::Copilot,
            HookAgent::Antigravity,
        ] {
            let response = encode(Some(agent), HookEvent::PreToolUse, &output).unwrap();
            assert!(response.stderr.is_empty(), "{agent:?}");
            assert!(
                String::from_utf8_lossy(&response.stdout).contains("cargo test --locked"),
                "{agent:?}"
            );
        }
    }

    fn exit_code(args: &[&str], under_copilot: bool, payload: &str) -> u8 {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let exit = run_with(
            FailingHook(Cell::new(0)),
            args.iter().map(OsString::from),
            under_copilot,
            &mut payload.as_bytes(),
            &mut stdout,
            &mut stderr,
        );
        assert!(stdout.is_empty(), "{args:?}");
        assert!(!stderr.is_empty(), "{args:?}");
        exit
    }

    #[test]
    fn a_failing_hook_does_not_deny_the_tool_call_on_copilot() {
        let copilot = json!({"toolName": "bash", "toolArgs": "{\"command\":\"pwd\"}"}).to_string();
        let claude = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": "pwd"},
        })
        .to_string();
        let copilot_args = ["--agent", "copilot", "--event", "pre-tool-use"];
        assert_eq!(exit_code(&copilot_args, false, &copilot), 0);
        assert_eq!(exit_code(&copilot_args, false, "not JSON"), 0);
        assert_eq!(exit_code(&["--agent=claude"], false, &claude), 1);
        assert_eq!(exit_code(&["--agent=claude"], true, &claude), 0);
        assert_eq!(exit_code(&[], true, "not JSON"), 0);
    }

    #[test]
    fn argument_errors_fail_open_under_copilot_in_either_order() {
        for args in [
            &["--agent", "copilot", "--event", "bogus"][..],
            &["--event", "bogus", "--agent", "copilot"],
            &["--event=bogus", "--agent=copilot"],
        ] {
            assert_eq!(exit_code(args, false, "{}"), 0, "{args:?}");
        }
        assert_eq!(
            exit_code(&["--agent", "claude", "--event", "bogus"], false, "{}"),
            1
        );
    }

    struct WritesFromAnotherThread;

    impl HookHandler for WritesFromAnotherThread {
        async fn stop(&self, _: &crate::hook::StopInput) -> Result<crate::hook::StopOutput> {
            tokio::task::spawn_blocking(|| std::io::stderr().write_all(b"")).await??;
            Ok(crate::hook::StopOutput::default())
        }
    }

    #[test]
    fn a_handler_can_write_to_stderr_from_another_thread() {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let exit = run_on_stdio(
                WritesFromAnotherThread,
                std::iter::empty(),
                false,
                &mut br#"{"Stop":{}}"#.as_slice(),
            );
            let _ = done.send(exit);
        });
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(0)
        );
    }

    #[test]
    fn duplicate_flags_and_non_hook_agents_are_rejected() {
        for args in [
            vec!["--agent=claude", "--agent=kiro"],
            vec!["--agent=claude", "--event=stop", "--event=session-start"],
            vec!["--agent=goose"],
            vec!["--agent=opencode"],
        ] {
            assert!(Options::parse(args.iter().map(OsString::from)).is_err());
        }
    }
}
