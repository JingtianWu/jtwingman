//! Carried code-fence state, so streamed candidates need not reparse all earlier Markdown. It
//! answers only when fence ownership is proven; every `None` needs the full parse.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProtectionScanState {
    fence: Option<(u8, usize)>,
    /// Paragraph syntax this tracker does not model; a blank line clears it.
    paragraph_ambiguous: bool,
    /// An unclassified delimiter: fence parity is unknown from here on.
    structural_unknown: bool,
    /// The trailing partial line; block structure is decided on whole lines.
    partial_line: String,
}

/// A fence-opening run of three or more backticks or tildes after up to three spaces:
/// its start and length.
fn fence_run(line: &str) -> Option<(usize, usize, u8)> {
    let bytes = line.as_bytes();
    let indent = bytes
        .iter()
        .take(4)
        .take_while(|byte| **byte == b' ')
        .count();
    if indent > 3 {
        return None;
    }
    let marker = *bytes.get(indent)?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let length = bytes[indent..]
        .iter()
        .take_while(|byte| **byte == marker)
        .count();
    (length >= 3).then_some((indent, length, marker))
}

fn is_blank_line(line: &str) -> bool {
    line.bytes().all(|byte| byte == b' ' || byte == b'\t')
}

/// A carriage return not followed by a line feed.
fn has_bare_carriage_return(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| *byte == b'\r' && bytes.get(index + 1) != Some(&b'\n'))
}

/// A run of three backticks or tildes anywhere in the line.
fn has_fence_delimiter(line: &str) -> bool {
    line.contains("```") || line.contains("~~~")
}

/// Block quotes, list items, indented code and tabbed indentation, which the tracker does not
/// model.
fn is_unmodeled_block_start(line: &str) -> bool {
    let bytes = line.as_bytes();
    let spaces = bytes.iter().take_while(|byte| **byte == b' ').count();
    if spaces >= 4 || bytes.get(spaces) == Some(&b'\t') {
        return true;
    }
    if spaces > 3 {
        return false;
    }
    let rest = &line[spaces..];
    let space_or_end = |at: usize| {
        rest[at..]
            .chars()
            .next()
            .is_none_or(crate::grammar::is_js_whitespace)
    };
    match rest.as_bytes().first() {
        Some(b'>') => true,
        Some(b'-' | b'*' | b'+') => space_or_end(1),
        Some(byte) if byte.is_ascii_digit() => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            digits <= 9
                && matches!(rest.as_bytes().get(digits), Some(b'.' | b')'))
                && space_or_end(digits + 1)
        }
        _ => false,
    }
}

impl ProtectionScanState {
    fn unknown(&self) -> bool {
        self.paragraph_ambiguous || self.structural_unknown
    }

    /// Applies one whole line, without its line break.
    fn apply_line(&mut self, line: &str) {
        if self.structural_unknown {
            return;
        }
        if let Some((fence_char, fence_length)) = self.fence {
            // Unicode whitespace cannot close a fence; accepting it would scrub literal text.
            if let Some((indent, length, marker)) = fence_run(line)
                && is_blank_line(&line[indent + length..])
                && marker == fence_char
                && length >= fence_length
            {
                self.fence = None;
            }
            return;
        }
        if is_blank_line(line) {
            self.paragraph_ambiguous = false;
            return;
        }
        if let Some((indent, length, marker)) = fence_run(line) {
            // Container-owned fences and backticks in a backtick info string need the parser.
            let info = &line[indent + length..];
            if self.paragraph_ambiguous || indent != 0 || (marker == b'`' && info.contains('`')) {
                self.structural_unknown = true;
                return;
            }
            self.fence = Some((marker, length));
            return;
        }
        if has_fence_delimiter(line) {
            self.structural_unknown = true;
            return;
        }
        if line.contains('`') || is_unmodeled_block_start(line) {
            self.paragraph_ambiguous = true;
        }
    }

    /// Feeds appended visible text into the state.
    pub(crate) fn advance(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if has_bare_carriage_return(text) {
            self.structural_unknown = true;
            return;
        }
        let Some(newline) = text.find('\n') else {
            self.partial_line.push_str(text);
            return;
        };
        let first = format!("{}{}", self.partial_line, &text[..newline]);
        self.apply_line(first.strip_suffix('\r').unwrap_or(&first));
        let mut cursor = newline + 1;
        while let Some(offset) = text[cursor..].find('\n') {
            let line = &text[cursor..cursor + offset];
            self.apply_line(line.strip_suffix('\r').unwrap_or(line));
            cursor += offset + 1;
        }
        self.partial_line = text[cursor..].to_string();
    }

    /// Whether each line start of `incoming` is inside a fence, as a lookup by offset into
    /// `incoming`; `None` when the carried state cannot prove it.
    pub(crate) fn fast_path(&self, incoming: &str) -> Option<FenceLookup> {
        if self.unknown() || has_bare_carriage_return(incoming) {
            return None;
        }
        let mut state = self.clone();
        let mut line_starts: Vec<(isize, bool)> = Vec::new();
        let mut index = 0;
        loop {
            if index >= incoming.len() && state.partial_line.is_empty() {
                // A final newline leaves no tail to ask about.
                break;
            }
            let newline = incoming[index..].find('\n').map(|offset| index + offset);
            let piece = &incoming[index..newline.unwrap_or(incoming.len())];
            let joined = format!("{}{piece}", state.partial_line);
            let line = joined.strip_suffix('\r').unwrap_or(&joined);
            // Offsets are into `incoming`; a carried partial line began before it.
            let line_start = index as isize - state.partial_line.len() as isize;
            if state.fence.is_some() {
                // A fence owns its delimiter lines before they complete.
                line_starts.push((line_start, true));
            } else if newline.is_none() {
                // An unfinished line can still become code.
                return None;
            } else {
                let mut probe = state.clone();
                probe.apply_line(line);
                if probe.unknown() {
                    return None;
                }
                match fence_run(line).filter(|_| probe.fence.is_some()) {
                    Some((indent, _, _)) => {
                        // The region starts at the delimiter run.
                        line_starts.push((line_start, false));
                        line_starts.push((line_start + indent as isize, true));
                    }
                    None => line_starts.push((line_start, false)),
                }
            }
            let Some(newline) = newline else {
                break;
            };
            state.apply_line(line);
            if state.unknown() {
                return None;
            }
            state.partial_line.clear();
            index = newline + 1;
        }
        Some(FenceLookup { line_starts })
    }
}

/// Line starts of an incoming text and whether a fence owns each.
pub(crate) struct FenceLookup {
    line_starts: Vec<(isize, bool)>,
}

impl FenceLookup {
    /// The verdict of the nearest line start at or before `offset`.
    pub(crate) fn is_protected(&self, offset: usize) -> bool {
        let after = self
            .line_starts
            .partition_point(|(start, _)| *start <= offset as isize);
        after > 0 && self.line_starts[after - 1].1
    }
}

#[cfg(test)]
#[path = "protection_tests.rs"]
mod tests;
