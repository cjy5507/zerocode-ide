# Reflex contract cases

`manifest.json` names the plan and wire cases. Every `.json` file here is
written in the canonical form below and ends with one newline, so a plan
case's wire is the file's own bytes inside `{"expected":…,"plan":` and `}`:
Rust and Swift both feed those bytes to their real decoders and compare
their re-encoding and hash against them. `lease_cases.json` holds one
base frame and one base lease; each case replaces some of their top-level
fields and names the input, the host time and the expected verdict. Rust and
Swift feed every case to their real `permits` and `observe` methods; the
tests hold no second copy of the rules. Plan parity and lease parity are
separate claims: the plan cases say nothing about leases, and the lease cases
say nothing about plans. `observation_cases.json` does the same for what a
perception kernel answers (below). `limits.json` is the reflex table exactly
as `limits_wire` sends it to the helper (plus the newline).
`capability.json` is the capability table itself and `run_policy_cases.json`
the run policy's cases (both below).

## Version 2: a colour detector carries its spec

A colour detector carries its `color` spec (`game_state::ColorSpec`, R5's
`fixtures/game-state`) inside the plan, so the plan hash covers what the
kernel reads. A colour detector without one, or with a spec
`game_state::validate_color` refuses, is `perception`; a colour detector's
structure is its spec's layout, so its `patches` is 1 and its `scale` 1/1
(`unsupported` otherwise). These checks come after the detector's own ROI and
work checks, so every version-1 case keeps its verdict: the 32 cases were
re-hashed under version 2 with a valid spec on each colour detector, and
`bad_version` is now the version-1 document. `future_version`,
`color_missing`, `color_spec_refused`, `color_patches`, `color_scale` and
`valid_cells` are the cases version 2 adds. A version-1 plan is refused,
never read as a colour detector with nothing to read its ROI with.

## The samples one tick reads (t-189675)

One tick reads every detector out of one sample budget, so the plan's
detectors are held to it together: the sum of the samples
`game_state::validate_color` answers for each — its layout's and one per
anchor — is at most the perception table's `max_tick_samples`. The limit
itself is allowed; one more, or a sum that overflows, is `budget`. It is read
right after each detector's spec, before its pick. `samples_under_limit`,
`samples_at_limit` and `samples_over_limit` are one plan, a board of cells and
a field of blobs, whose field names no anchor, one and two: each detector
alone is inside `max_detector_samples`, and only the sum tells the three
apart. The helper's kernel reads all three in
`testAPlanAtTheTicksSampleLimitReadsEveryDetector`. A tick's time,
`max_tick_ns`, is no part of this: the kernel still holds each reading to it.

## A detector's pick (t-10223 R8)

A colour detector may carry `pick`: which blob its target follows when it
follows none. `first` is the kernel's first blob — most samples, then top to
bottom, then left to right — the rule before the word existed; `nearest` the
blob nearest the point of the target the run's last fire sent the hand to, in
frame pixels (before the first fire there is no such point, and it picks as
`first` does); `largest` the blob whose hitbox has the most area; `newest` and
`oldest` the highest and the lowest track number (numbers only grow, so a blob
seen later has a higher one). A tie goes to the lower track number. A blob is
picked only when the target follows none: while its track lives the target
keeps it, so a newer blob never pulls it away from a press on its way.

`first` is never written, so a plan without a pick keeps the bytes and the hash
it had and the version stays 2: `pick_omitted`, and `valid_bench_plan` — the
plan `tools/computer-bench/fixture_reflex.py` writes for the R4 bench on its
tests' display, hashed by the v1.1.28 core. A wire that writes `"pick":"first"`
is another spelling of `pick_omitted` under its digest, and both decoders
refuse it as `wire` (`pick_first_written`). `pick_nearest`, `pick_largest`,
`pick_newest` and `pick_oldest` are `ok`, each under its own digest; a word
the contract does not know is `wire` (`pick_unknown_word`); and a pick other
than `first` on a cells layout, which has no blobs to pick among, is
`unsupported` (`pick_cells`), checked after the detector's spec.

`pick_cases.json` holds scenes for the helper's kernel: a colour spec, the
frame's extent, and cases of frames — blobs drawn in the spec's first class on
its ground (`border` draws an outline that wide and leaves its inside ground)
and the hand's point when the run has one — each naming, for every word, which
drawn blob the target follows on each frame (`null`: none). Every case names
every word: Rust holds them to `Pick::ALL`, and Swift reads each case through
its kernel (`PerceptionSession`), as `reflex-probe --self-test --fixtures`
does in an optimized build. A receipt names its leaf's detector's `pick` and
the `trackId` the leaf was decided on, beside every key it had.

## Keys, buttons, modifiers and drags (t-10384 R10)

