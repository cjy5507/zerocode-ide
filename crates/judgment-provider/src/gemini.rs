use serde_json::{Map, Value, json};

use crate::{MAX_RESPONSE_BYTES, Refusal, valid_model};

/// Translate a System One request into a Google Gemini Decisions API request
/// (`POST /v1beta/decisions`).
///
/// Differences handled:
/// - `state` -> `input` (string passed as-is; JSON object/array serialized).
/// - `attachments`, when present (already checked by `validate_request`) ->
///   `input` as Interactions blocks: the state's text first, then each media
///   block as it came. Without them `input` stays a plain string.
/// - `noul.criteria` `true` / `false` -> `true_description` / `false_description`.
/// - `choice.criteria` contrastive objects / nulls -> flattened descriptions.
/// - `score.criteria` entries -> strings.
pub(super) fn prepare(request: &Value) -> Result<Vec<u8>, Refusal> {
    let fields = request.as_object().ok_or(Refusal::Request)?;
    if fields.keys().any(|name| {
        !matches!(
            name.as_str(),
            "model" | "state" | "questions" | "attachments"
        )
    }) {
        return Err(Refusal::Request);
    }

    let state = fields.get("state").ok_or(Refusal::Request)?;
    let text = match state {
        Value::String(text) => text.clone(),
        Value::Null => return Err(Refusal::Request),
        other => serde_json::to_string(other).map_err(|_| Refusal::Request)?,
    };
    let input = match fields.get("attachments") {
        None => Value::String(text),
        Some(Value::Array(media)) => Value::Array(
            std::iter::once(json!({"type": "text", "text": text}))
                .chain(media.iter().cloned())
                .collect(),
        ),
        Some(_) => return Err(Refusal::Request),
    };

    let raw_questions = fields
        .get("questions")
        .and_then(Value::as_object)
        .ok_or(Refusal::Request)?;
    let mut questions = Map::new();
    for (name, question) in raw_questions {
        questions.insert(name.clone(), translate_question(question)?);
    }

    let body = serde_json::to_vec(&json!({
        "model": fields.get("model").cloned().unwrap_or(Value::Null),
        "input": input,
        "questions": questions,
    }))
    .map_err(|_| Refusal::Request)?;

    if body.len() > MAX_RESPONSE_BYTES {
        return Err(Refusal::TooLarge);
    }
    Ok(body)
}

fn translate_question(question: &Value) -> Result<Value, Refusal> {
    let kind = question
        .get("type")
        .and_then(Value::as_str)
        .ok_or(Refusal::Request)?;

    let mut out = Map::new();
    out.insert("type".to_string(), json!(kind));

    match question.get("instructions") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => {
            out.insert("instructions".to_string(), Value::String(text.clone()));
        }
        Some(other @ (Value::Array(_) | Value::Object(_))) => {
            let text = serde_json::to_string(other).map_err(|_| Refusal::Request)?;
            out.insert("instructions".to_string(), Value::String(text));
        }
        Some(_) => return Err(Refusal::Request),
    }

    match kind {
        "noul" => {
            if let Some(criteria) = question.get("criteria").and_then(Value::as_object) {
                let mut translated = Map::new();
                if let Some(val) = criteria
                    .get("true_description")
                    .or_else(|| criteria.get("true"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    translated.insert("true_description".to_string(), json!(val));
                }
                if let Some(val) = criteria
                    .get("false_description")
                    .or_else(|| criteria.get("false"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    translated.insert("false_description".to_string(), json!(val));
                }
                if !translated.is_empty() {
                    out.insert("criteria".to_string(), Value::Object(translated));
                }
            }
        }
        "choice" => {
            let criteria = question
                .get("criteria")
                .and_then(Value::as_object)
                .ok_or(Refusal::Request)?;
            let mut translated = Map::new();
            for (label, value) in criteria {
                translated.insert(
                    label.clone(),
                    Value::String(flatten_choice_criterion(value)?),
                );
            }
            out.insert("criteria".to_string(), Value::Object(translated));
        }
        "score" => {
            let criteria = question
                .get("criteria")
                .and_then(Value::as_array)
                .ok_or(Refusal::Request)?;
            let mut translated = Vec::with_capacity(criteria.len());
            for item in criteria {
                let text = match item {
                    Value::String(s) => s.clone(),
                    other => serde_json::to_string(other).map_err(|_| Refusal::Request)?,
                };
                translated.push(Value::String(text));
            }
            out.insert("criteria".to_string(), Value::Array(translated));
        }
        _ => return Err(Refusal::Request),
    }

    Ok(Value::Object(out))
}

fn flatten_choice_criterion(value: &Value) -> Result<String, Refusal> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Null => Ok(String::new()),
        Value::Object(obj) => {
            let what = obj.get("what").and_then(Value::as_str).map(str::trim);
            let not_for = obj.get("not_for").and_then(Value::as_str).map(str::trim);
            let examples = obj.get("examples").and_then(Value::as_array).map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("; ")
            });
            if what.is_some() || not_for.is_some() || examples.is_some() {
                let mut parts = Vec::new();
                if let Some(what) = what.filter(|s| !s.is_empty()) {
                    parts.push(what.to_string());
                }
                if let Some(not_for) = not_for.filter(|s| !s.is_empty()) {
                    parts.push(format!("Not for: {not_for}"));
                }
                if let Some(examples) = examples.filter(|s| !s.is_empty()) {
                    parts.push(format!("Examples: {examples}"));
                }
                return Ok(parts.join(" | "));
            }
            serde_json::to_string(obj).map_err(|_| Refusal::Request)
        }
        other => serde_json::to_string(other).map_err(|_| Refusal::Request),
    }
}

