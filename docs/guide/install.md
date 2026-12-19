# Install

Download the binary for your platform from
[Releases](https://github.com/combinatrix-ai/pkm/releases). It is one
file, about 5 MB, with nothing to install alongside it — no interpreter, no
virtualenv, no dependency resolution. That is the point: pkm is for
machines where you would rather not stand up a runtime.

```bash
curl -fsSL https://raw.githubusercontent.com/combinatrix-ai/pkm/v0.2.2/install.sh | sh
```

That puts the binary in `~/.local/bin`, verifies it against the release's
versioned checksum manifest, and registers the agent skill with whichever of Claude Code and
Codex it finds. `--bin-dir`, `--version` and `--skill none` change all three;
`--help` lists them.

Or take the archive yourself, from
[Releases](https://github.com/combinatrix-ai/pkm/releases):

Choose the archive matching your OS and CPU. v0.2.2 supports macOS arm64 /
x86_64 and Linux arm64 / x86_64 (musl). Windows is not a release target.

Verify its GitHub Actions provenance before extracting it:

```bash
gh attestation verify pkm-v0.2.2-aarch64-apple-darwin.tar.gz --repo combinatrix-ai/pkm
```

For promoted releases, the archive attestation identifies the candidate tag
(`refs/tags/rc.vX.Y.Z`). The checksum manifest is signed on the final tag
(`refs/tags/vX.Y.Z`) at the same commit. Use the corresponding ref when
verifying either file with `--source-ref`.

Linux builds are musl-linked, so they run on Alpine and in a scratch
container.

Because there is no package manager in that story, pkm upgrades itself:

```bash
pkm self-update --check   # is there a newer release?
pkm self-update           # install it
```

The updater verifies the checksum manifest's Sigstore provenance against the
repository's numeric identity, release tag and release workflow, then passes
the authenticated archive digest to its embedded installer. It never downloads
a mutable installer to execute. Installation is atomic in the current binary's
directory, which must be writable. `--yes` confirms noninteractive updates;
`--force` reinstalls the latest version; `--no-skill` preserves managed skills.

Automatic checks only notify; they never replace the executable. They run only
with a terminal on stderr, outside CI, and leave stdout unchanged. Version and
check-time cache files live under `$XDG_CACHE_HOME/pkm` (default
`~/.cache/pkm`). No notes or provider values are sent. A failed check retains
the last known notice. Explicit updates and configured provider commands may
also use the network. Deleting the cache clears update-check state.

Only release binaries replace themselves. A copy installed by `cargo install`
from crates.io is cargo's to replace: `self-update` and the notice check
crates.io and name the `cargo install` command to run. Any other build, such as
one built from source, reports the newest GitHub release and leaves itself in
place. Release builds enable the `self-update` Cargo feature.

For the first installation, the public installer verifies archive checksums;
use `gh attestation verify` above for independent provenance verification.
The installed binary's updater performs provenance verification itself.

## Updating from v0.2.1 or earlier

Older release binaries pin a previous Rekor tree and can reject valid
manifests after a tree change. For a one-time upgrade to v0.2.2, verify
the candidate archive before extracting it. For example, on Apple Silicon:

```sh
archive=pkm-v0.2.2-aarch64-apple-darwin.tar.gz
gh release download v0.2.2 -R combinatrix-ai/pkm -p "$archive" &&
  gh attestation verify "$archive" -R combinatrix-ai/pkm \
    --source-ref refs/tags/rc.v0.2.2 \
    --cert-identity https://github.com/combinatrix-ai/pkm/.github/workflows/release.yml@refs/tags/rc.v0.2.2
```

Use the archive for your platform. Only after verification succeeds, extract
the binary and replace your existing copy. Resume `pkm self-update` after that.
The new updater accepts Rekor v1 tree changes under the same trusted key and
hostname.

<details>
<summary>From source</summary>

```bash
cargo install --git https://github.com/combinatrix-ai/pkm pkm
```

</details>
