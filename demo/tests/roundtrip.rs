use svcconf::{load, save, Config, Server};

fn sample() -> Config {
    Config {
        name: "api".into(),
        server: Server {
            host: "0.0.0.0".into(),
            port: 9000,
        },
    }
}

#[test]
fn save_then_load_gives_the_same_config() {
    let bytes = save(&sample()).unwrap();
    assert_eq!(load(&bytes).unwrap(), sample());
}

#[test]
fn load_accepts_bytes_written_by_toml() {
    let bytes = toml::to_vec(&sample()).unwrap();
    assert_eq!(load(&bytes).unwrap(), sample());
}
