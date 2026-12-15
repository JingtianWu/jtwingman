//! The build of the running backend, which `initialize` and `--version` both report.
//!
//! The packaging script stamps the identifier into the final executable, which hands it over
//! with [`set_build_id`] at start; development builds carry none.

use std::sync::OnceLock;

static BUILD_ID: OnceLock<Option<String>> = OnceLock::new();

/// The build identifier stamped into the executable, or `None` when the stamp is missing or
/// empty.
pub fn stamped_build_id(stamp: Option<&str>) -> Option<&str> {
    stamp.map(str::trim).filter(|id| !id.is_empty())
}

/// Records the executable's build stamp; the first call wins.
pub fn set_build_id(stamp: Option<&str>) {
    let _ = BUILD_ID.set(stamped_build_id(stamp).map(str::to_string));
}

/// The build of this backend, or `None` in development builds.
pub fn build_id() -> Option<&'static str> {
    BUILD_ID.get().and_then(Option::as_deref)
}

/// The version `--version` prints: the version, then the build in parentheses when there is
/// one.
pub fn version_text(version: &str, build_id: Option<&str>) -> String {
    match build_id {
        Some(build_id) => format!("{version} ({build_id})"),
        None => version.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::stamped_build_id;
    use super::version_text;
    use pretty_assertions::assert_eq;

    const BUILD_ID: &str = "0.154.0-0123456789ab-2026-10-27T12-00-00.000Z";

    #[test]
    fn a_packaged_build_reports_its_stamp() {
        assert_eq!(stamped_build_id(Some(BUILD_ID)), Some(BUILD_ID));
        assert_eq!(
            stamped_build_id(Some(" 0.154.0-abc \n")),
            Some("0.154.0-abc")
        );
    }

    #[test]
    fn a_development_build_reports_no_build() {
        for stamp in [None, Some(""), Some("  \n")] {
            assert_eq!(stamped_build_id(stamp), None, "{stamp:?}");
        }
    }

    #[test]
    fn the_version_names_the_build_when_there_is_one() {
        assert_eq!(
            version_text("0.154.0", Some(BUILD_ID)),
            format!("0.154.0 ({BUILD_ID})")
        );
        assert_eq!(version_text("0.154.0", None), "0.154.0");
    }
}
