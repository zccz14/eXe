#!/bin/sh
# Dev loop for the iOS Simulator:
#   sh clients/ios/run-sim.sh [simulator name]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
sim=${1:-iPhone 17}
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"

(cd "$here" && xcodegen generate)
xcodebuild -project "$here/eXe.xcodeproj" -scheme eXe \
    -configuration Debug -destination "platform=iOS Simulator,name=$sim" build >/dev/null

app=$(ls -d ~/Library/Developer/Xcode/DerivedData/eXe-*/Build/Products/Debug-iphonesimulator/eXe.app | head -1)
xcrun simctl boot "$sim" 2>/dev/null || true
xcrun simctl bootstatus "$sim" -b >/dev/null
xcrun simctl terminate "$sim" io.ntnl.exe 2>/dev/null || true
xcrun simctl uninstall "$sim" io.ntnl.exe 2>/dev/null || true
xcrun simctl install "$sim" "$app"

xcrun simctl launch "$sim" io.ntnl.exe -exeEnabled YES
echo "launched eXe on $sim; container:"
xcrun simctl get_app_container "$sim" io.ntnl.exe data
