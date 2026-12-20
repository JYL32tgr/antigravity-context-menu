#!/usr/bin/env bash
set -euo pipefail

TARGET_DIR="${HOME}/.gemini/config/plugins/context-menu"
if command -v pkill >/dev/null 2>&1; then
  pkill -f "context-menu-daemon" 2>/dev/null || true
fi
rm -rf "${TARGET_DIR}"
rm -f "${TMPDIR:-/tmp}"/agy-smart-context-menu-lease-*.json
echo "Uninstalled ${TARGET_DIR} cleanly. Restart Antigravity to remove any active injected DOM."
