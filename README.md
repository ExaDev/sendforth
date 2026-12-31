# sendforth

> A release tool in one binary that does not need Node. It chooses the version from your commits, tags, creates the release with its assets on GitHub, GitLab, Gitea or Forgejo, publishes to package registries, and gives package managers such as Homebrew, WinGet and the AUR their files. It works for a repository with one package, or none, as well as for a monorepo.
> Rust

**Status: in development.** Before 1.0.0, a minor version can change the configuration or the commands. The [releases](https://github.com/ExaDev/sendforth/releases) say what changed.

## Install

| | |
|---|---|
| Homebrew | `brew tap exadev/sendforth https://github.com/ExaDev/sendforth && brew install exadev/sendforth/sendforth` |
| Scoop | `scoop bucket add sendforth https://github.com/ExaDev/sendforth && scoop install sendforth/sendforth` |
| GitHub Actions | `- uses: ExaDev/sendforth@v0` |
| Cargo | `cargo install sendforth --locked` |
| Linux and macOS, without a package manager | `curl -fsSL https://github.com/ExaDev/sendforth/releases/latest/download/install.sh \| sh` |
| Windows, without a package manager | `irm https://github.com/ExaDev/sendforth/releases/latest/download/install.ps1 \| iex` |
| Debian, Fedora, Alpine, macOS and Windows | The `.deb`, `.rpm`, `.apk`, `.pkg` and `.msi` files of a [release](https://github.com/ExaDev/sendforth/releases). No certificate signs them, and macOS and Windows warn about theirs. |
| Any other | The archive for your platform from a [release](https://github.com/ExaDev/sendforth/releases). |

The scripts install for you alone: into `~/.local/bin`, or `%LOCALAPPDATA%\Programs\sendforth` on Windows. `SENDFORTH_INSTALL_DIR` names another directory. They check the program before they unpack it, and change no settings.

`gh attestation verify <file> --repo ExaDev/sendforth` shows that a file of a release was built by this repository's workflow.

## Use

```sh
sendforth init    # write a configuration file, converted from semantic-release, release-plz or changesets if you have one
sendforth plan    # show the next versions and why; changes nothing
sendforth check   # find what would make the release fail
sendforth         # do the same in a terminal interface
```

`sendforth help` lists every command. Each one takes `--json` for output that a program reads and `--dry-run` to say what it would do.

`sendforth mcp` is an MCP server with the same operations, for an agent. It refuses to release a plan that it has not shown first. `sendforth skill` writes a skill that teaches Claude Code to use the command line, and `sendforth skill --agent any` one for the other agents that read `.agents/skills`.

### In a workflow

`plan` writes a file, and every later step reads it. Each step looks at what exists already, so a run that failed can be run again. A step does nothing when there is nothing to release.

```yaml
on:
  push:
    branches: [main]
jobs:
  release:
    runs-on: ubuntu-latest
    permissions:
      contents: write
    env:
      GITHUB_TOKEN: ${{ github.token }}
    steps:
      - uses: actions/checkout@v7
        with:
          fetch-depth: 0
      - uses: ExaDev/sendforth@v0
      - run: sendforth plan --output plan.json
      - run: sendforth release --plan plan.json    # tag, and draft the release
      - run: sendforth finalise --plan plan.json   # add checksums, and make it public
```

A repository that builds binaries names its targets under `build` in the configuration. `plan --github-output` then gives the workflow a matrix with a runner for each, `build` compiles one, and `upload` attaches the files. [This repository's own workflow](.github/workflows/release.yml) does all of it.

A build is made by `cargo`, `go`, `zig`, `bun`, `deno`, `maturin`, `poetry`, `ko`, `rpmbuild`, `jlink`, `jpackage` or `native-image`, or by commands of your own. The workflow installs the tool. A build can also compress its programs with UPX and make a self-extracting archive with makeself.

`commit.mode` in the configuration says what becomes of the version numbers in your files:

- `tag-only`, the default, leaves your branch alone. Each build writes the version into its own checkout.
- `commit` commits them to the branch, and tags that commit.
- `pull-request` proposes them in a pull request, for a branch that takes no pushes. Consumed `.changeset` files are removed in that pull request, and the run after its merge reconstructs them from history and makes the release. On GitHub, release pull request commits go through GraphQL `createCommitOnBranch`, and any commit pushed onto the release pull request branch by a person is preserved by closing the old pull request and opening a fresh one. `commit.draft` opens the pull request as a draft (prefixed with `Draft: ` on GitLab and `WIP: ` on Gitea or Forgejo), and `commit.pull_request_template` names a Jinja template for its body. The job also needs `pull-requests: write`.
- `detached` commits them where only the tag leads, such as for a GitHub action with a built bundle.

After that, `deliver` copies the files to the S3, Artifactory, HTTP, SSH and FTP servers under `uploads`, and `announce` tells the channels under `announce`. Each channel hears of a release once, however often the step runs.

`plan --snapshot` plans a build that is never released. `plan --nightly` plans one that takes the place of the last nightly, through the same steps.

### Only what a pull request affects

`affected` lists the packages that a pull request changes and every package that needs one of them, in any language and published or not. A later job runs once for each with `matrix: ${{ fromJSON(needs.affected.outputs.matrix) }}`:

```yaml
      - id: affected
        run: sendforth affected --base origin/${{ github.base_ref }} --github-output
```

### Installers, signatures and images

| To make | Set | Needs |
|---|---|---|
| A `.pkg` or `.dmg`, and programs signed and notarised by Apple | `build.<name>.macos` | a macOS runner, and your certificate and key in the `APPLE_` variables that the schema names |
| An `.msi`, and programs signed by a command of yours | `build.<name>.windows` | a Windows runner with [WiX](https://wixtoolset.org) 5 |
| An `install.sh` and an `install.ps1`, for people without a package manager | `build.<name>.install_scripts` | a step that runs once every archive is built |
| SPDX or CycloneDX lists of what a program is made of | `build.<name>.sbom` | |
| Sigstore, OpenPGP or minisign signatures | `sign` | `id-token: write`, or a key |
| Attestations that `gh attestation verify` checks | `sign.attestations` | GitHub, with `id-token: write` and `attestations: write` |
| Container images for several platforms | `images.<name>` | `packages: write` for `ghcr.io`, a job on GitLab for its own registry, or `docker login`; in the job that signs them too |

Three more steps, which come before `finalise`, make the install scripts, the images, and the signatures and attestations. `finalise` keeps the release a draft until all of them are there. Give the job that signs no source and no compiler, as [this repository](.github/workflows/release.yml) does.

```sh
sendforth install-scripts --plan plan.json dist               # write the scripts, which hold the digest of each archive
sendforth image --plan plan.json --output images.json dist   # push the images, made from the compiled programs
sendforth sign --plan plan.json --images images.json dist    # sign and attest the files and the images
```

The forge has the scripts of its latest release at an address that stays the same. On GitHub that is `<repository>/releases/latest/download/install.sh`, on Gitea and Forgejo `<repository>/releases/download/latest/install.sh`, and on GitLab `<project>/-/releases/permalink/latest/downloads/install.sh`. The first lines of each script say how to run it. Another version comes from the script of its own release.

Secrets come only from environment variables. A step looks for all of them before it makes anything, and `sendforth check` lists those it will need.

### Package managers

`tap` gives package managers the files of a public release. All of them take their description from the package's manifest, or from `listing`.

| `taps.` | How users get it | Credential |
|---|---|---|
| `formula`, `cask`, `scoop`, `winget`, `nix`, `flatpak`, `macports`, `krew`, `asdf`, `jbang`, `gofish` | From this repository, or from the one in `listing.repository` | `SENDFORTH_TAP_TOKEN` for another repository |
| `aur` | From the Arch User Repository | `AUR_SSH_PRIVATE_KEY` |
| `chocolatey` | From the community feed, or the one in `source` | `CHOCOLATEY_API_KEY` |
| `sdkman` | From SDKMAN | `SDKMAN_VENDOR_EMAIL` and `SDKMAN_VENDOR_PASSWORD` |
| `snap` | From the Snap store. `build` makes the snap, and `tap` needs `snapcraft`. | `SNAPCRAFT_STORE_CREDENTIALS` |
| `appimage` | From the release. `build` makes the file. | None |

[GoFish is archived](https://github.com/fishworks/gofish), and the files are for people who still have it.

sendforth opens a pull request on another project's repository only when the configuration names that repository, and only from a repository on GitHub:

```toml
[taps.winget.demo]
id = "Example.Demo"

[taps.winget.demo.listing]
repository = "example/winget-pkgs" # your fork

[taps.winget.demo.listing.pull_request]
repository = "microsoft/winget-pkgs"
```

`sendforth tap --plan plan.json winget aur` writes for those two only, so that a job holds no other credential.

### From another language

sendforth is a library too. Every package below holds the program's own code, so it needs git and nothing else.

| | |
|---|---|
| Go | `go get github.com/ExaDev/sendforth`. The first call fetches the library for your platform and checks its digest. |
| Swift on macOS | `.package(url: "https://github.com/ExaDev/sendforth", from: "<version>")` |
| Java and Kotlin | The `.jar` file of a [release](https://github.com/ExaDev/sendforth/releases). It is a Gradle plugin and a Maven plugin as well, with a task or goal for each operation. |
| Python | `pip install sendforth` |
| Node.js | Built and tested in CI for Node.js 22 or later (not yet published to npm; will install with `npm install sendforth`). No method blocks the event loop. |
| Rust | `cargo add sendforth` |
| .NET and Ruby | The `.nupkg` and `.gem` files of a release. |
| Any other | The `libsendforth` file for your platform. `sendforth_call` takes the name of an operation and its input as JSON, and returns JSON, which you give to `sendforth_free`. |

The npm package works on macOS, on Windows and on Linux with glibc 2.35 or later, and not on Alpine. It uses `node:ffi` where Node.js has it, and a Node-API addon elsewhere.

```python
import sendforth
plan = sendforth.plan(".")
print(plan.releases[0].tag)
```

```js
import { Repository } from "sendforth";
const plan = await new Repository({ directory: "." }).plan();
console.log(plan.releases[0].tag);
```

```groovy
// build.gradle; `gradle sendforthPlan --arguments=--output --arguments=plan.json` runs it
buildscript { dependencies { classpath files("sendforth-<version>.jar") } }
apply plugin: "io.exadev.sendforth"
```

### Forges

GitHub, GitLab, Codeberg and Gitea's own server are known by their addresses, and the CI service of a server of your own names it. Elsewhere, say what it is:

```toml
[forge]
kind = "forgejo"
url = "https://git.example.com"
```

The token is in `GITHUB_TOKEN`, `GITLAB_TOKEN`, `GITEA_TOKEN` or `FORGEJO_TOKEN`. A job on GitLab, Gitea or Forgejo can use its own, though on GitLab that one cannot comment on issues, close milestones or open merge requests. Any other git server gets versions, tags and changelogs, and no release page.

GitLab has no drafts. The files of a release wait in the project's package registry, where whoever may read the project can see them, and the release appears once all of them are there.

In a workflow of Gitea or Forgejo, `plan --github-output` works as on GitHub, and each target needs the label of a `runner`. In GitLab CI, `plan --gitlab-output build.env` writes the same facts for a `dotenv` report, and `plan --gitlab-pipeline child.yml` a child pipeline with a job for each target, which extends the job `.sendforth-build` in `.gitlab/sendforth-build.yml`.

### Versions

sendforth finds the packages of a repository from their manifests: Cargo, npm, Python, Go, Maven, Gradle, Dart, CocoaPods, JSR, Ansible collections and roles, Claude Code plugins and GitHub actions. It also reads from them which package depends on which, across languages. A wheel or an npm package that is built from a crate in the same repository gets a patch release when the crate changes.

A commit counts for a package when it changes a file that reaches the package's users. `feat` releases a minor version, `fix`, `perf` and `revert` a patch, and a breaking change a major one, or a minor one below 1.0.0. The configuration changes any of these rules, and can tie packages to one version.

A file in `.changeset` counts too, in the form of changesets, knope or monochange. `sendforth change "Read empty input" --bump minor` writes one, and `sendforth change --empty` writes one that says a change needs no release note. It speaks for the commit that adds it, whose own message then does not count. `sendforth check-changes --base origin/main` checks that each package a pull request changes directly has a valid change file in the diff, or an empty one.

For Rust library crates, set `[semver_check]` with `enabled = true` to run `cargo-semver-checks` against each crate's last released tag and raise the bump to major (or minor below 1.0.0) when its public API breaks. Set `features` to a list of feature lists to check them separately, and override either setting under `packages.<name>.semver_check`. If `cargo-semver-checks` is missing while enabled, `plan` and `check` fail.

### Branches

Any branch can release until `branches` names the ones that may, in the order in which a change reaches people:

```toml
branches = ["[0-9]*.x", "main", "next", { name = "beta", prerelease = "beta" }]
```

| Branch | Releases |
|---|---|
| `main`, the first release branch | Versions for everyone, below any that `next` has released |
| `next` | Versions for its own channel, which is the npm dist-tag `next` and a release marked as a prerelease on GitHub |
| `beta` | `1.3.0-beta.1` and so on, for the channel `beta` |
| `1.x` or `1.2.x` | Only versions in that range, for the npm dist-tag `release-1.x` |

A merge from `beta` into `main` makes the full release. A merge from `next` gives the version to everyone: `publish npm` moves the dist-tag, `image` moves tags such as `latest` to the image that is there, `finalise` changes the release, and `announce` tells the channels under `announce`. `plan --github-output` says so with `promote`, for the `if` of those jobs. A trusted publisher on npm may move one only when its setting `Allow npm dist-tag` is on. No other registry has channels: there, a version from `next` is the newest one for everyone. On Maven Central a prerelease is too, for a build that asks for `LATEST` or `RELEASE`.

### Registries

`sendforth pack` makes the packages with each language's own tool, and `sendforth publish <registry>` uploads those that are missing, from a job that builds nothing. `sendforth pack --plan plan.json npm` packs for that registry only, so that a job needs only the tools of one language.

| `publish.` | Goes to | Credential |
|---|---|---|
| `cargo` | crates.io | The workflow's identity, or `CARGO_REGISTRY_TOKEN` |
| `npm` | npm | The workflow's identity, or `NPM_TOKEN` |
| `python` | PyPI | The workflow's identity, or `PYPI_TOKEN` |
| `galaxy` | Ansible Galaxy | `ANSIBLE_GALAXY_TOKEN` |
| `jsr` | JSR | The workflow's identity, or `JSR_TOKEN` |
| `dart` | pub.dev | The workflow's identity, or `PUB_TOKEN`. pub.dev takes the identity only of a workflow that runs for a tag, so publish from one with `on: workflow_dispatch`, and start it after the release with `gh workflow run <file> --ref <tag>`. |
| `maven` | Maven Central | `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `GPG_PRIVATE_KEY` and `GPG_PASSPHRASE` |
| `go` | The Go module proxy, which reads the tag | None |
| `cocoapods` | A repository of podspecs that you name, because [the CocoaPods trunk takes no new versions](https://blog.cocoapods.org/CocoaPods-Specs-Repo/) | `SENDFORTH_TAP_TOKEN` |

sendforth looks for Maven, Gradle, Dart, CocoaPods and JSR packages only when the configuration has their registry, or names one of them under `packages`.

- **A Python package without a `pyproject.toml`**, such as the bindings of a crate, is the wheels that a build makes. `packages.<name>.build` names the build, as in [this repository's configuration](sendforth.config.toml).
- **Cargo pack flags** (`features`, `all_features` and `no_verify`) can be set under `publish.cargo` and overridden per crate under `packages.<name>.cargo`, where an empty `features` list clears inherited features. Crates sharing the same workspace, target directory and flags are packed together in one `cargo package` run.
- **Another address** for a registry, the AUR, Chocolatey or SDKMAN gets a credential only when the job names its host in `SENDFORTH_REGISTRIES`.
- **The first version** of a crate, an npm package or a Dart package needs a token, because only a package that exists can have a trusted publisher. `publish` checks this before it uploads anything, and says which token to make. PyPI can trust a workflow before the project exists.
- **A registry that limits uploads** is waited for up to `--wait` minutes. Then the step fails and names what is left, which the same step or the next release publishes.
- **Ansible Galaxy** gets a collection from its `galaxy.yml`, built with `ansible-galaxy`, or imports a role that is a repository of its own.

### Notes and changelog

`notes.template` and `changelog.template` name files with [Jinja](https://docs.rs/minijinja/latest/minijinja/syntax/index.html) templates, which write the notes and the changelog's sections in place of the default. `sendforth schema template` shows what they can use.

`notes.downloads = true` ends the notes with a list of the files to install from: a table for each system with its installers and archives, and the install scripts. The changelog never has it, and `backfill` leaves it where it is.

`sendforth backfill` does the same for versions that you released before, with sendforth or without it. It takes the commits of each from the tags, writes the notes that are empty or hold only a link that compares two versions, and adds the sections that your changelog lacks.

```sh
sendforth backfill --since v1.4.0 --dry-run   # show the notes and the sections, and change nothing
sendforth backfill --since v1.4.0             # write them
```

`--replace` also writes over notes that say something else, and `--create` makes a page for each tag that has none. Tags, files and titles stay as they are, and so does which release is the latest. The changelog is changed in your working tree for you to commit.

### Hooks and plugins

A hook is a shell command at a point of a release. All it can say is that it worked or failed.

A plugin is a program in any language that takes part in the steps it chooses: `plan`, `prepare`, `build`, `release`, `upload`, `publish`, `finalise` and `failure`. It gets the whole plan and answers with data. It can raise a version, refuse a release, add notes and files, and publish somewhere else.

```toml
[[plugins]]
command = ["python3", "tools/announce.py"]
options = { room = "releases" }
```

sendforth starts the program once for each call, writes one JSON object to its standard input and reads one from its standard output. The first call is `{"protocol": 1, "call": "describe", ...}`, and the answer names the plugin and its steps: `{"protocol": 1, "name": "announce", "steps": ["finalise"]}`. `sendforth schema plugin` describes every call and answer.

A plugin takes its part in `finalise` when the releases are public, after the hooks in `hooks.released`. A check that must stop a release from becoming public is a hook in `hooks.before_public`.

No plugin starts in `publish cargo`, `npm`, `python` or `galaxy`, or in `sign`, because such a job holds the identity or the keys. So `failure` does not report a failed upload to a registry or a failed signature.

A nightly is no release, so for one a plugin takes part only in `plan`, `prepare`, `build`, `upload` and `failure`. The plan's `purpose` says what it is for.

A step can run again, so a plugin looks at what exists before it changes anything. When `dry_run` is true, it only says what it would do.

### Updates

`sendforth update` takes new versions of the actions, crates, npm packages, Python distributions, Go modules and Claude Code plugins that a repository depends on, and opens a pull request for each update or group of them. It does nothing until the configuration names a kind:

```toml
[update.action]           # pins each action to a commit, with the version in a comment

[update.cargo]
ignore = [{ name = "serde*", bumps = ["major"] }]

[update.groups.crates]
ecosystems = ["cargo"]
bumps = ["patch", "minor"]
```

A version must be seven days old, and so must everything new that it brings into a lockfile. The package manager of each lockfile updates it, gets no credential, and runs no script of a package. Poetry is the exception to the last: to read what a package without a wheel needs, it can have to build it.

Run it from a scheduled workflow, as [this repository does](.github/workflows/update.yml). `SENDFORTH_UPDATE_TOKEN` holds a token that may write contents, pull requests and workflows. A workflow's own token may not change a workflow file, and the checks of a pull request that it opens wait for a person's approval.

### Issues

`sendforth issues` lists the open ones of the forge, or of the Jira project under `issues.jira`. `sendforth start 12` switches to a branch for one, and `sendforth move done` moves the one that the branch is for.

### Configuration

No file is needed. sendforth reads the first of these that it finds:

1. The key `sendforth` in `package.json`, `tool.sendforth` in `pyproject.toml`, or `workspace.metadata.sendforth` or `package.metadata.sendforth` in `Cargo.toml`.
2. `.sendforthrc`, then `.config/sendforthrc`, each also with an extension.
3. `.sendforth.config` and then `sendforth.config`, with an extension.
4. `sendforth.json`, `.jsonc`, `.yaml`, `.yml` or `.toml`.

The extensions are `json`, `jsonc`, `yaml`, `yml`, `toml`, `js`, `ts`, `cjs`, `mjs`, `cts` and `mts`, in that order. Node 22.18 or later, Deno or Bun evaluates a script. `--config -` reads JSON from standard input, for any other language.

```toml
#:schema https://github.com/ExaDev/sendforth/releases/latest/download/sendforth.schema.json

[versioning.types]
docs = "patch"

[build.demo]
targets = ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]

[taps.formula.demo]
```

The [schema](https://github.com/ExaDev/sendforth/releases/latest/download/sendforth.schema.json) describes every setting and its default, and `sendforth config` shows the ones in force. In JavaScript and TypeScript, `defineConfig` from the npm package `sendforth` has an editor check the settings.

## Comparison

Each cell links to the page or source line it rests on, for the version in the column heading. Read between 2026-12-27 and 2026-12-29.

|  | semantic-release 26.0.3 | knope 0.24.0 | monochange 0.27.0 | GoReleaser 2.20.7 (free edition) | JReleaser 1.27.0 | cocogitto 7.0.0 | release-plz 0.5.1 | changesets 3.2.0 | sendforth |
|---|---|---|---|---|---|---|---|---|---|
| Picks the version from commits | [Yes](https://github.com/semantic-release/semantic-release/blob/v26.0.3/README.md?plain=1#L58) | [Yes](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Concepts/conventional-commits.mdx?plain=1#L47) | [No, from change files](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/06-release-planning.md?plain=1#L242) | [No, you push the tag](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/resources/limitations/semver.md?plain=1#L7) | [No, you set it](https://jreleaser.org/guide/latest/reference/project.html) | [Yes](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/guide/bump.md) | [Yes, and from API changes](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/README.md?plain=1#L16) | [No, from change files](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/docs/guide/technical-decisions.md?plain=1#L42) | [Yes](#versions) |
| Your own release rules | [Yes](https://github.com/semantic-release/commit-analyzer/blob/v14.0.0/README.md) | [Footers only; other types never release](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Concepts/conventional-commits.mdx?plain=1#L53) | [Change file types](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/04-configuration.md) | [No](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/resources/limitations/semver.md?plain=1#L7) | [No](https://jreleaser.org/guide/latest/reference/project.html) | [Yes](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md?plain=1#L62) | [Yes](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/website/docs/config.md?plain=1#L264) | [No, each change file names its bump](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/docs/guide/technical-decisions.md?plain=1#L44) | [Yes](#versions) |
| GitHub release with assets | [Yes](https://github.com/semantic-release/github/blob/v13.0.2/README.md?plain=1#L14) | [Yes](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps/release.md?plain=1#L32) | [Release yes, assets from your own workflow](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/08-github-automation.md?plain=1#L256) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/publish/scm) | [Yes](https://jreleaser.org/guide/latest/reference/release/index.html) | [No, through another action](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/ci_cd/action.md?plain=1#L109) | [Release yes, assets from your own workflow](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/website/docs/extra/releasing-binaries.md?plain=1#L28) | [Release yes, through its action; no assets](https://github.com/changesets/action/blob/v2.2.0/src/run.ts#L57) | [Yes](#in-a-workflow) |
| Builds binaries | [No](https://semantic-release.org/foundation/plugins/) | [No](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps) | [No](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/08-github-automation.md?plain=1#L256) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/builds/builders/_index.md?plain=1#L13) | [Java images; archives for the rest](https://jreleaser.org/guide/latest/reference/assemble/index.html) | [No](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | [No](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/website/docs/extra/releasing-binaries.md?plain=1#L20) | [No](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/docs/guide/cli.md) | [Yes: Rust, Go, Zig, Bun, Deno, Java and Python wheels, on your runners](crates/core/src/config/build.rs) |
| Homebrew and Scoop | [Not in the default plugins](https://semantic-release.org/foundation/plugins/) | [No](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps) | [No](https://github.com/monochange/monochange/blob/v0.27.0/readme.md?plain=1#L105) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/publish/scoop.md) | [Yes](https://jreleaser.org/guide/latest/reference/packagers/index.html) | [No](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | [No](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/README.md?plain=1#L9) | [No](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/docs/guide/cli.md) | [Yes](crates/sendforth/src/tapping.rs) |
| Publishes to crates.io, PyPI and npm | [npm; others need plugins](https://semantic-release.org/foundation/plugins/) | [No, through your own commands](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/recipes/1-preview-releases-with-pull-requests.md?plain=1#L319) | [Yes](https://github.com/monochange/monochange/blob/v0.27.0/readme.md?plain=1#L119) | [Through your own commands](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/builds/builders/rust.md?plain=1#L121); [npm is Pro only](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/publish/npm.md?plain=1#L9) | [No, Maven only](https://jreleaser.org/guide/latest/reference/deploy/index.html) | [No, through hooks](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | [crates.io only](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/README.md?plain=1#L11) | [npm only; it can version the others](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/docs/guide/beyond-npm.md?plain=1#L3) | [Yes](#registries) |
| Runs without Node | [No](https://github.com/semantic-release/semantic-release/blob/v26.0.3/package.json#L73) | [Yes](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/installation.mdx) | [Yes, but npm publishing runs npm or pnpm](https://github.com/monochange/monochange/blob/v0.27.0/crates/monochange_publish/src/lib.rs#L3945) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/go.mod) | [Yes, on Java or as a native image](https://github.com/jreleaser/jreleaser/blob/v1.27.0/jreleaser.yml#L254) | [Yes](https://github.com/cocogitto/cocogitto/blob/7.0.0/Cargo.toml) | [Yes](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/website/docs/usage/installation.md?plain=1#L5) | [No](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/packages/cli/package.json#L65) | [Yes, but a JavaScript or TypeScript configuration needs a runtime](#configuration) |
| Languages that can call it as a library | [JavaScript](https://github.com/semantic-release/semantic-release/blob/v26.0.3/index.js#L18) | [Rust, for its versioning, in a crate meant for its own tools](https://github.com/knope-dev/knope/blob/knope/v0.24.0/crates/knope-versioning/README.md?plain=1#L3) | [Rust](https://github.com/monochange/monochange/blob/v0.27.0/crates/monochange/src/lib.rs#L9) | [Go, some of its packages](https://github.com/goreleaser/goreleaser/tree/v2.20.7/pkg) | [Java, with Gradle, Maven and Ant plugins](https://github.com/jreleaser/jreleaser/tree/v1.27.0/plugins) | [Rust](https://github.com/cocogitto/cocogitto/blob/7.0.0/crates/cocogitto/Cargo.toml#L64) | [Rust](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.1/crates/release_plz_core/README.md?plain=1#L3) | [JavaScript](https://github.com/changesets/changesets/blob/%40changesets/cli%403.2.0/packages/get-release-plan/README.md?plain=1#L6) | [C, C#, Go, Java, Kotlin, Python, Ruby, Rust and Swift](#from-another-language) |

### What sendforth does not do

These features are left out on purpose:

- An embedded JavaScript, Pkl or Nickel engine. The runtime of your repository evaluates a script configuration, or you pipe JSON to `--config -`.
- A switch that turns off re-run safety. sendforth always skips a version that a registry already has, and refuses to release when the default branch has moved.
- Telemetry and feedback widgets.
- Native releases on Bitbucket and Azure DevOps. Versions and tags work on any git remote.

## Conventions

- All code in this repository is Rust. The exceptions are `Cargo.toml`, the workflow YAML that GitHub requires, and Markdown. Tests write a fixture in another language to a temporary directory.
- Do not commit generated files. The exceptions are `Formula/` and `bucket/`, because Homebrew and Scoop read them from the default branch.
- Do not add template strings. Build output from typed data.
- A workflow run for a pull request gets no secrets and no `id-token` permission. A workflow must not use `pull_request_target`. Workflows use GitHub-hosted runners only.
- This repository is public. Do not name a private repository in a file, commit, issue or pull request.
- When a change makes a "planned" cell true, the same change updates the cell.

## Contributing

Commits follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/). Pull requests merge by rebase, so keep each branch linear.

Licensed under the terms in [LICENSE](LICENSE).
