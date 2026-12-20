use toml::value::Table;
use toml::Value;

use crate::ConfigError;

/// Looks up a dotted key such as `server.port` in a config document.
pub fn get(document: &str, key: &str) -> Result<Option<Value>, ConfigError> {
    let root: Value = document.parse()?;
    let mut current = &root;
    for part in key.split('.') {
        match current.get(part) {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(Some(current.clone()))
}

/// Sets a dotted key, creates missing tables, and returns the new document.
pub fn set(document: &str, key: &str, value: Value) -> Result<String, ConfigError> {
    let mut root: Value = document.parse()?;
    let (parents, last) = match key.rsplit_once('.') {
        Some((parents, last)) => (parents.split('.').collect(), last),
        None => (Vec::new(), key),
    };
    let mut current = &mut root;
    for part in parents {
        current = table(current, key)?
            .entry(part)
            .or_insert_with(|| Value::Table(Table::new()));
    }
    table(current, key)?.insert(last.to_string(), value);
    Ok(toml::to_string(&root)?)
}

fn table<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Table, ConfigError> {
    value
        .as_table_mut()
        .ok_or_else(|| ConfigError::NotATable(key.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "name = \"api\"\n\n[server]\nhost = \"localhost\"\nport = 8080\n";

    #[test]
    fn gets_a_nested_key() {
        assert_eq!(
            get(SAMPLE, "server.port").unwrap(),
            Some(Value::Integer(8080))
        );
        assert_eq!(get(SAMPLE, "server.missing").unwrap(), None);
    }

    #[test]
    fn sets_a_key_in_a_new_table() {
        let updated = set(SAMPLE, "log.level", Value::String("debug".into())).unwrap();
        assert_eq!(
            get(&updated, "log.level").unwrap(),
            Some(Value::String("debug".into()))
        );
        assert_eq!(
            get(&updated, "server.port").unwrap(),
            Some(Value::Integer(8080))
        );
    }
}
