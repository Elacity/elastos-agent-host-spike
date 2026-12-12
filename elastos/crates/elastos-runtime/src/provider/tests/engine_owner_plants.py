#!/usr/bin/env python3
"""Slice-3 mutation plants. Run on an idle checkout; each source edit is restored.

Usage: python3 engine_owner_plants.py --repo PATH --lease EXISTING_LOCK --output DIR [NAME ...]
The supplied persistent shared build lease covers baseline, mutation and restore.
A failing baseline is BLOCKED, never a killed plant. Compile failures are INVALID.
A timeout counts as caught only after the plant log shows the test started.
An unknown plant name is refused. A known plant with no row for this host is
written to results.json as NOT RUN, and does not fail the run.
Git diffs verify that every planted file returns to its original working state.
"""
import argparse
import fcntl
import json
import math
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

P = 'elastos/crates/elastos-runtime/src/provider/'
M = 'capsules/model-provider/src/'
R = 'provider::engine_owner::tests::'
FILTER = 'provider::seccomp_program::tests::s3_f_engine_filter_owns_bind_but_both_programs_deny_network_domains_and_kill'
PLANTS = []
NOT_RUN = 'NOT RUN: host '
TEST_STARTED = 'running 1 test'


def plant(name, test, edits, provider=False, hosts=('darwin', 'linux')):
    PLANTS.append(dict(name=name, test=test, edits=edits, provider=provider, hosts=hosts))


def edit(path, old, new):
    return (path, old, new)


# Each domain has its own argument-level allow plant; the installed Linux C
# probe separately requires socket() itself to return EACCES/EPERM.
for domain, name in [(2, 'inet'), (10, 'inet6'), (16, 'netlink')]:
    plant('engine-' + name, FILTER, [edit(P+'seccomp_program.rs',
        '    code.extend(thread_argument_rules(arch));\n    code\n}',
        '    code.extend([jump(0x15, number("socket", arch).unwrap(), 0, 3), stmt(0x20,16), jump(0x15,'+str(domain)+',0,1), stmt(6,ALLOW), stmt(0x20,0)]);\n    code.extend(thread_argument_rules(arch));\n    code\n}')])
for call in ['kill', 'waitid']:
    plant('provider-' + call, FILTER, [edit(P+'seccomp_program.rs',
        '    for name in linux_seccomp_list(provider, admitted, arch) {',
        '    if matches!(provider, RuntimeProviderId::Model) { code.extend([jump(0x15, number("'+call+'", arch).unwrap(),0,1),stmt(6,ALLOW)]); }\n    for name in linux_seccomp_list(provider, admitted, arch) {')])

plant('vacant-slot', R+'s3_l_vacant_slot_is_closed_and_unassigned_release_refuses', [edit(P+'engine_owner.rs',
    '            None => None,', '            None => return Err("plant: global release refused".into()),')])
plant('row-admission', R+'s3_r_missing_and_changed_engine_row_refuse_before_payload', [edit(P+'rights.rs',
    '    admit_engine_from_table(authority, rights_table::ENGINE_RIGHTS)',
    '    let _ = authority; Ok(AdmittedRights::from_table(vec![&rights_table::ENGINE_RIGHTS[0]]))')])
plant('slot-refresh', R+'s3_l_later_init_assigns_the_last_of_64_slots_without_widening_storage', [edit(P+'engine_owner.rs',
    '        *current = slots;', '        if current.is_empty() { *current = slots; }')])
plant('peer-identity', R+'s3_id_other_process_and_stale_birth_are_rejected_before_request_bytes', [edit(P+'local_model_broker.rs',
    '    peer_pid(stream).ok() == Some(generation.0) && process_birth(generation.0) == Some(generation.1)',
    '    let _ = (stream, generation); true')])
