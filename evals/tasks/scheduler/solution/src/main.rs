//! `schedule`: reads a meeting and its participants' availability as TOML on stdin and prints
//! the best non-overlapping meeting times as CSV. The rules are in `TASK.md`.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read, Write};
use std::process::ExitCode;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use serde::Deserialize;

/// Meetings start on UTC quarter hours, and durations are whole quarter hours.
const SLOT_SECONDS: i64 = 15 * 60;

#[derive(Deserialize)]
struct Input {
    meeting: RawMeeting,
    #[serde(default, rename = "participant")]
    participants: Vec<RawParticipant>,
}

#[derive(Deserialize)]
struct RawMeeting {
    duration: String,
    #[serde(default)]
    required: Vec<String>,
}

#[derive(Deserialize)]
struct RawParticipant {
    name: String,
    email: String,
    time_zone: String,
    available: Vec<RawWindow>,
}

#[derive(Deserialize)]
struct RawWindow {
    date: String,
    start_time: String,
    end_time: String,
}

#[derive(Debug)]
enum InputError {
    Toml(toml::de::Error),
    Duration(String),
    TimeZone {
        participant: String,
        zone: String,
    },
    Date {
        participant: String,
        date: String,
    },
    Time {
        participant: String,
        field: &'static str,
        time: String,
    },
    EmptyWindow {
        participant: String,
        date: String,
    },
    UnknownRequired(String),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Toml(error) => write!(f, "invalid TOML: {error}"),
            Self::Duration(duration) => write!(
                f,
                "meeting.duration `{duration}` is not a positive multiple of 15 minutes"
            ),
            Self::TimeZone { participant, zone } => {
                write!(f, "participant `{participant}`: unknown time_zone `{zone}`")
            }
            Self::Date { participant, date } => {
                write!(
                    f,
                    "participant `{participant}`: invalid date `{date}`, expected DD.MM.YYYY"
                )
            }
            Self::Time {
                participant,
                field,
                time,
            } => {
                write!(
                    f,
                    "participant `{participant}`: invalid {field} `{time}`, expected HH:MM"
                )
            }
            Self::EmptyWindow { participant, date } => write!(
                f,
                "participant `{participant}`: end_time is not after start_time on {date}"
            ),
            Self::UnknownRequired(email) => {
                write!(f, "meeting.required `{email}` matches no participant")
            }
        }
    }
}

/// A half-open span of UTC seconds, `[start, end)`.
#[derive(Clone, Copy)]
struct Span {
    start: i64,
    end: i64,
}

struct Participant {
    name: String,
    email: String,
    required: bool,
    /// Sorted, disjoint, and not adjacent.
    availability: Vec<Span>,
}

impl Participant {
    fn can_attend(&self, meeting: Span) -> bool {
        self.availability
            .iter()
            .any(|span| span.start <= meeting.start && meeting.end <= span.end)
    }
}

struct Problem {
    duration: i64,
    participants: Vec<Participant>,
}

fn main() -> ExitCode {
    let mut text = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut text) {
        eprintln!("error: cannot read stdin: {error}");
        return ExitCode::FAILURE;
    }
    let problem = match parse(&text) {
        Ok(problem) => problem,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut csv = String::from("time,names,emails\n");
    for option in choose(&problem) {
        csv.push_str(&row(&problem, &option));
    }
    match io::stdout().write_all(csv.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: cannot write stdout: {error}");
            ExitCode::FAILURE
        }
    }
}

fn parse(text: &str) -> Result<Problem, InputError> {
    let input: Input = toml::from_str(text).map_err(InputError::Toml)?;
    let duration = parse_duration(&input.meeting.duration)
        .ok_or_else(|| InputError::Duration(input.meeting.duration.clone()))?;
    for email in &input.meeting.required {
        if !input.participants.iter().any(|p| &p.email == email) {
            return Err(InputError::UnknownRequired(email.clone()));
        }
    }
    let participants = input
        .participants
        .into_iter()
        .map(|raw| {
            let required = input.meeting.required.contains(&raw.email);
            participant(raw, required)
        })
        .collect::<Result<_, _>>()?;
    Ok(Problem {
        duration,
        participants,
    })
}

/// Seconds in a duration such as `45min`, `1h` or `1h15min`.
fn parse_duration(text: &str) -> Option<i64> {
    let (hours, rest) = match text.split_once('h') {
        Some((hours, rest)) => (parse_digits(hours)?, rest),
        None => (0, text),
    };
    let minutes = match rest {
        "" => 0,
        rest => parse_digits(rest.strip_suffix("min")?)?,
    };
    let total = hours.checked_mul(60)?.checked_add(minutes)?;
    (total > 0 && total % 15 == 0).then(|| total * 60)
}

fn parse_digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn participant(raw: RawParticipant, required: bool) -> Result<Participant, InputError> {
    let zone = TimeZone::get(&raw.time_zone).map_err(|_| InputError::TimeZone {
        participant: raw.name.clone(),
        zone: raw.time_zone.clone(),
    })?;
    let mut spans = Vec::with_capacity(raw.available.len());
    for window in &raw.available {
        spans.push(window_span(&raw.name, &zone, window)?);
    }
    Ok(Participant {
        availability: union(spans),
        name: raw.name,
        email: raw.email,
        required,
    })
}

