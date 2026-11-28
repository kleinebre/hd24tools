#!/bin/sh
set -eu

if [ -n "${HD24_RUST_TEST_XVFB:-}" ] || [ -n "${HD24_RUST_TEST_NO_XVFB:-}" ]; then
    exec cargo test "$@"
fi

if ! command -v xvfb-run >/dev/null 2>&1 || ! command -v xauth >/dev/null 2>&1; then
    exec cargo test "$@"
fi

HD24_RUST_TEST_XVFB=1 exec xvfb-run -a -s '-screen 0 1280x1024x24' cargo test "$@"
