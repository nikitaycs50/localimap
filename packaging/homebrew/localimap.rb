class Localimap < Formula
  desc "Local IMAP server for backing up and migrating mail with any mail client"
  homepage "https://github.com/nikitaycs50/localimap"
  version "0.1.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/nikitaycs50/localimap/releases/download/v0.1.0/localimap-0.1.0-aarch64-apple-darwin.tar.gz"
      sha256 "MISSING_aarch64-apple-darwin"
    end
    on_intel do
      url "https://github.com/nikitaycs50/localimap/releases/download/v0.1.0/localimap-0.1.0-x86_64-apple-darwin.tar.gz"
      sha256 "MISSING_x86_64-apple-darwin"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/nikitaycs50/localimap/releases/download/v0.1.0/localimap-0.1.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "MISSING_aarch64-unknown-linux-gnu"
    end
    on_intel do
      url "https://github.com/nikitaycs50/localimap/releases/download/v0.1.0/localimap-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "MISSING_x86_64-unknown-linux-gnu"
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
