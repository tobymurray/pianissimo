use std::fmt::Write;

// Older lessons used an attack grid in place of a score.
pub fn legacy_score(text: &str, meter: Option<&str>) -> Option<String> {
    if meter != Some("4/4") {
        return None;
    }
    let mut lines = text.lines();
    if lines.next()?.trim() != "● = attack; – = sustain. Each group is one beat (1 e & a)." {
        return None;
    }
    let mut cells = Vec::new();
    for (index, line) in lines.enumerate() {
        let bar = line.trim().strip_prefix(&format!("Bar {}:", index + 1))?;
        let mut beats = 0;
        for beat in bar.split('|') {
            let start = cells.len();
            for cell in beat.split_whitespace() {
                cells.push(match cell {
                    "●" => true,
                    "–" => false,
                    _ => return None,
                });
            }
            if cells.len() - start != 4 {
                return None;
            }
            beats += 1;
        }
        if beats != 4 {
            return None;
        }
    }
    if cells.first() != Some(&true) {
        return None;
    }

    let mut xml = String::from(concat!(
        r#"<score-partwise version="4.0"><part-list><score-part id="P1">"#,
        r#"<part-name>Rhythm</part-name></score-part></part-list><part id="P1">"#,
    ));
    for (bar, measure) in cells.chunks_exact(16).enumerate() {
        write!(xml, r#"<measure number="{}">"#, bar + 1).unwrap();
        if bar == 0 {
            xml.push_str(concat!(
                "<attributes><divisions>4</divisions><time><beats>4</beats>",
                "<beat-type>4</beat-type></time><clef><sign>G</sign><line>2</line></clef>",
                "</attributes>",
            ));
        }
        for (beat, group) in measure.chunks_exact(4).enumerate() {
            let notes: Vec<_> = std::iter::once(0)
                .chain((1..4).filter(|&slot| group[slot]))
                .chain(std::iter::once(4))
                .collect();
            let durations: Vec<_> = notes.windows(2).map(|slots| slots[1] - slots[0]).collect();
            for (index, &duration) in durations.iter().enumerate() {
                let start = 16 * bar + 4 * beat + notes[index];
                let tie_stop = !cells[start];
                let tie_start = cells.get(start + duration) == Some(&false);
                write_note(&mut xml, duration, tie_stop, tie_start, &durations, index);
            }
        }
        xml.push_str("</measure>");
    }
    xml.push_str("</part></score-partwise>");
    Some(xml)
}

fn write_note(
    xml: &mut String,
    duration: usize,
    tie_stop: bool,
    tie_start: bool,
    beat: &[usize],
    index: usize,
) {
    write!(
        xml,
        "<note><pitch><step>B</step><octave>4</octave></pitch><duration>{duration}</duration>"
    )
    .unwrap();
    let ties = [("stop", tie_stop), ("start", tie_start)];
    for (kind, enabled) in ties {
        if enabled {
            write!(xml, r#"<tie type="{kind}"/>"#).unwrap();
        }
    }
    xml.push_str(match duration {
        1 => "<type>16th</type>",
        2 => "<type>eighth</type>",
        3 => "<type>eighth</type><dot/>",
        _ => "<type>quarter</type>",
    });
    let previous = index.checked_sub(1).map(|i| beat[i]);
    let next = beat.get(index + 1).copied();
    if beat.len() > 1 {
        let beam = match (previous, next) {
            (None, _) => "begin",
            (_, None) => "end",
            _ => "continue",
        };
        write!(xml, r#"<beam number="1">{beam}</beam>"#).unwrap();
        if duration == 1 {
            let beam = match (previous, next) {
                (Some(1), Some(1)) => "continue",
                (Some(1), _) => "end",
                (_, Some(1)) => "begin",
                (_, None) => "backward hook",
                _ => "forward hook",
            };
            write!(xml, r#"<beam number="2">{beam}</beam>"#).unwrap();
        }
    }
    if tie_start || tie_stop {
        xml.push_str("<notations>");
        for (kind, enabled) in ties {
            if enabled {
                write!(xml, r#"<tied type="{kind}"/>"#).unwrap();
            }
        }
        xml.push_str("</notations>");
    }
    xml.push_str("</note>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engraves_a_legacy_grid_with_ties_across_the_beat_and_bar() {
        let grid = concat!(
            "● = attack; – = sustain. Each group is one beat (1 e & a).\n",
            "Bar 1: ● ● ● ● | ● – ● ● | ● ● ● – | ● ● – ●\n",
            "Bar 2: – – ● ● | – ● – ● | ● – ● – | – – ● ●"
        );
        let score = legacy_score(grid, Some("4/4")).unwrap();
        assert_eq!(score.matches("<note>").count(), 24);
        assert_eq!(score.matches(r#"<tie type="start"/>"#).count(), 3);
        assert_eq!(score.matches(r#"<tie type="stop"/>"#).count(), 3);
        assert!(score.contains(r#"<measure number="2">"#));
        assert!(legacy_score(grid, Some("3/4")).is_none());
        assert!(legacy_score("Play four even notes.", Some("4/4")).is_none());
    }
}
