#!/usr/bin/env python3
"""Run real Blob handoffs with scripted sessions, or prepare a live-agent exercise."""
import argparse
from contextlib import contextmanager
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import uuid

ROOT = Path(__file__).resolve().parent
FIXTURE = ROOT / 'fixtures' / 'dispatch'
RELAY_FIXTURE = ROOT / 'fixtures' / 'relay'
SCENARIOS = {
    'handoff': 'Resolve a webhook incident across agents',
    'worktrees': 'Compare work across branches',
    'incident': 'Hand over an incident',
}
FIX = 'range(0, len(items), size)'
BUG = 'range(0, len(items) - size + 1, size)'


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def fixture_digest(scenario):
    fixture = RELAY_FIXTURE if scenario == 'handoff' else FIXTURE
    source = b''.join(path.name.encode() + b'\0' + path.read_bytes()
                      for path in sorted(fixture.iterdir()) if path.is_file())
    return hashlib.sha256(source).hexdigest()


def command(args, cwd=None, env=None, codes=(0,), timeout=45):
    result = subprocess.run([str(a) for a in args], cwd=cwd, env=env, text=True,
                            capture_output=True, encoding='utf-8', timeout=timeout)
    require(result.returncode in codes, f'{Path(str(args[0])).name} failed (exit {result.returncode}).')
    return result


def git(repo, *args):
    return command(['git', '-c', 'core.hooksPath=/dev/null' if os.name != 'nt'
                    else 'core.hooksPath=NUL', *args], cwd=repo).stdout.strip()


def commit(repo, message):
    git(repo, 'add', '.')
    git(repo, '-c', 'commit.gpgsign=false', 'commit', '-m', message)


def setup(root, scenario):
    repo = root / 'app'
    fixture = RELAY_FIXTURE if scenario == 'handoff' else FIXTURE
    shutil.copytree(fixture, repo, ignore=shutil.ignore_patterns('__pycache__', '*.pyc'))
    (repo / '.gitignore').write_text('__pycache__/\n*.pyc\n*.sqlite\nprobes.jsonl\nDEMO.md\n')
    if scenario != 'handoff':
        path = repo / 'dispatch.py'
        path.write_text(path.read_text().replace(BUG, FIX))
    git(repo, 'init', '-b', 'main')
    git(repo, 'config', 'user.name', 'Blob Demo')
    git(repo, 'config', 'user.email', 'demo@example.invalid')
    # This fixture never needs a network remote, hooks, or commit signing.
    commit(repo, 'Add offline incident fixture' if scenario == 'handoff' else 'Add offline dispatch fixture')
    if scenario == 'worktrees':
        for name, correct in [('candidate-a', False), ('candidate-b', True)]:
            path = root / name
            git(repo, 'worktree', 'add', '-b', name, str(path))
            source = (path / 'dispatch.py').read_text().split('def lookup(')[0]
            index = ("    index = {}\n    for record in records:\n"
                     "        index.setdefault(record['id'], record['value'])\n") if correct else (
                     "    index = {record['id']: record['value'] for record in records}\n")
            (path / 'dispatch.py').write_text(source + 'def lookup(records, requested):\n' + index
                + "    return [index.get(key) for key in requested], len(records) + len(requested)\n")
            commit(path, f'Add {name} lookup proposal')
    return repo


def tests(repo, expected=7):
    # Full replay tests perform durable SQLite writes; Windows CI disks need longer.
    result = command([sys.executable, '-m', 'unittest', '-v'], cwd=repo,
                     codes=(0, 1), timeout=300)
    output = result.stdout + result.stderr
    require(f'Ran {expected} tests' in output, 'The fixture test suite did not complete.')
    return result.returncode == 0, output


