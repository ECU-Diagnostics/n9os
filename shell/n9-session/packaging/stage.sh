#!/bin/sh
# Сборка каталога пакета n9os из готовых бинарей aarch64.
# Корень worktree — на два уровня выше: packaging → n9-session → repo root.
# Бинарь: $N9_RELEASE_DIR/<имя>, если каталог задан; иначе $root/<крейт>/dist/<имя>.
# n9-switch, юниты и конфиги уже лежат здесь и из dist/ не копируются.
# Дальше пакет собирает интегратор (makepkg на ПК). На телефон не ставить.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
# Имена, которые при наличии файла кладутся в bin/. n9-notifyctl идёт в extra/.
CRATES="n9-comp n9-shell n9-notifyd n9-powerd n9-lock n9-keyboard n9-polkit n9-dialer n9-sms n9-settings n9-clock"

bad_elf=0
missing_req=0

rm -rf "$here/bin" "$here/extra"
mkdir -p "$here/bin" "$here/extra"

cp "$here/files/org.freedesktop.Notifications.service" "$here/extra/org.freedesktop.Notifications.service"
echo "ok   org.freedesktop.Notifications.service -> extra/"

resolve() {
  if [ -n "${N9_RELEASE_DIR:-}" ]; then
    echo "$N9_RELEASE_DIR/$1"
  else
    echo "$root/$2/dist/$1"
  fi
}

check_elf() {
  src=$1
  if command -v file >/dev/null 2>&1; then
    info=$(file -b "$src") || info=""
    echo "file: $src: $info"
    case $info in
      "ELF 64-bit LSB"*"aarch64"*) return 0 ;;
    esac
    echo "stage: не ELF aarch64: $src" >&2
    return 1
  fi
  if command -v readelf >/dev/null 2>&1; then
    info=$(readelf -h "$src") || info=""
    printf '%s\n' "$info"
    if printf '%s\n' "$info" | grep -q 'Class:[[:space:]]*ELF64' \
      && printf '%s\n' "$info" | grep -q 'little endian' \
      && printf '%s\n' "$info" | grep -q 'Machine:[[:space:]]*AArch64'
    then
      return 0
    fi
    echo "stage: не ELF aarch64: $src" >&2
    return 1
  fi
  echo "stage: нет file и readelf для $src" >&2
  return 1
}

# name crate required dest kind(elf|text)
take() {
  name=$1
  crate=$2
  required=$3
  dest=$4
  kind=$5
  src=$(resolve "$name" "$crate")
  if [ ! -f "$src" ]; then
    if [ "$required" = 1 ]; then
      echo "НЕТ  $name (обязательный бинарь)" >&2
      missing_req=1
    else
      echo "НЕТ  $name (предупреждение: пакет компонента не соберётся)" >&2
    fi
    return 0
  fi
  if [ "$kind" = elf ]; then
    if ! check_elf "$src"; then
      bad_elf=1
      return 0
    fi
  fi
  cp "$src" "$here/$dest/$name"
  echo "ok   $name -> $dest/"
}

take n9-session n9-session 1 bin elf
for c in $CRATES; do
  req=0
  case $c in
    n9-notifyd|n9-powerd) req=1 ;;
  esac
  take "$c" "$c" "$req" bin elf
done
take n9-notifyctl n9-notifyd 0 extra elf

pam=$(resolve pam.d-n9-lock n9-lock)
if [ -f "$pam" ]; then
  cp "$pam" "$here/extra/pam.d-n9-lock"
  echo "ok   pam.d-n9-lock -> extra/"
else
  echo "НЕТ  pam.d-n9-lock (предупреждение)" >&2
fi

echo "конфиги остаются в $here: n9-switch, greetd-n9.toml, etc, systemd-user"

if [ "$bad_elf" -ne 0 ]; then
  echo "stage: отказ, найден не ELF aarch64" >&2
  exit 1
fi
if [ "$missing_req" -ne 0 ]; then
  echo "stage: нет n9-session, n9-notifyd или n9-powerd" >&2
  exit 2
fi
echo "stage: готово"
