#!/usr/bin/env python3
"""Slice-3 mutation plants. Run on an idle checkout; each source edit is restored.

Usage: python3 s3_plants.py --repo PATH --lease EXISTING_LOCK --output DIR [NAME ...]
The supplied persistent shared build lease covers baseline, mutation and restore.
A failing baseline is BLOCKED, never a killed plant. Compile failures are INVALID.
The driver invokes no Git commands and changes no CI, audit or scan rules.
"""
import argparse
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys

P = 'elastos/crates/elastos-runtime/src/provider/'
M = 'capsules/model-provider/src/'
R = 'provider::engine_owner::tests::'
FILTER = 'provider::seccomp_program::tests::s3_f_engine_filter_owns_bind_but_both_programs_deny_network_domains_and_kill'
PLANTS = []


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
    '        *self.slots.write().await = slots;', '        if self.slots.read().await.is_empty() { *self.slots.write().await = slots; }')])
plant('peer-identity', R+'s3_id_other_process_and_stale_birth_are_rejected_before_request_bytes', [edit(P+'local_model_broker.rs',
    '    peer_pid(stream).ok() == Some(generation.0) && process_birth(generation.0) == Some(generation.1)',
    '    let _ = (stream, generation); true')])
plant('old-launcher', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'child.rs',
    '    let payload_generation = (started.owner.pid, started.owner.birth);',
    '    let payload_generation = (started.launched.pid as u32, super::local_model_broker::process_birth(started.launched.pid as u32).unwrap());')], hosts=('darwin',))
plant('stop', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'engine_owner.rs', '        self.child.request_stop();', '        // plant: stop hook disabled')])
plant('reap', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'engine_owner.rs',
    '            self.child.process.mark_reaped();', '            return Err("plant: no reap acknowledgement".into());')])
plant('switch', R+'s3_l_switch_crash_stale_socket_and_shared_ensure', [edit(P+'engine_owner.rs',
    'r.offer.id != offer.id || r.offer.alias != offer.alias ||', '')])
plant('crash', R+'s3_l_switch_crash_stale_socket_and_shared_ensure', [edit(P+'engine_owner.rs',
    'let failed = r.child.process.exit_watch().borrow().is_some();', 'let failed = false;')])
plant('stale-socket', R+'s3_l_switch_crash_stale_socket_and_shared_ensure', [edit(P+'engine_owner.rs',
    '        match fs::remove_file(self.socket()) {', '        self.bind.disable_cleanup(true); return Ok(());\n        match fs::remove_file(self.socket()) {')])
plant('shared-ensure', R+'s3_j_owned_generation_stop_and_restart', [edit(P+'engine_owner.rs',
    'r.closing || r.offer.id != offer.id', 'r.closing || !waiters.is_empty() || r.offer.id != offer.id')])
plant('startup-cancel', R+'s3_l_last_startup_waiter_cancellation_reaps_but_a_joiner_keeps_launch', [edit(P+'engine_owner.rs',
    'let abandoned = !r.ready && waiters.is_empty();', 'let abandoned = false;'), edit(P+'engine_owner.rs',
    'if !delivered && r.stop().await.is_ok()', 'if !delivered && false && r.stop().await.is_ok()')])
plant('provider-reaper', R+'s3_l_provider_sigkill_uses_reaper_hook_without_broker_monitor', [edit(P+'engine_owner.rs',
    '            owner.provider_exited().await;', '            drop(owner);')])
plant('provider-revoke', R+'s3_l_provider_exit_revokes_queued_ensures_and_reaps_within_50ms_and_5s', [edit(P+'engine_owner.rs',
    '                    requests.close();', '                    // plant: queued ensure still admitted'), edit(P+'engine_owner.rs',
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
    '        self.cancel_idle_release();\n        Ok(LocalRun {', '        // plant: old idle timer retained\n        Ok(LocalRun {')], provider=True)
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
    plant('engine-drop-'+name, R+'s3_f_engine_weight_bind_and_separate_authority_probes', [edit(P+'engine_plan.rs', '    for rule in engine_row(&admitted).rules {', '    for rule in engine_row(&admitted).rules {\n        if rule.contains("'+token+'") { continue; }')], hosts=('darwin',))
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
plant('socket-ensure-validation', R+'s3_p_ensure_and_restart_refuse_long_paths_with_zero_checked_starts', [edit(P+'engine_plan.rs',
    '    if bytes.len() >= 104 {', '    if bytes.len() >= 1024 {')])
