#!/usr/bin/env bash
# Сборка Vireon-x86_64.AppImage: release-сборка + AppDir + linuxdeploy.
# Запуск: ./build-appimage.sh   (из любой папки)
set -euo pipefail

cd "$(dirname "$0")"

APPDIR="AppDir"
DEPLOY_TOOL="linuxdeploy-x86_64.AppImage"

if [ ! -x target/release/vireon ]; then
    echo "==> Бинарника нет, собираю: cargo build --release"
    cargo build --release
fi

echo "==> Готовлю AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/256x256/apps"

cp target/release/vireon "$APPDIR/usr/bin/"
cp ui/images/jemchug-logo.png "$APPDIR/usr/share/icons/hicolor/256x256/apps/vireon.png"

cat > "$APPDIR/usr/share/applications/vireon.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Vireon
Comment=Универсальная AI-среда
Exec=vireon
Icon=vireon
Categories=Development;Network;
Terminal=false
EOF

if [ ! -x "$DEPLOY_TOOL" ]; then
    echo "==> Скачиваю linuxdeploy"
    wget -q "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/$DEPLOY_TOOL"
    chmod +x "$DEPLOY_TOOL"
fi

echo "==> Собираю AppImage"
ARCH=x86_64 ./"$DEPLOY_TOOL" --appdir "$APPDIR" --output appimage

echo
echo "Готово: $(ls -t Vireon-*.AppImage | head -n 1)"
echo "Запуск: chmod +x Vireon-*.AppImage && ./Vireon-*.AppImage"
