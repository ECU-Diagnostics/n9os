#!/bin/sh
# n9-autosleep: экран погашен OFF_S секунд, звук не играет, никто не держит block-запрет сна -> systemctl suspend.
# Будит кнопка питания (pwrkey — источник пробуждения) и RTC (будильник через n9-wakerd).
# После пробуждения кнопкой экран включаем сами (метод ScreenOn у n9-powerd), если он не включился.
# Не спать: touch /run/n9-awake (до перезагрузки). Насовсем: systemctl disable --now n9-autosleep.
OFF_S=${N9_AUTOSLEEP_OFF_S:-60}
BOOT_GRACE=300
U=user; UID_=$(id -u $U)
BUS="unix:path=/run/user/$UID_/bus"
PWR=$(dirname "$(grep -l pwrkey /sys/class/wakeup/*/name 2>/dev/null | head -1)")
log() { echo "n9-autosleep: $*"; }

screen_off() {
	for f in /sys/class/drm/card*-DSI-1/dpms; do [ "$(cat "$f" 2>/dev/null)" = Off ] && return 0; done
	for f in /sys/class/backlight/*/brightness; do [ "$(cat "$f" 2>/dev/null)" = 0 ] && return 0; done
	return 1
}
# Звук: ALSA-карта или любой sink PipeWire (Bluetooth A2DP идёт мимо карты).
audio_busy() {
	grep -qs RUNNING /proc/asound/card*/pcm*/sub*/status && return 0
	# setpriv, не sudo: без сессии PAM и строк в журнале каждые 10 с
	setpriv --reuid=$UID_ --regid=$(id -g $U) --init-groups env XDG_RUNTIME_DIR=/run/user/$UID_ pactl list sinks short 2>/dev/null | grep -q RUNNING
}
# Звонок: голос модема идёт через DSP без PCM в RUNNING, поэтому спрашиваем ModemManager.
call_active() {
	command -v mmcli >/dev/null || return 1
	# MM хранит завершённые звонки (terminated), пока их не удалят: считаем только живые
	mmcli -m any --voice-list-calls 2>/dev/null | grep '/Call/' | grep -vq terminated
}
# block-запрет на sleep от кого угодно (WHAT — список через двоеточие).
# Не смогли спросить или разобрать ответ -> считаем, что запрет есть (лучше не уснуть, чем проспать будильник).
blocked() {
	out=$(busctl --json=short call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager ListInhibitors 2>/dev/null)
	[ -n "$out" ] || { log "проверка запретов не удалась (busctl), не сплю"; return 0; }
	printf '%s' "$out" | python3 -c '
import json,sys
try:
    d=json.load(sys.stdin)["data"][0]
    sys.exit(0 if any(m=="block" and "sleep" in w.split(":") for w,_,_,m,*_ in d) else 1)
except Exception:
    sys.exit(0)' 2>/dev/null
	r=$?
	[ $r -gt 1 ] && log "проверка запретов не удалась (python3: $r), не сплю"
	[ $r -ne 1 ]
}
stats() { echo "$(cat /sys/power/suspend_stats/success 2>/dev/null)/$(cat /sys/power/suspend_stats/fail 2>/dev/null)"; }
pwr_count() { cat "$PWR/event_count" 2>/dev/null || echo 0; }
wake_screen() {
	# метод в n9-powerd/src/dbus.rs называется ScreenOn (#[zbus(name = "ScreenOn")]); ошибку не глушим, а пишем в журнал
	err=$(sudo -u $U DBUS_SESSION_BUS_ADDRESS=$BUS busctl --user call org.n9.Power1 /org/n9/Power org.n9.Power1 ScreenOn 2>&1 >/dev/null) \
		|| log "не смог включить экран (ScreenOn): $err"
}

off_since=0
while :; do
	sleep 10
	now=$(cut -d. -f1 /proc/uptime)
	if [ "$now" -lt $BOOT_GRACE ] || [ -e /run/n9-awake ] || ! screen_off || audio_busy || call_active; then
		off_since=0; continue
	fi
	[ $off_since -eq 0 ] && off_since=$now
	[ $((now - off_since)) -lt $OFF_S ] && continue
	if blocked; then continue; fi
	c0=$(pwr_count)
	cap=$(cat /sys/class/power_supply/pm6150-battery/capacity 2>/dev/null)
	t0=$(date +%s)
	log "сплю (экран погашен $((now - off_since)) с, заряд $cap%)"
	s0=$(stats)
	systemctl suspend
	# systemctl suspend возвращается сразу: ждём, пока счётчик сна сменится (сон прошёл или сорвался)
	i=0; while [ "$(stats)" = "$s0" ] && [ $i -lt 90 ]; do sleep 1; i=$((i + 1)); done
	[ "$(stats)" = "$s0" ] && log "сон не начался за 90 с"
	t1=$(date +%s)
	cap1=$(cat /sys/class/power_supply/pm6150-battery/capacity 2>/dev/null)
	if [ "$(pwr_count)" != "$c0" ]; then
		# powerd сам включит экран по KEY_POWER; ждём до 3 с и зовём ScreenOn, только если не включил
		i=0; while screen_off && [ $i -lt 6 ]; do sleep 0.5; i=$((i + 1)); done
		screen_off && wake_screen
		why=кнопка
	else
		why=другое
	fi
	log "проснулся: $why, прошло $((t1 - t0)) с, заряд $cap% -> $cap1%"
	off_since=0
done
