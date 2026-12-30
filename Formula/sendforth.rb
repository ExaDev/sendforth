class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.4.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.4.0/sendforth-v0.4.0-aarch64-apple-darwin.tar.gz"
      sha256 "8cbe8a15f87820a8d3db45cae4ecd4310eb4abd10143abd522957150445e4a9e"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.4.0/sendforth-v0.4.0-x86_64-apple-darwin.tar.gz"
      sha256 "b9ffc0bea2ff207848ef9760d0c0b1c3f0e288bd5b68ba06644f26ea0301afab"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.4.0/sendforth-v0.4.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "30f748f4bcd2a89cde2b0f6d4cc9a5b7844d83fc3b6e93189353e5c1552498a5"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.4.0/sendforth-v0.4.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "bc7e93a3c5969e204c097130bacb8ac2273e1a192d3046bbdc1104a3a0288cb2"
    end
  end

  depends_on "git"

  def install
    bin.install "sendforth"
  end

  test do
    assert_match "sendforth", shell_output("#{bin}/sendforth --version 2>&1")
  end
end
