//! A typed judgment of a task in the router's own words: the three axes it
//! answers, and the check an answer passes before anything reads it.
//!
//! A System One model (`api::SystemOneClient`) answers each axis as a typed
//! choice: one of the tokens the axis offers, a probability for every one of
//! them, and a confidence. The step governor asks the questions
//! (`conversation::step_effort::step_questions`) and its seat reads the
//! answer here, without I/O.
//!
//! `confidence` is not a probability of being right: it is a statistic of the
//! returned distribution's shape. It is kept as it came.

use api::{SystemOneQuestionKind, SystemOneResponse};

use super::policy::{RouteTaskComplexity, RouteTaskRisk};

/// How far a choice answer's probabilities may sum from one: rounding in
/// transit, not a second distribution.
const PROBABILITY_SUM_TOLERANCE: f64 = 0.01;

/// One axis a judgment answers: the name it is asked by, and the closed set of
/// answers it offers.
///
/// Tokens are the router's own labels, so the words a judgment answers in are
/// the words the route-outcome records already keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RubricAxis {
    pub name: &'static str,
    /// The answers the axis offers; complexity's and risk's lowest first.
    pub tokens: &'static [&'static str],
}

impl RubricAxis {
    /// The position of `token` among the answers this axis offers.
    #[must_use]
    pub fn position(&self, token: &str) -> Option<usize> {
        self.tokens.iter().position(|offered| *offered == token)
    }
}

pub const COMPLEXITY_AXIS: RubricAxis = RubricAxis {
    name: "complexity",
    tokens: &[
        RouteTaskComplexity::Trivial.as_label(),
        RouteTaskComplexity::Small.as_label(),
        RouteTaskComplexity::Medium.as_label(),
        RouteTaskComplexity::Large.as_label(),
    ],
};

pub const RISK_AXIS: RubricAxis = RubricAxis {
    name: "risk",
    tokens: &[
        RouteTaskRisk::Low.as_label(),
        RouteTaskRisk::Medium.as_label(),
        RouteTaskRisk::High.as_label(),
        RouteTaskRisk::Critical.as_label(),
    ],
};

pub const INTENT_AXIS: RubricAxis =
    RubricAxis { name: "intent", tokens: &["design", "implementation", "analysis", "other"] };

/// One axis of a validated answer — what a ledger writes: the chosen token's
/// position among the axis's tokens, and the whole distribution in token
/// order.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisReading {
    pub axis: &'static RubricAxis,
    pub position: usize,
    pub probabilities: Vec<f64>,
    pub confidence: f64,
}

/// A typed judgment that passed every check in [`validate_decision`].
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionVerdict {
    /// The chosen complexity in the router's own vocabulary — the one answer
    /// that moves anything.
    pub complexity: RouteTaskComplexity,
    /// Every axis as answered, in the order it was checked.
    pub readings: [AxisReading; 3],
}

