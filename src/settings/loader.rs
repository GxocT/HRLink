//! The configuration loader entity: read → strict deserialize → post-checks → key-named
//! errors. The `config` crate is gone; `toml::from_str` gives type strictness natively, so
//! a boolean key accepts only a TOML boolean, integer keys only integers, and string keys
//! only strings. Defaults are the hand-written `Default` impls in [`super`], applied
//! section by section through `#[serde(default)]`.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::errors::AppError;

use super::{ACCEPTED_SECTIONS, ConfigError, HttpUrlParts, Settings, ZONE_MAX_BPM_RANGE};

/// Reads and strict-deserialises the configuration file. A missing file is a load error when
/// `required`, and the built-in defaults otherwise.
pub fn load(config_path: PathBuf, required: bool) -> Result<Settings, AppError> {
    let path_text = config_path.display().to_string();
    let contents = match std::fs::read_to_string(config_path) {
        Ok(contents) => contents,
        // A missing (optional) config file leaves only the built-in defaults.
        Err(_) if !required => return Ok(Settings::default()),
        Err(err) => {
            return Err(AppError::Config(ConfigError::msg(format!(
                "failed to read {path_text}: {err}"
            ))));
        }
    };

    // Strict configuration: a leftover section from an upstream config (an `[osc]`, a
    // `[websocket]`, ...) is a load error naming the section, with the accepted list,
    // before any deserialisation runs.
    let table: toml::Table =
        toml::from_str(&contents).map_err(|err| config_error(&contents, &path_text, &err))?;
    for key in table.keys() {
        if !ACCEPTED_SECTIONS.contains(&key.as_str()) {
            return Err(AppError::Config(ConfigError::msg(format!(
                "unexpected configuration section `{key}`; accepted sections are {}",
                ACCEPTED_SECTIONS.join(", ")
            ))));
        }
    }

    // Keys *inside* a known section are rejected by `deny_unknown_fields` in the
    // deserialisation below; scalar values are type-strict for free.
    let settings: Settings =
        toml::from_str(&contents).map_err(|err| config_error(&contents, &path_text, &err))?;

    // The strict `[http]` shape ends at the keys: the `url` value itself must parse into
    // host/port/path components, so a bad value is a load error naming the component.
    HttpUrlParts::parse(&settings.http.url)
        .map_err(|err| AppError::Config(ConfigError::msg(format!("http.url: {err}"))))?;

    // `[zones].max_bpm` must be a plausible human maximum: the range check runs after
    // deserialisation so the error names the value the file carries.
    if !ZONE_MAX_BPM_RANGE.contains(&settings.zones.max_bpm) {
        return Err(AppError::Config(ConfigError::msg(format!(
            "zones.max_bpm: {} is not a whole number in the range {}-{}",
            settings.zones.max_bpm,
            ZONE_MAX_BPM_RANGE.start(),
            ZONE_MAX_BPM_RANGE.end()
        ))));
    }

    // `session.dir` must point somewhere: an empty value would resolve to the
    // configuration file's own directory, scattering session files beside the config.
    if settings.session.dir.trim().is_empty() {
        return Err(AppError::Config(ConfigError::msg(
            "session.dir: the directory must not be empty".to_string(),
        )));
    }

    Ok(settings)
}

/// Maps a deserialization error to a configuration error naming the offending key when the
/// error's byte span identifies one (`key = value` → `key`), falling back to the toml
/// message plus the file position so a warning is always actionable.
fn config_error(source: &str, path: &str, err: &toml::de::Error) -> AppError {
    let mut message = String::new();
    if let Some(key) = key_at_span(source, err) {
        message.push_str(&key);
        message.push_str(": ");
    }
    message.push_str(err.message());
    if let Some(line) = line_of(source, err) {
        let _ = write!(message, " ({path} line {line})");
    }
    AppError::Config(ConfigError::msg(message))
}

/// The 1-based line the error's byte span starts in, if the error carries a span.
fn line_of(source: &str, err: &toml::de::Error) -> Option<usize> {
    let span = err.span()?;
    Some(source[..span.start].matches('\n').count() + 1)
}

