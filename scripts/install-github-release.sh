#!/usr/bin/env sh
# Served at https://blob.locker/install.sh. Keep release verification fail-closed.
set -eu
set -f

fail() { printf 'Blob setup: %s\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }
fetch() {
  curl --fail --silent --show-error --location --retry 2 --connect-timeout 15 --max-time 300 \
    --proto '=https' --proto-redir '=https' "$1" --output "$2"
}
checksum() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}';
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}
quote_shell() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
usage() {
  cat <<'HELP'
Usage: install.sh [options]
       install.sh VERSION [PREFIX]

Installs a signed Blob release. In a terminal, guides locker creation and app setup.

  --version VERSION    Release to install (default: v0.2.1)
  --prefix PATH        Install under PATH/bin (default: ~/.local)
  --client CLIENT      Connect an app; repeat for multiple apps
  --skill              Install handoff skills for supported selected apps
  --no-skill           Connect apps without installing or updating skills
  --no-setup           Install only; do not create a locker or connect apps
  --no-modify-path     Leave shell startup files unchanged
  --help               Show this help

Clients: claude-desktop, claude-code, codex, opencode, cursor, antigravity (v0.1.2+),
pi (requires a release with the Pi connector).
Setup asks whether to install handoff skills unless --skill or --no-skill is given.
To add a skill later, use blob connect CLIENT --skill for a supported client.
The legacy VERSION [PREFIX] form installs only and leaves shell files unchanged.
HELP
}
add_client() {
  case "$1" in claude-desktop|claude-code|codex|opencode|cursor|antigravity|pi) ;;
    *) fail "Unknown client: $1" ;; esac
  case " $clients " in *" $1 "*) ;; *) clients="$clients $1" ;; esac
}
prepare_cosign() {
  cosign_major=
  if command -v cosign >/dev/null 2>&1; then
    cosign_major=$(cosign version --json 2>/dev/null | sed -n 's/.*"gitVersion"[[:space:]]*:[[:space:]]*"v\([0-9][0-9]*\)\..*/\1/p') || cosign_major=
  fi
  case "$cosign_major" in ''|*[!0-9]*) ;; *) [ "$cosign_major" -lt 3 ] || return 0 ;; esac
  # Digests from the immutable sigstore/cosign v3.1.5 release assets.
  case "$cosign_target" in
    darwin-amd64) cosign_sha=8b6133ebdaf1e5c50df1eb4602d242a0581b63bbcf5fff3883148781cba71403 ;;
    darwin-arm64) cosign_sha=35cfceffe68448019f75bcbb2c470045ee2f4264cf5ad6d564f08f327f97d13f ;;
    linux-amd64) cosign_sha=912502def4baf810eaf36b210a4f51e1da214f9f6d664e2a9a2154cfc67ee0d6 ;;
    linux-arm64) cosign_sha=516893301e9ec0f2594edfcf8f943ec3b3ba96f3aad2b507eff2b71e644e5fca ;;
  esac
  say 'Downloading the signature verifier…'
  mkdir "$work/tools"
  fetch "https://github.com/sigstore/cosign/releases/download/v3.1.5/cosign-$cosign_target" "$work/tools/cosign"
  [ "$(checksum "$work/tools/cosign")" = "$cosign_sha" ] || fail 'Signature verifier checksum mismatch; nothing installed.'
  chmod 755 "$work/tools/cosign"
  PATH="$work/tools:$PATH"
  export PATH
}
verify_file() {
  expected=$(awk -v name="$1" '$2 == name {print $1; count++} END {if (count != 1) exit 1}' "$work/SHA256SUMS") || fail "$1 must appear exactly once in the signed manifest."
  case "$expected" in *[!0-9a-f]*) fail 'Invalid checksum in signed manifest.' ;; esac
  [ "${#expected}" -eq 64 ] || fail 'Invalid checksum length.'
  [ "$(checksum "$work/$1")" = "$expected" ] || fail "Checksum mismatch for $1; refusing installation."
}
configure_path() {
  [ "$modify_path" = yes ] || return 0
  case "${SHELL:-}/" in
    */zsh/) profile="${ZDOTDIR:-$HOME}/.zshrc" ;;
    */bash/) if [ "$system" = Darwin ]; then profile="$HOME/.bash_profile"; else profile="$HOME/.bashrc"; fi ;;
    *) say "Add $prefix/bin to your shell's PATH to use the blob command."; return 0 ;;
  esac
  path_line="export PATH=$(quote_shell "$prefix/bin"):\"\$PATH\""
  if [ -f "$profile" ] && grep -Fqx -- "$path_line" "$profile"; then return 0; fi
  if [ -L "$profile" ] || { [ -e "$profile" ] && [ ! -f "$profile" ]; }; then
    say "Left $profile unchanged. Add $prefix/bin to PATH in your shell configuration."
    return 0
  fi
  mkdir -p "$(dirname "$profile")"
  profile_stage=$(mktemp "$profile.blob-stage.XXXXXX")
  if [ -f "$profile" ]; then
    cp -p "$profile" "$profile_stage"
    profile_backup=$(mktemp "$profile.blob-backup.XXXXXX")
    cp -p "$profile" "$profile_backup"
  fi
  printf '\n# blob.locker\n%s\n' "$path_line" >> "$profile_stage"
  mv -f "$profile_stage" "$profile"
  profile_stage=
  say 'Terminal path configured. Open a new terminal to use blob.'
}
first_use() {
  # A distinct, create-only note keeps repeat setup from changing existing data.
  note_file=$(mktemp "$work/hello-XXXXXX")
  note_name="${note_file##*/}.txt"
  check_code=${note_file##*-}
  printf 'Hello from Blob! Check code: %s\n' "$check_code" > "$note_file"
  diagnostic="$(quote_shell "$blob") doctor"
  if [ "${BLOB_HOME+x}" = x ]; then diagnostic="BLOB_HOME=$(quote_shell "$BLOB_HOME") $diagnostic"; fi
  say 'Checking your locker with a test note…'
  if "$blob" put "getting-started/$note_name" "$note_file" --if-version 0 --content-type text/plain --tag setup >/dev/null &&
     "$blob" get "getting-started/$note_name" --version 1 > "$work/readback.txt" &&
     cmp -s "$note_file" "$work/readback.txt"; then
    say 'Locker check passed: saved and read the test note.'
  else
    say 'The locker check did not pass. Diagnose it with:'
    say "  $diagnostic"
    say 'Help: https://blob.locker/#first-use'
    return 1
  fi
  primary_client=${connected_clients# }
  primary_client=${primary_client%% *}
  case "$primary_client" in
    claude-desktop) app='Claude Desktop' ;;
    claude-code) app='Claude Code' ;;
    codex) app='Codex' ;;
    opencode) app='OpenCode' ;;
    cursor) app='Cursor' ;;
    pi) app='Pi' ;;
    antigravity) app='Google Antigravity' ;;
  esac
  printf '\nNext: see it work in %s\n' "$app"
  if [ "$primary_client" = claude-desktop ] && [ "$system" = Darwin ]; then
    say '1. Quit Claude Desktop with Cmd+Q, reopen it, and start a new chat.'
  else
    say "1. Restart $app and start a new chat or session."
  fi
  say '2. Paste this into the app (not Terminal):'
  say "   Use Blob's blob_get tool to read namespace \"getting-started\","
  say "   name \"$note_name\", and show its contents."
  say '3. Approve the Blob tool call if prompted. You should see:'
  printf '   Hello from Blob! Check code: %s\n' "$check_code"
  printf '\nRepeat the prompt in another connected app or a fresh chat to see it carry over.\n'
  say "Trouble? Fully restart the app, then run: $diagnostic"
  say 'Walkthrough: https://blob.locker/#first-use'
}
supports_skill() {
  case "$1" in
    claude-code|codex|opencode|antigravity|pi) return 0 ;;
    cursor) [ "$pi_supported" = yes ] ;;
    *) return 1 ;;
  esac
}
connect_apps() {
  [ "$setup" != no ] || return 0
  if ( : </dev/tty ) 2>/dev/null; then
    exec 3<>/dev/tty
  else
    say "To finish setup in a terminal, run: $(quote_shell "$prefix/bin/blob") init"
    say 'Then run blob connect with the client you use.'
    { [ -z "$clients" ] && [ "$skill_mode" = ask ]; } || fail 'App setup needs an interactive terminal.'
    return 0
  fi
  blob="$prefix/bin/blob"
  antigravity_supported=no
  pi_supported=no
  connect_help=$("$blob" connect --help 2>/dev/null) || connect_help=
  if printf '%s\n' "$connect_help" | grep -qw antigravity; then antigravity_supported=yes; fi
  if printf '%s\n' "$connect_help" | grep -qw pi; then pi_supported=yes; fi
  if [ -z "$clients" ]; then
    printf '\nConnect your apps\n  1  Claude Desktop\n  2  Claude Code\n  3  Codex\n  4  OpenCode\n  5  Cursor\n' >&3
    if [ "$antigravity_supported" = yes ]; then printf '  6  Google Antigravity\n' >&3; fi
    if [ "$pi_supported" = yes ]; then printf '  7  Pi\n' >&3; fi
    printf '\nChoose numbers separated by spaces (Enter to finish later): ' >&3
    IFS= read -r choices <&3 || return 0
    for choice in $(printf '%s' "$choices" | tr ',' ' '); do
      case "$choice" in
        1) add_client claude-desktop ;; 2) add_client claude-code ;; 3) add_client codex ;;
        4) add_client opencode ;; 5) add_client cursor ;;
        6) add_client antigravity ;; 7) add_client pi ;;
        *) fail "Unknown choice: $choice. Run setup again to connect apps." ;;
      esac
    done
  fi
  [ -n "$clients" ] || { say 'Installed. Run blob init when you are ready to create a locker.'; return 0; }
  case " $clients " in *" antigravity "*)
    [ "$antigravity_supported" = yes ] || fail 'Google Antigravity setup requires Blob v0.1.2 or later. Choose a newer release with --version.' ;;
  esac
  case " $clients " in *" pi "*)
    [ "$pi_supported" = yes ] || fail 'This Blob release has no Pi connector. Use blob connect print for manual MCP setup, or choose a release with Pi support using --version.' ;;
  esac
  skill_supported=no
  for client in $clients; do
    if supports_skill "$client"; then skill_supported=yes; fi
  done
  if [ "$skill_supported" = yes ] && [ "$skill_mode" = ask ]; then
    printf '\nInstall the Blob handoff skill for coding agents? [Y/n] ' >&3
    IFS= read -r answer <&3 || return 0
    case "$answer" in
      ''|y|Y|yes|Yes) skill_mode=yes ;;
      n|N|no|No) skill_mode=no ;;
      *) fail 'Expected yes or no. Run setup again to connect apps.' ;;
    esac
  elif [ "$skill_supported" = no ] && [ "$skill_mode" = yes ]; then
    fail 'No selected app supports skill installation in this release. Use --no-skill to connect it without a skill.'
  fi
  locker_home=${BLOB_HOME:-"$HOME/.blob"}
  if [ ! -e "$locker_home/config.toml" ]; then
    printf '\nCreate a new local locker? [Y/n] ' >&3
    IFS= read -r answer <&3 || return 0
    case "$answer" in ''|y|Y|yes|Yes) ;; *) say 'Setup paused. Recover or create your locker, then run setup again.'; return 0 ;; esac
    # The recovery phrase and word checks stay on the user's terminal, never in logs.
    "$blob" init <&3 >&3 2>&3 || fail 'Locker setup did not finish. Run setup again when ready.'
  fi
  connection_failed=no
  connected_clients=
  for client in $clients; do
    set -- "$client"
    if [ "$skill_mode" = yes ] && supports_skill "$client"; then set -- "$@" --skill; fi
    if "$blob" connect "$@" <&3 >"$work/connection.json" 2>&3 && grep -Eq '"configured"[[:space:]]*:[[:space:]]*true' "$work/connection.json"; then
      connected_clients="$connected_clients $client"
      say "Connected $client."
    else
      say "Could not connect $client. Check that the app is installed, then run: blob connect $client"
      connection_failed=yes
    fi
  done
  if [ -n "$connected_clients" ]; then first_use; fi
  [ "$connection_failed" = no ] || fail 'Some apps could not be connected; the locker was kept.'
}
main() {
  version=v0.2.1
  prefix=${HOME:?Cannot locate your home directory}/.local
  clients=
  setup=auto
  skill_mode=ask
  modify_path=yes
  legacy=no
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --help|-h) usage; return 0 ;;
      --version|--prefix|--client)
        [ "$#" -ge 2 ] || fail "$1 needs a value."
        option=$1; shift
        case "$option" in --version) version=$1 ;; --prefix) prefix=$1 ;; --client) add_client "$1" ;; esac ;;
      --no-setup) setup=no ;;
      --skill)
        [ "$skill_mode" != no ] || fail '--skill cannot be combined with --no-skill.'
        skill_mode=yes ;;
      --no-skill)
        [ "$skill_mode" != yes ] || fail '--skill cannot be combined with --no-skill.'
        skill_mode=no ;;
      --no-modify-path) modify_path=no ;;
      -*) fail "Unknown option: $1" ;;
      *) [ "$legacy" = no ] || fail 'Unexpected argument.'
        version=$1; legacy=yes; setup=no; modify_path=no
        if [ "$#" -gt 1 ]; then shift; prefix=$1; fi ;;
    esac
    shift
  done
  [ "$setup" != no ] || [ -z "$clients" ] || fail '--client cannot be combined with --no-setup or legacy arguments.'
  [ "$setup" != no ] || [ "$skill_mode" = ask ] || fail 'Skill options cannot be combined with --no-setup or legacy arguments.'
  case "$version" in v*) ;; *) version="v$version" ;; esac
  case "$version" in *[!A-Za-z0-9.-]*) fail 'Expected a semantic version tag.' ;; esac
  printf '%s\n' "$version" | LC_ALL=C grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$' || fail 'Expected a semantic version tag.'
  [ -n "$prefix" ] || fail 'Install prefix cannot be empty.'
  carriage_return=$(printf '\r')
  case "$prefix" in *'
