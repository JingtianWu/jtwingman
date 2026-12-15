//! Content-stream operators for form appearances: colours, rotation and the drawings of each
//! kind of widget.

use super::objects::Fault;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Color {
    Grayscale(f64),
    Rgb(f64, f64, f64),
    Cmyk(f64, f64, f64, f64),
}

fn in_unit_range(values: &[f64]) -> Result<(), Fault> {
    if values.iter().all(|value| (0.0..=1.0).contains(value)) {
        Ok(())
    } else {
        Err(Fault)
    }
}

pub(super) fn grayscale(gray: f64) -> Result<Color, Fault> {
    in_unit_range(&[gray])?;
    Ok(Color::Grayscale(gray))
}

pub(super) fn rgb(red: f64, green: f64, blue: f64) -> Result<Color, Fault> {
    in_unit_range(&[red, green, blue])?;
    Ok(Color::Rgb(red, green, blue))
}

pub(super) fn cmyk(cyan: f64, magenta: f64, yellow: f64, key: f64) -> Result<Color, Fault> {
    in_unit_range(&[cyan, magenta, yellow, key])?;
    Ok(Color::Cmyk(cyan, magenta, yellow, key))
}

pub(super) const BLACK: Color = Color::Rgb(0.0, 0.0, 0.0);

/// A colour from an `/MK` entry's components, each scaled by `scale`.
pub(super) fn components_to_color(
    components: Option<&[f64]>,
    scale: f64,
) -> Result<Option<Color>, Fault> {
    let Some(c) = components else {
        return Ok(None);
    };
    match c.len() {
        1 => grayscale(c[0] * scale).map(Some),
        3 => rgb(c[0] * scale, c[1] * scale, c[2] * scale).map(Some),
        4 => cmyk(c[0] * scale, c[1] * scale, c[2] * scale, c[3] * scale).map(Some),
        _ => Ok(None),
    }
}

/// A number as a content stream writes it: the shortest form that reads back the same, with no
/// exponent and no negative zero.
pub(super) fn number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

fn operator(args: &[f64], name: &str) -> String {
    let mut out = String::new();
    for arg in args {
        out.push_str(&number(*arg));
        out.push(' ');
    }
    out.push_str(name);
    out
}

pub(super) fn set_filling_color(color: Color) -> String {
    match color {
        Color::Grayscale(gray) => operator(&[gray], "g"),
        Color::Rgb(red, green, blue) => operator(&[red, green, blue], "rg"),
        Color::Cmyk(cyan, magenta, yellow, key) => operator(&[cyan, magenta, yellow, key], "k"),
    }
}

fn set_stroking_color(color: Color) -> String {
    match color {
        Color::Grayscale(gray) => operator(&[gray], "G"),
        Color::Rgb(red, green, blue) => operator(&[red, green, blue], "RG"),
        Color::Cmyk(cyan, magenta, yellow, key) => operator(&[cyan, magenta, yellow, key], "K"),
    }
}

pub(super) fn set_font_and_size(font: &str, size: f64) -> String {
    format!("/{font} {} Tf", number(size))
}

fn concat_matrix(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> String {
    operator(&[a, b, c, d, e, f], "cm")
}

fn translate(x: f64, y: f64) -> String {
    concat_matrix(
        /*a*/ 1.0, /*b*/ 0.0, /*c*/ 0.0, /*d*/ 1.0, x, y,
    )
}

fn rotate_radians(angle: f64) -> String {
    concat_matrix(
        angle.cos(),
        angle.sin(),
        -angle.sin(),
        angle.cos(),
        0.0,
        0.0,
    )
}

fn rotate_degrees(angle: f64) -> String {
    rotate_radians(angle * std::f64::consts::PI / 180.0)
}

fn skew_radians(x_skew: f64, y_skew: f64) -> String {
    concat_matrix(
        /*a*/ 1.0,
        x_skew.tan(),
        y_skew.tan(),
        /*d*/ 1.0,
        /*e*/ 0.0,
        /*f*/ 0.0,
    )
}

fn move_to(x: f64, y: f64) -> String {
    operator(&[x, y], "m")
}

fn line_to(x: f64, y: f64) -> String {
    operator(&[x, y], "l")
}

fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64) -> String {
    operator(&[x1, y1, x2, y2, x3, y3], "c")
}

