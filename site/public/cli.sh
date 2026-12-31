#!/bin/sh
# Installs the program podnest on macOS or Linux, or replaces it with the newest version:
#
#   curl -fsSL https://podnest.dev/cli.sh | sh
#
# PODNEST_VERSION=0.1.5 takes that version, and PODNEST_INSTALL_DIR=/some/folder another place than
# ~/.local/bin. It needs no root. To remove podnest, delete the file.
set -eu

fail() {
  printf 'Error: %s\n' "$*" >&2
  exit 1
}

fetch() { # address, file
  # Only a test names another place, and that one has no certificate.
  if [ -n "${PODNEST_DOWNLOADS:-}" ]; then curl -fsSL -o "$2" "$1"; else
    curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$1"
  fi || fail "$1 could not be downloaded."
}

checksum() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi |
    cut -d ' ' -f 1
}

main() {
  case "$(uname -s)" in
    Darwin) system=macos ;;
    Linux) system=linux ;;
    *) fail 'this script is for macOS and Linux. For Windows, see https://podnest.dev/docs/tools/cli/' ;;
  esac
  case "$(uname -m)" in
    arm64 | aarch64) chip=arm64 ;;
    x86_64 | amd64) chip=x86_64 ;;
    *) fail "there is no download for $(uname -m). You can build podnest from its code." ;;
  esac
  # A terminal for Intel programs says x86_64 on an Apple chip too.
  if [ "$system" = macos ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
    chip=arm64
  fi

  from=${PODNEST_DOWNLOADS:-https://github.com/sandipansingh/podnest/releases}
  if [ -n "${PODNEST_VERSION:-}" ]; then from=$from/download/v$PODNEST_VERSION; else
    from=$from/latest/download
  fi
  folder=${PODNEST_INSTALL_DIR:-$HOME/.local/bin}
  package=podnest-$system-$chip.tar.gz

  mkdir -p "$folder" || fail "$folder could not be made. Choose another one with PODNEST_INSTALL_DIR."
  # Beside the program, so that the last step only renames a file.
  work=$(mktemp -d "$folder/.podnest-XXXXXX") || fail "$folder cannot be written to."
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM

  echo "Downloading podnest for $system ($chip)"
  fetch "$from/SHA256SUMS" "$work/SHA256SUMS"
  fetch "$from/$package" "$work/$package"
  wanted=$(awk -v name="$package" '$2 == name { print $1 }' "$work/SHA256SUMS")
  [ -n "$wanted" ] || fail "the release has no checksum for $package. Nothing was installed."
  [ "$(checksum "$work/$package")" = "$wanted" ] ||
    fail "the checksum of $package is wrong. Nothing was installed. Please try again."

  tar -xzf "$work/$package" -C "$work" podnest
  version=$("$work/podnest" --version) || fail 'the program does not start here. Nothing was installed.'
  mv -f "$work/podnest" "$folder/podnest"
  echo "Installed $version as $folder/podnest"

  case ":$PATH:" in
    *":$folder:"*) echo 'Next: podnest login <address of your dashboard>' ;;
    *)
      echo "Your terminal does not look in $folder yet. Add this line to ~/.profile, or ~/.zshrc on a Mac:"
      echo "  export PATH=\"$folder:\$PATH\""
      ;;
  esac
}

# On the last line, so that a download that was cut off does nothing.
{ main "$@"; exit; }
