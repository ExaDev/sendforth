class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.1.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.1.0/sendforth-v0.1.0-aarch64-apple-darwin.tar.gz"
      sha256 "0a008ab1207d5c78261264cbb0c4637bf08e8dfd2bd84c2c43ce7f82e2043ea1"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.1.0/sendforth-v0.1.0-x86_64-apple-darwin.tar.gz"
      sha256 "ceae42e566a4f970df2d383786831c7ce58fc6b5aa616b88414f351d7e35690f"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.1.0/sendforth-v0.1.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "215bd61c8b9e50edf5eff0fa54a4fb4dbe5945564cf35c6ec9a827c9b8dcb4bc"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.1.0/sendforth-v0.1.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "4a95ad37dfa69cc6b7351bbe8960c843e15d35b9255dc65a0c77982de32f5a87"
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
