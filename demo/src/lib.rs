//! Loads, saves and queries a small service configuration file.

mod error;
mod query;

pub use error::ConfigError;
pub use query::{get, set};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub name: String,
    pub server: Server,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
}

/// Reads a config from the raw bytes of a file.
pub fn load(bytes: &[u8]) -> Result<Config, ConfigError> {
    toml::from_slice(bytes).map_err(ConfigError::from)
}

/// Writes a config back to bytes, ready to be saved to a file.
pub fn save(config: &Config) -> Result<Vec<u8>, ConfigError> {
    toml::to_vec(config).map_err(ConfigError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "name = \"api\"\n\n[server]\nhost = \"localhost\"\nport = 8080\n";

    #[test]
    fn loads_a_config() {
        let config = load(SAMPLE.as_bytes()).unwrap();
        assert_eq!(config.name, "api");
        assert_eq!(config.server.port, 8080);
    }

    #[test]
    fn reports_where_a_syntax_error_is() {
        let err = load(b"name = \"api\"\nserver = = 1\n").unwrap_err();
        assert_eq!(err.position(), Some((2, 10)));
    }
}
