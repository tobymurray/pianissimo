//! Exercise-linked capture and the date-organized recording identifier.
use serde::{Deserialize, Serialize};

use crate::{check_text, Exercise};

pub const COMMENT_LIMIT: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExerciseLink {
    pub lesson_id: String,
    pub exercise_id: String,
    pub lesson_title: String,
    pub exercise_title: String,
}

impl ExerciseLink {
    /// Lessons receive explicit exercise IDs when they are loaded.
    pub(crate) fn new(lesson_id: &str, lesson_title: &str, exercise: &Exercise) -> Self {
        Self {
            lesson_id: lesson_id.into(),
            exercise_id: exercise.id.clone().unwrap_or_default(),
            lesson_title: lesson_title.into(),
            exercise_title: exercise.title.clone(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_slug(&self.lesson_id)?;
        validate_slug(&self.exercise_id)?;
        check_text(&self.lesson_title, 160, true)?;
        check_text(&self.exercise_title, 160, true)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum ExerciseCapture {
    Recording {
        exercise: ExerciseLink,
    },
    Saved {
        exercise: ExerciseLink,
        id: String,
        session_id: String,
        take_number: u32,
    },
    Empty {
        exercise: ExerciseLink,
    },
    Failed {
        exercise: ExerciseLink,
        message: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "action", deny_unknown_fields)]
pub enum CaptureCommand {
    Start {
        exercise: ExerciseLink,
    },
    Stop {
        exercise: ExerciseLink,
    },
    Keep {
        id: String,
    },
    Discard {
        id: String,
    },
    /// Replaces the comment on any saved take. Empty text removes it.
    Comment {
        id: String,
        comment: String,
    },
}

impl CaptureCommand {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Start { exercise } | Self::Stop { exercise } => exercise.validate(),
            Self::Keep { id } | Self::Discard { id } => match RecordingId::parse(id) {
                Some(parsed) if parsed.exercise.is_some() => Ok(()),
                _ => Err("Invalid exercise take ID.".into()),
            },
            Self::Comment { id, comment } => {
                RecordingId::parse(id).ok_or("Invalid take ID.")?;
                validate_comment(comment)
            }
        }
    }
}

pub fn validate_comment(comment: &str) -> Result<(), String> {
    check_text(comment, COMMENT_LIMIT, false).map_err(|error| format!("Comment: {error}"))
}

/// Trims a comment and treats blank text as no comment.
pub fn normalize_comment(comment: &str) -> Option<String> {
    let comment = comment.trim();
    (!comment.is_empty()).then(|| comment.into())
}

pub(crate) fn validate_slug(value: &str) -> Result<(), String> {
    let letter_or_digit = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if value.len() <= 32
        && value.bytes().next().is_some_and(letter_or_digit)
        && value.bytes().last().is_some_and(letter_or_digit)
        && value.bytes().all(|b| letter_or_digit(b) || b == b'-')
    {
        Ok(())
    } else {
        Err("IDs must use 1–32 lowercase ASCII letters, digits, or interior hyphens.".into())
    }
}

pub(crate) fn slugify(title: &str, fallback: &str) -> String {
    let slug: String = title
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(24)
        .collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        fallback.into()
    } else {
        slug.into()
    }
}

pub struct RecordingId<'a> {
    pub timestamp: &'a str,
    pub sequence: u32,
    pub exercise: Option<(&'a str, &'a str)>,
}

impl<'a> RecordingId<'a> {
    pub fn parse(id: &'a str) -> Option<Self> {
        let mut parts = id.split("__");
        let base = parts.next()?;
        let exercise = match (parts.next(), parts.next(), parts.next()) {
            (None, None, None) => None,
            (Some(lesson), Some(exercise), None) => {
                validate_slug(lesson).ok()?;
                validate_slug(exercise).ok()?;
                Some((lesson, exercise))
            }
            _ => return None,
        };
        let timestamp = base.get(..19)?;
        let (day, time) = timestamp.split_once('_')?;
        if !date_directory(day) || !decimal_segments(time, &[2, 2, 2]) {
            return None;
        }
        let sequence = match base.get(19..)? {
            "" => 0,
            suffix => {
                let number = suffix.strip_prefix('-')?;
                if !number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                number.parse().ok()?
            }
        };
        Some(Self {
            timestamp,
            sequence,
            exercise,
        })
    }

    pub fn date(&self) -> &'a str {
        &self.timestamp[..10]
    }
}

pub fn date_directory(value: &str) -> bool {
    decimal_segments(value, &[4, 2, 2])
}

fn decimal_segments(value: &str, widths: &[usize]) -> bool {
    let mut parts = value.split('-');
    widths.iter().all(|width| {
        parts
            .next()
            .is_some_and(|part| part.len() == *width && part.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linked_and_legacy_ids_and_rejects_paths() {
        let legacy = RecordingId::parse("2026-12-30_10-21-58-2").unwrap();
        assert_eq!(legacy.sequence, 2);
        assert_eq!(legacy.date(), "2026-12-30");
        assert!(legacy.exercise.is_none());
        let linked = RecordingId::parse("2026-12-30_10-21-58-10__warm-up__g-major").unwrap();
        assert_eq!(linked.sequence, 10);
        assert_eq!(linked.exercise, Some(("warm-up", "g-major")));
        for id in [
            "../../take",
            "2026-12-30_10-21-58__warm-up__../g-major",
            "2026-12-30_10-21-58__warm-up",
            "2026-12-30_10-21-58__warm-up__g-major__other",
            "2026-12-30_10-21-58__warm-up__g.major",
        ] {
            assert!(RecordingId::parse(id).is_none(), "{id}");
        }
    }
}