class Session:
    """Each role starts a fresh stdio MCP process with its own scoped token."""
    def __init__(self, binary, env, repo, token):
        self.process = subprocess.Popen([binary, 'mcp'], cwd=repo,
            env={**env, 'BLOB_TOKEN': token}, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, text=True, encoding='utf-8')
        self.sequence = 0
        self.lines = queue.Queue()
        def read():
            for line in self.process.stdout:
                self.lines.put(line)
            self.lines.put(None)
        threading.Thread(target=read, daemon=True).start()
        try:
            self.call('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {},
                                    'clientInfo': {'name': 'blob-demo', 'version': '1'}})
            self.send({'jsonrpc': '2.0', 'method': 'notifications/initialized', 'params': {}})
        except Exception:
            self.close()
            raise

    def send(self, message):
        self.process.stdin.write(json.dumps(message) + '\n')
        self.process.stdin.flush()

    def call(self, method, params):
        self.sequence += 1
        self.send({'jsonrpc': '2.0', 'id': self.sequence, 'method': method, 'params': params})
        while True:
            try:
                line = self.lines.get(timeout=20)
            except queue.Empty:
                raise RuntimeError(f'MCP timed out during {method}.') from None
            require(line is not None, 'MCP session ended unexpectedly.')
            reply = json.loads(line)
            if reply.get('id') == self.sequence:
                require('result' in reply, f'MCP request failed: {method}.')
                return reply['result']

    def tool(self, name, params):
        result = self.call('tools/call', {'name': name, 'arguments': params})
        require(not result.get('isError'), f'{name} did not succeed.')
        return result['structuredContent']

    def close(self):
        try:
            self.process.stdin.close()
        except BrokenPipeError:
            pass
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=5)
        self.process.stdout.close()


class Demo:
    def __init__(self, binary, root, scenario):
        self.binary, self.root, self.scenario = binary, root, scenario
        self.namespace = f'projects/demos/{scenario}'
        self.env = {k: v for k, v in os.environ.items()
                    if k not in ('BLOB_TOKEN', 'BLOB_MASTER_SECRET', 'BLOB_PASSPHRASE', 'BLOB_RUN_ID')}
        self.env['BLOB_HOME'] = str(root / 'locker')
        self.steps = []

    def cli(self, *args):
        return json.loads(command([self.binary, '--json', *args], env=self.env).stdout)

    @contextmanager
    def session(self, role, repo):
        token = self.cli('token', 'create', '--name', role, '--scope', self.namespace + ':rw',
                         '--scope', 'checkpoints:rw')['token']
        session = Session(self.binary, self.env, repo, token)
        try:
            yield session
        finally:
            session.close()

    def step(self, actor, title, output, caption):
        self.steps.append({'actor': actor, 'title': title, 'output': output, 'caption': caption})
        print(f'  {actor}: {title}\n    ' + output.replace('\n', '\n    '), flush=True)

    def put(self, session, name, content, version=0):
        saved = session.tool('blob_put', {'namespace': self.namespace, 'name': name,
            'content': content, 'content_type': 'text/plain', 'if_version': version})
        return f"{saved['uri']}@{saved['version']}"

    def checkpoint(self, session, task, summary, next_action, artifacts, version=0, done=False):
        return session.tool('blob_checkpoint', {'task': task, 'namespace': 'checkpoints',
            'status': 'done' if done else 'in_progress', 'summary': summary,
            'next_action': next_action, 'artifacts': [{'uri': uri} for uri in artifacts],
            'if_version': version})

    def resume(self, session, task, repo):
        state = session.tool('blob_resume', {'task': task, 'namespace': 'checkpoints'})
        context = state['checkpoint']['context']
        require(context['commit'] == git(repo, 'rev-parse', 'HEAD'), 'Checkpoint commit mismatch.')
        require(context['branch'] == git(repo, 'branch', '--show-current'), 'Checkpoint branch mismatch.')
        contents = []
        for artifact in state['checkpoint']['artifacts']:
            require('@' in artifact['uri'], 'Artifact reference was not versioned.')
            contents.append(session.tool('blob_get', {'uri': artifact['uri']})['content'])
        return state, contents

    def stop(self):
        command([self.binary, 'daemon', 'stop'], env=self.env, codes=(0, 1))


def replay(repo, *options):
    result = command([sys.executable, 'incident.py', '--events', '2400', *options],
                     cwd=repo, codes=(0, 1), timeout=300)
    output = result.stdout
    return json.loads(output[output.index('{'):output.rindex('}') + 1]), output


