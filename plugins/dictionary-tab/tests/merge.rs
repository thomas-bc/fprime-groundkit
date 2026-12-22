//! What `fprime-gk merge-dictionary` merges: one case for each rule and each option.

use groundkit_core::serde_json::{json, Value};
use groundkit_dictionary_tab::merge::{merge, Input, Options, Report};

/// A dictionary of the deployment `name` with these commands (name, opcode) and channels (name, id).
fn dictionary(name: &str, commands: &[(&str, u32)], channels: &[(&str, u32)]) -> Value {
    let commands: Vec<Value> = commands.iter().map(|(name, opcode)| json!({"name": name, "opcode": opcode})).collect();
    let channels: Vec<Value> = channels.iter().map(|(name, id)| json!({"name": name, "id": id})).collect();
    json!({
        "metadata": {"deploymentName": name, "projectVersion": "1", "frameworkVersion": "4", "dictionarySpecVersion": "1"},
        "typeDefinitions": [], "constants": [], "commands": commands, "parameters": [], "events": [],
        "telemetryChannels": channels, "records": [], "containers": [], "telemetryPacketSets": [],
    })
}

fn merged(first: &Value, second: &Value, options: &Options) -> (Option<Value>, Report) {
    let input = |path: &str, data: &Value| Input { path: path.into(), data: data.clone(), prefix: None };
    merge(&input("one.json", first), &input("two.json", second), options)
}

/// The (name, opcode) of the merged commands, in order.
fn commands(merged: &Option<Value>) -> Vec<(String, u64)> {
    let entries = merged.as_ref().expect("a merged dictionary")["commands"].as_array().unwrap();
    entries.iter().map(|c| (c["name"].as_str().unwrap().to_string(), c["opcode"].as_u64().unwrap())).collect()
}

fn named(pairs: &[(&str, u64)]) -> Vec<(String, u64)> {
    pairs.iter().map(|(name, opcode)| (name.to_string(), *opcode)).collect()
}

#[test]
fn disjoint_dictionaries_are_joined_and_a_shared_entry_is_kept_once() {
    let one = dictionary("One", &[("a.GO", 1), ("a.BOTH", 3)], &[("a.Count", 1)]);
    let two = dictionary("Two", &[("a.BOTH", 3), ("b.STOP", 2)], &[("b.Count", 2)]);
    let (merged, report) = merged(&one, &two, &Options::default());
    assert!(report.errors.is_empty() && report.warnings.is_empty(), "{:?} {:?}", report.errors, report.warnings);
    assert_eq!(commands(&merged), named(&[("a.GO", 1), ("a.BOTH", 3), ("b.STOP", 2)]));
    let merged = merged.unwrap();
    assert_eq!(merged["telemetryChannels"], json!([{"name": "a.Count", "id": 1}, {"name": "b.Count", "id": 2}]));
    assert_eq!(merged["metadata"]["deploymentName"], "One_Two_merged");
    assert_eq!(merged["metadata"]["projectVersion"], "1");

    let options = Options { name: Some("Joined.Pair".into()), ..Options::default() };
    assert_eq!(self::merged(&one, &two, &options).0.unwrap()["metadata"]["deploymentName"], "Joined.Pair");
    let options = Options { name: Some("not a name".into()), ..Options::default() };
    let (merged, report) = self::merged(&one, &two, &options);
    assert!(merged.is_none() && report.errors[0].contains("'not a name' is not a valid dotted identifier"));
}

#[test]
fn one_name_with_two_opcodes_is_renamed_refused_or_left_out() {
    let one = dictionary("One", &[("c.GO", 1)], &[]);
    let two = dictionary("Two", &[("c.GO", 2)], &[]);

    let (merged, report) = merged(&one, &two, &Options::default());
    assert_eq!(commands(&merged), named(&[("One.c.GO", 1), ("Two.c.GO", 2)]));
    assert!(report.warnings[0].ends_with("renamed to 'One.c.GO' and 'Two.c.GO'"), "{:?}", report.warnings);

    let (merged, report) = self::merged(&one, &two, &Options { no_namespace: true, ..Options::default() });
    assert!(merged.is_none() && report.errors[0].ends_with("use --prefer-primary"), "{:?}", report.errors);

    let options = Options { no_namespace: true, prefer_primary: true, ..Options::default() };
    let (merged, report) = self::merged(&one, &two, &options);
    assert_eq!(commands(&merged), named(&[("c.GO", 1)]));
    assert!(report.errors.is_empty() && report.warnings[0].contains("two.json's dropped in favour of one.json's"));
}

