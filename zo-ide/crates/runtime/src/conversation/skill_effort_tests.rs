//! A skill that names an effort is worked at it until its turn ends, on the two
//! roads a turn takes, headless and streamed.

use std::sync::{Arc, Mutex};

use ::api::EffortLevel::{self, Low, Max, Xhigh};
use serde_json::json;

use super::fallback::CrossFallback;
use super::rules_in_a_turn_tests::turn;
use super::step_effort::SKILL_EFFORT_PREFIX;
use super::tests::HermeticTodoStore;
use super::{
    ApiClient, ApiRequest, AssistantEvent, ConversationRuntime, RuntimeError, StepEffortConfig, ToolError, ToolExecutor,
};
use crate::session::{ContentBlock, Session};
use crate::{PermissionMode, PermissionPolicy, RouteTaskComplexity, RuntimeFeatureConfig};

/// A model that takes a changed effort in place, and one that would lose its
/// cached prefix over it.
const KEEPS: &str = "claude-opus-5-5";
const LOSES: &str = "gpt-6.2-sol";

/// The effort a request asked for, and how often its conversation says that a
/// skill asks for one.
type Asked = (Option<EffortLevel>, usize);

/// A model that reads `skills`, one a request, and is done; an empty name ends
/// its turn there.
struct Reads {
    skills: Vec<&'static str>,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl ApiClient for Reads {
    fn stream(&mut self, request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        let told = request
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter(|block| matches!(block, ContentBlock::Text { text } if text.contains(SKILL_EFFORT_PREFIX)))
            .count();
        let mut asked = self.asked.lock().expect("the requests");
        let next = self.skills.get(asked.len()).filter(|skill| !skill.is_empty()).map_or_else(
            || AssistantEvent::TextDelta("done".to_string()),
            |skill| AssistantEvent::ToolUse {
                id: format!("call-{}", asked.len()),
                name: "Skill".to_string(),
                input: json!({ "skill": skill }).to_string(),
            },
        );
        asked.push((request.effort_step.map(|step| step.effort), told));
        Ok(vec![next, AssistantEvent::MessageStop])
    }
}

/// The host's tools: a skill is named for the effort its heading names.
struct Skills(Option<EffortLevel>);

impl ToolExecutor for Skills {
    fn skill_effort(&self) -> Option<EffortLevel> {
        self.0
    }

    fn execute(&mut self, _tool_name: &str, input: &str) -> Result<String, ToolError> {
        let named = [Low, Max].into_iter().find(|level| input.contains(level.label()));
        self.0 = named.or(self.0);
        Ok("the skill's text".to_string())
    }
}

/// A conversation on `model` that reads `skills`, and what its requests ask
/// for. `typed` is the effort of the skill that opened its turn; `governor`
/// moves the effort from step to step beside them.
fn conversation(
    model: &str,
    typed: Option<EffortLevel>,
    skills: &[&'static str],
    governor: Option<&StepEffortConfig>,
) -> (ConversationRuntime<Reads, Skills>, Arc<Mutex<Vec<Asked>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = ConversationRuntime::new_with_features(
        Session::new(),
        Reads { skills: skills.to_vec(), asked: Arc::clone(&asked) },
        Skills(typed),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
        &RuntimeFeatureConfig::default(),
    );
    runtime.set_context_model(model);
    runtime.set_step_effort(governor.cloned());
    (runtime, asked)
}

/// What each request of one turn asked for, headless and then streamed.
fn asked(
    model: &str,
    typed: Option<EffortLevel>,
    skills: &[&'static str],
    governor: Option<&StepEffortConfig>,
) -> [Vec<Asked>; 2] {
    let _todo = HermeticTodoStore::pin();
    [false, true].map(|streamed| {
        let (mut runtime, asked) = conversation(model, typed, skills, governor);
        turn(&mut runtime, streamed);
        let asked = asked.lock().expect("the requests").clone();
        asked
    })
}

/// The request behind a skill carries the effort it names, and says so once: a
/// changed effort starts where new input does, and a tool's result is none. A
/// skill that names none changes nothing; one that names another is told again.
#[test]
fn a_skill_read_in_a_turn_is_worked_at_the_effort_it_names() {
    for requests in asked(KEEPS, None, &["low", "plain", "max"], None) {
        assert_eq!(requests, [(None, 0), (Some(Low), 1), (Some(Low), 1), (Some(Max), 2)]);
    }
}

/// A turn that reads the skill the last one read is told of it again: the line
/// behind that turn's result is no new input to this one. A turn that reads
/// none is told nothing, and the notice is not kept for it.
#[test]
fn each_turn_that_reads_a_skill_is_told_of_its_effort() {
    let _todo = HermeticTodoStore::pin();
    for streamed in [false, true] {
        let (mut runtime, asked) = conversation(KEEPS, None, &["low", "", "low"], None);
        for _ in 0..3 {
            // The host lets a skill's effort go as its turn ends.
            runtime.tool_executor_mut().0 = None;
            turn(&mut runtime, streamed);
        }
        let asked = asked.lock().expect("the requests").clone();
        assert_eq!(asked, [(None, 0), (Some(Low), 1), (None, 1), (Some(Low), 2), (None, 2)], "streamed: {streamed}");
        assert!(!runtime.has_turn_notice_with_prefix(SKILL_EFFORT_PREFIX), "streamed: {streamed}");
    }
}

/// A typed skill opens its turn: the first request carries its effort, and
/// nothing has to be told.
#[test]
fn a_typed_skills_turn_is_worked_at_its_effort_from_its_first_request() {
    for requests in asked(KEEPS, Some(Low), &["plain"], None) {
        assert_eq!(requests, [(Some(Low), 0), (Some(Low), 0)]);
    }
}

/// A level is not worth a conversation's cached prefix.
#[test]
fn a_model_that_would_lose_its_cache_goes_on_at_its_own_effort() {
    for requests in asked(LOSES, Some(Max), &["low"], None) {
        assert_eq!(requests, [(None, 0), (None, 0)]);
    }
}

/// While a skill's effort holds, the governor of the steps neither moves it nor
/// writes that it moved one, also in a turn behind one that ended on a stand-in
/// model.
#[test]
fn the_step_governor_stands_aside_while_a_skills_effort_holds() {
    let rows = Arc::new(Mutex::new(0_usize));
    let seen = Arc::clone(&rows);
    let governor = StepEffortConfig {
        applies: true,
        effort: Xhigh,
        band: RouteTaskComplexity::Medium,
        heavier_model: None,
        lighter_model: None,
        cross_top_model: None,
        seat: None,
        observer: Some(Arc::new(move |_| *seen.lock().expect("the rows") += 1)),
        held: None,
    };
    for requests in asked(KEEPS, None, &["low", "plain"], Some(&governor)) {
        assert_eq!(requests, [(Some(Xhigh), 0), (Some(Low), 1), (Some(Low), 1)]);
    }
    assert_eq!(*rows.lock().expect("the rows"), 2, "one row for the first step of each road");

    let _todo = HermeticTodoStore::pin();
    for streamed in [false, true] {
        let (mut runtime, asked) = conversation(KEEPS, Some(Low), &[], Some(&governor));
        runtime.active_cross_fallback = Some(CrossFallback::NoAnswer);
        turn(&mut runtime, streamed);
        assert_eq!(*asked.lock().expect("the requests"), [(Some(Low), 0)]);
    }
    assert_eq!(*rows.lock().expect("the rows"), 2, "no row for a turn a skill opens");
}
