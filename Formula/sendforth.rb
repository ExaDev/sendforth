class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.3.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.0/sendforth-v0.3.0-aarch64-apple-darwin.tar.gz"
      sha256 "e9d14d6e7646bf54b9176d6c7a8772064cb69361cd4aefe458663911cfe47a79"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.0/sendforth-v0.3.0-x86_64-apple-darwin.tar.gz"
      sha256 "00492de09dbadce6476b6435c773bee94f12ac58abe276a8c7ecc0f01538ead2"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.0/sendforth-v0.3.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "46c8bc42ad813a3ccf051abc23ff192a6fa4d3396e201cc35e6312d2a1be06f6"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.0/sendforth-v0.3.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "f3a481cd7139308e96736b42f01d13f114212f240203bc2075dcfccc7c24a00a"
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
