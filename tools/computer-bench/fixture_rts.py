"""Seeded RTS input bench. Stimuli and receipts belong to the fixture, not the hand.

The existing reflex Desk supplies the authenticated helper, idle/stop checks,
supervision and cleanup. This module supplies only its round, plan and oracle.
"""
import argparse
import bisect
import collections
import json
import math
import pathlib
import random
import sys

import fixture_reflex as reflex
import fixture_support
import tally

HERE = pathlib.Path(__file__).resolve().parent
SCENARIO = tally.RTS_SCENARIO
SECOND = 1_000_000_000
MINUTE = 60 * SECOND


def schedule(seed, values, stress=False):
    draw = random.Random(seed)
    supply, inputs = values['rts_supply'], values['rts_inputs']
    run_length = values['reflex_round']['run_s'] * 1000
    length = run_length + values['reflex_safety']['prep_s'] * 1000
    lead = values['reflex_round']['lead_ms']
    rates = supply['steps_apm'] if stress else [supply['apm']]
    # A normal round has stimuli left after an automatic plan's preparation.
    # Stress fits all supply steps inside one hand's minute.
    span = ((run_length if stress else length) - lead) / len(rates)
    steps = [{'apm': rate, 'startMs': lead + n * span, 'endMs': lead + (n + 1) * span}
             for n, rate in enumerate(rates)]
    box = reflex.field(values)
    size, edge = supply['target_pt'], supply['edge_pt']
    targets = []
    for index, step in enumerate(steps):
        at, order = step['startMs'], []
        while at < step['endMs']:
            if not order:
                order = list(inputs)
                draw.shuffle(order)
            kind = order.pop()
            wanted = inputs[kind]
            names = (['drag'] if kind == 'group' else []) + [wanted['input']]
            duration = len(names) * 60_000 / step['apm']
            if at + duration > step['endMs']:
                break
            identity = f't{len(targets) + 1}'
            targets.append({'id': identity, 'kind': kind, 'step': index,
                            'appearMs': at, 'expireMs': at + duration - supply['gap_ms'],
                            'x': draw.randint(box['x'] + edge, box['x'] + box['width'] - edge - size),
                            'y': draw.randint(box['y'] + edge, box['y'] + box['height'] - edge - size),
                            'width': size, 'height': size,
                            'actions': [{'id': f'{identity}:{name}', 'input': name} for name in names]})
            at += duration
    return {'seed': seed, 'lengthMs': length, 'stress': stress, 'steps': steps, 'targets': targets}


