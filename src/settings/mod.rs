pub mod loader;

use serde_derive::{Deserialize, Serialize};
use std::fs::File;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use tracing::{info, level_filters::LevelFilter};

use crate::errors::AppError;

/// A configuration that could not be loaded: the message names the offending key or
/// section and carries the reason, so the invalid-configuration recovery warning is
/// actionable. Produced by [`loader`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ConfigError {
    pub message: String,
}

impl ConfigError {
    fn msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The only top-level sections this configuration accepts. Everything else in a config file
/// is a load error, so a leftover upstream section is reported instead of silently dropped.
const ACCEPTED_SECTIONS: [&str; 7] = ["ble", "http", "misc", "dummy", "tui", "zones", "session"];

/// The only address scheme this app serves. It is never part of a stored value; `http://`
/// is what the UI and the dashboard display in front of the address.
pub const HTTP_SCHEME: &str = "http";

/// The default published address: `host:port/path` without a scheme.
pub const DEFAULT_HTTP_URL: &str = "127.0.0.1:62151/bpm";

/// The default session-record directory, relative to the configuration file's directory.
pub const DEFAULT_SESSION_DIR: &str = "sessions";

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MiscSettings {
    log_level: String,
    pub write_bpm_to_file: bool,
    pub write_rr_to_file: bool,
    pub bpm_file_path: String,
    pub rr_file_path: String,
}

impl Default for MiscSettings {
    fn default() -> Self {
        Self {
            log_level: "debug".to_string(),
            write_bpm_to_file: false,
            write_rr_to_file: false,
            bpm_file_path: default_bpm_file_path(),
            rr_file_path: default_rr_file_path(),
        }
    }
}

/// Default BPM output path: a debug build runs from `target/debug`, so the file lands one
/// level above; a release build writes it beside the executable.
fn default_bpm_file_path() -> String {
    if cfg!(debug_assertions) {
        "../../bpm"
    } else {
        "bpm"
    }
    .to_string()
}

/// Default RR output path, with the same debug/release rule as [`default_bpm_file_path`].
fn default_rr_file_path() -> String {
    if cfg!(debug_assertions) {
        "../../rr"
    } else {
        "rr"
    }
    .to_string()
}

/// Which dashboard screen the app shows. `tui.view_mode` is the only source of the view:
/// the `v` quick toggle writes this same value, so there is no session-only override to
/// keep in step with it.
///
/// Serde is implemented by hand: the `config` crate's enum deserializer only matches
/// declared variant names, so a lowercase string value would never reach a renamed
/// variant. Deserialising from a string also names the rejected value in the error.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    BpmRr,
    Zones,
}

impl ViewMode {
    /// The stored spelling of this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BpmRr => "bpm_rr",
            Self::Zones => "zones",
        }
    }
}

impl<'de> serde::Deserialize<'de> for ViewMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = <String as serde::Deserialize>::deserialize(deserializer)?;
        match value.as_str() {
            "bpm_rr" => Ok(Self::BpmRr),
            "zones" => Ok(Self::Zones),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["bpm_rr", "zones"],
            )),
        }
    }
}

impl serde::Serialize for ViewMode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TuiSettings {
    pub session_stats_use_12hr: bool,
    pub chart_rr_enabled: bool,
    pub chart_rr_max: f64,
    pub chart_rr_clamp_high: bool,
    pub chart_rr_clamp_low: bool,
    pub charts_combine: bool,
    pub view_mode: ViewMode,
}

