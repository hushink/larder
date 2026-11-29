#!/usr/bin/env bash
# rust-license-files.sh - generate or check per-package LICENSE and NOTICE files.
#
# Usage:
#   bash scripts/rust-license-files.sh generate [PACKAGE_DIR...]
#   bash scripts/rust-license-files.sh check    [PACKAGE_DIR...]
#
# PACKAGE_DIR is a directory containing Cargo.toml. If omitted, every workspace
# member is discovered with `cargo metadata` (requires jq).
#
# Requirements: bash 4.4+, cargo, cargo-about 0.9+, jq.
#
# Environment:
#   PROJECT_ROOT        Project root. Default: git root, else current directory.
#   PROJECT_NAME        Overrides the NOTICE header. Default: crate name.
#   CARGO_ABOUT         cargo-about executable. Default: cargo-about.
#   CARGO_ABOUT_ARGS    Extra generate args. Default: --all-features.
#   ABOUT_CONFIG        about.toml path. Default: <root>/about.toml.
#   NOTICE_JQ           Custom jq renderer. Default: built-in renderer.
#   LICENSE_STAGE_DIR   Parent of the temporary output directory. Default: <root>/target.
#   SKIP_LICENSE_COPY=1 Only manage NOTICE files.
#
# Generated files:
#   <package>/LICENSE*  Copied from the project root.
#   <package>/NOTICE    Rendered from that package's dependency graph.
#
# NOTICE files are merged, not blindly replaced. Everything above the
# "BEGIN GENERATED THIRD-PARTY NOTICES" sentinel is preserved; everything below
# it is regenerated. This keeps hand-written Apache NOTICE text intact.

set -euo pipefail

die() {
  printf 'error: %s\n' "$*" >&2
  exit 2
}

usage() {
  awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
  exit "${1:-2}"
}

MODE=${1:-}
case "$MODE" in
  generate | check) shift ;;
  -h | --help | help) usage 0 ;;
  '') usage 2 ;;
  *) die "unknown mode '$MODE' (expected generate or check)" ;;
esac

if ((BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 4))); then
  die "bash 4.4+ is required"
fi

ROOT=${PROJECT_ROOT:-$(git rev-parse --show-toplevel 2>/dev/null || pwd)}
ROOT=$(cd "$ROOT" && pwd -P)
cd "$ROOT"

ABOUT_BIN=${CARGO_ABOUT:-cargo-about}
command -v "$ABOUT_BIN" >/dev/null 2>&1 ||
  die "cargo-about not found. Install: cargo install --locked --features cli cargo-about --version 0.9.3"
command -v cargo >/dev/null 2>&1 || die "cargo not found"

JQ_BIN=${JQ:-jq}
command -v "$JQ_BIN" >/dev/null 2>&1 ||
  die "jq not found. Install it from https://jqlang.github.io/jq/"

CONFIG=${ABOUT_CONFIG:-$ROOT/about.toml}
[ -f "$CONFIG" ] || die "missing $CONFIG"

if [ "$MODE" = check ] && [ ! -f "$ROOT/Cargo.lock" ]; then
  die "check mode requires Cargo.lock; run 'cargo generate-lockfile' and commit it, or run generate"
fi

STAGE_PARENT=${LICENSE_STAGE_DIR:-$ROOT/target}
mkdir -p "$STAGE_PARENT"
STAGE_ROOT="$STAGE_PARENT/rust-license-artifacts.$$"
rm -rf "$STAGE_ROOT"
mkdir -p "$STAGE_ROOT"
trap 'rm -rf "$STAGE_ROOT"' EXIT

# The project's own license files. They are copied into every package so that
# `cargo package` / `cargo publish` carries the license with the crate.
license_files=()
if [ "${SKIP_LICENSE_COPY:-0}" != "1" ]; then
  while IFS= read -r file; do
    license_files+=("$file")
  done < <(
    find "$ROOT" -maxdepth 1 -type f \
      \( -name 'LICENSE' -o -name 'LICENSE.*' -o -name 'LICENSE-*' \
      -o -name 'COPYING' -o -name 'COPYING.*' \) -print | LC_ALL=C sort
  )
  if [ "${#license_files[@]}" -eq 0 ]; then
    die "no LICENSE/COPYING file in $ROOT; create the project license first"
  fi
