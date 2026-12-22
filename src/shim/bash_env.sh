# Created by 'ard shims'. bash reads this file first when BASH_ENV names it.
# It must not print anything or change the options and exit code of the shell.
{
  _ard_next=${ARD_NEXT_BASH_ENV:-}
  # bash expands the value of BASH_ENV, so this does the same.
  case $_ard_next in *[\$\`]*) eval "_ard_next=\"$_ard_next\"" ;; esac
  if [ -n "$_ard_next" ] && [ -r "$_ard_next" ]; then . "$_ard_next" 2>&8; fi

  _ard_flags=$-
  set +eux
  if [ -n "${ARD_SHIM_DIR:-}" ]; then
    # Only a command string is a command of the agent. A script may be running
    # inside a pipeline that a shell without BASH_ENV started.
    if [ -z "${ARD_STDOUT_ID:-}" ] && [ -n "${BASH_EXECUTION_STRING:-}" ]; then
      { ARD_STDOUT_ID=$("${ARD_BIN:-}" __shim stdin-id $$ 0<&9); } 9>&1
      if [ -n "${ARD_STDOUT_ID:-}" ]; then export ARD_STDOUT_ID; fi
    fi
    case $ARD_SHIM_DIR in
      [A-Za-z]:/*) _ard_dir=/${ARD_SHIM_DIR%%:*}${ARD_SHIM_DIR#*:} ;; # Git Bash
      *) _ard_dir=$ARD_SHIM_DIR ;;
    esac
    # A login shell may have put the system's directories first.
    case ${PATH:-} in
      "$_ard_dir" | "$_ard_dir":*) ;;
      *) PATH=$_ard_dir${PATH:+:$PATH} ;;
    esac
  fi
  case $_ard_flags in *u*) set -u ;; esac
  case $_ard_flags in *e*) set -e ;; esac
  case $_ard_flags in
    *x*) unset _ard_next _ard_flags _ard_dir; set -x ;;
    *) unset _ard_next _ard_flags _ard_dir ;;
  esac
} 8>&2 2>/dev/null