/// Why an answer was thrown away, naming the axis. Every one of these is the
/// ledger's `schema` failure: an answer that breaks any rule is discarded
/// whole, never partly used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionRejection {
    /// An asked question has no answer.
    MissingAnswer(&'static str),
    /// The answer is not shaped as a choice answer.
    NotAChoice(&'static str),
    /// `choice` is not one of the tokens the question offered.
    ChoiceOutsideCriteria(&'static str),
    /// `probabilities` does not name exactly the offered tokens.
    ProbabilityKeys(&'static str),
    /// A probability outside `[0, 1]`.
    ProbabilityRange(&'static str),
    /// The probabilities do not sum to one, past rounding in transit.
    ProbabilitySum(&'static str),
    /// `confidence` outside `[0, 1]`.
    ConfidenceRange(&'static str),
}

/// Check a response against the three axes and read it.
///
/// # Errors
/// The first rule the answer breaks.
pub fn validate_decision(response: &SystemOneResponse) -> Result<DecisionVerdict, DecisionRejection> {
    let complexity = read_axis(response, &COMPLEXITY_AXIS)?;
    let band = RouteTaskComplexity::from_label(COMPLEXITY_AXIS.tokens[complexity.position])
        .ok_or(DecisionRejection::ChoiceOutsideCriteria(COMPLEXITY_AXIS.name))?;
    let risk = read_axis(response, &RISK_AXIS)?;
    let intent = read_axis(response, &INTENT_AXIS)?;
    Ok(DecisionVerdict { complexity: band, readings: [complexity, risk, intent] })
}

/// One axis's answer, checked against what that axis offers.
fn read_axis(response: &SystemOneResponse, axis: &'static RubricAxis) -> Result<AxisReading, DecisionRejection> {
    let name = axis.name;
    let answer = response
        .choice_answer(name)
        .ok_or(DecisionRejection::MissingAnswer(name))?
        .ok()
        .filter(|answer| answer.kind == SystemOneQuestionKind::Choice)
        .ok_or(DecisionRejection::NotAChoice(name))?;
    let position = axis
        .position(&answer.choice)
        .ok_or(DecisionRejection::ChoiceOutsideCriteria(name))?;
    if answer.probabilities.len() != axis.tokens.len() {
        return Err(DecisionRejection::ProbabilityKeys(name));
    }
    let probabilities = axis
        .tokens
        .iter()
        .map(|token| answer.probabilities.get(*token).copied().ok_or(DecisionRejection::ProbabilityKeys(name)))
        .collect::<Result<Vec<f64>, _>>()?;
    if !probabilities.iter().all(|probability| (0.0..=1.0).contains(probability)) {
        return Err(DecisionRejection::ProbabilityRange(name));
    }
    if (probabilities.iter().sum::<f64>() - 1.0).abs() > PROBABILITY_SUM_TOLERANCE {
        return Err(DecisionRejection::ProbabilitySum(name));
    }
    if !(0.0..=1.0).contains(&answer.confidence) {
        return Err(DecisionRejection::ConfidenceRange(name));
    }
    Ok(AxisReading { axis, position, probabilities, confidence: answer.confidence })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn response(answers: serde_json::Value) -> SystemOneResponse {
        let mut body = json!({ "model": "jev-latest", "usage": { "input_tokens": 300, "output_tokens": 0 } });
        body["answers"] = answers;
        serde_json::from_value(body).expect("a contract-shaped response")
    }

    fn choice(token: &str, probabilities: serde_json::Value, confidence: f64) -> serde_json::Value {
        let mut answer = json!({ "type": "choice", "choice": token, "confidence": confidence });
        answer["probabilities"] = probabilities;
        answer
    }

    fn valid_answers() -> serde_json::Value {
        json!({
            "complexity": choice("large", json!({"trivial": 0.05, "small": 0.05, "medium": 0.2, "large": 0.7}), 0.64),
            "risk": choice("high", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1}), 0.41),
            "intent": choice("design", json!({"design": 0.9, "implementation": 0.05, "analysis": 0.03, "other": 0.02}), 0.88),
        })
    }

    #[test]
    fn a_valid_answer_reads_into_the_routers_vocabulary() {
        let verdict = validate_decision(&response(valid_answers())).expect("a valid answer");
        assert_eq!(verdict.complexity, RouteTaskComplexity::Large);
        let read: Vec<(&str, &str, f64)> = verdict
            .readings
            .iter()
            .map(|reading| (reading.axis.name, reading.axis.tokens[reading.position], reading.confidence))
            .collect();
        assert_eq!(read, vec![("complexity", "large", 0.64), ("risk", "high", 0.41), ("intent", "design", 0.88)]);
        let shares: Vec<&[f64]> = verdict.readings.iter().map(|reading| reading.probabilities.as_slice()).collect();
        assert_eq!(shares, [[0.05, 0.05, 0.2, 0.7], [0.1, 0.2, 0.6, 0.1], [0.9, 0.05, 0.03, 0.02]], "in token order");
        // Rounding in transit is not a broken distribution.
        let mut rounded = valid_answers();
        rounded["risk"]["probabilities"] = json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.105});
        assert!(validate_decision(&response(rounded)).is_ok());
        // An extra answer nobody asked for is not read, and not a failure.
        let mut extra = valid_answers();
        extra["mood"] = json!({"type": "choice", "choice": "calm"});
        assert!(validate_decision(&response(extra)).is_ok());
    }

    #[test]
    fn every_broken_rule_discards_the_whole_answer() {
        let cases: Vec<(&str, serde_json::Value, DecisionRejection)> = vec![
            ("missing", json!(null), DecisionRejection::MissingAnswer("risk")),
            ("score answer", json!({"type": "score", "score": 3.2, "confidence": 0.5}), DecisionRejection::NotAChoice("risk")),
            ("no type", json!({"choice": "high", "probabilities": {"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1}, "confidence": 0.4}), DecisionRejection::NotAChoice("risk")),
            ("string probability", choice("high", json!({"low": "0.1", "medium": 0.2, "high": 0.6, "critical": 0.1}), 0.4), DecisionRejection::NotAChoice("risk")),
            ("choice outside criteria", choice("severe", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1}), 0.4), DecisionRejection::ChoiceOutsideCriteria("risk")),
            ("choice in another case", choice("HIGH", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1}), 0.4), DecisionRejection::ChoiceOutsideCriteria("risk")),
            ("a key missing", choice("high", json!({"low": 0.2, "medium": 0.2, "high": 0.6}), 0.4), DecisionRejection::ProbabilityKeys("risk")),
            ("a key extra", choice("high", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1, "severe": 0.0}), 0.4), DecisionRejection::ProbabilityKeys("risk")),
            ("a key renamed", choice("high", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "severe": 0.1}), 0.4), DecisionRejection::ProbabilityKeys("risk")),
            ("negative probability", choice("high", json!({"low": -0.1, "medium": 0.3, "high": 0.7, "critical": 0.1}), 0.4), DecisionRejection::ProbabilityRange("risk")),
            ("probability above one", choice("high", json!({"low": 0.0, "medium": 0.0, "high": 1.2, "critical": -0.2}), 0.4), DecisionRejection::ProbabilityRange("risk")),
            ("sum short of one", choice("high", json!({"low": 0.1, "medium": 0.1, "high": 0.6, "critical": 0.1}), 0.4), DecisionRejection::ProbabilitySum("risk")),
            ("confidence above one", choice("high", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1}), 1.5), DecisionRejection::ConfidenceRange("risk")),
            ("confidence below zero", choice("high", json!({"low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1}), -0.01), DecisionRejection::ConfidenceRange("risk")),
        ];
        for (case, risk, rejection) in cases {
            let mut answers = valid_answers();
            if risk.is_null() {
                answers.as_object_mut().expect("an object").remove("risk");
            } else {
                answers["risk"] = risk;
            }
            assert_eq!(validate_decision(&response(answers)), Err(rejection), "{case}");
        }
    }

    /// Route-outcome records spelled complexity and risk from each variant's
    /// `Debug` name until the enums had one label function; records keep the
    /// same bytes.
    #[test]
    fn the_label_functions_spell_what_route_records_always_kept() {
        let debug = |value: &dyn std::fmt::Debug| format!("{value:?}").to_ascii_lowercase();
        for complexity in RouteTaskComplexity::ALL {
            assert_eq!(complexity.as_label(), debug(&complexity));
        }
        for risk in RouteTaskRisk::ALL {
            assert_eq!(risk.as_label(), debug(&risk));
        }
    }
}
