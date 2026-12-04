#!/bin/sh
# Проверка исходников пакета без сети.
# Без bin/ — только структура. Если bin/ уже собран stage.sh — ещё и ELF aarch64.
set -eu
cd "$(dirname "$0")"

die() { echo "verify: $*" >&2; exit 1; }

[ -f PKGBUILD ] || die "нет PKGBUILD"
[ -f stage.sh ] || die "нет stage.sh"
[ -f n9-session.install ] || die "нет n9-session.install"
[ -f n9-switch ] || die "нет n9-switch"
[ -f greetd-n9.toml ] || die "нет greetd-n9.toml"
[ -f DEPLOY.md ] || die "нет DEPLOY.md"
[ -f etc/session.conf ] || die "нет etc/session.conf"
[ -f etc/session.env ] || die "нет etc/session.env"
[ -f etc/xdg-desktop-portal/n9-portals.conf ] || die "нет n9-portals.conf"
grep -q "^QT_QPA_PLATFORMTHEME=kde$" etc/session.env || die "session.env: нет QT_QPA_PLATFORMTHEME"
[ -f files/org.freedesktop.Notifications.service ] || die "нет dbus service"
[ -f .gitignore ] || die "нет .gitignore"

[ -x prewarm/n9-prewarm ] || die "нет prewarm/n9-prewarm"
bash -n prewarm/n9-prewarm || die "синтаксис n9-prewarm"
for l in libgtk-4 libadwaita libvte-2.91-gtk4 libpango libcairo; do grep -q "$l" prewarm/n9-prewarm || die "prewarm без $l"; done
grep -q 'Adwaita/icon-theme.cache' prewarm/n9-prewarm || die "prewarm без Adwaita cache"
grep -q '^NO_AT_BRIDGE=1$' environment.d/50-n9-a11y.conf || die "нет NO_AT_BRIDGE"
grep -q '^GTK_A11Y=none$' environment.d/50-n9-a11y.conf || die "нет GTK_A11Y"
grep -q '^OnBootSec=' systemd-system/n9-prewarm.timer || die "таймер без OnBootSec"
grep -q 'WantedBy=timers.target' systemd-system/n9-prewarm.timer || die "таймер без WantedBy"
grep -q 'usr/lib/environment.d/50-n9-a11y.conf' PKGBUILD || die "PKGBUILD не ставит environment.d"
grep -F -q -x 'bin/' .gitignore || die ".gitignore: нет bin/"
grep -F -q -x '*.pkg.tar*' .gitignore || die ".gitignore: нет *.pkg.tar*"

grep -q '^pkgbase=n9os$' PKGBUILD || die "pkgbase"
grep -q '^pkgver=0.3.0$' PKGBUILD || die "pkgver не 0.3.0"
grep -q 'install=n9-session.install' PKGBUILD || die "нет install-скрипта"
grep -q 'find systemd-user -type f -print0' PKGBUILD || die "PKGBUILD не ставит юниты через find -type f"
grep -q 'usr/lib/systemd/user/${f#systemd-user/}' PKGBUILD || die "PKGBUILD не сохраняет подкаталог drop-in"
if grep -q -- '-maxdepth' PKGBUILD; then
  die "find в PKGBUILD ограничен maxdepth и не покроет drop-in"
fi
grep -q 'org.freedesktop.Notifications.service' PKGBUILD || die "PKGBUILD не ставит dbus service"
[ -f files/n9-settings.desktop ] && grep -q "usr/share/applications/n9-settings.desktop" PKGBUILD || die "PKGBUILD не ставит n9-settings.desktop"
grep -q 'pam.d/n9-lock' PKGBUILD || die "PKGBUILD не ставит pam, если файл есть"
grep -q '/usr/bin/n9-session' PKGBUILD || die "PKGBUILD не ставит /usr/bin/n9-session"
grep -q '/usr/bin/n9-switch' PKGBUILD || die "PKGBUILD не ставит n9-switch"

rules=files/50-n9-power.rules
[ -f "$rules" ] || die "нет $rules"
for id in \
  org.freedesktop.login1.inhibit-delay-sleep \
  org.freedesktop.login1.inhibit-handle-power-key \
  org.freedesktop.login1.inhibit-handle-suspend-key \
  org.freedesktop.login1.inhibit-handle-hibernate-key \
  org.freedesktop.login1.inhibit-handle-lid-switch
do
  grep -F -q "$id" "$rules" || die "правило без $id"
done
grep -F -q 'user' "$rules" || die "правило без строки user"
grep -F -q 'polkit.Result.YES' "$rules" || die "правило не возвращает YES"
if grep -F -q 'inhibit-block-sleep' "$rules"; then
  die "правило содержит inhibit-block-sleep"
fi
if grep -F -q 'power-off' "$rules"; then
  die "правило содержит power-off"
