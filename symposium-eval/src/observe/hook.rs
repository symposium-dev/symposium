//! Hook calls observed in the JSONL files retained from a trial.
//!
//! These files are agent-writable evidence. The reader follows no final link, bounds
//! both the file and each line, and keeps malformed or unreadable input as an explicit
//! gap. It does not decide whether any call satisfies an expectation.

use std::fs::File;
use std::io::{BufReader, Read};
use std::num::NonZeroUsize;
use std::path::Path;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::file;
use crate::jsonl::{self, Line};

/// Larger than any hook log a session should leave.
pub(crate) const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;
/// More structured entries than a bounded evaluation session should produce.
const MAX_LOG_ENTRIES: usize = 4 * 1024;

pub(crate) const TRACE_PATH: &str = "hook-trace.jsonl";
pub(crate) const RECORDS_PATH: &str = "evidence/hook-records.jsonl";

/// Every readable entry in one hook log and whether the whole log was observable.
#[must_use = "hook observations must be interpreted or reported"]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HookLog<T> {
    observations: Vec<HookObservation<T>>,
    completeness: Completeness,
}

impl<T> HookLog<T> {
    #[cfg(test)]
    pub(crate) fn new(observations: Vec<HookObservation<T>>, completeness: Completeness) -> Self {
        Self {
            observations,
            completeness,
        }
    }

    pub(crate) fn observations(&self) -> &[HookObservation<T>] {
        &self.observations
    }

    pub(crate) fn completeness(&self) -> &Completeness {
        &self.completeness
    }
}

/// One decoded line in a hook log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookObservation<T> {
    pub(crate) value: T,
    pub(crate) source: HookSource,
}

/// One line from Symposium's hook trace.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct TraceCall {
    pub(crate) event: String,
    pub(crate) agent: String,
    pub(crate) exit_code: u8,
}

/// One line written by a task's plugin hook.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct PluginCall {
    pub(crate) hook: String,
    pub(crate) exit_code: u8,
}

/// Whether absence from a hook log is meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Completeness {
    Complete {
        source: HookSource,
    },
    Incomplete {
        first: EvidenceGap,
        additional: Vec<EvidenceGap>,
    },
}

impl Completeness {
    fn from_scan(source: HookSource, gaps: Vec<EvidenceGap>) -> Self {
        let mut gaps = gaps.into_iter();
        match gaps.next() {
            None => Self::Complete { source },
            Some(first) => Self::Incomplete {
                first,
                additional: gaps.collect(),
            },
        }
    }

    pub(crate) fn gaps(&self) -> impl Iterator<Item = &EvidenceGap> {
        let (first, additional) = match self {
            Self::Complete { .. } => (None, &[][..]),
            Self::Incomplete { first, additional } => (Some(first), additional.as_slice()),
        };
        first.into_iter().chain(additional)
    }
}

/// A stable location in the retained trial result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookSource {
    artifact: Artifact,
    line: Option<NonZeroUsize>,
}

impl HookSource {
    fn root(artifact: Artifact) -> Self {
        Self {
            artifact,
            line: None,
        }
    }

    fn line(artifact: Artifact, line: NonZeroUsize) -> Self {
        Self {
            artifact,
            line: Some(line),
        }
    }

    pub(crate) fn path(&self) -> &'static str {
        self.artifact.path()
    }

    pub(crate) fn line_number(&self) -> Option<NonZeroUsize> {
        self.line
    }

    /// Orders a file-level gap before every line. A line gap then occupies exactly the
    /// place where an observation could have been hidden.
    pub(crate) fn position(&self) -> usize {
        self.line.map_or(0, NonZeroUsize::get)
    }

    #[cfg(test)]
    pub(crate) fn trace(line: usize) -> Self {
        Self::line(Artifact::Trace, NonZeroUsize::new(line).unwrap())
    }

    #[cfg(test)]
    pub(crate) fn records(line: usize) -> Self {
        Self::line(Artifact::Records, NonZeroUsize::new(line).unwrap())
    }

    #[cfg(test)]
    pub(crate) fn trace_root() -> Self {
        Self::root(Artifact::Trace)
    }

    #[cfg(test)]
    pub(crate) fn records_root() -> Self {
        Self::root(Artifact::Records)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Artifact {
    Trace,
    Records,
}

impl Artifact {
    const fn path(self) -> &'static str {
        match self {
            Self::Trace => TRACE_PATH,
            Self::Records => RECORDS_PATH,
        }
    }
}