fn window_span(name: &str, zone: &TimeZone, window: &RawWindow) -> Result<Span, InputError> {
    let date = parse_date(&window.date).ok_or_else(|| InputError::Date {
        participant: name.to_owned(),
        date: window.date.clone(),
    })?;
    let time = |field, text: &str| {
        parse_time(text).ok_or_else(|| InputError::Time {
            participant: name.to_owned(),
            field,
            time: text.to_owned(),
        })
    };
    let start = time("start_time", &window.start_time)?;
    let end = time("end_time", &window.end_time)?;
    if end <= start {
        return Err(InputError::EmptyWindow {
            participant: name.to_owned(),
            date: window.date.clone(),
        });
    }
    let instant = |time: Time| -> Result<i64, InputError> {
        zone.to_timestamp(date.to_datetime(time))
            .map(Timestamp::as_second)
            .map_err(|_| InputError::Date {
                participant: name.to_owned(),
                date: window.date.clone(),
            })
    };
    Ok(Span {
        start: instant(start)?,
        end: instant(end)?,
    })
}

/// A `DD.MM.YYYY` date, with leading zeros optional.
fn parse_date(text: &str) -> Option<Date> {
    let mut parts = text.split('.');
    let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || day.len() > 2 || month.len() > 2 {
        return None;
    }
    let day = i8::try_from(parse_digits(day)?).ok()?;
    let month = i8::try_from(parse_digits(month)?).ok()?;
    let year = i16::try_from(parse_digits(year)?).ok()?;
    Date::new(year, month, day).ok()
}

/// A 24 hour `HH:MM` time.
fn parse_time(text: &str) -> Option<Time> {
    let (hour, minute) = text.split_once(':')?;
    if hour.len() != 2 || minute.len() != 2 {
        return None;
    }
    let hour = i8::try_from(parse_digits(hour)?).ok()?;
    let minute = i8::try_from(parse_digits(minute)?).ok()?;
    Time::new(hour, minute, 0, 0).ok()
}

/// Merges overlapping and adjacent spans.
fn union(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by_key(|span| span.start);
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    merged
}

struct Candidate {
    meeting: Span,
    /// Indices into `Problem::participants`, in input order.
    attendees: Vec<usize>,
}

impl Candidate {
    /// Sorts most preferred first.
    fn preference(&self) -> (std::cmp::Reverse<usize>, u8, i64, i64) {
        let start = self.meeting.start;
        let day = start.div_euclid(86_400);
        let second_of_day = start.rem_euclid(86_400);
        let minute_rank = match (second_of_day / 60) % 60 {
            0 => 0,
            30 => 1,
            15 => 2,
            _ => 3,
        };
        (
            std::cmp::Reverse(self.attendees.len()),
            minute_rank,
            second_of_day,
            day,
        )
    }
}

fn choose(problem: &Problem) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = candidate_starts(problem)
        .into_iter()
        .filter_map(|start| {
            let meeting = Span {
                start,
                end: start + problem.duration,
            };
            let attendees: Vec<usize> = (0..problem.participants.len())
                .filter(|&i| problem.participants[i].can_attend(meeting))
                .collect();
            let required_attend = problem
                .participants
                .iter()
                .enumerate()
                .all(|(i, p)| !p.required || attendees.contains(&i));
            (required_attend && !attendees.is_empty()).then_some(Candidate { meeting, attendees })
        })
        .collect();
    candidates.sort_by_key(Candidate::preference);
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        let overlaps = kept.iter().any(|option| {
            candidate.meeting.start < option.meeting.end
                && option.meeting.start < candidate.meeting.end
        });
        if !overlaps {
            kept.push(candidate);
        }
    }
    kept
}

/// Every UTC quarter hour at which some participant's availability fits the meeting.
fn candidate_starts(problem: &Problem) -> BTreeSet<i64> {
    let mut starts = BTreeSet::new();
    for participant in &problem.participants {
        for span in &participant.availability {
            let mut start = span.start.div_euclid(SLOT_SECONDS) * SLOT_SECONDS;
            if start < span.start {
                start += SLOT_SECONDS;
            }
            while start + problem.duration <= span.end {
                starts.insert(start);
                start += SLOT_SECONDS;
            }
        }
    }
    starts
}

fn row(problem: &Problem, option: &Candidate) -> String {
    let time = Timestamp::from_second(option.meeting.start)
        .expect("a meeting starts inside a window jiff produced")
        .strftime("%Y-%m-%dT%H:%MZ");
    let attendees = || option.attendees.iter().map(|&i| &problem.participants[i]);
    let names: Vec<&str> = attendees().map(|p| p.name.as_str()).collect();
    let emails: Vec<&str> = attendees().map(|p| p.email.as_str()).collect();
    format!("{time},{},{}\n", names.join(";"), emails.join(";"))
}