An action may carry, beside its id, kind and target, what it presses: `key`
(a `key` action's key, which it must name), `modifiers` (held with a key, a
click or a drag), `button` (a click's, `left` or `right`) and `from` and `to`
(a `drag`'s two ends, which it must name both of). Each is left out at its
default — no key, no modifiers, the left button, no ends — so every plan
written before them keeps its bytes and its hash, and the version stays 2. A
default written out is another spelling of the plan under its digest, and
both decoders refuse it as `wire`: `"button":"left"` (`click_left_written`),
`"modifiers":[]` (`key_no_modifiers_written`). `modifiers` is a set, written
in byte order with each word once; any other order or a word twice is `wire`
(`key_modifiers_unsorted`, `key_modifier_twice`).

A key, a click and a drag act on their target — a detector, as a move does
(`key_on_a_macro` is `reference`): a key goes while the target that decided it
still shows, as a press does. What each kind may carry is checked before the
target is looked up, so a field on the wrong kind is `unsupported` whatever it
names: a key without its key (`unsupported_action`, `key_without_name`), a
button on a key (`key_with_button`) or a drag (`drag_right_button`, a drag
presses the left button), a key on a click (`click_with_key`) or a macro
(`macro_with_key_name`), modifiers on a move (`move_with_modifiers`), ends on
a click (`click_with_from`), a drag with one end (`drag_without_to`).

`keys.json` is the one table of the words a key action may use: its `keys`,
its `modifiers` and the chords it `refused`. Like the capability table it is
not a copy of one: the window compiles the file in (`reflex::keys_wire`),
sends its bytes with every start, and the helper decodes the same bytes
(`ReflexContract.decodeKeys`) and validates with them; a helper with no table
presses no key. A key or a modifier outside the table is `unsupported`
(`key_unknown_name`, `key_unknown_modifier`). A chord is refused — `chord` —
when its key is a refused row's and it holds at least that row's modifiers:
`cmd+q` (`key_refused_chord`), `cmd+shift+w` under the `cmd+w` row
(`key_refused_wider_chord`), `f11` under a row that names no modifier
(`key_refused_bare`). The rows are the chords that close, hide or move an app
or a window, or take the keyboard to another app — and the person's own stop
chord. The helper posts a key only to the process the run's scope resolved to
when it started, never to the desktop; every key names a code the helper's
own key table has, or the start is refused.

A drag's `from` and `to` are points relative to its target's hitbox, in
permille of its width and height: `{"x":0,"y":0}` its top-left corner,
`{"x":1000,"y":1000}` its bottom-right, `{"x":500,"y":500}` its middle. Each
lies at most `max_drag_reach_permille` (a number of the reflex table) beyond
the hitbox on each side (`drag_beyond_reach` is `budget`). The hand glides to
`from`, presses, drags to `to` at the table's pointer tick and lets go: one
leaf, whose lease carries the glide, the press, the drag and the release, so
the table must fit two of the longest glides and a press and its release
inside one lease's children. A key is one leaf too, and every key counts in
the plan's action budget (`key_over_budget`).

`lease_cases.json` adds the three inputs these leaves post: `key_press`,
`right_click` and `button_drag`, each permitted only by a lease that allows
it.

## Identifiers (t-9205)

Every id a plan carries — a detector, a rule, a macro, an action — and a
run's own id is 1 to `MAX_IDENTIFIER_BYTES` (64) bytes of `[A-Za-z0-9_-]`.
`id_at_limit` (a 64-byte rule id, `ok`) and `id_over_limit` (65 bytes, `id`)
pin the bound on both sides.

## Capability table (t-9205)

`capability.json` is the one table of what each surface may claim — not a
copy of one: the window compiles the file in (`reflex::capability_wire`),
sends its bytes with every start, and the helper decodes the same bytes
(`ReflexContract.decodeCapabilities`). Each surface has two columns:
`live_reflex` (a reflex run) and `instant_pointer` (`--instant` on the
helper's own verbs), because running plans does not teach the verbs an
instant pointer. The table names the plan `contract` and the `run_policy`
version it was written against; a table of another version claims nothing on
either side, so a helper built for another contract is unsupported.

The macOS desktop alone claims `live_reflex` — the one surface with the live
frames a run reads — and no surface claims `instant_pointer`. A claim is not
a run: the window still asks the helper whether its kernel is installed and
which contract and run policy it reads (`supported`), and the person's
`computer_live_reflex` setting, off until they turn it on (`enabled`).

## Run policy (t-9205)

A start carries a run policy beside the plan — `{"renew":…,"run_ns":…,
"version":1}`, canonical — and the plan and its hash stay what they are.
`run_ns` is at least one nanosecond and at most the table's `max_run_ns`,
counted from the moment the helper first accepts the start: one deadline
that no renewal, pause or answer lengthens. Without `renew` a rule's
`max_fires` is its total for the run, the plan's own meaning. With it a rule
whose `max_fires` are spent gets exactly those back — armed or not, its last
fire, the last frame read, a leaf in flight, the tracks, the epochs, the
evidence taken back, the leases issued, the operator's session count and a
release left unconfirmed all stand. The version is read before anything
else: an absent version or another integer is `version`, a version that is
not an integer is `wire`; then every field must be known and present
(`wire`), and the length inside the table (`budget`).
`run_policy_cases.json` pins this for both decoders; a helper that does not
say `runPolicy: 1` in its handshake is never sent a start.

## Canonical wire

The wire is compact UTF-8 JSON with every object's keys in byte order at
every depth; arrays keep their order and numbers are integers written
exactly. `plan_hash` is the SHA-256 of the same form with the `plan_hash`
value set to the empty string (the key stays). The form does not depend on
how a JSON library keeps its maps: Cargo turns serde_json's `preserve_order`
on for every crate in a build that includes one asking for it (the shell,
hookd), shipped app included, so Rust sorts the keys itself. A wire whose keys are out of order at any depth is refused, never
normalized and run (`wire_unsorted_top_level`, `wire_unsorted_nested`), and so
is a wire that is not the typed plan's own: a field written out at the default
the typed plan leaves out (`pick_first_written`).

## Action lease

`permits` is true only when all of these hold:

- the frame and the lease name the same nonempty run, and the lease allows
  the input;
- the frame is ready and has a positive pixel width and height;
- the frame's capture time is known, and the time it was in hand — its
  capture time, or its delivery time when that came first
  (`observed_host_ns`) — is no later than now and at most
  `max_frame_age_ns` old; the delivery time never stands in for an unknown
  capture time. ScreenCaptureKit stamps a frame with the time the display
  shows it, which can run ahead of the frame's delivery (t-10127):
  `capture_ahead_of_its_delivery` and `capture_far_ahead_of_its_delivery`
  are such frames, read after their delivery; `future_capture` has no
  delivery time and `delivered_after_now` was not yet delivered, so both are
  refused; `age_counts_from_a_capture_before_its_delivery` keeps the age of
  a frame delivered late counting from its capture;
- the lease was issued no later than now, ends after it was issued, lasts at
  most `max_lease_ns`, and its target proof ends no later than the lease;
- the target id is nonempty and the target ROI has a positive width and
  height;
- the owner, stream, geometry, plan and clock epochs of the frame and the
  lease are equal;
- the frame's capture sequence is greater than `source_capture_seq`, so the
  capture that issued the lease never satisfies it, while any newer capture
  does, whether or not its repaint sequence changed;
- now is strictly before the lease end and the target proof end;
- a child slot remains (`used_children < max_children`) and `max_children`
  is at most `max_expanded_actions`.

Age and length limits are inclusive; end times are exclusive.

## Frame cursor

A cursor belongs to exactly one run: a frame from another run is refused, so
a new run needs a new cursor. It observes only ready frames with a nonempty
run id, positive pixel extent, a known capture time and a positive capture
sequence. Within a stream epoch the capture sequence advances and the repaint
sequence does not decrease. A later stream epoch starts a new sequence; an
older one is refused. A refused frame leaves the cursor unchanged. The cursor
has no clock and grants no input: the lease checks capture age and expiry at
action time.

## Macros

Every declared macro, including one no rule uses, must resolve each macro
reference to a macro, be acyclic, have at most `max_macro_depth` nested macro
calls on any path below it and expand to at most `max_expanded_actions`
actions. Unused valid macros are allowed. Rule roots additionally multiply
by `max_fires` in the total executable action budget.

## Observations

What a kernel answers for one detector on one frame is data, never
permission. `admissible` is true only when all of these hold:

- it names the detector, and exactly the frame the runtime handed over —
  run, stream, capture, repaint, geometry, plan and owner epochs, clock and
  capture time (the runtime observes only frames its cursor accepted, so the
  capture time is known);
- known and unknown exclude each other: a value exactly when no reason is
  given, and a known value is never negative (0 means nothing is there);
- the detector's ROI has a place in the frame (`game_state::frame_roi`, the
  one placement). Without one only an unknown answer with no target and no
  cells is honest; with one, the observation's scale is that placement's;
- a target only on a known nonzero value, with a nonzero track, a non-empty
  pixel hitbox inside the placed ROI and the aim point inside the hitbox;
- cells only for a cells layout, one per cell, each a class of the palette or
  0 with a reason — never both — and a share of at most 1000 permille;
- no more samples than the tick allowed.

`aim` carries the point forward by the velocity (pixels a second, integer
division toward zero) from the capture time to the asked time — a capture
stamped after the asked time carries nothing, neither forward nor back
(`a_capture_ahead_of_the_aim_carries_nothing`,
`a_capture_far_ahead_carries_nothing`) — and answers it only while the time
does not run past the frame-age limit, no carry overflows, and the square of
the uncertainty around the point stays inside the hitbox carried the same
way. A lease's time proof is the runtime's: never later than the time the
frame was in hand plus `max_frame_age_ns`.