fn set_line_width(width: f64) -> String {
    operator(&[width], "w")
}

const PUSH: &str = "q";
const POP: &str = "Q";
const CLOSE_PATH: &str = "h";

/// Fill and stroke, fill, stroke or close, by what the shape has.
fn paint(color: Option<Color>, border_color: Option<Color>, border_width: f64) -> &'static str {
    if color.is_some() && border_width != 0.0 && !border_width.is_nan() {
        "B"
    } else if color.is_some() {
        "f"
    } else if border_color.is_some() {
        "S"
    } else {
        CLOSE_PATH
    }
}

/// A rotation in quarter turns, as an `/MK /R` entry gives it; any other angle is none.
pub(super) fn reduce_rotation(degrees: f64) -> u16 {
    let quadrants = (degrees / 90.0) % 4.0;
    if quadrants == 0.0 {
        0
    } else if quadrants == 1.0 {
        90
    } else if quadrants == 2.0 {
        180
    } else if quadrants == 3.0 {
        270
    } else {
        0
    }
}

/// The width and height a widget's content sees once rotated.
pub(super) fn adjust_dims_for_rotation(width: f64, height: f64, rotation: u16) -> (f64, f64) {
    if rotation == 90 || rotation == 270 {
        (height, width)
    } else {
        (width, height)
    }
}

/// Turns a widget's content to its rotation, within its own rectangle.
pub(super) fn rotate_in_place(width: f64, height: f64, rotation: u16) -> Vec<String> {
    match rotation {
        0 => vec![
            translate(/*x*/ 0.0, /*y*/ 0.0),
            rotate_degrees(/*angle*/ 0.0),
        ],
        90 => vec![translate(width, /*y*/ 0.0), rotate_degrees(/*angle*/ 90.0)],
        180 => vec![translate(width, height), rotate_degrees(/*angle*/ 180.0)],
        270 => vec![
            translate(/*x*/ 0.0, height),
            rotate_degrees(/*angle*/ 270.0),
        ],
        _ => Vec::new(),
    }
}

pub(super) struct RectangleStyle {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) border_width: f64,
    pub(super) color: Option<Color>,
    pub(super) border_color: Option<Color>,
}

fn draw_rectangle(style: &RectangleStyle) -> Vec<String> {
    let mut ops = vec![PUSH.to_string()];
    if let Some(color) = style.color {
        ops.push(set_filling_color(color));
    }
    if let Some(color) = style.border_color {
        ops.push(set_stroking_color(color));
    }
    ops.push(set_line_width(style.border_width));
    ops.push("[] 0 d".to_string());
    ops.push(translate(style.x, style.y));
    ops.push(rotate_radians(/*angle*/ 0.0));
    ops.push(skew_radians(/*x_skew*/ 0.0, /*y_skew*/ 0.0));
    ops.push(move_to(/*x*/ 0.0, /*y*/ 0.0));
    ops.push(line_to(/*x*/ 0.0, style.height));
    ops.push(line_to(style.width, style.height));
    ops.push(line_to(style.width, /*y*/ 0.0));
    ops.push(CLOSE_PATH.to_string());
    ops.push(paint(style.color, style.border_color, style.border_width).to_string());
    ops.push(POP.to_string());
    ops
}

const KAPPA: f64 = 4.0 * ((std::f64::consts::SQRT_2 - 1.0) / 3.0);

