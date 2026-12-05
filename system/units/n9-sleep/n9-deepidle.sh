#!/bin/sh
# n9-deepidle: включить глубокий простой ядер (cpuidle state1-2), который n9-noidle выключает на старте.
# Без него ядра только в WFI: +12 мА в простое, а во сне после пробуждения сторожевой таймер убивал службы.
# Проверено 05.12 живьём часами и в трёх пробах сна. С 05.12 ядро сбрасывает sync_state само (fw_devlink).
# Сторож: метка armed (boot_id) стоит, пока служба запущена; штатная остановка/перезагрузка её снимает.
# Загрузка застала метку чужой загрузки = та оборвалась аварийно при глубоком простое:
# в этот раз не включаем; два обрыва подряд -> файл off. 24 ч без обрыва обнуляют счётчик.
# Откат: systemctl disable --now n9-deepidle (ядра вернутся в WFI после перезагрузки).
S=/var/lib/n9-deepidle
boot=$(cat /proc/sys/kernel/random/boot_id)
mkdir -p $S
log() { echo "n9-deepidle: $*"; }
set_idle() { for f in /sys/devices/system/cpu/cpu*/cpuidle/state[12]/disable; do echo "$1" > "$f" 2>/dev/null; done; }

if [ "$1" = stop ]; then
	rm -f $S/armed; sync -f $S; exit 0
fi
if [ -f $S/off ]; then
	log "выключен файлом $S/off (rm $S/off $S/crashes чтобы вернуть)"; exit 0
fi
if [ -f $S/armed ] && [ "$(cat $S/armed)" != "$boot" ]; then
	n=$(( $(cat $S/crashes 2>/dev/null || echo 0) + 1 ))
	echo $n > $S/crashes
	[ $n -ge 2 ] && touch $S/off
	rm -f $S/armed; sync -f $S
	log "прошлая загрузка оборвалась при глубоком простое (обрыв $n); в этот раз не включаю"
	exit 0
fi
i=0
while [ ! -f /run/n9-gold.ready ] && [ $i -lt 300 ]; do sleep 2; i=$((i + 2)); done
sleep 20
echo "$boot" > $S/armed; sync -f $S
set_idle 0
log "глубокий простой включён"
sleep 86400
rm -f $S/crashes; sync -f $S
log "сутки без обрывов, счётчик обнулён"
exec sleep infinity