/// One place where a hook log could not be completely observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EvidenceGap {
    pub(crate) source: HookSource,
    pub(crate) reason: GapReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GapReason {
    /// The file could not be opened or read safely.
    Unreadable,
    /// A line was not valid for this log's record type.
    Malformed,
    /// A line exceeded the shared JSONL line bound.
    LineTooLong,
    /// The file grew beyond the total log bound while it was being read.
    Truncated,
    /// More structured entries remained than the result can safely retain.
    ScanLimitExceeded,
}

pub(crate) fn trace(path: &Path) -> HookLog<TraceCall> {
    read(path, Artifact::Trace, MAX_LOG_BYTES)
}

pub(crate) fn records(path: &Path) -> HookLog<PluginCall> {
    read(path, Artifact::Records, MAX_LOG_BYTES)
}

fn read<T: DeserializeOwned>(path: &Path, artifact: Artifact, limit: u64) -> HookLog<T> {
    let root = HookSource::root(artifact);
    match file::open(path, limit) {
        Ok(Some(file)) => read_opened(file, artifact, limit),
        Ok(None) => HookLog {
            observations: Vec::new(),
            completeness: Completeness::Complete { source: root },
        },
        Err(_) => HookLog {
            observations: Vec::new(),
            completeness: Completeness::from_scan(
                root.clone(),
                vec![EvidenceGap {
                    source: root,
                    reason: GapReason::Unreadable,
                }],
            ),
        },
    }
}

