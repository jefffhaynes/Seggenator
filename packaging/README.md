# Packaging

Everything that turns a build of dseg into the installers and archives on the releases
page. [`.github/workflows/release.yml`](../.github/workflows/release.yml) runs it all;
the scripts also run by hand.

| File | What it is |
|---|---|
| `linux/package.sh` | Linux: the `.tar.gz` archive, and the `.deb` and `.rpm` through [nfpm](https://nfpm.goreleaser.com) |
| `linux/nfpm.yaml` | What goes in the `.deb` and `.rpm`, and where |
| `linux/60-dseg.rules` | udev rules that let the person at the computer (and the `plugdev` group) use debug probes without root |
| `linux/dseg.desktop` | The app's entry in the desktop's application menu |
| `linux/postinstall.sh`, `postremove.sh` | Reload the udev rules when the package is installed or removed |
| `macos/package.sh` | macOS: universal (`lipo`) binaries, the `.tar.gz` archive and the `.pkg` with `dseg.app` |
| `macos/Info.plist` | `dseg.app`'s bundle description |
| `windows/package.ps1` | Windows: the `.zip` archive, and the `.msi` through [WiX Toolset](https://wixtoolset.org) v5 |
| `windows/dseg.wxs` | The `.msi`: a per-user install with a PATH entry and a Start menu entry |
| `windows/license.rtf` | The license page of the `.msi`'s wizard |
| `install.sh` | Installs from a Linux or macOS archive, udev rules and menu entry included |
| `archive-README.md` | The README inside each archive |
| `release-notes.md` | The text at the top of each release; `@VERSION@` is filled in |
| `smoke_test.py` | Runs an installed dseg's app, debug server, MCP server and GDB server against a simulated board |
| `icons/` | The app icon as `.ico`, `.icns` and `.png`, made from `app/public/icon.svg` by `make-icons.mjs` |
| `notices/generate.sh` | Writes `THIRD-PARTY-NOTICES.txt`, the licences of the crates and npm packages built into `dseg`, which every package carries beside dseg's own licences |
| `notices/about.toml`, `about.hbs` | [cargo-about](https://github.com/EmbarkStudios/cargo-about)'s configuration and template for the crates: the licences accepted and the platforms covered |
| `notices/npm-notices.mjs` | The same for the npm packages bundled into the app's front end |

Every package carries both programs: `dseg`, and `dseg-app`
([`crates/dseg-launcher`](../crates/dseg-launcher)), which the desktop entries run to open
the app without a terminal.

## Making a release

1. Set the new version in `[workspace.package]` in the root `Cargo.toml`, run `cargo build`
   so `Cargo.lock` follows, and merge that.
2. Tag the merge commit and push the tag:
   ```
   git tag v0.2.0
   git push origin v0.2.0
   ```
3. The Release workflow builds every package, installs each one on a fresh runner and
   runs `smoke_test.py` on it, then creates a **draft** release for the tag with the
   packages and `SHA256SUMS`. A tag that doesn't match the version in `Cargo.toml` fails
   the run before anything is built. A tag with a pre-release suffix (`v0.2.0-rc.1`) makes
   a pre-release.
4. Open the draft on the releases page, read it over, and press **Publish release**.
   Nothing is public before that.

Running the workflow again for the same tag replaces the draft's files; it refuses to
touch a release that is already published.

Pull requests that change `packaging/`, the launcher or the workflow run the same builds
and tests without making a release, and so does **Run workflow** on the Release workflow's
page; the packages are then the run's artifacts.

## Building packages by hand

Build the front end first, so that it is built into `dseg`, and write the third-party
notices, which every package script copies in from `target/notices/` (on Windows, take
`THIRD-PARTY-NOTICES.txt` from a release run's `notices` artifact, or write it under WSL):

```
(cd app && npm ci && npm run build)
cargo install cargo-about --locked --features cli --version 0.9.3
packaging/notices/generate.sh target/notices/THIRD-PARTY-NOTICES.txt
```

Linux, with [nfpm](https://github.com/goreleaser/nfpm/releases) on the PATH:

```
cargo build --release --locked -p dseg-cli -p dseg-launcher --target x86_64-unknown-linux-gnu
packaging/linux/package.sh 0.1.0 x86_64-unknown-linux-gnu dist
```

macOS:

```
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cargo build --release --locked -p dseg-cli -p dseg-launcher --target aarch64-apple-darwin
cargo build --release --locked -p dseg-cli -p dseg-launcher --target x86_64-apple-darwin
packaging/macos/package.sh 0.1.0 dist
```

Windows, in PowerShell:

```
dotnet tool install --global wix --version 5.0.2
wix extension add --global WixToolset.UI.wixext/5.0.2
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked -p dseg-cli -p dseg-launcher --target x86_64-pc-windows-msvc
packaging\windows\package.ps1 -Version 0.1.0 -Target x86_64-pc-windows-msvc -OutDir dist
```

Then `python3 packaging/smoke_test.py <path to dseg>` checks a build or an installed copy.

## Things to keep

- The `.msi`'s `UpgradeCode` in `windows/dseg.wxs` must never change: it is how a new
  version finds and replaces the old one. The fixed component GUIDs there stay the same
  too, as long as each component installs the same files to the same place. Its `Scope="perUser"` must not change either,
  since Windows Installer can't upgrade a per-user install to a per-machine one.
- The bundle identifier `io.github.jefffhaynes.dseg` names the macOS package; changing it
  makes macOS treat the next version as a different program.
- The Linux packages are built on Ubuntu 22.04 so that they run on glibc 2.35 and later;
  `linux/package.sh` writes the glibc version the binaries actually need into the
  packages' dependencies.
- nfpm and WiX are pinned in the workflow. WiX stays on v5, the newest release under the
  MS-RL license alone: v6 and later need the Open Source Maintenance Fee EULA accepted.
- Third-party actions in the workflow are pinned to a commit, with the release they
  came from in a comment; move the pin and the comment together.
- A new dependency under a licence that `notices/about.toml` does not accept fails the
  release's notices job. Check that the licence lets dseg ship it (and what it asks of
  the packages) before adding it there.

## Not done yet

- **Code signing.** The `.msi` and `.pkg` are unsigned (the macOS binaries are signed ad
  hoc), so Windows SmartScreen and macOS Gatekeeper warn before the first run, as
  `docs/getting-started.md` explains. Signing needs a Windows code-signing certificate and
  an Apple Developer ID with notarization, kept as repository secrets.
- **Package managers.** A Homebrew tap, a winget manifest and an apt or dnf repository
  would make installing and updating one command.
- **Windows on Arm.** The x64 build runs there under emulation; a native arm64 `.msi`
  needs another job on the `windows-11-arm` runner.
