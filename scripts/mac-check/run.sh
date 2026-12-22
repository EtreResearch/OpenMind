#!/bin/bash
# Temporary: may a downloaded copy of an app that isn't notarised start a program in its bundle?
set -u
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$root/result
mkdir -p "$out" /tmp/gk /tmp/dmg
cd "$root"
exec > >(tee "$out/log.txt") 2>&1

sw_vers; uname -m; csrutil status; spctl --status
sudo spctl --global-enable; spctl --status

node scripts/stage-llama-server.mjs
clang -O1 -w -o /tmp/toy scripts/mac-check/toy.c

# An app signed the way Tauri signs OpenMind: ad hoc, with the hardened runtime. Every case gets
# signatures of its own, so macOS can't reuse what it decided about another one.
make() {
  local app=$1/$2.app f
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/llm"
  cp /tmp/toy "$app/Contents/MacOS/Toy"
  cp src-tauri/llm/* "$app/Contents/Resources/llm/"
  cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Toy</string>
<key>CFBundleIdentifier</key><string>io.github.etreresearch.check.$2</string>
<key>CFBundleName</key><string>$2</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
</dict></plist>
P
  for f in "$app"/Contents/Resources/llm/*; do
    case $f in *LICENSE) ;; *) codesign --force --sign - --identifier "$2.$(basename "$f")" "$f" 2>/dev/null;; esac
  done
  codesign --force --sign - --options runtime --entitlements src-tauri/Entitlements.plist "$app" 2>/dev/null
  codesign --verify --deep --strict "$app" && echo "$2: signature fine"
}

attribute() { printf '%s;%x;Safari;%s' "$1" "$(date +%s)" "$(uuidgen)"; }
flags() { xattr -p com.apple.quarantine "$1" 2>/dev/null || echo none; }
approve() {
  local v; v=$(flags "$1")
  xattr -w com.apple.quarantine "$(printf '%04x' $((0x${v%%;*} | 0x40)));${v#*;}" "$1"
}

try() {
  local app=/Applications/$1.app log=/tmp/gk/$1.txt shot=$1${2:-} i
  echo "### $shot"
  echo "app $(flags "$app") / program $(flags "$app/Contents/MacOS/Toy") / engine $(flags "$app/Contents/Resources/llm/llama-server")"
  open "$app"
  for i in $(seq 1 80); do
    sleep 1
    grep -q "RESULT done" "$log" 2>/dev/null && break
    [ "$i" = 10 ] && screencapture -x "$out/$shot-10s.png"
    [ "$i" = 20 ] && [ ! -f "$log" ] && break
  done
  screencapture -x "$out/$shot-end.png"
  grep RESULT "$log" 2>/dev/null || echo "RESULT app: did not start"
  cp "$log" "$out/$shot.txt" 2>/dev/null
  killall CoreServicesUIAgent Toy 2>/dev/null
}

# 1. Never downloaded: everything has to work.
make /Applications Plain
try Plain

# 2. As after a normal installation: a disk image from the browser, copied with Finder.
make /tmp/dmg Installed
hdiutil create -quiet -volname Installed -srcfolder /tmp/dmg -ov -format UDZO /tmp/Installed.dmg
xattr -w com.apple.quarantine "$(attribute 0083)" /tmp/Installed.dmg
open /tmp/Installed.dmg
for i in $(seq 1 20); do [ -d /Volumes/Installed/Installed.app ] && break; sleep 1; done
screencapture -x "$out/disk-image.png"
mount | grep Installed
osascript -e 'tell application "Finder" to duplicate item "Installed.app" of disk "Installed" to folder "Applications" of startup disk with replacing'
xattr -lr /Applications/Installed.app | cut -c1-160 | head -30
try Installed -first
open "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension"
sleep 6; screencapture -x "$out/settings.png"
osascript -e 'tell application "System Events" to get name of every process whose background only is false'
killall "System Settings" 2>/dev/null
approve /Applications/Installed.app
try Installed -approved

# 3. and 4. The approval on the app alone, and on every file in it.
make /Applications ApprovedApp
xattr -r -w com.apple.quarantine "$(attribute 0083)" /Applications/ApprovedApp.app
approve /Applications/ApprovedApp.app
try ApprovedApp
make /Applications ApprovedFiles
xattr -r -w com.apple.quarantine "$(attribute 00c3)" /Applications/ApprovedFiles.app
try ApprovedFiles

sudo log show --last 14m --style compact --info --debug --predicate 'process == "syspolicyd" OR process == "CoreServicesUIAgent" OR (process == "kernel" AND (eventMessage CONTAINS[c] "quarantine" OR eventMessage CONTAINS "AppleSystemPolicy" OR eventMessage CONTAINS[c] "security policy"))' > "$out/system.txt"
wc -l "$out/system.txt"
