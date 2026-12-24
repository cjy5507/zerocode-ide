//! The tier classifier read off catalog facts alone (t-45961).
//!
//! Every lineup here is one made-up provider whose models carry no vendor
//! word — `a`, `b`, `c`, `d` — so nothing but the facts on each descriptor
//! can place a model. A test that passed only because an id spelled `opus`
//! or `haiku` would prove nothing about a model shipped tomorrow.

use super::*;
use crate::model_router::policy::{EffortCeiling, ModelCapability, ModelTier, TiersProvenance};
use crate::model_router::ModelInventory;

const FRONTIER: [ModelTier; 2] = [ModelTier::Deep, ModelTier::Strong];
const BALANCED: [ModelTier; 2] = [ModelTier::Balanced, ModelTier::Strong];
const FAST: [ModelTier; 2] = [ModelTier::Fast, ModelTier::Balanced];

/// One catalog row with only facts on it: the provider's declared class (as
/// the tier set it maps to), the release order and the effort ceiling.
fn row(id: &str, provider: &str, class: [ModelTier; 2], release: u32) -> ModelDescriptor {
    ModelDescriptor::new(id, provider, id)
        .capabilities([ModelCapability::Default, ModelCapability::ToolUse, ModelCapability::Coding])
        .tiers(class)
        .tiers_provenance(TiersProvenance::ProviderDeclared)
        .effort_ceiling(EffortCeiling::Max)
        .release_rank(release)
}

fn placed<'a>(assignments: &'a [ModelTierAssignment], id: &str) -> &'a ModelTierAssignment {
    assignments
        .iter()
        .find(|entry| entry.id == id)
        .unwrap_or_else(|| panic!("{id} is classified: {assignments:?}"))
}

fn rungs(assignments: &[ModelTierAssignment], id: &str) -> Vec<ImplRung> {
    placed(assignments, id).rungs.iter().copied().collect()
}

/// The defect the person saw (10-11): a fast model released after a
/// balanced one stood above it, took the hard rung and left the balanced
/// model nothing. A later release is a newer model, not a stronger one.
#[test]
fn a_later_fast_release_never_stands_above_a_balanced_model() {
    let models = [row("a", "p", FRONTIER, 1), row("b", "p", BALANCED, 1), row("c", "p", FAST, 2)];
    let tiers = classify_model_tiers(&models);
    assert_eq!(placed(&tiers, "a").band, ModelBand::Top);
    assert_eq!(placed(&tiers, "b").band, ModelBand::Second, "{tiers:?}");
    assert_eq!(placed(&tiers, "c").band, ModelBand::Rest, "{tiers:?}");
    assert!(placed(&tiers, "b").rank < placed(&tiers, "c").rank, "{tiers:?}");
    assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Easy, ImplRung::Medium], "{tiers:?}");
}

/// Four implementers' worth of lineup: the ordinary rung is the better of
/// the two balanced models below the second band, the easy rung the fast
/// one — even though the fast one is the newest release of the provider.
#[test]
fn the_rungs_follow_the_fact_order_not_the_newest_release() {
    let models = [
        row("d", "p", FAST, 2),
        row("c", "p", BALANCED, 1).list_price_micro_usd(3_000_000, 15_000_000),
        row("b", "p", BALANCED, 1).list_price_micro_usd(5_000_000, 25_000_000),
        row("a", "p", FRONTIER, 1).list_price_micro_usd(10_000_000, 50_000_000),
    ];
    let tiers = classify_model_tiers(&models);
    assert_eq!(placed(&tiers, "a").band, ModelBand::Top, "{tiers:?}");
    assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Medium], "{tiers:?}");
    assert_eq!(rungs(&tiers, "d"), vec![ImplRung::Easy], "{tiers:?}");
}