# The two identity gates in the broker's forward path, each removed whole.
B = 'provider::local_model_broker::tests::'
plant('broker-client-gate', B+'r40_wrong_provider_client_is_refused_before_request_bytes', [edit(P+'local_model_broker.rs',
    '''    if expected == 0
        || peer_pid(client)? != expected
        || process_birth(expected) != Some(provider_birth.load(Ordering::Acquire))
    {''', '    if false {')])
plant('broker-engine-gate', B+'r40_wrong_engine_generation_is_refused_before_request_bytes', [edit(P+'local_model_broker.rs',
    '    if !matches_generation(&engine, generation) {', '    if false {')])
plant('old-launcher', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'child.rs',
    '''    let payload_generation = {
        let (pid, birth) = started
            .owner
            .child
            .ok_or("child start refused: payload generation unavailable")?;
        (pid.get() as u32, birth)
    };''',
    '    let payload_generation = (started.launched.pid as u32, super::local_model_broker::process_birth(started.launched.pid as u32).unwrap());')], hosts=('darwin',))
plant('stop', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'engine_owner.rs', '        self.child.request_stop();', '        // plant: stop hook disabled')])
plant('reap', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'engine_owner.rs',
    '            self.child.process.mark_reaped();', '            return Err("plant: no reap acknowledgement".into());')])
plant('switch', R+'s3_l_switch_crash_stale_socket_and_shared_ensure', [edit(P+'engine_owner.rs',
    'r.offer.id != offer.id || r.offer.alias != offer.alias ||', '')])
plant('crash', R+'s3_l_switch_crash_stale_socket_and_shared_ensure', [edit(P+'engine_owner.rs',
    'let failed = r.child.process.exit_watch().borrow().is_some();', 'let failed = false;')])
plant('stale-socket', R+'s3_l_switch_crash_stale_socket_and_shared_ensure', [edit(P+'engine_owner.rs',
    '                remove_engine_socket(&socket)?;', '                self._bind.disable_cleanup(true);')])
plant('shared-ensure', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'engine_owner.rs',
    'r.closing || r.offer.id != offer.id', 'r.closing || !waiters.is_empty() || r.offer.id != offer.id')])
plant('startup-cancel', R+'s3_l_last_startup_waiter_cancellation_reaps_but_a_joiner_keeps_launch', [edit(P+'engine_owner.rs',
    'let abandoned = !r.ready && !r.retry_unhealthy && waiters.is_empty();', 'let abandoned = false;'), edit(P+'engine_owner.rs',
    'if !delivered && !warm { r.begin_stop();', 'if !delivered && false { r.begin_stop();')])
plant('provider-reaper', R+'s3_l_provider_sigkill_uses_reaper_hook_without_broker_monitor', [edit(P+'engine_owner.rs',
    '            owner.provider_exited().await;', '            drop(owner);')])
plant('provider-revoke', R+'s3_l_provider_exit_revokes_queued_ensures_and_reaps_within_50ms_and_5s', [edit(P+'engine_owner.rs',
    '                    if revoked {', '                    if revoked && false {')])
plant('runtime-death', R+'s3_l_runtime_sigkill_releases_engine_at_50ms_and_5s', [edit(P+'child_macos.rs',
    '                return Ok(());\n            }\n            if ready < 0',
    '                std::thread::sleep(Duration::from_secs(10)); return Ok(());\n            }\n            if ready < 0')], hosts=('darwin',))
plant('runtime-death', R+'s3_l_runtime_sigkill_releases_engine_at_50ms_and_5s', [edit(P+'failure_record.rs',
    'libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL)', 'libc::prctl(libc::PR_SET_PDEATHSIG, 0)')], hosts=('linux',))

