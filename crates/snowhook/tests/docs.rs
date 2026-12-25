//! Every example config in the documentation must work.

use std::fs;
use std::path::Path;

use snowhook_core::config::Config;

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