/// Each rung is served by a model that costs less than the one above it: a
/// second model at the top's price takes no hard work, and a balanced twin at
/// the hard model's price no ordinary work.
#[test]
fn a_step_down_the_ladder_costs_less() {
    let models = [
        row("a", "p", FRONTIER, 1).list_price_micro_usd(8_000_000, 40_000_000),
        row("b", "p", FRONTIER, 1).list_price_micro_usd(8_000_000, 40_000_000).effort_ceiling(EffortCeiling::High),
        row("c", "p", BALANCED, 1).list_price_micro_usd(4_000_000, 20_000_000),
        row("d", "p", BALANCED, 1).list_price_micro_usd(4_000_000, 20_000_000).effort_ceiling(EffortCeiling::High),
        row("e", "p", BALANCED, 1).list_price_micro_usd(2_000_000, 10_000_000),
        row("f", "p", FAST, 1).list_price_micro_usd(100_000, 500_000),
    ];
    let tiers = classify_model_tiers(&models);
    assert_eq!(placed(&tiers, "a").band, ModelBand::Top, "{tiers:?}");
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "e"), vec![ImplRung::Medium], "{tiers:?}");
    assert_eq!(rungs(&tiers, "f"), vec![ImplRung::Easy], "{tiers:?}");
    for same_price in ["a", "b", "d"] {
        assert!(rungs(&tiers, same_price).is_empty(), "{same_price}: {tiers:?}");
    }
    // With nothing cheaper left, the ordinary model takes the easy work too,
    // and not its twin at the same price.
    let twin = row("g", "p", BALANCED, 1).list_price_micro_usd(2_000_000, 10_000_000).effort_ceiling(EffortCeiling::High);
    let tiers = classify_model_tiers(&[models[0].clone(), models[2].clone(), models[4].clone(), twin]);
    assert_eq!(rungs(&tiers, "e"), vec![ImplRung::Easy, ImplRung::Medium], "{tiers:?}");
    assert!(rungs(&tiers, "g").is_empty(), "{tiers:?}");
}

/// Two lines of one class are released days apart: the newer, dearer one takes
/// the hard work, and ordinary work stays with the cheaper one until its own
/// next release instead of falling to the fast model.
#[test]
fn a_dearer_release_of_the_class_ages_no_cheaper_one() {
    let models = [
        row("a", "p", FRONTIER, 1).list_price_micro_usd(8_000_000, 40_000_000),
        row("b", "p", BALANCED, 2).list_price_micro_usd(4_000_000, 20_000_000),
        row("c", "p", BALANCED, 1).list_price_micro_usd(2_000_000, 10_000_000),
        row("d", "p", FAST, 1).list_price_micro_usd(100_000, 500_000),
    ];
    let tiers = classify_model_tiers(&models);
    assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Medium], "{tiers:?}");
    assert_eq!(rungs(&tiers, "d"), vec![ImplRung::Easy], "{tiers:?}");
}

/// A release that nobody has priced yet stands at its line's last price: the
/// day it comes out moves no work to another line.
#[test]
fn a_release_without_a_price_stands_at_its_lines_last_one() {
    let top = row("a", "p", FRONTIER, 51).list_price_micro_usd(8_000_000, 40_000_000);
    let dear = |id: &str, release| row(id, "p", BALANCED, release).list_price_micro_usd(4_000_000, 20_000_000);
    let cheap = |id: &str, release| row(id, "p", BALANCED, release).list_price_micro_usd(2_000_000, 10_000_000);
    let fast = row("d", "p", FAST, 51).list_price_micro_usd(100_000, 500_000);
    for (new, elder, other, hard, medium) in [
        (row("b-5-2", "p", BALANCED, 52), dear("b-5-1", 51), cheap("c-5-1", 51), "b-5-2", "c-5-1"),
        (row("c-5-2", "p", BALANCED, 52), cheap("c-5-1", 51), dear("b-5-1", 51), "b-5-1", "c-5-2"),
    ] {
        let tiers = classify_model_tiers(&[top.clone(), new, elder.clone(), other, fast.clone()]);
        assert_eq!(placed(&tiers, elder.id()).band, ModelBand::Superseded, "{tiers:?}");
        assert_eq!(rungs(&tiers, hard), vec![ImplRung::Hard], "{tiers:?}");
        assert_eq!(rungs(&tiers, medium), vec![ImplRung::Medium], "{tiers:?}");
        assert_eq!(rungs(&tiers, "d"), vec![ImplRung::Easy], "{tiers:?}");
    }
}

