# devspace

A native code editor in Rust on [GPUI](https://www.gpui.rs) and [GPUI Kit](https://github.com/longbridge/gpui-kit).

## Run

```sh
cargo run -- path/to/folder      # opens the folder; defaults to the current directory
```

The first build compiles about 800 crates and takes a while. Later builds only recompile devspace.

| Key | Action |
|---|---|
| ⌘P | Go to file |
| ⌘⇧P | Command palette |
| ⌘O | Open folder |
| ⌘S | Save |
| ⌘W | Close tab |
| ⌘F | Find in file |
| ⌃` | Toggle terminal (a real shell in the open folder) |
| ⌘, | Settings (theme, font size, auto-update) |
| ⌘K ⌘T | Next theme |
| ⌘B | Toggle sidebar |
| ⌘= / ⌘- / ⌘0 | Font bigger / smaller / reset |
| ⌘Q | Quit |

Settings are saved to `~/Library/Application Support/devspace/settings.json`.

## Auto-update

Installed builds check GitHub Releases at launch, after the Mac wakes, and every 10 minutes. A newer release is downloaded, its signature is checked, and the app is replaced in place. The next launch runs the new version. `cargo run` builds never update themselves.

### One-time setup

1. Make a signing key (Ed25519 with `-E`: minisign 2 defaults to SLH-DSA, which the app's
   verifier does not read; no password, so CI can use it). Already done for this repo:
   `devspace.pub` is committed and the secret lives in `~/.minisign/devspace.key`.
   ```sh
   brew install minisign
   minisign -G -E -W -p devspace.pub -s ~/.minisign/devspace.key
   ```
2. Give the key to the release workflow:
   ```sh
   gh secret set MINISIGN_SECRET_KEY < ~/.minisign/devspace.key
   gh variable set DEVSPACE_UPDATE_PUBKEY --body "$(tail -1 devspace.pub)"
   ```
   Keep `~/.minisign/devspace.key` private. Anyone holding it can ship updates to your app.

### Release a version

1. Bump `version` in `Cargo.toml` and commit.
2. Tag and push:
   ```sh
   git tag v0.2.0 && git push origin v0.2.0
   ```
3. The Release workflow builds `Devspace.app`, signs it and publishes it. Installed apps pick it up within about 10 minutes.

### Install the first time

```sh
curl -fsSL https://github.com/saihanhtet/devspace/releases/latest/download/Devspace-macos-aarch64.tar.gz | tar -xz -C /Applications
```

Every later version arrives on its own. Installing with `curl` matters: the app is not notarized, and a copy downloaded in a browser gets quarantined, so macOS refuses to open it. If you did use a browser, clear the flag once:

```sh
xattr -dr com.apple.quarantine /Applications/Devspace.app
```

Or build it locally with the updater on:

```sh
DEVSPACE_UPDATE_PUBKEY="$(tail -1 devspace.pub)" script/bundle-macos.sh
```
