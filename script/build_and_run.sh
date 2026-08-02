#!/bin/zsh
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_BUNDLE="$ROOT_DIR/src-tauri/target/release/bundle/macos/MyTranslator.app"
APP_BINARY="$ROOT_DIR/src-tauri/target/release/my-translator"
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"

cd "$ROOT_DIR"

case "${1:-run}" in
  --verify)
    npm run build -- --bundles app
    test -d "$APP_BUNDLE"
    test -x "$APP_BINARY"
    codesign --verify --deep --strict "$APP_BUNDLE"
    echo "构建验证通过：$APP_BUNDLE"
    ;;
  --debug)
    npm run build -- --bundles app
    /usr/bin/lldb "$APP_BINARY"
    ;;
  --logs)
    /usr/bin/log stream --style compact --predicate 'process == "my-translator"'
    ;;
  run|*)
    npm run build -- --bundles app
    /usr/bin/pkill -x my-translator 2>/dev/null || true
    /usr/bin/open -n "$APP_BUNDLE"
    ;;
esac
