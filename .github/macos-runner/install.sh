#!/bin/bash
# Installs serve_jobs.py on this Mac and has launchd keep it running.
#
# launchd runs a copy: pulling or editing a checkout changes nothing on this Mac
# until someone runs this again.
set -euo pipefail

# Not on an external disk: macOS keeps programs of launchd away from those. An app
# may ask for access, but then only the sandbox would stand between a job and
# everything on that disk. Not in a home directory: jobs can see the names in
# every directory above this one.
# Spotlight indexes nothing in a directory with this ending.
state=/Users/Shared/myceliums-macos-runner.noindex
source=$(cd "$(dirname "$0")" && pwd)
program=$HOME/.local/lib/myceliums-macos-runner
name=com.marcmantei.myceliums-macos-runner
plist=$HOME/Library/LaunchAgents/$name.plist

# Installs nothing where the sandbox does not hold.
/usr/bin/python3 -m unittest discover -s "$source"

mkdir -p "$state" "$program"
chmod 700 "$state"
cp "$source/serve_jobs.py" "$source/sandbox.sb" "$program/"
# ProcessType: without one, launchd's programs get what the others leave, on a
# busy Mac a tenth of what the same work gets from a shell. "Interactive" gives
# them the share of an app, and serve_jobs.py limits what a job does at once.
cat > "$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$name</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/python3</string>
    <string>$program/serve_jobs.py</string>
    <string>$state</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict><key>PATH</key><string>/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>60</integer>
  <key>ExitTimeOut</key><integer>60</integer>
  <key>ProcessType</key><string>Interactive</string>
  <key>Nice</key><integer>10</integer>
  <key>StandardOutPath</key><string>$HOME/Library/Logs/myceliums-macos-runner.log</string>
  <key>StandardErrorPath</key><string>$HOME/Library/Logs/myceliums-macos-runner.log</string>
</dict>
</plist>
PLIST
plutil -lint "$plist" >/dev/null

launchctl bootout "gui/$UID/$name" 2>/dev/null || true
# Until it has ended its job and cleared up, no new one can start.
while launchctl print "gui/$UID/$name" >/dev/null 2>&1; do sleep 1; done
launchctl bootstrap "gui/$UID" "$plist"
echo "Installed. What it does: tail -f ~/Library/Logs/myceliums-macos-runner.log"
