#!/usr/bin/env bash
set -euo pipefail

cargo uninstall radiod
cargo uninstall radioctl

systemctl --user stop radiod 2>/dev/null || true
systemctl --user disable radiod 2>/dev/null || true

rm -f ~/.config/systemd/user/radiod.service

systemctl --user daemon-reload

echo "Done."
