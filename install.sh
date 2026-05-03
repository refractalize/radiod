#!/usr/bin/env bash
set -euo pipefail

cargo install --path radiod
cargo install --path radioctl

install -Dm644 contrib/radiod.service ~/.config/systemd/user/radiod.service

systemctl --user daemon-reload
systemctl --user enable --now radiod.service

echo "Done. Use 'radioctl open-uri <url>' to start playing."
