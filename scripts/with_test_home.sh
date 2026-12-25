#!/usr/bin/env bash
# Cargo starts every program through this (.cargo/config.toml). Tests save passwords, run shells and
# log in to servers, so they get an empty home of their own: nothing of that may end up with whoever
# runs them. Programs that are not tests are started as usual.
set -u
case "$(basename "$(dirname "$1")")" in
    debug | release | examples) exec "$@" ;;
esac
folder="${TMPDIR:-/tmp}"
home="$(mktemp -d "${folder%/}/tact-tests.XXXXXX")" || exit 1
trap 'rm -rf "$home"' EXIT
# Without this file zsh asks new users what to set up.
: > "$home/.zshrc"
unset SSH_AUTH_SOCK ZDOTDIR HISTFILE KUBECONFIG
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME
HOME="$home" "$@"
