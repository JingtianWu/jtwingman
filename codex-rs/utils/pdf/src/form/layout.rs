//! Lays out a field's text in Helvetica: one line, several wrapped lines, or one character per
//! comb cell, choosing the font size when the field leaves it to the writer.

use super::helvetica;
use super::objects::Fault;
use super::operators::TextPosition;

const MIN_FONT_SIZE: f64 = 4.0;
const MAX_FONT_SIZE: f64 = 500.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Bounds {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Alignment {
    Left,
    Center,
    Right,
}

/// The line separators a field's text breaks at.
fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\u{000C}' | '\r' | '\u{000B}')
}

/// Whitespace as a JavaScript regular expression's `\s` matches it.
fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// Tabs and the other separators become four spaces; backspace and vertical tab go.
fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' | '\u{0085}' | '\u{2028}' | '\u{2029}' => out.push_str("    "),
            '\u{0008}' | '\u{000B}' => {}
            c => out.push(c),
        }
    }
    out
}

fn line_split(text: &str) -> Vec<String> {
    text.split(is_newline).map(str::to_string).collect()
}

fn merge_lines(text: &str) -> String {
    text.chars()
        .map(|c| if is_newline(c) { ' ' } else { c })
        .collect()
}

fn line_height_at(size: f64) -> f64 {
    let height = helvetica::height_at_size(size);
    height + height * 0.2
}

/// The largest size from 4 whose lines fit the bounds, wrapping words onto further lines
/// when `multiline`.
fn compute_font_size(lines: &[String], bounds: &Bounds, multiline: bool) -> Result<f64, Fault> {
    let mut font_size = MIN_FONT_SIZE;
    while font_size < MAX_FONT_SIZE {
        let mut lines_used = 0usize;
        for line in lines {
            lines_used += 1;
            let words: Vec<&str> = line.split(' ').collect();
            let mut space_in_line_remaining = bounds.width;
            for (index, word) in words.iter().enumerate() {
                let word = if index == words.len() - 1 {
                    (*word).to_string()
                } else {
                    format!("{word} ")
                };
                let width = helvetica::width_of_text_at_size(&word, font_size)?;
                space_in_line_remaining -= width;
                if space_in_line_remaining <= 0.0 {
                    lines_used += 1;
                    space_in_line_remaining = bounds.width - width;
                }
            }
        }
        if !multiline && lines_used > lines.len() {
            return Ok(font_size - 1.0);
        }
        let total_height = line_height_at(font_size) * lines_used as f64;
        if total_height > bounds.height.abs() {
            return Ok(font_size - 1.0);
        }
        font_size += 1.0;
    }
    Ok(font_size)
}

fn compute_combed_font_size(line: &[char], bounds: &Bounds, cell_count: f64) -> Result<f64, Fault> {
    let cell_width = bounds.width / cell_count;
    let cell_height = bounds.height;
    let mut font_size = MIN_FONT_SIZE;
    while font_size < MAX_FONT_SIZE {
        for c in line {
            let width = helvetica::width_of_text_at_size(&c.to_string(), font_size)?;
            if width > cell_width * 0.75 {
                return Ok(font_size - 1.0);
            }
        }
        if helvetica::ascent_at_size(font_size) > cell_height {
            return Ok(font_size - 1.0);
        }
        font_size += 1.0;
    }
    Ok(font_size)
}

fn aligned_x(alignment: Alignment, bounds: &Bounds, width: f64) -> f64 {
    match alignment {
        Alignment::Left => bounds.x,
        Alignment::Center => bounds.x + (bounds.width / 2.0) - (width / 2.0),
        Alignment::Right => bounds.x + bounds.width - width,
    }
}

/// A size of `None` or 0 asks for the size that fits.
fn given_size(size: Option<f64>) -> Option<f64> {
    size.filter(|size| *size != 0.0)
}

pub(super) struct MultilineLayout {
    pub(super) lines: Vec<TextPosition>,
    pub(super) font_size: f64,
    pub(super) line_height: f64,
}

/// A line split off the start of a longer one, and what is left of it.
struct SplitLine {
    line: String,
    encoded: Vec<u8>,
    width: f64,
    remainder: Option<Vec<char>>,
}