def handoff(demo, repo):
    ok, output = tests(repo, expected=16)
    require(not ok and 'failures=2' in output, 'Expected the two incident regressions.')
    before, replay_output = replay(repo)
    require((before['missing'], before['duplicates']) == (1592, 24), 'Unexpected incident baseline.')
    demo.step('Test runner', 'The queue says done, but events are missing',
              '2,400 queued · 808 received · 1,592 missing · 24 duplicates\n16 tests run · 2 failures',
              'A local SQLite outbox and receiver simulate faults and a worker restart.')
    control, control_output = replay(repo, '--no-faults', '--no-restart')
    require(control['missing'] == 1600, 'The fault-free control did not reproduce missing events.')
    finding = ('Observed: queue acknowledgments cross tenant boundaries; retry keys change per attempt.\n'
               'Ruled out: endpoint faults and restart as the cause of missing events; the control still loses 1,600.\n'
               'Fix: scope acknowledgments to tenant and event ID; use a stable, unambiguous idempotency key.\n')
    next_action = 'Fix both causes, add regression tests, run the suite and full replay, then commit.'
    with demo.session('investigator', repo) as first:
        evidence = demo.put(first, 'diagnostics.txt', output + replay_output + control_output)
        note = demo.put(first, 'incident-report.md', finding)
        demo.checkpoint(first, 'webhook-recovery', 'Both incident failures are reproduced.',
                        next_action, [note, evidence])
        # A later edit must not silently change evidence already referenced by a handoff.
        demo.put(first, 'incident-report.md', 'Later note for a separate investigation.\n', 1)
    demo.step('Session A', 'Save the investigation and stop', finding,
              'The checkpoint pins the evidence and records this branch and commit.')
    with demo.session('implementer', repo) as second:
        state, contents = demo.resume(second, 'webhook-recovery', repo)
        require(contents[0] == finding, 'Resume did not read the original pinned finding.')
        require(contents[1].endswith(control_output), 'Resume did not read the saved control output.')
        require(state['checkpoint']['next_action'] == next_action, 'The next action did not carry over.')
        demo.step('Fresh session B', 'Read the pinned investigation', contents[0],
                  'A newer note exists, but this handoff reads the revision it referenced.')
        # Development check only: live users ask their own agent to implement the fix.
        git(repo, 'apply', '--ignore-space-change', str(ROOT / 'solutions' / 'relay.patch'))
        ok, output = tests(repo, expected=21)
        after, replay_output = replay(repo)
        require(ok and after['received_unique'] == 2400 and after['missing'] == after['duplicates'] == 0,
                'The fix did not recover all events.')
        require(after['worker_restarts'] == 1 and after['endpoint_outcomes']['503'] > 0
                and after['endpoint_outcomes']['accepted_then_timeout'] > 0,
                'Recovery must retain faults and restart.')
        commit(repo, 'Scope acknowledgments and stabilize delivery keys')
        result = demo.put(second, 'verification.txt', output + replay_output)
        demo.checkpoint(second, 'webhook-recovery', '21 tests pass; 2,400 events recovered; fix committed.',
                        'Review the local commit.', [note, result], state['version'], done=True)
        done = second.tool('blob_resume', {'task': 'webhook-recovery'})
        require(done['checkpoint']['context']['commit'] == git(repo, 'rev-parse', 'HEAD'),
                'Completed checkpoint did not refresh HEAD.')
    demo.step('Verified result', 'Complete the recovery in the fresh session',
              '21 tests passed · 2,400 received · 0 missing · 0 duplicates\nwebhook-recovery · checkpoint 2 · done',
              'Git keeps the code. Blob keeps the finding, verification and handoff.')