impl Default for TuiSettings {
    fn default() -> Self {
        Self {
            session_stats_use_12hr: true,
            chart_rr_enabled: true,
            chart_rr_max: 2.0,
            chart_rr_clamp_high: true,
            chart_rr_clamp_low: false,
            charts_combine: true,
            view_mode: ViewMode::BpmRr,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BLESettings {
    pub never_ask_to_save: bool,
    pub saved_name: String,
    pub saved_address: String,
    pub rr_ignore_after_empty: u16,
    pub packet_timeout_secs: u8,
}

impl Default for BLESettings {
    fn default() -> Self {
        Self {
            never_ask_to_save: false,
            saved_name: String::new(),
            saved_address: String::new(),
            rr_ignore_after_empty: 0,
            packet_timeout_secs: 30,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DummySettings {
    // When enabled, BLE is disabled
    pub enabled: bool,
    pub low_bpm: u16,
    pub high_bpm: u16,
    pub bpm_speed: f32,
    pub loops_before_dc: u16,
}

impl Default for DummySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            low_bpm: 50,
            high_bpm: 120,
            bpm_speed: 1.5,
            loops_before_dc: 2,
        }
    }
}

/// The zone color theme, declared darkest palette first: `ghost` is the default and
/// unknown values are load errors naming the value, so a future theme name never loads
/// silently. The hand serde impls exist for the same `config`-crate enum reason as
/// [`ViewMode`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ZoneTheme {
    #[default]
    Ghost,
    Darkest,
    Darker,
    Dim,
}

impl ZoneTheme {
    /// Every theme, darkest palette first. This order is the contract: the enum
    /// declaration, `index` and the palette table in [`crate::zones::palette`] all follow
    /// it, and `next` walks it as the dashboard's `t` cycle (dark toward bright).
    pub const ALL: [Self; 4] = [Self::Ghost, Self::Darkest, Self::Darker, Self::Dim];

    /// The next theme in the cycle: one step lighter, wrapping the brightest back to
    /// the darkest.
    pub const fn next(self) -> Self {
        Self::ALL[(self.index() as usize + 1) % Self::ALL.len()]
    }

    /// The zero-based index used to look up the palette: its position in [`Self::ALL`].
    pub const fn index(self) -> u8 {
        match self {
            Self::Ghost => 0,
            Self::Darkest => 1,
            Self::Darker => 2,
            Self::Dim => 3,
        }
    }

    /// The theme's config-file name (the hint line shows a static `[t → theme]`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ghost => "ghost",
            Self::Darkest => "darkest",
            Self::Darker => "darker",
            Self::Dim => "dim",
        }
    }
}

impl<'de> serde::Deserialize<'de> for ZoneTheme {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = <String as serde::Deserialize>::deserialize(deserializer)?;
        match value.as_str() {
            "dim" => Ok(Self::Dim),
            "darker" => Ok(Self::Darker),
            "darkest" => Ok(Self::Darkest),
            "ghost" => Ok(Self::Ghost),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["dim", "darker", "darkest", "ghost"],
            )),
        }
    }
}

impl serde::Serialize for ZoneTheme {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.name())
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ZoneSettings {
    pub enabled: bool,
    pub max_bpm: u16,
    pub theme: ZoneTheme,
}

impl Default for ZoneSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_bpm: 190,
            theme: ZoneTheme::Ghost,
        }
    }
}

/// The accepted `zones.max_bpm` range, checked after deserialisation so the error names
/// the offending value. The settings field validates against the same range.
pub const ZONE_MAX_BPM_RANGE: std::ops::RangeInclusive<u16> = 100..=250;

/// Session recording: whether the app writes a per-session JSON record plus HTML report, and
/// the directory they go to. Like `[misc]`/`[ble]`/`[dummy]`, a change needs an actor restart
/// (the session actor spawns at init), so the section stays out of the settings editor.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SessionSettings {
    pub enabled: bool,
    pub dir: String,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: DEFAULT_SESSION_DIR.to_string(),
        }
    }
}

/// The published address: `host:port/path` with no URI scheme in the stored value.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct HttpSettings {
    pub enabled: bool,
    pub url: String,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            url: DEFAULT_HTTP_URL.to_string(),
        }
    }
}

/// Why an `http.url` value could not be parsed, naming the failing component.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpUrlError {
    #[error("`{scheme}` is not supported, the app serves {HTTP_SCHEME} only")]
    UnsupportedScheme { scheme: String },
    #[error("the value must hold `host:port/path` without a scheme, found `{scheme}://`")]
    SchemeNotAllowed { scheme: String },
    #[error("host must be an IPv4 address literal, found {found}")]
    InvalidHost { found: String },
    #[error("port {found} is not a number in the range 1-65535")]
    InvalidPort { found: String },
    #[error("path must start with `/`, found {found}")]
    InvalidPath { found: String },
}

/// The three components an `http.url` value parses into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUrlParts {
    pub host: Ipv4Addr,
    pub port: u16,
    pub path: String,
}

impl HttpUrlParts {
    /// Parses the stored shape `host[:port]/path`: any URI scheme in the value is an error,
    /// the host must be an IPv4 literal, the port (when given) a number in 1-65535, and the
    /// path must start with `/`. Errors name the offending component.
    pub fn parse(value: &str) -> Result<Self, HttpUrlError> {
        let value = value.trim();
        if let Some((scheme, _)) = value.split_once("://") {
            return Err(HttpUrlError::SchemeNotAllowed {
                scheme: scheme.to_string(),
            });
        }
        Self::parse_authority_path(value)
    }

