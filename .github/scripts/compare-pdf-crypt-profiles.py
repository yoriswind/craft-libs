"""Compare two uncapped craft-pdf crypt profiles on a single Linux runner."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
from time import perf_counter


HEAD = 'd20d453e936f5f68c4ef28381d873a6a468d6609'
PREFIX = 'integration::crypt::'
SEED = '424242'
TEST = ['test', '--package', 'craft-pdf', '--lib', '--all-features', '--locked', '--offline']
ARMS = {
    'baseline': (0, []),
    'opt-level-1': (1, ['--config', 'profile.dev.package.craft-pdf.opt-level=1']),
}


def run(command, repo, env, log):
    print(f'Running {log.parent.name}/{log.name}: {command}', flush=True)
    start = perf_counter()
    with log.open('w', encoding='utf-8') as handle:
        result = subprocess.run(command, cwd=repo, env=env, stdout=handle, stderr=subprocess.STDOUT)
    elapsed = perf_counter() - start
    output = log.read_text(encoding='utf-8', errors='replace')
    if result.returncode:
        print('\n'.join(output.splitlines()[-80:]), flush=True)
        result.check_returncode()
    print(f'{log.parent.name}/{log.name}: {elapsed:.2f}s', flush=True)
    return elapsed, output


def measure(repo, output, target, env, arm):
    expected, options = ARMS[arm]
    command = ['cargo', *options, *TEST]
    env = dict(env, CARGO_TARGET_DIR=str(target))
    output.mkdir()
    build_time, build = run([*command, '--no-run', '--verbose'], repo, env, output / 'build.log')
    rustc_commands = [line for line in build.splitlines() if 'Running `' in line
                      and '--crate-name craft_pdf ' in line and ' --test ' in line]
    levels = [re.search(r' -C ?opt-level=(\d+)', line) for line in rustc_commands]
    observed = {int(level[1]) if level else 0 for level in levels}
    if observed != {expected}:
        raise RuntimeError(f'{arm}: expected craft-pdf test opt-level {expected}, observed {sorted(observed)}')

    _, listing = run([*command, '--', PREFIX, '--list'], repo, env, output / 'list.log')
    identities = sorted(line.removesuffix(': test') for line in listing.splitlines()
                        if line.startswith(PREFIX) and line.endswith(': test'))
    if not identities or len(set(identities)) != len(identities):
        raise RuntimeError(f'{arm}: expected nonempty unique crypt test identities')
    test_time, results = run([*command, '--', PREFIX], repo, env, output / 'test.log')
    completed = sorted(re.findall(r'^test (' + re.escape(PREFIX) + r'\S+) \.\.\. ok$', results, re.M))
    if completed != identities or f'{len(identities)} passed; 0 failed; 0 ignored' not in results:
        raise RuntimeError(f'{arm}: the exact listed crypt tests did not all pass')
    result = {
        'arm': arm, 'opt_level': expected, 'tests': identities,
        'build_seconds': build_time, 'test_seconds': test_time, 'total_seconds': build_time + test_time,
    }
    (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--target-root', type=Path, required=True)
    args = parser.parse_args()
    repo = args.repo.resolve(strict=True)
    output = args.output.resolve()
    target_root = args.target_root.resolve()
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=repo, text=True).strip()
    status_command = ['git', '--no-optional-locks', 'status', '--porcelain']
    if head != HEAD or subprocess.check_output(status_command, cwd=repo, text=True):
        raise RuntimeError('The reference checkout must be clean at the assigned source head')

    output.mkdir(parents=True, exist_ok=False)
    target_root.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, CARGO_TERM_COLOR='never', CRAFT_HOSTILE_DIVISOR='1', PROPTEST_RNG_SEED=SEED)
    env.pop('PROPTEST_CASES', None)
    host = subprocess.check_output(['rustc', '-vV'], cwd=repo, env=env, text=True)
    triple = next(line.removeprefix('host: ') for line in host.splitlines() if line.startswith('host: '))
    run(['cargo', 'fetch', '--locked', '--target', triple], repo, env, output / 'fetch.log')
    baseline, candidate = [measure(repo, output / arm, target_root / arm, env, arm) for arm in ARMS]
    if candidate['tests'] != baseline['tests']:
        raise RuntimeError('The two profiles ran different crypt test identities')
    if subprocess.check_output(status_command, cwd=repo, text=True):
        raise RuntimeError('The pilot changed the reference checkout')

    summary = {
        'head': head, 'host': triple, 'runner_image': env.get('ImageVersion'),
        'hostile_divisor': 1, 'proptest_seed': int(SEED), 'tests': baseline['tests'],
        'baseline': {key: value for key, value in baseline.items() if key != 'tests'},
        'candidate': {key: value for key, value in candidate.items() if key != 'tests'},
        'seconds_saved': baseline['total_seconds'] - candidate['total_seconds'],
    }
    encoded = json.dumps(summary, indent=2)
    (output / 'comparison.json').write_text(encoded + '\n', encoding='utf-8')
    print(encoded, flush=True)


if __name__ == '__main__':
    main()