def plan(geometry, values, bundle, contract_version, rules=None, table_limits=None, pointer_ms=None):
    display, window = geometry['display'], geometry['window']
    inputs, chosen = values['rts_inputs'], values['reflex_plan']
    x, y = window['x'] - int(display['x']), window['y'] - int(display['y'])
    hud, edge = values['reflex_hud_pt'], values['reflex_target']['edge_pt']
    roi = {'space': 'pixel', 'x': x + edge, 'y': y + hud + edge,
           'width': window['width'] - edge * 2, 'height': window['height'] - hud - edge * 2}
    detectors, macros = [], []
    for number, (kind, wanted) in enumerate(inputs.items(), start=1):
        detectors.append({'id': kind, 'kind': 'color', 'patches': 1, 'roi': roi,
                          'scale': {'numerator': 1, 'denominator': 1},
                          'color': {'space': 'srgb', 'reference_width': int(display['width']),
                                    'reference_height': int(display['height']), 'confirm': chosen['confirm'],
                                    'classes': [row['colour'] for row in inputs.values()],
                                    'ground': values['reflex_palette']['ground'],
                                    'layout': {'kind': 'blobs', 'class': number, 'gate': chosen['gate_pt'],
                                               'max_blobs': chosen['max_blobs'], 'min_samples': chosen['min_samples'],
                                               'step': chosen['step_pt']}}})
        actions = []
        if kind == 'group':
            actions.append({'id': f'drag_{kind}', 'kind': 'drag', 'target': kind,
                            'from': values['rts_plan']['drag_from'], 'to': values['rts_plan']['drag_to']})
        action = {'id': f'press_{kind}', 'target': kind}
        if 'key' in wanted:
            action.update(kind='key', key=wanted['key'])
        else:
            action.update(kind='click')
            if wanted['button'] != 'left':
                action['button'] = wanted['button']
        if wanted['modifiers']:
            action['modifiers'] = wanted['modifiers']
        actions.append(action)
        macros.append({'id': f'act_{kind}', 'repeat': 1, 'actions': actions})
    quota = (table_limits or reflex.limits())['max_expanded_actions'] // sum(len(m['actions']) for m in macros)
    rules = [{'id': f'see_{kind}', 'detector': kind, 'macro_id': f'act_{kind}',
              'predicate': {'op': 'eq', 'value': 1}, 'max_fires': quota, 'cooldown_ms': 0, 'priority': 0}
             for kind in inputs]
    return {'version': contract_version, 'plan_hash': '', 'scope': {'surface': 'macos_desktop', 'target': bundle},
            'detectors': detectors, 'rules': rules, 'macros': macros,
            'pointer': {'curve': 'cosine', 'duration_ms': reflex.glide(pointer_ms, values['rts_plan']['pointer_ms']),
                        'instant': False}}


def the_round(owner, seed, values, table_limits, stress=False):
    return {'owner': owner, 'seed': seed, 'canvas': values['reflex_canvas_pt'], 'hud': values['reflex_hud_pt'],
            'ground': values['reflex_palette']['ground'], 'inputs': values['rts_inputs'],
            'drawing': values['rts_supply'], 'framesPerSecond': table_limits['frames_per_second'],
            'schedule': schedule(seed, values, stress)}


def goal(values):
    return values['rts_goal'].format(hud=values['reflex_hud_pt'])


def verify_round(record, values, table_limits):
    run, ready, fixture = record['run'], record['ready'], record['fixture']
    request, drawn = record['request'], record['schedule']
    seed, owner, pid = run['seed'], run['owner'], run['fixturePid']
    helper = record['geometry']['helperPid']
    if (type(seed) is not int or not isinstance(owner, str) or not owner or type(drawn['stress']) is not bool
            or not reflex.is_count(pid) or not reflex.is_count(helper) or min(pid, helper) == 0 or pid == helper
            or record['round'] != the_round(owner, seed, values, table_limits, drawn['stress'])
            or record['round']['schedule'] != drawn
            or any(row['owner'] != owner or type(row['pid']) is not int or row['pid'] != pid
                   or type(row['seed']) is not int or row['seed'] != seed for row in (ready, fixture))
            or not record['start']['t0Ns'] == fixture['t0Ns'] == run['t0Ns']
            or not run['readyNs'] == ready['readyNs'] <= run['t0Ns']
            or not isinstance(request['bundle'], str) or not request['bundle'] or ready['bundleId'] != request['bundle']
            or ready['pointerInside'] is not True or ready['active'] is not False
            or any(type(ready[key]) is not int or ready[key] for key in ('events', 'hits', 'misses'))):
        return ['identity']
    return []


