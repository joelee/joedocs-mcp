# Release signing

From 0.7.8, the maintainer signs the checksums of every JoeDocs release with an SSH key made for that alone. This guide says what the key is for, how to check a release with it, and how a new maintainer, or a fork, sets up a key and signs.

- [What the key is for](#1-what-the-key-is-for)
- [Checking a release](#2-checking-a-release), if you install JoeDocs
- [Setting up a key and signing](#3-setting-up-a-key-and-signing), if you publish releases
- [Keeping the key](#4-keeping-the-key)

## 1. What the key is for

A GitHub release holds JoeDocs' archives and `SHA256SUMS`, the list of their checksums. The maintainer adds `SHA256SUMS.sig`, a signature of that list, a little after the release is out. Three checks then answer three questions:

| Check | What it tells you |
| --- | --- |
| `SHA256SUMS` | The archive arrived whole: it is the one the list names. |
| `gh attestation verify` | GitHub says that this repository's release workflow built the archive. |
| `SHA256SUMS.sig` | The holder of the release key signed this list. GitHub does not have that key, and neither do the release workflows. |

What it is not:

- **You do not need a key, or this check, to install or run JoeDocs.** If you use JoeDocs, you never make a key: you only check with the public one.
- It is not a sign-in: not for the JoeDocs server, its API keys, GitHub or SSH.
- It is not the git key that signs the version tags. A maintainer has both.
- It covers the archives on the GitHub release page. It does not cover the container images (they have [attestations of their own](docker.md)), crates.io or Homebrew.

The key is a hybrid of two kinds of signature, ML-DSA-44 and Ed25519. ML-DSA is made to withstand a quantum computer, and Ed25519 has been relied on for years: to forge a signature, somebody has to break both.

## 2. Checking a release

You need OpenSSH 10.6 or later. Look at yours first, because an older one cannot read this kind of key, and its answer looks like that for a bad signature:

```bash
ssh -V      # OpenSSH_10.6p2 or a higher number
```

With an older one, use the checksum and the attestation, as in the [install guide](deployment.md#1-install). They work as before.

1. Get the checksums, their signature, and the list of keys whose signature counts:

   ```bash
   V=0.7.8
   gh release download "v$V" -R joelee/joedocs-mcp -p SHA256SUMS -p SHA256SUMS.sig --clobber
   curl -fsSLO https://raw.githubusercontent.com/joelee/joedocs-mcp/main/docs/release-signers
   ```

   Without `gh`, download both files from the [release page](https://github.com/joelee/joedocs-mcp/releases). If there is no `SHA256SUMS.sig`, that release is not signed: those before 0.7.8 may have none, and a new one gets its signature some time after it is published.

2. Check the signature:

   ```bash
   ssh-keygen -Y verify -f release-signers -I joedocs -n joedocs-release -s SHA256SUMS.sig < SHA256SUMS
   ```

   **Good**, and `echo $?` prints `0`:

   ```text
   Good "joedocs-release" signature for joedocs with MLDSA44-ED25519 key SHA256:99qihgbr...
   ```

   **Bad**, and `echo $?` prints `255`:

   | Answer | What it means |
   | --- | --- |
   | `Signature verification failed: incorrect signature`, `Could not verify signature.` | `SHA256SUMS` is not the list that was signed. |
   | `Could not verify signature.` alone | Another key signed it, one that is not in `release-signers`. |
   | `Couldn't verify signature: namespace does not match` | It is a signature made for something else. |
   | `Could not verify signature.`, `unknown or unsupported key type` | Your OpenSSH is older than 10.6. This says nothing about the release. |

3. Compare the fingerprint, the whole text from `SHA256:` on (shortened above), with a copy you kept from before. The [README](https://github.com/joelee/joedocs-mcp#install) gives it in full. This step matters: the key list is in the same GitHub repository as the release, so whoever could change one could change the other. The first time, note the fingerprint down, or keep your `release-signers` file and leave out the `curl` line from then on. When the fingerprint changes, the changelog says so and why.

4. Check the archive you downloaded against the list you now trust:

   ```bash
   shasum -a 256 -c --ignore-missing SHA256SUMS      # joedocs-0.7.8-....tar.gz: OK
   ```

If a signature is bad, do not install the archive. Download the files once more, and if it stays bad, [open an issue](https://github.com/joelee/joedocs-mcp/issues) with the command's whole answer.

## 3. Setting up a key and signing

This is for a maintainer of JoeDocs, or of a fork that publishes its own releases. You need OpenSSH 10.6 or later, `gh` signed in to an account that may change the releases, and the version tags on your computer.

1. **Make the key,** once, on your own computer. Give it a passphrase when `ssh-keygen` asks:

   ```bash
   ssh-keygen -t mldsa44-ed25519 -f ~/.ssh/joedocs-release -C "JoeDocs releases"
   ```

   | File | |
   | --- | --- |
   | `~/.ssh/joedocs-release` | The private key. It never leaves your computer, apart from your backup. Never give it, or its passphrase, to anyone, to an agent, or to GitHub as a secret. |
   | `~/.ssh/joedocs-release.pub` | The public key. Everyone may have it. |

2. **Put the public key in the repository,** on a line of its own in [`docs/release-signers`](release-signers), and show its fingerprint:

   ```bash
   echo "joedocs namespaces=\"joedocs-release\" $(cat ~/.ssh/joedocs-release.pub)" >> docs/release-signers
   ssh-keygen -lf ~/.ssh/joedocs-release.pub
   ```

   Write the fingerprint in the comments of that file and in the README's Install section, and say in `CHANGELOG.md` that the key is new. `joedocs` is the name a signature is checked for, and `joedocs-release` keeps the key to this one use: a signature it made for anything else is refused. Commit it by pull request, as any change.

   In a fork, take out the lines of JoeDocs' maintainers, and set `repo` at the top of `scripts/sign-release.sh` to your repository.

3. **Try it,** without any release:

   ```bash
   echo "a try" > /tmp/try.txt
   ssh-keygen -Y sign -f ~/.ssh/joedocs-release -n joedocs-release /tmp/try.txt
   ssh-keygen -Y verify -f docs/release-signers -I joedocs -n joedocs-release -s /tmp/try.txt.sig < /tmp/try.txt
   ```

   The last line answers `Good "joedocs-release" signature for joedocs ...`.

4. **Sign a release,** once it is out and has its three archives:

   ```bash
   just sign-release vX.Y.Z --dry-run      # every check of the release; signs and changes nothing
   just sign-release vX.Y.Z
   ```

   Before it signs, it checks that:

   - the tag has a good signature and is the tag of this version, not an earlier one under its name. It shows who signed the tag: **read that line**, since any key that git trusts on your computer passes;
   - `SHA256SUMS` lists the release's three archives and nothing else, byte for byte, and each checksum matches;
   - GitHub attests each archive, under its own name and with its own SHA-256, as built by this repository's release workflow for this tag, from its commit. For the Apple silicon archive that may be the workflow that adds it later.

   Only then does it sign, asking for the passphrase. It checks the signature against `docs/release-signers`, uploads `SHA256SUMS.sig`, downloads it again and checks it once more. It stops at the first problem and says what it is.

   - If the macOS archive is still to come, sign after it is there: adding it changes `SHA256SUMS`.
   - It never replaces a signature unless you add `--replace`.
   - `--key PATH` signs with a key kept elsewhere.
   - Signing is the maintainer's. An agent may run it with `--dry-run` only.

## 4. Keeping the key

- **Back it up.** Copy `~/.ssh/joedocs-release` to a place that is not your computer, such as an encrypted drive, and keep the passphrase apart from it, for example in a password manager.
- **A second maintainer** makes a key of their own, as above, and adds a line of their own, with the same name `joedocs`. Never share a private key. A release needs one signature, from any key in the file.
- **To replace a key,** make the new one and add its line, and keep the old line, so that earlier releases can still be checked. Name the new fingerprint in the README and the changelog of a release that you still sign with the old key: the archives hold the README, so whoever trusts the old key can trust the new one through it. Sign with the new key from the next release on.
- **If you lost it,** or its passphrase, nothing is at risk and the earlier signatures stay good. Replace it as above. The release that names the new fingerprint is then the first the new key signs, so say in its changelog that the old key is lost.
- **If somebody else may have it,** act at once, because they can sign what they like:
  1. Take its line out of `docs/release-signers` on `main`, and put a new key's line in.
  2. Put a note at the top of the README and in the changelog: from which day the old fingerprint must not be trusted, and the new one.
  3. Sign the earlier releases again: `just sign-release vX.Y.Z --replace`. It first checks every archive against GitHub's attestation, which does not depend on this key, so it does not sign one that was exchanged.
