#!/usr/bin/env bash
# E2E стенд C10: headless n9-comp + реальные Qt6/GTK4-приложения + n9-keyboard + скриптовое касание.
# Запуск на ПК (без видеокарты, свой XDG_RUNTIME_DIR, без сессионной шины):
#   e2e-gestures.sh <сценарий> <каталог-результата>
# Сценарии: см. case ниже. Результат: <каталог>/{comp.log,app.log,kb.log,shot.png}.
# Переменные: B=каталог с release-бинарями (n9-comp, n9-keyboard), QT=n9-qtapp, GTKPY=run-gtk.py.
set -u
SC=${1:?сценарий}; OUT=${2:?каталог}
B=${B:-$HOME/n9os-build/work/target-C10-host/release}
QT=${QT:-$HOME/n9os-build/work/c10-qt/n9-qtapp}
GTKPY=${GTKPY:-$HOME/n9os-build/work/c10-qt/run-gtk.py}
PH=${PH:-2244}
rm -rf "$OUT"; mkdir -p "$OUT"
export XDG_RUNTIME_DIR=$OUT/xdg; mkdir -p -m 700 "$XDG_RUNTIME_DIR"
unset DBUS_SESSION_BUS_ADDRESS DISPLAY
export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe EGL_PLATFORM=surfaceless
export QT_QPA_PLATFORM=wayland QT_WAYLAND_DISABLE_WINDOWDECORATION=1 QT_IM_MODULE=wayland QT_QUICK_BACKEND=software
export GDK_BACKEND=wayland GSK_RENDERER=cairo GTK_IM_MODULE=wayland NO_AT_BRIDGE=1 GDK_DEBUG=
export RUST_LOG=${RUST_LOG:-info}
APP=$OUT/app.log; : > "$APP"
KB=0; CAP=0; APPCMD=""; TOUCH=""; AFTER=${AFTER:-6500}; DELAY=${DELAY:-2500}
tap='0:d0,200,300;60:u0'                       # тап в редактор
back_l='d0,2,400;m0,40,400;m0,90,400;u0'       # Назад от левого края
case $SC in
  qt-text-back)   KB=1; APPCMD="$QT $APP text";   TOUCH="0:d0,200,300;60:u0;1500:d0,2,400;1540:m0,40,400;1580:m0,90,400;1640:u0;2600:d0,2,400;2640:m0,40,400;2680:m0,90,400;2740:u0" ;;
  qt-home-over-kb) KB=1; APPCMD="$QT $APP text";   TOUCH="0:d0,200,300;60:u0;1500:d0,200,812;1540:m0,200,700;1580:m0,200,600;1640:u0" ;;
  qt-recents-over-kb) KB=1; APPCMD="$QT $APP text"; TOUCH="0:d0,200,300;60:u0;1500:d0,200,812;1540:m0,200,700;1580:m0,200,700;1800:u0" ;;
  qt-back-right-over-kb) KB=1; APPCMD="$QT $APP text"; TOUCH="0:d0,200,300;60:u0;1500:d0,391,700;1540:m0,350,700;1580:m0,300,700;1640:u0" ;;
  qt-menu)        APPCMD="$QT $APP menu";   TOUCH="1500:d0,2,400;1540:m0,40,400;1580:m0,90,400;1640:u0" ;;
  qt-menu-tap-out) APPCMD="$QT $APP menu";  TOUCH="1500:d0,200,150;1560:u0" ;;
  qt-combo)       APPCMD="$QT $APP combo";  TOUCH="1500:d0,200,150;1560:u0" ;;
  qt-dialog)      APPCMD="$QT $APP dialog"; TOUCH="" ;;
  qt-fullscreen)  APPCMD="$QT $APP fullscreen"; TOUCH="1500:d0,200,812;1540:m0,200,700;1580:m0,200,600;1640:u0" ;;
  gtk-text-back)  KB=1; APPCMD="python3 $GTKPY $APP text"; TOUCH="0:d0,200,300;60:u0;1500:d0,2,400;1540:m0,40,400;1580:m0,90,400;1640:u0;2600:d0,2,400;2640:m0,40,400;2680:m0,90,400;2740:u0" ;;
  gtk-menu)       APPCMD="python3 $GTKPY $APP menu";   TOUCH="1500:d0,200,150;1560:u0" ;;
  gtk-dialog)     APPCMD="python3 $GTKPY $APP dialog"; TOUCH="" ;;
  gtk-fullscreen) APPCMD="python3 $GTKPY $APP fullscreen"; TOUCH="1500:d0,200,812;1540:m0,200,700;1580:m0,200,600;1640:u0" ;;
  capture-qt)     APPCMD="$QT $APP text"; CAP=1 ;;
  capture-gtk)    APPCMD="python3 $GTKPY $APP text"; CAP=1 ;;
  capture-qt-min) APPCMD="$QT $APP text"; CAP=2; DELAY=1200; TOUCH="0:d0,200,812;40:m0,200,700;80:m0,200,600;140:u0" ;;
  *) echo "неизвестный сценарий $SC"; exit 2 ;;
esac
CMD="cd $OUT; "
[ $KB = 1 ] && CMD+="$B/n9-keyboard > $OUT/kb.log 2>&1 & echo \$! >> $OUT/pids; sleep 0.8; "
CMD+="$APPCMD > $OUT/app.out 2>&1 & echo \$! >> $OUT/pids"
TL=${TL:-$HOME/n9os-build/work/c10-tl/tl-list}
# Захват окна: после запуска приложения берём identifier из ext_foreign_toplevel_list и снимаем grim -T.
if [ $CAP != 0 ]; then
  CMD+="; ( sleep 3; $TL > $OUT/toplevels.txt 2>&1; id=\$(head -1 $OUT/toplevels.txt | cut -f1); grim -T \$id $OUT/win.png > $OUT/grim.log 2>&1; echo rc=\$? >> $OUT/grim.log ) &"
fi
N9_TOUCH_SCRIPT="$TOUCH" N9_TOUCH_SCRIPT_AFTER_MS=$DELAY \
  timeout 40 nice -n19 "$B/n9-comp" --headless --panel-height "$PH" --screenshot "$OUT/shot.png" --after-ms "$AFTER" -c "$CMD" > "$OUT/comp.log" 2>&1
rc=$?
[ -f "$OUT/pids" ] && xargs -r kill < "$OUT/pids" 2>/dev/null
echo "== $SC rc=$rc"; grep -E "nav |touch script|panel|Escape" "$OUT/comp.log" | head -20; echo "-- app.log"; cat "$APP"
