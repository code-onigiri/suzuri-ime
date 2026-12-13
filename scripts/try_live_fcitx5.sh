#!/usr/bin/env bash
# Instant zero-rebuild live preview of suzuri-ime on NixOS + Fcitx5!
# Keeps hazkey completely intact alongside suzuri.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "[1/3] Building suzuri-server and fcitx5-suzuri with Nix..."
nix build --extra-experimental-features 'nix-command flakes' \
  --no-write-lock-file \
  -o "$ROOT/.nix-server" .#suzuri-server

nix build --extra-experimental-features 'nix-command flakes' \
  --no-write-lock-file \
  -o "$ROOT/.nix-fcitx5" .#fcitx5-suzuri

SOCK="${SUZURI_IME_SOCKET:-${XDG_RUNTIME_DIR:-/tmp}/suzuri-ime.sock}"

echo "[2/3] Starting suzuri-server daemon on $SOCK..."
pkill -x suzuri-server 2>/dev/null || true
sleep 0.1
nohup "$ROOT/.nix-server/bin/suzuri-server" --socket "$SOCK" \
  > "${XDG_RUNTIME_DIR:-/tmp}/suzuri-server.log" 2>&1 &

for _ in $(seq 1 40); do
  if [ -S "$SOCK" ]; then
    break
  fi
  sleep 0.05
done

echo "[3/3] Restarting fcitx5 with fcitx5-suzuri addon loaded alongside system addons..."
FCITX_SYS_LIB="$(dirname "$(readlink -f "$(command -v fcitx5)")")/../lib/fcitx5"
FCITX_SYS_SHARE="$(dirname "$(readlink -f "$(command -v fcitx5)")")/../share"

export FCITX_ADDON_DIRS="$ROOT/.nix-fcitx5/lib/fcitx5:$FCITX_SYS_LIB:/run/current-system/sw/lib/fcitx5"
export XDG_DATA_DIRS="$ROOT/.nix-fcitx5/share:$FCITX_SYS_SHARE:${XDG_DATA_DIRS:-/run/current-system/sw/share}"
export PATH="$ROOT/.nix-server/bin:$PATH"

fcitx5 -r -d
sleep 0.8

echo "Done! Check with:"
echo "  fcitx5-configtool          # 「Suzuri」を入力メソッド一覧に追加"
echo "  fcitx5-remote -s suzuri    # Suzuri へ切替（戻すときは fcitx5-remote -s hazkey）"
echo "  tail -f ${XDG_RUNTIME_DIR:-/tmp}/suzuri-server.log"
