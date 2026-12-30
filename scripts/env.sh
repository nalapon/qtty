if [[ $(uname) == Linux ]]; then
    export QTTY_CLANG="${BLOOD_CC:-clang}"
    export BLOOD_CC="$PWD/scripts/cc.sh"
fi