/// The key of the line the error's byte span starts in (`key = value` → `key`), if any.
fn key_at_span(source: &str, err: &toml::de::Error) -> Option<String> {
    let span = err.span()?;
    let line_start = source[..span.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[span.start..]
        .find('\n')
        .map_or(source.len(), |i| span.start + i);
    source[line_start..line_end]
        .split('=')
        .next()
        .map(str::trim)
        .filter(|key| !key.is_empty() && !key.starts_with('['))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::HttpSettings;

    fn temp_config_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hrlink-loader-test-{name}.toml"))
    }

    /// The resolver names the key for every error class the spike pinned: a string where a
    /// boolean is expected, a quoted number where a number is expected, a number where a
    /// string is expected.
    #[test]
    fn type_errors_name_the_key() {
        for (body, key) in [
            ("[http]\nenabled = \"yes\"\n", "enabled"),
            ("[zones]\nmax_bpm = \"188\"\n", "max_bpm"),
            ("[ble]\nsaved_name = 123\n", "saved_name"),
        ] {
            let path = temp_config_path("type-error");
            std::fs::write(&path, body).expect("temp config should be writable");
            let error = Settings::load(path.clone(), true)
                .expect_err(&format!("the mistyped {key} value must be a load error"));
            let _ = std::fs::remove_file(&path);
            let message = error.to_string();
            assert!(
                message.contains(key),
                "the {key} error must name the key: {message}"
            );
        }
    }

    /// Strictness across sections, per the spec scenarios: a well-typed config loads, an
    /// integer for a float key stays accepted, and a coerced value is refused.
    #[test]
    fn scalar_types_are_strict() {
        let path = temp_config_path("strict-ok");
        std::fs::write(
            &path,
            "[tui]\nchart_rr_max = 2\n[session]\nenabled = true\ndir = \"sessions\"\n",
        )
        .expect("temp config should be writable");
        let settings = Settings::load(path.clone(), true)
            .expect("an integer for a float key is a valid value");
        let _ = std::fs::remove_file(&path);
        assert_eq!(settings.tui.chart_rr_max, 2.0);

        let path = temp_config_path("strict-bool");
        std::fs::write(&path, "[session]\nenabled = \"yes\"\ndir = \"sessions\"\n")
            .expect("temp config should be writable");
        let error = Settings::load(path.clone(), true)
            .expect_err("a string is not a boolean, coercion is gone");
        let _ = std::fs::remove_file(&path);
        let message = error.to_string();
        assert!(
            message.contains("enabled"),
            "the error must name the key: {message}"
        );
    }

    /// An unknown top-level section still gets the accepted-sections message, and an unknown
    /// key inside a section is named by the deserialisation error.
    #[test]
    fn unknown_sections_and_keys_name_them() {
        let path = temp_config_path("unknown-section");
        std::fs::write(&path, "[osc]\naddress = \"x\"\n").expect("temp config should be writable");
        let error = Settings::load(path.clone(), true)
            .expect_err("a leftover section must be a load error");
        let _ = std::fs::remove_file(&path);
        let message = error.to_string();
        assert!(
            message.contains("osc") && message.contains("accepted sections"),
            "the error must name the section: {message}"
        );

        let path = temp_config_path("unknown-key");
        std::fs::write(&path, "[ble]\nbogus_key = 1\nsaved_name = \"Polar H10\"\n")
            .expect("temp config should be writable");
        let error =
            Settings::load(path.clone(), true).expect_err("an unknown key must be a load error");
        let _ = std::fs::remove_file(&path);
        let message = error.to_string();
        assert!(
            message.contains("bogus_key"),
            "the error must name the key: {message}"
        );
    }

    /// A syntax error carries no key: the fallback message still carries the toml wording
    /// and the file position, so the warning stays actionable.
    #[test]
    fn syntax_errors_keep_their_position() {
        let path = temp_config_path("syntax-error");
        std::fs::write(&path, "bpm_file_path = \"../../bpm\n")
            .expect("temp config should be writable");
        let error =
            Settings::load(path.clone(), true).expect_err("an unterminated string is a load error");
        let _ = std::fs::remove_file(&path);
        let message = error.to_string();
        assert!(
            message.contains("line"),
            "the fallback must carry the file position: {message}"
        );
    }

    /// Direct resolver coverage per error class (the spike's assertions, moved here): the
    /// key resolves from the span for type errors and unknown keys alike.
    #[test]
    fn resolver_covers_every_error_class() {
        // String where a bool is expected.
        let source = "enabled = \"yes\"\nurl = \"127.0.0.1:62151/bpm\"\n";
        let err = toml::from_str::<HttpSettings>(source).expect_err("a string is not a boolean");
        assert_eq!(key_at_span(source, &err).as_deref(), Some("enabled"));

        // String where an integer is expected.
        let source = "enabled = true\nmax_bpm = \"188\"\ntheme = \"ghost\"\n";
        let err = toml::from_str::<super::super::ZoneSettings>(source)
            .expect_err("a quoted number is not an integer");
        assert_eq!(key_at_span(source, &err).as_deref(), Some("max_bpm"));

        // Number where a string is expected.
        let source = "saved_name = 123\n";
        let err = toml::from_str::<super::super::BLESettings>(source)
            .expect_err("a number is not a string");
        assert_eq!(key_at_span(source, &err).as_deref(), Some("saved_name"));

        // Unknown key: the message names it and the span points straight at it.
        let source = "bogus_key = 1\nsaved_name = \"Polar H10\"\n";
        let err = toml::from_str::<super::super::BLESettings>(source)
            .expect_err("an unknown key is rejected");
        assert!(err.message().contains("bogus_key"));
        assert_eq!(key_at_span(source, &err).as_deref(), Some("bogus_key"));

        // Syntax error: a span exists, but the line holds no key to resolve — the
        // position fallback covers it.
        let source = "bpm_file_path = \"../../bpm\n";
        let err = toml::from_str::<super::super::MiscSettings>(source)
            .expect_err("an unterminated string is a syntax error");
        assert!(err.span().is_some());
    }
}
