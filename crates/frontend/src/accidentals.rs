use std::{borrow::Cow, sync::LazyLock};

use regex::{Captures, Regex};

pub fn lesson_text(text: &str) -> Cow<'_, str> {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b([A-G])([-‐‑ \t]*(?i:sharp|flat)|[#b])((?:(?:maj|min|dim|aug|sus|add|m)|-?[0-9]+|[b#][0-9]+)*)",
        )
        .unwrap()
    });
    NOTE.replace_all(text, |parts: &Captures| {
        let matched = parts.get(0).unwrap();
        let rest = &text[matched.end()..];
        if rest.starts_with(|character: char| character.is_alphanumeric() || character == '_') {
            return matched.as_str().to_owned();
        }

        let accidental = &parts[2];
        if &parts[1] == "A" && accidental.starts_with([' ', '\t']) {
            // In "A flat surface", A is an article. A note heading such as
            // "A flat major" has a musical term after the accidental.
            let before = text[..matched.start()].trim_end();
            let starts_sentence = before.is_empty() || before.ends_with(['.', '!', '?']);
            let next_word = rest.trim_start().split(|c: char| !c.is_alphabetic()).next();
            if starts_sentence
                && next_word.is_some_and(|word| {
                    !matches!(
                        word,
                        "" | "major"
                            | "minor"
                            | "scale"
                            | "scales"
                            | "chord"
                            | "chords"
                            | "arpeggio"
                            | "arpeggios"
                            | "note"
                            | "notes"
                            | "and"
                            | "or"
                    )
                })
            {
                return matched.as_str().to_owned();
            }
        }
        let mark = match accidental.trim_start_matches(['-', '‐', '‑', ' ', '\t']) {
            "#" => '♯',
            word if word.eq_ignore_ascii_case("sharp") => '♯',
            _ => '♭',
        };
        format!(
            "{}{mark}{}",
            &parts[1],
            parts[3].replace('#', "♯").replace('b', "♭")
        )
    })
}

pub fn chord_symbol(symbol: &str) -> String {
    let symbol = lesson_text(symbol);
    let mut characters = symbol.chars().peekable();
    let mut display = String::with_capacity(symbol.len());
    while let Some(character) = characters.next() {
        display.push(match character {
            '#' => '♯',
            'b' if characters.peek().is_some_and(char::is_ascii_digit) => '♭',
            _ => character,
        });
    }
    display
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_loaded_lesson_text_in_context() {
        assert_eq!(
            lesson_text("A flat surface helps. Play C sharp, B-flat and F#4, then try A flat."),
            "A flat surface helps. Play C♯, B♭ and F♯4, then try A♭."
        );
        assert_eq!(
            lesson_text("A flat major: Ab, Aboard, B-flatness, Ebm7b5, and E♭."),
            "A♭ major: A♭, Aboard, B-flatness, E♭m7♭5, and E♭."
        );
        assert_eq!(chord_symbol("Db7(b9,#11)/F#"), "D♭7(♭9,♯11)/F♯");
    }
}
