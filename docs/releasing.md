# Releasing

For maintainers. A release is a pull request that raises the version, and a tag on its merge commit. The [release workflow](../.github/workflows/release.yml) does the rest and publishes nothing before everything is built and checked.

## 1. Raise the version

```bash
python3 .github/release/raise_version.py 0.4.0
```

This writes the version into the manifests, both lock files, the README and the getting-started guide, and turns the "Unreleased" entries of `CHANGELOG.md` into those of 0.4.0. Then write, right below the new heading in the changelog, what matters to people who upgrade: a few lines, breaking changes first. They become the beginning of the release notes.

Open a pull request with this and merge it when its checks are green. The check "Release rules" fails when two files name different versions.

While the version starts with `0.`, a release with breaking changes raises the middle number.

## 2. Rehearse (optional)

```bash
gh workflow run release.yml
```

A run without a tag builds and checks everything, and publishes nothing. Worth it when a dependency with native code or the packaging of a crate has changed. A pull request that changes the workflow or its scripts is rehearsed by itself.

## 3. Push the tag

```bash
git switch main && git pull
git tag -a v0.4.0 -m "myc 0.4.0"
git push origin v0.4.0
```

| Job | What it does |
|---|---|
| Version | The tag, the manifests and the changelog name the same version |
| Build | Builds `myc` for Linux and macOS, each for x86_64 and arm64, and packages it. All on x86_64 machines: GitHub often has no arm64 Mac free |
| Check | Uses every packaged program on its own kind of machine, with [`check_package.py`](../.github/release/check_package.py): analysis, callers, search by meaning, MCP server. The arm64 one for macOS runs on the [Mac that takes jobs](../.github/macos-runner/README.md), or on GitHub's if that one takes none |
| Package the crates | Builds every crate from what would be uploaded |
| Create Release | Bills of materials, checksums, build provenance and the GitHub release |
| Publish the crates | crates.io. **A published version cannot be taken back**, only [yanked](https://doc.rust-lang.org/cargo/commands/cargo-yank.html) |
| Homebrew | Writes the formula into the tap, installs it from there and tests it |

A job that fails can be repeated ("Re-run failed jobs"): crates that are out already are skipped, and a formula that is up to date is left alone.

## What it needs

Set up once, and nothing of it is a password in this repository:

- **crates.io:** every crate trusts this workflow ([Trusted Publishing](https://crates.io/docs/trusted-publishing): repository `marcmantei/myceliums`, workflow `release.yml`, environment `crates-io`). A new crate has to be published once by hand before that can be set.
- **GitHub environment `crates-io`:** only tags that begin with `v` may use it.
- **Homebrew:** the secret `HOMEBREW_TAP_TOKEN`, a fine-grained token that may write the contents of `marcmantei/homebrew-tap`. It expires; the job "Homebrew" fails then. Afterwards, `gh workflow run update-homebrew.yml` catches up.