def verify_driver(record, table_limits, errors):
    """Keep preparation and replan gaps on the clock. Only calls to a
    standing hand can bound its input. A stop from the runner is never a replan."""
    run, started, ended = record['run'], record['started'], record['ended']
    start, deadline = reflex.acting(record)
    clocks = (run['readyNs'], run['t0Ns'], started['requestNs'], start, started['answeredNs'],
              ended['endedNs'], run['verdictNs'])
    if (not all(reflex.is_count(t) and t > 0 for t in (*clocks, deadline)) or tuple(sorted(clocks)) != clocks
            or ended['endedNs'] >= run['verdictNs'] or not 0 < deadline - start <= table_limits['max_run_ns']
            or deadline - start != record['request']['seconds'] * SECOND):
        raise ValueError('invalid chronology')
    if reflex.driver_interrupted(record) or ended.get('restored', True) is not True:
        errors.add('interrupted')
    pilot = reflex.account(record)
    if pilot is not None:
        reason = pilot['ended']['reason']
        if reason in ('paused', reflex.ESCALATED):
            errors.add('incomplete')
        elif reason != 'deadline':
            errors.add('interrupted')
    runs = reflex.trace_runs(record)
    statuses = {row['runId']: row['status'] for row in runs}
    if (not isinstance(started['planHash'], str) or not started['planHash']
            or any(status['runId'] != name for name, status in statuses.items())):
        errors.add('identity')
    answer = started.get('answer')
    if answer is not None and (answer['runId'] != started['runId'] or answer['planHash'] != started['planHash']
                               or answer.get('autopilot') != (pilot or {}).get('id')
                               or answer.get('deadlineNs', deadline) != deadline
                               or answer.get('runNs', deadline - start) != deadline - start
                               or answer.get('state') != 'running' or answer.get('reason') is not None
                               or answer.get('othersHeard', 0) != 0 or answer.get('monitor', 'hearing') != 'hearing'):
        errors.add('start')
    periods = {}
    current, previous = None, started['requestNs']
    for call in record['calls']:
        name, asked, answered = call['run'], call['askedNs'], call['answeredNs']
        if (call.get('refused') is not None or not reflex.is_count(asked) or not reflex.is_count(answered)
                or not previous <= asked <= answered <= ended['endedNs'] or name not in statuses):
            errors.add('calls')
            continue
        previous = answered
        if call['method'] == 'reflexStart' and current is None and name not in periods:
            until = call['deadlineNs']
            if (not reflex.is_count(until) or until <= asked or until != statuses[name]['deadlineNs']
                    or not periods and (not asked <= start <= answered <= started['answeredNs'] or until != deadline)):
                errors.add('calls')
                continue
            periods[name] = (asked if periods else start, min(until, ended['endedNs']))
            current = name
        elif call['method'] == 'reflexStop' and name == current and pilot is not None:
            begin, until = periods[name]
            periods[name] = (begin, min(until, answered))
            current = None
        else:
            errors.add('calls')
    if not periods or list(periods) != list(statuses):
        errors.add('calls')
        return {}
    if current is not None and statuses[current]['reason'] != 'deadline':
        errors.add('interrupted')
    for name, (begin, until) in periods.items():
        if until <= begin or (statuses[name]['reason'] == 'deadline' and until < statuses[name]['deadlineNs']):
            errors.add('time')
    if statuses[started['runId']]['planHash'] != started['planHash']:
        errors.add('start')
    verify_samples(record, periods, statuses, errors)
    return periods


def verify_samples(record, periods, statuses, errors):
    last, issued, stopped = record['started']['acceptedNs'], {}, set()
    for row in record['statuses']:
        sample, at = row['status'], row['ns']
        name = sample['runId']
        final = statuses.get(name)
        if (not final or row.get('run', name) != name or sample['planHash'] != final['planHash']
                or sample['deadlineNs'] != final['deadlineNs'] or not reflex.is_count(at)
                or not last <= at <= record['ended']['endedNs'] or at < periods[name][0]
                or not reflex.is_count(sample['receiptsIssued'])
                or not issued.get(name, 0) <= sample['receiptsIssued'] <= final['receiptsIssued']
                or sample['monitor'] != 'hearing' or not reflex.is_count(sample['othersHeard']) or sample['othersHeard']
                or sample['state'] == 'running' and name in stopped
                or sample['reason'] == 'deadline' and at < final['deadlineNs']
                or (sample['state'], sample['reason']) not in (('running', None), ('stopped', final['reason']))):
            errors.add('interrupted')
            break
        if sample['state'] == 'stopped':
            stopped.add(name)
        last, issued[name] = at, sample['receiptsIssued']
    if not record['statuses']:
        errors.add('status')