fi
awk '
  BEGIN { p = 0; path = 0; src = 0 }
  /^_extra_n9_powerd\(\)/ { p = 1; next }
  /^[A-Za-z_][A-Za-z0-9_]*\(\)/ { if (p) p = 0 }
  p && index($0, "/usr/share/polkit-1/rules.d/50-n9-power.rules") { path = 1 }
  p && index($0, "files/50-n9-power.rules") { src = 1 }
  END { exit (path && src) ? 0 : 1 }
' PKGBUILD || die "PKGBUILD: _extra_n9_powerd не ставит polkit-правило"
awk '
  BEGIN { p = 0; bad = 0 }
  /^package_n9-session\(\)/ { p = 1; next }
  /^[A-Za-z_][A-Za-z0-9_]*\(\)/ { if (p) p = 0 }
  p && index($0, "50-n9-power.rules") { bad = 1 }
  END { exit bad ? 1 : 0 }
' PKGBUILD || die "правило попало в пакет n9-session"

if grep -n 'dist/pkg\|prep/N9OS/n9-session/dist' DEPLOY.md; then
  die "DEPLOY ссылается на старый dist/pkg"
fi

grep -q '^dialer = kde$' etc/session.conf || die "session.conf: dialer не kde"
grep -q '^sms = kde$' etc/session.conf || die "session.conf: sms не kde"
grep -q '^comp = /usr/bin/n9-comp$' etc/session.conf || die "session.conf: comp"

# post_install не включает сессию и не трогает greetd командами.
awk '
  /^post_install\(\)/ { p = 1; next }
  /^post_upgrade\(\)/ { p = 0 }
  p && $0 !~ /^[[:space:]]*#/ && $0 !~ /^[[:space:]]*echo / && /systemctl|n9-switch|greetd/ { bad = 1 }
  END { exit bad ? 1 : 0 }
' n9-session.install || die "post_install делает что-то кроме каталога состояния"
grep -q 'config.toml.pre-n9' n9-session.install || die "pre_remove не восстанавливает greetd"
grep -q 'n9-session login' n9-session.install || die "pre_remove не узнаёт команду n9-session"
grep -q 'echo plasma' n9-session.install || die "pre_remove не возвращает режим plasma"

# stage.sh: корень на два уровня выше, бинари в bin/, обязательные — код 2, чужой ELF — код 1.
grep -q 'root=$(cd "$here/../.." && pwd)' stage.sh || die "stage.sh: корень не на два уровня выше"
if grep -q 'root=$(cd "$here/../../.." && pwd)' stage.sh; then
  die "stage.sh: старый корень prep"
fi
grep -q 'N9_RELEASE_DIR' stage.sh || die "stage.sh не смотрит N9_RELEASE_DIR"
grep -q '^CRATES="' stage.sh || die "stage.sh: нет CRATES"
grep -q 'take n9-session n9-session 1 bin elf' stage.sh || die "stage.sh не кладёт n9-session в bin/"
grep -q 'take "$c" "$c" "$req" bin elf' stage.sh || die "stage.sh не кладёт крейты в bin/"
grep -q 'take n9-notifyctl n9-notifyd 0 extra elf' stage.sh || die "stage.sh не берёт n9-notifyctl рядом с n9-notifyd"
grep -q 'exit 1' stage.sh || die "stage.sh не отказывает кодом 1"
grep -q 'exit 2' stage.sh || die "stage.sh не отказывает кодом 2"
if grep -E 'cp .*(systemd-user|session\.conf|n9-switch|greetd)' stage.sh; then
  die "stage.sh копирует конфиги извне packaging"
fi

crates=$(sed -n 's/^CRATES="\(.*\)"$/\1/p' stage.sh)
[ -n "$crates" ] || die "пустой CRATES"
bins="n9-session $crates"

in_bins() {
  name=$1
  for x in $bins; do
    [ "$x" = "$name" ] && return 0
  done
  return 1
}

units=$(find systemd-user -type f | sort)
[ -n "$units" ] || die "нет юнитов"
echo "$units" | grep -q 'n9-guard.conf' || die "нет drop-in n9-guard.conf"
echo "$units" | grep -q '\.service\.d/' || die "find не видит подкаталог drop-in"

for rel in \
  systemd-user/n9-session.target \
  systemd-user/n9-notifyd.service \
  systemd-user/n9-powerd.service \
  systemd-user/n9-shell.service \
  systemd-user/n9-lock.service \
  systemd-user/n9-keyboard.service \
  systemd-user/n9-polkit.service \
  systemd-user/n9-clock.service \
  systemd-user/n9-dialer.service \
  systemd-user/n9-sms.service \
  systemd-user/n9-kde-telephony.service \
  systemd-user/n9-kde-modem.service \
  systemd-user/n9-kde-spacebar.service \
  systemd-user/app-org.kde.telephony.daemon@autostart.service.d/n9-guard.conf \
  systemd-user/app-org.kde.modem.daemon@autostart.service.d/n9-guard.conf \
  systemd-user/app-org.kde.spacebar.daemon@autostart.service.d/n9-guard.conf
