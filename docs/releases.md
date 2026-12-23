# Releasing pica

The product and executable are **pica** / **`pica`**. The source repository is
[`yungibly/pica`](https://github.com/yungibly/pica), and the binary formula lives
in [`yungibly/homebrew-tap`](https://github.com/yungibly/homebrew-tap).
The source uses the MIT license. Theme and dependency licenses accompany every
binary archive and are installed by the formula under pica's shared data directory.

`v0.5.0` is [published](https://github.com/yungibly/pica/releases/tag/v0.5.0).
It gathers pull requests #38 through #86: the file and text picker, the look
that takes the terminal's own colors and cursor, the keys of other apps, and
quiet recovery. [Pull request #86](https://github.com/yungibly/pica/pull/86)
set the version, and the tag is on `d3e3ec3`, its merge. Its
[CI on the release commit](https://github.com/yungibly/pica/actions/runs/51183697579),
[native release builds](https://github.com/yungibly/pica/actions/runs/51190150567),
and [three-platform Homebrew installation checks](https://github.com/yungibly/pica/actions/runs/51192020381)
all passed before the tap update. Several macOS jobs were started again because
no machine had picked them up; none of them had run and failed. All ten
real-terminal visual suites passed on Linux before the last merge. The draft
assets were checked by hand on Linux: checksums, `package.py verify`, and the
extracted binary, driven through a headless terminal: finding files and text,
copying with Cmd+C, a file changed on disk with and without unsaved edits, and
a killed session. The tap's formula hashes match `SHA256SUMS`.

Not exercised for this release: a macOS build in the hands of a person, the
Wayland clipboard on a live compositor, a real slow SSH connection, and escape
codes in the names of files given at startup.

`v0.4.0` is [published](https://github.com/yungibly/pica/releases/tag/v0.4.0).
It gathers pull requests #3 through #36: indentation that follows each file,
a word wrap toggle, rebindable keys, links, Save as that asks, and buffers
that follow their file on disk. [Pull request #32](https://github.com/yungibly/pica/pull/32)
set the version, and the tag is on `7a30c4f`, the merge of the last of them.
Its [CI on the release commit](https://github.com/yungibly/pica/actions/runs/45761940467),
[native release builds](https://github.com/yungibly/pica/actions/runs/45762717684),
and [three-platform Homebrew installation checks](https://github.com/yungibly/pica/actions/runs/45763452429)
all passed before the tap update. On the release commit, the tests also
passed locally with Rust 1.89.0, and all nine real-terminal visual suites
passed on Linux. Its draft assets were checked by hand on Linux: checksums,
`package.py verify`, and the extracted binary's version, themes, and an
unchanged source after a snapshot. That binary was then driven through a
real PTY: Tab in a space-indented Python file, selected numbered list items
nested and renumbered, the wrap toggle, Find ignoring case, quitting with
several tabs, and a double click on a word in rendered Markdown, each with
the saved bytes checked. The tap's formula hashes match `SHA256SUMS`.

Not exercised for this release: the Wayland clipboard path on a live
compositor, OSC 52 through a real SSH hop, and the platform link opener
with a real browser. Each was tested against the bytes or arguments pica
produces and against stand-in tools.

`v0.3.1` is [published](https://github.com/yungibly/pica/releases/tag/v0.3.1).
It came through [pull request #1](https://github.com/yungibly/pica/pull/1). Its
[CI on the release commit](https://github.com/yungibly/pica/actions/runs/44391320565),
[native release builds](https://github.com/yungibly/pica/actions/runs/44393383251),
and [three-platform Homebrew installation checks](https://github.com/yungibly/pica/actions/runs/44394377379)
all passed before the tap update. Its draft assets were also checked by hand on
Linux: checksums, `package.py verify`, the extracted binary's version and
themes, and real-PTY clicks and drags on a lone document's top row, with
exact saved source. The tap's formula hashes match `SHA256SUMS`.

`v0.3.0`, the first release named pica, is
[published](https://github.com/yungibly/pica/releases/tag/v0.3.0). Its
[CI](https://github.com/yungibly/pica/actions/runs/44004997979),
[native release builds](https://github.com/yungibly/pica/actions/runs/44005000648),
and [three-platform Homebrew installation checks](https://github.com/yungibly/pica/actions/runs/44005835517)
all passed before the tap update; `Formula/eymi.rb` was then removed from the
tap. Its draft assets were also checked by hand on Linux: checksums,
`package.py verify`, the extracted binary's version, themes, and an unchanged
source after a snapshot. An isolated Linux Homebrew replaced an installed
`eymi` 0.2.1 with `pica` 0.3.0 from the published tap, and `brew test` passed.

Releases through `v0.2.1` shipped as **Eymi** from `yungibly/eymi`; GitHub
redirects those URLs to this repository, and their archives keep the `eymi-`
prefix.

## CI and supported packages

Pull requests and every push to `main` run locked Cargo tests on Linux and
macOS with Rust stable and the minimum toolchain, 1.89.0. A branch without a
pull request can be checked by dispatching **CI** on it. Stable also runs
formatting, strict all-target Clippy, theme catalog/attribution checks, and
Python release tool regressions. Real-process PTY tests cover terminal cleanup, editing,
saving, and crash recovery without reading the machine's native clipboard.

Release builds use Rust 1.98.0 and three native runners:

| Runner | Archive target | Compatibility |
| --- | --- | --- |
| `macos-15` | `aarch64-apple-darwin` | Apple Silicon; macOS deployment target 11.0 |
| `macos-15-intel` | `x86_64-apple-darwin` | Intel; macOS deployment target 11.0 |
| `ubuntu-22.04` | `x86_64-unknown-linux-gnu` | Linux x86_64; glibc 2.35 build baseline |

The runner tests establish behavior on those operating systems, not every
older release allowed by the binary's deployment target. The build logs retain
`file`, `otool`/`vtool`, or `ldd`/`readelf` output for the packaged executable.
Wayland clipboard tools, a terminal's handling of OSC 52, IME, and all
terminal/font combinations are outside this compatibility claim. Linux ARM and Windows have no release asset.

## Prepare and review a release

1. Update the package version and lockfile together. Review the changes, then
   require green CI on the release commit. A commit on `main` has its own run,
   which later merges do not cancel; for any other commit, dispatch **CI** on
   its branch.
2. Create and push a matching tag, for example `v0.1.0`. The **Release archives**
   workflow checks the tag against Cargo metadata and builds that exact commit.
   Manual dispatch can rebuild an existing tag for validation; its default
   does not create a draft.
3. Every native build repeats tests and lint, generates dependency notices from
   the locked target graph, creates its archive, and smoke-tests the extracted
   binary's version, help, themes, and source-preserving headless snapshot.
4. Assembly requires all three archives, verifies their contents and notice
   manifests, and produces `SHA256SUMS`. Only the final draft job has repository
   write permission. It creates a draft and refuses to replace an existing release.
5. Download and verify the draft's assets, review its release notes, and publish
   it with a maintainer account. Publishing with the workflow's `GITHUB_TOKEN`
   does not trigger a second release workflow; use the maintainer account or
   dispatch **Homebrew** explicitly afterward.

Each archive is named `pica-{version}-{target}.tar.gz`, without the tag's `v`.
Its root contains `pica`, `README.md`, `LICENSE`, the full
`third_party/iterm2-themes/` provenance tree, and `third_party/rust/` with the
dependency notice manifest and texts. Packaging normalizes tar/gzip metadata
and refuses to overwrite existing output. This does not claim byte-identical
Rust builds across different hosts.

Useful local checks, with a native release binary already built:

```sh
python3 -m unittest discover -s tools/release -p 'test_*.py'
python3 tools/release/package.py validate --tag v0.1.0
python3 tools/release/notices.py --target aarch64-apple-darwin --output target/rust-notices
python3 tools/release/package.py pack --tag v0.1.0 --target aarch64-apple-darwin \
  --binary target/release/pica --notices target/rust-notices \
  --output-dir target/packages --epoch 0
```

Use fresh output directories. Production archives take their timestamp from
the tagged commit. `package.py checksums` and `package.py verify` require all
three final archives; they are the final assembly checks.

## Homebrew publication

The **Homebrew** workflow runs when a stable release is published. Its manual
dispatch accepts an already published stable tag and is suitable for retrying
a failed tap update.

First it downloads the three archives and `SHA256SUMS` anonymously from the
fixed pica repository. It validates the exact asset names and archive bytes,
then generates `Formula/pica.rb`. Separate native Homebrew jobs install the
public archives and run the formula's version/theme/snapshot test. Only after
all three pass does the updater receive `BREW_TAP_TOKEN`.

The updater changes only `Formula/pica.rb` on the tap's `main` branch. GitHub's
Contents API performs a bounded compare-and-swap retry for concurrent changes;
it does not replace tap history. Repeating the same formula is a no-op. An
older release cannot roll back a newer formula, and changed contents for an
already released version are rejected.

Configure `BREW_TAP_TOKEN` as an Actions secret in the pica repository, with
contents-write access to `yungibly/homebrew-tap`. The root `.env` is a local,
ignored setup input; workflows never read or upload it. PR jobs receive no tap
credential. Do not put the token in commands, logs, formulae, or archives.

If publication succeeds but a Homebrew test or tap update fails, leave the
existing tap formula intact, fix the failure, and rerun the Homebrew workflow.
Do not replace a public release archive to make its checksum fit an old formula.

The platform DSL follows the [Homebrew Formula Cookbook](https://docs.brew.sh/Formula-Cookbook#handling-different-system-configurations).
GitHub documents [release events](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#release)
and [workflow-token event behavior](https://docs.github.com/en/actions/how-tos/writing-workflows/choosing-when-your-workflow-runs/triggering-a-workflow#triggering-a-workflow-from-a-workflow).

## Renaming the formula

`v0.3.0` renamed Eymi to pica without a migration. After the **Homebrew**
workflow publishes `Formula/pica.rb`, a maintainer removes `Formula/eymi.rb`
from `yungibly/homebrew-tap` in a separate commit; the workflow itself only
ever writes the current formula. Installations move by hand:
`brew uninstall eymi && brew install yungibly/tap/pica`. A future rename with
users to carry along should instead map the old name in the tap's
`formula_renames.json`, as [Homebrew documents](https://docs.brew.sh/Rename-A-Formula),
so `brew upgrade` migrates installations.

pica reads preferences and recovery snapshots only from its own `pica`
directories; Eymi's are left untouched.
