# sendforth

> A release tool in one binary that does not need Node. It chooses the version from your commits, tags, creates the GitHub release with its assets, publishes to package registries, and renders Homebrew and Scoop files.
> Rust

**Status: in development.** No release exists. A feature that this file calls "planned" does not work yet.

## Comparison

Each cell links to the page or source line it rests on, for the version in the column heading. Read on 2026-12-27.

|  | semantic-release 26.0.3 | knope 0.24.0 | monochange 0.27.0 | GoReleaser 2.20.7 (free edition) | JReleaser 1.27.0 | cocogitto 7.0.0 | sendforth |
|---|---|---|---|---|---|---|---|
| Picks the version from commits | [Yes](https://github.com/semantic-release/semantic-release/blob/v26.0.3/README.md?plain=1#L58) | [Yes](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Concepts/conventional-commits.mdx?plain=1#L47) | [No, from change files](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/06-release-planning.md?plain=1#L242) | [No, you push the tag](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/resources/limitations/semver.md?plain=1#L7) | [No, you set it](https://jreleaser.org/guide/latest/reference/project.html) | [Yes](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/guide/bump.md) | planned |
| Your own release rules | [Yes](https://github.com/semantic-release/commit-analyzer/blob/v14.0.0/README.md) | [Footers only; other types never release](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Concepts/conventional-commits.mdx?plain=1#L53) | [Change file types](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/04-configuration.md) | [No](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/resources/limitations/semver.md?plain=1#L7) | [No](https://jreleaser.org/guide/latest/reference/project.html) | [Yes](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md?plain=1#L62) | planned |
| GitHub release with assets | [Yes](https://github.com/semantic-release/github/blob/v13.0.2/README.md?plain=1#L14) | [Yes](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps/release.md?plain=1#L32) | [Release yes, assets from your own workflow](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/08-github-automation.md?plain=1#L256) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/publish/scm) | [Yes](https://jreleaser.org/guide/latest/reference/release/index.html) | [No, through another action](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/ci_cd/action.md?plain=1#L109) | planned |
| Builds binaries | [No](https://semantic-release.org/foundation/plugins/) | [No](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps) | [No](https://github.com/monochange/monochange/blob/v0.27.0/docs/src/guide/08-github-automation.md?plain=1#L256) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/builds/builders/_index.md?plain=1#L13) | [Java images; archives for the rest](https://jreleaser.org/guide/latest/reference/assemble/index.html) | [No](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | planned |
| Homebrew and Scoop | [Not in the default plugins](https://semantic-release.org/foundation/plugins/) | [No](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps) | [No](https://github.com/monochange/monochange/blob/v0.27.0/readme.md?plain=1#L105) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/publish/scoop.md) | [Yes](https://jreleaser.org/guide/latest/reference/packagers/index.html) | [No](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | planned |
| Publishes to crates.io, PyPI and npm | [npm; others need plugins](https://semantic-release.org/foundation/plugins/) | [No, through your own commands](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/recipes/1-preview-releases-with-pull-requests.md?plain=1#L319) | [Yes](https://github.com/monochange/monochange/blob/v0.27.0/readme.md?plain=1#L119) | [Through your own commands](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/builds/builders/rust.md?plain=1#L121); [npm is Pro only](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization/publish/npm.md?plain=1#L9) | [No, Maven only](https://jreleaser.org/guide/latest/reference/deploy/index.html) | [No, through hooks](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | planned |
| Runs without Node | [No](https://github.com/semantic-release/semantic-release/blob/v26.0.3/package.json#L73) | [Yes](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/installation.mdx) | [Yes, but npm publishing runs npm or pnpm](https://github.com/monochange/monochange/blob/v0.27.0/crates/monochange_publish/src/lib.rs#L3945) | [Yes](https://github.com/goreleaser/goreleaser/blob/v2.20.7/go.mod) | [Yes, on Java or as a native image](https://github.com/jreleaser/jreleaser/blob/v1.27.0/jreleaser.yml#L254) | [Yes](https://github.com/cocogitto/cocogitto/blob/7.0.0/Cargo.toml) | planned |
| Generates libraries for other languages | [No](https://github.com/semantic-release/semantic-release/blob/v26.0.3/README.md?plain=1#L45) | [No](https://github.com/knope-dev/knope/blob/knope/v0.24.0/docs/src/content/docs/reference/Config%20File/Steps) | [No](https://github.com/monochange/monochange/blob/v0.27.0/readme.md?plain=1#L105) | [No](https://github.com/goreleaser/goreleaser/blob/v2.20.7/www/content/customization) | [No](https://jreleaser.org/guide/latest/reference/assemble/index.html) | [No](https://github.com/cocogitto/cocogitto/blob/7.0.0/website/reference/config.md) | planned |

### What sendforth does not do

Each "planned" cell above is a feature that sendforth does not have yet. These features are left out on purpose:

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
