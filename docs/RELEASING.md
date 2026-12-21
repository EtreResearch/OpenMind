# Releasing

Every push to `main` publishes a new version. Pushes that only change Markdown, `docs/` or the
licence are skipped.

1. **Version.** One patch above the newest `vX.Y.Z` tag (v0.1.4 → 0.1.5), or the `version` in
   `src-tauri/tauri.conf.json` when that is higher. To start 0.2.0 or 1.0.0, set it there.
2. **Build.** The macOS (Apple Silicon and Intel) and Windows installers are built with that
   version, along with signed update packages.
3. **Publish.** Release `vX.Y.Z` is published with the installers, the update packages and
   `latest.json`. Its notes list the pull requests merged since the last release (or the commits,
   for changes pushed straight to `main`). Nothing is published unless every build succeeded.

Installed copies of OpenMind read `latest.json` from the latest release shortly after they start
and every six hours. When there is a newer version they offer it; if the user accepts, OpenMind
downloads it, checks its signature against the public key in `src-tauri/tauri.conf.json`
(`plugins.updater.pubkey`), installs it and restarts. Users can turn the check off in
**Settings → Updates**. While a recording or transcription is running, installing waits.

The download links in the README (`releases/latest/download/…`) always point at the newest release
because every release uses the same file names.

## One-time setup: the signing key

OpenMind installs only update packages signed with the release key. Add it to the repository in
**Settings → Secrets and variables → Actions → New repository secret**:

| Secret | Value |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | the contents of the private key file |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | its password |

Without them a push to `main` stops at the **Version** step with an error that says so. Pull
request builds don't need them.

Keep a copy of the private key somewhere safe. If it is lost, installed copies will refuse
updates signed with a new key, and their users will have to download the next version by hand.

### Making a new key

```bash
npx tauri signer generate -w ~/.tauri/openmind-updater.key
```

Put the contents of `openmind-updater.key.pub` in `plugins.updater.pubkey`, replace both secrets,
and push. Copies installed before the change don't trust the new key: their users have to
download that release by hand, once.

## When a release fails

Fix the problem and push again, or re-run the workflow from the **Actions** tab
(**Release → Run workflow** on `main`). Each run gets the next free version.

## Trying the update prompt locally

Debug builds don't check GitHub. To try the prompt, sign a file with a test key, serve a
`latest.json` that lists it under your platform (`linux-x86_64`, `darwin-aarch64`, …) with a version
above the one in `tauri.conf.json`, and start the app with:

```bash
OPENMIND_UPDATE_ENDPOINT=http://localhost:8000/latest.json \
OPENMIND_UPDATE_PUBKEY="$(cat test.key.pub)" npm run tauri dev
```

Click **Check now** in **Settings → Updates**.