fn read_opened<T: DeserializeOwned>(file: File, artifact: Artifact, limit: u64) -> HookLog<T> {
    // Bounded again in case the file grows after `file::open` checks its size.
    let mut input = BufReader::new(file.take(limit + 1));
    let mut bytes = Vec::new();
    let mut observations = Vec::new();
    let mut gaps = Vec::new();
    let mut lines = 0usize;
    loop {
        let next = NonZeroUsize::new(lines + 1).expect("hook log line numbers start at one");
        match jsonl::next_line(&mut input, &mut bytes) {
            Ok(Line::End) if input.get_ref().limit() == 0 => {
                gaps.push(EvidenceGap {
                    source: HookSource::line(artifact, next),
                    reason: GapReason::Truncated,
                });
                break;
            }
            Ok(Line::End) => break,
            Ok(Line::Read | Line::TooLong) if input.get_ref().limit() == 0 => {
                // The total-log bound, rather than the file's end, terminated this
                // line. Do not parse a prefix or place the gap on the next line.
                gaps.push(EvidenceGap {
                    source: HookSource::line(artifact, next),
                    reason: GapReason::Truncated,
                });
                break;
            }
            Ok(Line::TooLong) => {
                lines = next.get();
                if observations.len() + gaps.len() >= MAX_LOG_ENTRIES {
                    gaps.push(EvidenceGap {
                        source: HookSource::line(artifact, next),
                        reason: GapReason::ScanLimitExceeded,
                    });
                    break;
                }
                gaps.push(EvidenceGap {
                    source: HookSource::line(artifact, next),
                    reason: GapReason::LineTooLong,
                });
            }
            Ok(Line::Read) => {
                lines = next.get();
                if bytes.trim_ascii().is_empty() {
                    continue;
                }
                let source = HookSource::line(artifact, next);
                if observations.len() + gaps.len() >= MAX_LOG_ENTRIES {
                    gaps.push(EvidenceGap {
                        source,
                        reason: GapReason::ScanLimitExceeded,
                    });
                    break;
                }
                match serde_json::from_slice(&bytes) {
                    Ok(value) => observations.push(HookObservation { value, source }),
                    Err(_) => gaps.push(EvidenceGap {
                        source,
                        reason: GapReason::Malformed,
                    }),
                }
            }
            Err(_) => {
                gaps.push(EvidenceGap {
                    source: HookSource::line(artifact, next),
                    reason: GapReason::Unreadable,
                });
                break;
            }
        }
    }
    let source = HookSource::root(artifact);
    HookLog {
        observations,
        completeness: Completeness::from_scan(source, gaps),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn trace_line(event: &str, agent: &str, exit_code: u8) -> String {
        serde_json::json!({ "event": event, "agent": agent, "exit_code": exit_code }).to_string()
    }

    fn record_line(hook: &str, exit_code: u8) -> String {
        serde_json::json!({ "hook": hook, "exit_code": exit_code }).to_string()
    }

    fn write(lines: &[String]) -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("log.jsonl");
        fs::write(&path, lines.join("\n")).unwrap();
        (dir, path)
    }

    #[test]
    fn reads_trace_calls_without_interpreting_them() {
        let (_dir, path) = write(&[
            trace_line("SessionStart", "claude", 0),
            trace_line("Stop", "claude", 2),
        ]);

        let log = trace(&path);

        assert_eq!(log.observations().len(), 2);
        assert_eq!(log.observations()[0].value.event, "SessionStart");
        assert_eq!(log.observations()[1].value.exit_code, 2);
        assert_eq!(log.observations()[1].source.line_number().unwrap().get(), 2);
        assert!(matches!(log.completeness(), Completeness::Complete { .. }));
    }

    #[test]
    fn reads_plugin_records_without_interpreting_them() {
        let (_dir, path) = write(&[record_line("first", 0), record_line("second", 1)]);

        let log = records(&path);

        assert_eq!(log.observations().len(), 2);
        assert_eq!(log.observations()[0].value.hook, "first");
        assert_eq!(log.observations()[1].value.exit_code, 1);
        assert!(matches!(log.completeness(), Completeness::Complete { .. }));
    }

    #[test]
    fn a_missing_log_is_a_complete_empty_observation() {
        let dir = TempDir::new().unwrap();

        let log = trace(&dir.path().join("absent.jsonl"));

        assert!(log.observations().is_empty());
        assert!(matches!(
            log.completeness(),
            Completeness::Complete { source } if source.path() == TRACE_PATH
        ));
    }

    #[test]
    fn malformed_lines_are_ordered_gaps_beside_readable_calls() {
        let (_dir, path) = write(&[
            trace_line("SessionStart", "claude", 0),
            "not json".to_owned(),
            trace_line("Stop", "claude", 0),
        ]);

        let log = trace(&path);
        let gaps = log.completeness().gaps().collect::<Vec<_>>();

        assert_eq!(log.observations().len(), 2);
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].source.line_number().unwrap().get(), 2);
        assert_eq!(gaps[0].reason, GapReason::Malformed);
    }

    #[test]
    fn an_overlong_line_is_skipped_without_hiding_later_calls() {
        let overlong = format!(r#"{{"pad":"{}"}}"#, "x".repeat(jsonl::MAX_LINE));
        let (_dir, path) = write(&[overlong, record_line("later", 0)]);

        let log = records(&path);
        let [gap] = log.completeness().gaps().collect::<Vec<_>>()[..] else {
            panic!("expected one gap")
        };

        assert_eq!(log.observations().len(), 1);
        assert_eq!(log.observations()[0].value.hook, "later");
        assert_eq!(log.observations()[0].source.line_number().unwrap().get(), 2);
        assert_eq!(gap.source.line_number().unwrap().get(), 1);
        assert_eq!(gap.reason, GapReason::LineTooLong);
    }

    #[test]
    fn a_file_over_the_total_bound_is_an_unreadable_root_gap() {
        let (_dir, path) = write(&[record_line("first", 0)]);

        let log: HookLog<PluginCall> = read(&path, Artifact::Records, 1);
        let [gap] = log.completeness().gaps().collect::<Vec<_>>()[..] else {
            panic!("expected one gap")
        };

        assert!(log.observations().is_empty());
        assert_eq!(gap.source.position(), 0);
        assert_eq!(gap.reason, GapReason::Unreadable);
    }

    #[test]
    fn growth_past_the_total_bound_is_a_gap_on_the_partial_line() {
        let (_dir, path) = write(&[record_line("first", 0), record_line("second", 0)]);
        let file = File::open(path).unwrap();

        let log: HookLog<PluginCall> = read_opened(file, Artifact::Records, 5);
        let [gap] = log.completeness().gaps().collect::<Vec<_>>()[..] else {
            panic!("expected one gap")
        };

        assert!(log.observations().is_empty());
        assert_eq!(gap.source.line_number().unwrap().get(), 1);
        assert_eq!(gap.reason, GapReason::Truncated);
    }

    #[test]
    fn structured_entries_are_bounded_separately_from_raw_bytes() {
        let line = record_line("first", 0);
        let lines = vec![line; MAX_LOG_ENTRIES + 1];
        let (_dir, path) = write(&lines);

        let log = records(&path);
        let gaps = log.completeness().gaps().collect::<Vec<_>>();

        assert_eq!(log.observations().len(), MAX_LOG_ENTRIES);
        assert_eq!(gaps.len(), 1);
        assert_eq!(
            gaps[0].source.line_number().unwrap().get(),
            MAX_LOG_ENTRIES + 1
        );
        assert_eq!(gaps[0].reason, GapReason::ScanLimitExceeded);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, trace_line("SessionStart", "claude", 0)).unwrap();
        let link = dir.path().join("link");
        symlink(&target, &link).unwrap();

        let log = trace(&link);

        assert!(log.observations().is_empty());
        assert_eq!(
            log.completeness().gaps().next().unwrap().reason,
            GapReason::Unreadable
        );
    }
}