'*|*"$carriage_return"*) fail 'Install prefix must be a single line.' ;; esac
  case "$prefix" in /*) ;; *) prefix="$PWD/$prefix" ;; esac
  system=$(uname -s)
  machine=$(uname -m)
  case "$system" in
    Linux) platform=unknown-linux-gnu; cosign_system=linux ;;
    Darwin) platform=apple-darwin; cosign_system=darwin
      if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || :)" = 1 ]; then machine=arm64; fi ;;
    *) fail 'Supported platforms: macOS and Linux.' ;;
  esac
  case "$machine" in
    x86_64|amd64) arch=x86_64; cosign_arch=amd64 ;;
    aarch64|arm64) arch=aarch64; cosign_arch=arm64 ;;
    *) fail 'Supported architectures: Apple Silicon/ARM64 and Intel/x86_64.' ;;
  esac
  for tool in curl tar awk sed grep mktemp chmod install cmp; do
    command -v "$tool" >/dev/null 2>&1 || fail "Missing required system tool: $tool"
  done
  command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 || fail 'Missing SHA-256 utility (sha256sum or shasum).'
  umask 077
  work=$(mktemp -d)
  staged=
  profile_stage=
  trap 'rm -rf "$work"; if [ -n "$staged" ]; then rm -f "$staged"; fi; if [ -n "$profile_stage" ]; then rm -f "$profile_stage"; fi' EXIT
  trap 'exit 130' INT
  trap 'exit 143' HUP TERM
  cosign_target="$cosign_system-$cosign_arch"
  say "Installing Blob $version for $system ($arch)…"
  prepare_cosign
  archive="blob-$arch-$platform.tar.gz"
  base="https://github.com/tarnover/bloblocker/releases/download/$version"
  for name in "$archive" SHA256SUMS SHA256SUMS.sigstore.json; do fetch "$base/$name" "$work/$name"; done
  say 'Verifying the signed release…'
  if ! cosign verify-blob --bundle "$work/SHA256SUMS.sigstore.json" \
    --certificate-identity "https://github.com/tarnover/bloblocker/.github/workflows/release.yml@refs/tags/$version" \
    --certificate-oidc-issuer 'https://token.actions.githubusercontent.com' "$work/SHA256SUMS" >"$work/verification.log" 2>&1; then
    cat "$work/verification.log" >&2
    fail 'Release signature verification failed; nothing installed.'
  fi
  verify_file "$archive"
  tar -xzOf "$work/$archive" "blob-$arch-$platform/blob" > "$work/blob"
  chmod 755 "$work/blob"
  "$work/blob" --version
  mkdir -p "$prefix/bin"
  [ ! -d "$prefix/bin/blob" ] || fail 'Install destination is a directory.'
  staged=$(mktemp "$prefix/bin/.blob-install.XXXXXX")
  install -m 755 "$work/blob" "$staged"
  mv -f "$staged" "$prefix/bin/blob"
  staged=
  say "Installed in $prefix/bin."
  configure_path
  PATH="$prefix/bin:$PATH"
  export PATH
  connect_apps
}
# Parse the whole script before starting when downloaded through a pipe.
main "$@"
