class Sendforth < Formula
  desc "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop"
  homepage "https://github.com/ExaDev/sendforth"
  version "0.5.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.1/sendforth-v0.5.1-aarch64-apple-darwin.tar.gz"
      sha256 "d5644162704ff832ae1af533f68110a6c1c5223ce020108551397709d2ecd105"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.1/sendforth-v0.5.1-x86_64-apple-darwin.tar.gz"
      sha256 "f375a1b797146cb7f726ffa52b9a33e88bb472e0ce2c31cfe9f2402a8fe0983f"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.1/sendforth-v0.5.1-aarch64-unknown-linux-musl.tar.gz"
      sha256 "11c829a52fff043962d228ad5e49d7496fd3406aa29463db22cabce7872ab57f"
    end
    on_intel do
      url "https://github.com/ExaDev/sendforth/releases/download/v0.5.1/sendforth-v0.5.1-x86_64-unknown-linux-musl.tar.gz"
      sha256 "08c933542274e63fadb991377739b6df174069a35911b12c97d537c698e5dbaa"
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
