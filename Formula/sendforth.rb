class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.5.2"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.2/sendforth-v0.5.2-aarch64-apple-darwin.tar.gz"
      sha256 "456fb69f740e0ca79484bf1a6a297a18b968573727a50f4b1a0a60e2a4c4b7d5"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.2/sendforth-v0.5.2-x86_64-apple-darwin.tar.gz"
      sha256 "fc5634ec7495f7548bacf89257eba07223177929d0b9fa647ca9cd886d0ed0ff"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.2/sendforth-v0.5.2-aarch64-unknown-linux-musl.tar.gz"
      sha256 "8df645300e5077a4b0fcadb04db82073c3a7e6d1da487dca508600c283449714"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.2/sendforth-v0.5.2-x86_64-unknown-linux-musl.tar.gz"
      sha256 "05d2d486e0034e5ef15003cf9d9e3e29d90213ada9f09c79f02d317447b30e59"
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
