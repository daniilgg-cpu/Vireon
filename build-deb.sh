#!/usr/bin/env bash
# Сборка vireon_1.0.0_amd64.deb: release-сборка + структура пакета + dpkg-deb.
# Запуск: ./build-deb.sh   (из любой папки)
set -euo pipefail

cd "$(dirname "$0")"

PKG_NAME="vireon"
VERSION="1.0.0"
ARCH="amd64"
OUT="${PKG_NAME}_${VERSION}_${ARCH}.deb"
STAGING="pkg/$PKG_NAME"

if [ ! -x target/release/vireon ]; then
    echo "==> Бинарника нет, собираю: cargo build --release"
    cargo build --release
fi

echo "==> Готовлю структуру пакета"
rm -rf "$STAGING"
mkdir -p "$STAGING/DEBIAN" \
         "$STAGING/usr/bin" \
         "$STAGING/usr/share/applications" \
         "$STAGING/usr/share/icons/hicolor/256x256/apps"

cp target/release/vireon "$STAGING/usr/bin/"
cp ui/images/jemchug-logo.png "$STAGING/usr/share/icons/hicolor/256x256/apps/vireon.png"

cat > "$STAGING/usr/share/applications/vireon.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Vireon
Comment=Универсальная AI-среда
Exec=vireon
Icon=vireon
Categories=Development;Network;
Terminal=false
EOF

cat > "$STAGING/DEBIAN/control" <<EOF
Package: $PKG_NAME
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: daniilgg-cpu <daniilgg130@gmail.com>
Depends: libfontconfig1, libxkbcommon0, libgl1, libegl1, libxcb1, libx11-6
Description: Vireon — универсальная AI-среда (локальные и облачные модели)
EOF

echo "==> Собираю $OUT"
dpkg-deb --build "$STAGING" "$OUT"

echo
echo "Готово: $OUT"
echo "Установка: sudo apt install ./$OUT"