def receipt_events(record, periods):
    """One leaf can post several events, or none. A receipt's completion
    can follow cancellation, but cannot follow the driver's final collect."""
    previous, posted = {}, 0
    for row in record['receipts']:
        name, at = row.get('run'), row.get('endedHostNs')
        if (name not in periods or not reflex.is_count(at) or not reflex.is_count(row.get('events'))
                or not previous.get(name, periods[name][0]) <= at <= record['ended']['endedNs']):
            return None
        previous[name] = at
        posted += row['events']
    return posted


def pilot_numbers(record, errors):
    """Plans name their author. Only decisions the driver applied and the
    decision ledger confirms count toward control. Shadow answers stay separate."""
    asked, request = record['run'].get('autopilot'), record['request']
    pilot = reflex.account(record)
    if pilot is None:
        if asked is not None or 'goal' in request or record['ended'].get('road') == 'autopilot':
            errors.add('model_plan')
        return None
    numbers = reflex.autopilot_numbers(record)
    mode = (asked or {}).get('l1')
    plans = pilot['plans']
    executed = [row for row in reflex.plan_rows(record) if row['outcome'] == reflex.ASKED_OUTCOME]
    runs = reflex.trace_runs(record)
    if (not asked or mode not in ('auto', 'shadow', 'off') or request.get('l1') != mode or pilot.get('current') is not None
            or pilot['l1']['forced'] != mode or request.get('generator') != 'window' or asked['generator'] != 'window'
            or not request.get('goal') or record['ended'].get('road') != 'autopilot'
            or not plans or len(plans) != len(runs) or len(plans) != len(executed)
            or set(numbers['sources']) != {reflex.MODEL}):
        errors.add('model_plan')
    for epoch, (plan, row, run) in enumerate(zip(plans, executed, runs), 1):
        if (plan['epoch'] != epoch or plan['planHash'] != run['status']['planHash']
                or any(row[key] != plan[key] for key in ('run', 'epoch', 'source', 'planHash'))):
            errors.add('model_plan')
    # Each watch counts even coalesced readings. Labels in the ledger have
    # no decision id and cannot substantiate an answer.
    decisions = [row for row in record['decisions'] if 'decision' in row]
    answers = [row for row in decisions if row.get('outcome') == reflex.ASKED_OUTCOME]
    applied = [row for row in answers if row.get('applied') is True]
    stamps = {plan['run']: (plan['epoch'], plan['planHash']) for plan in plans}
    counts = {name: collections.Counter() for name in stamps}
    for row in decisions:
        stamp = row['provenance']
        if (row['mode'] != mode or stamp['forced'] is not True or type(row['applied']) is not bool
                or (row['applied'] and row['outcome'] != reflex.ASKED_OUTCOME) or row['run'] not in stamps
                or stamps[row['run']] != (stamp['epoch'], stamp['planHash'])):
            errors.add('decisions')
        else:
            counts[row['run']][row['road']] += 1
    for run in runs:
        if run['report'].get('decisions', {}) != counts[run['runId']]:
            errors.add('decisions')
    if (not all(reflex.is_count(n) for totals in (pilot['applied'], pilot['roads']) for n in totals.values())
            or any(row['chosen'] not in tally.REFLEX_DECISIONS for row in answers)
            or not numbers['roads_add_up'] or (mode != 'auto' and applied) or (mode == 'off' and decisions)
            or collections.Counter(row['chosen'] for row in applied) != +collections.Counter(pilot['applied'])
            or collections.Counter(row['road'] for row in applied) != +collections.Counter(pilot['roads'])):
        errors.add('decisions')
    numbers.update(generator=request.get('generator'), l1=mode, applied_count=None if 'decisions' in errors else len(applied),
                   shadow_answers=len(answers) if mode == 'shadow' else 0,
                   control_answers=len(answers) if mode == 'auto' else 0)
    return numbers