/// Normalize a Google Gemini Decisions API response into the canonical
/// System One response shape expected by `validate_answers` and callers.
pub(super) fn decode(model: &str, questions: &Value, bytes: &[u8]) -> Result<Value, Refusal> {
    let response: Value = serde_json::from_slice(bytes).map_err(|_| Refusal::Response)?;
    if response.get("error").is_some_and(|error| !error.is_null()) {
        return Err(Refusal::Response);
    }
    // Input a content filter blocked is no answer, whatever else came back.
    if response
        .get("prompt_feedback")
        .or_else(|| response.get("promptFeedback"))
        .and_then(|feedback| {
            feedback
                .get("block_reason")
                .or_else(|| feedback.get("blockReason"))
        })
        .is_some_and(|reason| !reason.is_null() && reason.as_str() != Some(""))
    {
        return Err(Refusal::Response);
    }

    let raw_answers = response
        .get("answers")
        .and_then(Value::as_object)
        .ok_or(Refusal::Response)?;
    let questions_map = questions.as_object().ok_or(Refusal::Request)?;
    if raw_answers.len() != questions_map.len() {
        return Err(Refusal::Response);
    }

    let mut answers = Map::new();
    for (name, question) in questions_map {
        let raw_answer = raw_answers.get(name).ok_or(Refusal::Response)?;
        let kind = question
            .get("type")
            .and_then(Value::as_str)
            .ok_or(Refusal::Request)?;
        if let Some(resp_type) = raw_answer.get("type").and_then(Value::as_str)
            && resp_type != kind
        {
            return Err(Refusal::Response);
        }

        let normalized = match kind {
            "noul" => {
                let p = raw_answer
                    .get("noul")
                    .or_else(|| raw_answer.get("probability"))
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && (0.0..=1.0).contains(n))
                    .ok_or(Refusal::Response)?;
                let confidence = raw_answer
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && (0.0..=1.0).contains(n))
                    .unwrap_or_else(|| p.max(1.0 - p));
                json!({
                    "type": "noul",
                    "noul": p,
                    "confidence": confidence,
                })
            }
            "choice" => {
                let probabilities = raw_answer
                    .get("probabilities")
                    .and_then(Value::as_object)
                    .ok_or(Refusal::Response)?;
                let chosen = raw_answer
                    .get("choice")
                    .or_else(|| raw_answer.get("value"))
                    .and_then(Value::as_str)
                    .ok_or(Refusal::Response)?;
                let confidence = raw_answer
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && (0.0..=1.0).contains(n))
                    .or_else(|| {
                        probabilities
                            .values()
                            .filter_map(Value::as_f64)
                            .filter(|n| n.is_finite())
                            .reduce(f64::max)
                    })
                    .ok_or(Refusal::Response)?;
                json!({
                    "type": "choice",
                    "choice": chosen,
                    "probabilities": probabilities,
                    "confidence": confidence,
                })
            }
            "score" => {
                let probabilities = raw_answer
                    .get("probabilities")
                    .and_then(Value::as_object)
                    .ok_or(Refusal::Response)?;
                let score = raw_answer
                    .get("score")
                    .or_else(|| raw_answer.get("value"))
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .ok_or(Refusal::Response)?;
                let confidence = raw_answer
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && (0.0..=1.0).contains(n))
                    .or_else(|| {
                        probabilities
                            .values()
                            .filter_map(Value::as_f64)
                            .filter(|n| n.is_finite())
                            .reduce(f64::max)
                    })
                    .ok_or(Refusal::Response)?;
                let legend = if let Some(legend) =
                    raw_answer.get("legend").and_then(Value::as_object)
                {
                    Value::Object(legend.clone())
                } else {
                    let criteria = question
                        .get("criteria")
                        .and_then(Value::as_array)
                        .ok_or(Refusal::Request)?;
                    let mut built = Map::new();
                    for (index, criterion) in criteria.iter().enumerate() {
                        let text = match criterion {
                            Value::String(s) => s.clone(),
                            other => serde_json::to_string(other).map_err(|_| Refusal::Request)?,
                        };
                        built.insert(index.to_string(), Value::String(text));
                    }
                    Value::Object(built)
                };
                json!({
                    "type": "score",
                    "score": score,
                    "probabilities": probabilities,
                    "legend": legend,
                    "confidence": confidence,
                })
            }
            _ => return Err(Refusal::Request),
        };
        answers.insert(name.clone(), normalized);
    }

    let (input_tokens, output_tokens) = extract_usage(&response)?;
    let response_model = response
        .get("model")
        .or_else(|| response.get("modelVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| valid_model(name))
        .unwrap_or(model);
    if !valid_model(response_model) {
        return Err(Refusal::Response);
    }

    Ok(json!({
        "model": response_model,
        "answers": answers,
        "usage": {
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
        }
    }))
}

fn extract_usage(response: &Value) -> Result<(u64, u64), Refusal> {
    if let Some(meta) = response.get("usageMetadata").and_then(Value::as_object) {
        let input = meta
            .get("promptTokenCount")
            .or_else(|| meta.get("totalTokenCount"))
            .and_then(Value::as_u64)
            .ok_or(Refusal::Response)?;
        let output = meta
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Ok((input, output));
    }
    if let Some(usage) = response.get("usage").and_then(Value::as_object) {
        let input = usage
            .get("input_tokens")
            .or_else(|| usage.get("total_input_tokens"))
            .or_else(|| usage.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .ok_or(Refusal::Response)?;
        let output = usage
            .get("output_tokens")
            .or_else(|| usage.get("total_output_tokens"))
            .or_else(|| usage.get("completion_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Ok((input, output));
    }
    Err(Refusal::Response)
}