/// An ellipse centred on (x, y), drawn as four curves.
fn draw_ellipse(
    x: f64,
    y: f64,
    scale: f64,
    color: Option<Color>,
    border_color: Option<Color>,
    border_width: f64,
) -> Vec<String> {
    let mut ops = vec![PUSH.to_string()];
    if let Some(color) = color {
        ops.push(set_filling_color(color));
    }
    if let Some(color) = border_color {
        ops.push(set_stroking_color(color));
    }
    ops.push(set_line_width(border_width));
    ops.push("[] 0 d".to_string());
    let x = x - scale;
    let y = y - scale;
    let offset = scale * KAPPA;
    let x_end = x + scale * 2.0;
    let y_end = y + scale * 2.0;
    let x_mid = x + scale;
    let y_mid = y + scale;
    ops.push(PUSH.to_string());
    ops.push(move_to(x, y_mid));
    ops.push(bezier(x, y_mid - offset, x_mid - offset, y, x_mid, y));
    ops.push(bezier(
        x_mid + offset,
        y,
        x_end,
        y_mid - offset,
        x_end,
        y_mid,
    ));
    ops.push(bezier(
        x_end,
        y_mid + offset,
        x_mid + offset,
        y_end,
        x_mid,
        y_end,
    ));
    ops.push(bezier(x_mid - offset, y_end, x, y_mid + offset, x, y_mid));
    ops.push(POP.to_string());
    ops.push(paint(color, border_color, border_width).to_string());
    ops.push(POP.to_string());
    ops
}

fn draw_check_mark(x: f64, y: f64, size: f64, thickness: f64, color: Color) -> Vec<String> {
    // The check mark's three points in a unit square from -1 to 1, its two strokes at a right
    // angle.
    let p2x = -1.0 + 0.75;
    let p2y = -1.0 + 0.51;
    let p3y = 1.0 - 0.525;
    let p3x = 1.0 - 0.31;
    let p1x = -1.0 + 0.325;
    let p1y = -((p1x - p2x) * (p3x - p2x)) / (p3y - p2y) + p2y;
    vec![
        PUSH.to_string(),
        set_stroking_color(color),
        set_line_width(thickness),
        translate(x, y),
        move_to(p1x * size, p1y * size),
        line_to(p2x * size, p2y * size),
        line_to(p3x * size, p3y * size),
        "S".to_string(),
        POP.to_string(),
    ]
}

pub(super) fn draw_check_box(
    outline: &RectangleStyle,
    thickness: f64,
    mark_color: Color,
    filled: bool,
) -> Vec<String> {
    let rectangle = draw_rectangle(outline);
    if !filled {
        return rectangle;
    }
    let size = outline.width.min(outline.height) / 2.0;
    let mark = draw_check_mark(
        outline.width / 2.0,
        outline.height / 2.0,
        size,
        thickness,
        mark_color,
    );
    let mut ops = vec![PUSH.to_string()];
    ops.extend(rectangle);
    ops.extend(mark);
    ops.push(POP.to_string());
    ops
}

pub(super) struct RadioStyle {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) border_width: f64,
    pub(super) dot_color: Color,
    pub(super) color: Option<Color>,
    pub(super) border_color: Option<Color>,
}

pub(super) fn draw_radio_button(style: &RadioStyle, filled: bool) -> Vec<String> {
    let scale = style.width.min(style.height) / 2.0;
    let outline = draw_ellipse(
        style.x,
        style.y,
        scale,
        style.color,
        style.border_color,
        style.border_width,
    );
    if !filled {
        return outline;
    }
    let dot = draw_ellipse(
        style.x,
        style.y,
        scale * 0.45,
        Some(style.dot_color),
        /*border_color*/ None,
        /*border_width*/ 0.0,
    );
    let mut ops = vec![PUSH.to_string()];
    ops.extend(outline);
    ops.extend(dot);
    ops.push(POP.to_string());
    ops
}

/// A laid-out line of text: its encoded glyph codes and where it starts.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TextPosition {
    pub(super) text: String,
    pub(super) encoded: Vec<u8>,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

pub(super) struct TextStyle<'a> {
    pub(super) color: Color,
    pub(super) font: &'a str,
    pub(super) size: f64,
}

fn show_text(encoded: &[u8]) -> String {
    let mut hex = String::with_capacity(encoded.len() * 2 + 5);
    hex.push('<');
    for byte in encoded {
        hex.push_str(&format!("{byte:02X}"));
    }
    hex.push_str("> Tj");
    hex
}

