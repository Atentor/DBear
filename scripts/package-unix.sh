#!/usr/bin/env bash
# Package the native release built by Cargo. Run from the repository root.
set -euo pipefail

binary="$(pwd)/target/release/DBear"
output="$(pwd)/dist"
project="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$output"
test -x "$binary"

install_notices() {
    local dest="$1"
    mkdir -p "$dest/vendor/oracledb" "$dest/vendor/mysql"
    cp "$project/THIRD_PARTY_NOTICES.md" "$project/docs/mysql.md" "$project/docs/sql-server.md" "$dest/"
    cp "$project"/vendor/mysql/{LICENSE-MIT,LICENSE-APACHE,DBEAR.md} "$dest/vendor/mysql/"
    cp "$project"/vendor/oracledb/{LICENSE.txt,LICENSE-DES.txt,DBEAR.md} "$dest/vendor/oracledb/"
}

cd "$work"
case "$(uname -s)" in
    Linux)
        test "$(uname -m)" = x86_64
        # Fail packaging on an accidental OPENSSL_NO_VENDOR build. The host
        # supplies CA roots, not a particular OpenSSL ABI.
        dependencies="$(readelf -d "$binary")"
        if grep -Eq 'NEEDED.*lib(crypto|ssl)\.so' <<<"$dependencies"; then
            echo "O AppImage exige OpenSSL incorporado. Confira OPENSSL_NO_VENDOR." >&2
            exit 1
        fi
        mkdir -p AppDir/usr/share/doc/DBear
        cp "$binary" AppDir/AppRun
        cp "$project/assets/Logo.png" AppDir/DBear.png
        install_notices AppDir/usr/share/doc/DBear
        mkdir -p AppDir/usr/share/doc/DBear/vendor/openssl
        cp "$project/vendor/openssl/LICENSE.txt" AppDir/usr/share/doc/DBear/vendor/openssl/
        cat > AppDir/DBear.desktop <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=DBear
Exec=DBear
Icon=DBear
Categories=Development;Database;
Terminal=false
DESKTOP
        # Desktop integrations may invoke Exec directly inside the AppDir.
        mkdir -p AppDir/usr/bin
        ln -s ../../AppRun AppDir/usr/bin/DBear
        curl -fsSL --retry 3 -o appimagetool https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
        curl -fsSL --retry 3 -o runtime https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
        echo 'ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0  appimagetool' | sha256sum -c -
        echo '2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  runtime' | sha256sum -c -
        chmod +x appimagetool
        ARCH=x86_64 ./appimagetool --appimage-extract-and-run --runtime-file runtime AppDir "$output/DBear-linux-x86_64.AppImage"
        ;;
    Darwin)
        arch="$(uname -m)"
        case "$arch" in arm64|x86_64) ;; *) exit 1 ;; esac
        lipo "$binary" -verify_arch "$arch"
        # LC_BUILD_VERSION must agree with LSMinimumSystemVersion.
        xcrun vtool -show-build "$binary" | awk '
            $1 == "minos" && $2 ~ /^12\.0(\.0)?$/ { valid=1 }
            END { exit !valid }
        '
        version="${DBEAR_RELEASE_TAG#v}"
        # CFBundleShortVersionString requires three numeric components.
        numeric_version="${version%%-*}"
        [[ "$numeric_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
        contents="$work/image/DBear.app/Contents"
        mkdir -p "$contents/MacOS" "$contents/Resources" DBear.iconset
        cp "$binary" "$contents/MacOS/DBear"
        install_notices "$contents/Resources"
        for size in 16 32 128 256 512; do
            sips -z "$size" "$size" "$project/assets/Logo.png" --out "DBear.iconset/icon_${size}x${size}.png" >/dev/null
            double=$((2 * size))
            sips -z "$double" "$double" "$project/assets/Logo.png" --out "DBear.iconset/icon_${size}x${size}@2x.png" >/dev/null
        done
        iconutil -c icns DBear.iconset -o "$contents/Resources/DBear.icns"
        cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleExecutable</key><string>DBear</string>
    <key>CFBundleIdentifier</key><string>com.atentor.dbear</string>
    <key>CFBundleName</key><string>DBear</string>
    <key>CFBundleIconFile</key><string>DBear.icns</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$numeric_version</string>
    <key>CFBundleVersion</key><string>$numeric_version</string>
    <key>LSMinimumSystemVersion</key><string>${MACOSX_DEPLOYMENT_TARGET:?}</string>
    <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
        plutil -lint "$contents/Info.plist"
        codesign --force --sign - "$work/image/DBear.app"
        codesign --verify --strict "$work/image/DBear.app"
        ln -s /Applications "$work/image/Applications"
        hdiutil create -ov -volname DBear -srcfolder "$work/image" -format UDZO "$output/DBear-macos-$arch.dmg"
        hdiutil verify "$output/DBear-macos-$arch.dmg"
        ;;
    *) echo 'Run on Linux or macOS.' >&2; exit 1 ;;
esac
