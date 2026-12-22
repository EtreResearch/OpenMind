#!/bin/bash
# Temporary: may a downloaded copy of an app that isn't notarised start a program in its bundle?
set -u
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$root/result
mkdir -p "$out" /tmp/gk /tmp/dmg
cd "$root"
exec > >(tee "$out/log.txt") 2>&1

sw_vers; uname -m; csrutil status; spctl --status
# These machines start with Gatekeeper off, and its service only looks at that when it starts.
sudo spctl --global-enable
sudo launchctl kickstart -k system/com.apple.security.syspolicy; echo "restarting its service: $?"
sleep 3; spctl --status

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

# The engine outside an app, with signatures of its own and marked as downloaded.
loose() {
  local dir=/tmp/gk/loose-$1 f
  mkdir -p "$dir"; cp src-tauri/llm/* "$dir/"
  for f in "$dir"/*; do
    case $f in *LICENSE) ;; *) codesign --force --sign - --identifier "loose.$1.$(basename "$f")" "$f" 2>/dev/null;; esac
  done
  xattr -r -w com.apple.quarantine "$(attribute 0083)" "$dir"
}

try() {
  local app=/Applications/$1.app log=/tmp/gk/$1.txt i
  echo "### $1"
  echo "app $(flags "$app") / program $(flags "$app/Contents/MacOS/Toy") / engine $(flags "$app/Contents/Resources/llm/llama-server")"
  open "$app" 2>&1 &  # waits for as long as macOS shows a warning
  for i in $(seq 1 "$2"); do
    sleep 1
    grep -q "RESULT done" "$log" 2>/dev/null && break
    case $i in 4|10|24) screencapture -x "$out/$1-${i}s.png";; esac
  done
  screencapture -x "$out/$1-end.png"
  grep RESULT "$log" 2>/dev/null || echo "RESULT app: did not start"
  cp "$log" "$out/$1.txt" 2>/dev/null
  killall CoreServicesUIAgent Toy 2>/dev/null; sleep 2
}

# 1. Downloaded and not approved: macOS has to stop the app, or the check isn't on and nothing here counts.
make /Applications Blocked
xattr -r -w com.apple.quarantine "$(attribute 0183)" /Applications/Blocked.app
try Blocked 12

# 2. Never downloaded, like after an update by OpenMind itself.
make /Applications Plain; loose Plain
try Plain 100

# 3. Downloaded, moved to Applications and approved by the user, which marks the app but not the files in it.
make /Applications Approved; loose Approved
xattr -r -w com.apple.quarantine "$(attribute 0183)" /Applications/Approved.app
xattr -w com.apple.quarantine "$(attribute 01c3)" /Applications/Approved.app
try Approved 100

sudo log show --last 8m --style compact --info --debug --predicate 'process == "syspolicyd" OR (process == "kernel" AND eventMessage CONTAINS "AppleSystemPolicy")' | grep -v "xpc.activity\|xpc:connection\|BootPolicy" > "$out/system.txt"
wc -l "$out/system.txt"; grep -c "syspolicy.exec" "$out/system.txt"
