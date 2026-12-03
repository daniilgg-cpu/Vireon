#!/usr/bin/env bash
# Кросс-сборка vireon.exe (Windows x64) из Linux: rustup target + mingw-w64.
# Запуск: ./build-exe.sh   (из любой папки)
# Готовый файл: vireon.exe в корне проекта — копируйте его на Windows и запускайте.
set -euo pipefail

cd "$(dirname "$0")"

TARGET="x86_64-pc-windows-gnu"
OUT="vireon.exe"
BIN="target/$TARGET/release/vireon.exe"

echo "==> Проверка rustup и целевой платформы $TARGET"
if ! command -v rustup >/dev/null 2>&1; then
    echo "Ошибка: rustup не найден. Установите: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
fi
rustup target add "$TARGET"

echo "==> Проверка mingw-w64 (компилятор для Windows)"
if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
    echo "==> mingw-w64 не найден, устанавливаю (нужен sudo)"
    sudo apt-get update
    sudo apt-get install -y mingw-w64
fi

echo "==> Настройка линкера (.cargo/config.toml)"
mkdir -p .cargo
CONFIG=".cargo/config.toml"
touch "$CONFIG"
if ! grep -q "target.$TARGET" "$CONFIG"; then
    cat >> "$CONFIG" <<EOF

[target.$TARGET]
linker = "x86_64-w64-mingw32-gcc"
ar = "x86_64-w64-mingw32-ar"
EOF
fi

if [ ! -x "$BIN" ]; then
    echo "==> Сборка: cargo build --release --target $TARGET --no-default-features (первый раз — долго)"
    cargo build --release --target "$TARGET" --no-default-features
else
    echo "==> Готовый $BIN найден. Пересобрать заново: rm -rf target/$TARGET && ./build-exe.sh"
fi

echo "==> Копирую $OUT в корень проекта"
cp "$BIN" "$OUT"

echo
echo "Готово: $OUT"
echo "Перенесите файл на Windows и запустите двойным кликом."
