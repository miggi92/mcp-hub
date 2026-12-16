//! Schema migrations (DATA-MODEL.md §8): explicit, ordered steps from version N
//! to N+1, run on the raw JSON before it is read into the typed model, so a
//! step only has to understand the two versions it connects.

use serde_json::Value;

/// One step. It receives the whole file at version `from` and leaves it ready
/// for `from + 1`; the harness bumps `schemaVersion` itself.
pub type Step = fn(&mut Value) -> Result<(), String>;

/// The chain, ordered by `from`. Version 1 is the first. Each entry added
/// here needs a committed fixture of a real file at version `from` and a test
/// asserting the result.
pub const STEPS: &[(u32, Step)] = &[(1, accounts_arrive)];

/// 1 → 2 (ADR-0061): accounts bring secret references a version-1 app
/// rejects. A version-1 file has none, so nothing in it changes.
fn accounts_arrive(_: &mut Value) -> Result<(), String> {
    Ok(())
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MigrationError {
    #[error("there is no migration from version {0}")]
    Missing(u32),
    #[error("migrating from version {from} failed: {message}")]
    Failed { from: u32, message: String },
}

/// Run every step from `from` up to `to`, in order.
pub fn migrate(
    value: &mut Value,
    from: u32,
    to: u32,
    steps: &[(u32, Step)],
) -> Result<(), MigrationError> {
    for version in from..to {
        let step = steps
            .iter()
            .find(|(f, _)| *f == version)
            .map(|(_, s)| *s)
            .ok_or(MigrationError::Missing(version))?;
        step(value).map_err(|message| MigrationError::Failed {
            from: version,
            message,
        })?;
        if let Some(object) = value.as_object_mut() {
            object.insert("schemaVersion".into(), Value::from(version + 1));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rename_name_to_alias(v: &mut Value) -> Result<(), String> {
        for server in v["servers"].as_array_mut().ok_or("no servers")? {
            let s = server.as_object_mut().ok_or("a server is not an object")?;
            if let Some(name) = s.remove("name") {
                s.insert("alias".into(), name);
            }
        }
        Ok(())
    }

    fn add_tags(v: &mut Value) -> Result<(), String> {
        for server in v["servers"].as_array_mut().ok_or("no servers")? {
            server["tags"] = json!([]);
        }
        Ok(())
    }

    fn refuse(_: &mut Value) -> Result<(), String> {
        Err("cannot read this".into())
    }

    const CHAIN: &[(u32, Step)] = &[(1, rename_name_to_alias), (2, add_tags)];

    #[test]
    fn steps_run_in_order_and_bump_the_version() {
        let mut v = json!({ "schemaVersion": 1, "servers": [{ "name": "a" }], "keep": true });
        migrate(&mut v, 1, 3, CHAIN).unwrap();
        assert_eq!(
            v,
            json!({ "schemaVersion": 3, "servers": [{ "alias": "a", "tags": [] }], "keep": true })
        );
    }

    #[test]
    fn a_partial_chain_runs_only_what_is_needed() {
        let mut v = json!({ "schemaVersion": 2, "servers": [{ "alias": "a" }] });
        migrate(&mut v, 2, 3, CHAIN).unwrap();
        assert_eq!(v["schemaVersion"], 3);
        assert_eq!(v["servers"][0]["tags"], json!([]));
    }

    #[test]
    fn a_gap_in_the_chain_is_an_error() {
        let mut v = json!({ "schemaVersion": 0 });
        assert_eq!(
            migrate(&mut v, 0, 3, CHAIN),
            Err(MigrationError::Missing(0))
        );
    }

    #[test]
    fn a_failing_step_names_its_version() {
        let mut v = json!({ "schemaVersion": 1 });
        assert_eq!(
            migrate(&mut v, 1, 2, &[(1, refuse)]),
            Err(MigrationError::Failed {
                from: 1,
                message: "cannot read this".into()
            })
        );
    }

    #[test]
    fn nothing_to_do_is_fine() {
        let mut v = json!({ "schemaVersion": 2 });
        migrate(&mut v, 2, 2, STEPS).unwrap();
        assert_eq!(v, json!({ "schemaVersion": 2 }));
    }

    #[test]
    fn a_version_1_file_reads_as_version_2_unchanged() {
        let text = include_str!("../../tests/fixtures/config/v1-full.json");
        let before: Value = serde_json::from_str(text).unwrap();
        let mut after = before.clone();
        migrate(&mut after, 1, 2, STEPS).unwrap();
        assert_eq!(after["schemaVersion"], json!(2));
        after["schemaVersion"] = json!(1);
        assert_eq!(after, before);
    }
}
