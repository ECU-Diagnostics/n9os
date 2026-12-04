#!/bin/bash
# install-rootfs.sh [--root DIR] [--rollback]  - install B04 rootfs companions into an Arch root (default /).
# Run BY MAIN on the phone (or on a mounted root dir). Idempotent: identical files are skipped.
# Backup of every replaced file: $ROOT/var/lib/n9/b04-backup/<ts>/ + list; --rollback restores the latest backup
# and removes files that did not exist before. Enables n9-bootcount-ok + n9-poweroff-mark (symlinks only).
set -euo pipefail
ROOT=/; RB=0; SRC=$(cd "$(dirname "$0")" && pwd)
while [ $# -gt 0 ]; do case "$1" in --root) ROOT=$2; shift;; --rollback) RB=1;; *) echo "bad arg $1"; exit 2;; esac; shift; done
BK=$ROOT/var/lib/n9/b04-backup
FILES="usr/bin/n9-bootcount usr/bin/n9-charger usr/lib/n9/n9bc.sh usr/lib/systemd/system/n9-bootcount-ok.service
usr/lib/systemd/system/n9-poweroff-mark.service usr/lib/systemd/system/n9-charger.target usr/lib/systemd/system/n9-charger.service"
LINKS="etc/systemd/system/multi-user.target.wants/n9-bootcount-ok.service:/usr/lib/systemd/system/n9-bootcount-ok.service
etc/systemd/system/poweroff.target.wants/n9-poweroff-mark.service:/usr/lib/systemd/system/n9-poweroff-mark.service"
if [ $RB = 1 ]; then
  L=$(ls -1d "$BK"/*/ 2>/dev/null | grep -v rolledback | tail -n1); [ -n "$L" ] || { echo "no backup"; exit 1; }
  while read -r st f; do
    case "$st" in
      new) rm -f "$ROOT/$f"; echo "removed $f";;
      old) cp -a "$L/files/$f" "$ROOT/$f"; echo "restored $f";;
    esac
  done <"$L/list"
  mv "$L" "${L%/}.rolledback"; echo "rollback done ($L)"; exit 0
fi
mkdir -p "$BK"; NB=$(mktemp -d "$BK/$(date +%Y%m%d-%H%M%S).XXXX"); mkdir -p "$NB/files"; : >"$NB/list"; CH=0
for f in $FILES; do
  if [ -e "$ROOT/$f" ] && cmp -s "$SRC/$f" "$ROOT/$f"; then continue; fi
  if [ -e "$ROOT/$f" ]; then mkdir -p "$NB/files/$(dirname "$f")"; cp -a "$ROOT/$f" "$NB/files/$f"; echo "old $f" >>"$NB/list"
  else echo "new $f" >>"$NB/list"; fi
  install -D -m "$(stat -c %a "$SRC/$f")" "$SRC/$f" "$ROOT/$f"; echo "installed $f"; CH=1
done
for l in $LINKS; do
  p=${l%%:*}; t=${l#*:}
  [ "$(readlink "$ROOT/$p" 2>/dev/null)" = "$t" ] && continue
  [ -e "$ROOT/$p" ] || [ -L "$ROOT/$p" ] && { mkdir -p "$NB/files/$(dirname "$p")"; cp -a "$ROOT/$p" "$NB/files/$p"; echo "old $p" >>"$NB/list"; } || echo "new $p" >>"$NB/list"
  mkdir -p "$(dirname "$ROOT/$p")"; ln -sfn "$t" "$ROOT/$p"; echo "enabled $p"; CH=1
done
if [ $CH = 0 ]; then rm -rf "$NB"; echo "already installed, nothing changed"; else echo "backup: $NB"; fi
[ "$ROOT" = / ] && systemctl daemon-reload 2>/dev/null || true
