# AUR packaging

`PKGBUILD` builds `fmv-rs` from the `v$pkgver` git tag.

## Publishing a new version

1. Update `pkgver` in `PKGBUILD`.
2. Make sure the matching `v$pkgver` tag exists and the release workflow has
   attached the tarballs.
3. Regenerate `.SRCINFO`:

   ```bash
   cd packaging/aur
   makepkg --printsrcinfo > .SRCINFO
   ```

4. Push to the AUR:

   ```bash
   git clone ssh://aur@aur.archlinux.org/fmv-rs.git /tmp/fmv-rs-aur
   cp PKGBUILD .SRCINFO /tmp/fmv-rs-aur/
   cd /tmp/fmv-rs-aur
   git add PKGBUILD .SRCINFO
   git commit -m "upgpkg: fmv-rs $pkgver-1"
   git push
   ```

A binary package (`fmv-rs-bin`) can be added later using the musl tarball from
GitHub Releases.
