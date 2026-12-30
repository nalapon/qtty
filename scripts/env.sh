if [[ $(uname) == Darwin ]] && command -v brew >/dev/null; then
    export PATH="$(brew --prefix libpq)/bin:$PATH"
fi
export LIBRARY_PATH="$(pg_config --libdir)${LIBRARY_PATH:+:$LIBRARY_PATH}"
if [[ $(uname) == Linux ]]; then
    export QTTY_CLANG="${BLOOD_CC:-clang}"
    export BLOOD_CC="$PWD/scripts/cc.sh"
fi
