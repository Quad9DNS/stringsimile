//! Levenshtein rule implementation

use std::io::Error;

use serde::{Deserialize, Serialize};
use triple_accel::levenshtein_exp;

use crate::{
    MatcherResult,
    rule::{
        EstimationResult, InputStringInfluence, MatcherResultRuleMetadataExt,
        MatcherResultRuleOptionMetadataExt, MatcherRule, RuleMetadata,
    },
    rules::closest_window,
};

/// Rule
#[derive(Debug, Clone)]
pub struct LevenshteinRule {
    /// Maximum distance allowed for this rule to be considered matched
    pub maximum_distance: u32,
    /// Uses hardcoded metadata for mismatches
    /// Makes the matcher faster, but makes the metadata invalid for mismatches
    pub ignore_mismatch_metadata: bool,
}

/// Levenshtein rule which accepts substring matches too (substrings matching target string in
/// length)
#[derive(Debug, Clone)]
pub struct LevenshteinSubstringRule {
    /// Maximum distance allowed for this rule to be considered matched
    pub maximum_distance: u32,
}

/// metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LevenshteinMetadata {
    #[allow(unused)]
    distance: u32,
}

/// metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LevenshteinSubstringMetadata {
    #[allow(unused)]
    distance: u32,
    substring: Option<String>,
}

impl MatcherRule for LevenshteinRule {
    type OutputMetadata = Option<LevenshteinMetadata>;
    type Error = Error;

    fn match_rule(
        &self,
        input_str: &str,
        target_str: &str,
    ) -> MatcherResult<Self::OutputMetadata, Self::Error> {
        if self.ignore_mismatch_metadata
            && input_str.len().abs_diff(target_str.len()) > self.maximum_distance as usize
        {
            return MatcherResult::new_no_match_no_metadata();
        }

        let res = levenshtein_exp(input_str.as_bytes(), target_str.as_bytes());
        let metadata = LevenshteinMetadata { distance: res };
        if res <= self.maximum_distance {
            MatcherResult::new_match(metadata)
        } else {
            MatcherResult::new_no_match(metadata)
        }
    }

    fn estimate(&self, _target_str: &str) -> EstimationResult {
        EstimationResult {
            min: if self.ignore_mismatch_metadata {
                Some(1)
            } else {
                None
            },
            max: None,
            calculated: (self.maximum_distance as usize) * 38,
            input_string_influence: crate::rule::InputStringInfluence::Log,
        }
    }
}

impl MatcherRule for LevenshteinSubstringRule {
    type OutputMetadata = Option<LevenshteinSubstringMetadata>;
    type Error = Error;

    fn match_rule(
        &self,
        input_str: &str,
        target_str: &str,
    ) -> MatcherResult<Self::OutputMetadata, Self::Error> {
        let res = levenshtein_exp(input_str.as_bytes(), target_str.as_bytes());
        let metadata = LevenshteinSubstringMetadata {
            distance: res,
            substring: None,
        };

        if res <= self.maximum_distance {
            return MatcherResult::new_match(metadata);
        }

        if input_str.len() > target_str.len() {
            let (res, substring) = closest_window(
                input_str.as_bytes(),
                target_str.as_bytes(),
                self.maximum_distance,
                levenshtein_exp,
            );

            let metadata = LevenshteinSubstringMetadata {
                distance: res,
                substring: Some(String::from_utf8_lossy(substring).into_owned()),
            };
            if res <= self.maximum_distance {
                MatcherResult::new_match(metadata)
            } else {
                MatcherResult::new_no_match(metadata)
            }
        } else {
            MatcherResult::new_no_match(metadata)
        }
    }

    fn estimate(&self, target_str: &str) -> EstimationResult {
        EstimationResult {
            min: None,
            max: None,
            calculated: (self.maximum_distance as usize) * 38
                + (self.maximum_distance as usize * 10).saturating_sub(target_str.len()) * 34,
            input_string_influence: InputStringInfluence::Log,
        }
    }
}

impl RuleMetadata for LevenshteinMetadata {
    const RULE_NAME: &str = "levenshtein";
}

impl RuleMetadata for LevenshteinSubstringMetadata {
    const RULE_NAME: &str = "levenshtein_substring";
}

#[cfg(test)]
mod tests {
    use crate::rule::MatcherResultExt;

    use super::*;

    #[test]
    fn simple_example() {
        let rule = LevenshteinRule {
            maximum_distance: 2,
            ignore_mismatch_metadata: true,
        };

        let result = rule.match_rule("test", "tset");
        assert!(result.is_match());
        assert_eq!(result.into_metadata().unwrap().distance, 2);
    }

    #[test]
    fn simple_example_ignore_mismatch_metadata() {
        let rule = LevenshteinRule {
            maximum_distance: 1,
            ignore_mismatch_metadata: true,
        };

        let result = rule.match_rule("test", "tsettest");
        assert!(!result.is_match());
        assert!(result.into_metadata().is_none());
    }

    #[test]
    fn simple_example_provide_mismatch_metadata() {
        let rule = LevenshteinRule {
            maximum_distance: 1,
            ignore_mismatch_metadata: false,
        };

        let result = rule.match_rule("test", "tsettest");
        assert!(!result.is_match());
        assert_eq!(result.into_metadata().unwrap().distance, 4);
    }

    #[test]
    fn simple_example_substring_match() {
        let rule = LevenshteinSubstringRule {
            maximum_distance: 1,
        };

        let result = rule.match_rule("confirmimonnetfloxconfirmation", "netflix");
        assert!(result.is_match());
        let metadata = result.into_metadata().unwrap();
        assert_eq!(metadata.distance, 1);
        assert_eq!(metadata.substring, Some("netflox".to_string()));
    }

    #[test]
    fn simple_example_substring_match_shorter_string() {
        let rule = LevenshteinSubstringRule {
            maximum_distance: 1,
        };

        let result = rule.match_rule("netfli", "netflix");
        assert!(result.is_match());
        let metadata = result.into_metadata().unwrap();
        assert_eq!(metadata.distance, 1);
        assert_eq!(metadata.substring, None);
    }

    #[test]
    fn simple_example_substring_mismatch() {
        let rule = LevenshteinSubstringRule {
            maximum_distance: 1,
        };

        let result = rule.match_rule("somecompletelyotherstring", "netflix");
        assert!(!result.is_match());
    }

    #[test]
    fn substring_match_at_every_position() {
        let rule = LevenshteinSubstringRule {
            maximum_distance: 1,
        };

        for target in ["netflix", "netflox"] {
            for prefix in 0..12 {
                for suffix in 0..12 {
                    let input = format!("{}{}{}", "x".repeat(prefix), target, "y".repeat(suffix));
                    let result = rule.match_rule(&input, "netflix");
                    assert!(result.is_match(), "{input} should match");
                }
            }
        }
    }

    #[test]
    fn substring_non_ascii_input() {
        let rule = LevenshteinSubstringRule {
            maximum_distance: 1,
        };

        let result = rule.match_rule("zzzzzéclairnetflix", "netflix");
        assert!(result.is_match());
        let result = rule.match_rule("ééééééééé", "netflix");
        assert!(!result.is_match());
    }

    #[test]
    fn exact_match_is_a_match() {
        let rule = LevenshteinRule {
            maximum_distance: 2,
            ignore_mismatch_metadata: true,
        };

        let result = rule.match_rule("test", "test");
        assert!(result.is_match());
        assert_eq!(result.into_metadata().unwrap().distance, 0);
    }
}
