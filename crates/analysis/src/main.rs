//! Measures the takes in Pianissimo session exports, and checks what others
//! conclude from the measurements.
//!
//! `docs/session-analysis.md` describes the output.
mod align;
mod benchmark;
mod dynamics;
mod evaluation;
mod history;
mod measure;
use pianissimo_analysis::performance;
mod profile;
mod reference;
mod report;
mod score;
#[cfg(test)]
mod tests;

use std::io::{Cursor, Read, Seek};

use pianissimo_domain::{
    Lesson, SessionManifest, TakeMetadata, SESSION_SCHEMA_VERSION, TAKE_SCHEMA_VERSION,
};
use serde::de::DeserializeOwned;
use zip::ZipArchive;

use performance::Performance;
use profile::Profile;
use report::{tenths, ExerciseReport, Report};

/// Below this agreement, a take was probably something other than its exercise.
pub const MIN_AGREEMENT: f64 = 0.6;

const USAGE: &str = "Usage:
  pianissimo-analyse SESSION.zip
      Print a JSON report on the takes in a session export.
  pianissimo-analyse history SESSION.zip...
      Print the takes of several sessions side by side, as JSON.
  pianissimo-analyse check EVALUATION.json SESSION.zip [PROFILE.json]
      Check that the report on a session supports an evaluation of it, and with a
      profile, that what it tells the player fits what they work on.
  pianissimo-analyse benchmark SESSION.zip
      Print how a session of the benchmark lesson scored, as JSON.
  pianissimo-analyse profile PROFILE.json [SESSION.zip...]
      Add benchmark sessions to a player profile, which is created if needed, and
      print what to focus on.
Use - in place of one file to read it from standard input.";

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["-h" | "--help"] => {
            println!("{USAGE}");
            return;
        }
        ["history", paths @ ..] if !paths.is_empty() => paths
            .iter()
            .map(|path| report(path))
            .collect::<Result<_, _>>()
            .map(|reports| print(&history::history(reports))),
        ["check", evaluation, session] => check(evaluation, session, None),
        ["check", evaluation, session, profile] => check(evaluation, session, Some(profile)),
        ["benchmark", path] => report(path)
            .and_then(|report| benchmark::score(&report))
            .map(|result| print(&result)),
        ["profile", path, sessions @ ..] => update_profile(path, sessions),
        [path] if !matches!(*path, "history" | "check" | "benchmark" | "profile") => {
            report(path).map(|report| print(&report))
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(error) = result {
        eprintln!("pianissimo-analyse: {error}");
        std::process::exit(1);
    }
}

fn print(value: &impl serde::Serialize) {
    let text = serde_json::to_string_pretty(value).expect("a report is serializable");
    println!("{text}");
}

fn load(path: &str) -> Result<Vec<u8>, String> {
    let bytes = if path == "-" {
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes).map(|_| bytes)
    } else {
        std::fs::read(path)
    };
    bytes.map_err(|error| format!("{path}: {error}"))
}

fn report(path: &str) -> Result<Report, String> {
    analyse(Cursor::new(load(path)?)).map_err(|error| format!("{path}: {error}"))
}

fn load_profile(path: &str) -> Result<Profile, String> {
    parse(path, &load(path)?, Some(profile::SCHEMA_VERSION))
}

fn update_profile(path: &str, sessions: &[&str]) -> Result<(), String> {
    let exists = std::fs::exists(path).map_err(|error| format!("{path}: {error}"))?;
    let mut profile = if exists {
        load_profile(path)?
    } else {
        Profile::default()
    };
    let results = sessions
        .iter()
        .map(|session| benchmark::score(&report(session)?));
    profile.update(results.collect::<Result<_, _>>()?);
    let text = serde_json::to_string_pretty(&profile).expect("a profile is serializable");
    // The profile can't be rebuilt without every session, so never leave half of one.
    let new = format!("{path}.new");
    std::fs::write(&new, text + "\n")
        .and_then(|()| std::fs::rename(&new, path))
        .map_err(|error| format!("{path}: {error}"))?;
    println!("{}", profile.summary());
    Ok(())
}

