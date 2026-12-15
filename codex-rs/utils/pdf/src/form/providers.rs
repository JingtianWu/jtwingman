//! The drawing of each kind of field's widget, from its value, its widget and its default
//! appearance.

use lopdf::Document;
use lopdf::Object;
use lopdf::ObjectId;

use super::appearance::Appearances;
use super::appearance::DefaultLook;
use super::appearance::WidgetLook;
use super::helvetica;
use super::layout;
use super::layout::Alignment;
use super::objects::Res;
use super::operators;
use super::operators::BLACK;
use super::operators::Color;
use super::operators::OptionListLines;
use super::operators::RadioStyle;
use super::operators::TextStyle;
use super::values;

fn alignment(doc: &Document, field: ObjectId) -> Res<Alignment> {
    Ok(match values::quadding(doc, field)? {
        Some(1.0) => Alignment::Center,
        Some(2.0) => Alignment::Right,
        _ => Alignment::Left,
    })
}

/// The widget's border and background colours.
fn colors(look: &WidgetLook) -> Res<(Option<Color>, Option<Color>)> {
    Ok((
        operators::components_to_color(look.border_color.as_deref(), /*scale*/ 1.0)?,
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 1.0)?,
    ))
}

pub(super) fn text_field(
    appearances: &mut Appearances<'_>,
    field: ObjectId,
    widget: ObjectId,
) -> Res<()> {
    let doc = &*appearances.doc;
    let defaults = DefaultLook::read(doc, field, widget)?;
    let look = WidgetLook::read(doc, widget)?;
    let text = values::text(doc, field)?.unwrap_or_default();
    let (border_color, background) = colors(&look)?;
    let combed = values::is_combed(doc, field)?;
    let padding = if combed { 0.0 } else { 1.0 };
    let bounds = look.text_bounds(padding);
    let (lines, font_size) = if values::is_multiline(doc, field)? {
        let layout = layout::layout_multiline_text(
            &text,
            alignment(doc, field)?,
            defaults.font_size(),
            &bounds,
        )?;
        (layout.lines, layout.font_size)
    } else if combed {
        let cells = values::max_length(doc, field)?.unwrap_or(0.0);
        let layout = layout::layout_combed_text(&text, defaults.font_size(), &bounds, cells)?;
        (layout.cells, layout.font_size)
    } else {
        let layout = layout::layout_singleline_text(
            &text,
            alignment(doc, field)?,
            defaults.font_size(),
            &bounds,
        )?;
        (vec![layout.line], layout.font_size)
    };
    defaults.update(appearances.doc, field, widget, font_size)?;
    let mut ops = look.rotate();
    ops.extend(operators::draw_text_field(
        &look.background(background, border_color),
        &lines,
        &TextStyle {
            color: defaults.text_color(),
            font: helvetica::NAME,
            size: font_size,
        },
        padding,
    ));
    let stream = appearances.text_stream(widget, &ops)?;
    appearances.set(widget, Object::Reference(stream), /*down*/ None)
}

pub(super) fn dropdown(
    appearances: &mut Appearances<'_>,
    field: ObjectId,
    widget: ObjectId,
) -> Res<()> {
    let doc = &*appearances.doc;
    let defaults = DefaultLook::read(doc, field, widget)?;
    let look = WidgetLook::read(doc, widget)?;
    let text = values::choice_selected(doc, field)?
        .into_iter()
        .next()
        .unwrap_or_default();
    let (border_color, background) = colors(&look)?;
    let padding = 1.0;
    let layout = layout::layout_singleline_text(
        &text,
        Alignment::Left,
        defaults.font_size(),
        &look.text_bounds(padding),
    )?;
    defaults.update(appearances.doc, field, widget, layout.font_size)?;
    let mut ops = look.rotate();
    ops.extend(operators::draw_text_field(
        &look.background(background, border_color),
        &[layout.line],
        &TextStyle {
            color: defaults.text_color(),
            font: helvetica::NAME,
            size: layout.font_size,
        },
        padding,
    ));
    let stream = appearances.text_stream(widget, &ops)?;
    appearances.set(widget, Object::Reference(stream), /*down*/ None)
}

pub(super) fn option_list(
    appearances: &mut Appearances<'_>,
    field: ObjectId,
    widget: ObjectId,
) -> Res<()> {
    let doc = &*appearances.doc;
    let defaults = DefaultLook::read(doc, field, widget)?;
    let look = WidgetLook::read(doc, widget)?;
    let (border_color, background) = colors(&look)?;
    let mut options = values::choice_display_options(doc, field)?;
    let selected = values::choice_selected(doc, field)?;
    if values::is_sorted(doc, field)? {
        options.sort();
    }
    let text = options.join("\n");
    let padding = 1.0;
    let layout = layout::layout_multiline_text(
        &text,
        Alignment::Left,
        defaults.font_size(),
        &look.text_bounds(padding),
    )?;
    let selected_lines: Vec<usize> = layout
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| selected.contains(&line.text))
        .map(|(index, _)| index)
        .collect();
    let blue = operators::rgb(153.0 / 255.0, 193.0 / 255.0, 218.0 / 255.0)?;
    defaults.update(appearances.doc, field, widget, layout.font_size)?;
    let mut ops = look.rotate();
    ops.extend(operators::draw_option_list(
        &look.background(background, border_color),
        &OptionListLines {
            lines: &layout.lines,
            line_height: layout.line_height,
            selected: &selected_lines,
            selected_color: blue,
        },
        &TextStyle {
            color: defaults.text_color(),
            font: helvetica::NAME,
            size: layout.font_size,
        },
        padding,
    ));
    let stream = appearances.text_stream(widget, &ops)?;
    appearances.set(widget, Object::Reference(stream), /*down*/ None)
}

