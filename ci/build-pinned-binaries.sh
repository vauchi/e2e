#!/bin/sh
# SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
#
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the relay and OHTTP relay at the commits ci/pins.env names, and
# the current scripted CLI from e2e/test-driver (vauchi/private#1233).
# External components use their mains with E2E_PIN_MODE=heads (the nightly
# heads lane). A cached binary is reused only when its commit marker and its
# build profile and Core tag match; the profiles select the e2e test clock and fault
# routes these binaries are built with. With E2E_CORE_DIR, the relay and
# the CLI are built against that Core checkout instead of their pinned
# tag, and nothing is cached: a Core merge request testing its own commit
# (decision D8).
#
# Usage: ci/build-pinned-binaries.sh <bin-dir>
# Env:   E2E_PIN_MODE    pinned (default) or heads
#        E2E_CORE_DIR    a Core checkout to build the relay and CLI against
#        E2E_DEVICE_BACKEND  core skips the CLI, which the Core device does
#                        not run
#        E2E_CLI_DIR     an alternate driver checkout to build, with the Core
#                        it pins, instead of e2e/test-driver; never cached
#        CI_JOB_TOKEN    clones from gitlab.com/vauchi in CI

set -eu

bin_dir=${1:?usage: build-pinned-binaries.sh <bin-dir>}
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=pins.env
. "$here/pins.env"

RELAY_BUILD_PROFILE=e2e-test-clock-v1
CLI_BUILD_PROFILE=e2e-test-clock-v3
OHTTP_BUILD_PROFILE=e2e-faults-v1
# The OHTTP relay's fault routes are compiled in only under e2e-faults; a
# binary without this literal 404s them, whatever its marker says.
OHTTP_FAULT_ROUTE='__e2e/reorder-next-forward'

if [ -n "${CI_JOB_TOKEN:-}" ]; then
    gitlab="https://gitlab-ci-token:${CI_JOB_TOKEN}@gitlab.com/vauchi"
else
    gitlab="https://gitlab.com/vauchi"
fi

mode=${E2E_PIN_MODE:-pinned}
case "$mode" in
    pinned) ;;
    heads)
        head_of() { git ls-remote --heads "$gitlab/$1.git" main | cut -f1; }
        RELAY_SHA=$(head_of relay)
        OHTTP_RELAY_SHA=$(head_of ohttp-relay)
        for sha in "$RELAY_SHA" "$OHTTP_RELAY_SHA"; do
            [ -n "$sha" ] || { echo "FAIL: could not resolve a main head" >&2; exit 1; }
        done
        ;;
    *)
        echo "FAIL: E2E_PIN_MODE must be pinned or heads, not '$mode'" >&2
        exit 2
        ;;
esac

driver_sha=$(git -C "$here/.." rev-parse HEAD 2>/dev/null || echo e2e-test-driver)

mkdir -p "$bin_dir"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fetch_at() { # repo commit dest
    git init -q "$3"
    git -C "$3" fetch --depth=1 "$gitlab/$1.git" "$2"
    git -C "$3" checkout -q FETCH_HEAD
}

# The component runs the set's Core: its pinned tag, checked, or the
# Core checkout E2E_CORE_DIR names. Heads run as they are.
use_core() { # dest
    if [ -n "${E2E_CORE_DIR:-}" ]; then
        sh "$here/point-core-at.sh" "$E2E_CORE_DIR" "$1/Cargo.toml"
    elif [ "$mode" = pinned ]; then
        sh "$here/check-core-pin.sh" "$1/Cargo.toml" "$CORE_TAG"
    fi
}

cached() { # name commit profile binary...
    [ -z "${E2E_CORE_DIR:-}" ] || return 1
    c_name=$1
    c_commit=$2
    c_profile=$3
    shift 3
    [ -f "$bin_dir/$c_name.sha" ] && [ "$(cat "$bin_dir/$c_name.sha")" = "$c_commit" ] || return 1
    [ -f "$bin_dir/$c_name.build-profile" ] && [ "$(cat "$bin_dir/$c_name.build-profile")" = "$c_profile" ] || return 1
    case "$mode:$c_name" in
        pinned:relay|pinned:cli)
            [ -f "$bin_dir/$c_name.core-tag" ] && [ "$(cat "$bin_dir/$c_name.core-tag")" = "$CORE_TAG" ] || return 1
            ;;
    esac
    for c_bin in "$@"; do
        [ -x "$bin_dir/$c_bin" ] || return 1
    done
}

mark() { # name commit profile
    echo "$2" > "$bin_dir/$1.sha"
    echo "$3" > "$bin_dir/$1.build-profile"
    case "$1" in
        relay|cli)
            if [ -n "${E2E_CORE_DIR:-}" ]; then
                echo candidate > "$bin_dir/$1.core-tag"
            elif [ "$mode" = pinned ]; then
                echo "$CORE_TAG" > "$bin_dir/$1.core-tag"
            else
                echo heads > "$bin_dir/$1.core-tag"
            fi
            ;;
    esac
}

# The relay has no --version: started bare it refuses to serve without
# TLS and exits 1, so the markers alone decide.
if cached relay "$RELAY_SHA" "$RELAY_BUILD_PROFILE" vauchi-relay vauchi-ohttp-anchor; then
    echo "relay cached at $RELAY_SHA"
else
    echo "Building relay at $RELAY_SHA..."
    fetch_at relay "$RELAY_SHA" "$work/relay"
    use_core "$work/relay"
    cargo build --release --features e2e-test-clock --manifest-path "$work/relay/Cargo.toml"
    cp "$work/relay/target/release/vauchi-relay" "$work/relay/target/release/vauchi-ohttp-anchor" "$bin_dir/"
    mark relay "$RELAY_SHA" "$RELAY_BUILD_PROFILE"