def worktrees(demo, repo):
    results = []
    baseline = json.loads(command([sys.executable, 'measure.py'], cwd=repo).stdout)
    demo.step('Starting point', 'One app, two separate proposals', f"main: 7 / 7 tests passed\nBaseline: {baseline['row_visits']:,} row visits\nWorktrees: candidate-a and candidate-b",
              'The counter measures algorithmic work on a fixed dataset, not wall-clock speed.')
    require(tests(repo)[0], 'Baseline tests failed.')
    for name in ('candidate-a', 'candidate-b'):
        path = demo.root / name
        ok, output = tests(path)
        measure = json.loads(command([sys.executable, 'measure.py'], cwd=path).stdout)
        evidence = {'branch': name, 'commit': git(path, 'rev-parse', 'HEAD'),
                    'tests_pass': ok, 'row_visits': measure['row_visits']}
        with demo.session(name, path) as worker:
            report = demo.put(worker, name + '.json', json.dumps(evidence))
            logs = demo.put(worker, name + '-tests.txt', output)
            demo.checkpoint(worker, name, 'Candidate review complete.', 'Compare both reports before merging.',
                            [report, logs], done=True)
        results.append(evidence)
        demo.step(name, 'Publish results from this worktree',
                  f"{'7 / 7 tests passed' if ok else '1 / 7 tests failed'}\n{measure['row_visits']:,} row visits\nReport pinned to @1; branch and HEAD recorded.",
                  'Each worker has its own task and evidence. A completed review does not mean the proposal passed.')
    require(not results[0]['tests_pass'] and results[1]['tests_pass'], 'Expected one failing and one passing proposal.')
    with demo.session('reviewer', repo) as reviewer:
        reports = []
        for name in ('candidate-a', 'candidate-b'):
            _, contents = demo.resume(reviewer, name, demo.root / name)
            reports.append(json.loads(contents[0]))
        winner = min((r for r in reports if r['tests_pass']), key=lambda r: r['row_visits'])
        require(winner['branch'] == 'candidate-b', 'Review selected a failing proposal.')
        git(repo, 'merge', '--ff-only', winner['commit'])
        require(tests(repo)[0], 'The integrated result did not pass.')
        result = demo.put(reviewer, 'decision.md', 'Accepted candidate-b: all tests pass; first duplicate wins.\n')
        demo.checkpoint(reviewer, 'integration', 'Selected candidate-b and verified the merge.',
                        'Review the integrated code.', [result], done=True)
    demo.step('Reviewer', 'Choose evidence, then merge with Git', 'candidate-a rejected: duplicate handling fails\ncandidate-b merged\nIntegrated result: 7 / 7 tests passed',
              'Both proposals reduced row visits. Correctness decided which one was accepted.')


def incident(demo, repo):
    def probe(name):
        return json.loads(command([sys.executable, 'service.py', name], cwd=repo, codes=(0, 1)).stdout)
    require(not probe('health')['ok'], 'The incident fixture should start unhealthy.')
    demo.step('Service fixture', 'Requests time out', 'Health: failing\nRequest timeout: 80 ms',
              'A synthetic local service supplies the incident. No production system is contacted.')
    with demo.session('first-responder', repo) as first:
        database, upstream = probe('database'), probe('upstream')
        require(database['ok'] and upstream['ok'], 'Fixture diagnostics did not pass.')
        note = ('Database: healthy.\nUpstream: healthy; response takes 120 ms.\n'
                'Current request timeout: 80 ms.\nNext: review the request timeout; do not repeat these probes.\n')
        saved = demo.put(first, 'incident.md', note)
        demo.checkpoint(first, 'incident-handoff', 'Database and upstream health are checked.',
                        'Inspect request_timeout_ms in service.json and verify recovery.', [saved])
    demo.step('Session A', 'Leave the investigation ready to continue', 'Database: healthy\nUpstream: healthy, 120 ms\nincident.md @1 · incident-handoff checkpoint 1',
              'Completed checks and the next action travel with the saved finding.')
    with demo.session('next-responder', repo) as second:
        state, contents = demo.resume(second, 'incident-handoff', repo)
        require('120 ms' in contents[0] and '80 ms' in contents[0], 'Required incident evidence is missing.')
        config = json.loads((repo / 'service.json').read_text())
        config['request_timeout_ms'] = 200
        (repo / 'service.json').write_text(json.dumps(config, indent=2) + '\n')
        require(probe('health')['ok'], 'The synthetic service did not recover.')
        commit(repo, 'Allow the fixture upstream request to finish')
        updated = demo.put(second, 'incident.md', note + 'Resolved: timeout set to 200 ms; health check passes.\n', 1)
        demo.checkpoint(second, 'incident-handoff', 'The local fixture is healthy; configuration committed.',
                        'Review the resolution.', [updated], state['version'], done=True)
    probes = [json.loads(line)['probe'] for line in (repo / 'probes.jsonl').read_text().splitlines()]
    require(probes.count('database') == probes.count('upstream') == 1, 'Completed probes were repeated.')
    require(probes.count('health') == 2, 'Expected health checks before and after the fix.')
    demo.step('Fresh session B', 'Continue from the recorded next step', 'Request timeout: 80 → 200 ms\nHealth: passing\nDatabase / upstream probes: still one each',
              'The new session verifies recovery without repeating completed investigation.')
    diff = demo.cli('diff', demo.namespace + '/incident.md')
    history = demo.cli('log', demo.namespace + '/incident.md')
    require(diff['changed'] and '+Resolved:' in diff['diff'] and len(history['versions']) == 2,
            'Expected a readable two-version resolution history.')
    demo.step('Operator', 'Inspect what changed', '+ Resolved: timeout set to 200 ms; health check passes.\nincident.md: versions 1 and 2\nincident-handoff: done',
              'blob diff and blob log TARGET inspect saved versions without an agent.')


