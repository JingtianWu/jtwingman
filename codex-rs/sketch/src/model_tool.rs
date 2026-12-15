//! The fields of the sketch tool that build and change 3D models.

use std::collections::BTreeMap;

use codex_protocol::json_schema::JsonSchema;
use serde_json::json;

pub(crate) const MARKS: &str = " Solid things: model {id,parts,view?,play?,x?,y?,w?,h?}, a 3D model in a box on the board (nearly all of it unless given), its parts appearing one after another; \
change {target,parts?,remove?,highlight?,view?,play?}, a change to a model in a later beat: a part with a new id is added, and one whose id is there changes only the fields given.";

const PART: &str = "Lengths are in any unit: the model is sized to its box. x is right, y up, z toward the viewer, and at is the middle of a solid, from the origin of its group. Solids: \
box, ball, cylinder, cone {top?}, tube {hollow?}, open at both ends, ring and capsule, each by size; \
pipe {points,thick,curved?,closed?} or {from,to,thick,sag?}; arrow {from,to,thick}; \
plate {outline,thick,curved?}, a flat shape given thickness; \
turned {profile,curved?}, a profile turned about its axis, for bottles, bells and domes; \
patch {on,outline}, an area painted on a ball; \
group, to place, repeat and move the parts in it together.";

pub(crate) fn fields() -> Vec<(&'static str, JsonSchema)> {
    vec![
        ("parts", JsonSchema::array(part(), Some(PART.to_string()))),
        (
            "remove",
            JsonSchema::array(JsonSchema::string(None), Some("Part ids.".to_string())),
        ),
        (
            "highlight",
            JsonSchema::array(
                JsonSchema::string(None),
                text(
                    "Part ids that stand out while the rest dims, until the next highlight; [] ends it.",
                ),
            ),
        ),
        (
            "play",
            JsonSchema::array(
                JsonSchema::number(None),
                text(
                    "[from, to] in seconds of the model's movement: exactly that much of it passes while the sentence is spoken, so each sentence shows its own step. Without it the movement goes on by itself.",
                ),
            ),
        ),
        (
            "view",
            object(
                vec![
                    (
                        "turn",
                        number(
                            "Degrees around it: 0 from the front, 90 from its right. Usually 25.",
                        ),
                    ),
                    ("tilt", number("Degrees above level, up to 89. Usually 16.")),
                    ("zoom", number("1 shows all of it; up to 5.")),
                    (
                        "look",
                        JsonSchema::string(text(
                            "The part id in the middle; none for the whole model.",
                        )),
                    ),
                    (
                        "light",
                        choice(
                            &["x", "y", "z", "-x", "-y", "-z"],
                            "The side sunlight comes from, leaving the other dark, for day and night, seasons, phases and shadows. Even light unless given.",
                        ),
                    ),
                ],
                &[],
            ),
        ),
    ]
}

