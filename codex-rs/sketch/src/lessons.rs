//! The lessons built into JT: explanations written ahead, kept as the arguments slow thinking would
//! send, and checked, spoken and drawn as those are. Everything else it writes new.

struct Lesson {
    name: &'static str,
    /// What it covers, as the tool's description tells the model.
    topic: &'static str,
    arguments: &'static str,
}

const LESSONS: &[Lesson] = &[
    Lesson {
        name: "four_stroke_engine",
        topic: "how a car's four-stroke combustion engine works",
        arguments: include_str!("../lessons/four_stroke_engine.json"),
    },
    Lesson {
        name: "first_cosmic_velocity",
        topic: "how fast to throw a ball so it never lands, what an orbit is and why satellites stay up",
        arguments: include_str!("../lessons/first_cosmic_velocity.json"),
    },
];

pub(crate) fn names() -> Vec<&'static str> {
    LESSONS.iter().map(|lesson| lesson.name).collect()
}

/// The lessons as the tool's description lists them.
pub(crate) fn listed() -> String {
    let lessons = LESSONS
        .iter()
        .map(|Lesson { name, topic, .. }| format!("{name}: {topic}"))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "Built-in lessons, in English, played by name at once with nothing to write: {lessons}."
    )
}

/// A lesson's arguments for the tool.
pub(crate) fn find(name: &str) -> Result<&'static str, String> {
    LESSONS
        .iter()
        .find(|lesson| lesson.name == name)
        .map(|lesson| lesson.arguments)
        .ok_or_else(|| {
            let name = name
                .chars()
                .take(crate::marks::MAX_ID_CHARS)
                .collect::<String>();
            format!(
                "there is no built-in lesson {name:?}; there are {}. Write this explanation with title and beats",
                names().join(" and ")
            )
        })
}

#[cfg(test)]
#[path = "lessons_tests.rs"]
mod tests;