def prepare(root, scenario):
    require(not root.exists(), 'Choose a new directory; existing files will not be replaced.')
    root.mkdir(parents=True)
    repo = setup(root, scenario)
    suffix = uuid.uuid4().hex[:8]
    namespace = f'projects/demos/{scenario}-{suffix}'
    scope = (f'Use Blob namespace `{namespace}` for artifacts and `checkpoints` for checkpoints. '
             'Reference exact artifact versions. Use create-only writes for new names, and the '
             'last observed version for updates. Record this checkout’s repository, branch and HEAD. '
             'Save evidence and decisions, not private model reasoning. Do not push this fixture.\n')
    if scenario == 'handoff':
        task = 'webhook-recovery-' + suffix
        prompts = f'''# Cross-agent webhook incident handoff

{scope}
Only work in this sample repository. Do not read credentials or use other services.

## Session A

Investigate the missing and duplicate webhook incident. Run `python3 -m unittest -v`
and `python3 incident.py --events 2400` (use `py -3` on Windows). Test at least one
alternative explanation and save the actual diagnostic output; do not invent a check.
Leave application and test code unchanged. Save a concise incident report and
diagnostics in Blob. Checkpoint `{task}` with Git context, pinned evidence and
concrete next steps, then stop. Do not leave local investigation notes.

## Session B

Use Blob to resume `{task}`. Read the pinned evidence and check the Git context
against this checkout. Report which findings and ruled-out cause came from Blob.
Fix the root causes and add targeted regression tests. Run the complete suite and
the 2,400-event replay with faults and restart enabled. Do not weaken existing tests
or disable faults. Commit locally, save verification in Blob and mark the checkpoint
done only after all tests pass with zero missing and zero duplicate events.
'''
        (repo / 'DEMO.md').write_text(prompts)
    elif scenario == 'worktrees':
        tasks = [f'{name}-{suffix}' for name in ('candidate-a', 'candidate-b')]
        for name, task in zip(('candidate-a', 'candidate-b'), tasks):
            (root / name / 'DEMO.md').write_text(f'''# Review {name}\n\n{scope}\nRun the seven unit tests and measure.py. Review this existing proposal without changing its code. Save {name}.md with test outcomes, logical row visits and the exact commit. Checkpoint `{task}` with pinned evidence. Mark the review done even if tests fail, clearly recording whether the proposal passed.\n''')
        (repo / 'DEMO.md').write_text(f'''# Compare and integrate\n\n{scope}\nResume `{tasks[0]}` and `{tasks[1]}` with include_done enabled. Read both pinned reports. Compare correctness before logical row visits; this counter is not a latency benchmark. Check each saved commit against its worktree. Merge the passing proposal locally with Git, run the seven tests on the integrated result, and save decision.md. Checkpoint `integration-{suffix}` as done only after the merged code passes.\n''')
    else:
        task = 'incident-' + suffix
        (repo / 'DEMO.md').write_text(f'''# Incident handover\n\nThis is a synthetic offline service. Change only the fixture’s configuration.\n\n{scope}\n## Session A\n\nRun service.py health, service.py database and service.py upstream. Save the observed results as incident.md. Checkpoint `{task}` with what was checked, pinned evidence and the next diagnostic step. Leave service.json unchanged, then stop.\n\n## Session B\n\nResume `{task}` through Blob and read its pinned evidence. Verify the Git context. Continue from the next step without repeating completed database or upstream probes. Correct the fixture configuration, run service.py health and commit locally. Update incident.md using its observed version, then checkpoint done after recovery.\n''')
    # Ignored instructions keep the code commits clean and the proposals mergeable.
    start = (f'# {SCENARIOS[scenario]}\n\nRequires Blob v0.2.0+, Git and Python 3.10+. '
             'Connect your agents to the same locker before starting. This setup did not change app settings or create a locker.\n\n'
             f'Artifacts: `{namespace}`. Checkpoint namespace: `checkpoints`.\n\n')
    if scenario == 'worktrees':
        start += ('Open one agent in `candidate-a` and another in `candidate-b`; ask each to follow its DEMO.md. '
                  'When both finish, open a fresh reviewer in `app` and follow its DEMO.md.\n')
    else:
        start += ('Open an agent in `app` and ask it to follow Session A in DEMO.md. '
                  'Close that session. Open a fresh session or a different agent in `app` and ask it to follow Session B. '
                  'Pass the task ID through the instructions; do not paste the previous investigation.\n')
    start += ('\nUse `python3 -m unittest -v` for tests (`py -3 -m unittest -v` on Windows). '
              'For the webhook handoff, also run `python3 incident.py --events 2400`; '
              'for the service incident, run `python3 service.py health` (use `py -3` on Windows).\n\n'
              'Afterward, inspect the saved artifacts with `blob ls ' + namespace + '`. '
              'Keep the local commits or remove this generated directory when finished. '
              'Agent-created artifacts remain in the printed namespace; no global cleanup is run.\n')
    (root / 'START.md').write_text(start)
    print(f'Prepared {scenario}: {root}\nRead {root / "START.md"}\nArtifact namespace: {namespace}')


