#!/usr/bin/env python3
"""Check application Rust file sizes; do not walk vendor or generated trees."""
import os
from pathlib import Path
import sys


def check(root, default, overrides):
    violations = []
    for base in (root / 'main/src', root / 'crates'):
        for directory, dirs, files in os.walk(base):
            dirs[:] = [name for name in dirs if name not in ('vendor', 'target')]
            for name in sorted(files):
                if not name.endswith('.rs'):
                    continue
                path = Path(directory) / name
                rel = path.relative_to(root).as_posix()
                with path.open('rb') as source:
                    count = sum(1 for _ in source)
                limit = overrides.get(rel, default)
                if count > limit:
                    violations.append((rel, count, limit))
    return sorted(violations)


def main():
    try:
        default = int(os.getenv('SOFT_LIMIT', '4000'))
        overrides = {}
        for item in filter(None, os.getenv('MAX_FILE_LIMIT', '').split(':')):
            name, value = item.rsplit('=', 1)
            overrides[name] = int(value)
        if min([default, *overrides.values()]) <= 0:
            raise ValueError('limits must be positive')
    except ValueError as error:
        print(f'[check-file-lines] invalid configuration: {error}', file=sys.stderr)
        return 2
    violations = check(Path(__file__).resolve().parent.parent, default, overrides)
    for path, count, limit in violations:
        print(f'[check-file-lines] {path}: {count} lines (> {limit})')
    print(f'[check-file-lines] {len(violations)} file(s) exceed their limit')
    return int(bool(violations))


if __name__ == '__main__':
    sys.exit(main())