    /// Parses what the settings text field holds: the stored shape, but a pasted leading
    /// `http://` is tolerated and stripped. Any other scheme is an error naming it, so a
    /// typed or pasted `https://` is refused rather than silently served as http.
    pub fn parse_field(value: &str) -> Result<Self, HttpUrlError> {
        let value = value.trim();
        let value = match value.split_once("://") {
            Some((scheme, rest)) => {
                if scheme.eq_ignore_ascii_case(HTTP_SCHEME) {
                    rest
                } else {
                    return Err(HttpUrlError::UnsupportedScheme {
                        scheme: scheme.to_string(),
                    });
                }
            }
            None => value,
        };
        Self::parse_authority_path(value)
    }

    fn parse_authority_path(value: &str) -> Result<Self, HttpUrlError> {
        let (authority, path) = match value.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => (value, String::new()),
        };

        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port),
            None => (authority, ""),
        };

        let host = Ipv4Addr::from_str(host.trim()).map_err(|_| HttpUrlError::InvalidHost {
            found: host.to_string(),
        })?;

        let port = if port.trim().is_empty() {
            DEFAULT_HTTP_PORT
        } else {
            port.trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| HttpUrlError::InvalidPort {
                    found: port.to_string(),
                })?
        };

        if path.is_empty() || !path.starts_with('/') {
            return Err(HttpUrlError::InvalidPath { found: path });
        }

        Ok(Self { host, port, path })
    }

    /// The socket address to bind.
    pub const fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(self.host), self.port)
    }

    /// The canonical URL for display: the scheme the app serves, plus the stored value.
    pub fn canonical(&self) -> String {
        format!("{HTTP_SCHEME}://{}:{}{}", self.host, self.port, self.path)
    }

    /// The canonical stored value: `host:port/path`, without the scheme.
    pub fn stored(&self) -> String {
        format!("{}:{}{}", self.host, self.port, self.path)
    }
}

/// Port assumed when the editable value leaves it out.
const DEFAULT_HTTP_PORT: u16 = 62151;

#[derive(Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub ble: BLESettings,
    pub http: HttpSettings,
    pub misc: MiscSettings,
    pub dummy: DummySettings,
    pub tui: TuiSettings,
    pub zones: ZoneSettings,
    pub session: SessionSettings,
}

impl Settings {
    /// Reads and strict-deserialises the configuration file. The loading mechanism lives in
    /// [`loader`]: strict section, key, and type checks plus the post-checks that name an
    /// invalid value all live there.
    pub fn load(config_path: PathBuf, required: bool) -> Result<Self, AppError> {
        loader::load(config_path, required)
    }

    /// The built-in default configuration: the hand-written `Default` impls are the single
    /// source of truth for defaults. This is what a fresh install gets and what an invalid
    /// configuration is reset to — always a configuration that loads cleanly.
    pub fn defaults() -> Self {
        Self::default()
    }