for name, reason in [('idle', 'idle'), ('pressure-load', 'pressure'), ('timeout', 'fault')]:
    test = {
        'idle': 'local_llama::tests::s3_l_idle_releases_at_60_seconds_and_a_new_run_cancels_it',
        'pressure-load': 'adapters::tests::s3_l_critical_pressure_while_loading_awaits_runtime_reap',
        'timeout': 'local_llama::tests::s3_l_timeout_releases_loading_engine_before_returning',
    }[name]
    plant(name, test, [edit(M+'local_llama.rs', '    if let Some(socket) = engines.get(id) {', '    if reason == "'+reason+'" { engines.remove(id); return Ok(()); }\n    if let Some(socket) = engines.get(id) {')], provider=True)
plant('idle-cancel', 'local_llama::tests::s3_l_idle_releases_at_60_seconds_and_a_new_run_cancels_it', [edit(M+'local_llama.rs',
    '        self.cancel_idle_release();\n        {', '        // plant: old idle timer retained\n        {')], provider=True)
plant('run-serialization', 'local_llama::tests::s3_l_execution_permit_serializes_runs_and_cancellation_preserves_owner', [edit(M+'local_llama.rs',
    'execution: Arc::new(Semaphore::new(1))', 'execution: Arc::new(Semaphore::new(2))')], provider=True)
plant('pressure-generation', 'adapters::tests::critical_pressure_while_generating_stops_the_run_and_its_engine', [edit(M+'adapters.rs',
    '.close_offer_reason(offer_id, "pressure")', '.close_offer_reason(offer_id, "stop")')], provider=True)

# Grant one forbidden resource at a time. The C probe observes the changed
# authority through the installed profile/filter, never through source text.
for name, relative, access, directory in [
    ('journal', 'providers/model-provider/journal', 12, True),
    ('b-weight', 'b.gguf', 4, False),
    ('b-bind', 'bind-b', 518, True),
]:
    linux = '    rules.push(EnginePathRule { name:"PLANT", path:inputs.weight.parent().unwrap().join("'+relative+'"), access:'+str(access)+' });\n    Ok(rules)'
    mac_rule = ('(allow network-bind (literal ' if name == 'b-bind' else '(allow file-read* (subpath ' if directory else '(allow file-read* (literal ')
    target = relative+'/other.sock' if name == 'b-bind' else relative
    mac = '    lines.push(format!("'+mac_rule+'{}))", literal(&inputs.weight.parent().unwrap().join("'+target+'"))?));\n    Ok(lines.join("\\n") + "\\n")'
    if name == 'b-bind':
        mac = '    lines.push(format!("(allow file-write* (subpath {}))\\n(allow network-bind (literal {}))", literal(&inputs.weight.parent().unwrap().join("bind-b"))?, literal(&inputs.weight.parent().unwrap().join("bind-b/other.sock"))?));\n    Ok(lines.join("\\n") + "\\n")'
    plant('engine-grant-'+name, R+'s3_f_engine_weight_bind_and_separate_authority_probes', [edit(P+'engine_plan.rs', '    Ok(rules)', linux)], hosts=('linux',))
    plant('engine-grant-'+name, R+'s3_f_engine_weight_bind_and_separate_authority_probes', [edit(P+'engine_plan.rs', '    Ok(lines.join("\\n") + "\\n")', mac)], hosts=('darwin',))
for name, old, new in [('a-weight','"ENGINE_WEIGHT" => 4,','"ENGINE_WEIGHT" => 0,'),('unix-bind','"ENGINE_BIND" => 4 | 2 | (1 << 9),','"ENGINE_BIND" => 4,')]:
    plant('engine-drop-'+name, R+'s3_f_engine_weight_bind_and_separate_authority_probes', [edit(P+'engine_plan.rs', old, new)], hosts=('linux',))
    token = 'ENGINE_WEIGHT' if name == 'a-weight' else 'network-bind'
    edits = [edit(P+'engine_plan.rs', '    for rule in engine_row(&admitted).rules {', '    for rule in engine_row(&admitted).rules {\n        if rule.contains("'+token+'") { continue; }')]
    if name == 'unix-bind':
        # Seatbelt's inbound rule also grants bind. Remove both network grants,
        # while retaining the engine row's file-read/file-write authority.
        edits.append(edit(P+'engine_plan.rs', '\n'.join([
            '    lines.push(format!(',
            '        "(allow network-inbound (literal {}))",',
            '        literal(&socket_path(&inputs.bind_dir)?)?',
            '    ));',
        ]), '    // plant: inbound and bind authority removed'))
    plant('engine-drop-'+name, R+'s3_f_engine_weight_bind_and_separate_authority_probes', edits, hosts=('darwin',))
