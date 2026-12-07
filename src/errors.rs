use std::path::PathBuf;

/// Represents all possible errors that can occur during the app's lifecycle
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Failed to create directory \"{path}\": {source}")]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("Failed to create file \"{path}\": {source}")]
    CreateFile {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("Failed to write to file \"{path}\": {source}")]
    WriteFile {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Error parsing IP Address: {0}")]
    AddrParse(#[from] std::net::AddrParseError),
    #[error("Error parsing HTTP address: {0}")]
    HttpUrl(#[from] crate::settings::HttpUrlError),
    #[error("Error parsing config: {0}")]
    Config(#[from] crate::settings::ConfigError),
    #[error("Bluetooth Error: {0}")]
    Bt(#[from] btleplug::Error),
    #[error("TOML Write Error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("JSON serialization error: {0}")]
    JsonSer(#[from] serde_json::Error),
    #[error("TOML Read Error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("Parse Int Error: {0}")]
    ParseIntError(#[from] std::num::ParseIntError),
    #[error("Task Join Error: {0}")]
    Join(#[from] tokio::task::JoinError),
    // My errors
    #[error("Failed to get working directory")]
    WorkDir,
    #[error("Failed to get event")]
    NoEvent,
}
