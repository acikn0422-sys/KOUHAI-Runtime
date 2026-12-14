"""Exercise MB-004 with repository-owned fiction only. No network, real input or human consent."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/kouhai-bridge')
    parser.add_argument('--output', type=Path, help='Create a NEW directory for historical synthetic evidence')
    args = parser.parse_args()
    fixture = ROOT / 'examples/bridge/review-story.json'
    original = fixture.read_bytes()
    doc = json.loads(original)
    artifacts = {}
    report = {'fixture_only': True, 'real_chat_imported': False, 'actual_user_consent_recorded': False,
              'automatically_sent': False, 'authorization_origin': 'synthetic_operator_fixture', 'checks': {}}
    with tempfile.TemporaryDirectory(prefix='kouhai-mb004-demo-') as temp:
        scratch = Path(temp).resolve()
        store = scratch / 'store'
        env = dict(os.environ)
        env.pop('KOUHAI_BRIDGE_FAILPOINT', None)

        def run(*parts, error=None, raw=False):
            p = subprocess.run([str(args.binary), *map(str, parts)], capture_output=True, env=env)
            if error:
                assert p.returncode == 2 and not p.stdout, p.stderr
                assert json.loads(p.stderr)['error'] == error, p.stderr
                return error
            assert p.returncode == 0, p.stderr
            return p.stdout if raw else json.loads(p.stdout)

        def request(name, value):
            p = scratch / name
            p.write_text(json.dumps(value, ensure_ascii=False))
            p.chmod(0o600)
            return p

        run('archive-init', store)
        run('archive-import', store, fixture)
        status = run('archive-status', store)
        source = next(m for m in status['mappings'] if m['pointer'] == '/conversations/0/messages/0')
        quote = doc['conversations'][0]['messages'][0]['content'][0]['text'].split('\n')[0]
        p = {'schema': 'kouhai.bridge.candidate.v1', 'example_only': True,
             'claim': '虚构图书馆今天开放。', 'domain': 'reality', 'subject': 'fictional-library',
             'predicate': 'opening-state', 'scope': 'fixture-day', 'value': 'open', 'evidence': 'observed',
             'sensitivity': 'personal', 'valid_until': None,
             'source': {'raw_sha': source['raw_sha'], 'message_pointer': source['pointer'],
                        'version_id': source['version_id'], 'text_block': 0, 'start_byte': 0,
                        'end_byte': len(quote.encode()), 'exact_quote': quote}}
        c = run('candidate-propose', store, request('proposal.json', p))
        ticket = run('candidate-review', store, c['candidate_id'])
        c = run('candidate-confirm', store, request('memory-confirmation.json', {
            'schema': 'kouhai.bridge.confirmation.v1', 'example_only': True, 'actor': 'synthetic_operator',
            'candidate_id': c['candidate_id'], 'expected_revision': c['revision'],
            'review_token': ticket['review_token'], 'bundle_sha': ticket['bundle_sha'], 'exact_claim': p['claim'],
            'decision': 'confirm_for_local_synthetic_memory', 'revoke_conflicting_ids': [], 'grant_store': True,
            'grant_local_recall': True, 'grant_model_load': False, 'grant_export': False}))
        selected = [{'candidate_id': c['candidate_id'], 'expected_revision': c['revision']}]
        cr = {'schema': 'kouhai.bridge.context-request.v1', 'example_only': True,
              'purpose': 'fixture-local-context', 'selected': selected, 'expires_at': int(time.time()) + 3600,
              'budget': {'max_items': 10, 'max_total_bytes': 65536}}
        t = run('context-review', store, request('context-request.json', cr))
        report['checks']['local_confirmation_does_not_grant_export'] = run(
            'context-export', store, t['bundle']['grant_id'], '--format', 'json', error='context_grant_not_found')

        def receipt(t):
            return {'schema': 'kouhai.bridge.context-confirmation.v1', 'example_only': True,
                    'actor': 'synthetic_operator', 'review_token': t['review_token'], 'bundle_sha': t['bundle_sha'],
                    'decision': 'authorize_local_synthetic_context_export',
                    'approved': t['bundle']['authorization_manifest'], 'grant_local_export': True,
                    'grant_model_load': False, 'grant_external_send': False}

        g = run('context-authorize', store, request('context-confirmation.json', receipt(t)))
        gid = g['grant_id']
        artifacts['context-package.json'] = run('context-export', store, gid, '--format', 'json', raw=True)
        artifacts['context-package.md'] = run('context-export', store, gid, '--format', 'markdown', raw=True)
        report['usage'] = t['usage']
        report['grant'] = g
        report['checks']['both_formats_valid_at_export'] = []
        for name, data in artifacts.items():
            path = scratch / name
            path.write_bytes(data)
            report['checks']['both_formats_valid_at_export'].append(run('context-check', store, path))
        report['checks']['budget_matches_actual_bytes'] = (
            t['usage']['total_bytes'] == sum(map(len, artifacts.values())))
        assert report['checks']['budget_matches_actual_bytes']
        cr['budget']['max_total_bytes'] = 1
        small = run('context-review', store, request('small.json', cr))
        report['checks']['oversize_rejected'] = run('context-authorize', store,
            request('oversize-receipt.json', receipt(small)), error='context_budget_exceeded')
        report['checks']['grant_revoke'] = run('context-revoke', store, gid)
        report['checks']['old_copy_invalid_after_revoke'] = run('context-check', store,
            scratch / 'context-package.json', error='context_grant_revoked')
        report['checks']['memory_still_active'] = run('candidate-list', store)[0]['state'] == 'active'
        assert report['checks']['memory_still_active']
        report['checks']['source_unchanged'] = fixture.read_bytes() == original
        assert report['checks']['source_unchanged']
        report['package_hashes'] = {n: hashlib.sha256(b).hexdigest() for n, b in artifacts.items()}
    report['temporary_store_removed'] = not store.exists()
    report['saved_packages_are_historical_revoked_examples'] = True
    if args.output:
        args.output.mkdir(mode=0o700, parents=False, exist_ok=False)
        for name, data in artifacts.items():
            path = args.output / name
            path.write_bytes(data)
            path.chmod(0o600)
        (args.output / 'lifecycle.json').write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')
        (args.output / 'lifecycle.json').chmod(0o600)
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
