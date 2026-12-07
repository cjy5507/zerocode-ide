//! Phase 1 performance and memory plateau measurements for `zerocode_core::bots`.
//!
//! `cargo bench -p zerocode-core --bench bots_core`

use std::hint::black_box;
use std::time::Instant;

use zerocode_core::bots::{
    ChannelMessage, ChannelMessageKind, ChannelRing, HOT_RING_CAP, MAX_ACTIVE_ROUTINES,
    MIN_INTERVAL_MS, MemoryDocument, RelayDecision, RelayGuardState, ResourceKey,
    ResourceLockTable, RoleDocument, RoutineScheduler, RoutineSpec, TurnContextCursor, TurnHand,
    compile_turn_context,
};

#[cfg(unix)]
fn resident_kib() -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(not(unix))]
fn resident_kib() -> Option<u64> {
    None
}

fn format_rss(kib: Option<u64>) -> String {
    match kib {
        Some(value) => format!("{value} KiB"),
        None => "n/a".to_string(),
    }
}

fn bench_compile_turn_context() {
    let role = RoleDocument::parse(
        "# ZeroCode Architect Bot\n\
         - Enforce snake_case wire names across all crates.\n\
         - Keep roles anchored across upstream context compactions.\n\
         - Never skip verification gates before reporting completion.",
    )
    .expect("valid role");

    let mut memory = MemoryDocument::default();
    for idx in 0..8 {
        memory.confirmed_facts.push(format!(
            "Confirmed architecture invariant #{idx}: wire-first."
        ));
        memory.active_decisions.push(format!(
            "Decision #{idx}: reuse launch_budget and atomic_file."
        ));
    }
    memory
        .open_threads
        .push("Track Phase 1 pure core verification gates.".to_string());

    let mut cursor = TurnContextCursor::default();
    let cold = compile_turn_context(&role, &memory, &mut cursor, false);
    assert!(cold.dynamic_memory_delta.is_some());

    let warm_iters: u128 = 50_000;
    let start_warm = Instant::now();
    for _ in 0..warm_iters {
        let out = compile_turn_context(
            black_box(&role),
            black_box(&memory),
            black_box(&mut cursor),
            false,
        );
        black_box(out);
    }
    let warm_ns_per_op = start_warm.elapsed().as_nanos() / warm_iters;

    let reanchor_iters: u128 = 10_000;
    let start_reanchor = Instant::now();
    for _ in 0..reanchor_iters {
        let out = compile_turn_context(
            black_box(&role),
            black_box(&memory),
            black_box(&mut cursor),
            true,
        );
        black_box(out);
    }
    let reanchor_ns_per_op = start_reanchor.elapsed().as_nanos() / reanchor_iters;

    println!(
        "[bench 1] compile_turn_context: warm={warm_ns_per_op} ns/op, reanchor={reanchor_ns_per_op} ns/op"
    );
    assert!(
        warm_ns_per_op < 5_000,
        "warm compile_turn_context exceeded 5,000 ns budget: {warm_ns_per_op} ns/op"
    );
}

fn bench_channel_ring_memory() {
    let mut ring = ChannelRing::default();
    let baseline = resident_kib();
    println!(
        "[bench 2] ChannelRing baseline RSS={}",
        format_rss(baseline)
    );

    let mut seq = 0_u64;
    for batch in 1..=4_u64 {
        let target = batch * 50_000;
        while seq < target {
            ring.push(ChannelMessage {
                seq,
                channel_id: "ch-bench".to_string(),
                sender_id: "bot-01".to_string(),
                kind: ChannelMessageKind::Bot,
                text: format!("Streaming update payload sequence {seq} with steady allocation."),
                reply_to_seq: None,
                created_at_ms: 1_700_000_000_000 + i64::try_from(seq).expect("seq fits i64"),
            });
            seq += 1;
        }
        assert_eq!(ring.len(), HOT_RING_CAP);
        println!(
            "  step={batch} fed={target} len={} dropped={} RSS={}",
            ring.len(),
            ring.dropped_count(),
            format_rss(resident_kib())
        );
    }
    assert_eq!(ring.len(), HOT_RING_CAP);
    assert_eq!(
        ring.dropped_count(),
        200_000 - u64::try_from(HOT_RING_CAP).expect("cap fits u64")
    );
}

fn bench_relay_and_locks() {
    let mut guard = RelayGuardState::default();
    let mut locks = ResourceLockTable::default();
    let key = ResourceKey::BrowserProfile("profile-a1".to_string());
    let cycles: u128 = 100_000;
    let start = Instant::now();

    for i in 0..cycles {
        let now_ms = i64::try_from(i * 1_000).expect("now fits i64");
        guard
            .renew_by_person(TurnHand::Person, now_ms, 60_000)
            .expect("person renew");
        let d1 = guard.request_peer_reply("bot-a", TurnHand::Bot, "step 1", now_ms + 10);
        assert!(matches!(d1, RelayDecision::Allow { reply_index: 1, .. }));
        let d2 = guard.request_peer_reply("bot-b", TurnHand::Bot, "step 2", now_ms + 20);
        assert!(matches!(
            d2,
            RelayDecision::Allow {
                reply_index: 2,
                is_winding_down: true,
                ..
            }
        ));

        locks
            .acquire(key.clone(), "bot-a", now_ms, 10_000)
            .expect("acquire");
        locks.release(&key, "bot-a").expect("release");
    }

    let ns_per_cycle = start.elapsed().as_nanos() / cycles;
    assert_eq!(locks.len(), 0);
    println!(
        "[bench 3] relay+locks ({cycles} cycles): {ns_per_cycle} ns/cycle, locks_remaining={}, RSS={}",
        locks.len(),
        format_rss(resident_kib())
    );
}

fn bench_routine_sweep() {
    let mut sched = RoutineScheduler::default();
    for idx in 0..MAX_ACTIVE_ROUTINES {
        sched
            .register(
                RoutineSpec {
                    id: format!("routine-{idx:02}"),
                    bot_id: format!("bot-{idx:02}"),
                    channel_id: "ch-ops".to_string(),
                    prompt: "Check build health.".to_string(),
                    interval_ms: MIN_INTERVAL_MS,
                    enabled: true,
                },
                0,
            )
            .expect("register routine");
    }

    let iters: u128 = 50_000;
    let mut now_ms = MIN_INTERVAL_MS;
    let start = Instant::now();
    for _ in 0..iters {
        let fired = sched.sweep(black_box(now_ms));
        black_box(fired);
        now_ms += MIN_INTERVAL_MS;
    }
    let ns_per_sweep = start.elapsed().as_nanos() / iters;
    println!("[bench 4] RoutineScheduler sweep (20 active routines): {ns_per_sweep} ns/sweep");
    assert!(
        ns_per_sweep < 20_000,
        "20-routine sweep exceeded 20,000 ns budget: {ns_per_sweep} ns/sweep"
    );
}

fn main() {
    bench_compile_turn_context();
    bench_channel_ring_memory();
    bench_relay_and_locks();
    bench_routine_sweep();
}