plant('hosted-grant', 'api::model_provider_egress::hosted_forward::s3_h_hosted_literal_listener_registry_and_refresh_forward', [edit(P+'model_plan.rs',
    '        for path in &self.sockets {', '        for path in &self.sockets {\n            if path.ends_with("hosted.sock") { continue; }')], hosts=('darwin',))
PLANTS[-1]['server'] = True
plant('provider-loader-read', 'api::model_provider_egress::hosted_forward::s3_h_hosted_literal_listener_registry_and_refresh_forward', [edit(P+'model_plan.rs',
    r'(subpath \"/usr/lib\")', r'(subpath \"/unavailable-loader\")')], hosts=('darwin',))
PLANTS[-1]['server'] = True

plant('release-refusal-ignored', 'execution::tests::coordinator_retirement_close_error_preserves_ownership_and_other_offers', [edit(M+'local_llama.rs',
    '        if response.status() != reqwest::StatusCode::NO_CONTENT {', '        if response.status().as_u16() == 599 {')], provider=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', required=True, type=Path)
    parser.add_argument('--lease', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('names', nargs='*')
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    selected = [p for p in PLANTS if sys.platform in p['hosts'] and (not args.names or p['name'] in args.names)]
    if not selected:
        parser.error('no plants selected')
    env = os.environ.copy()
    env['ELASTOS_MODEL_PROVIDER_TEST_FREE_MEMORY'] = str(32*1024**3)
    results, baselines = [], {}
    def run(p, label):
        command = ['cargo','test','--offline','--lib']
        if p['provider']:
            command += ['--manifest-path', str(args.repo/'capsules/model-provider/Cargo.toml')]
        else:
            command += ['--manifest-path', str(args.repo/'elastos/Cargo.toml'), '-p','elastos-server' if p.get('server') else 'elastos-runtime']

        if p.get('server'): command += ['--features','prototype-agents']
        command += [p['test'],'--','--exact','--nocapture']
        proc = subprocess.run(command, cwd=args.repo if p['provider'] else args.repo/'elastos', env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        (args.output/(label+'.log')).write_text(proc.stdout)
        return proc.returncode, proc.stdout
    with args.lease.open('rb') as lease:
        fcntl.flock(lease, fcntl.LOCK_EX|fcntl.LOCK_NB)
        for p in selected:
            name = p['name']
            if p['test'] not in baselines:
                code, log = run(p, name+'-baseline')
                baselines[p['test']] = code == 0 and '1 passed;' in log
            if not baselines[p['test']]:
                results.append(dict(name=name,result='BLOCKED: baseline failed'))
                print(name, results[-1]['result'], flush=True)
                continue
            originals = {}
            try:
                for path, old, new in p['edits']:
                    path = args.repo/path
                    originals.setdefault(path, path.read_bytes())
                    text = path.read_text()
                    if text.count(old) != 1:
                        raise ValueError('plant anchor count '+str(text.count(old))+': '+str(path))
                    path.write_text(text.replace(old,new))
                code, log = run(p, name+'-plant')
                result = 'KILLED' if code and ('test '+p['test']+' ... FAILED') in log else 'SURVIVED' if code == 0 else 'INVALID: compilation or harness failure'
                results.append(dict(name=name,result=result))
            except ValueError as error:
                results.append(dict(name=name,result='INVALID: '+str(error)))
            finally:
                for path, original in originals.items():
                    path.write_bytes(original)
            print(name, results[-1]['result'], flush=True)
        # Rebuild restored source and recheck every baseline that passed.
        for test in baselines:
            p = next(p for p in selected if p['test']==test)
            code, log = run(p, p['name']+'-restored')
            if baselines[test] and (code != 0 or '1 passed;' not in log):
                results.append(dict(name=p['name']+'-restored', result='INVALID: restored baseline failed'))
    (args.output/'results.json').write_text(json.dumps(results,indent=2)+'\n')
    return 0 if all(r['result']=='KILLED' for r in results) else 1


if __name__ == '__main__':
    sys.exit(main())
