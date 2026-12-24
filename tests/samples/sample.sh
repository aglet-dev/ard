#!/usr/bin/env bash
# Builds and installs the tool.

set -euo pipefail

# Where to install.
PREFIX="${PREFIX:-$HOME/.local}"
readonly VERSION=1.2.3 REPO='https://example.com/tool.git'
export API_TOKEN="s3cr3t-value"
declare -A sizes=([small]=1 [large]=10)
declare -r -i LIMIT=20
options=(--quiet --color=never)
PREFIX="${PREFIX%/}"
options+=(--force)
plain=1 other=2

# Prints a message.
# To stderr, so that output can be piped.
log() {
  local level=$1
  local message="$2"
  printf '%s: %s\n' "$level" "$message" >&2
}

die() { log error "$1"; exit 1; }

function usage {
  cat <<'USAGE'
usage: install [options]
not_a_function() {
  echo no
}
USAGE
}

function has_command() {
  command -v "$1" > /dev/null 2>&1
}

# In a subshell, so that the directory stays.
in_directory() (
  cd "$1"
  shift
  "$@"
)

tool::build()
{
  local target=$1
  for part in core cli; do
    log info "building $part"
    if ! cargo build -p "$part" --target "$target"; then
      die "cannot build $part"
    fi
  done
}

detect-platform() {
  case "$(uname -s)" in
    Linux*)
      echo linux
      ;;
    Darwin*)
      echo macos
      ;;
    *)
      return 1
      ;;
  esac
}

if [ "${VERBOSE:-0}" = 1 ]; then
  trace() {
    set -x
  }
  level=debug
else
  trace() { :; }
fi

outer() {
  # Only there once the outer one has run.
  inner() {
    echo inner
  }
  inner
}

read_config() {
  while IFS='=' read -r key value; do
    [[ $key =~ ^# ]] && continue
    case $key in
      prefix) PREFIX=$value ;;
      limit) limit=$value ;;
    esac
  done < "$1"
  retry=$((retry + 1))
}

remove_old() { # Comment behind the bracket.
  find "$PREFIX" -name '*.old' -exec rm {} \;
}

main() {
  local file
  while [ $# -gt 0 ]; do
    case $1 in
      -h | --help) usage; exit 0 ;;
      --prefix) PREFIX=$2; shift 2 ;;
      *) file=$1; shift ;;
    esac
  done
  read_config "${file:-config}"
  tool::build "$(detect-platform)"
}

# Looks at everything that has gone wrong before.
doctor() {
  local failed=0 result

  # The disk.
  if [ -z "${SKIP_DISK:-}" ]; then
    log info "looking at the disk"
    result=$(df -Pk "$PREFIX" | awk 'NR == 2 { print $4 }')
    case "$result" in
      '')
        log warn "not enough room"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the disk"
  fi

  # The network.
  if [ -z "${SKIP_NETWORK:-}" ]; then
    log info "looking at the network"
    result=$(curl -sI "$REPO" | head -n 1)
    case "$result" in
      '')
        log warn "no way to the server"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the network"
  fi

  # The compiler.
  if [ -z "${SKIP_COMPILER:-}" ]; then
    log info "looking at the compiler"
    result=$(cargo --version)
    case "$result" in
      '')
        log warn "no compiler"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the compiler"
  fi

  # The shell.
  if [ -z "${SKIP_SHELL:-}" ]; then
    log info "looking at the shell"
    result=$(printf %s "$BASH_VERSION")
    case "$result" in
      '')
        log warn "an old shell"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the shell"
  fi

  # The locale.
  if [ -z "${SKIP_LOCALE:-}" ]; then
    log info "looking at the locale"
    result=$(locale | grep LC_ALL)
    case "$result" in
      '')
        log warn "no locale"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the locale"
  fi

  # The memory.
  if [ -z "${SKIP_MEMORY:-}" ]; then
    log info "looking at the memory"
    result=$(awk '/MemFree/ { print $2 }' /proc/meminfo)
    case "$result" in
      '')
        log warn "not enough memory"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the memory"
  fi

  # The clock.
  if [ -z "${SKIP_CLOCK:-}" ]; then
    log info "looking at the clock"
    result=$(date -u +%s)
    case "$result" in
      '')
        log warn "a wrong clock"
        failed=$((failed + 1))
        ;;
      0 | *[!0-9.]*)
        log info "found $result"
        ;;
      *)
        log info "fine: $result"
        ;;
    esac
  else
    log info "left out the clock"
  fi

  while read -r line; do
    if [[ $line == error* ]]; then
      failed=$((failed + 1))
    elif [[ $line == warning* ]]; then
      log warn "${line#warning: }"
    fi
    [ "$failed" -gt "$LIMIT" ] && break
  done < "$LOG_FILE"

  return "$failed"
}