/// The longest start of `input` up to a whitespace that fits `max_width`, and the rest.
fn split_out_line(input: &[char], max_width: f64, font_size: f64) -> Result<SplitLine, Fault> {
    let mut last_whitespace = input.len();
    while last_whitespace > 0 {
        let line: String = input[..last_whitespace].iter().collect();
        let encoded = helvetica::encode(&line)?;
        let width = helvetica::width_of_text_at_size(&line, font_size)?;
        if width < max_width {
            let remainder = input[last_whitespace..].to_vec();
            let remainder = (!remainder.is_empty()).then_some(remainder);
            return Ok(SplitLine {
                line,
                encoded,
                width,
                remainder,
            });
        }
        last_whitespace = (1..last_whitespace)
            .rev()
            .find(|&index| is_whitespace(input[index]))
            .unwrap_or(0);
    }
    let line: String = input.iter().collect();
    let encoded = helvetica::encode(&line)?;
    let width = helvetica::width_of_text_at_size(&line, font_size)?;
    Ok(SplitLine {
        line,
        encoded,
        width,
        remainder: None,
    })
}

pub(super) fn layout_multiline_text(
    text: &str,
    alignment: Alignment,
    font_size: Option<f64>,
    bounds: &Bounds,
) -> Result<MultilineLayout, Fault> {
    let lines = line_split(&clean_text(text));
    let font_size = match given_size(font_size) {
        Some(size) => size,
        None => compute_font_size(&lines, bounds, /*multiline*/ true)?,
    };
    let height = helvetica::height_at_size(font_size);
    let line_height = height + height * 0.2;

    let mut positions = Vec::new();
    let mut y = bounds.y + bounds.height;
    for line in &lines {
        let mut remaining: Option<Vec<char>> = Some(line.chars().collect());
        while let Some(input) = remaining {
            let SplitLine {
                line,
                encoded,
                width,
                remainder,
            } = split_out_line(&input, bounds.width, font_size)?;
            let x = aligned_x(alignment, bounds, width);
            y -= line_height;
            positions.push(TextPosition {
                text: line,
                encoded,
                x,
                y,
                width,
                height,
            });
            // Only lines split here are trimmed, not lines the text itself breaks.
            remaining = remainder.map(|rest| {
                let rest: String = rest.into_iter().collect();
                rest.trim_matches(is_whitespace).chars().collect()
            });
        }
    }
    Ok(MultilineLayout {
        lines: positions,
        font_size,
        line_height,
    })
}

pub(super) struct CombedLayout {
    pub(super) cells: Vec<TextPosition>,
    pub(super) font_size: f64,
}

pub(super) fn layout_combed_text(
    text: &str,
    font_size: Option<f64>,
    bounds: &Bounds,
    cell_count: f64,
) -> Result<CombedLayout, Fault> {
    let line = merge_lines(&clean_text(text));
    let chars: Vec<char> = line.chars().collect();
    if line.encode_utf16().count() as f64 > cell_count {
        return Err(Fault);
    }
    let font_size = match given_size(font_size) {
        Some(size) => size,
        None => compute_combed_font_size(&chars, bounds, cell_count)?,
    };
    let cell_width = bounds.width / cell_count;
    let height = helvetica::ascent_at_size(font_size);
    let y = bounds.y + (bounds.height / 2.0 - height / 2.0);

    let mut cells = Vec::new();
    let mut cell = 0usize;
    while (cell as f64) < cell_count {
        let c = chars.get(cell).map(char::to_string).unwrap_or_default();
        let encoded = helvetica::encode(&c)?;
        let width = helvetica::width_of_text_at_size(&c, font_size)?;
        let cell_center = bounds.x + (cell_width * cell as f64 + cell_width / 2.0);
        cells.push(TextPosition {
            text: line.clone(),
            encoded,
            x: cell_center - width / 2.0,
            y,
            width,
            height,
        });
        cell += 1;
    }
    Ok(CombedLayout { cells, font_size })
}

pub(super) struct SinglelineLayout {
    pub(super) line: TextPosition,
    pub(super) font_size: f64,
}

pub(super) fn layout_singleline_text(
    text: &str,
    alignment: Alignment,
    font_size: Option<f64>,
    bounds: &Bounds,
) -> Result<SinglelineLayout, Fault> {
    let line = merge_lines(&clean_text(text));
    let font_size = match given_size(font_size) {
        Some(size) => size,
        None => compute_font_size(
            std::slice::from_ref(&line),
            bounds,
            /*multiline*/ false,
        )?,
    };
    let encoded = helvetica::encode(&line)?;
    let width = helvetica::width_of_text_at_size(&line, font_size)?;
    let height = helvetica::ascent_at_size(font_size);
    let x = aligned_x(alignment, bounds, width);
    let y = bounds.y + (bounds.height / 2.0 - height / 2.0);
    Ok(SinglelineLayout {
        line: TextPosition {
            text: line,
            encoded,
            x,
            y,
            width,
            height,
        },
        font_size,
    })
}
