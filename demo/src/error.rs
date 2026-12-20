use std::fmt;

#[derive(Debug)]
pub enum ConfigError {
    Parse {
        message: String,
        position: Option<(usize, usize)>,
    },
    Write(String),
    NotATable(String),
}

impl ConfigError {
    /// 1-based line and column of a parse error, when known.
    pub fn position(&self) -> Option<(usize, usize)> {
        match self {
            ConfigError::Parse { position, .. } => *position,
            _ => None,
        }
    }
}

impl From<toml::de::Error> for ConfigError {
    fn from(err: toml::de::Error) -> Self {
        ConfigError::Parse {
            position: err.line_col().map(|(line, col)| (line + 1, col + 1)),
            message: err.to_string(),
        }
    }
}

impl From<toml::ser::Error> for ConfigError {
    fn from(err: toml::ser::Error) -> Self {
        ConfigError::Write(err.to_string())
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Parse { message, .. } => write!(f, "invalid config: {message}"),
            ConfigError::Write(message) => write!(f, "cannot write config: {message}"),
            ConfigError::NotATable(key) => write!(f, "`{key}` is not a table"),
        }
    }
}

impl std::error::Error for ConfigError {}