def frame_history(record, targets, errors):
    """The first frame determines latency. The latest frame at receipt
    determines whether the fixture could still have judged that target."""
    t0, verdict = record['run']['t0Ns'], record['run']['verdictNs']
    shown, times, displayed, previous = {}, [], [], t0
    for seq, frame in enumerate(record['frames'], 1):
        at, names = frame['ns'], frame['shown']
        if (not reflex.is_count(at) or not previous <= at < verdict or not reflex.is_count(frame['seq'])
                or frame['seq'] != seq or not isinstance(names, list) or len(names) > 1):
            errors.add('frames')
            continue
        for name in names:
            if name not in targets or not targets[name][0] <= at < targets[name][1]:
                errors.add('frames')
            else:
                shown.setdefault(name, at)
        times.append(at)
        displayed.append(names)
        previous = at
    return shown, times, displayed


def received(record, values, periods, targets, expected, errors):
    """RtsArena gives a verdict to presses and drag releases only. A hit
    needs a visible, live target and a receipt time inside an acting run."""
    run, ended, fixture = record['run'], record['ended'], record['fixture']
    t0, verdict = run['t0Ns'], run['verdictNs']
    shown, times, displayed = frame_history(record, targets, errors)

    def visible(name, posted, at):
        return (name in shown and shown[name] <= posted <= at < targets[name][1]
                and name in displayed[bisect.bisect_right(times, at) - 1])

    good, held, modifiers = {}, set(), []
    misses = collections.Counter()
    wrong = foreign = duplicate = 0
    first_action, pending, previous = None, None, t0
    for n, event in enumerate(record['events'], 1):
        kind, at, posted = event['kind'], event['rxNs'], event['evNs']
        judged = event.get('judged', {})
        if not reflex.is_count(event['sourcePid']) or event['sourcePid'] != record['geometry']['helperPid']:
            foreign += 1
            continue
        if judged.get('hit') in good:
            duplicate += 1
            continue
        if (not reflex.is_count(event['n']) or event['n'] != n or not reflex.is_count(at) or not reflex.is_count(posted)
                or not t0 <= posted <= at < verdict or at < previous):
            wrong += 1
            continue
        previous = at
        # Bench.end moves the pointer home *after* endedNs. No other event
        # is a restoration and a restoration can never score.
        if kind == 'move' and not judged and ended.get('restored') is True and posted >= ended['endedNs']:
            continue
        if (at >= record['started']['deadlineNs']
                or not any(begin <= posted <= at < until for begin, until in periods.values())):
            wrong += 1
            continue
        if first_action is None and kind in ('down', 'keyDown'):
            first_action = (at - t0) / 1e6
        if kind in ('flags', 'keyDown', 'keyUp'):
            modifiers = event['modifiers']
        if 'miss' in judged:
            misses[judged['miss']] += 1
            wrong += 1
            continue
        if kind in ('move', 'flags', 'drag'):
            if judged or (kind == 'drag' and pending is None):
                wrong += 1
            continue
        if kind not in ('keyDown', 'keyUp', 'down', 'up') or event.get('repeat', False) is not False:
            wrong += 1
            continue
        key = 'keyCode' if kind.startswith('key') else 'button'
        token = (key, event[key])
        down = kind in ('keyDown', 'down')
        if not reflex.is_count(event[key]) or (token in held) == down:
            wrong += 1
            continue
        if down:
            held.add(token)
        else:
            held.remove(token)
            if kind == 'keyUp' or pending is None:
                if judged:
                    wrong += 1
                continue
        if 'pending' in judged:
            name = judged['pending']
            if (kind != 'down' or pending is not None or set(judged) != {'pending'}
                    or not visible(name, posted, at)
                    or event['button'] != 0 or event['modifiers'] != []):
                wrong += 1
            else:
                pending = name
            continue
        identity = judged.get('hit')
        if identity not in expected or set(judged) != {'hit', 'input'}:
            wrong += 1
            continue
        target, action = expected[identity]
        name = target['id']
        wanted = values['rts_inputs'][target['kind']]
        if kind == 'up':
            matches = pending == name and action == 'drag' and event['button'] == 0 and event['modifiers'] == []
            pending = None
        else:
            matches = (action == wanted['input'] and event['modifiers'] == wanted['modifiers']
                       and (kind == 'keyDown' if 'key' in wanted
                            else kind == 'down' and event['button'] == int(wanted['button'] == 'right'))
                       and all(a['id'] in good for a in target['actions'] if a['id'] != identity))
        if not matches or action != judged['input'] or not visible(name, posted, at):
            wrong += 1
            continue
        good[identity] = (at, (at - shown[name]) / 1e6)
    if wrong or foreign or duplicate or held or modifiers or pending or fixture['held'] != []:
        errors.add('input')
    if fixture['becameActive'] is not False:
        errors.add('focus')
    counts = {'frames': len(record['frames']), 'events': len(record['events']), 'hits': len(good)}
    if (not counts['frames'] or fixture['misses'] != dict(misses)
            or any(not reflex.is_count(fixture[key]) or fixture[key] != value for key, value in counts.items())):
        errors.add('fixture')
    counts = {'wrong': wrong, 'foreign': foreign, 'duplicates': duplicate, 'held': fixture['held'],
              'goal_to_first_action_ms': first_action}
    return good, times[-1] if times else t0, counts