/// A price nobody published says neither dearer nor cheaper: the model keeps
/// the place the other facts give it, and so does the one below it.
#[test]
fn a_model_without_a_price_keeps_its_place_on_the_ladder() {
    let models = [
        row("a", "p", FRONTIER, 1).list_price_micro_usd(8_000_000, 40_000_000),
        row("b", "p", BALANCED, 2),
        row("c", "p", BALANCED, 1).list_price_micro_usd(4_000_000, 20_000_000),
        row("d", "p", FAST, 1).list_price_micro_usd(100_000, 500_000),
    ];
    let tiers = classify_model_tiers(&models);
    assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "d"), vec![ImplRung::Easy, ImplRung::Medium], "c is an older release of b's class: {tiers:?}");
}

/// A point release of a stronger line ages nobody — a fast model of the
/// same generation keeps its rungs beside a frontier `.1` — while a newer
/// generation of a stronger class does (t-45961: `gpt-6-luna` lost its
/// rungs to `gpt-6.1-sol` on this machine's lineup).
#[test]
fn a_point_release_ages_nobody_and_a_new_generation_does() {
    let models = [row("a", "p", FRONTIER, 60), row("b", "p", FRONTIER, 61), row("c", "p", FAST, 60)];
    let tiers = classify_model_tiers(&models);
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Easy, ImplRung::Medium], "{tiers:?}");
    let older = [row("a", "p", FRONTIER, 60), row("b", "p", FRONTIER, 61), row("c", "p", FAST, 50)];
    let tiers = classify_model_tiers(&older);
    assert!(rungs(&tiers, "c").is_empty(), "a past generation serves no rung: {tiers:?}");
}

/// The one rule that places a lineup: declared class, then the
/// list price, then the context window, then the release order, then the
/// effort ceiling. Each provider below is a pair that differs in one fact
/// and loses in every later one, and the weaker model is listed first so a
/// tie (a fact the rule ignores) keeps the wrong order and fails.
#[test]
fn the_fact_rule_reads_class_then_price_then_context_then_release_then_effort() {
    let pair = |provider: &str, weaker: ModelDescriptor, stronger: ModelDescriptor| {
        let tiers = classify_model_tiers(&[weaker.clone(), stronger.clone()]);
        assert!(
            placed(&tiers, stronger.id()).rank < placed(&tiers, weaker.id()).rank,
            "{provider}: {} must stand above {}: {tiers:?}",
            stronger.id(),
            weaker.id()
        );
    };
    // Class beats price: the fast model costs more and still stands below.
    pair(
        "class",
        row("class-fast", "p1", FAST, 2)
            .list_price_micro_usd(9_000_000, 45_000_000)
            .context_window(1_000_000)
            .effort_ceiling(EffortCeiling::Ultra),
        row("class-balanced", "p1", BALANCED, 1)
            .list_price_micro_usd(1_000_000, 5_000_000)
            .context_window(200_000)
            .effort_ceiling(EffortCeiling::High),
    );
    // Price beats the context window.
    pair(
        "price",
        row("price-cheap", "p2", BALANCED, 2)
            .list_price_micro_usd(3_000_000, 15_000_000)
            .context_window(1_000_000)
            .effort_ceiling(EffortCeiling::Ultra),
        row("price-dear", "p2", BALANCED, 1)
            .list_price_micro_usd(5_000_000, 25_000_000)
            .context_window(200_000)
            .effort_ceiling(EffortCeiling::High),
    );
    // The context window beats the release order.
    pair(
        "context",
        row("context-small", "p3", BALANCED, 2)
            .list_price_micro_usd(3_000_000, 15_000_000)
            .context_window(200_000)
            .effort_ceiling(EffortCeiling::Ultra),
        row("context-large", "p3", BALANCED, 1)
            .list_price_micro_usd(3_000_000, 15_000_000)
            .context_window(1_000_000)
            .effort_ceiling(EffortCeiling::High),
    );
    // The release order beats the effort ceiling.
    pair(
        "release",
        row("release-old", "p4", BALANCED, 1)
            .list_price_micro_usd(3_000_000, 15_000_000)
            .context_window(200_000)
            .effort_ceiling(EffortCeiling::Ultra),
        row("release-new", "p4", BALANCED, 2)
            .list_price_micro_usd(3_000_000, 15_000_000)
            .context_window(200_000)
            .effort_ceiling(EffortCeiling::High),
    );
    // And the effort ceiling decides last.
    pair(
        "effort",
        row("effort-high", "p5", BALANCED, 1).effort_ceiling(EffortCeiling::High),
        row("effort-max", "p5", BALANCED, 1).effort_ceiling(EffortCeiling::Max),
    );
}