pub(super) fn button(
    appearances: &mut Appearances<'_>,
    field: ObjectId,
    widget: ObjectId,
) -> Res<()> {
    let doc = &*appearances.doc;
    let defaults = DefaultLook::read(doc, field, widget)?;
    let look = WidgetLook::read(doc, widget)?;
    let normal_text = look.caption.clone().unwrap_or_default();
    let down_text = look
        .down_caption
        .clone()
        .unwrap_or_else(|| normal_text.clone());
    let border_color =
        operators::components_to_color(look.border_color.as_deref(), /*scale*/ 1.0)?;
    let normal_background =
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 1.0)?;
    let down_background =
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 0.8)?;
    let bounds = look.text_bounds(/*padding*/ 0.0);
    let normal = layout::layout_singleline_text(
        &normal_text,
        Alignment::Center,
        defaults.font_size(),
        &bounds,
    )?;
    let down = layout::layout_singleline_text(
        &down_text,
        Alignment::Center,
        defaults.font_size(),
        &bounds,
    )?;
    let font_size = normal.font_size.min(down.font_size);
    defaults.update(appearances.doc, field, widget, font_size)?;
    let style = TextStyle {
        color: defaults.text_color(),
        font: helvetica::NAME,
        size: font_size,
    };
    let mut normal_ops = look.rotate();
    normal_ops.extend(operators::draw_button(
        &look.background(normal_background, border_color),
        &[normal.line],
        &style,
    ));
    let mut down_ops = look.rotate();
    down_ops.extend(operators::draw_button(
        &look.background(down_background, border_color),
        &[down.line],
        &style,
    ));
    let normal = appearances.text_stream(widget, &normal_ops)?;
    let down = appearances.text_stream(widget, &down_ops)?;
    appearances.set(
        widget,
        Object::Reference(normal),
        Some(Object::Reference(down)),
    )
}

pub(super) fn check_box(
    appearances: &mut Appearances<'_>,
    field: ObjectId,
    widget: ObjectId,
    on_value: &[u8],
) -> Res<()> {
    let doc = &*appearances.doc;
    let defaults = DefaultLook::read(doc, field, widget)?;
    let look = WidgetLook::read(doc, widget)?;
    let border_color =
        operators::components_to_color(look.border_color.as_deref(), /*scale*/ 1.0)?
            .unwrap_or(BLACK);
    let normal_background =
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 1.0)?;
    let down_background =
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 0.8)?;
    defaults.update_color(appearances.doc, field, widget)?;
    let mark_color = defaults.text_color();
    let draw = |background: Option<Color>, filled: bool| {
        let mut ops = look.rotate();
        ops.extend(operators::draw_check_box(
            &look.background(background, Some(border_color)),
            /*thickness*/ 1.5,
            mark_color,
            filled,
        ));
        ops
    };
    let normal = appearances.states(
        widget,
        on_value,
        &draw(normal_background, true),
        &draw(normal_background, false),
    )?;
    let down = appearances.states(
        widget,
        on_value,
        &draw(down_background, true),
        &draw(down_background, false),
    )?;
    appearances.set(widget, normal, Some(down))
}

pub(super) fn radio_button(
    appearances: &mut Appearances<'_>,
    field: ObjectId,
    widget: ObjectId,
    on_value: &[u8],
) -> Res<()> {
    let doc = &*appearances.doc;
    let defaults = DefaultLook::read(doc, field, widget)?;
    let look = WidgetLook::read(doc, widget)?;
    let border_color =
        operators::components_to_color(look.border_color.as_deref(), /*scale*/ 1.0)?
            .unwrap_or(BLACK);
    let normal_background =
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 1.0)?;
    let down_background =
        operators::components_to_color(look.background_color.as_deref(), /*scale*/ 0.8)?;
    defaults.update_color(appearances.doc, field, widget)?;
    let (width, height) = look.dims();
    let draw = |background: Option<Color>, filled: bool| {
        let mut ops = look.rotate();
        ops.extend(operators::draw_radio_button(
            &RadioStyle {
                x: width / 2.0,
                y: height / 2.0,
                width: width - look.border_width,
                height: height - look.border_width,
                border_width: look.border_width,
                dot_color: defaults.text_color(),
                color: background,
                border_color: Some(border_color),
            },
            filled,
        ));
        ops
    };
    let normal = appearances.states(
        widget,
        on_value,
        &draw(normal_background, true),
        &draw(normal_background, false),
    )?;
    let down = appearances.states(
        widget,
        on_value,
        &draw(down_background, true),
        &draw(down_background, false),
    )?;
    appearances.set(widget, normal, Some(down))
}
