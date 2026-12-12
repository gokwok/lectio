#!/usr/bin/env bash
# 编译 Lectio 的 iOS 模拟器版，打包成 .app，装进指定模拟器并启动。
# 用法：app/ios/run-simulator.sh [--release] [--device UDID] [要导入的图书路径]
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
profile=debug
cargo_flags=()
if [[ "${1:-}" == "--release" ]]; then
    profile=release
    cargo_flags+=(--release)
    shift
fi
udid="${LECTIO_SIMULATOR_UDID:-}"
if [[ "${1:-}" == "--device" ]]; then
    udid="${2:?--device 需要模拟器的 UDID}"
    shift 2
fi
book="${1:-}"
if [[ -n "$book" && "$book" != /* ]]; then
    book="$PWD/$book"
fi
if [[ -n "$book" && ! -f "$book" ]]; then
    printf '找不到图书：%s\n' "$book" >&2
    exit 1
fi

device_name="Lectio iPhone 17 Pro Max"
device_type="com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro-Max"
runtime="com.apple.CoreSimulator.SimRuntime.iOS-27-0"
bundle_id="com.gokwok.lectio"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
app="$target_dir/ios-sim/Lectio.app"

cd "$root"
entitlements="$root/app/ios/Simulator.entitlements"
entitlements_der="$target_dir/ios-sim/Simulator.entitlements.der"
mkdir -p "$target_dir/ios-sim"
# 模拟器从 Mach-O 的模拟权限段读取 Keychain 标识。
/usr/bin/derq query -f xml -i "$entitlements" -o "$entitlements_der" --raw
IPHONEOS_DEPLOYMENT_TARGET=26.0 \
    cargo rustc -p lectio --target aarch64-apple-ios-sim ${cargo_flags[@]+"${cargo_flags[@]}"} -- \
    "-Clink-arg=-Wl,-sectcreate,__TEXT,__entitlements,$entitlements" \
    "-Clink-arg=-Wl,-sectcreate,__TEXT,__ents_der,$entitlements_der"

rm -rf "$app"
mkdir -p "$app"
cp "$target_dir/aarch64-apple-ios-sim/$profile/lectio" "$app/lectio"
cp "$root/app/ios/Info.plist" "$app/Info.plist"
cp -R "$root/app/ios/"*.lproj "$root/app/ios/RadioCovers" "$root/app/ios/Receiver" "$app/"
xcrun ibtool --minimum-deployment-target 26.0 --target-device iphone --target-device ipad \
    --compile "$app/LaunchScreen.storyboardc" "$root/app/ios/LaunchScreen.storyboard"
xcrun actool "$root/app/ios/Lectio.icon" --compile "$app" --platform iphonesimulator \
    --minimum-deployment-target 26.0 --target-device iphone --target-device ipad \
    --app-icon Lectio --output-partial-info-plist /dev/null >/dev/null
codesign --force --sign - "$app"

if [[ -z "$udid" ]]; then
    udid="$(xcrun simctl list devices -j | python3 -c '
import json, sys
name = sys.argv[1]
for devices in json.load(sys.stdin)["devices"].values():
    for d in devices:
        if d["name"] == name and d["isAvailable"]:
            print(d["udid"]); sys.exit()
' "$device_name")"
fi
if [[ -z "$udid" ]]; then
    udid="$(xcrun simctl create "$device_name" "$device_type" "$runtime")"
fi

# 只启动模拟器，不打开 Simulator.app：本机的 Xcode 里不一定带它，画面可以用其他方式查看。
xcrun simctl boot "$udid" 2>/dev/null || true
# 刚开机时 SpringBoard 还没就绪，这时启动的应用会被直接收走。
xcrun simctl bootstatus "$udid" -b >/dev/null
xcrun simctl install "$udid" "$app"
xcrun simctl terminate "$udid" "$bundle_id" 2>/dev/null || true
# simctl 会把 SIMCTL_CHILD_ 前缀的环境变量去掉前缀后传给应用。
SIMCTL_CHILD_LECTIO_BOOK="$book" xcrun simctl launch "$udid" "$bundle_id"
printf '已在模拟器 %s 上启动 Lectio\n' "$udid"
