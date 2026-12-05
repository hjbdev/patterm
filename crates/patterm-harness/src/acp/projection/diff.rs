//! ACP diffs carry whole files. Only the changed hunks are kept: a
//! transcript that stores every edited file in full grows past what the pane
//! can load.

use agent_client_protocol_schema::v1::ToolCallContent;

const CONTEXT: usize = 3;
// Marks a last line without its newline, which differs from the same line
// with one.
const NO_EOL: char = '\u{0}';
// Past this many edits the changed middle is shown as one replacement, which
// is still correct, only less precise.
const MAX_EDITS: usize = 1_000;
const MAX_HUNKS_LENGTH: usize = 128_000;

type Edit<'a> = (char, &'a str);

/// The unified diff of every `diff` part, or none.
pub(super) fn preview(content: &[ToolCallContent]) -> Option<String> {
    let parts: Vec<String> = content
        .iter()
        .filter_map(|part| match part {
            ToolCallContent::Diff(diff) => {
                let path = diff.path.to_string_lossy();
                let old = diff.old_text.as_deref();
                let (before, after) = (lines(old.unwrap_or_default()), lines(&diff.new_text));
                let before: Vec<&str> = before.iter().map(String::as_str).collect();
                let after: Vec<&str> = after.iter().map(String::as_str).collect();
                let hunks = hunks(&before, &after)?;
                // An oversized change stays identified by path; a cut patch
                // would pretend to describe the whole edit.
                (hunks.encode_utf16().count() <= MAX_HUNKS_LENGTH).then(|| {
                    let from = if old.is_none() {
                        "/dev/null"
                    } else {
                        path.as_ref()
                    };
                    format!("--- {from}\n+++ {path}\n{hunks}")
                })
            }
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

fn lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<String> = text
        .strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .map(str::to_owned)
        .collect();
    if !text.ends_with('\n')
        && let Some(last) = rows.last_mut()
    {
        last.push(NO_EOL);
    }
    rows
}

fn edits<'a>(before: &[&'a str], after: &[&'a str]) -> Vec<Edit<'a>> {
    let mut start = 0;
    while start < before.len() && start < after.len() && before[start] == after[start] {
        start += 1;
    }
    let (mut end_before, mut end_after) = (before.len(), after.len());
    while end_before > start && end_after > start && before[end_before - 1] == after[end_after - 1]
    {
        end_before -= 1;
        end_after -= 1;
    }
    let kept = |rows: &[&'a str]| rows.iter().map(|line| (' ', *line)).collect::<Vec<_>>();
    let mut out = kept(&before[..start]);
    out.extend(myers(&before[start..end_before], &after[start..end_after]));
    out.extend(kept(&before[end_before..]));
    out
}

// Myers' O(ND) diff.
fn myers<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Edit<'a>> {
    let replace = || {
        a.iter()
            .map(|line| ('-', *line))
            .chain(b.iter().map(|line| ('+', *line)))
            .collect()
    };
    if a.is_empty() || b.is_empty() {
        return replace();
    }
    let offset = (a.len() + b.len()).min(MAX_EDITS) + 1;
    let mut v = vec![0_usize; 2 * offset + 1];
    let mut trace = Vec::new();
    for d in 0..offset {
        trace.push(v.clone());
        let mut k = -(d as isize);
        while k <= d as isize {
            let at = |k: isize| v[(offset as isize + k) as usize];
            let mut x = if k == -(d as isize) || (k != d as isize && at(k - 1) < at(k + 1)) {
                at(k + 1)
            } else {
                at(k - 1) + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < a.len() && y < b.len() && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[(offset as isize + k) as usize] = x;
            if x >= a.len() && y >= b.len() {
                return backtrack(&trace, a, b, offset);
            }
            k += 2;
        }
    }
    replace()
}

fn backtrack<'a>(
    trace: &[Vec<usize>],
    a: &[&'a str],
    b: &[&'a str],
    offset: usize,
) -> Vec<Edit<'a>> {
    let mut edits = Vec::new();
    let (mut x, mut y) = (a.len(), b.len());
    for d in (1..trace.len()).rev() {
        let v = &trace[d];
        let at = |k: isize| v[(offset as isize + k) as usize];
        let k = x as isize - y as isize;
        let d = d as isize;
        let previous = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let previous_x = at(previous);
        let previous_y = (previous_x as isize - previous) as usize;
        while x > previous_x && y > previous_y {
            x -= 1;
            y -= 1;
            edits.push((' ', a[x]));
        }
        if x > previous_x {
            x -= 1;
            edits.push(('-', a[x]));
        } else {
            y -= 1;
            edits.push(('+', b[y]));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        edits.push((' ', a[x]));
    }
    edits.reverse();
    edits
}

fn hunks(before: &[&str], after: &[&str]) -> Option<String> {
    let edits = edits(before, after);
    let changed: Vec<usize> = edits
        .iter()
        .enumerate()
        .filter(|(_, (kind, _))| *kind != ' ')
        .map(|(index, _)| index)
        .collect();
    if changed.is_empty() {
        return None;
    }
    let mut output = Vec::new();
    let mut cursor = 0;
    while cursor < changed.len() {
        let first = changed[cursor];
        let mut last = first;
        while cursor + 1 < changed.len() && changed[cursor + 1] - last <= CONTEXT * 2 + 1 {
            cursor += 1;
            last = changed[cursor];
        }
        cursor += 1;
        let from = first.saturating_sub(CONTEXT);
        let to = (last + CONTEXT + 1).min(edits.len());
        let old_line = edits[..from]
            .iter()
            .filter(|(kind, _)| *kind != '+')
            .count();
        let new_line = edits[..from]
            .iter()
            .filter(|(kind, _)| *kind != '-')
            .count();
        let body = &edits[from..to];
        let old_count = body.iter().filter(|(kind, _)| *kind != '+').count();
        let new_count = body.iter().filter(|(kind, _)| *kind != '-').count();
        let start = |line: usize, count: usize| if count > 0 { line + 1 } else { line };
        output.push(format!(
            "@@ -{},{old_count} +{},{new_count} @@",
            start(old_line, old_count),
            start(new_line, new_count)
        ));
        for (kind, line) in body {
            match line.strip_suffix(NO_EOL) {
                Some(line) => {
                    output.push(format!("{kind}{line}"));
                    output.push("\\ No newline at end of file".into());
                }
                None => output.push(format!("{kind}{line}")),
            }
        }
    }
    Some(output.join("\n"))
}
