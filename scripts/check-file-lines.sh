#!/usr/bin/env bash
# Compatible with macOS Bash 3.2. Limits are inclusive (N lines is allowed).
set -euo pipefail
python3 "$(dirname "$0")/check_file_lines.py" "$@"
