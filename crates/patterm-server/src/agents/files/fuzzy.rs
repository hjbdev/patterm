//! Fuzzy path matching for the @ file picker, modelled on fzf's v1 scorer
//! (TypeScript `FuzzyPathMatch`). Query characters must appear in order.
//! Matches score higher at path segment, word and camelCase boundaries and
//! when consecutive, and lose a little for each gap. A match inside the
//! file name beats the same match spread across directories. Whitespace
//! separates terms that must all match.
//!
//! Text is compared a character at a time; positions are character indices,
//! which callers turn into the UTF-16 indices the client highlights.

const SCORE_MATCH: i32 = 16;
const GAP_START: i32 = -3;
const GAP_EXTENSION: i32 = -1;
const BONUS_SEGMENT: i32 = 10;
const BONUS_WORD: i32 = 8;
const BONUS_CAMEL: i32 = 7;
const BONUS_CONSECUTIVE: i32 = 4;
const BONUS_NAME: i32 = 16;
const BONUS_NAME_PREFIX: i32 = 24;
const BONUS_NAME_EXACT: i32 = 48;

#[derive(Debug, PartialEq, Eq)]
pub struct PathMatch {
    pub score: i32,
    /// Character indices into the path of each matched character.
    pub positions: Vec<usize>,
}

/// Each character's lower case, kept one character long so indices into
/// the lowered text are indices into the original.
pub fn lower(text: &str) -> Vec<char> {
    text.chars().map(lower_char).collect()
}

/// [`lower`] over characters already split.
pub fn lower_chars(text: &[char]) -> Vec<char> {
    text.iter().copied().map(lower_char).collect()
}

pub(super) fn lower_char(character: char) -> char {
    let mut lowered = character.to_lowercase();
    match (lowered.next(), lowered.next()) {
        (Some(single), None) => single,
        _ => character,
    }
}

pub fn match_path(path: &[char], query: &str) -> Option<PathMatch> {
    let lowered_query: String = query.chars().map(lower_char).collect();
    let terms: Vec<Vec<char>> = lowered_query
        .split(char::is_whitespace)
        .filter(|term| !term.is_empty())
        .map(|term| term.chars().collect())
        .collect();
    if terms.is_empty() {
        return Some(PathMatch {
            score: 0,
            positions: Vec::new(),
        });
    }
    let lowered: Vec<char> = path.iter().copied().map(lower_char).collect();
    let mut score = 0;
    let mut positions = Vec::new();
    for term in &terms {
        let matched = match_term(path, &lowered, term)?;
        score += matched.score;
        positions.extend(matched.positions);
    }
    positions.sort_unstable();
    positions.dedup();
    Some(PathMatch { score, positions })
}

fn match_term(path: &[char], lowered: &[char], term: &[char]) -> Option<PathMatch> {
    let full = match_window(path, lowered, term, 0)?;
    // A term with a separator targets directories, so only whole-path
    // matching applies to it.
    if term.contains(&'/') {
        return Some(full);
    }
    // A directory path ends in `/`, and its name is the last segment.
    let name_end = if path.last() == Some(&'/') {
        path.len() - 1
    } else {
        path.len()
    };
    // As `lastIndexOf('/', nameEnd - 1) + 1`.
    let search_end = name_end.max(1).min(path.len());
    let name_start = path[..search_end]
        .iter()
        .rposition(|c| *c == '/')
        .map_or(0, |slash| slash + 1)
        .min(name_end);
    let Some(name) = match_window(path, lowered, term, name_start) else {
        return Some(full);
    };
    let lower_name = &lowered[name_start..name_end];
    let stem = match lower_name.iter().rposition(|c| *c == '.') {
        Some(dot) => &lower_name[..dot],
        None => lower_name,
    };
    let mut score = name.score + BONUS_NAME;
    if lower_name == term || stem == term {
        score += BONUS_NAME_EXACT;
    } else if lower_name.starts_with(term) {
        score += BONUS_NAME_PREFIX;
    }
    Some(if score >= full.score {
        PathMatch {
            score,
            positions: name.positions,
        }
    } else {
        full
    })
}

/// Finds the earliest end of an in-order match, then walks back to the
/// tightest start before scoring that window.
fn match_window(text: &[char], lowered: &[char], term: &[char], from: usize) -> Option<PathMatch> {
    let mut index = 0;
    let mut end = None;
    for (position, character) in lowered.iter().enumerate().skip(from) {
        if *character != term[index] {
            continue;
        }
        index += 1;
        if index == term.len() {
            end = Some(position);
            break;
        }
    }
    let end = end?;
    let mut start = end;
    let mut remaining = term.len();
    for position in (from..=end).rev() {
        if lowered[position] != term[remaining - 1] {
            continue;
        }
        start = position;
        remaining -= 1;
        if remaining == 0 {
            break;
        }
    }

    let mut score = 0;
    let mut consecutive = 0;
    let mut chunk_bonus = 0;
    let mut in_gap = false;
    let mut positions = Vec::new();
    let mut index = 0;
    for (position, character) in lowered.iter().enumerate().take(end + 1).skip(start) {
        if index >= term.len() || *character != term[index] {
            score += if in_gap { GAP_EXTENSION } else { GAP_START };
            in_gap = true;
            consecutive = 0;
            continue;
        }
        let mut bonus = boundary_bonus(text, position, from);
        if consecutive == 0 {
            chunk_bonus = bonus;
        } else {
            bonus = bonus.max(chunk_bonus).max(BONUS_CONSECUTIVE);
        }
        score += SCORE_MATCH + if index == 0 { bonus * 2 } else { bonus };
        positions.push(position);
        consecutive += 1;
        in_gap = false;
        index += 1;
    }
    Some(PathMatch { score, positions })
}

fn boundary_bonus(text: &[char], position: usize, from: usize) -> i32 {
    if position == from || position == 0 {
        return BONUS_SEGMENT;
    }
    let previous = text[position - 1];
    let current = text[position];
    if previous == '/' {
        BONUS_SEGMENT
    } else if matches!(previous, '-' | '_' | '.' | ' ') {
        BONUS_WORD
    } else if (previous.is_ascii_lowercase() && current.is_ascii_uppercase())
        || (!previous.is_ascii_digit() && current.is_ascii_digit())
    {
        BONUS_CAMEL
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(path: &str, query: &str) -> Option<i32> {
        match_path(&path.chars().collect::<Vec<_>>(), query).map(|matched| matched.score)
    }

    #[test]
    fn names_beat_directories_and_exact_names_win() {
        let exact = score("src/app/main.rs", "main").expect("match");
        let spread = score("src/main_window/app.rs", "main").expect("match");
        assert!(exact > spread, "{exact} {spread}");
        assert_eq!(score("src/app.rs", "zz"), None);
        let matched =
            match_path(&"src/FooBar.ts".chars().collect::<Vec<_>>(), "fb").expect("match");
        assert_eq!(matched.positions, [4, 7]);
        // Every term must match.
        assert!(score("src/app.rs", "src app").is_some());
        assert_eq!(score("src/app.rs", "src zed"), None);
    }

    #[test]
    fn a_directory_path_names_its_last_segment() {
        let matched =
            match_path(&"src/components/".chars().collect::<Vec<_>>(), "comp").expect("match");
        assert_eq!(matched.positions, [4, 5, 6, 7]);
    }
}
