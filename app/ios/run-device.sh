#!/usr/bin/env bash
# 编译 Lectio 的真机版，签名后装到连着的 iPhone 或 iPad 上并启动。LECTIO_DEVICE=<UDID> 指定哪一台。
# 用法：app/ios/run-device.sh [--debug] [--probe] [要打开的 EPUB 路径]
#       app/ios/run-device.sh --pull-probe
# --probe 带着 LECTIO_PROBE=1 启动：App 自己翻 24 页，把帧间隔和正文字体写进容器里的 Documents/probe.log
# （见 app/src/reader/probe.rs）；约一分钟后用 --pull-probe 取回到 target/probe.log 并打印出来。
# 需要钥匙串里有 Apple Development 证书，Xcode 的描述文件目录里有覆盖 com.gokwok.lectio 和这台手机的开发描述文件。
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
profile=release
cargo_flags=(--release)
probe=0
pull_probe=0
while [[ "${1:-}" == --* ]]; do
    case "$1" in
        --debug)
            profile=debug
            cargo_flags=()
            ;;
        --probe) probe=1 ;;
        --pull-probe) pull_probe=1 ;;
        *)
            echo "不认识的参数 $1" >&2
            exit 1
            ;;
    esac
    shift
done

bundle_id="com.gokwok.lectio"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
app="$target_dir/ios-device/Lectio.app"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

# 第一台连着的、已配对的真机 iPhone 或 iPad。
device="${LECTIO_DEVICE:-}"
[[ -n "$device" ]] || device="$(xcrun devicectl list devices --json-output "$scratch/devices.json" >/dev/null && python3 -c '
import json, sys
for d in json.load(open(sys.argv[1]))["result"]["devices"]:
    hw = d["hardwareProperties"]
    if hw.get("reality") == "physical" and hw.get("deviceType") in ("iPhone", "iPad") and d["connectionProperties"].get("pairingState") == "paired" and d["connectionProperties"].get("tunnelState") != "unavailable":
        print(hw["udid"]); sys.exit()
' "$scratch/devices.json")"
if [[ -z "$device" ]]; then
    echo "没有找到连着的 iPhone 或 iPad" >&2
    exit 1
fi

if [[ "$pull_probe" == 1 ]]; then
    xcrun devicectl device copy from --device "$device" \
        --domain-type appDataContainer --domain-identifier "$bundle_id" \
        --source Documents/probe.log --destination "$target_dir/probe.log" >/dev/null
    cat "$target_dir/probe.log"
    exit
fi

book="${1:-}"
if [[ -n "$book" && ! -f "$book" ]]; then
    echo "找不到图书：$book" >&2
    exit 1
fi
cd "$root"
IPHONEOS_DEPLOYMENT_TARGET=26.0 \
    cargo build -p lectio --target aarch64-apple-ios ${cargo_flags[@]+"${cargo_flags[@]}"}

# 找一个没过期、证书在钥匙串里有效、包含这台手机、应用 ID 能匹配 bundle id 的开发描述文件，精确匹配优先于通配符。
identities="$(security find-identity -v -p codesigning | awk '/Apple Development/ {print $2}')"
pick="$(python3 - "$device" "$bundle_id" "$scratch" $identities <<'PY'
import glob, hashlib, os, plistlib, subprocess, sys, datetime
device, bundle_id, scratch, *identities = sys.argv[1:]
best = None
for path in glob.glob(os.path.expanduser("~/Library/Developer/Xcode/UserData/Provisioning Profiles/*.mobileprovision")):
    plist = plistlib.loads(subprocess.run(["security", "cms", "-D", "-i", path], capture_output=True).stdout)
    if plist["ExpirationDate"] < datetime.datetime.now() or device not in plist.get("ProvisionedDevices", []):
        continue
    app_id = plist["Entitlements"]["application-identifier"].split(".", 1)[1]
    if app_id not in (bundle_id, "*"):
        continue
    certs = {hashlib.sha1(der).hexdigest().upper() for der in plist["DeveloperCertificates"]}
    identity = next((i for i in identities if i in certs), None)
    if identity is None:
        continue
    rank = 0 if app_id == bundle_id else 1
    if best is None or rank < best[0]:
        best = (rank, path, identity, plist["Entitlements"])
if best is None:
    sys.exit("没有可用的开发描述文件")
_, path, identity, entitlements = best
team = entitlements["com.apple.developer.team-identifier"]
entitlements["application-identifier"] = f"{team}.{bundle_id}"
entitlements["keychain-access-groups"] = [f"{team}.{bundle_id}"]
with open(os.path.join(scratch, "entitlements.plist"), "wb") as f:
    plistlib.dump(entitlements, f)
print(path)
print(identity)
PY
)"
provision="$(sed -n 1p <<<"$pick")"
identity="$(sed -n 2p <<<"$pick")"

rm -rf "$app"
mkdir -p "$app"
cp "$target_dir/aarch64-apple-ios/$profile/lectio" "$app/lectio"
cp "$root/app/ios/Info.plist" "$app/Info.plist"
cp -R "$root/app/ios/"*.lproj "$root/app/ios/RadioCovers" "$root/app/ios/Receiver" "$app/"
xcrun ibtool --minimum-deployment-target 26.0 --target-device iphone --target-device ipad \
    --compile "$app/LaunchScreen.storyboardc" "$root/app/ios/LaunchScreen.storyboard"
xcrun actool "$root/app/ios/Lectio.icon" --compile "$app" --platform iphoneos \
    --minimum-deployment-target 26.0 --target-device iphone --target-device ipad \
    --app-icon Lectio --output-partial-info-plist /dev/null >/dev/null
cp "$provision" "$app/embedded.mobileprovision"
if [[ -n "$book" ]]; then
    cp "$book" "$app/book.epub"
fi
codesign --force --sign "$identity" --entitlements "$scratch/entitlements.plist" "$app"

xcrun devicectl device install app --device "$device" "$app"
launch_flags=(--terminate-existing)
if [[ "$probe" == 1 ]]; then
    launch_flags+=(--environment-variables '{"LECTIO_PROBE": "1"}')
fi
xcrun devicectl device process launch --device "$device" "${launch_flags[@]}" "$bundle_id"
printf '已在 %s 上启动 Lectio\n' "$device"
