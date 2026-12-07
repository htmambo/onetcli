#!/usr/bin/env python3
"""Record repeatable command wall time and exit status as JSON (no speedup claims)."""
import argparse
import json
import platform
import statistics
import subprocess
import time
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument('--runs', type=int, default=5)
parser.add_argument('--output', type=Path, required=True)
parser.add_argument('command', nargs=argparse.REMAINDER)
args = parser.parse_args()
command = args.command[1:] if args.command[:1] == ['--'] else args.command
if not command or args.runs < 1:
    parser.error('positive runs and command required')
records = []
args.output.parent.mkdir(parents=True, exist_ok=True)
for run in range(args.runs):
    start = time.perf_counter()
    log = args.output.with_suffix(f'.run-{run + 1}.log')
    with log.open('wb') as stream:
        result = subprocess.run(command, stdout=stream, stderr=subprocess.STDOUT)
    records.append({'wall_ms': (time.perf_counter() - start) * 1000,
                    'exit_code': result.returncode, 'log': str(log)})
    if result.returncode:
        break
values = sorted(item['wall_ms'] for item in records)
report = {'schema': 1, 'platform': platform.platform(), 'command': command,
          'runs': records, 'median_ms': statistics.median(values),
          'p95_ms': values[max(0, (95 * len(values) + 99) // 100 - 1)],
          'all_passed': len(records) == args.runs and all(item['exit_code'] == 0 for item in records)}
args.output.write_text(json.dumps(report, indent=2) + '\n')
print(json.dumps(report, indent=2))
raise SystemExit(0 if report['all_passed'] else 1)