fn part() -> JsonSchema {
    let flag = |words: &str| JsonSchema::boolean(text(words));
    let pair = || JsonSchema::array(JsonSchema::number(None), None);
    let axis = |words: &str| choice(&["x", "y", "z", "-x", "-y", "-z"], words);
    let end = || {
        JsonSchema::any_of(
            vec![JsonSchema::string(None), vector("")],
            text("A part id it stays joined to as that part moves, or [x, y, z]."),
        )
    };
    let motion = object(
        vec![
            (
                "kind",
                choice(
                    &["spin", "orbit", "travel", "bob", "pulse", "show"],
                    "spin {axis}; orbit {around?,axis}, at the distance it was placed; travel {points,curved?,closed?}; bob {by,rod?}, there and back; pulse {amount?}; show {during}, seen only then.",
                ),
            ),
            (
                "every",
                number(
                    "Seconds for one round; negative runs backward. Motions with the same every stay in step.",
                ),
            ),
            ("phase", number("Where in its round it starts, 0 to 1.")),
            (
                "during",
                JsonSchema::array(
                    JsonSchema::number(None),
                    text(
                        "[from, to], the shares of its round it happens in, 0 to 1; the rest of it the part waits. For steps that take turns.",
                    ),
                ),
            ),
            ("axis", axis("What it turns about.")),
            ("around", JsonSchema::string(text("The part id it orbits."))),
            ("points", JsonSchema::array(vector(""), None)),
            ("curved", flag("A smooth path.")),
            ("closed", flag("Back to the first point.")),
            ("by", vector("How far, as [x, y, z].")),
            (
                "rod",
                number(
                    "For a piston: the length of the rod a crank drives it by, so the two fit exactly.",
                ),
            ),
            ("amount", number("Share of its size, up to 0.5.")),
        ],
        &["kind"],
    );
    let repeat = object(
        vec![
            ("count", number("2 to 72.")),
            ("step", vector("From each copy to the next, for a row.")),
            (
                "around",
                axis("For a circle about this axis through the origin of its group."),
            ),
            ("sweep", number("Degrees of the circle; usually 360.")),
        ],
        &["count"],
    );
    object(
        vec![
            (
                "id",
                JsonSchema::string(text("A short name, for later parts and beats.")),
            ),
            (
                "solid",
                choice(
                    &[
                        "box", "ball", "cylinder", "cone", "tube", "ring", "capsule", "pipe",
                        "arrow", "plate", "turned", "patch", "group",
                    ],
                    "Left out when changing a part.",
                ),
            ),
            ("in", JsonSchema::string(text("The id of its group."))),
            ("at", vector("Its middle.")),
            (
                "size",
                vector("[width, height, depth] as it stands in the model."),
            ),
            (
                "axis",
                axis(
                    "Which way its length or thickness points; usually y, and z for a plate. A cone narrows this way.",
                ),
            ),
            ("turn", vector("Degrees about x, y and z, for a slant.")),
            (
                "hollow",
                number("How much of its width is empty inside, 0 to 0.98. Seen when cut."),
            ),
            (
                "top",
                number("A cone's far end, as a share of its near end; 0 is a point."),
            ),
            ("points", JsonSchema::array(vector(""), None)),
            ("from", end()),
            ("to", end()),
            (
                "thick",
                number("A pipe's or arrow's width, or a plate's thickness."),
            ),
            (
                "sag",
                number("How far a cable between two points hangs below them at its middle."),
            ),
            (
                "outline",
                JsonSchema::array(
                    pair(),
                    text(
                        "A plate's [x, y] corners ([x, z] with axis y, [z, y] with axis x), or a patch's [degrees east, degrees north] with [0, 0] at the ball's front.",
                    ),
                ),
            ),
            (
                "profile",
                JsonSchema::array(
                    pair(),
                    text(
                        "[radius, height] from the bottom up. Radius 0 closes an end; otherwise it is open.",
                    ),
                ),
            ),
            ("curved", flag("Smooth instead of straight between points.")),
            ("closed", flag("Joins a pipe's ends.")),
            ("on", JsonSchema::string(text("The ball a patch is on."))),
            (
                "material",
                choice(
                    &["dark", "metal", "gold", "shiny", "matte", "glass", "glow"],
                    "dark is JT's own, black with gold edges, and usual.",
                ),
            ),
            (
                "tint",
                choice(
                    &[
                        "gold", "white", "gray", "black", "red", "orange", "yellow", "green",
                        "teal", "blue", "purple", "pink", "brown",
                    ],
                    "A colour, where colour means something.",
                ),
            ),
            ("repeat", repeat),
            (
                "motion",
                JsonSchema::array(motion, text("Goes on while the model shows; [] stops it.")),
            ),
            (
                "cut",
                number(
                    "Degrees opened on the side toward the viewer, to show what is inside; 90 to 180 reads well, 0 closes it.",
                ),
            ),
            (
                "label",
                JsonSchema::string(text(
                    "One to three words beside the part, placed for you; \"\" takes it away.",
                )),
            ),
            (
                "scale",
                number("Only for changing a part: 1 is the size it was made."),
            ),
        ],
        &[],
    )
}

fn text(words: &str) -> Option<String> {
    (!words.is_empty()).then(|| words.to_string())
}

fn number(words: &str) -> JsonSchema {
    JsonSchema::number(text(words))
}

fn vector(words: &str) -> JsonSchema {
    JsonSchema::array(JsonSchema::number(None), text(words))
}

fn choice(values: &[&str], words: &str) -> JsonSchema {
    JsonSchema::string_enum(
        values.iter().map(|value| json!(value)).collect(),
        text(words),
    )
}

fn object(properties: Vec<(&str, JsonSchema)>, required: &[&str]) -> JsonSchema {
    JsonSchema::object(
        properties
            .into_iter()
            .map(|(name, schema)| (name.to_string(), schema))
            .collect::<BTreeMap<_, _>>(),
        Some(required.iter().map(ToString::to_string).collect()),
        Some(false.into()),
    )
}