def failures(sample, values):
    floor, result = values['rts_floor'], set()
    if sample['oracle'] < values['reflex_floor']['oracle']:
        result.add('oracle')
    if sample['apm'] < floor['apm']:
        result.add('apm')
    median = sample['reaction_ms']['p50']
    if median is None or median > floor['reaction_p50_ms']:
        result.add('reaction')
    return result


def score(record, values, table_limits):
    errors = set(reflex.trace_errors(record))
    errors.update(verify_round(record, values, table_limits))
    periods = verify_driver(record, table_limits, errors)
    autopilot = pilot_numbers(record, errors)
    run, drawn = record['run'], record['schedule']
    t0, start = run['t0Ns'], record['started']['acceptedNs']
    wall_ns = run['verdictNs'] - t0
    deadline = record['started']['deadlineNs']
    end = min(deadline, next(reversed(periods.values()))[1]) if periods else start
    # A draw at appearMs is visible. A draw at expireMs is already blank.
    targets = {t['id']: (t0 + math.ceil(t['appearMs'] * 1e6), t0 + math.ceil(t['expireMs'] * 1e6))
               for t in drawn['targets']}
    expected = {a['id']: (t, a['input']) for t in drawn['targets'] for a in t['actions']}
    good, last_frame, inputs = received(record, values, periods, targets, expected, errors)
    posted = receipt_events(record, periods)
    if posted is None or posted < len(good):
        errors.add('receipts')

    def offered(begin, until):
        return {name for name, (target, _) in expected.items()
                if begin <= targets[target['id']][0] and targets[target['id']][1] <= until}

    def sample(wanted, actions, duration_ns):
        hits = len(wanted & actions)
        return {'offered': len(wanted), 'hits': hits, 'oracle': hits / len(wanted) if wanted else 0,
                'actions': len(actions), 'apm': len(actions) * MINUTE / duration_ns if duration_ns > 0 else 0,
                'reaction_ms': reflex.spread([good[name][1] for name in actions])}

    # The schedule is exogenous. Losing a run early must not remove missed
    # stimuli from the denominator. Preparation remains in the wall rate.
    due, goal_due = offered(start, deadline), offered(t0, deadline)
    whole = sample(due, set(good), wall_ns)
    goal_hits = len(goal_due & good.keys())
    supply_end = t0 + int(drawn['steps'][-1]['endMs'] * 1e6)
    observed_end = min(end, last_frame, supply_end)
    if wall_ns < values['reflex_floor']['wall_s'] * SECOND:
        errors.add('wall')
    if observed_end - t0 < values['reflex_floor']['wall_s'] * SECOND:
        errors.add('incomplete')
    verified, completed = not errors, not errors.difference({'input'})

    def minute(begin):
        # Stress supply ends one minute from the goal even when preparation
        # consumed part of it. Never project a short tail to a full minute.
        until = begin + MINUTE
        observed = max(0, min(until, observed_end) - begin)
        actions = {name for name, (at, _) in good.items() if begin <= at < until}
        result = sample(offered(begin, until), actions, MINUTE)
        full = observed == MINUTE
        result.update(observed_s=observed / SECOND, complete=full,
                      passed=(verified and not failures(result, values)) if full else None)
        if not full:
            result['apm'] = None
        return result

    cold, hot = minute(t0), minute(start)
    per_input = {}
    for name in sorted({name for _, name in expected.values()}):
        named = {identity for identity, (_, input_name) in expected.items() if input_name == name}
        per_input[name] = sample(named & due, named & good.keys(), wall_ns)
    steps = []
    for index, step in enumerate(drawn['steps']):
        wanted = {name for name in due if expected[name][0]['step'] == index}
        hits = len(wanted & good.keys())
        oracle = hits / len(wanted) if wanted else 0
        duration_ms = step['endMs'] - step['startMs']
        step_score = {'offered': len(wanted), 'hits': hits, 'oracle': oracle, 'achieved_apm': hits * 60_000 / duration_ms}
        if drawn['stress']:
            step_score['passed'] = verified and oracle >= values['rts_floor']['stress_oracle']
        steps.append({**step, **step_score})
    ceiling = max((step['apm'] for step in steps if step.get('passed')), default=0)
    errors.update(failures(whole, values))
    if drawn['stress']:
        if not ceiling:
            errors.add('ceiling')
        if cold['passed'] is not True:
            errors.add('stress_round')
    return {**inputs, 'seed': drawn['seed'], 'stress': drawn['stress'], 'errors': sorted(errors),
            'completed': completed, 'receipts': len(record['receipts']), 'posted_events': posted,
            'verified_apm': whole['apm'] if verified else None,
            'wall_s': wall_ns / SECOND, 'preparation_s': (start - t0) / SECOND, 'active_s': (end - start) / SECOND,
            'apm': whole['apm'], 'active_apm': len(good) * MINUTE / (end - start) if end > start else None,
            'oracle': whole['oracle'], 'oracle_hits': whole['hits'], 'oracle_offered': whole['offered'],
            'goal_oracle': goal_hits / len(goal_due) if goal_due else 0, 'goal_hits': goal_hits,
            'goal_offered': len(goal_due), 'actions': len(good), 'reaction_ms': whole['reaction_ms'],
            'cold_60s': cold, 'hot_60s': hot, 'inputs': per_input, 'steps': steps,
            'ceiling_apm': ceiling if drawn['stress'] else None,
            'ceiling_capped': drawn['stress'] and ceiling == max(step['apm'] for step in steps),
            'autopilot': autopilot}


