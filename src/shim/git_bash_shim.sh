#!/bin/sh
# Created by 'ard shims'. Git Bash runs this file, other programs the .exe.
#
# Git Bash rewrites arguments that look like paths for a program that is not
# its own: a pattern '/foo/d' becomes 'C:/Program Files/Git/foo/d'. So this
# script starts the system command itself, and asks ard only what to do.

name=${0##*/}
dir=${0%/*}

find_system_command() {
  set -f
  IFS=:
  for entry in $PATH /usr/bin; do
    # Skips the directories of shims, also copies.
    if [ -e "$entry/ard.exe" ] && [ -e "$entry/bash_env.sh" ]; then continue; fi
    if [ -f "$entry/$name" ] && [ -x "$entry/$name" ]; then
      unset IFS
      system_command=$entry/$name
      return
    fi
  done
  echo "error: the system's '$name' was not found on PATH" >&2
  exit 127
}

# Every argument is passed twice: as it is, and for ard to open as a path.
ask_ard() {
  count=$#
  for argument; do set -- "$@" "--raw=$argument" "$argument"; done
  shift "$count"
  MSYS2_ARG_CONV_EXCL=--raw= "$dir/ard.exe" __shim answer "$name" "$@"
}

if [ -n "${ARD_STDOUT_ID:-}" ] && [ "${ARD_PASSTHROUGH-0}" = 0 ]; then
  ask_ard "$@"
  answer=$?
  limit() { "$dir/ard.exe" __shim limit "$answer"; }
  case $answer in
    0 | 2) exit "$answer" ;;
    2[0-3])
      find_system_command
      case $answer in
        20 | 22) (exec -a "$name" "$system_command" "$@") | limit ;;
        21 | 23) (exec -a "$name" "$system_command" "$@") 2>&1 | limit ;;
      esac
      status=("${PIPESTATUS[@]}")
      # ard ends early with 0 once the budget is spent and a match was found.
      if [ "${status[1]}" = 0 ]; then exit 0; fi
      exit "${status[0]}"
      ;;
  esac
fi

find_system_command
exec -a "$name" "$system_command" "$@"
