//! Session recording: the shared session entity (accumulator, JSON record, HTML report)
//! and the naming its files carry. The JSON writer (the logging actor) and the HTML
//! renderer are separate consumers of the same entity; this module owns the domain.

use std::path::{Path, PathBuf};

mod log;
mod naming;
mod record;
mod report;

pub use log::SessionLog;
pub use naming::session_file_stem;
pub use record::SessionRecord;
pub use report::render_session_html;

/// Resolves the session directory: a relative `dir` joins the configuration file's
/// directory (stable across working directories, unlike the bpm/rr paths), an absolute
/// one is used as-is. An empty `dir` resolves to the configuration directory itself —
/// the loader rejects empty values, so this is only the helper's defensive shape.
pub fn resolve_session_dir(dir: &str, config_dir: &Path) -> PathBuf {
    let dir = Path::new(dir);
    if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        config_dir.join(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_dir_joins_the_config_dir() {
        let resolved = resolve_session_dir("sessions", Path::new("C:/hrlink"));
        assert_eq!(resolved, PathBuf::from("C:/hrlink/sessions"));

        // A nested relative dir keeps its shape.
        let resolved = resolve_session_dir("training/2026", Path::new("C:/hrlink"));
        assert_eq!(resolved, PathBuf::from("C:/hrlink/training/2026"));
    }

    #[test]
    fn absolute_dir_is_used_as_is() {
        let resolved = resolve_session_dir("D:/trainings", Path::new("C:/hrlink"));
        assert_eq!(resolved, PathBuf::from("D:/trainings"));

        // UNC-style absolute paths stay absolute too.
        let resolved = resolve_session_dir("\\\\server\\share\\sessions", Path::new("C:/hrlink"));
        assert!(
            resolved.is_absolute(),
            "a UNC path must not be joined onto the config dir: {resolved:?}"
        );
    }

    #[test]
    fn empty_dir_resolves_to_the_config_dir() {
        let resolved = resolve_session_dir("", Path::new("C:/hrlink"));
        assert_eq!(resolved, PathBuf::from("C:/hrlink"));
    }
}