do
  [ -f "$rel" ] || die "нет $rel"
done

for f in systemd-user/n9-*.service; do
  base=$(basename "$f")
  case $base in
    n9-kde-*) continue ;;
  esac
  name=${base%.service}
  grep -q '^PartOf=n9-session.target$' "$f" || die "$base: нет PartOf=n9-session.target"
  grep -q '^Restart=on-failure$' "$f" || die "$base: нет Restart=on-failure"
  grep -q '^ConditionEnvironment=XDG_CURRENT_DESKTOP=N9$' "$f" || die "$base: нет ConditionEnvironment"
  grep -E -q "^ExecStart=/usr/bin/$name( |$)" "$f" || die "$base: ExecStart не /usr/bin/$name"
done

# Устойчивость: бэкофф перезапусков и короткая остановка у каждого юнита сессии.
for f in systemd-user/n9-*.service ../../n9-appd/packaging/n9-appd.service; do
  base=$(basename "$f")
  case $base in
    n9-kde-*) continue ;;
  esac
  [ -f "$f" ] || die "нет $f"
  grep -q '^RestartSteps=' "$f" || die "$base: нет RestartSteps (бэкофф)"
  grep -q '^RestartMaxDelaySec=' "$f" || die "$base: нет RestartMaxDelaySec"
  grep -q '^TimeoutStopSec=' "$f" || die "$base: нет TimeoutStopSec"
  grep -q '^StartLimitIntervalSec=0$' "$f" || die "$base: StartLimitIntervalSec не 0"
done
# Телефонные юниты этим не трогаются: никакого бэкоффа и TimeoutStopSec из этой правки.
for f in systemd-user/n9-kde-*.service; do
  if grep -q '^RestartSteps=\|^TimeoutStopSec=' "$f"; then die "$f: телефонный юнит изменён"; fi
done
if command -v systemd-analyze >/dev/null 2>&1; then
  vd=$(mktemp -d); mkdir -p "$vd/u"
  cp systemd-user/n9-*.service systemd-user/n9-session.target ../../n9-appd/packaging/n9-appd.service "$vd/u/"
  rm -f "$vd"/u/n9-kde-*
  out=$(cd "$vd/u" && systemd-analyze --user --man=no verify ./n9-*.service ./n9-session.target 2>&1 || true)
  rm -rf "$vd"
  # Нет бинарей на хосте — не ошибка; всё остальное — ошибка.
  bad=$(printf '%s\n' "$out" | grep -v 'is not executable: No such file' | grep -v '^$' || true)
  [ -z "$bad" ] || { printf '%s\n' "$bad" >&2; die "systemd-analyze verify"; }
fi

if grep -n -- '--sound' systemd-user/n9-*.service; then
  die "флаг --sound в юните запрещён"
fi

grep -q '^Type=dbus$' systemd-user/n9-notifyd.service || die "n9-notifyd: Type=dbus"
grep -q '^BusName=org.freedesktop.Notifications$' systemd-user/n9-notifyd.service || die "n9-notifyd: BusName"
grep -q '^ExecStart=/usr/bin/n9-notifyd$' systemd-user/n9-notifyd.service || die "n9-notifyd: ExecStart"

grep -q '^Type=dbus$' systemd-user/n9-powerd.service || die "n9-powerd: Type=dbus"
grep -q '^BusName=org.n9.Power1$' systemd-user/n9-powerd.service || die "n9-powerd: BusName"
grep -q '^After=n9-session.target pipewire.service n9-polkit.service$' systemd-user/n9-powerd.service \
  || die "n9-powerd: After= без pipewire или n9-polkit"
if grep -q '^Requires=.*n9-polkit\.service' systemd-user/n9-powerd.service; then
  die "n9-powerd: Requires=n9-polkit не нужен"
fi
grep -q '^ExecStart=/usr/bin/n9-powerd$' systemd-user/n9-powerd.service || die "n9-powerd: ExecStart"

grep -q '^Wants=pipewire.service wireplumber.service n9-callaudiod.service$' systemd-user/n9-session.target \
  || die "target: нет Wants аудио и n9-callaudiod"
if grep -n '^PartOf=' systemd-user/n9-session.target; then
  die "n9-session.target: PartOf= запрещён"
fi
if grep -n '^Conflicts=' systemd-user/n9-session.target; then
  die "n9-session.target: Conflicts= запрещён"
fi

