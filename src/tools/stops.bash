# Sourced by every bash a Meccha session starts (and run in the place of the
# programs that end processes): before anything is stopped, look which
# processes it would hit, and hold back when the session did not start them.
# How each program names its targets differs; the check is one.

# Was process $1 started by this session, however deep?
_meccha_own() {
  local at=$1 root=${MECCHA_SESSION_ID%%-sub-*} item stat hops=0 other=
  while [ "$at" -gt 1 ] && [ $((hops += 1)) -lt 64 ]; do
    if [ "$at" = "$MECCHA_PID" ]; then
      [ "$at" != "$1" ] && [ -z "$other" ]
      return
    fi
    while IFS= read -r -d '' item; do
      case $item in
        "MECCHA_SESSION_ID=$root" | "MECCHA_SESSION_ID=$root-sub-"*) return 0 ;;
        MECCHA_SESSION_ID=?*) other=1 ;;
      esac
    done 2>/dev/null <"/proc/$at/environ"
    stat=
    read -r stat 2>/dev/null <"/proc/$at/stat"
    stat=${stat##*) }
    stat=${stat#* }
    at=${stat%% *}
    case $at in '' | *[!0-9]*) return 1 ;; esac
  done
  return 1
}

_meccha_signal() { builtin kill -l "$1" >/dev/null 2>&1; }

# The processes `$name "$@"` would hit, in `pids`.
_meccha_targets() {
  local a skip= signal= pid group
  local -a rest=()
  case $name in
    kill)
      for a in "$@"; do
        if [ -n "$skip" ]; then
          skip=
          [ "$a" = 0 ] && return
          continue
        fi
        if [ "$signal" != all ]; then
          case $a in
            -0 | -l* | -L* | --list* | --table | --help | --version) return ;;
            --) signal=all; continue ;;
            -s | -n | -q | --signal | --queue) skip=1 signal=1; continue ;;
            --*) continue ;;
            -*) [ -z "$signal" ] && { signal=1; continue; } ;;
          esac
        fi
        signal=all
        case $a in
          -1) pids+=" $(ps -u "$EUID" -o pid= 2>/dev/null)" ;;
          -[0-9]*)
            while read -r pid group; do
              [ "$group" = "${a#-}" ] && pids+=" $pid"
            done < <(ps -A -o pid=,pgid= 2>/dev/null) ;;
          [1-9]*) pids+=" $a" ;;
        esac
      done ;;
    pkill)
      for a in "$@"; do
        [ -n "$skip" ] && { skip=; continue; }
        case $a in
          --signal | --queue | -q) skip=1; continue ;;
          --signal=* | --queue=* | --echo | --count) continue ;;
          --*) ;;
          -*[!cefinovxlA]*) _meccha_signal "${a#-}" && continue ;;
          -*) a=${a//[ec]/}; [ "$a" = - ] && continue ;;
        esac
        rest+=("$a")
      done
      pids=$(pgrep "${rest[@]}" 2>/dev/null) ;;
    killall)
      for a in "$@"; do
        [ -n "$skip" ] && { skip=; continue; }
        case $a in
          -l | --list | -V | --version) return ;;
          -s | --signal) skip=1; continue ;;
          --signal=* | --wait | --interactive | --quiet | --verbose) continue ;;
          --*) ;;
          -*) _meccha_signal "${a#-}" && continue; a=${a//[wiqv]/}; [ "$a" = - ] && continue ;;
        esac
        rest+=("$a")
      done
      # Signal 0 only looks.
      a=$(timeout 5 "$real" -v -s 0 "${rest[@]}" 2>&1)
      while [[ $a =~ \(([0-9]+)\)(.*) ]]; do
        pids+=" ${BASH_REMATCH[1]}"
        a=${BASH_REMATCH[2]}
      done ;;
    fuser)
      for a in "$@"; do
        case $a in
          --kill) signal=1; continue ;;
          --interactive) continue ;;
          -4 | -6 | --*) ;;
          -*)
            _meccha_signal "${a#-}" && continue
            [[ $a == *k* ]] && signal=1
            a=${a//[kiw]/}
            [ "$a" = - ] && continue ;;
        esac
        rest+=("$a")
      done
      [ -n "$signal" ] && pids=$("$real" "${rest[@]}" 2>/dev/null) ;;
  esac
}

# One line for each process given, a dozen at most.
_meccha_name() {
  local pid shown=0
  for pid in "$@"; do
    [ $((shown += 1)) -gt 12 ] && { echo "  and more"; break; }
    pid=$(ps -o pid=,etime=,args= -p "$pid" 2>/dev/null) || continue
    echo "  ${pid:0:200}"
  done
}

_meccha_stop() {
  local IFS=$' \t\n' name=$1 real=builtin pids= pid mine= others= path
  shift
  if [ "$name" != kill ]; then
    path=":$PATH:"
    path=${path//":$MECCHA_STOPS:"/:}
    path=${path#:}
    real=$(PATH=${path%:} && type -P "$name") || { echo "$name: command not found" >&2; return 127; }
  fi
  if [ -n "${MECCHA_SESSION_ID-}" ] && [ -r /proc/self/environ ]; then
    if [ -z "${MECCHA_ASKED-}" ] || [ "$MECCHA_ASKED" != "${MECCHA_HEARD-}" ]; then
      _meccha_targets "$@" || :
    fi
    for pid in $pids; do
      # Gone, or not in our power anyway.
      builtin kill -0 "$pid" 2>/dev/null || continue
      if ! _meccha_own "$pid"; then
        others+=" $pid"
      elif [ "$pid" != $$ ] && [ "$pid" != "$PPID" ]; then
        mine+=" $pid"
      fi
    done
  fi
  if [ -z "$others" ]; then
    [ "$name" = kill ] && { builtin kill "$@"; return; }
    # In place of this shell, which bears the same words and could be hit.
    exec "$real" "$@"
  fi
  {
    echo "Nothing was stopped: this would hit processes that this session did not start (number, running for, command):"
    _meccha_name $others
    if [ -n "$mine" ]; then
      echo "Started by this session, stop these by number:"
      _meccha_name $mine
    fi
    echo "The others may be someone's work. Only if the person asked for exactly those to be stopped: put MECCHA_ASKED='their words, copied' in front of the command that stops them."
  } >&2
  return 1
}

if [ "$0" = "${BASH_SOURCE[0]}" ]; then
  _meccha_stop "${0##*/}" "$@"
fi
