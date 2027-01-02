use hashbrown::{HashMap, HashSet};
use std::{
    fs::File,
    io::{BufReader, Seek},
    panic,
    path::PathBuf,
    sync::Arc,
};

use arc_swap::ArcSwap;
use futures::{StreamExt, TryFutureExt, stream::FusedStream};
use metrics::{Unit, counter, describe_counter};
use serde_json::{Map, Value};
use snafu::ResultExt;
use stringsimile_config::rulesets::{StringGroupConfig, StringGroupConfigError};
use stringsimile_matcher::ruleset::{StringGroup, StringGroupContext, StringGroupMatchResult};
use tokio::{
    sync::{broadcast::Receiver, mpsc},
    task::JoinSet,
};
use tokio_stream::{StreamMap, wrappers::ReceiverStream};
use tracing::{debug, error, info, warn};
use walkdir::WalkDir;

use crate::{
    config::{MatcherConfig, ServiceConfig},
    error::{
        FileReadSnafu, InputConfigSnafu, InputParsingSnafu, RuleParsingSnafu,
        StringsimileServiceError,
    },
    field_access::FieldAccessor,
    inputs::{InputBuilder, InputStreamBuilder},
    message::StringsimileMessage,
    metrics::ExportMetrics,
    outputs::{OutputBuilder, OutputStreamBuilder},
    signal::ServiceSignal,
};

type StringGroupState = (Vec<StringGroup>, HashMap<String, StringGroupContext>);

pub struct StringProcessor {
    config: ServiceConfig,
    rules: Arc<ArcSwap<StringGroupState>>,
}

impl StringProcessor {
    pub fn from_config(config: ServiceConfig) -> Self {
        Self {
            config,
            rules: Arc::default(),
        }
    }

    async fn parse_file(file_path: PathBuf) -> crate::Result<Vec<StringGroupConfig>> {
        let file = File::open(file_path).context(FileReadSnafu)?;
        let mut reader = BufReader::new(file);
        let parsed_rules: Vec<StringGroupConfig> = match serde_json::from_reader(&mut reader) {
            Ok(rules) => rules,
            Err(err) => {
                reader.rewind().context(FileReadSnafu)?;
                serde_json::Deserializer::from_reader(&mut reader)
                    .into_iter::<StringGroupConfig>()
                    .collect::<Result<Vec<StringGroupConfig>, _>>()
                    .map_err(|jsonl_err| StringsimileServiceError::RuleJsonParsing {
                        source_json: err,
                        source_jsonl: jsonl_err,
                    })?
            }
        };
        let mut duplicates_index = HashSet::<String>::default();
        for sg in &parsed_rules {
            if duplicates_index.contains(sg.name()) {
                return Err(Box::new(StringsimileServiceError::RuleParsing {
                    source: Box::new(StringGroupConfigError::DuplicateStringGroupName {
                        name: sg.name().to_string(),
                    }),
                }));
            }
            duplicates_index.insert(sg.name().to_string());
        }
        Ok(parsed_rules)
    }

    pub async fn load_rules(config: &MatcherConfig) -> crate::Result<Vec<StringGroup>> {
        let parsed_rules = if config.rules_path.is_dir() {
            let mut parsed_rules: Vec<StringGroupConfig> = Vec::new();
            for entry in WalkDir::new(config.rules_path.clone())
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if entry.file_type().is_file() {
                    match Self::parse_file(entry.path().to_path_buf()).await {
                        Ok(rules) => parsed_rules.extend(rules),
                        Err(err) => {
                            warn!(
                                "Error while reading {}. Skipping. Error: {:?}",
                                entry.path().display(),
                                err
                            )
                        }
                    }
                }
            }
            parsed_rules
        } else {
            Self::parse_file(config.rules_path.clone()).await?
        };

