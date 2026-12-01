#!/usr/bin/env bash
# Generate the Homebrew formula for a release from the built archives.
# Usage: packaging/homebrew/generate-formula.sh <version> <dist-dir> [github-owner/repo]
set -euo pipefail
VERSION="$1"
DIST="$2"
REPO="${3:-nikitaycs50/localimap}"
BASE="https://github.com/${REPO}/releases/download/v${VERSION}"

sha() {
  local f="$DIST/localimap-${VERSION}-$1.tar.gz"
  if [ -f "$f.sha256" ]; then cut -d' ' -f1 "$f.sha256"
  elif [ -f "$f" ]; then shasum -a 256 "$f" | cut -d' ' -f1
  else echo "MISSING_$1" ; fi
}

cat <<RUBY
class Localimap < Formula
  desc "Local IMAP server for backing up and migrating mail with any mail client"
  homepage "https://github.com/${REPO}"
  version "${VERSION}"
  license "MIT"

  on_macos do
    on_arm do
      url "${BASE}/localimap-${VERSION}-aarch64-apple-darwin.tar.gz"
      sha256 "$(sha aarch64-apple-darwin)"
    end
    on_intel do
      url "${BASE}/localimap-${VERSION}-x86_64-apple-darwin.tar.gz"
      sha256 "$(sha x86_64-apple-darwin)"
    end
  end

  on_linux do
    on_arm do
      url "${BASE}/localimap-${VERSION}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "$(sha aarch64-unknown-linux-gnu)"
    end
    on_intel do
      url "${BASE}/localimap-${VERSION}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "$(sha x86_64-unknown-linux-gnu)"
    end
  end

  def install
    bin.install "localimap"
  end

  service do
    run [opt_bin/"localimap", "serve"]
    keep_alive crashed: true
    process_type :background
    log_path var/"log/localimap.log"
    error_log_path var/"log/localimap.log"
  end

  def caveats
    <<~EOS
      Open the dashboard (create an account, start the server, see setup steps):
        localimap

      Or run the server in the background and at login via Homebrew:
        brew services start localimap

      Mail client settings: server 127.0.0.1, IMAP port 1143, SMTP port 1025.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/localimap --version")
    ENV["LOCALIMAP_HOME"] = (testpath/"home").to_s
    system bin/"localimap", "account", "add", "brewtest", "--password", "secret"
    assert_match "brewtest", shell_output("#{bin}/localimap account list")
  end
end
RUBY
