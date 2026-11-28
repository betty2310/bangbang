"""Run each check of the engine. Exit with status 1 when one check fails."""
import subprocess
import sys
from pathlib import Path

CHECKS = ('rng', 'events', 'decimal', 'combat_math', 'geometry', 'protocol', 'tables', 'navigation', 'match')


def main():
    directory = Path(__file__).resolve().parent
    failed = []
    for name in CHECKS:
        command = [sys.executable, '-I', '-B', str(directory / f'check_{name}.py'), *sys.argv[1:]]
        if subprocess.run(command).returncode:
            failed.append(name)
    if failed:
        print('FAILED checks:', ', '.join(failed))
        return 1
    print(f'All {len(CHECKS)} checks are OK.')
    return 0


if __name__ == '__main__':
    sys.exit(main())