fn draw_text_lines(lines: &[TextPosition], style: &TextStyle<'_>) -> Vec<String> {
    let mut ops = vec![
        "BT".to_string(),
        set_filling_color(style.color),
        set_font_and_size(style.font, style.size),
    ];
    for line in lines {
        // The text matrix of no rotation and no skew, moved to the line's start.
        let (angle, x_skew, y_skew) = (0.0f64, 0.0f64, 0.0f64);
        ops.push(operator(
            &[
                angle.cos(),
                angle.sin() + x_skew.tan(),
                -angle.sin() + y_skew.tan(),
                angle.cos(),
                line.x,
                line.y,
            ],
            "Tm",
        ));
        ops.push(show_text(&line.encoded));
    }
    ops.push("ET".to_string());
    ops
}

pub(super) fn draw_button(
    background: &RectangleStyle,
    lines: &[TextPosition],
    text: &TextStyle<'_>,
) -> Vec<String> {
    let mut ops = vec![PUSH.to_string()];
    ops.extend(draw_rectangle(background));
    ops.extend(draw_text_lines(lines, text));
    ops.push(POP.to_string());
    ops
}

fn clipping_area(background: &RectangleStyle, padding: f64) -> Vec<String> {
    let inset = background.border_width / 2.0 + padding;
    let clip_x = background.x + inset;
    let clip_y = background.y + inset;
    let clip_width = background.width - inset * 2.0;
    let clip_height = background.height - inset * 2.0;
    vec![
        move_to(clip_x, clip_y),
        line_to(clip_x, clip_y + clip_height),
        line_to(clip_x + clip_width, clip_y + clip_height),
        line_to(clip_x + clip_width, clip_y),
        CLOSE_PATH.to_string(),
        "W".to_string(),
        "n".to_string(),
    ]
}

fn marked_text(lines: &[TextPosition], text: &TextStyle<'_>) -> Vec<String> {
    let mut ops = vec!["/Tx BMC".to_string(), PUSH.to_string()];
    ops.extend(draw_text_lines(lines, text));
    ops.push(POP.to_string());
    ops.push("EMC".to_string());
    ops
}

pub(super) fn draw_text_field(
    background: &RectangleStyle,
    lines: &[TextPosition],
    text: &TextStyle<'_>,
    padding: f64,
) -> Vec<String> {
    let mut ops = vec![PUSH.to_string()];
    ops.extend(draw_rectangle(background));
    ops.extend(clipping_area(background, padding));
    ops.extend(marked_text(lines, text));
    ops.push(POP.to_string());
    ops
}

pub(super) struct OptionListLines<'a> {
    pub(super) lines: &'a [TextPosition],
    pub(super) line_height: f64,
    pub(super) selected: &'a [usize],
    pub(super) selected_color: Color,
}

pub(super) fn draw_option_list(
    background: &RectangleStyle,
    list: &OptionListLines<'_>,
    text: &TextStyle<'_>,
    padding: f64,
) -> Vec<String> {
    let mut ops = vec![PUSH.to_string()];
    ops.extend(draw_rectangle(background));
    for &index in list.selected {
        let Some(line) = list.lines.get(index) else {
            continue;
        };
        ops.extend(draw_rectangle(&RectangleStyle {
            x: line.x - padding,
            y: line.y - (list.line_height - line.height) / 2.0,
            width: background.width - background.border_width,
            height: line.height + (list.line_height - line.height) / 2.0,
            border_width: 0.0,
            color: Some(list.selected_color),
            border_color: None,
        }));
    }
    ops.extend(clipping_area(background, padding));
    ops.extend(marked_text(list.lines, text));
    ops.push(POP.to_string());
    ops
}

/// The bytes of a content stream: one operator per line.
pub(super) fn content(ops: &[String]) -> Vec<u8> {
    let mut out = String::new();
    for op in ops {
        out.push_str(op);
        out.push('\n');
    }
    out.into_bytes()
}
