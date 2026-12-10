#!/usr/bin/env bash
# Rejection-parity test for a multi-file c6 tree: both compilers must refuse
# to build the entry against the dependency root. Require a build-failure
# diagnostic as well as artifact absence: hoonc can exit 0 on rejection.
#
# usage: rejection_tree_test.sh <hoonc-runfile> <honk-runfile> <prelude-runfile> <entry-runfile> <deps-dir> [standard]
#
# Both compilers build with --arbitrary unless the sixth argument is
# `standard`, which builds the entry as a kernel.
set -u

if [[ "$#" -ne 5 && ! ( "$#" -eq 6 && "$6" == "standard" ) ]]; then
  echo "usage: $0 <hoonc> <honk> <prelude> <entry> <deps-dir> [standard]" >&2
  exit 2
fi
mode=(--arbitrary)
if [[ "$#" -eq 6 ]]; then
  mode=()
fi

root="${TEST_SRCDIR}/${TEST_WORKSPACE}"
hoonc="${root}/$1"
honk="${root}/$2"
prelude="${root}/$3"
entry="${root}/$4"
deps="${root}/$5"

for f in "$hoonc" "$honk"; do
  [[ -f "$f" && -x "$f" ]] || { echo "missing executable runfile: $f" >&2; exit 1; }
done
for f in "$prelude" "$entry"; do
  [[ -f "$f" && -r "$f" ]] || { echo "missing readable runfile: $f" >&2; exit 1; }
done
[[ -d "$deps" ]] || { echo "missing dependency directory: $deps" >&2; exit 1; }

work="$(mktemp -d "${TEST_TMPDIR:-${TMPDIR:-/tmp}}/reject.XXXXXX")" || exit 1
trap 'rm -rf "$work"' EXIT
export HOME="$work"
cd "$work" || exit 1

hoonc_status=0
timeout 120 "$hoonc" --new --color never --data-dir "$work/hoonc-data" ${mode[@]+"${mode[@]}"} \
  --output "$work/ref.jam" "$entry" "$deps" \
  > "$work/hoonc.log" 2>&1 || hoonc_status=$?
# Hoon trace terms can contain NUL padding and ANSI spans even with color disabled.
tr -d '\000' < "$work/hoonc.log" | sed -E $'s/\033\\[[0-9;]*m//g' > "$work/hoonc.txt"

honk_status=0
timeout 120 "$honk" ${mode[@]+"${mode[@]}"} --output "$work/nat.jam" \
  --prelude "$prelude" "$entry" "$deps" \
  > "$work/honk.log" 2>&1 || honk_status=$?

fail=0
if [[ -f "$work/ref.jam" ]]; then
  echo "hoonc ACCEPTED rejection tree ${4}" >&2
  fail=1
fi
if [[ -f "$work/nat.jam" ]]; then
  echo "honk ACCEPTED rejection tree ${4}" >&2
  fail=1
fi
# Early rejections bail before hoonc's terminal build-failure message. The
# three special trees exercise specific parser or import errors that hoonc
# currently reports as a short diagnostic instead of a labelled build failure.
hoonc_rejected() {
  local log="$work/hoonc.txt"
  if grep -aqF 'hoonc: build failed, skipping write and exiting' "$log"; then
    grep -aqF 'Error initializing NockApp: Exit(1)' "$log" || [[ "$hoonc_status" -eq 1 ]]
    return
  fi
  if grep -aqE 'syntax error at .* in /|hoonc: missing dependency |%cycle-detected' "$log"; then
    return 0
  fi
  case "${deps##*/}" in
    unreachable-bad-path)
      grep -aqF 'syntax error' "$log"
      ;;
    unreachable-missing-import)
      grep -aqF 'parsing /junk/x.hoon' "$log" && grep -aqE '\) need([[:space:]]|$)' "$log"
      ;;
    standard-not-gate)
      grep -aqF 'compiling /app/entry.hoon' "$log" && grep -aqF -- '-find.$.+2' "$log"
      ;;
    *) return 1 ;;
  esac
}

if [[ "$hoonc_status" -ne 0 && "$hoonc_status" -ne 1 ]] ||
   grep -aE 'thread .*panicked|Error initializing NockApp:' "$work/hoonc.txt" |
     grep -aqvF 'Error initializing NockApp: Exit(1)' ||
   ! hoonc_rejected; then
  echo "hoonc did not report a build rejection (exit $hoonc_status):" >&2
  tail -10 "$work/hoonc.log" >&2
  fail=1
fi
honk_rejected() {
  local log="$work/honk.log"
  if [[ "${deps##*/}" == "standard-not-gate" ]]; then
    grep -aqE '^native hoon compile failed: standard output .* failed to build deferred trap: unsupported Hoon expression: native mint: find failed for wing ' "$log"
    return
  fi
  if grep -aqE '^native hoon compile failed: (parse error: (malformed /|native import not found:)|hoonc cannot load dependency .* its path is not a Hoon path|import cycle in the dependency tree through )' "$log"; then
    return 0
  fi
  # A parser error in the prelude or build wrapper is not a fixture verdict.
  grep -a '^native hoon compile failed: parse error: native parser failed:' "$log" |
    grep -aqF "/${deps##*/}/"
}

if [[ "$honk_status" -ne 1 ]] || ! honk_rejected; then
  echo "honk did not report a build rejection (exit $honk_status):" >&2
  tail -10 "$work/honk.log" >&2
  fail=1
fi
exit "$fail"