# What it takes on linux.
prepare_linux() {
  local missing=()
  local tool
  for tool in git curl tar make; do
    has_command "$tool" || missing+=("$tool")
  done
  if [ "${#missing[@]}" -eq 0 ]; then
    log info 'nothing is missing'
    return 0
  fi
  if ! has_command apt-get; then
    die "cannot install ${missing[*]} without apt-get"
  fi
  apt-get install -y "${missing[@]}"
}

# What it takes on macos.
prepare_macos() {
  local missing=()
  local tool
  for tool in git curl tar make; do
    has_command "$tool" || missing+=("$tool")
  done
  if [ "${#missing[@]}" -eq 0 ]; then
    log info 'nothing is missing'
    return 0
  fi
  if ! has_command brew; then
    die "cannot install ${missing[*]} without brew"
  fi
  brew install -y "${missing[@]}"
}

# What it takes on windows.
prepare_windows() {
  local missing=()
  local tool
  for tool in git curl tar make; do
    has_command "$tool" || missing+=("$tool")
  done
  if [ "${#missing[@]}" -eq 0 ]; then
    log info 'nothing is missing'
    return 0
  fi
  if ! has_command winget; then
    die "cannot install ${missing[*]} without winget"
  fi
  winget install -y "${missing[@]}"
}

write_completion_bash() {
  mkdir -p "$PREFIX/share/bash"
  cat > "$PREFIX/share/bash/tool" <<-EOF
	complete_bash() {
	  tool --complete "$1"
	}
	EOF
}

write_completion_zsh() {
  mkdir -p "$PREFIX/share/zsh"
  cat > "$PREFIX/share/zsh/tool" <<-EOF
	complete_zsh() {
	  tool --complete "$1"
	}
	EOF
}

write_completion_fish() {
  mkdir -p "$PREFIX/share/fish"
  cat > "$PREFIX/share/fish/tool" <<-EOF
	complete_fish() {
	  tool --complete "$1"
	}
	EOF
}

write_completion_elvish() {
  mkdir -p "$PREFIX/share/elvish"
  cat > "$PREFIX/share/elvish/tool" <<-EOF
	complete_elvish() {
	  tool --complete "$1"
	}
	EOF
}

# Gives up after a while.
wait_for_port() {
  local tries=0
  until test_port "$1"; do
    tries=$((tries + 1))
    if ((tries > ${2:-10})); then
      log error "gave up on $1"
      return 1
    fi
    sleep 1
  done
}
test_port() [[ -e $1 ]]

# Gives up after a while.
wait_for_file() {
  local tries=0
  until test_file "$1"; do
    tries=$((tries + 1))
    if ((tries > ${2:-10})); then
      log error "gave up on $1"
      return 1
    fi
    sleep 1
  done
}
test_file() [[ -e $1 ]]

# Gives up after a while.
wait_for_process() {
  local tries=0
  until test_process "$1"; do
    tries=$((tries + 1))
    if ((tries > ${2:-10})); then
      log error "gave up on $1"
      return 1
    fi
    sleep 1
  done
}
test_process() [[ -e $1 ]]

# Runs a command again until it works.
retry() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# Asks before going on.
function confirm { echo "$*"; }
# Puts a separator between words.
join_by()
{
  # Nothing to do yet.
  :
}

# Takes blanks off both ends.
trim() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# Small letters only.
function lower { echo "$*"; }
# Capital letters only.
upper()
{
  # Nothing to do yet.
  :
}

# Whether a list has a word.
contains() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# Whether this is the superuser.
function is_root { echo "$*"; }
# Stops if a tool is missing.
require()
{
  # Nothing to do yet.
  :
}

# One at a time.
with_lock() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# The time in UTC.
function timestamp { echo "$*"; }
# Colors for a terminal.
color()
{
  # Nothing to do yet.
  :
}

# Shows that something is going on.
spinner() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# Keeps the old files.
function backup { echo "$*"; }
# Brings the old files back.
restore()
{
  # Nothing to do yet.
  :
}

# Drops the oldest log.
rotate() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# Compares the checksum.
function verify { echo "$*"; }
# Signs the archive.
sign()
{
  # Nothing to do yet.
  :
}

# Uploads the archive.
publish() {
  local value="${1:-}" # The first one.
  if [ -z "$value" ]; then
    return 1
  fi
  echo "$value"
}

# Says that it is done.
function notify { echo "$*"; }
fetch() { curl -fsSL "$1"; }
checksum() { sha256sum "$1" | cut -d ' ' -f 1; }
unpack() { tar -xzf "$1" -C "$2"; }
link() { ln -sf "$1" "$2"; }
clean() { rm -rf "$BUILD"; }
version() { echo "$VERSION"; }
BUILD=$(mktemp -d)
ARCHIVE="$BUILD/tool.tar.gz"
LOG_FILE=$BUILD/log
TIMEOUT=30
RETRIES=3
MIRROR=
# Runs only when called directly.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
fi
