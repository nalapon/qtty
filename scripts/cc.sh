#!/usr/bin/env bash
# Blood filters CPATH when it invokes Clang. Use the platform development packages.
set -euo pipefail
flags=()
if [[ $(uname) == Linux ]]; then
    read -r -a secret_flags <<< "$(pkg-config --cflags libsecret-1)"
    flags+=("${secret_flags[@]}")
fi
exec "${QTTY_CLANG:-clang}" "${flags[@]}" "$@"
