#!/usr/bin/env bash
# Short alias for scripts/dist-install.sh ("build + install" like the old pnpm script).
exec "$(dirname "$0")/dist-install.sh" "$@"