    // TODO look into blank configs being saved on crash?
    // Maybe new blank name/address check fixes it, unsure yet.
    pub fn save(&self, config_path: &PathBuf) -> Result<(), AppError> {
        // TODO Look into toml_edit's options
        let toml_config = toml::to_string(self)?;

        info!("Serialized config length: {}", toml_config.len());

        let mut file = File::create(config_path).map_err(|e| AppError::CreateFile {
            path: PathBuf::from(config_path),
            source: e,
        })?;

        file.write_all(toml_config.as_bytes())
            .map_err(|e| AppError::WriteFile {
                path: PathBuf::from(config_path),
                source: e,
            })?;

        file.flush().map_err(|e| AppError::WriteFile {
            path: PathBuf::from(config_path),
            source: e,
        })?;

        file.sync_all().map_err(|e| AppError::WriteFile {
            path: PathBuf::from(config_path),
            source: e,
        })?;

        Ok(())
    }
    pub fn get_log_level(&self) -> LevelFilter {
        LevelFilter::from_str(&self.misc.log_level).unwrap_or(LevelFilter::INFO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hrlink-settings-test-{name}.toml"))
    }

    #[test]
    fn http_defaults_apply_without_http_section() {
        // A missing (optional) config file leaves only the set_default chain.
        let settings = Settings::load(temp_config_path("missing"), false)
            .expect("defaults should load without an [http] section");
        assert!(settings.http.enabled);
        assert_eq!(settings.http.url, DEFAULT_HTTP_URL);
    }

    #[test]
    fn http_overrides_are_read_back() {
        let path = temp_config_path("http-override");
        std::fs::write(
            &path,
            "[http]\nenabled = false\nurl = \"127.0.0.1:63000/game\"\n",
        )
        .expect("temp config should be writable");
        let settings = Settings::load(path.clone(), true).expect("override config should load");
        assert!(!settings.http.enabled);
        assert_eq!(settings.http.url, "127.0.0.1:63000/game");
        let _ = std::fs::remove_file(&path);
    }

    /// The retired `host_ip`/`port` keys are not migrated: a file still carrying them is a
    /// load error naming the key.
    #[test]
    fn retired_address_keys_are_load_errors() {
        for retired in ["host_ip = \"127.0.0.1\"", "port = 62151"] {
            let path = temp_config_path("http-retired");
            std::fs::write(&path, format!("[http]\nenabled = true\n{retired}\n"))
                .expect("temp config should be writable");
            let error = Settings::load(path.clone(), true)
                .expect_err(&format!("the retired key {retired:?} must be a load error"));
            let _ = std::fs::remove_file(&path);
            let message = error.to_string();
            let key = retired.split('=').next().unwrap_or_default().trim();
            assert!(
                message.contains(key),
                "the error must name the retired key {key}: {message}"
            );
        }
    }

    #[test]
    fn saved_config_contains_http_section() {
        let settings = Settings::load(temp_config_path("save-missing"), false)
            .expect("defaults should load without a config file");
        let path = temp_config_path("saved");
        settings.save(&path).expect("config should save");
        let contents = std::fs::read_to_string(&path).expect("saved config should be readable");
        let _ = std::fs::remove_file(&path);

        let parsed: toml::Table = toml::from_str(&contents).expect("saved config should parse");
        let http = parsed
            .get("http")
            .and_then(toml::Value::as_table)
            .expect("saved config should contain an [http] section");
        assert_eq!(
            http.get("enabled").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            http.get("url").and_then(toml::Value::as_str),
            Some(DEFAULT_HTTP_URL)
        );
    }

    #[test]
    fn parses_stored_url_values() {
        let parts = HttpUrlParts::parse("127.0.0.1:62151/bpm").expect("standard value");
        assert_eq!(parts.host, Ipv4Addr::LOCALHOST);
        assert_eq!(parts.port, 62151);
        assert_eq!(parts.path, "/bpm");
        assert_eq!(parts.canonical(), "http://127.0.0.1:62151/bpm");
        assert_eq!(
            parts.socket_addr(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 62151)
        );

        // The port may be left out; the path may nest.
        let parts = HttpUrlParts::parse("10.0.0.5/game/deep").expect("no-port value");
        assert_eq!(parts.port, DEFAULT_HTTP_PORT);
        assert_eq!(parts.path, "/game/deep");
    }

    #[test]
    fn stored_values_reject_bad_components() {
        assert_eq!(
            HttpUrlParts::parse("http://127.0.0.1:62151/bpm"),
            Err(HttpUrlError::SchemeNotAllowed {
                scheme: "http".to_string()
            })
        );
        assert_eq!(
            HttpUrlParts::parse("localhost:62151/bpm"),
            Err(HttpUrlError::InvalidHost {
                found: "localhost".to_string()
            })
        );
        assert_eq!(
            HttpUrlParts::parse("127.0.0.1:0/bpm"),
            Err(HttpUrlError::InvalidPort {
                found: "0".to_string()
            })
        );
        assert_eq!(
            HttpUrlParts::parse("127.0.0.1:99999/bpm"),
            Err(HttpUrlError::InvalidPort {
                found: "99999".to_string()
            })
        );
        assert_eq!(
            HttpUrlParts::parse("127.0.0.1:62151"),
            Err(HttpUrlError::InvalidPath {
                found: String::new()
            })
        );
    }

    #[test]
    fn field_parsing_tolerates_pasted_http_and_refuses_other_schemes() {
        // A browser-pasted URL keeps working: the leading scheme is stripped.
        let parts = HttpUrlParts::parse_field("http://127.0.0.1:63000/game")
            .expect("pasted http:// should parse");
        assert_eq!(parts.port, 63000);
        let parts = HttpUrlParts::parse_field("HTTP://127.0.0.1/game")
            .expect("scheme case should not matter");
        assert_eq!(parts.port, DEFAULT_HTTP_PORT);

        // The app serves http only: any other scheme errors naming it.
        assert_eq!(
            HttpUrlParts::parse_field("https://127.0.0.1:62151/bpm"),
            Err(HttpUrlError::UnsupportedScheme {
                scheme: "https".to_string()
            })
        );
        assert_eq!(
            HttpUrlParts::parse_field("ftp://127.0.0.1/x"),
            Err(HttpUrlError::UnsupportedScheme {
                scheme: "ftp".to_string()
            })
        );
    }

    /// The documented log-level fallback: an unrecognized level still loads and yields INFO.
    #[test]
    fn unknown_log_level_falls_back_to_info() {
        let path = temp_config_path("log-level-verbose");
        std::fs::write(&path, "[misc]\nlog_level = \"verbose\"\n")
            .expect("temp config should be writable");
        let settings =
            Settings::load(path.clone(), true).expect("an unrecognized log level should load");
        let _ = std::fs::remove_file(&path);

        assert_eq!(settings.get_log_level(), LevelFilter::INFO);
    }

    /// The strict shape: a leftover upstream section and a key no accepted section carries are
    /// both load errors, and a config holding all five accepted sections loads cleanly. The two
    /// failing fixtures are the same files `tests/bad_config.rs` drives end to end.
    #[test]
    fn unknown_sections_and_keys_are_rejected() {
        let error = Settings::load(
            PathBuf::from("tests/test_configs/unknown_section.toml"),
            true,
        )
        .expect_err("a leftover [osc] section must be a load error");
        let message = error.to_string();
        assert!(
            message.contains("osc") && message.contains("accepted sections"),
            "the error must name the unexpected section: {message}"
        );

        let error = Settings::load(PathBuf::from("tests/test_configs/unknown_key.toml"), true)
            .expect_err("a key no accepted section carries must be a load error");
        let message = error.to_string();
        assert!(
            message.contains("bogus_key"),
            "the error must name the unknown key: {message}"
        );

        let path = temp_config_path("all-sections");
        std::fs::write(
            &path,
            "[ble]\nsaved_name = \"Polar H10\"\n\n[http]\nenabled = true\nurl = \"127.0.0.1:63222/bpm\"\n\n[misc]\nlog_level = \"info\"\n\n[dummy]\nenabled = false\n\n[tui]\nsession_stats_use_12hr = true\n\n[zones]\nenabled = true\nmax_bpm = 188\ntheme = \"dim\"\n\n[session]\nenabled = true\ndir = \"training\"\n",
        )
        .expect("temp config should be writable");
        let settings = Settings::load(path.clone(), true)
            .expect("a config holding all seven accepted sections should load");
        let _ = std::fs::remove_file(&path);

        assert_eq!(settings.ble.saved_name, "Polar H10");
        assert_eq!(settings.http.url, "127.0.0.1:63222/bpm");
        assert!(!settings.dummy.enabled);
        assert!(settings.tui.session_stats_use_12hr);
        assert_eq!(settings.zones.max_bpm, 188);
        assert_eq!(settings.zones.theme, ZoneTheme::Dim);
        assert!(settings.session.enabled);
        assert_eq!(settings.session.dir, "training");
    }

    #[test]
    fn rr_file_path_defaults_and_reads_back_an_override() {
        // A config with no [misc] section at all still gets a path to write to.
        let settings = Settings::load(temp_config_path("rr-default"), false)
            .expect("defaults should load without a config file");
        assert!(
            settings.misc.rr_file_path.ends_with("rr"),
            "the RR file default should be a rr path, got {:?}",
            settings.misc.rr_file_path
        );
        assert!(
            !settings.misc.rr_file_path.is_empty(),
            "the RR file path must not be blank"
        );

        let path = temp_config_path("rr-override");
        std::fs::write(&path, "[misc]\nrr_file_path = \"x/rr\"\n")
            .expect("override config should be writable");
        let settings =
            Settings::load(path.clone(), true).expect("the rr_file_path override should load");
        let _ = std::fs::remove_file(&path);

        assert_eq!(settings.misc.rr_file_path, "x/rr");
        // The rest of [misc] keeps its defaults.
        assert!(!settings.misc.write_rr_to_file);
        assert!(!settings.misc.write_bpm_to_file);
        assert!(settings.misc.bpm_file_path.ends_with("bpm"));
    }

    #[test]
    fn saved_config_contains_rr_file_path() {
        let settings = Settings::load(temp_config_path("rr-save-missing"), false)
            .expect("defaults should load without a config file");
        let path = temp_config_path("rr-saved");
        settings.save(&path).expect("config should save");
        let contents = std::fs::read_to_string(&path).expect("saved config should be readable");
        let _ = std::fs::remove_file(&path);

        let parsed: toml::Table = toml::from_str(&contents).expect("saved config should parse");
        let misc = parsed
            .get("misc")
            .and_then(toml::Value::as_table)
            .expect("saved config should contain a [misc] section");
        assert!(
            misc.get("rr_file_path")
                .and_then(toml::Value::as_str)
                .is_some_and(|path| path.ends_with("rr")),
            "the saved config should carry an rr_file_path: {contents}"
        );
        assert_eq!(
            misc.get("write_rr_to_file").and_then(toml::Value::as_bool),
            Some(false)
        );
        assert_eq!(
            misc.get("write_bpm_to_file").and_then(toml::Value::as_bool),
            Some(false)
        );
    }

    /// A config carrying no `[zones]` section still gets the shipped defaults, and the
    /// start-view key defaults to the existing BPM+RR dashboard.
    #[test]
    fn zones_default_without_the_section() {
        let settings = Settings::load(temp_config_path("zones-default"), false)
            .expect("defaults should load without a [zones] section");
        assert!(settings.zones.enabled);
        assert_eq!(settings.zones.max_bpm, 190);
        assert_eq!(settings.zones.theme, ZoneTheme::Ghost);
        assert_eq!(settings.tui.view_mode, ViewMode::BpmRr);
    }

    /// `t`'s walk: the cycle starts on the darkest palette and lightens one step per press,
    /// wrapping back to the start - the order `ZoneTheme::ALL` and the enum declare.
    #[test]
    fn the_theme_cycle_walks_dark_to_bright_and_wraps() {
        assert_eq!(
            ZoneTheme::default(),
            ZoneTheme::Ghost,
            "the default theme is the darkest palette"
        );
        let mut theme = ZoneTheme::default();
        for expected in [
            ZoneTheme::Darkest,
            ZoneTheme::Darker,
            ZoneTheme::Dim,
            ZoneTheme::Ghost,
        ] {
            theme = theme.next();
            assert_eq!(theme, expected, "each press lightens one step");
        }
    }

    #[test]
    fn zones_overrides_read_back() {
        let path = temp_config_path("zones-override");
        std::fs::write(
            &path,
            "[zones]\nenabled = false\nmax_bpm = 185\ntheme = \"darkest\"\n\n[tui]\nview_mode = \"zones\"\n",
        )
        .expect("temp config should be writable");
        let settings =
            Settings::load(path.clone(), true).expect("the [zones] override should load");
        let _ = std::fs::remove_file(&path);
        assert!(!settings.zones.enabled);
        assert_eq!(settings.zones.max_bpm, 185);
        assert_eq!(settings.zones.theme, ZoneTheme::Darkest);
        assert_eq!(settings.tui.view_mode, ViewMode::Zones);
    }

    /// The value-shape rules: an out-of-range maximum and an unknown theme are load
    /// errors naming the offending value, and the app never starts on partial settings.
    #[test]
    fn invalid_zone_values_are_load_errors_naming_the_value() {
        for (key, body, expected) in [
            ("max_bpm", "[zones]\nmax_bpm = 300\n", "300"),
            ("theme", "[zones]\ntheme = \"heat\"\n", "heat"),
        ] {
            let path = temp_config_path("zones-invalid");
            std::fs::write(&path, body).expect("temp config should be writable");
            let error = Settings::load(path.clone(), true)
                .expect_err(&format!("the invalid {key} value must be a load error"));
            let _ = std::fs::remove_file(&path);
            let message = error.to_string();
            assert!(
                message.contains(expected),
                "the {key} error must name {expected}: {message}"
            );
        }
    }

    /// The strict enum: an unknown `view_mode` value is a load error naming it.
    #[test]
    fn unknown_view_mode_is_a_load_error() {
        let path = temp_config_path("view-mode-invalid");
        std::fs::write(&path, "[tui]\nview_mode = \"tv\"\n")
            .expect("temp config should be writable");
        let error = Settings::load(path.clone(), true)
            .expect_err("an unknown view_mode must be a load error");
        let _ = std::fs::remove_file(&path);
        let message = error.to_string();
        assert!(
            message.contains("tv"),
            "the error must name `tv`: {message}"
        );
    }

    /// The write shape: a saved config carries the `[zones]` section and the
    /// `view_mode` key, and both read back after a round trip.
    #[test]
    fn saved_config_carries_zones_and_view_mode() {
        let settings = Settings::load(temp_config_path("zones-save-missing"), false)
            .expect("defaults should load without a config file");
        let path = temp_config_path("zones-saved");
        settings.save(&path).expect("config should save");
        let contents = std::fs::read_to_string(&path).expect("saved config should be readable");
        let reloaded =
            Settings::load(path.clone(), true).expect("the saved config should load again");
        let _ = std::fs::remove_file(&path);

        let parsed: toml::Table = toml::from_str(&contents).expect("saved config should parse");
        let zones = parsed
            .get("zones")
            .and_then(toml::Value::as_table)
            .expect("saved config should contain a [zones] section");
        assert_eq!(
            zones.get("max_bpm").and_then(toml::Value::as_integer),
            Some(190)
        );
        assert_eq!(
            zones.get("theme").and_then(toml::Value::as_str),
            Some("ghost")
        );
        let tui = parsed
            .get("tui")
            .and_then(toml::Value::as_table)
            .expect("saved config should contain a [tui] section");
        assert_eq!(
            tui.get("view_mode").and_then(toml::Value::as_str),
            Some("bpm_rr")
        );
        assert_eq!(reloaded.zones.max_bpm, settings.zones.max_bpm);
        assert_eq!(reloaded.tui.view_mode, settings.tui.view_mode);
    }

    /// A config carrying no `[session]` section still gets the shipped defaults.
    #[test]
    fn session_defaults_apply_without_the_section() {
        let settings = Settings::load(temp_config_path("session-default"), false)
            .expect("defaults should load without a [session] section");
        assert!(settings.session.enabled);
        assert_eq!(settings.session.dir, DEFAULT_SESSION_DIR);
    }

    /// Custom `[session]` values load and survive a save round trip: the saved file carries
    /// the section with its full key set (the write shape covers all seven sections).
    #[test]
    fn session_overrides_round_trip() {
        let path = temp_config_path("session-override");
        std::fs::write(&path, "[session]\nenabled = false\ndir = \"training\"\n")
            .expect("temp config should be writable");
        let settings = Settings::load(path.clone(), true).expect("the override should load");
        let _ = std::fs::remove_file(&path);
        assert!(!settings.session.enabled);
        assert_eq!(settings.session.dir, "training");

        let saved = temp_config_path("session-saved");
        settings.save(&saved).expect("config should save");
        let contents = std::fs::read_to_string(&saved).expect("saved config should be readable");
        let _ = std::fs::remove_file(&saved);
        let parsed: toml::Table = toml::from_str(&contents).expect("saved config should parse");
        let session = parsed
            .get("session")
            .and_then(toml::Value::as_table)
            .expect("saved config should contain a [session] section");
        assert_eq!(
            session.get("enabled").and_then(toml::Value::as_bool),
            Some(false)
        );
        assert_eq!(
            session.get("dir").and_then(toml::Value::as_str),
            Some("training")
        );
    }

    /// The value-shape rules: an uninterpretable `enabled` and an empty `dir` are load
    /// errors naming the offending key, so the invalid-configuration recovery warns about it.
    /// Types are strict now: a `"yes"`-shaped string is a type error, not a coerced boolean.
    #[test]
    fn invalid_session_values_are_load_errors_naming_the_key() {
        for (body, key) in [
            ("[session]\nenabled = \"maybe\"\n", "enabled"),
            ("[session]\ndir = \"\"\n", "dir"),
        ] {
            let path = temp_config_path("session-invalid");
            std::fs::write(&path, body).expect("temp config should be writable");
            let error = Settings::load(path.clone(), true)
                .expect_err(&format!("the invalid {key} value must be a load error"));
            let _ = std::fs::remove_file(&path);
            let message = error.to_string();
            assert!(
                message.contains(key),
                "the {key} error must name the key: {message}"
            );
        }
    }
}