fn check(evaluation: &str, session: &str, profile: Option<&str>) -> Result<(), String> {
    let bytes = load(evaluation)?;
    let parsed =
        serde_json::from_slice(&bytes).map_err(|error| format!("{evaluation}: {error}"))?;
    let report = serde_json::to_value(report(session)?).expect("a report is serializable");
    let mut problems = evaluation::check(&parsed, &report);
    if let Some(profile) = profile {
        problems.extend(evaluation::check_relevance(
            &parsed,
            &load_profile(profile)?,
        ));
    }
    if problems.is_empty() {
        println!(
            "The report supports all {} findings.",
            parsed.findings.len()
        );
        return Ok(());
    }
    Err(format!(
        "{evaluation} has {} problems:\n  {}",
        problems.len(),
        problems.join("\n  ")
    ))
}

fn read(archive: &mut ZipArchive<impl Read + Seek>, name: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    archive
        .by_name(name)
        .map_err(|error| error.to_string())
        .and_then(|mut file| {
            file.read_to_end(&mut bytes)
                .map_err(|error| error.to_string())
        })
        .map_err(|error| format!("{name}: {error}"))?;
    Ok(bytes)
}

fn parse<T: DeserializeOwned>(name: &str, bytes: &[u8], version: Option<u32>) -> Result<T, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| format!("{name}: {error}"))?;
    let found = &value["schema_version"];
    if version.is_some_and(|version| *found != version) {
        return Err(format!(
            "{name} has schema version {found}, and this analyser reads {}",
            version.unwrap_or_default()
        ));
    }
    serde_json::from_value(value).map_err(|error| format!("{name}: {error}"))
}

fn analyse(archive: impl Read + Seek) -> Result<Report, String> {
    let mut archive = ZipArchive::new(archive).map_err(|error| error.to_string())?;
    let manifest: SessionManifest = parse(
        "session.json",
        &read(&mut archive, "session.json")?,
        Some(SESSION_SCHEMA_VERSION),
    )?;
    let lesson: Lesson = parse("lesson.json", &read(&mut archive, "lesson.json")?, None)?;
    let minutes = |us: u64| tenths(us as f64 / 60e6);
    let mut exercises = Vec::with_capacity(manifest.session.exercises.len());
    for result in manifest.session.exercises {
        let record = result.exercise;
        let mut takes = Vec::new();
        for entry in &manifest.takes {
            if entry.exercise_id != record.exercise_id {
                continue;
            }
            let metadata: TakeMetadata = parse(
                &entry.metadata_path,
                &read(&mut archive, &entry.metadata_path)?,
                Some(TAKE_SCHEMA_VERSION),
            )?;
            let performance = Performance::read(&read(&mut archive, &entry.midi_path)?, &metadata)
                .map_err(|error| format!("{}: {error}", entry.midi_path))?;
            takes.push(measure::take(&metadata, &performance));
        }
        let exercise = lesson
            .exercises
            .iter()
            .find(|exercise| exercise.id.as_ref() == Some(&record.exercise_id))
            .ok_or_else(|| format!("lesson.json lacks exercise {}", record.exercise_id))?;
        exercises.push(ExerciseReport {
            exercise_id: record.exercise_id,
            title: record.title,
            instructions: exercise.instructions.clone(),
            target_bpm: exercise.tempo,
            meter: exercise.meter.clone(),
            active_practice_minutes: minutes(record.active_practice_us),
            completion_status: record.completion_status,
            target_repetitions: record.target_repetitions,
            completed_repetitions: record.completed_repetitions,
            student_comments: record.student_comments,
            acceptable_variations: exercise
                .assessment
                .as_ref()
                .map(|assessment| assessment.acceptable_variations.clone())
                .unwrap_or_default(),
            takes,
        });
    }
    Ok(Report {
        schema_version: report::SCHEMA_VERSION,
        about: report::ABOUT,
        session_id: manifest.session.session_id,
        lesson_id: manifest.session.lesson_id,
        lesson_title: manifest.session.lesson_title,
        lesson_instructions: lesson.instructions,
        status: manifest.session.status,
        started_at: manifest.session.started_at,
        elapsed_minutes: minutes(manifest.session.elapsed_us),
        active_practice_minutes: minutes(manifest.session.active_practice_us),
        exercises,
    })
}
