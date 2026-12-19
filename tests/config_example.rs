//! Guards against `config.example.toml` drifting from the schema.

use std::path::Path;

use joedocs::Config;

#[test]
fn example_config_parses_and_matches_defaults() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let parsed: Config = toml::from_str(&text).unwrap();
    assert_eq!(
        parsed,
        Config::default(),
        "config.example.toml must list every key with its default value"
    );

    let mut defaults = toml::Table::try_from(Config::default()).unwrap();
    // The two exceptions: `documents.index_file` (JD-84 REQ-04) and
    // `admin.session_hours` (JD-148 D-05) are deprecated. They are still
    // accepted, with a warning, so the example no longer lists them.
    for (table, key) in [("documents", "index_file"), ("admin", "session_hours")] {
        defaults
            .get_mut(table)
            .and_then(toml::Value::as_table_mut)
            .unwrap()
            .remove(key)
            .unwrap();
    }
    let example: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(
        example, defaults,
        "config.example.toml must set every key explicitly"
    );
}