for name, access, mac_rule in [('exec',5,'process-exec file-read*'),('weight',4,'file-read*')]:
    extra = '''    let path = inputs.roots[0].0.ancestors().nth(3).unwrap().to_path_buf();
    held.push(Some(hold_directory_path(&path).unwrap())); file_pins.push(None);
    rules.push(PathRule("PLANT", path, ACCESS));
    let planned = plan_loaders(RuntimeProviderId::Model, LoaderArch::host())?;'''.replace('ACCESS',str(access))
    plant('provider-grant-'+name, R+'s3_f_provider_cannot_exec_read_signal_or_reap_its_runtime_engine', [edit(P+'landlock_plan.rs', '    let planned = plan_loaders(RuntimeProviderId::Model, LoaderArch::host())?;', extra)], hosts=('linux',))
    plant('provider-grant-'+name, R+'s3_f_provider_cannot_exec_read_signal_or_reap_its_runtime_engine', [edit(P+'model_plan.rs', '        Ok(profile)', '        profile.push_str(&format!("(allow '+mac_rule+' (subpath {}))\\n", literal(self.roots[0].0.ancestors().nth(3).unwrap())?));\n        Ok(profile)')], hosts=('darwin',))
plant('provider-grant-signal', R+'s3_f_provider_cannot_exec_read_signal_or_reap_its_runtime_engine', [edit(P+'model_plan.rs', '        Ok(profile)', '        profile.push_str("(allow signal)\\n");\n        Ok(profile)')], hosts=('darwin',))

plant('engine-filter-install', R+'s3_f_engine_weight_bind_and_separate_authority_probes', [edit(P+'preexec_installer.rs',
    'seccomp_program::engine_program(&admitted, host_audit_arch())',
    'seccomp_program::program(RuntimeProviderId::Model, &admitted, host_audit_arch())')], hosts=('linux',))

# The private namespace separates host and engine abstract listeners.
plant('engine-netns', R+'s3_f_engine_weight_bind_and_separate_authority_probes', [edit(P+'preexec_installer.rs',
    '    prepared.isolate_netns = Some(inputs.netns);', '    let _ = inputs.netns;')], hosts=('linux',))
plant('engine-netns-refusal', R+'s4_refused_namespace_runs_no_engine_payload', [edit(P+'failure_record.rs',
    '                Ok(Some(errno)) => write_record_and_exit(pipe[1], &error_record(NETNS_TAG, errno)),',
    '                Ok(Some(_)) => {}')], hosts=('linux',))

plant('engine-netns-confirm', R+'s4_unconfirmed_namespace_refuses_and_reaps_engine', [edit(P+'failure_record.rs',
    '        Some(_) => match engine_network(pid) {\n            Some(network) => network,\n            None => {\n                // Runtime confirms a private namespace before accepting the engine.\n                reap_unconfined(pid);\n                return Err(LaunchError::ChildFailed {\n                    pid,\n                    reason: "engine start refused: the private network namespace is unconfirmed"\n                        .into(),\n                });\n            }\n        },',
    '        Some(_) => engine_network(pid).unwrap_or(super::super::engine_plan::NetworkIsolation::Private),')], hosts=('linux',))

