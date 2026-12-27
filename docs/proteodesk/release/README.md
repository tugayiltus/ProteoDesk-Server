# ProteoDesk release guide

Status: there is no release, no signing key and no download yet. This guide says how a release is made and checked. The steps were tried only with test keys that were thrown away.

## Verify a download

A release has the packages, one list of components (`*.cdx.json`) for each, `candidate.json` with the size and SHA-256 checksum of every file, the release manifest `release-<version>.json` and signed metadata in the folder `metadata`.

1. Take `root.json` once, from a source that you trust, and not from the place of the download. It says which keys may sign.
2. Let ProteoDesk check the signature:
   - Server: put the release into the update folder and add the version in the console, see [Bring a client update](../../../management/deploy/README.md#bring-a-client-update). The server refuses a changed file, a wrong key and expired metadata.
   - Windows client: it checks each update itself before the installation.
3. To compare only the checksums, put `candidate.json` and all files that it names into one folder without anything else:

   ```bash
   management/tools/candidate.py check FOLDER
   ```

   It refuses a changed, missing or additional file. This finds damage. It does not prove who made the files.

If a check fails, do not install. Download again. If it fails again, report it as the [security policy](../../../SECURITY.md) says.

## Build from source

You need Linux with Docker, `git` and the internet. All inputs are pinned by a checksum or a lock file.

```bash
git clone --recurse-submodules https://github.com/tugayiltus/ProteoDesk-Server.git
cd ProteoDesk-Server
management/deploy/build-images.sh
```

To build one version again, check out its commit first and run `git submodule update --init --recursive`. The release manifest names the commit.

Two builds are not equal in every byte. To compare two builds, make a list on each computer and compare the lists:

```bash
management/tools/compare-images.py list one.json
management/tools/compare-images.py compare one.json two.json
```

[build-differences.json](../../../management/tools/build-differences.json) names the files that may differ, with the reason. The times of the files and the random build number of the console are not compared.

The client is built from [its own repository](https://github.com/tugayiltus/ProteoDesk/blob/proteodesk/develop/docs/proteodesk/client/README.md).

## Release checklist

Only the owner approves a release. The client and the server have their own release, so do this in each repository.

1. The owner has decided the version, the channel, the place of publication and where the keys are kept.
2. The tests of the commit are green, the nightly ones too.
3. `compatibility` in `candidate-rules.json` is right: the oldest version that may update, and the database migrations.
4. The environments `signing` and `publication` exist on GitHub. Each needs the approval of a reviewer and allows only the branch `proteodesk/develop`. The signing key is a secret of `signing`, never of the repository.
5. The workflow for the release has run without "release". Build and verify are green, and the release manifest names the right commit.
6. An installation of the version before was updated with this candidate, and went back, with its data.
7. The keys sign on a computer that is not the build computer. The root key stays offline.
8. The signed release was imported into a test server and installed on a test client, before it is published.
9. The notes name the changes, the known problems, the way back and the end of the signed metadata.
10. After the publication, download the release on another computer and verify it as above.

The metadata has an end date. Sign new metadata before that day, even without a new version. An installation refuses expired metadata.

## When a key is lost

A lost key cannot sign any more, but nobody else has it.

1. For the keys of targets, snapshot or timestamp: make a new key, and sign a new root of trust with the root key that names only the new key.
2. Sign new metadata with the new key and a higher number than before. Keep every old root of trust in the release, so that installations can follow the change.
3. For the root key: use its copy to sign a new root of trust with a new root key. Without any copy, the installations cannot follow. Then each administrator must replace `root.json` by hand, from a source that they trust.

## When a key is stolen

Treat a key as stolen when you are not sure.

1. Stop all releases. Delete the key from the environment `signing` and withdraw the approval of running workflows.
2. Tell the administrators at once what happened, which key it was and since when. Tell them to switch updates off until the new root of trust is there.
3. Sign a new root of trust, with the root key, that takes the stolen key away. Then sign new metadata with a new key and higher numbers.
4. Compare every published file with the build of its commit. Withdraw each release that you cannot explain. A release that the signed list no longer names is withdrawn on each server that takes the new metadata.
5. If the root key was stolen, a new root of trust alone is not enough, because the thief can sign one too. Each administrator must replace `root.json` by hand, from a source that they trust.
6. Write down the cause and close the way that the key was taken, before the next release.