/// What a person sees through the inventory every selector reads: the same
/// order, stamped once.
#[test]
fn the_inventory_stamps_the_fact_order() {
    let inventory = ModelInventory::new(
        "a",
        vec![row("a", "p", FRONTIER, 1), row("c", "p", FAST, 2), row("b", "p", BALANCED, 1)],
    );
    assert_eq!(inventory.find("b").map(ModelDescriptor::band), Some(ModelBand::Second));
    assert!(inventory.find("c").is_some_and(|model| model.serves_rung(ImplRung::Easy)));
    assert!(!inventory.find("c").is_some_and(|model| model.serves_rung(ImplRung::Hard)));
}

/// A provider whose rungs would all fall onto one implementer leaves the
/// hard rung to its top model, so no provider's hard work lands below where
/// it stood (t-45961, the person and ZO, 10-11: with the size word fixed,
/// Google's Pro became the top band and its one current Flash took easy,
/// ordinary and hard work alike). The lone implementer keeps the easy and
/// ordinary rungs; an older release of its class serves none, for all that it
/// costs less. Where two implementers serve, the top band stays out of the rungs.
#[test]
fn a_lone_implementer_leaves_the_hard_rung_to_the_top_model() {
    let lone = [row("a", "p", FRONTIER, 31), row("b", "p", FAST, 38), row("c", "p", FAST, 31)];
    let priced = [
        lone[0].clone().list_price_micro_usd(2_000_000, 12_000_000),
        lone[1].clone().list_price_micro_usd(1_500_000, 7_500_000),
        lone[2].clone().list_price_micro_usd(250_000, 1_500_000),
    ];
    for lone in [lone, priced] {
        let tiers = classify_model_tiers(&lone);
        assert_eq!(placed(&tiers, "a").band, ModelBand::Top, "{tiers:?}");
        assert_eq!(rungs(&tiers, "a"), vec![ImplRung::Hard], "{tiers:?}");
        assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Easy, ImplRung::Medium], "{tiers:?}");
        assert!(rungs(&tiers, "c").is_empty(), "an older release of the same class serves no rung: {tiers:?}");
    }

    // Two light models beside it, both current: the better one does the
    // ordinary work, and hard work still stays with the top.
    let light = [row("a", "p", FRONTIER, 38), row("b", "p", FAST, 38), row("c", "p", FAST, 38)];
    let priced = [
        light[0].clone().list_price_micro_usd(2_000_000, 12_000_000),
        light[1].clone().list_price_micro_usd(1_500_000, 7_500_000),
        light[2].clone().list_price_micro_usd(250_000, 1_500_000),
    ];
    let tiers = classify_model_tiers(&priced);
    assert_eq!(rungs(&tiers, "a"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Medium], "{tiers:?}");
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Easy], "{tiers:?}");

    let two = [row("a", "p", FRONTIER, 1), row("b", "p", BALANCED, 1), row("c", "p", FAST, 1)];
    let tiers = classify_model_tiers(&two);
    assert!(rungs(&tiers, "a").is_empty(), "two implementers serve: the top plans and verifies: {tiers:?}");
    assert_eq!(rungs(&tiers, "b"), vec![ImplRung::Hard], "{tiers:?}");
    assert_eq!(rungs(&tiers, "c"), vec![ImplRung::Easy, ImplRung::Medium], "{tiers:?}");

    let alone = [row("a", "p", FRONTIER, 1)];
    assert!(rungs(&classify_model_tiers(&alone), "a").is_empty(), "a top model with no implementer below it stays the top");
}

