class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.3.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.1/sendforth-v0.3.1-aarch64-apple-darwin.tar.gz"
      sha256 "4b1f6c0fff030c5ed72cd666836862d18abed209b6562dc7c3481bcd9ec7a865"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.1/sendforth-v0.3.1-x86_64-apple-darwin.tar.gz"
      sha256 "7ceae7c7868a6db60451d7a65cbe57d13de9fe63f5d18be234a98875d6ba74fa"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.1/sendforth-v0.3.1-aarch64-unknown-linux-musl.tar.gz"
      sha256 "dd4ea7cca50c162088ee27146c40ac6f5f9441575a33965c0d77d267ccd29d06"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.3.1/sendforth-v0.3.1-x86_64-unknown-linux-musl.tar.gz"
      sha256 "bbdc99fa786a4f354847f9e71180db811c5286198a28cbff2fa49f3609bc1587"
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