        Ok(parsed_rules
            .into_iter()
            .map(|c| c.into_string_group(!config.report_all))
            .collect::<Result<Vec<StringGroup>, _>>()
            .context(RuleParsingSnafu)?)
    }

    pub async fn reload_rules(&mut self) -> crate::Result<()> {
        let built_rules = Self::load_rules(&self.config.matcher).await?;
        built_rules.export_metrics();

        let mut contexts: HashMap<String, StringGroupContext> = built_rules
            .iter()
            .map(|s| (s.name.clone(), StringGroupContext::new(s)))
            .collect();
        for sg in &built_rules {
            if let Some(ctx) = contexts.get_mut(&sg.name) {
                ctx.preload_context(&sg.rule_sets).await;
            }
        }
        self.rules.store(Arc::new((built_rules, contexts)));
        Ok(())
    }

    pub async fn run(mut self, mut signals: Receiver<ServiceSignal>, mut shutdown: Receiver<()>) {
        // Initialize rules
        if let Err(err) = self.reload_rules().await {
            error!(message = "Loading rules has failed. Aborting...", error = %err);
            return;
        }

        let (input_shutdown_tx, _) = tokio::sync::broadcast::channel::<()>(1);

        let mut input_streams = StreamMap::with_capacity(self.config.inputs.len());

        for input in self.config.inputs.clone() {
            let input_name = input.name();
            let input_stream = match input
                .into_stream(input_shutdown_tx.subscribe())
                .await
                .map_err(|err| StringsimileServiceError::InputFail {
                    input_name: input_name.clone(),
                    source: err,
                }) {
                Ok(stream) => stream,
                Err(err) => {
                    error!(message = "Input preparation failed!", error = %err);
                    return;
                }
            };
            input_streams.insert(input_name, input_stream);
        }

        let input_field = match self
            .config
            .matcher
            .input_field
            .build()
            .context(InputConfigSnafu)
        {
            Ok(accessor) => accessor,
            Err(error) => {
                error!(message = "Configuration error!", error = %error);
                return;
            }
        };
        let report_all = self.config.matcher.report_all;

        let mut output_tasks = JoinSet::new();
        let mut senders = HashMap::new();

        for output in self.config.outputs.clone() {
            let output_name = output.name().clone();
            let (tx, rx) = mpsc::channel(128);
            senders.insert(output_name, tx);
            output_tasks.spawn(
                output
                    .consume_stream(Box::pin(ReceiverStream::new(rx)))
                    .map_err(|err| {
                        error!(message = "Output task has failed with an error: {}", err);
                    }),
            );
        }

        let rules = Arc::clone(&self.rules);
        let mut transform_futures = futures::StreamExt::buffer_unordered(
            input_streams.map(|(input_name, message)| {
                let rules = Arc::clone(&rules);
                let input_field = input_field.clone();
                tokio::spawn(async move {
                    let rules_contexts = rules.load();
                    Self::process_input_data(
                        &rules_contexts.0,
                        &rules_contexts.1,
                        report_all,
                        input_field,
                        input_name,
                        message,
                    )
                    .await
                })
            }),
            self.config.process.threads,
        );

        describe_counter!(
            "process_errors",
            Unit::Count,
            "Number of errors encountered in main processing"
        );
        let rule_loading_errors = counter!("process_errors", "type" => "rule_reload");
        let output_passing_errors = counter!("process_errors", "type" => "output_message_passing");
        let rule_matching_unexpected_errors =
            counter!("process_errors", "type" => "rule_matching_unexpected");

        let mut inputs_done = false;
        let mut input_shutdown_tx = Some(input_shutdown_tx);

        loop {
            tokio::select! {

                Ok(ServiceSignal::ReloadConfig) = signals.recv(), if !self.config.process.enable_config_reload => {
                    if let Err(err) = self.reload_rules().await {
                        rule_loading_errors.increment(1);
                        error!(message = "Reloading rules has failed! Keeping previous rules.", error = %err);
                    }
                },

                _ = shutdown.recv(), if input_shutdown_tx.is_some() => {
                    info!("Stopping inputs because shutdown is received...");
                    if let Some(input_shutdown_tx) = input_shutdown_tx.take() {
                        let _ = input_shutdown_tx.send(());
                    }
                }

                task = output_tasks.join_next() => {
                    match task {
                        Some(Ok(t)) => {
                            info!("Output task completed successfully. {:?}", t);
                        }
                        Some(Err(err)) if err.is_panic() => panic::resume_unwind(err.into_panic()),
                        Some(Err(err)) => {
                            error!(message = "Output task failed!", error = %err);
                        }
                        None => {
                            info!("All outputs completed, stopping the stringsimile processor...");
                            break;
                        }
                    }
                },

                result = transform_futures.next(), if !inputs_done => {
                    match result {
                        Some(Ok(Some(val))) => {
                            for (output_name, sender) in &senders {
                                if let Err(err) = sender.send(val.clone()).await {
                                    output_passing_errors.increment(1);
                                    debug!(message = "Passing message to output failed.", output = output_name, error = %err);
                                }
                            }
                        }
                        Some(Ok(None)) => (),
                        Some(Err(err)) => {
                            rule_matching_unexpected_errors.increment(1);
                            error!(message = "Rule matcher task failed. This is likely a bug in stringsimile!", error = %err);
                        }
                        None => {
                            if transform_futures.is_terminated() {
                                info!("Inputs done, waiting for processing to complete to stop stringsimile processor...");
                                senders.clear();
                                inputs_done = true;
                            }
                        }
                    }
                },
            }
        }
    }

    async fn process_input_data(
        rules: &[StringGroup],
        contexts: &HashMap<String, StringGroupContext>,
        report_all: bool,
        input_field: FieldAccessor,
        input_name: String,
        message: StringsimileMessage,
    ) -> Option<StringsimileMessage> {
        let (original_input, message) = message.into_parts();
        let Some(message) = message else {
            debug!("Input data was not a JSON object!");
            return None;
        };

        let name = match input_field
            .access_field(&message)
            .context(InputParsingSnafu)
        {
            Ok(fields) => fields,
            Err(error) => {
                debug!(
                    "Input parsing error!\nError: {:?}\nOriginal input: {}",
                    error, original_input
                );
                return None;
            }
        };

        debug!("Processing input from {}", input_name);
        let mut matches = Vec::default();
        {
            for rule in rules.iter() {
                let Some(context) = contexts.get(&rule.name) else {
                    error!(
                        "Missing context for string group: {}. Skipping string group.",
                        rule.name
                    );
                    continue;
                };
                let match_results = rule.generate_matches(name, context, report_all);
                matches.push((rule.name.clone(), match_results));
            }
        }
        if !report_all
            && !matches
                .iter()
                .map(|(_name, results)| results)
                .any(StringGroupMatchResult::has_matches)
        {
            None
        } else {
            let mut inner_data = Map::default();
            inner_data.insert(
                "groups".to_string(),
                Value::Array(
                    matches
                        .into_iter()
                        .filter(|(_name, results)| report_all || results.has_matches())
                        .filter_map(|(name, mut result)| {
                            if !report_all {
                                for res in result.values_mut() {
                                    res.retain(|m| m.matched);
                                }
                                if !result.has_matches() {
                                    return None;
                                }
                            }

                            let mut json = result.to_json();
                            if let Some(obj) = json.as_object_mut() {
                                obj.insert("string_group_name".to_string(), Value::String(name));
                            }
                            Some(json)
                        })
                        .collect(),
                ),
            );
            let Value::Object(mut map) = message else {
                debug!(
                    "Input parsing error!\nExpected JSON object, but found: {}",
                    original_input
                );
                return None;
            };
            map.insert("stringsimile".to_string(), Value::Object(inner_data));
            Some(StringsimileMessage::from_parts(
                original_input,
                Some(Value::Object(map)),
            ))
        }
    }
}
