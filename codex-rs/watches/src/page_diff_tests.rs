use pretty_assertions::assert_eq;
use pretty_assertions::assert_ne;

use super::*;

fn lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

fn changes(added: &[&str], updated: &[&str], removed: &[&str]) -> PageDiff {
    PageDiff {
        added: lines(added),
        updated: lines(updated),
        removed: lines(removed),
    }
}

#[test]
fn page_lines_are_trimmed_collapsed_deduplicated_and_bounded() {
    assert_eq!(
        page_lines("  Jobs \n\n Siemens   AI\r\nSiemens AI\n"),
        lines(&["Jobs", "Siemens AI"])
    );
    let rows: Vec<String> = (0..2001).map(|row| format!("Row {row}")).collect();
    assert_eq!(page_lines(&rows.join("\n")), rows[..2000].to_vec());
    assert_eq!(page_lines(&"x".repeat(500)), vec!["x".repeat(300)]);
}

#[test]
fn new_lines_are_separated_from_lines_where_a_number_changed() {
    let before = lines(&[
        "AI jobs in Munich",
        "Siemens · Werkstudent AI · 2 openings · posted 1 day ago",
        "BCG · Intern",
    ]);
    let after = lines(&[
        "AI jobs in Munich",
        "SAP · Working Student AI Engineer",
        "Siemens · Werkstudent AI · 3 openings · posted 2 days ago",
    ]);
    assert_eq!(
        diff_page(&before, &after),
        changes(
            &["SAP · Working Student AI Engineer"],
            &["Siemens · Werkstudent AI · 3 openings · posted 2 days ago"],
            &["BCG · Intern"],
        )
    );
    assert_eq!(diff_page(&before, &before), PageDiff::default());
}

#[test]
fn price_stock_count_and_version_changes_are_updates() {
    for (before, after) in [
        ("Price: $399.99", "Price: $279.99"),
        ("Only 3 left", "Only 0 left"),
        ("Tickets available: 12", "Tickets available: 0"),
        ("Latest release 1.2.3", "Latest release 2.0.0"),
        ("1 comment", "2 comments"),
    ] {
        assert_eq!(
            diff_page(&lines(&["Shop", before]), &lines(&["Shop", after])),
            changes(&[], &[after], &[]),
            "{before}"
        );
    }
}

#[test]
fn a_removed_numbered_line_is_reported_even_when_a_similar_line_remains() {
    assert_eq!(
        diff_page(
            &lines(&["Listing 101 · 2 bed", "Listing 102 · 2 bed"]),
            &lines(&["Listing 102 · 2 bed"]),
        ),
        changes(&[], &[], &["Listing 101 · 2 bed"])
    );
    assert_eq!(
        diff_page(
            &lines(&["1. Apple", "2. Banana", "3. Cherry"]),
            &lines(&["1. Apple", "2. Cherry"]),
        ),
        changes(&[], &["2. Cherry"], &["2. Banana"])
    );
}

#[test]
fn the_change_summary_lists_sections_and_clips_long_lists() {
    let roles: Vec<String> = (0..10).map(|role| format!("Role {role}")).collect();
    let diff = PageDiff {
        added: roles,
        updated: lines(&["Price $12"]),
        removed: Vec::new(),
    };
    assert_eq!(
        describe_page_diff(&diff),
        "New:\n• Role 0\n• Role 1\n• Role 2\n• Role 3\n• Role 4\n• Role 5\n• Role 6\n• Role 7\n\
         +2 more\nUpdated:\n• Price $12"
    );
    let long = PageDiff {
        removed: vec!["y".repeat(300)],
        ..PageDiff::default()
    };
    assert_eq!(
        describe_page_diff(&long),
        format!("Removed:\n• {}", "y".repeat(160))
    );
    assert_eq!(describe_page_diff(&PageDiff::default()), "");
}

#[test]
fn lines_where_only_a_relative_time_changed_are_left_out() {
    let before = lines(&[
        "3 points by ada 58 minutes ago | hide",
        "Vor 2 Stunden veröffentlicht",
        "Show HN: A new tool",
    ]);
    let after = lines(&[
        "3 points by ada 1 hour ago | hide",
        "Vor einer Stunde veröffentlicht",
        "Show HN: A new tool",
    ]);
    assert_eq!(diff_page(&before, &after), PageDiff::default());
    let mut scored = after;
    scored[0] = "4 points by ada 1 hour ago | hide".to_string();
    assert_eq!(
        diff_page(&before, &scored),
        changes(&[], &["4 points by ada 1 hour ago | hide"], &[])
    );
}

#[test]
fn only_relative_times_are_blanked_out_of_the_page_text() {
    let page = |time: &str, price: &str| format!("Posted {time} · Price {price}");
    assert_eq!(
        without_relative_times(&page("58 minutes ago", "$399")),
        without_relative_times(&page("1 hour ago", "$399"))
    );
    assert_ne!(
        without_relative_times(&page("1 hour ago", "$399")),
        without_relative_times(&page("1 hour ago", "$279"))
    );
}