def judged(record, values, table_limits):
    """A malformed or incomplete archive is a failed measurement, including
    when the command was able to read some of its files."""
    result = {'scenario': SCENARIO, 'passed': False, 'completed': False, 'errors': [], 'seed': None,
              'wall_s': None, 'active_s': None, 'apm': None, 'verified_apm': None, 'active_apm': None,
              'oracle': None, 'oracle_hits': None, 'oracle_offered': None, 'goal_oracle': None,
              'wrong': None, 'duplicates': None, 'foreign': None, 'held': None, 'reaction_ms': reflex.spread([]),
              'cold_60s': None, 'hot_60s': None, 'inputs': {}, 'steps': [], 'ceiling_apm': None,
              'ceiling_capped': False, 'autopilot': None}
    try:
        run = record.get('run') or {}
        config = run.get('config') or reflex.CONFIG
        if not isinstance(config, str) or type(run.get('driverExit', 0)) is not int:
            raise ValueError('invalid driver metadata')
        if (record.get('schedule') or {}).get('stress'):
            config += '+stress'
        result.update(config=config, driver_exit=run.get('driverExit'))
        if record.get('archive_errors'):
            result.update(errors=['archive'], archive_errors=record['archive_errors'])
        else:
            result.update(score(record, values, table_limits))
        result['passed'] = not result['errors']
    except (AttributeError, KeyError, IndexError, TypeError, ValueError, ArithmeticError, RecursionError):
        result['errors'] = ['invalid_record']
    return result


