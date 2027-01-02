use std::{collections::HashSet, fs, path::Path, time::Duration};

use serde_json::{Value, json};
use stringsimile_service::{
    config::{MatcherConfig, ServiceConfig, ValidatedMetricsConfig, ValidatedProcessConfig},
    field_access::FieldAccessorConfig,
    inputs::Input,
    outputs::Output,
    service::Service,
};
use tracing::Level;

fn run_service(directory: &Path, rules: &Value, input: &str, report_all: bool) -> Vec<Value> {
    let rules_path = directory.join("rules.json");
    let input_path = directory.join("input.jsonl");
    let output_path = directory.join("output.jsonl");
    fs::write(&rules_path, rules.to_string()).expect("Failed writing rules data");
    fs::write(&input_path, input).expect("Failed writing input data");

    let config = ServiceConfig {
        inputs: HashSet::from_iter(vec![Input::File(input_path)]),
        outputs: HashSet::from_iter(vec![Output::File(output_path.clone())]),
        metrics: ValidatedMetricsConfig {
            exporters: Default::default(),
            prefix: String::default(),
        },
        matcher: MatcherConfig {
            rules_path,
            input_field: FieldAccessorConfig(".name".to_string()),
            report_all,
        },
        process: ValidatedProcessConfig {
            threads: 1,
            log_level: Level::INFO,
            shutdown_timeout: Duration::from_secs(60),
            enable_config_reload: false,
        },
    };

    let (runtime, service) =
        Service::prepare_from_config(config, false).expect("building service failed");
    let service = service
        .start(runtime.handle())
        .expect("starting service failed");
    let exit_status = runtime.block_on(service.run());
    assert_eq!(exit_status.unwrap().code().unwrap(), exitcode::OK);

    fs::read_to_string(output_path)
        .expect("Failed reading output")
        .lines()
        .map(|line| serde_json::from_str(line).expect("Failed parsing output"))
        .collect()
}

#[test]
fn report_all_includes_metadata_of_mismatches() {
    let directory = tempfile::tempdir().expect("Failed creating directory");
    let rules = json!([{
        "name": "Group",
        "rule_sets": [{
            "name": "Rule set",
            "string_match": "test",
            "match_rules": [{
                "rule_type": "levenshtein",
                "values": { "maximum_distance": 1 },
            }],
        }],
    }]);

    let results = run_service(
        directory.path(),
        &rules,
        "{\"name\":\"a-much-longer-name\"}\n",
        true,
    );

    let result = &results[0]["stringsimile"]["groups"][0]["rule_sets"]["Rule set"][0];
    assert_eq!(result["match"], false);
    assert!(result["distance"].is_number(), "{result}");
}
