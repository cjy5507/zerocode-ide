"""RTS stimulus and accounting; no desktop input is posted by these tests."""
import copy
import json
import math
import pathlib
import subprocess
import sys
import tempfile
import unittest

import fixture_reflex as reflex
import fixture_rts as rts
import tally


class RtsTests(unittest.TestCase):
    def setUp(self):
        self.values = tally.table()

    def test_seed_and_supply_alone_determine_the_round(self):
        first = rts.schedule(11, self.values)
        self.assertEqual(first, rts.schedule(11, self.values))
        self.assertNotEqual(first, rts.schedule(12, self.values))
        self.assertEqual({row['kind'] for row in first['targets']}, set(self.values['rts_inputs']))
        self.assertGreaterEqual(sum(len(row['actions']) for row in first['targets']), self.values['rts_floor']['apm'])
        self.assertTrue(all(a['expireMs'] <= b['appearMs'] for a, b in zip(first['targets'], first['targets'][1:])))

    def test_stress_draws_every_supply_step_with_no_task_crossing_its_step(self):
        drawn = rts.schedule(11, self.values, stress=True)
        self.assertEqual([step['apm'] for step in drawn['steps']], self.values['rts_supply']['steps_apm'])
        for target in drawn['targets']:
            step = drawn['steps'][target['step']]
            self.assertLessEqual(step['startMs'], target['appearMs'])
            self.assertLessEqual(target['expireMs'], step['endMs'])

    def test_plan_stays_inside_the_existing_expansion_budget_and_scope(self):
        geometry = {'display': {'x': 0, 'y': 0, 'width': 1512, 'height': 982},
                    'window': {'x': 396, 'y': 271, 'width': 720, 'height': 440}}
        plan = rts.plan(geometry, self.values, 'dev.zerocode.bench.rts', reflex.contract(), table_limits=reflex.limits())
        macros = {row['id']: row for row in plan['macros']}
        self.assertLessEqual(sum(row['max_fires'] * len(macros[row['macro_id']]['actions']) for row in plan['rules']),
                             reflex.limits()['max_expanded_actions'])
        self.assertEqual(plan['scope']['target'], 'dev.zerocode.bench.rts')
        self.assertEqual({action['kind'] for macro in macros.values() for action in macro['actions']}, {'key', 'click', 'drag'})
        group = next(m for m in plan['macros'] if m['id'] == 'act_group')
        self.assertEqual([a['kind'] for a in group['actions']], ['drag', 'key'])
        golden = json.loads((reflex.FIXTURES / 'reflex-contract/valid_rts_plan.json').read_text())['plan']
        golden['plan_hash'] = ''
        self.assertEqual(plan, golden, 'both native contracts validate these exact plan fields')

    def test_the_glide_may_be_asked_for_in_place_of_the_tables(self):
        # The RTS plan glides two pointer ticks by the table; a run measured at another pace asks
        # for it, and the glide is all that changes (t-26708).
        geometry = {'display': {'x': 0, 'y': 0, 'width': 1512, 'height': 982},
                    'window': {'x': 396, 'y': 271, 'width': 720, 'height': 440}}
        table = rts.plan(geometry, self.values, 'dev.zerocode.bench.rts', reflex.contract(), table_limits=reflex.limits())
        asked = rts.plan(geometry, self.values, 'dev.zerocode.bench.rts', reflex.contract(), table_limits=reflex.limits(),
                         pointer_ms=80)
        self.assertEqual(table['pointer']['duration_ms'], self.values['rts_plan']['pointer_ms'])
        self.assertEqual(asked['pointer']['duration_ms'], 80)
        self.assertEqual({key: asked[key] for key in asked if key != 'pointer'},
                         {key: table[key] for key in table if key != 'pointer'})

    def test_the_rts_desk_takes_the_launch_hooks_scene_as_the_reflex_desk_does(self):
        # reflex.Desk.launch hands every round the cover scene a run may carry (None for the RTS round,
        # which has none): a desk whose round cannot take it ends every run with a TypeError before the
        # fixture is up — the RTS runner stood so since the covered rounds landed (t-26708).
        import inspect
        self.assertIn('scene', inspect.signature(rts.Desk.round).parameters)
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder)
            (path / 'session.json').write_text(json.dumps({'owner': 'abcdef012345', 'app': '-', 'executable': '-',
                                                             'bundle': 'dev.zerocode.bench.rts.abcdef012345'}))
            desk = rts.Desk(path, self.values, reflex.limits())
            played = desk.round(11, None)
        self.assertEqual(played['schedule'], rts.schedule(11, self.values))
        self.assertNotIn('cover', played, 'the RTS round carries no cover')

    def record(self, stress=False, accepted_ms=0, only_step=None, seed=11):
        """The same streams as RtsArena.receive/flush and the bench driver.
        Even a clean record has three different counts: events, hits and receipts."""
        drawn = rts.the_round('owner', seed, self.values, reflex.limits(), stress)
        schedule = drawn['schedule']
        t0 = 5_000_000_000_000
        start = t0 + accepted_ms * 1_000_000
        deadline = start + self.values['reflex_round']['run_s'] * 1_000_000_000
        events, frames, receipts = [], [], []

        def frame(ns, shown):
            frames.append({'seq': len(frames) + 1, 'ns': ns, 'shown': shown})

        def event(kind, ns, mods, **fields):
            events.append({'n': len(events) + 1, 'kind': kind, 'sourcePid': 4242, 'rxNs': ns, 'evNs': ns - 1,
                           'modifiers': mods, 'button': 0, **fields})

        frame(t0, [])
        for target in schedule['targets']:
            if t0 + math.ceil(target['expireMs'] * 1e6) > deadline:
                continue
            shown = t0 + math.ceil(target['appearMs'] * 1e6)
            frame(shown, [target['id']])
            if shown < start or only_step is not None and target['step'] != only_step:
                continue
            wanted = drawn['inputs'][target['kind']]
            mods = wanted['modifiers']
            for index, action in enumerate(target['actions']):
                at = shown + (index + 1) * 30_000_000
                hit = {'hit': action['id'], 'input': action['input']}
                if action['input'] == 'drag':
                    event('down', at - 2, [], judged={'pending': target['id']})
                    event('drag', at - 1, [])
                    event('up', at, [], judged=hit)
                elif 'key' in wanted:
                    code = {'a': 0, '1': 18}[wanted['key']]
                    if mods:
                        event('flags', at - 1, mods)
                    event('keyDown', at, mods, judged=hit, repeat=False, keyCode=code)
                    event('keyUp', at + 1, mods, repeat=False, keyCode=code)
                    if mods:
                        event('flags', at + 2, [])
                else:
                    button = int(wanted['button'] == 'right')
                    event('down', at, mods, judged=hit, button=button)
                    event('up', at + 1, mods, button=button)
                receipts.append({'seq': len(receipts) + 1, 'run': 'rx-1', 'outcome': 'done',
                                 'actionId': action['id'], 'endedHostNs': at + 3, 'events': 2})
        frame(deadline, [])
        hits = len(receipts)
        receipts.append({'seq': hits + 1, 'run': 'rx-1', 'outcome': 'no_target',
                         'actionId': 'retry', 'endedHostNs': deadline - 1, 'events': 0})
        status = {'runId': 'rx-1', 'state': 'stopped', 'reason': 'deadline', 'othersHeard': 0, 'monitor': 'hearing',
                  'receiptsIssued': len(receipts), 'deadlineNs': deadline, 'planHash': 'h1'}
        return {'schedule': schedule, 'round': drawn, 'start': {'t0Ns': t0},
                'run': {'owner': 'owner', 'fixturePid': 123, 'seed': seed, 't0Ns': t0, 'stoppedBy': None,
                        'readyNs': t0 - 1, 'verdictNs': deadline + 2, 'driverExit': 0},
                'ready': {'owner': 'owner', 'pid': 123, 'seed': seed, 'readyNs': t0 - 1, 'active': False,
                          'events': 0, 'hits': 0, 'misses': 0, 'pointerInside': True, 'bundleId': 'test.fixture'},
                'request': {'bundle': 'test.fixture', 'seconds': self.values['reflex_round']['run_s']},
                'started': {'runId': 'rx-1', 'requestNs': t0, 'acceptedNs': start, 'answeredNs': start + 1,
                            'deadlineNs': deadline, 'planHash': 'h1',
                            'answer': dict(status, state='running', reason=None, receiptsIssued=0)},
                'frames': frames, 'events': events, 'geometry': {'helperPid': 4242},
                'fixture': {'owner': 'owner', 'pid': 123, 'seed': seed, 't0Ns': t0, 'frames': len(frames),
                            'events': len(events), 'hits': hits, 'held': [], 'misses': {}, 'becameActive': False},
                'ended': {'status': status, 'endedNs': deadline + 1, 'stop': None, 'stoppedBy': None,
                          'report': {'verified': True, 'writeFailures': 0, 'ended': True, 'through': len(receipts)}},
                'receipts': receipts,
                'calls': [{'method': 'reflexStart', 'run': 'rx-1', 'askedNs': start, 'answeredNs': start + 1,
                           'deadlineNs': deadline, 'refused': None}],
                'statuses': [{'ns': start + 2, 'status': dict(status, state='running', reason=None, receiptsIssued=0)}]}

    def judge(self, record):
        return rts.judged(record, self.values, reflex.limits())

    def piloted(self, mode='shadow', replan=False):
        record = self.record()
        end = record['started']['deadlineNs']
        record['run']['autopilot'] = {'generator': 'window', 'l1': mode}
        record['run']['config'] = f'{reflex.CONFIG}+autopilot-window-l1{mode}'
        record['request'].update(generator='window', l1=mode, goal='test')
        record['started']['answer'] = {'runId': 'rx-1', 'state': 'running', 'planHash': 'h1', 'epoch': 1,
                                       'runNs': end - record['started']['acceptedNs'], 'autopilot': 'ra-1'}
        ended = record['ended']
        plans, runs = [], []
        applied = mode == 'auto'
        word = 'replan' if replan else 'continue'
        record['decisions'] = [] if mode == 'off' else [{'run': 'rx-1', 'road': 'jev', 'decision': 1, 'mode': mode,
                                'provenance': {'epoch': 1, 'planHash': 'h1', 'forced': True},
                                'outcome': 'answered', 'chosen': word, 'applied': applied}]
        if replan:
            switch = record['receipts'][100]['endedHostNs'] + 100
            record['calls'].extend([
                {'method': 'reflexStop', 'run': 'rx-1', 'askedNs': switch, 'answeredNs': switch + 1},
                {'method': 'reflexStart', 'run': 'rx-2', 'askedNs': switch + 2, 'answeredNs': switch + 3,
                 'deadlineNs': end}])
            record['statuses'].append({'ns': switch + 4, 'run': 'rx-2',
                                       'status': dict(record['statuses'][0]['status'], runId='rx-2', planHash='h2')})
        for epoch, run in enumerate(('rx-1', 'rx-2') if replan else ('rx-1',), 1):
            mine = [row for row in record['receipts'] if not replan or (row['endedHostNs'] < switch) == (epoch == 1)]
            for seq, row in enumerate(mine, 1):
                row.update(run=run, seq=seq)
            plan_hash = f'h{epoch}'
            plans.append({'run': run, 'epoch': epoch, 'planHash': plan_hash, 'source': reflex.MODEL})
            status = dict(ended['status'], runId=run, receiptsIssued=len(mine), planHash=plan_hash,
                          reason='request' if replan and epoch == 1 else 'deadline')
            decisions = {'jev': 1} if epoch == 1 and mode != 'off' else {}
            runs.append({'runId': run, 'receipts': f'reflex-{run}.jsonl', 'status': status,
                         'report': dict(ended['report'], through=len(mine), decisions=decisions)})
        record['plans'] = [dict(plan, outcome='answered') for plan in plans]
        ended.update(road='autopilot', runs=runs, status=runs[-1]['status'].copy(), report=runs[-1]['report'].copy(),
                     ledgers={'plans': 'home/plans.jsonl', 'decisions': 'home/decisions.jsonl'},
                     autopilot={'id': 'ra-1', 'plans': plans, 'l1': {'forced': mode}, 'ended': {'reason': 'deadline'},
                                'applied': {word: int(applied)}, 'roads': {'jev': int(applied)}})
        return record

    def write(self, folder, record):
        for name in ('run', 'round', 'start', 'request', 'ready', 'geometry', 'fixture', 'started', 'ended'):
            (folder / (name + '.json')).write_text(json.dumps(record[name]))

        def lines(name, rows):
            path = folder / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(''.join(json.dumps(row) + '\n' for row in rows))

        for name in ('events', 'frames', 'calls', 'statuses'):
            lines(('status' if name == 'statuses' else name) + '.jsonl', record[name])
        if 'runs' in record['ended']:
            for run in record['ended']['runs']:
                lines(run['receipts'], [r for r in record['receipts'] if r['run'] == run['runId']])
            for key, name in record['ended']['ledgers'].items():
                lines(name, record[key])
        else:
            lines('receipts.jsonl', record['receipts'])

    def test_real_archives_and_missing_or_torn_evidence(self):
        record = self.record()
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder)
            self.write(path, record)
            self.assertTrue(self.judge(reflex.load(path))['passed'])
            for file in sorted(path.iterdir()):
                original = file.read_bytes()
                for fault in ('missing', 'corrupt'):
                    with self.subTest(name=file.name, fault=fault):
                        if fault == 'missing':
                            file.unlink()
                        else:
                            file.write_bytes(original + b'{"broken":\n')
                        try:
                            result = self.judge(reflex.load(path))
                            self.assertFalse(result['passed'])
                            self.assertIn('archive', result['errors'])
                            self.assertEqual(result['archive_errors'][0]['error'], 'missing' if fault == 'missing' else 'invalid')
                            self.assertIsNone(result['verified_apm'])
                        finally:
                            file.write_bytes(original)

    def test_driver_or_evidence_cannot_contradict_completion(self):
        changes = (
            ('ended', {'stop': {}, 'stoppedBy': 'stop'}), ('ended', {'refused': {'code': 'stopped'}}),
            ('ended', {'startedNothing': True}), ('ended', {'runs': []}), ('run', {'driverExit': 5}),
            ('status', {'state': 'running'}), ('status', {'reason': 'interrupted'}),
            ('status', {'runId': 'other'}), ('status', {'receiptsIssued': 1}), ('status', {'monitor': 'unavailable'}),
            ('report', {'through': 1}), ('report', {'ended': False}), ('report', {'verified': 1}),
            ('report', {'writeFailures': 1}), ('receipt', {'seq': 2}), ('receipt', {'run': 'other'}),
            ('receipt', {'events': True}), ('receipt', {'endedHostNs': 1}), ('status', {'outcomes': {}}),
            ('answer', {'state': 'stopped'}), ('answer', {'planHash': 'wrong'}), ('answer', {'othersHeard': 1}),
            ('sample', {'othersHeard': 1}), ('sample', {'state': 'paused'}), ('sample', {'monitor': 'interrupted'}),
            ('fixture', {'misses': {'click': 1}}), ('fixture', {'events': 0}), ('fixture', {'hits': 0}),
            ('fixture', {'frames': 0}), ('fixture', {'seed': 1}), ('fixture', {'owner': 'another'}),
            ('fixture', {'t0Ns': 0}), ('fixture', {'pid': 124}), ('fixture', {'becameActive': True}),
            ('ready', {'hits': 1}), ('ready', {'seed': 10}), ('run', {'fixturePid': 124}),
        )
        for section, change in changes:
            with self.subTest(section=section, change=change):
                record = self.record()
                parts = {**record, **record['ended'], 'answer': record['started']['answer'], 'receipt': record['receipts'][0],
                         'sample': record['statuses'][0]['status']}
                parts[section].update(change)
                self.assertFalse(self.judge(record)['passed'])
        record = self.record()
        record['receipts'].pop()
        self.assertFalse(self.judge(record)['passed'])

    def test_a_late_hit_is_wrong_even_when_the_remaining_hits_clear_the_floor(self):
        for at in ('expired', 'deadline', 'verdict'):
            with self.subTest(at=at):
                record = self.record()
                last = next(row for row in reversed(record['events']) if 'hit' in row.get('judged', {}))
                target = next(t for t in record['schedule']['targets']
                              if any(a['id'] == last['judged']['hit'] for a in t['actions']))
                expire = record['run']['t0Ns'] + math.ceil(target['expireMs'] * 1e6)
                last['rxNs'] = {'expired': expire, 'deadline': record['started']['deadlineNs'],
                                'verdict': record['run']['verdictNs'] + 1}[at]
                result = self.judge(record)
                self.assertFalse(result['passed'])
                self.assertGreater(result['wrong'], 0)
                self.assertLess(result['oracle_hits'], record['fixture']['hits'])

    def test_an_acknowledgement_can_be_lost_after_durable_storage(self):
        record = self.record()
        status, n = record['ended']['status'], len(record['receipts'])
        status.update(receiptsPending=1, receiptsAcknowledged=n - 1, outcomes={'done': n - 1, 'no_target': 1})
        self.assertTrue(self.judge(record)['passed'])
        status['receiptsAcknowledged'] += 1
        self.assertIn('receipts', self.judge(record)['errors'])

    def test_shown_is_inclusive_and_expiry_and_deadline_are_exclusive(self):
        record = self.record()
        first = next(event for event in record['events'] if event['kind'] == 'keyDown' and not event['modifiers'])
        first_frame = next(frame for frame in record['frames'] if frame['shown'] == [first['judged']['hit'].split(':')[0]])
        first['evNs'] = first['rxNs'] = first_frame['ns']
        self.assertTrue(self.judge(record)['passed'])
        first['evNs'] -= 1
        self.assertFalse(self.judge(record)['passed'])
        for field in ('rxNs', 'evNs'):
            for value in (None, True, 0, -1, 1.5, 'bad'):
                with self.subTest(field=field, value=value):
                    record = self.record()
                    record['events'][0][field] = value
                    self.assertFalse(self.judge(record)['passed'])

    def test_non_scoring_events_still_need_valid_timing_pairing_and_ownership(self):
        record = self.record(accepted_ms=3000)
        ended = record['ended']['endedNs']
        record['run']['verdictNs'] = ended + 20
        record['ended']['restored'] = True
        record['fixture']['events'] += 1
        restored = {'n': record['fixture']['events'], 'kind': 'move', 'sourcePid': 4242,
                    'rxNs': ended + 10, 'evNs': ended + 5, 'modifiers': []}
        record['events'].append(restored)
        self.assertTrue(self.judge(record)['passed'])
        for update in ({'kind': 'up'}, {'kind': 'keyDown'}, {'kind': 'flags'}, {'sourcePid': 123},
                       {'rxNs': ended + 21}, {'judged': {'hit': 'other'}}, {'evNs': ended - 1}):
            with self.subTest(update=update):
                record['events'][-1] = {**restored, **update}
                self.assertFalse(self.judge(record)['passed'])
        for kind, update in (('keyDown', {'repeat': True}), ('down', {'kind': 'move'}),
                             ('keyUp', {'keyCode': 123}), ('up', {'button': 4}),
                             ('keyDown', {'modifiers': ['wrong']}), ('down', {'judged': {}})):
            with self.subTest(kind=kind, update=update):
                record = self.record()
                next(e for e in record['events'] if e['kind'] == kind).update(update)
                self.assertFalse(self.judge(record)['passed'])

    def test_invalid_time_and_draw_order_never_certify_a_minute(self):
        for case in ('negative_prep', 'late_end', 'reversed_frames', 'not_shown', 'wrong_target', 'missing_last_frame'):
            with self.subTest(case=case):
                record = self.record(stress=True)
                if case == 'negative_prep':
                    record['started']['acceptedNs'] -= 1
                elif case == 'late_end':
                    record['ended']['endedNs'] = record['run']['verdictNs'] + 1
                elif case == 'reversed_frames':
                    record['frames'][1:3] = record['frames'][2:0:-1]
                elif case == 'not_shown':
                    record['frames'][1]['shown'] = []
                elif case == 'wrong_target':
                    record['frames'][1]['shown'] = record['frames'][2]['shown']
                else:
                    record['frames'].pop()
                    record['fixture']['frames'] -= 1
                result = self.judge(record)
                self.assertFalse(result['passed'])
                self.assertIsNot((result.get('cold_60s') or {}).get('passed'), True)

    def test_a_short_sample_or_a_long_cleanup_cannot_create_a_minute_of_play(self):
        record = self.record(stress=True, accepted_ms=5000)
        record['run']['verdictNs'] += 10 * 1_000_000_000
        result = self.judge(record)
        self.assertAlmostEqual(result['wall_s'], 75)
        self.assertEqual(result['active_s'], 60)
        self.assertFalse(result['hot_60s']['complete'])
        self.assertEqual(result['hot_60s']['observed_s'], 55)
        self.assertIsNone(result['hot_60s']['passed'])
        self.assertIsNone(result['hot_60s']['apm'])
        self.assertLess(result['apm'], result['active_apm'])
        self.assertFalse(result['passed'])

    def test_stress_peak_is_not_a_pass_for_the_whole_round(self):
        for index, rate in enumerate(self.values['rts_supply']['steps_apm']):
            with self.subTest(rate=rate):
                result = self.judge(self.record(stress=True, only_step=index))
                self.assertEqual(result['ceiling_apm'], rate)
                self.assertFalse(result['passed'])
                self.assertFalse(result['cold_60s']['passed'])
                self.assertFalse(result['hot_60s']['passed'])
                self.assertEqual(result['cold_60s']['apm'], result['oracle_hits'])

    def test_tally_keeps_the_actual_denominator_and_distinguishes_modes_and_stress(self):
        interrupted = self.record()
        interrupted['run']['stoppedBy'] = 'person'
        peak = len(self.values['rts_supply']['steps_apm']) - 1
        cases = [self.record(), interrupted, self.piloted(), self.piloted('auto'), self.record(stress=True, only_step=peak)]
        with tempfile.TemporaryDirectory() as folder:
            for i, record in enumerate(cases):
                path = pathlib.Path(folder) / str(i)
                path.mkdir()
                reflex.write_atomic(path / tally.REFLEX_RUN, self.judge(record))
            rows = tally.collect(folder)
        self.assertEqual(len(rows), len(cases))
        groups = tally.summarize_reflex(rows, self.values)
        self.assertEqual(len(groups), 4)
        hand = groups[f'{rts.SCENARIO}|{reflex.CONFIG}']
        self.assertEqual((hand['passed'], hand['judged'], hand['runs']), (1, 2, 2))
        self.assertEqual(hand['apm_floor'], self.values['rts_floor']['apm'])
        peak = next(row for row in rows if row['stress'])
        self.assertFalse(peak['success'])
        self.assertEqual(peak['cold_60s']['apm'], peak['actions'])
        self.assertIn('shadow', tally.render_reflex(groups))
        legacy = tally.reflex_row(folder, {'scenario': rts.SCENARIO, 'passed': True, 'ceiling_apm': 600})
        self.assertIsNone(legacy['success'])

    def test_the_judge_returns_json_and_a_failing_exit_status(self):
        with tempfile.TemporaryDirectory() as folder:
            record = self.record()
            self.write(pathlib.Path(folder), record)
            for expected in (0, 1):
                result = subprocess.run([sys.executable, '-B', str(rts.HERE / 'fixture_rts.py'), 'judge', folder],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, expected, result.stderr)
                self.assertEqual(json.loads(result.stdout)['passed'], expected == 0)
                (pathlib.Path(folder) / 'fixture.json').unlink(missing_ok=True)

    def test_oracle_uses_received_inputs_and_cannot_pass_an_empty_run(self):
        record = self.record()
        self.assertTrue(rts.judged(record, self.values, reflex.limits())['passed'])
        record['events'] = []
        result = rts.judged(record, self.values, reflex.limits())
        self.assertFalse(result['passed'])
        self.assertEqual(result['oracle'], 0)

    def test_preparation_stays_in_wall_apm_and_goal_oracle_but_not_the_hands_offered_window(self):
        result = rts.judged(self.record(accepted_ms=5000), self.values, reflex.limits())
        self.assertTrue(result['passed'])
        self.assertEqual(result['oracle'], 1)
        self.assertLess(result['goal_oracle'], 1)
        self.assertAlmostEqual(result['wall_s'], 65)
        self.assertEqual(result['active_s'], 60)
        self.assertEqual(result['preparation_s'], 5)
        self.assertFalse(result['cold_60s']['passed'])
        self.assertTrue(result['hot_60s']['passed'])
        self.assertGreater(result['hot_60s']['apm'], result['cold_60s']['apm'])
        self.assertGreater(result['goal_to_first_action_ms'], 5000)

    def test_duplicate_hit_foreign_input_and_stuck_modifier_fail(self):
        for change in ('duplicate', 'foreign', 'held', 'wrong'):
            record = self.record()
            if change == 'duplicate':
                record['events'].append(copy.deepcopy(record['events'][0]))
            elif change == 'foreign':
                record['events'][0]['sourcePid'] = 111
            elif change == 'held':
                record['fixture']['held'] = ['ctrl']
            else:
                record['events'].append({'sourcePid': 4242, 'judged': {'miss': 'modifier'}})
            self.assertFalse(rts.judged(record, self.values, reflex.limits())['passed'], change)

    def test_receipts_cannot_turn_a_miss_into_a_hit(self):
        record = self.record()
        next(row for row in record['events'] if 'hit' in row.get('judged', {}))['judged'] = {'miss': 'click'}
        record['fixture']['misses'] = {'click': 1}
        record['fixture']['hits'] -= 1
        before = rts.judged(record, self.values, reflex.limits())
        record['receipts'] = [{'outcome': 'done', 'kind': 'key'}] * 1000
        self.assertEqual(rts.judged(record, self.values, reflex.limits())['oracle'], before['oracle'])

    def test_a_passing_last_stress_step_is_reported_as_a_lower_bound_on_the_ceiling(self):
        result = rts.judged(self.record(stress=True), self.values, reflex.limits())
        self.assertTrue(result['passed'])
        self.assertTrue(result['ceiling_capped'])
        self.assertEqual(result['ceiling_apm'], self.values['rts_supply']['steps_apm'][-1])

    def test_an_automatic_run_cannot_call_a_stand_in_plan_a_models_plan(self):
        for source in ('stub', reflex.MODEL):
            record = self.piloted()
            record['run']['autopilot']['generator'] = record['request']['generator'] = reflex.STUB
            record['ended']['autopilot']['plans'][0]['source'] = source
            result = self.judge(record)
            self.assertEqual(result['oracle'], 1)
            self.assertIn('model_plan', result['errors'])

    def test_plans_are_not_decisions_and_replans_restart_their_own_receipts(self):
        for mode in ('auto', 'shadow', 'off'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as folder:
                record = self.piloted(mode, replan=mode == 'auto')
                self.write(pathlib.Path(folder), record)
                if mode == 'off':
                    (pathlib.Path(folder) / record['ended']['ledgers']['decisions']).unlink()
                result = self.judge(reflex.load(folder))
                self.assertTrue(result['passed'], result['errors'])
                pilot = result['autopilot']
                self.assertEqual(pilot['sources'], {reflex.MODEL: 2 if mode == 'auto' else 1})
                self.assertEqual(pilot['l1'], mode)
                self.assertEqual(pilot['applied_count'], int(mode == 'auto'))
                self.assertEqual(pilot['shadow_answers'], int(mode == 'shadow'))
                self.assertEqual(pilot['control_answers'], int(mode == 'auto'))

    def test_a_missing_decision_is_not_an_observed_zero_and_merged_readings_are_not_answers(self):
        record = self.piloted()
        merged = dict(record['decisions'][0], road='coalesced', decision=2)
        del merged['outcome'], merged['chosen']
        record['decisions'].extend([merged, {'label': 'rx-1:1', 'kind': 'executed_outcome'}])
        record['ended']['runs'][0]['report']['decisions']['coalesced'] = 1
        result = self.judge(record)
        self.assertTrue(result['passed'])
        self.assertEqual(result['autopilot']['shadow_answers'], 1)
        record['decisions'].clear()
        result = self.judge(record)
        self.assertFalse(result['passed'])
        self.assertIsNone(result['autopilot']['applied_count'])

    def test_no_later_run_can_clear_a_contradiction(self):
        for part, change in (
            ('early_report', {'verified': False}), ('early_report', {'writeFailures': 1}),
            ('early_status', {'othersHeard': 1}), ('early_status', {'reason': 'overflow'}),
            ('early_status', {'receiptsIssued': 0}), ('early_status', {'monitor': 'interrupted'}),
            ('last', {'runId': 'rx-1'}), ('top_status', {'receiptsIssued': 0}),
            ('top_report', {'ended': False}), ('plan', {'run': 'rx-2'}), ('plan', {'source': reflex.STUB}),
            ('pilot', {'roads': {}}), ('pilot', {'ended': {'reason': 'session'}}), ('pilot', {'id': 'another'}),
            ('decision', {'applied': False}), ('decision', {'chosen': 'other'}), ('call', {'run': 'other'}),
        ):
            with self.subTest(part=part, change=change):
                record = self.piloted('auto', replan=True)
                ended = record['ended']
                early, last = ended['runs']
                parts = {'early_report': early['report'], 'early_status': early['status'], 'last': last,
                         'top_status': ended['status'], 'top_report': ended['report'], 'pilot': ended['autopilot'],
                         'plan': ended['autopilot']['plans'][0], 'decision': record['decisions'][0],
                         'call': record['calls'][1]}
                parts[part].update(change)
                self.assertFalse(self.judge(record)['passed'])

    def test_the_autopilot_can_stop_its_own_hand_at_its_wall(self):
        record = self.piloted()
        end = record['started']['deadlineNs']
        record['ended']['status']['reason'] = record['ended']['runs'][0]['status']['reason'] = 'request'
        record['calls'].append({'method': 'reflexStop', 'run': 'rx-1', 'askedNs': end, 'answeredNs': end + 1})
        self.assertTrue(self.judge(record)['passed'])
        for reason in ('paused', reflex.ESCALATED):
            record['ended']['autopilot']['ended']['reason'] = reason
            result = self.judge(record)
            self.assertFalse(result['passed'])
            self.assertIn('incomplete', result['errors'])
            self.assertNotIn('interrupted', result['errors'])

    def test_no_receipt_file_for_an_epoch_that_never_issued_a_receipt(self):
        record = self.piloted('auto', replan=True)
        start = record['started']['acceptedNs']
        first, last = record['ended']['runs']
        for offset, call in enumerate(record['calls'][1:], 1):
            call.update(askedNs=start + offset * 10, answeredNs=start + offset * 10 + 1)
        for seq, row in enumerate(record['receipts'], 1):
            row.update(run=last['runId'], seq=seq)
        first['status']['receiptsIssued'] = first['report']['through'] = 0
        for run in (last, record['ended']):
            run['status']['receiptsIssued'] = run['report']['through'] = len(record['receipts'])
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder)
            self.write(path, record)
            (path / first['receipts']).unlink()
            self.assertTrue(self.judge(reflex.load(path))['passed'])

    def test_per_run_files_cannot_be_reused_or_relabelled(self):
        record = self.piloted('auto', replan=True)
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder)
            self.write(path, record)
            first = path / record['ended']['runs'][0]['receipts']
            original = first.read_text()
            for fault in ('missing', 'run', 'sequence', 'truncated', 'non_object', 'invalid_utf8'):
                with self.subTest(fault=fault):
                    if fault == 'missing':
                        first.unlink()
                    elif fault == 'run':
                        first.write_text(original.replace('rx-1', 'rx-2'))
                    elif fault == 'sequence':
                        first.write_text(original.replace('"seq": 1,', '"seq": 2,'))
                    elif fault == 'truncated':
                        first.write_text(original[:-4])
                    else:
                        first.write_bytes(original.encode() + (b'[]\n' if fault == 'non_object' else b'\xff'))
                    try:
                        self.assertFalse(self.judge(reflex.load(path))['passed'])
                    finally:
                        first.write_text(original)
            for name in ('../outside.jsonl', record['ended']['runs'][1]['receipts']):
                record['ended']['runs'][0]['receipts'] = name
                (path / 'ended.json').write_text(json.dumps(record['ended']))
                self.assertFalse(self.judge(reflex.load(path))['passed'])

    def test_archive_paths_are_bounded_and_malformed_objects_do_not_crash_the_cli(self):
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder) / 'round'
            path.mkdir()
            record = self.piloted()
            self.write(path, record)
            plans = path / record['ended']['ledgers']['plans']
            outside = path.parent / 'outside.jsonl'
            plans.rename(outside)
            try:
                plans.symlink_to(outside)
            except OSError:
                pass  # Some Windows test accounts cannot make a symbolic link.
            self.assertFalse(self.judge(reflex.load(path))['passed'])
            if plans.is_symlink():
                plans.unlink()
            outside.rename(plans)
            for malformed in ([1], {'runs': [None]}, {'runs': [{}]}, {'ledgers': []},
                              {'ledgers': {'decisions': 1}}, {'runs': [{'receipts': '\0'}]}):
                with self.subTest(malformed=malformed):
                    (path / 'ended.json').write_text(json.dumps(malformed))
                    result = subprocess.run([sys.executable, '-B', str(rts.HERE / 'fixture_rts.py'), 'judge', str(path)],
                                            text=True, capture_output=True)
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertFalse(json.loads(result.stdout)['passed'])
                    self.assertNotIn('Traceback', result.stderr)

    @unittest.skipUnless(sys.platform == 'darwin', 'AppKit oracle runs on macOS')
    def test_native_oracle_receives_each_input_and_rejects_wrong_modifiers_and_duplicates(self):
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder)
            binary = path / 'rts-fixture'
            subprocess.run(['swiftc', '-O', '-swift-version', '6', '-warnings-as-errors', '-parse-as-library',
                            str(rts.fixture_support.SUPPORT), str(rts.HERE / 'RtsFixture.swift'), '-o', str(binary)], check=True, capture_output=True)
            round_file = path / 'round.json'
            round_file.write_text(json.dumps(rts.the_round('owner', 11, self.values, reflex.limits())))
            run = subprocess.run([str(binary), '--self-test', str(round_file), str(path)], capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stderr)
            state = json.loads((path / 'fixture.json').read_text())
            self.assertEqual(state['misses'], {'click': 1, 'duplicate': 1, 'unpaired_release': 1, 'box_end': 1, 'empty': 1})
            self.assertEqual(state['held'], [])


if __name__ == '__main__':
    unittest.main()
