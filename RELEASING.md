# Releases

A normal version tag such as `v1.2.3` builds and publishes directly.
Match the Cargo version and include `docs/releases/v1.2.3.md` in the commit.

## Promote tested binaries without rebuilding

1. Complete the normal release checks on the intended commit. Push an
   annotated candidate tag such as `rc.v1.2.3` on that commit. Use a fresh
   version if the candidate commit changes. The candidate workflow uploads
   archives and bundles as Actions artifacts without creating a GitHub Release.
   The attestations are public and recorded in the transparency log.
2. Wait for the candidate workflow to succeed. Check the commit, download
   and test the target archives, and compare their SHA-256 values with the
   run summary. Copy the entire `Promote RUN_ID MANIFEST_SHA256` line from
   that summary as the first line of the annotated version tag message.
3. Push the version tag at that exact commit before Actions artifacts expire.
   For example, with the reviewed values in the shell variables:

   ```sh
   git tag -a v1.2.3 "$commit" -m "Promote $run_id $manifest_sha256"
   git push origin refs/tags/v1.2.3
   ```

The version tag author approves the run and exact set of archive digests.
Protect version tags against unauthorized creation or replacement. The
release workflow checks the run, source and signer refs and commits, target
set, and manifest digest. Any failed check stops promotion. The archives
retain their candidate attestations. The final tag workflow signs the
checksum manifest for existing updaters. Tags without a promotion directive
use the direct build path, so verify the tag subject before pushing.
