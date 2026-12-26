//! Every example config in the documentation must work.

use std::fs;
use std::path::Path;

use snowhook_core::config::{Config, Messages};

const PAGES: [&str; 5] = [
    "README.md",
    "docs/configuration.md",
    "docs/pull-requests.md",
    "packages/python/README.md",
    "packages/npm/snowhook/README.md",
];

#[test]
fn example_configs_are_valid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = 0;
    for page in PAGES {
        let text = fs::read_to_string(root.join(page))
            .unwrap()
            .replace('\r', "");
        for block in text.split("```toml\n").skip(1) {
            let (config, _) = block.split_once("```").unwrap();
            if let Err(error) = Config::parse(config, page) {
                panic!("{error}\n{config}");
            }
            found += 1;
        }
    }
    assert!(found >= 4, "{found}");
}

#[test]
fn examples_use_the_current_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let current = concat!("snowhook/action@v", env!("CARGO_PKG_VERSION"), "\n");
    for page in ["README.md", "docs/pull-requests.md"] {
        let text = fs::read_to_string(root.join(page))
            .unwrap()
            .replace('\r', "");
        assert_eq!(
            text.matches("snowhook/action@v").count(),
            text.matches(current).count()
        );
        assert!(text.contains(current));
    }
}

#[test]
fn versions_in_the_repository_agree() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |page: &str| fs::read_to_string(root.join(page)).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let (minor, _) = version.rsplit_once('.').unwrap();
    let auto = read("crates/snowhook-auto/README.md");
    assert!(auto.contains(&format!("snowhook-auto = \"{minor}\"")));
    for manifest in [
        "crates/snowhook/Cargo.toml",
        "crates/snowhook-auto/Cargo.toml",
    ] {
        let line = format!("version = \"{version}\"");
        assert!(read(manifest).contains(&line), "{manifest}");
    }
}

#[test]
fn the_schema_has_the_defaults_of_the_program() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let schema = fs::read_to_string(root.join("packages/npm/snowhook/schema.json")).unwrap();
    let schema: serde_json::Value = serde_json::from_str(&schema).unwrap();
    let default = |key: &str| &schema["properties"]["messages"]["properties"][key]["default"];
    let rules = Messages::default();
    assert_eq!(*default("types"), serde_json::json!(rules.types));
    assert_eq!(*default("max_length"), rules.max_length);
    let docs = fs::read_to_string(root.join("docs/configuration.md")).unwrap();
    assert!(docs.contains(&format!("| `max_length` | `{}` |", rules.max_length)));
}
