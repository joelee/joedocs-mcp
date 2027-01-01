# Release signing

From 0.7.8, the maintainer signs the checksums of every production release of JoeDocs (`X.Y.Z`) with an SSH key made for that alone. Pre-releases, such as `0.8.0-dev`, are not signed. This guide says what the key is for, how to check a release with it, and how a new maintainer, or a fork, sets up a key and signs.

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
- It is not the git key that signs the version tags. A maintainer has both. For JoeDocs that is the GnuPG key `C58B94E4D26979A091FE8BE8FDF4357589E3BF3A`, and it helps you once: to confirm a new release key when the old one is [lost](#a-lost-key).
- It covers the archives on the GitHub release page. It does not cover the container images (they have [attestations of their own](docker.md)), crates.io or Homebrew.

The key is a hybrid of two kinds of signature, ML-DSA-44 and Ed25519. ML-DSA is made to withstand a quantum computer, and Ed25519 has been relied on for years: to forge a signature, somebody has to break both.

## 2. Checking a release

You need [`gh`](https://cli.github.com) 2.68 or later, and OpenSSH 10.6 or later. Look at yours first, because an older OpenSSH cannot read this kind of key, and its answer looks like that for a bad signature:

```bash
ssh -V
```

`OpenSSH_10.6p2` or a higher number is right. With an older one, use the checksum and the attestation, as in the [install guide](deployment.md#1-install). They work as before.

### Once: get the key, and confirm it

1. Open JoeDocs' README on crates.io, for the first release that was signed: [crates.io/crates/joedocs/0.7.8](https://crates.io/crates/joedocs/0.7.8). Under Install it names the fingerprint of the release key, a line that starts with `SHA256:`. Copy the whole line.
2. Put it in place of `SHA256:...` in the first line here, and run this:

   ```bash
   F='SHA256:...'
   K=~/.config/joedocs/release-signers
   D=$(mktemp -d) && mkdir -p ~/.config/joedocs &&
     curl -fsSL -o "$D/signers" https://raw.githubusercontent.com/joelee/joedocs-mcp/main/docs/release-signers &&
     grep -oE 'ssh-mldsa44-ed25519 [A-Za-z0-9+/=]+' "$D/signers" | while read -r key; do
       test "$(echo "$key" | ssh-keygen -lf - 2>/dev/null | cut -d ' ' -f 2)" = "SHA256:${F#SHA256:}" &&
         echo "joedocs namespaces=\"joedocs-release\" $key" > "$D/kept"
     done
   test -s "$D/kept" && { grep -vxFf "$D/kept" "$K" 2>/dev/null; cat "$D/kept"; } > "$K.new" && mv "$K.new" "$K" &&
     echo "Kept $F" || { echo "Nothing was kept: no key in the list has the fingerprint $F"; false; }
   ```

   | Answer | What it means |
   | --- | --- |
   | `Kept SHA256:...` | `~/.config/joedocs/release-signers` holds the key with this fingerprint, and lets it sign JoeDocs' releases and nothing else. |
   | `Nothing was kept` | No key in the list has this fingerprint, or the list did not arrive whole. If you had a file already, it is as it was. |

   Only the key you confirmed is taken from the list. Another key in it, or another way of writing one, never gets into your file.

**Why from crates.io?** The list of keys is in the same GitHub repository as the releases, so whoever could change one could change the other, and this guide too.

- **What it proves:** crates.io never replaces a published version, so nobody can put other text under 0.7.8 later, not even the maintainer. The key you hold is the one that was named when 0.7.8 came out.
- **What it does not prove:** the same GitHub repository publishes to crates.io. If somebody else had control of it on that day, both would be wrong in the same way.

**Keep that file.** From now on the key you check with no longer depends on GitHub. Do this part a second time only when the key changes, or when a second one is added ([Keeping the key](#4-keeping-the-key)): it then adds the key you confirm to the file.

### For each release

Set `V` to the version and `T` to your system: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` or `aarch64-apple-darwin`.

```bash
V=0.7.10 T=x86_64-unknown-linux-musl
A="joedocs-$V-$T.tar.gz"
D=$(mktemp -d) && cd "$D" &&
  gh release download "v$V" -R joelee/joedocs-mcp -p "$A" -p SHA256SUMS -p SHA256SUMS.sig &&
  ssh-keygen -Y verify -f ~/.config/joedocs/release-signers -I joedocs -n joedocs-release -s SHA256SUMS.sig < SHA256SUMS &&
  grep " $A\$" SHA256SUMS | shasum -a 256 -c - &&
  gh attestation verify "$A" -R joelee/joedocs-mcp --source-ref "refs/tags/v$V" &&
  tar xzf "$A" joedocs &&
  mkdir -p ~/.local/bin && install -m 0755 joedocs ~/.local/bin/
```

Each line runs only if the one before it succeeded, so nothing is installed before every check has passed:

1. It works in a new, empty folder, so no file of an earlier download can take part.
2. The signature is good, for a key in the file you kept.
3. The signed list has a line for this very archive, and the archive has that checksum. If the list does not name it, `shasum` finds nothing to check, and that is a failure.
4. GitHub attests that this repository's workflow built this archive for this version's tag. An older release's archive under a new name fails here.

It is **good** when the signature line says so, and the archive's name is followed by `OK`:

```text
Good "joedocs-release" signature for joedocs with MLDSA44-ED25519 key SHA256:99qihgbr...
joedocs-0.7.10-x86_64-unknown-linux-musl.tar.gz: OK
```

When it stops, the last lines say why:

| Answer | What it means |
| --- | --- |
| `Couldn't read signature file: No such file or directory` | This release is not signed. Those before 0.7.8 may not be, pre-releases never are, and a new one gets its signature some time after it is published. |
| `Signature verification failed: incorrect signature`, `Could not verify signature.` | `SHA256SUMS` is not the list that was signed. |
| `Could not verify signature.` alone | Another key signed it, one that is not in your `release-signers`. The key may have changed: see [Keeping the key](#4-keeping-the-key). |
| `Couldn't verify signature: namespace does not match` | It is a signature made for something else. |
| `Could not verify signature.`, `unknown or unsupported key type` | Your OpenSSH is older than 10.6. This says nothing about the release. |
| `no properly formatted SHA checksum lines found` | The signed list does not name this archive. |
| `joedocs-...: FAILED` | The archive is not the one the list names. |
| `unknown flag: --source-ref` | Your `gh` is older than 2.68. This says nothing about the release. |

If a signature, a checksum or an attestation is bad, do not install the archive. Run the block once more, and if it stays bad, [open an issue](https://github.com/joelee/joedocs-mcp/issues) with its whole answer.

Without `gh`, download the three files into a new folder from the [release page](https://github.com/joelee/joedocs-mcp/releases), set `V`, `T` and `A` there, and run the `ssh-keygen` and `grep` lines, each without the `&&` at its end. Go on only when both are good.

**What this check cannot know.** It asks your kept file, not the maintainer. If the key was stolen, your file still trusts the thief until you take the key's line out, and a check without the network cannot tell you. So look at the top of the [README on GitHub](https://github.com/joelee/joedocs-mcp#readme) before you install a release: a stolen key is announced there first.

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

   Write the fingerprint in the comments of that file and in the README's Install section, there on a line of its own, and say in `CHANGELOG.md` that the key is new. `joedocs` is the name a signature is checked for, and `joedocs-release` keeps the key to this one use: a signature it made for anything else is refused. Commit it by pull request, as any change.

   In a fork, take out the lines of JoeDocs' maintainers, and set `repo` at the top of `scripts/sign-release.sh` to your repository.

3. **Try it,** without any release:

   ```bash
   D=$(mktemp -d) && echo "a try" > "$D/try.txt" &&
     ssh-keygen -Y sign -f ~/.ssh/joedocs-release -n joedocs-release "$D/try.txt" &&
     ssh-keygen -Y verify -f docs/release-signers -I joedocs -n joedocs-release -s "$D/try.txt.sig" < "$D/try.txt" &&
     rm -r "$D"
   ```

   It works in a folder that only you can read, and each line runs only if the one before it succeeded. The answer must be `Good "joedocs-release" signature for joedocs ...`. Without it the key is not ready.

4. **Sign a release,** once it is out and has its three archives:

   ```bash
   just sign-release vX.Y.Z --dry-run      # every check of the release; signs and changes nothing
   just sign-release vX.Y.Z
   ```

   Before it signs, it checks that:

   - the tag has a good signature and is the tag of this version, not an earlier one under its name. It shows who signed the tag: **read those lines**, since any key that git trusts on your computer passes. For JoeDocs they must name the key `C58B94E4D26979A091FE8BE8FDF4357589E3BF3A`;
   - `SHA256SUMS` lists the release's three archives and nothing else, byte for byte, and each checksum matches;
   - GitHub attests each archive, under its own name and with its own SHA-256, as built by this repository's release workflow for this tag, from its commit. For the Apple silicon archive that may be the workflow that adds it later.

   Only then does it sign, asking for the passphrase. It checks the signature against `docs/release-signers`, uploads `SHA256SUMS.sig`, downloads it again and checks it once more. It stops at the first problem and says what it is.

   - If the macOS archive is still to come, sign after it is there: adding it changes `SHA256SUMS`.
   - It never replaces a signature unless you add `--replace`.
   - `--key PATH` signs with a key kept elsewhere.
   - Signing is the maintainer's. An agent may run it with `--dry-run` only.

## 4. Keeping the key

- **Back it up.** Copy `~/.ssh/joedocs-release` to a place that is not your computer, such as an encrypted drive, and keep the passphrase apart from it, for example in a password manager.
- **A second maintainer** makes a key of their own, as above, and adds a line of their own, with the same name `joedocs`, and its fingerprint to the README. Never share a private key. A release needs one signature, from any key in the file. A user confirms and adds the second key as [after a planned change](#a-planned-change).

The key can change in three ways. They look alike from outside, but what a user can rely on is different each time.

### A planned change

You still have the old key, and nobody else does: a new computer, or a better kind of key.

**The maintainer** makes the new key and adds its line, and keeps the old line, so that earlier releases can still be checked. Name the new fingerprint in the README, on a line of its own below the old one, and in the changelog of a release that you still sign with the **old** key, and sign with the new one from the next release on.

**A user** checks that release as always, with the file they kept. The archive holds the README, so whoever trusts the old key can trust the new fingerprint in it: `tar xzOf "$A" README.md | grep SHA256:` shows it. Then run [Once: get the key](#once-get-the-key-and-confirm-it) again with that fingerprint. It adds the new key and keeps the old one.

### A lost key

The key or its passphrase is gone, and nobody else has it. Nothing is at risk, and the earlier signatures stay good. But no signature can vouch for the new key.

**The maintainer** makes a new key, and changes three files in one pull request:

1. **`docs/release-signers`.** Keep the old line, so that earlier releases can still be checked, and mark it as lost: directly above it, put a comment with the day and the old fingerprint. Then add the new key, with its fingerprint in a comment.

   ```text
   # Lost on 2027-01-15: SHA256:<the old fingerprint>
   joedocs namespaces="joedocs-release" ssh-mldsa44-ed25519 AAAA...
   #
   # The maintainer's key, from 2027-01-16:
   # SHA256:<the new fingerprint>
   joedocs namespaces="joedocs-release" ssh-mldsa44-ed25519 AAAA...
   ```

   The mark must read exactly like that. A key without one is current.

2. **`README.md`,** in the Install section: put the new fingerprint in place of the old one, on a line of its own. Say below it that the old key is lost, and from which day. If you name the old fingerprint there, do it within a sentence, never on a line of its own.
3. **`CHANGELOG.md`:** say the same.

`just release-test` checks the first two: each current key is on a line of its own in the README, a lost one is not, and one key at least is current. It does not stop a release, so run it before you open the pull request.

The next release is the first that the new key signs, and its tag is signed with the git key as always.

**A user** confirms the new fingerprint in two places, and only then runs [Once: get the key](#once-get-the-key-and-confirm-it) with it:

1. **On crates.io.** Open the README of the first release that names the new key, and copy the line that starts with `SHA256:`.
2. **In that release's version tag.** The tag is signed with another key, the maintainer's git key, which GitHub does not have either. You need `git` and `gpg`. Put in the first three lines:

   - `R`: that release's tag;
   - `F`: the fingerprint you copied;
   - `G`: the fingerprint of the git key, 40 letters and digits. Copy it from the README on [crates.io/crates/joedocs/0.7.8](https://crates.io/crates/joedocs/0.7.8), which nobody can change any more, and not from GitHub or this guide.

   ```bash
   R=vX.Y.Z
   F='SHA256:...'
   G='...'
   (D=$(mktemp -d) && cd "$D" && export GNUPGHOME="$D" &&
     curl -fsSL https://github.com/joelee.gpg | gpg -q --no-autostart --import &&
     git init -q . && git fetch -q --depth 1 https://github.com/joelee/joedocs-mcp "refs/tags/${R}:refs/tags/$R" &&
     test "$(git verify-tag --format='%(tag)' "$R" 2>/dev/null)" = "$R" &&
     git verify-tag --raw "$R" 2>&1 | grep -q "^\[GNUPG:\] VALIDSIG .* $G\$" &&
     git show "${R}:README.md" | grep -qxF "SHA256:${F#SHA256:}") &&
     echo "Confirmed: $R is signed by $G and names $F" || { echo "Not confirmed: do not use $F"; false; }
   ```

   | Answer | What it means |
   | --- | --- |
   | `Confirmed` | The git key signed the tag of this very version, and the README in that tag names this fingerprint. |
   | `Not confirmed` | One of the two is not so, or something did not arrive; a line above it may say what. Do not use the fingerprint. If it stays so, [open an issue](https://github.com/joelee/joedocs-mcp/issues). |

   The line `gpg: no gpg-agent running in this session` is expected. The block works with a keyring of its own in a temporary folder, and changes nothing in yours.

Two tags with a good signature would not be enough: they show that the same person signed both, not which release key that person means. So the block looks for the fingerprint inside the signed tag.

### A stolen key

Somebody else may have it, and can sign what they like.

**The maintainer** acts at once:

1. Take its line and its comment out of `docs/release-signers` on `main`, and put a new key's in. Never mark a stolen key as lost: whoever uses the file would go on trusting it.
2. Put a note at the top of the README and in the changelog: from which day the old fingerprint must not be trusted, the new one, and whether the git key may be gone too (it may, if the whole computer is). In the Install section, put the new fingerprint in place of the old one.
3. Sign the earlier releases again: `just sign-release vX.Y.Z --replace`. It first checks every archive against GitHub's attestation, which does not depend on this key, so it does not sign one that was exchanged.

**A user** takes the old key out of the file they kept, or else goes on trusting the thief:

1. Delete `~/.config/joedocs/release-signers`, or the old key stays in it.
2. Confirm the new fingerprint with the version tag and get the key, as after [a lost key](#a-lost-key). If the note says that the git key may be gone too, the tag proves nothing: rely on crates.io, and wait if it does not agree.
3. Check again any release that you installed since the day the note names.
