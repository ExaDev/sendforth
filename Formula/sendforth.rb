class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.5.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.0/sendforth-v0.5.0-aarch64-apple-darwin.tar.gz"
      sha256 "ab58f1e90fb3ccd18f110a7f46e6452f164b1dd44d68dc8220ca71f4cbda2ccc"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.0/sendforth-v0.5.0-x86_64-apple-darwin.tar.gz"
      sha256 "e16122c94d760e39fb33779562dac255700e2ba33bd4b48069563cdf38b5b835"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.0/sendforth-v0.5.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "3a00fbd74f31886efb620225b442eeb2216a916c2a370e7a1cdca26c3c375126"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.0/sendforth-v0.5.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "414845d0e857790d6177c66503f34ee709980c6aec383f8d845d7a143e5b3156"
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