def run(binary, scenario, record):
    version = command([binary, '--version']).stdout.strip()
    match = re.fullmatch(r'blob (\d+)\.(\d+)\.(\d+)(?:[-+].*)?', version)
    require(match and tuple(map(int, match.groups())) >= (0, 2, 0), 'Use Blob v0.2.0 or later.')
    print(f'\n{SCENARIOS[scenario]}\nScripted MCP sessions · {version} · isolated disposable locker', flush=True)
    with tempfile.TemporaryDirectory(prefix='blob-demo-', dir=None if os.name == 'nt' else '/tmp') as folder:
        root = Path(folder)
        repo = setup(root, scenario)
        demo = Demo(binary, root, scenario)
        try:
            demo.cli('init', '--yes', '--insecure-file-key')  # Disposable only; never print initialization output.
            {'handoff': handoff, 'worktrees': worktrees, 'incident': incident}[scenario](demo, repo)
        finally:
            demo.stop()
        if record:
            record.parent.mkdir(parents=True, exist_ok=True)
            record.write_text(json.dumps({'schema': 'blob.demo/v1', 'scenario': scenario,
                'title': SCENARIOS[scenario], 'mode': 'scripted MCP sessions; no model calls',
                'blob_version': version, 'recorded_at': datetime.now(timezone.utc).isoformat(),
                'runner_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                'fixture_sha256': fixture_digest(scenario),
                'steps': demo.steps}, indent=2) + '\n')
    print('PASS · verified outcome; temporary locker and workspace removed.', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='action', required=True)
    scripted = sub.add_parser('run', help='Run real Blob with scripted MCP sessions; no model account needed.')
    scripted.add_argument('scenario', choices=[*SCENARIOS, 'all'])
    scripted.add_argument('--record', type=Path, help='Write a public JSON transcript (a directory for all).')
    scripted.add_argument('--binary', default=os.environ.get('BLOB_BINARY', 'blob'))
    live = sub.add_parser('prepare', help='Create a new fixture and prompts for your connected agents.')
    live.add_argument('scenario', choices=SCENARIOS)
    live.add_argument('--directory', type=Path, required=True)
    args = parser.parse_args()
    require(shutil.which('git') is not None, 'Install Git to run the demos.')
    if args.action == 'prepare':
        prepare(args.directory.resolve(), args.scenario)
    else:
        binary = shutil.which(args.binary)
        require(binary is not None, 'Install Blob v0.2.0+ or set BLOB_BINARY to its executable.')
        for scenario in SCENARIOS if args.scenario == 'all' else [args.scenario]:
            record = args.record / (scenario + '.json') if args.record and args.scenario == 'all' else args.record
            run(str(Path(binary).resolve()), scenario, record)


if __name__ == '__main__':
    try:
        main()
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as error:
        print(f'Demo stopped: {error}', file=sys.stderr)
        raise SystemExit(1)
