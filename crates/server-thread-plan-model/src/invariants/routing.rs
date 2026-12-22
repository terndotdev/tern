//! Invariants for `turns::routing`: the settings' driver wins over an instance's own name, only a
//! built-in driver's instance may go unlisted, and a turn runs only on an enabled instance whose
//! driver tern runs.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::routing::{DEFAULT_INSTANCE_DRIVERS, listed_driver, registered, turn_driver};

const INSTANCES: &[&str] = &[
    "codex",
    "claudeAgent",
    "antigravity",
    "work",
    "constructor",
    "",
];
const DRIVERS: &[&str] = &["codex", "claudeAgent", "cursor"];

#[test]
fn invariant_a_turn_runs_only_on_an_enabled_instance_whose_driver_tern_runs() {
    let mut draw = Draw::new(0x5EED_4801);
    let mut ran = 0;
    for _ in 0..CASES {
        let mut instances = Map::new();
        for instance in INSTANCES {
            if draw.below(2) == 0 {
                continue;
            }
            let mut stored = Map::new();
            if draw.below(3) != 0 {
                stored.insert("driver".into(), json!(draw.pick(DRIVERS)));
            }
            if let Some(enabled) = *draw.pick(&[None, Some(true), Some(false)]) {
                stored.insert("enabled".into(), json!(enabled));
            }
            instances.insert((*instance).to_owned(), Value::Object(stored));
        }
        let settings = json!({ "providerInstances": instances });
        let instance = *draw.pick(INSTANCES);
        let stored = instances.get(instance);
        let label = format!("{instance:?} {settings}");
        let built_in = DEFAULT_INSTANCE_DRIVERS.contains(&instance);
        assert_eq!(
            registered(&settings, instance),
            stored.is_some() || built_in
        );

        let named = stored
            .and_then(|stored| stored["driver"].as_str())
            .or(built_in.then_some(instance));
        assert_eq!(listed_driver(&settings, instance), named, "{label}");

        let runs = |driver: &str| driver != "cursor";
        let disabled = stored.is_some_and(|stored| stored["enabled"] == false);
        let expected = named.filter(|driver| !disabled && runs(driver));
        let decided = turn_driver(&settings, instance, runs);
        assert_eq!(decided.as_deref().ok(), expected, "{label}");
        ran += usize::from(expected.is_some());
        // Whatever stops it is said of the instance the user picked.
        assert!(decided.is_ok() || decided.unwrap_err().contains(instance));
        if disabled || named.is_none() {
            let asked = turn_driver(&settings, instance, |_| panic!("asked for no driver"));
            assert!(asked.is_err(), "{label}");
        }
    }
    assert!(ran > 0, "no turn ran");
}
