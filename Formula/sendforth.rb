class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.2.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.2.0/sendforth-v0.2.0-aarch64-apple-darwin.tar.gz"
      sha256 "f3aa884de43d6b2d52011904a196cc1e1b6a7fd5200c10138f6c9722c25fdb09"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.2.0/sendforth-v0.2.0-x86_64-apple-darwin.tar.gz"
      sha256 "fa0b4e24fd4fa88c5e25d7819e994626904e5ecc0e49f94229ca193f113caebc"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.2.0/sendforth-v0.2.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "c926fbc38359a1a70f200c2421e82ce877eeba32e71059e7cdd6192b8ddd87c2"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.2.0/sendforth-v0.2.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "1ce7718460076545d8f182c0b643f777286e96dcec0192dc4ef79940d09eeb88"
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