fi

if [ "${E2E_DEVICE_BACKEND:-cli}" = core ]; then
    # The Core device calls Core in-process, so no test needs the CLI, and
    # a Core change the CLI has yet to follow must not fail here (#1118).
    echo "CLI not built: E2E_DEVICE_BACKEND=core"
elif [ -n "${E2E_CLI_DIR:-}" ]; then
    # A CLI merge request tests its own checkout against the Core it pins,
    # not e2e's: at a Core pin bump the two differ on purpose (#1118).
    echo "Building the e2e CLI from $E2E_CLI_DIR..."
    cargo build --features e2e-test-clock --manifest-path "$E2E_CLI_DIR/Cargo.toml"
    cp "$E2E_CLI_DIR/target/debug/vauchi" "$bin_dir/"
    mark cli checkout "$CLI_BUILD_PROFILE"
elif cached cli "$driver_sha" "$CLI_BUILD_PROFILE" vauchi &&
    "$bin_dir/vauchi" --version > /dev/null 2>&1; then
    echo "CLI cached from e2e at $driver_sha"
else
    echo "Building the current e2e CLI from test-driver..."
    use_core "$here/../test-driver"
    cargo build --features e2e-test-clock --manifest-path "$here/../test-driver/Cargo.toml"
    cp "$here/../test-driver/target/debug/vauchi" "$bin_dir/"
    mark cli "$driver_sha" "$CLI_BUILD_PROFILE"
fi

# The interop tests run the previous store release's CLI beside the
# current one (vauchi/private#1111). It keeps the Core it shipped with,
# whatever E2E_CORE_DIR or heads mode do to the current set; before the
# first store release (PREVIOUS_CLI_SHA=none) the current CLI stands in.
previous_dir="$bin_dir/previous"
if [ "${E2E_DEVICE_BACKEND:-cli}" = core ]; then
    echo "Previous CLI not built: E2E_DEVICE_BACKEND=core"
elif [ "$PREVIOUS_CLI_SHA" = none ]; then
    mkdir -p "$previous_dir"
    cp "$bin_dir/vauchi" "$previous_dir/vauchi"
    echo "Previous CLI: none released yet; the current CLI stands in"
elif [ -f "$previous_dir/vauchi.sha" ] &&
    [ "$(cat "$previous_dir/vauchi.sha")" = "$PREVIOUS_CLI_SHA:$CLI_BUILD_PROFILE" ] &&
    "$previous_dir/vauchi" --version > /dev/null 2>&1; then
    echo "Previous CLI cached at $PREVIOUS_CLI_SHA"
else
    echo "Building the previous CLI at $PREVIOUS_CLI_SHA..."
    fetch_at cli-display "$PREVIOUS_CLI_SHA" "$work/previous-cli"
    sh "$here/check-previous-core-pin.sh" "$work/previous-cli/Cargo.toml" "$CORE_TAG"
    cargo build --features e2e-test-clock --manifest-path "$work/previous-cli/Cargo.toml"
    mkdir -p "$previous_dir"
    cp "$work/previous-cli/target/debug/vauchi" "$previous_dir/vauchi"
    echo "$PREVIOUS_CLI_SHA:$CLI_BUILD_PROFILE" > "$previous_dir/vauchi.sha"
fi

if cached ohttp "$OHTTP_RELAY_SHA" "$OHTTP_BUILD_PROFILE" vauchi-ohttp-relay &&
    grep -qa "$OHTTP_FAULT_ROUTE" "$bin_dir/vauchi-ohttp-relay"; then
    echo "OHTTP relay cached at $OHTTP_RELAY_SHA"
else
    echo "Building the OHTTP relay at $OHTTP_RELAY_SHA..."
    fetch_at ohttp-relay "$OHTTP_RELAY_SHA" "$work/ohttp-relay"
    cargo build --release --features e2e-faults --manifest-path "$work/ohttp-relay/Cargo.toml"
    grep -qa "$OHTTP_FAULT_ROUTE" "$work/ohttp-relay/target/release/vauchi-ohttp-relay" || {
        echo "FAIL: the built OHTTP relay lacks its e2e-faults routes" >&2
        exit 1
    }
    cp "$work/ohttp-relay/target/release/vauchi-ohttp-relay" "$bin_dir/"
    mark ohttp "$OHTTP_RELAY_SHA" "$OHTTP_BUILD_PROFILE"
fi

{
    echo "mode=$mode"
    if [ -n "${E2E_CORE_DIR:-}" ]; then
        echo "core=$E2E_CORE_DIR"
    elif [ "$mode" = heads ]; then
        echo "core=each component's own pin"
    else
        echo "core=$CORE_TAG"
    fi
    echo "relay=$RELAY_SHA"
    echo "ohttp_relay=$OHTTP_RELAY_SHA"
    if [ "${E2E_DEVICE_BACKEND:-cli}" = core ]; then
        echo "cli=not built (Core device)"
    elif [ -n "${E2E_CLI_DIR:-}" ]; then
        echo "cli=$E2E_CLI_DIR"
    else
        echo "cli=e2e@$driver_sha"
    fi
    if [ "${E2E_DEVICE_BACKEND:-cli}" = core ]; then
        echo "previous_cli=not built (Core device)"
    elif [ "$PREVIOUS_CLI_SHA" = none ]; then
        echo "previous_cli=none released; the current CLI stands in"
    else
        echo "previous_cli=$PREVIOUS_CLI_SHA"
    fi
} > "$bin_dir/set.txt"
echo "Set under test ($mode):"
sed 's/^/  /' "$bin_dir/set.txt"