grep -q '^ExecStart=/usr/lib/kde-telephony-daemon$' systemd-user/n9-kde-telephony.service || die "kde-telephony ExecStart"
grep -q '^ExecStart=/usr/lib/modem-daemon$' systemd-user/n9-kde-modem.service || die "kde-modem ExecStart"
grep -q '^ExecStart=/usr/lib/spacebar-daemon$' systemd-user/n9-kde-spacebar.service || die "kde-spacebar ExecStart"
grep -q '^Restart=always$' systemd-user/n9-kde-telephony.service || die "kde-telephony Restart"
for f in systemd-user/n9-kde-telephony.service systemd-user/n9-kde-modem.service systemd-user/n9-kde-spacebar.service; do
  if grep -q '^PartOf=' "$f"; then
    die "$f: PartOf останавливает телефонию вместе с сессией"
  fi
done
grep -q 'ConditionPathExists=!%t/n9/kde-telephony.active' \
  systemd-user/app-org.kde.telephony.daemon@autostart.service.d/n9-guard.conf || die "guard telephony"
grep -q 'ConditionPathExists=!%t/n9/kde-modem.active' \
  systemd-user/app-org.kde.modem.daemon@autostart.service.d/n9-guard.conf || die "guard modem"
grep -q 'ConditionPathExists=!%t/n9/kde-spacebar.active' \
  systemd-user/app-org.kde.spacebar.daemon@autostart.service.d/n9-guard.conf || die "guard spacebar"

if grep -R -n 'ModemManager' systemd-user; then
  die "юнит упоминает ModemManager"
fi
if grep -R -n '^WantedBy=' systemd-user; then
  die "WantedBy= включил бы юнит вне сессии N9"
fi
if grep -R -n '^Conflicts=' systemd-user; then
  die "Conflicts= в юнитах"
fi

# ExecStart=/usr/bin/* должен быть именем, которое stage кладёт в bin/.
exec_files=$(find systemd-user -type f)
for f in $exec_files; do
  while IFS= read -r line; do
    case $line in
      ExecStart=/usr/bin/*)
        rest=${line#ExecStart=/usr/bin/}
        name=${rest%% *}
        in_bins "$name" || die "$f: ExecStart $name stage не кладёт в bin/"
        ;;
    esac
  done < "$f"
done

# Условие рабочего стола живёт на юните, не в файле активации D-Bus.
grep -q '^Exec=/usr/bin/n9-notifyd$' files/org.freedesktop.Notifications.service || die "dbus Exec"
grep -q '^Name=org.freedesktop.Notifications$' files/org.freedesktop.Notifications.service || die "dbus Name"
grep -q '^SystemdService=n9-notifyd.service$' files/org.freedesktop.Notifications.service || die "dbus SystemdService"
if grep -n 'XDG_CURRENT_DESKTOP' files/org.freedesktop.Notifications.service; then
  die "условие XDG не должно быть в dbus service"
fi

# Строка с действием mask/disable/Conflicts и именем службы телефонии или звука.
acts='(^|[^[:alnum:]_])(mask|disable|Conflicts)([^[:alnum:]_]|$)'
svcs='ModemManager|n9-callaudiod|pipewire|wireplumber|spacebar|kde-telephony'
bad_lines=$(find . -type f ! -path './bin/*' ! -path './extra/*' -exec grep -I -n -E "$svcs" {} + | grep -E "$acts" || true)
if [ -n "$bad_lines" ]; then
  printf '%s\n' "$bad_lines" >&2
  die "есть mask/disable/Conflicts для служб телефонии или звука"
fi

elf_ok() {
  f=$1
  if command -v file >/dev/null 2>&1; then
    info=$(file -b "$f") || info=""
    echo "file: $f: $info"
    case $info in
      "ELF 64-bit LSB"*"aarch64"*) return 0 ;;
    esac
    return 1
  fi
  if command -v readelf >/dev/null 2>&1; then
    info=$(readelf -h "$f") || info=""
    printf '%s\n' "$info"
    printf '%s\n' "$info" | grep -q 'Class:[[:space:]]*ELF64' || return 1
    printf '%s\n' "$info" | grep -q 'little endian' || return 1
    printf '%s\n' "$info" | grep -q 'Machine:[[:space:]]*AArch64' || return 1
    return 0
  fi
  echo "verify: нет file и readelf" >&2
  return 1
}

if [ -d bin ]; then
  set -- bin/*
  if [ -e "$1" ]; then
    for f in bin/*; do
      [ -f "$f" ] || continue
      elf_ok "$f" || die "не ELF 64-bit LSB aarch64: $f"
    done
    for u in n9-notifyd.service n9-powerd.service n9-session.target; do
      [ -f "systemd-user/$u" ] || die "в staging нет юнита $u"
    done
    echo "verify: bin/ — ELF aarch64, юниты обязательных служб на месте"
  fi
fi

echo "verify: структура ok"
exit 0
