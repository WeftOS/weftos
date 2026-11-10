#!/usr/bin/env bash
# swift test with Command Line Tools only (no full Xcode): the Swift Testing macro
# plugin and framework live under the CLT but SwiftPM does not pass them by default.
set -euo pipefail
cd "$(dirname "$0")"
CLT=/Library/Developer/CommandLineTools
if [ -d /Applications/Xcode.app ] && xcode-select -p | grep -q Xcode; then exec swift test "$@"; fi
exec swift test \
  -Xswiftc -plugin-path -Xswiftc "$CLT/usr/lib/swift/host/plugins/testing" \
  -Xswiftc -F -Xswiftc "$CLT/Library/Developer/Frameworks" \
  -Xlinker -F -Xlinker "$CLT/Library/Developer/Frameworks" \
  -Xlinker -rpath -Xlinker "$CLT/Library/Developer/Frameworks" \
  -Xlinker -rpath -Xlinker "$CLT/Library/Developer/usr/lib" "$@"