# Round 3 process-creation and shared socket preparation rows.
CREATION = 'provider::seccomp_program::tests::s3_c_engine_and_provider_allow_threads_and_refuse_process_creation'
THREAD_RULES = (Path(__file__).resolve().parents[1]/'seccomp_program.rs').read_text().split('fn thread_argument_rules(arch: AuditArch) -> Vec<Instruction> {',1)[1].split('\n}\n',1)[0]
plant('engine-vfork', CREATION, [edit(P+'seccomp_program.rs', THREAD_RULES, '\n    measured_argument_rules(arch)')])
plant('engine-vfork-native', R+'s3_c_payloads_refuse_processes_keep_threads_and_reap_on_stop_and_kill', [edit(P+'seccomp_program.rs', THREAD_RULES, '\n    measured_argument_rules(arch)')], hosts=('linux',))
plant('engine-fork-grant', R+'s3_c_payloads_refuse_processes_keep_threads_and_reap_on_stop_and_kill', [edit(P+'engine_plan.rs',
    '            "(allow sysctl-read)",', '            "(allow sysctl-read)",\n            "(allow process-fork)",')], hosts=('darwin',))
plant('socket-validation', 'provider::engine_plan::tests::s3_p_socket_paths_count_bytes_and_reject_nul', [edit(P+'engine_plan.rs',
    '    if bytes.len() >= 104 {', '    if bytes.len() >= 108 {')])
plant('socket-late-validation', 'provider::engine_plan::tests::s3_p_long_socket_refuses_before_checked_start_including_restart', [edit(P+'child.rs',
    '        super::engine_plan::socket_path(&inputs.bind_dir)?;', '        let _ = inputs;')])
plant('socket-ensure-validation', R+'s3_p_default_macos_home_uses_short_owned_engine_socket_on_restart', [edit(P+'engine_owner.rs',
    '        .tempdir_in(fs::canonicalize("/tmp").map_err(|error| error.to_string())?)',
    '        .tempdir_in(&offer.base)')])
plant('hosted-grant', 'api::model_provider_egress::hosted_forward::s3_h_hosted_literal_listener_registry_and_refresh_forward', [edit(P+'model_plan.rs',
    '        for path in &self.sockets {', '        for path in &self.sockets {\n            if path.ends_with("hosted.sock") { continue; }')], hosts=('darwin',))
PLANTS[-1]['server'] = True
plant('provider-loader-read', 'api::model_provider_egress::hosted_forward::s3_h_hosted_literal_listener_registry_and_refresh_forward', [edit(P+'model_plan.rs',
    r'(subpath \"/usr/lib\")', r'(subpath \"/unavailable-loader\")')], hosts=('darwin',))
PLANTS[-1]['server'] = True

plant('release-refusal-ignored', 'execution::tests::coordinator_retirement_close_error_preserves_ownership_and_other_offers', [edit(M+'local_llama.rs',
    '        if response.status() != reqwest::StatusCode::NO_CONTENT {', '        if response.status().as_u16() == 599 {')], provider=True)


# Each rejected-slot invariant has a separate, single-edit falsifier.
plant('r33-hosted-prune', 'provider::registry::tests::r33_hosted_save_remove_refresh_prunes_last_local_offer', [edit(P+'engine_owner.rs',
    '        if !retiring && local_count > 0 && slots.is_empty() && offers.len() == local_count {',
    '        if !retiring && local_count > 0 && slots.is_empty() {')])
plant('r27-start-vacant-slot', 'provider::bridge::tests::r27_model_start_returns_rejected_offer_socket_to_vacant_pool', [edit(P+'bridge.rs',
    '            if !retained.contains_key(id) {',
    '            if false && !retained.contains_key(id) {')])
plant('r27-prune-sockets', 'provider::registry::tests::r27_partial_drop_commits_pruned_init_and_returns_slot_to_pool', [edit(P+'engine_owner.rs',
    '        sockets.retain(|id, _| aliases.contains_key(id));',
    '        let _ = &aliases;')])
