//! Search across all your prompts and the sessions report.
//!
//! A hit must contain every word of the query, ignoring case.

use crate::sources::{Prompt, Report};

/// The most hits shown, so a common word does not fill the screen.
pub const MAX_HITS: usize = 50;

#[derive(Clone, Debug, PartialEq)]
pub enum HitKind {
    Session,
    Prompt,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub kind: HitKind,
    /// One short line above the text: number, title, time, project.
    pub heading: String,
    pub text: String,
    pub resume_command: String,
}

#[derive(Clone, Debug, Default)]
pub struct Results {
    pub hits: Vec<Hit>,
    /// All matches, also those over MAX_HITS.
    pub session_matches: usize,
    pub prompt_matches: usize,
}

/// The query's words, lowercase. "  Kaufland  ACC " -> ["kaufland", "acc"]
pub fn query_words(query: &str) -> Vec<String> {
    query.split_whitespace().map(lowercase).collect()
}

/// Lowercases char by char, so the result has the same number of chars as the input.
/// That keeps char positions in the lowercase text valid in the original.
fn lowercase(text: &str) -> String {
    text.chars().map(lower_char).collect()
}

fn lower_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn matches_all(haystack: &str, words: &[String]) -> bool {
    let haystack = lowercase(haystack);
    words.iter().all(|word| haystack.contains(word.as_str()))
}

/// Sessions from the report first, then prompts newest first.
pub fn search(words: &[String], report: &Report, prompts: &[Prompt]) -> Results {
    let mut results = Results::default();
    if words.is_empty() {
        return results;
    }

    for session in &report.sessions {
        let haystack = format!(
            "{} {} {} {} {}",
            session.id, session.title, session.directory, session.when, session.summary
        );
        if !matches_all(&haystack, words) {
            continue;
        }
        results.session_matches += 1;
        if results.hits.len() >= MAX_HITS {
            continue;
        }
        let mut heading = format!("Session {} · {}", session.number, session.directory);
        if !session.title.is_empty() {
            heading = format!("Session {} · {} · {}", session.number, session.title, session.directory);
        }
        results.hits.push(Hit {
            kind: HitKind::Session,
            heading,
            text: session.summary.clone(),
            resume_command: session.resume_command(),
        });
    }

    for prompt in prompts {
        let haystack = format!("{} {} {}", prompt.text, prompt.project, prompt.session_id);
        if !matches_all(&haystack, words) {
            continue;
        }
        results.prompt_matches += 1;
        if results.hits.len() >= MAX_HITS {
            continue;
        }
        let mut resume_command = String::new();
        if !prompt.session_id.is_empty() {
            resume_command = format!("cd {} && claude --resume {}", prompt.project_path, prompt.session_id);
        }
        results.hits.push(Hit {
            kind: HitKind::Prompt,
            heading: format!("Prompt · {} · {}", prompt.when, prompt.project),
            text: prompt.text.clone(),
            resume_command,
        });
    }
    results
}

/// Splits `text` into pieces, each marked true where it matches one of the words.
/// "Kaufland keys", ["key"] -> [("Kaufland ", false), ("key", true), ("s", false)]
pub fn highlight(text: &str, words: &[String]) -> Vec<(String, bool)> {
    let original: Vec<char> = text.chars().collect();
    let lower: Vec<char> = original.iter().map(|c| lower_char(*c)).collect();
    let mut is_match = vec![false; original.len()];

    for word in words {
        let word: Vec<char> = word.chars().collect();
        if word.is_empty() || word.len() > lower.len() {
            continue;
        }
        for start in 0..=(lower.len() - word.len()) {
            if lower[start..start + word.len()] == word[..] {
                for flag in &mut is_match[start..start + word.len()] {
                    *flag = true;
                }
            }
        }
    }

    let mut pieces: Vec<(String, bool)> = Vec::new();
    for (index, c) in original.iter().enumerate() {
        let flag = is_match[index];
        match pieces.last_mut() {
            Some((piece, piece_flag)) if *piece_flag == flag => piece.push(*c),
            _ => pieces.push((c.to_string(), flag)),
        }
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::ReportSession;

    fn prompt(text: &str, project: &str) -> Prompt {
        Prompt {
            text: text.to_string(),
            project: project.to_string(),
            project_path: format!("~/work/{project}"),
            when: "12-15 10:00 UTC".to_string(),
            session_id: "00000000-1111-2222-3333-444444444444".to_string(),
        }
    }

    #[test]
    fn every_word_must_match_in_any_case() {
        let prompts = vec![
            prompt("Get the Kaufland keys from ACC", "playwright"),
            prompt("Kaufland order cron", "esb-op"),
        ];
        let results = search(&query_words("kaufland  acc"), &Report::default(), &prompts);
        assert_eq!(results.prompt_matches, 1);
        assert_eq!(results.hits[0].text, "Get the Kaufland keys from ACC");
        assert_eq!(
            results.hits[0].resume_command,
            "cd ~/work/playwright && claude --resume 00000000-1111-2222-3333-444444444444"
        );
    }

    #[test]
    fn sessions_come_before_prompts() {
        let report = Report {
            generated: String::new(),
            sessions: vec![ReportSession {
                number: "3".to_string(),
                id: "00000000-1111-2222-3333-444444444444".to_string(),
                summary: "Investigated a Kaufland order.".to_string(),
                ..ReportSession::default()
            }],
        };
        let prompts = vec![prompt("kaufland again", "esb-op")];
        let results = search(&query_words("Kaufland"), &report, &prompts);
        assert_eq!(results.session_matches, 1);
        assert_eq!(results.prompt_matches, 1);
        assert_eq!(results.hits[0].kind, HitKind::Session);
        assert_eq!(results.hits[1].kind, HitKind::Prompt);
    }

    #[test]
    fn highlights_every_match() {
        let pieces = highlight("Kaufland keys, KEY", &query_words("key"));
        let expected = vec![
            ("Kaufland ".to_string(), false),
            ("key".to_string(), true),
            ("s, ".to_string(), false),
            ("KEY".to_string(), true),
        ];
        assert_eq!(pieces, expected);
    }
}