class Desk(reflex.Desk):
    def __init__(self, folder, values, table_limits, stress=False):
        super().__init__(folder, values, table_limits)
        self.stress = stress

    def round(self, seed, scene=None):
        # The launch hook's cover scene (t-12979): the RTS round carries none, so it is not read.
        return the_round(self.session['owner'], seed, self.values, self.limits, self.stress)

    def plan(self, geometry, rules):
        return plan(geometry, self.values, self.session['bundle'], reflex.contract(), table_limits=self.limits,
                    pointer_ms=self.pointer_ms)

    def table_glide_ms(self):
        return self.values['rts_plan']['pointer_ms']

    def result(self, record):
        return judged(record, self.values, self.limits)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['prepare', 'rehearse', 'run', 'judge'])
    parser.add_argument('folder', type=pathlib.Path)
    parser.add_argument('--seed', type=int)
    parser.add_argument('--seconds', type=float)
    parser.add_argument('--stress', action='store_true')
    parser.add_argument('--driver')
    parser.add_argument('--helper-app')
    parser.add_argument('--autopilot', action='store_true')
    parser.add_argument('--generator', choices=['window', reflex.STUB], default='window')
    parser.add_argument('--l1', choices=['auto', 'shadow', 'off'], default='shadow')
    parser.add_argument('--pointer-ms', type=int,
                        help="run: the glide the hand's plan asks for, in ms (default: the table's rts_plan pointer_ms)")
    args = parser.parse_args(argv)
    values, limits = tally.table(), reflex.limits()
    if args.command == 'prepare':
        return fixture_support.prepare(args.folder.resolve(), 'RtsFixture', HERE / 'RtsFixture.swift',
                                       'dev.zerocode.bench.rts')
    signals = reflex.Signals().install()
    try:
        if args.command == 'judge':
            result = judged(reflex.load(args.folder), values, limits)
        else:
            desk = Desk(args.folder.resolve(), values, limits, stress=args.stress)
            if args.seed is None:
                parser.error('--seed is required')
            if args.command == 'rehearse':
                result = desk.rehearse(args.seed, args.seconds or values['reflex_round']['run_s'])
            else:
                if not args.driver or not args.helper_app:
                    parser.error('run needs --driver and --helper-app')
                autopilot = {'generator': args.generator, 'words': goal(values), 'l1': args.l1} if args.autopilot else None
                result = desk.run(args.seed, reflex.sign_as_window(args.driver), args.helper_app, autopilot=autopilot,
                                  pointer_ms=args.pointer_ms)
        print(json.dumps(result, indent=2, allow_nan=False))
        return int(args.command in ('judge', 'run') and not result['passed'])
    except (reflex.Refused, reflex.Stopped) as error:
        print(f'REFUSED: {error}', file=sys.stderr)
        return 3
    finally:
        signals.quiet()


if __name__ == '__main__':
    sys.exit(main())
