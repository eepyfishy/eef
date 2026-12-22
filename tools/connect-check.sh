#!/usr/bin/env bash
# Checks eef-connect between this PC and a GitHub machine, without a secret in
# the repository (docs/CONNECT.md). A check code also opens the record that
# holds the joining PC's address, and job logs and artifacts are public. So the
# GitHub machine encrypts its codes for a throwaway key made on this PC.
#
#   connect-check.sh key  DIR            this PC: make the key; publish DIR/check.pem only
#   connect-check.sh host PROGRAM PEM OUT  GitHub: start both checks, write OUT/*.code.enc
#   connect-check.sh wait OUT SECONDS    GitHub: wait for this PC, print outcomes only
#   connect-check.sh join DIR PROGRAM    this PC: read DIR/*.code.enc and run both checks
#
# EEF_CONNECT_ARGS adds arguments for the program, for a private lookup network.
set -euo pipefail
umask 077
extra=()
[ -z "${EEF_CONNECT_ARGS:-}" ] || read -ra extra <<<"$EEF_CONNECT_ARGS"
padding=(-pkeyopt rsa_padding_mode:oaep -pkeyopt rsa_oaep_md:sha256)

case "${1:-}" in
key)
  mkdir -p "$2"
  openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out "$2/private.pem" 2>/dev/null
  openssl pkey -in "$2/private.pem" -pubout -out "$2/check.pem"
  echo "Made $2/check.pem to publish. Keep $2/private.pem on this PC."
  ;;
host)
  program=$2 pem=$3 out=$4
  mkdir -p "$out/private"
  for kind in direct relay; do
    flags=()
    [ "$kind" = direct ] || flags=(--public-relay)
    # Everything it prints stays in files here; the log gets outcomes only.
    nohup "$program" "${extra[@]}" check start "${flags[@]}" \
      >"$out/private/$kind.out" 2>"$out/private/$kind.err" </dev/null &
    echo $! >"$out/private/$kind.pid"
  done
  for kind in direct relay; do
    for _ in $(seq 90); do
      grep -q '^eefcheck1-' "$out/private/$kind.out" && break
      sleep 1
    done
    grep -m1 '^eefcheck1-' "$out/private/$kind.out" | tr -d '\r\n' |
      openssl pkeyutl -encrypt -pubin -inkey "$pem" "${padding[@]}" -out "$out/$kind.code.enc"
    echo "$kind: ready"
  done
  ;;
wait)
  out=$2 end=$((SECONDS + $3)) result=0
  for kind in direct relay; do
    pid=$(cat "$out/private/$kind.pid")
    while kill -0 "$pid" 2>/dev/null && [ "$SECONDS" -lt "$end" ]; do sleep 2; done
    if grep -q '^Done\.' "$out/private/$kind.out"; then
      echo "$kind: the other PC connected and finished its check"
    else
      echo "$kind: no finished check"
      kill "$pid" 2>/dev/null || true
      result=1
    fi
  done
  rm -rf "$out/private"
  exit $result
  ;;
join)
  dir=$2 program=$3 result=0
  for kind in direct relay; do
    flags=()
    [ "$kind" = direct ] || flags=(--public-relay)
    code=$(openssl pkeyutl -decrypt -inkey "$dir/private.pem" "${padding[@]}" -in "$dir/$kind.code.enc")
    echo "== $kind"
    "$program" "${extra[@]}" check join "$code" "${flags[@]}" --seconds 120 || result=1
  done
  rm -f "$dir/private.pem" "$dir"/*.code.enc
  exit $result
  ;;
*)
  sed -n '2,13p' "$0"
  exit 2
  ;;
esac