fi

if [ "$MODE" = generate ]; then
  # Generation may add or remove workspace members. Resolve the lock file once
  # with the full dependency graph before the per-member runs use --locked.
  cargo metadata --format-version 1 --quiet >/dev/null
fi

member_dirs=()
member_names=()
member_license_files=()

if [ "$#" -gt 0 ]; then
  for dir in "$@"; do
    [ -f "$dir/Cargo.toml" ] || die "not a package directory: $dir"
    abs=$(cd "$dir" && pwd -P)
    member_dirs+=("$abs")
    member_names+=("$(basename "$abs")")
    member_license_files+=("")
  done
else
  metadata_json="$STAGE_ROOT/metadata.json"
  metadata_args=()
  if [ "$MODE" = check ] && [ -f "$ROOT/Cargo.lock" ]; then
    metadata_args+=(--locked)
  fi
  cargo metadata --no-deps --format-version 1 --quiet "${metadata_args[@]}" >"$metadata_json"
  while IFS= read -r line; do
    line=${line%$'\r'}
    IFS=$'\t' read -r manifest name _license license_file <<<"$line"
    manifest=${manifest//\\//}
    license_file=${license_file//\\//}
    member_dir=$(dirname "$manifest")
    member_dir=$(cd "$member_dir" && pwd -P)
    member_dirs+=("$member_dir")
    member_names+=("$name")
    member_license_files+=("$license_file")
  done < <(
    "$JQ_BIN" -r \
      '.packages[] | [.manifest_path, .name, (.license // ""), (.license_file // "")] | @tsv' \
      "$metadata_json"
  )
fi

[ "${#member_dirs[@]}" -gt 0 ] || die "no Cargo packages found"

if [ -n "${NOTICE_JQ:-}" ]; then
  cp "$NOTICE_JQ" "$STAGE_ROOT/notice.jq"
else
  cat >"$STAGE_ROOT/notice.jq" <<'JQ'
def external_crates:
  [.crates[] | select((.package.source // "") != "")]
  | sort_by(.package.name, .package.version);

def external_licenses:
  [.licenses[]
   | select(any(.used_by[]?; (.crate.source // "") != ""))]
  | sort_by(.id, .name);

def component_lines:
  external_crates
  | map(
      "* \(.package.name) \(.package.version)\n" +
      "  License: \(.license // "UNKNOWN")" +
      (if (.package.repository // "") != ""
       then "\n  Source: \(.package.repository)"
       else "" end) + "\n"
    );

def license_blocks:
  external_licenses
  | map(
      ("=" * 80) + "\n" +
      "\(.name) (\(.id))\n" +
      ("=" * 80) + "\n\n" +
      ([.used_by[]
        | select((.crate.source // "") != "")
        | "- \(.crate.name) \(.crate.version)"] | join("\n")) +
      "\n\n" +
      (.text // "") + "\n"
    );

def header:
  [
    "\($project) - THIRD-PARTY SOFTWARE NOTICES",
    "Generated by cargo-about from Cargo.lock; do not edit by hand.",
    ""
  ];

if (external_crates | length) == 0 then
  header + ["This package has no third-party dependencies."]
else
  header + [
    "Third-party components: \(external_crates | length)",
    "",
    ("-" * 80),
    "COMPONENTS",
    ("-" * 80),
    ""
  ] + (component_lines) + [
    "",
    ("-" * 80),
    "LICENSE TEXTS",
    ("-" * 80),
    ""
  ] + (license_blocks)
end
| join("\n")
JQ
fi

locked_args=()
if [ -f "$ROOT/Cargo.lock" ]; then
  locked_args+=(--locked)
fi

# Resolve every supported target explicitly. cargo-about's `targets` config only
# filters the host graph; passing `--target` makes it build the cross-platform
# graph so Windows, Linux, and macOS produce identical NOTICE files.
about_args=(
  --all-features
  --target x86_64-unknown-linux-gnu
  --target aarch64-unknown-linux-gnu
  --target x86_64-unknown-linux-musl
  --target aarch64-apple-darwin
  --target x86_64-apple-darwin
  --target x86_64-pc-windows-msvc
)
if [ "${CARGO_ABOUT_ARGS+x}" = "x" ]; then
  read -r -a about_args <<<"$CARGO_ABOUT_ARGS"
fi

SENTINEL='===== BEGIN GENERATED THIRD-PARTY NOTICES ====='

failures=0
updates=0

for i in "${!member_dirs[@]}"; do
  member=${member_dirs[$i]}
  name=${member_names[$i]}
  printf '== %s ==\n' "$name"

  if [ "${SKIP_LICENSE_COPY:-0}" != "1" ] && [ ! "$member" -ef "$ROOT" ]; then
    if [ -n "${member_license_files[$i]}" ]; then
      printf '  LICENSE*   skipped (license-file is set)\n'
    else
      for src in "${license_files[@]}"; do
        file_name=$(basename "$src")
        dest="$member/$file_name"
        if [ -f "$dest" ] && cmp -s "$src" "$dest"; then
          printf '  %-16s ok\n' "$file_name"
        elif [ -f "$dest" ]; then
          if [ "$MODE" = generate ]; then
            cp "$src" "$dest"
            printf '  %-16s updated\n' "$file_name"
            updates=$((updates + 1))
          else
            printf '  %-16s differs from %s/%s\n' "$file_name" "$ROOT" "$file_name"
            failures=$((failures + 1))
          fi
        else
          if [ "$MODE" = generate ]; then
            cp "$src" "$dest"
            printf '  %-16s created\n' "$file_name"
            updates=$((updates + 1))
          else
            printf '  %-16s missing\n' "$file_name"
            failures=$((failures + 1))
          fi
        fi
      done
    fi
  fi

  json_out="$STAGE_ROOT/$i.json"
  generated_notice="$STAGE_ROOT/$i.NOTICE"
  if ! "$ABOUT_BIN" generate \
    --config "$CONFIG" \
    --manifest-path "$member/Cargo.toml" \
    --format json \
    --output-file "$json_out" \
    --fail \
    "${about_args[@]}" "${locked_args[@]}"; then
    printf '  NOTICE     cargo-about failed\n'
    failures=$((failures + 1))
    continue
  fi

  # Strip carriage returns so the NOTICE bytes do not depend on the host
  # platform: some embedded license texts contain CRLF line endings, and a
  # text-mode editor on Windows would otherwise rewrite every line. The check
  # mode compares these files byte-for-byte in CI.
  "$JQ_BIN" -r --arg project "${PROJECT_NAME:-$name}" -f "$STAGE_ROOT/notice.jq" "$json_out" \
    | tr -d '\r' >"$generated_notice"

  notice="$member/NOTICE"
  expected_notice="$STAGE_ROOT/$i.expected"
  prefix="$STAGE_ROOT/$i.prefix"
  : >"$prefix"
  if [ -f "$notice" ]; then
    awk -v sentinel="$SENTINEL" 'index($0, sentinel) { exit } { print }' "$notice" >"$prefix"
  fi

  {
    if [ -s "$prefix" ]; then
      cat "$prefix"
    fi
    printf '%s\n' "$SENTINEL"
    cat "$generated_notice"
  } >"$expected_notice"

  if [ ! -f "$notice" ]; then
    if [ "$MODE" = generate ]; then
      cp "$expected_notice" "$notice"
      printf '  NOTICE     created\n'
      updates=$((updates + 1))
    else
      printf '  NOTICE     missing\n'
      failures=$((failures + 1))
    fi
  elif cmp -s "$expected_notice" "$notice"; then
    printf '  NOTICE     ok\n'
  else
    if [ "$MODE" = generate ]; then
      cp "$expected_notice" "$notice"
      printf '  NOTICE     updated\n'
      updates=$((updates + 1))
    else
      printf '  NOTICE     differs\n'
      diff -u "$notice" "$expected_notice" | sed -n '1,20p' || true
      failures=$((failures + 1))
    fi
  fi
done

if [ "$MODE" = generate ]; then
  printf '\n%d file(s) written.\n' "$updates"
  if [ "$failures" -gt 0 ]; then
    printf '%d package(s) could not be processed (see above).\n' "$failures" >&2
    exit 1
  fi
else
  if [ "$failures" -gt 0 ]; then
    printf '\n%d artifact problem(s). Run: %s generate\n' "$failures" "${BASH_SOURCE[0]}" >&2
    exit 1
  fi
  printf '\nAll LICENSE and NOTICE files are up to date.\n'
fi
