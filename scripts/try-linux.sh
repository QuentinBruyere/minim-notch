#!/usr/bin/env bash
# CI: starts the installed app on a virtual desktop, with a sound output and a
# music player, and takes pictures of it. Usage: try-linux.sh <output folder>
set -u
out=$1
mkdir -p "$out"
export DISPLAY=:7 XDG_CURRENT_DESKTOP=GNOME
Xvfb :7 -screen 0 1280x800x24 >/dev/null 2>&1 &
sleep 2
eval "$(dbus-launch --sh-syntax)"
openbox >/dev/null 2>&1 &
picom --backend xrender >/dev/null 2>&1 &
xsetroot -solid '#336699'
pulseaudio --start --exit-idle-time=-1
pactl load-module module-null-sink sink_name=test >/dev/null
pactl set-default-sink test
pactl set-sink-volume test 40%

config=~/.config/dev.minim-notch.app
mkdir -p "$config"
cat >"$config/config.json" <<'JSON'
{ "schemaVersion": 2, "modules": { "volume": { "enabled": true } } }
JSON

cat >/tmp/player.py <<'PY'
import dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
PLAYER = 'org.mpris.MediaPlayer2.Player'
class Player(dbus.service.Object):
    playing = True
    def all(self):
        return dbus.Dictionary({
            'PlaybackStatus': 'Playing' if self.playing else 'Paused',
            'Metadata': dbus.Dictionary({
                'xesam:title': 'Test song', 'xesam:artist': dbus.Array(['Test artist'], signature='s'),
                'mpris:length': dbus.Int64(200000000)}, signature='sv'),
            'Position': dbus.Int64(50000000),
            'CanGoNext': True, 'CanGoPrevious': True, 'CanPlay': True, 'CanPause': True, 'CanSeek': True,
        }, signature='sv')
    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature='s', out_signature='a{sv}')
    def GetAll(self, interface): return self.all()
    @dbus.service.method(PLAYER)
    def PlayPause(self):
        self.playing = not self.playing
        print('PlayPause', flush=True)
        self.PropertiesChanged(PLAYER, self.all(), [])
    @dbus.service.signal(dbus.PROPERTIES_IFACE, signature='sa{sv}as')
    def PropertiesChanged(self, interface, changed, invalidated): pass
bus = dbus.SessionBus()
name = dbus.service.BusName('org.mpris.MediaPlayer2.test', bus)
Player(bus, '/org/mpris/MediaPlayer2')
GLib.MainLoop().run()
PY
python3 /tmp/player.py >"$out/player.log" 2>&1 &

xterm -geometry 100x30+200+200 &
sleep 2
xdotool search --class xterm windowactivate 2>/dev/null
xdotool mousemove 640 600
minim-notch >"$out/stdout.log" 2>&1 &
app=$!
sleep 10
shot() { import -window root "$out/$1.png"; }
active() { echo "$1: active window $(xdotool getactivewindow getwindowclassname 2>&1)" | tee -a "$out/checks.txt"; }
shot 1-closed
active "before"
xdotool mousemove 640 100 mousemove 640 18
sleep 2
shot 2-open
xdotool click 1
sleep 1
active "after a click on the notch"
xdotool mousemove 640 600
sleep 2
shot 3-closed-again
pactl set-sink-volume test 75%
sleep 0.7
shot 4-volume
wmctrl -lG >>"$out/checks.txt" 2>&1
kill -0 $app && echo "still running" | tee -a "$out/checks.txt"
ps -o rss,pcpu,cmd -C minim-notch >>"$out/checks.txt"
cp ~/.local/share/dev.minim-notch.app/logs/*.log "$out/" 2>/dev/null
cat "$out/checks.txt" "$out"/*.log
kill -0 $app
