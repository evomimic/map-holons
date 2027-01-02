#!/usr/bin/env bash
# Exercise the shell's actual tools; this does not build or start a conductor.
set -euo pipefail

check_version() {
  local tool="$1" expected="$2" actual
  actual=$("$tool" --version)
  case " $actual " in
    *" $expected "*) printf '%s\n' "$actual" ;;
    *) printf 'Unexpected %s version: %s (expected %s)\n' "$tool" "$actual" "$expected" >&2; exit 1 ;;
  esac
}

check_version rustc 1.96.1
check_version hc 0.7.2
check_version holochain 0.7.2
check_version hcterm 0.7.2
check_version lair-keystore 0.9.0
check_version kitsune2-bootstrap-srv 0.5.4
check_version hc-scaffold 0.700.1