/// t-46882: an older release names the newer release of its line that stands
/// in its place — what the window resumes a session on instead of it — and
/// nothing else names one: not the release that stands, not a model of
/// another line, and not a twin of the same release (`acme-house[blue]`
/// beside `[green]`, two models a person configured: neither is older, and
/// moving one would move the person's choice).
#[test]
fn a_superseded_release_names_the_newer_release_of_its_line() {
    let models = [
        row("a-5-1", "p", FRONTIER, 51),
        row("a-5", "p", FRONTIER, 50),
        row("b-5", "p", BALANCED, 50),
        row("acme-house[blue]", "p", FAST, 50),
        row("acme-house[green]", "p", FAST, 50),
    ];
    let tiers = classify_model_tiers(&models);
    assert_eq!(placed(&tiers, "a-5").band, ModelBand::Superseded, "{tiers:?}");
    assert_eq!(placed(&tiers, "a-5").successor.as_deref(), Some("a-5-1"), "{tiers:?}");
    for current in ["a-5-1", "b-5"] {
        assert_eq!(placed(&tiers, current).successor, None, "{current}: {tiers:?}");
    }
    let twins: Vec<&ModelTierAssignment> =
        tiers.iter().filter(|entry| entry.id.starts_with("acme-house")).collect();
    assert!(twins.iter().any(|twin| twin.band == ModelBand::Superseded), "one twin folds: {tiers:?}");
    assert!(twins.iter().all(|twin| twin.successor.is_none()), "a twin is no older release: {tiers:?}");
}

/// A twin folded into its line's place takes no price away from the models
/// that stand: Google's unpriced `-tiered` twin of its cheapest model left
/// every list price out of the order, and the order the models were listed
/// in put that cheapest model first (t-165465). The priced twin stands for
/// its line whichever of the two its provider lists first (t-166598).
#[test]
fn an_unpriced_twin_folded_away_takes_no_price_from_the_models_that_stand() {
    let priced = row("acme-house[blue]", "p", BALANCED, 1).list_price_micro_usd(1_000_000, 5_000_000);
    let unpriced = row("acme-house[green]", "p", BALANCED, 1);
    for twins in [[priced.clone(), unpriced.clone()], [unpriced, priced]] {
        let models: Vec<ModelDescriptor> = twins
            .into_iter()
            .chain([
                row("b", "p", BALANCED, 1).list_price_micro_usd(3_000_000, 15_000_000),
                row("c", "p", BALANCED, 1).list_price_micro_usd(4_000_000, 20_000_000),
            ])
            .collect();
        let tiers = classify_model_tiers(&models);
        assert_eq!(placed(&tiers, "acme-house[green]").band, ModelBand::Superseded, "the unpriced twin folds: {tiers:?}");
        let rank = |id: &str| placed(&tiers, id).rank;
        assert!(rank("c") < rank("b") && rank("b") < rank("acme-house[blue]"), "by list price: {tiers:?}");
    }
}

/// A list price chooses between twins and nothing else: two lines of one
/// class, alike in release, window and effort ceiling, one of them priced,
/// stand in the order their provider lists them — the price is no fact of
/// a class that has a model without one (t-166893). With a deep class the
/// one listed first takes the top band; without one, the second band and
/// the first rank.
#[test]
fn a_price_on_one_line_moves_no_line_alike_in_every_fact() {
    let unpriced = |class| row("acme-north", "p", class, 1);
    let priced = |class| row("acme-south", "p", class, 1).list_price_micro_usd(3_000_000, 15_000_000);
    for (class, band) in [(FRONTIER, ModelBand::Top), (BALANCED, ModelBand::Second)] {
        for listed in [[unpriced(class), priced(class)], [priced(class), unpriced(class)]] {
            let tiers = classify_model_tiers(&listed);
            let first = placed(&tiers, listed[0].id());
            assert_eq!((first.rank, first.band), (1, band), "{} is listed first: {tiers:?}", listed[0].id());
        }
    }
}
