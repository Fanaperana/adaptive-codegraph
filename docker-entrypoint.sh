#!/bin/sh
# `mcp` and `daemon` start those programs; everything else goes to the CLI.
case "$1" in
    mcp | daemon)
        program="adaptive-codegraph-$1"
        shift
        exec "$program" "$@"
        ;;
    *) exec adaptive-codegraph "$@" ;;
esac
