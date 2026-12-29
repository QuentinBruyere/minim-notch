#!/usr/bin/env bash
# CI: starts the built app and takes pictures of it.
# Usage: try-macos.sh <Minim Notch.app> <output folder>
set -u
app=$1
out=$2
mkdir -p "$out"
config=~/Library/Application\ Support/dev.minim-notch.app
mkdir -p "$config"
echo '{ "schemaVersion": 2, "modules": { "volume": { "enabled": true } } }' >"$config/config.json"

cat >/tmp/mouse.swift <<'SWIFT'
import CoreGraphics
import Foundation
let a = CommandLine.arguments
let to = CGPoint(x: CGDisplayBounds(CGMainDisplayID()).width / 2, y: Double(a[1])!)
func post(_ type: CGEventType, _ at: CGPoint) {
  CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: at, mouseButton: .left)?
    .post(tap: .cghidEventTap)
  usleep(15000)
}
for step in 0...20 { post(.mouseMoved, CGPoint(x: to.x, y: to.y + Double(20 - step) * 4)) }
if a.count > 2 { post(.leftMouseDown, to); post(.leftMouseUp, to) }
SWIFT
swiftc -o /tmp/mouse /tmp/mouse.swift

shot() { screencapture -x "$out/$1.png"; }
front() { echo "$1: $(lsappinfo info -only name "$(lsappinfo front)")" | tee -a "$out/checks.txt"; }
open -a TextEdit
sleep 3
codesign -dv "$app" 2>&1 | head -4
open "$app"
sleep 12
open -a TextEdit
sleep 2
shot 1-closed
front "before"
/tmp/mouse 14
sleep 2
shot 2-open
/tmp/mouse 14 click
sleep 1
front "after a click on the notch"
/tmp/mouse 500
sleep 2
shot 3-closed-again
osascript -e 'set volume output volume 60'
sleep 0.7
shot 4-volume
ps -Ao rss,pcpu,comm | grep -i "minim notch" | tee -a "$out/checks.txt"
cp ~/Library/Logs/dev.minim-notch.app/*.log "$out/"
cat "$out"/*.log
pgrep -f "Minim Notch.app"