plant('r27-prune-admitted', 'provider::registry::tests::r27_partial_drop_commits_pruned_init_and_returns_slot_to_pool', [edit(P+'engine_owner.rs',
    '''            admitted.retain(|entry| {
                entry["offer_id"]
                    .as_str()
                    .is_some_and(|id| aliases.contains_key(id))
            });''',
    '''            admitted.retain(|entry| {
                let _ = entry;
                true
            });''')])
plant('r27-refresh-vacant-slot', 'provider::registry::tests::r27_partial_drop_commits_pruned_init_and_returns_slot_to_pool', [edit(P+'registry.rs',
    '                    pool.vacant = all.difference(&used).cloned().collect();',
    '                    let _ = (&all, &used);')])


def kill_group(proc):
    # start_new_session makes the saved PID the group ID even after leader exit.
    # macOS answers EPERM, not ESRCH, while the group holds only dead members
    # that are not reaped yet: a second call after an interrupt can meet that.
    pgid = proc.pid
    try:
        os.killpg(pgid, signal.SIGTERM)
    except (ProcessLookupError, PermissionError):
        pass
    try:
        proc.wait(timeout=1)
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(pgid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
    proc.wait()


def restore(originals):
    for path, original in originals.items():
        mode = path.stat().st_mode
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as temp:
            temporary = Path(temp.name)
            try:
                temp.write(original)
                temp.flush()
                os.chmod(temporary, mode)
                os.replace(temporary, path)
            finally:
                temporary.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', required=True, type=Path)
    parser.add_argument('--lease', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--plant-timeout', type=float, default=900)
    parser.add_argument('names', nargs='*')
    args = parser.parse_args()
    if not math.isfinite(args.plant_timeout) or args.plant_timeout <= 0:
        parser.error('--plant-timeout must be finite and greater than zero')
    args.output.mkdir(parents=True, exist_ok=True)
    known = {p['name'] for p in PLANTS}
    unknown = sorted(set(args.names) - known)
    if unknown:
        parser.error('unknown plant name: ' + ', '.join(unknown))
    selected = [p for p in PLANTS if sys.platform in p['hosts'] and (not args.names or p['name'] in args.names)]
    if not selected:
        parser.error('no plants selected')
    # A plant with rows for both hosts ran here; only a name with no row for
    # this host is reported as not run.
    selected_names = {p['name'] for p in selected}
    not_run = []
    for p in PLANTS:
        name = p['name']
        if name not in selected_names and name not in not_run and (not args.names or name in args.names):
            not_run.append(name)
    env = os.environ.copy()
    env['ELASTOS_MODEL_PROVIDER_TEST_FREE_MEMORY'] = str(32*1024**3)
    results, baselines = [dict(name=name, result=NOT_RUN+sys.platform) for name in not_run], {}
    active_proc, active_originals = None, {}
    signals = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)
    timeout_note = f'timed out after {args.plant_timeout:g} s'

    def interrupted(signum, _frame):
        for sig in signals:
            signal.signal(sig, signal.SIG_IGN)
        try:
            if active_proc is not None:
                kill_group(active_proc)
        finally:
            try:
                restore(active_originals)
            finally:
                raise SystemExit(128 + signum)

    def diff(path):
        return subprocess.check_output(['git', '-C', str(args.repo), 'diff', '--', path])

    def run(p, label):
        nonlocal active_proc
        command = ['cargo','test','--offline','--lib']
        if p['provider']:
            command += ['--manifest-path', str(args.repo/'capsules/model-provider/Cargo.toml')]
        else:
            command += ['--manifest-path', str(args.repo/'elastos/Cargo.toml'), '-p','elastos-server' if p.get('server') else 'elastos-runtime']
        if p.get('server'): command += ['--features','prototype-agents']
        command += [p['test'],'--','--exact','--nocapture']
        log_path = args.output/(label+'.log')
        timed_out = False
        with log_path.open('wb') as log_file:
            # Deliver pending signals only after the child is registered.
            mask = signal.pthread_sigmask(signal.SIG_BLOCK, signals)
            try:
                active_proc = subprocess.Popen(
                    command, cwd=args.repo if p['provider'] else args.repo/'elastos',
                    env=env, stdout=log_file, stderr=subprocess.STDOUT,
                    start_new_session=True,
                    preexec_fn=lambda: signal.pthread_sigmask(signal.SIG_SETMASK, mask))
            finally:
                signal.pthread_sigmask(signal.SIG_SETMASK, mask)
            try:
                active_proc.wait(timeout=args.plant_timeout)
            except subprocess.TimeoutExpired:
                kill_group(active_proc)
                timed_out = True
            code = active_proc.returncode
            active_proc = None
        return code, log_path.read_text(errors='replace'), timed_out

    with args.lease.open('rb') as lease:
        fcntl.flock(lease, fcntl.LOCK_EX|fcntl.LOCK_NB)
        paths = sorted({path for p in selected for path, _, _ in p['edits']})
        snapshots = {path: diff(path) for path in paths}
        previous = {}
        try:
            for sig in signals:
                previous[sig] = signal.signal(sig, interrupted)
            for p in selected:
                name = p['name']
                if p['test'] not in baselines:
                    code, log, timed_out = run(p, name+'-baseline')
                    baselines[p['test']] = (code == 0 and '1 passed;' in log and not timed_out,
                                            timeout_note if timed_out else 'failed')
                passed, failure = baselines[p['test']]
                if not passed:
                    results.append(dict(name=name,result='BLOCKED: baseline '+failure))
                    print(name, results[-1]['result'], flush=True)
                    continue
                active_originals = {}
                try:
                    for path, old, new in p['edits']:
                        path = args.repo/path
                        active_originals.setdefault(path, path.read_bytes())
                        text = path.read_text()
                        if text.count(old) != 1:
                            raise ValueError('plant anchor count '+str(text.count(old))+': '+str(path))
                        path.write_text(text.replace(old,new))
                    code, log, timed_out = run(p, name+'-plant')
                    # A timeout during compilation never ran the planted test.
                    result = ('INVALID: '+timeout_note+' before test start' if timed_out and TEST_STARTED not in log else
                              'caught ('+timeout_note+')' if timed_out else
                              'KILLED' if code and ('test '+p['test']+' ... FAILED') in log else
                              'SURVIVED' if code == 0 else 'INVALID: compilation or harness failure')
                    results.append(dict(name=name,result=result))
                except ValueError as error:
                    results.append(dict(name=name,result='INVALID: '+str(error)))
                finally:
                    restore(active_originals)
                    active_originals = {}
                print(name, results[-1]['result'], flush=True)
            # Rebuild restored source and recheck every baseline that passed.
            for test, (passed, _) in baselines.items():
                if not passed:
                    continue
                p = next(p for p in selected if p['test']==test)
                code, log, timed_out = run(p, p['name']+'-restored')
                if timed_out or code != 0 or '1 passed;' not in log:
                    failure = timeout_note if timed_out else 'failed'
                    results.append(dict(name=p['name']+'-restored', result='INVALID: restored baseline '+failure))
        finally:
            try:
                try:
                    if active_proc is not None:
                        kill_group(active_proc)
                finally:
                    restore(active_originals)
            finally:
                for path in paths:
                    try:
                        matches = diff(path) == snapshots[path]
                    except (OSError, subprocess.CalledProcessError):
                        matches = False
                    if not matches:
                        message = 'INVALID: git diff mismatch: '+path
                        print(message, file=sys.stderr, flush=True)
                        results.append(dict(name=path, result=message))
                (args.output/'results.json').write_text(json.dumps(results,indent=2)+'\n')
                for sig, handler in previous.items():
                    signal.signal(sig, handler)
    return 0 if all(r['result']=='KILLED' or r['result'].startswith(('caught (timed out after ', NOT_RUN)) for r in results) else 1


if __name__ == '__main__':
    sys.exit(main())