#[test]
fn one_opcode_with_two_names_is_refused_or_the_second_is_left_out() {
    let one = dictionary("One", &[("a.GO", 1)], &[]);
    let two = dictionary("Two", &[("b.STOP", 1), ("b.MORE", 2)], &[]);

    let (merged, report) = merged(&one, &two, &Options::default());
    assert!(merged.is_none());
    assert_eq!(report.errors, ["commands opcode 0x1 is used by 'a.GO' in one.json and 'b.STOP' in two.json"]);

    let (merged, report) = self::merged(&one, &two, &Options { prefer_primary: true, ..Options::default() });
    assert_eq!(commands(&merged), named(&[("a.GO", 1), ("b.MORE", 2)]));
    assert!(report.warnings[0].ends_with("'b.STOP' dropped in favour of 'a.GO'"), "{:?}", report.warnings);
}

#[test]
fn namespace_all_prefixes_every_entry_that_has_an_identifier() {
    let one = dictionary("Left.One", &[("a.GO", 1)], &[("a.Count", 1)]);
    let two = dictionary("Two", &[("a.GO", 2)], &[]);
    let (merged, report) = merged(&one, &two, &Options { namespace_all: true, ..Options::default() });
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(commands(&merged), named(&[("One.a.GO", 1), ("Two.a.GO", 2)]));
    assert_eq!(merged.unwrap()["telemetryChannels"][0]["name"], "One.a.Count");

    // Two deployments of one name have one prefix: nothing tells the entries apart.
    let (merged, report) = self::merged(&one, &one, &Options { namespace_all: true, ..Options::default() });
    assert!(
        merged.is_none() && report.errors[0].contains("both have the namespace prefix 'One'"),
        "{:?}",
        report.errors
    );
}

#[test]
fn versions_that_differ_are_an_error_or_with_permissive_a_warning() {
    let one = dictionary("One", &[("a.GO", 1)], &[]);
    let mut two = dictionary("Two", &[("b.STOP", 2)], &[]);
    two["metadata"]["frameworkVersion"] = json!("5");

    let (merged, report) = merged(&one, &two, &Options::default());
    assert!(merged.is_none() && report.warnings.is_empty());
    assert!(report.errors[0].starts_with("Inconsistent metadata values for field 'frameworkVersion'"));

    let (merged, report) = self::merged(&one, &two, &Options { permissive: true, ..Options::default() });
    assert_eq!(report.errors.len() + report.warnings.len(), 1, "{:?} {:?}", report.errors, report.warnings);
    assert!(report.warnings[0].ends_with("keeping one.json's"));
    assert_eq!(merged.unwrap()["metadata"]["frameworkVersion"], "4");
}

#[test]
fn a_malformed_dictionary_is_refused_with_what_is_wrong() {
    let good = dictionary("One", &[("a.GO", 1)], &[]);
    let refused = |bad: Value, problem: &str| {
        let (merged, report) = merged(&good, &bad, &Options::default());
        assert!(merged.is_none(), "{problem}");
        let expected = format!("Malformed dictionary 'two.json': {problem}");
        assert!(report.errors.contains(&expected), "{:?}", report.errors);
    };
    refused(json!([]), "must be a JSON object");
    let mut bad = good.clone();
    bad["metadata"] = json!("One");
    refused(bad, "'metadata' must be an object");
    let mut bad = good.clone();
    bad["events"] = json!({});
    refused(bad, "'events' must be an array");
    refused(dictionary("Two", &[("a.GO", 1), ("a.STOP", 1)], &[]), "'commands' has two entries with opcode 1");
}

#[test]
fn a_prefix_given_is_used_and_not_the_deployment_name() {
    let input = |path: &str, deployment: &str, opcode: u32, prefix: &str| Input {
        path: path.into(),
        data: dictionary(deployment, &[("c.GO", opcode)], &[]),
        prefix: Some(prefix.into()),
    };
    let (merged, report) =
        merge(&input("one.json", "One", 1, "Left"), &input("two.json", "Two", 2, "Right.x"), &Options::default());
    assert_eq!(commands(&merged), named(&[("Left.c.GO", 1), ("Right.x.c.GO", 2)]), "{:?}", report.errors);
}
